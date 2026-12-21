//! Instalar, remover, resolver dependências.

use crate::isa::{self, Isa};
use crate::pkg::{self, PkgInfo};
use crate::store::{self, Candidate, Ctx, Db, FileRec, Installed, Repo};
use crate::version::{self, Dep};
use anyhow::{bail, Context, Result};
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub struct Plan {
    pub items: Vec<(Candidate, bool)>, // (candidato, explícito)
}

/// Monta a lista de pacotes a instalar, dependências antes de quem as usa.
pub fn plan(repos: &[Repo], db: &Db, host: &Isa, wanted: &[Dep], reinstall: bool) -> Result<Plan> {
    struct St<'a> {
        repos: &'a [Repo],
        db: &'a Db,
        host: &'a Isa,
        reinstall: bool,
        out: Vec<(Candidate, bool)>,
        visiting: Vec<String>,
        done: HashSet<String>,
    }
    fn visit(st: &mut St, dep: &Dep, explicit: bool) -> Result<()> {
        if st.done.contains(&dep.name) {
            if let Some((c, _)) = st.out.iter().find(|(c, _)| c.pkg.name == dep.name) {
                if !dep.matches(&c.pkg.version) {
                    bail!("conflito: {} {} foi escolhido, mas algo exige {}", c.pkg.name, c.pkg.version, dep);
                }
            }
            return Ok(());
        }
        if let Some(i) = st.db.packages.get(&dep.name) {
            if dep.matches(&i.version) && !(explicit && st.reinstall) {
                st.done.insert(dep.name.clone());
                return Ok(());
            }
        }
        if st.visiting.contains(&dep.name) {
            bail!("dependência circular: {} -> {}", st.visiting.join(" -> "), dep.name);
        }
        let c = store::best(st.repos, dep, st.host)?;
        st.visiting.push(dep.name.clone());
        for d in &c.pkg.depends {
            let d = Dep::parse(d).with_context(|| format!("dependência de {}", c.pkg.name))?;
            visit(st, &d, false).with_context(|| format!("exigido por {} {}", c.pkg.name, c.pkg.version))?;
        }
        st.visiting.pop();
        st.done.insert(dep.name.clone());
        st.out.push((c, explicit));
        Ok(())
    }
    let mut st = St { repos, db, host, reinstall, out: vec![], visiting: vec![], done: HashSet::new() };
    for w in wanted {
        visit(&mut st, w, true)?;
    }
    Ok(Plan { items: st.out })
}

pub fn print_plan(p: &Plan, db: &Db) {
    let mut total = 0;
    println!("{:<20} {:<12} {:<28} {:>9}  repo", "pacote", "versão", "build (ISA)", "tamanho");
    for (c, explicit) in &p.items {
        let acao = match db.packages.get(&c.pkg.name) {
            None => String::new(),
            Some(i) if i.version == c.pkg.version => format!("  (reinstala, era {})", i.isa),
            Some(i) => format!("  (atualiza de {})", i.version),
        };
        let dep = if *explicit { "" } else { "  [dependência]" };
        println!(
            "{:<20} {:<12} {:<28} {:>9}  {}{}{}",
            c.pkg.name,
            c.pkg.version,
            c.build.isa,
            human(c.build.size),
            c.repo,
            acao,
            dep
        );
        total += c.build.size;
    }
    println!("total para baixar: {}", human(total));
}

pub fn human(n: u64) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1u64 << 20) as f64)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

/// Instala um .rvpkg já baixado e verificado.
pub fn install_archive(ctx: &Ctx, db: &mut Db, host: &Isa, archive: &Path, explicit: bool, repo: &str, force: bool) -> Result<PkgInfo> {
    ctx.ensure()?;
    let staging = ctx.state().join("staging").join(format!("{}-{}", std::process::id(), pkg::now()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;
    let res = install_inner(ctx, db, host, archive, explicit, repo, force, &staging);
    let _ = fs::remove_dir_all(&staging);
    res
}

#[allow(clippy::too_many_arguments)]
fn install_inner(
    ctx: &Ctx,
    db: &mut Db,
    host: &Isa,
    archive: &Path,
    explicit: bool,
    repo: &str,
    force: bool,
    staging: &Path,
) -> Result<PkgInfo> {
    // 1. extrai para a área de preparação
    let f = fs::File::open(archive)?;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    ar.set_preserve_permissions(true);
    let mut info: Option<PkgInfo> = None;
    let mut entries: Vec<(PathBuf, &'static str)> = Vec::new();
    for e in ar.entries()? {
        let mut e = e?;
        let path = e.path()?.into_owned();
        if path.as_os_str() == ".PKGINFO" {
            let mut s = String::new();
            e.read_to_string(&mut s)?;
            info = Some(serde_json::from_str(&s).context(".PKGINFO inválido")?);
            continue;
        }
        pkg::check_rel_path(&path)?;
        let kind = match e.header().entry_type() {
            tar::EntryType::Regular => "file",
            tar::EntryType::Directory => "dir",
            tar::EntryType::Symlink => "link",
            t => bail!("tipo de entrada não suportado ({t:?}) em {}", path.display()),
        };
        if !e.unpack_in(staging)? {
            bail!("caminho recusado: {}", path.display());
        }
        let clean: PathBuf = path.components().collect();
        entries.push((clean, kind));
    }
    let info = info.context("pacote sem .PKGINFO")?;
    version::check_name(&info.name)?;

    // 2. a CPU aguenta?
    if let Err(falta) = isa::score(host, &info.isa) {
        if !force {
            bail!("{} {} foi compilado para {} e esta CPU não tem: {}", info.name, info.version, info.isa, falta.join(", "));
        }
        eprintln!("aviso: instalando mesmo sem {} (--force)", falta.join(", "));
    }
    for (rel, kind) in &entries {
        if *kind != "file" {
            continue;
        }
        if let Some((req, _)) = pkg::elf_requirement(&staging.join(rel), rel)? {
            let falta = host.missing(&req);
            if !falta.is_empty() && !force {
                bail!(
                    "{} usa extensões que esta CPU não tem ({}); o pacote declara {} mas o binário exige {}",
                    rel.display(),
                    falta.join(", "),
                    info.isa,
                    req.short()
                );
            }
        }
    }

    // 3. conflitos de arquivo
    let old = db.packages.get(&info.name).cloned();
    let old_paths: HashSet<String> = old.iter().flat_map(|o| o.files.iter().map(|f| f.path.clone())).collect();
    for (rel, kind) in &entries {
        if *kind == "dir" {
            continue;
        }
        let s = rel.to_string_lossy().to_string();
        if let Some(o) = db.owner(&s) {
            if o.name != info.name {
                bail!("{s} já pertence ao pacote {}", o.name);
            }
        } else if !old_paths.contains(&s) && fs::symlink_metadata(ctx.root.join(rel)).is_ok() && !force {
            bail!("{} já existe e não é de nenhum pacote (use --force para sobrescrever)", ctx.root.join(rel).display());
        }
    }

    // 4. move para o lugar
    let mut files = Vec::new();
    for (rel, kind) in &entries {
        let src = staging.join(rel);
        let dst = ctx.root.join(rel);
        let s = rel.to_string_lossy().to_string();
        match *kind {
            "dir" => {
                fs::create_dir_all(&dst)?;
                files.push(FileRec { path: s, kind: "dir".into(), sha256: None });
            }
            k => {
                if let Some(p) = dst.parent() {
                    fs::create_dir_all(p)?;
                }
                let sha = if k == "file" { Some(pkg::sha256_file(&src)?) } else { None };
                if let Ok(md) = fs::symlink_metadata(&dst) {
                    if md.is_dir() {
                        bail!("{} é um diretório; o pacote quer um arquivo aí", dst.display());
                    }
                    fs::remove_file(&dst)?;
                }
                fs::rename(&src, &dst).with_context(|| format!("instalando {}", dst.display()))?;
                files.push(FileRec { path: s, kind: k.into(), sha256: sha });
            }
        }
    }

    // 5. arquivos da versão antiga que sumiram na nova
    if let Some(o) = &old {
        let new: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
        let stale: Vec<FileRec> = o.files.iter().filter(|f| !new.contains(f.path.as_str())).cloned().collect();
        delete_files(ctx, db, &info.name, &stale);
    }

    db.packages.insert(
        info.name.clone(),
        Installed {
            name: info.name.clone(),
            version: info.version.clone(),
            isa: info.isa.clone(),
            description: info.description.clone(),
            depends: info.depends.clone(),
            explicit: explicit || old.as_ref().map(|o| o.explicit).unwrap_or(false),
            repo: repo.to_string(),
            installed_at: pkg::now(),
            files,
        },
    );
    db.save(ctx)?;
    Ok(info)
}

fn delete_files(ctx: &Ctx, db: &Db, owner: &str, files: &[FileRec]) {
    let mut dirs: Vec<&FileRec> = Vec::new();
    for f in files {
        if f.kind == "dir" {
            dirs.push(f);
        } else if db.owner(&f.path).map(|o| o.name.as_str()).unwrap_or(owner) == owner {
            let _ = fs::remove_file(ctx.root.join(&f.path));
        }
    }
    // diretórios mais fundos primeiro; remove_dir só apaga se estiver vazio
    dirs.sort_by_key(|f| std::cmp::Reverse(f.path.matches('/').count()));
    for d in dirs {
        let _ = fs::remove_dir(ctx.root.join(&d.path));
    }
}

pub fn remove(ctx: &Ctx, db: &mut Db, name: &str) -> Result<()> {
    let Some(p) = db.packages.remove(name) else { bail!("{name} não está instalado") };
    delete_files(ctx, db, name, &p.files);
    db.save(ctx)?;
    println!("removido {} {}", p.name, p.version);
    Ok(())
}

/// Pacotes instalados só como dependência que ninguém mais usa.
pub fn orphans(db: &Db) -> Vec<String> {
    let mut keep: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = db.packages.values().filter(|p| p.explicit).map(|p| p.name.clone()).collect();
    while let Some(n) = stack.pop() {
        if !keep.insert(n.clone()) {
            continue;
        }
        if let Some(p) = db.packages.get(&n) {
            for d in &p.depends {
                if let Ok(d) = Dep::parse(d) {
                    stack.push(d.name);
                }
            }
        }
    }
    db.packages.keys().filter(|n| !keep.contains(*n)).cloned().collect()
}
