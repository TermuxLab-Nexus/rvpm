//! Estado local: raiz de instalação, repositórios, índices baixados, banco de instalados, trava.

use crate::isa::{self, Isa};
use crate::pkg::{Build, Index, Package};
use crate::version::{self, Dep};
use crate::{fetch, pkg};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub struct Ctx {
    pub root: PathBuf,
    pub isa_override: Option<String>,
}

impl Ctx {
    pub fn state(&self) -> PathBuf {
        self.root.join("var/lib/rvpm")
    }
    pub fn ensure(&self) -> Result<()> {
        for d in ["cache", "indexes", "staging"] {
            fs::create_dir_all(self.state().join(d))
                .with_context(|| format!("criando {}", self.state().join(d).display()))?;
        }
        Ok(())
    }
    pub fn host(&self) -> Result<isa::Host> {
        isa::detect(self.isa_override.as_deref())
    }
    pub fn lock(&self) -> Result<Lock> {
        self.ensure()?;
        let p = self.state().join("lock");
        match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => Ok(Lock(p)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => bail!(
                "outro rvpm está rodando (trava {}). Se não estiver, apague o arquivo.",
                p.display()
            ),
            Err(e) => Err(e.into()),
        }
    }
}

pub struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn write_json<T: Serialize>(p: &Path, v: &T) -> Result<()> {
    let tmp = p.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    fs::rename(&tmp, p)?;
    Ok(())
}

// ---------- repositórios ----------

#[derive(Serialize, Deserialize, Clone)]
pub struct RepoCfg {
    pub name: String,
    pub url: String,
}

pub fn repos(ctx: &Ctx) -> Result<Vec<RepoCfg>> {
    let p = ctx.state().join("repos.json");
    if !p.exists() {
        return Ok(vec![]);
    }
    Ok(serde_json::from_str(&fs::read_to_string(&p)?)?)
}

pub fn save_repos(ctx: &Ctx, r: &[RepoCfg]) -> Result<()> {
    ctx.ensure()?;
    write_json(&ctx.state().join("repos.json"), &r)
}

pub fn update_repo(ctx: &Ctx, r: &RepoCfg) -> Result<Index> {
    ctx.ensure()?;
    let dest = ctx.state().join("indexes").join(format!("{}.json", r.name));
    let tmp = dest.with_extension("new");
    fetch::fetch(&fetch::join(&r.url, "index.json"), &tmp)?;
    let idx: Index = serde_json::from_str(&fs::read_to_string(&tmp)?)
        .with_context(|| format!("index.json inválido em {}", r.url))?;
    fs::rename(&tmp, &dest)?;
    Ok(idx)
}

pub struct Repo {
    pub cfg: RepoCfg,
    pub index: Index,
}

pub fn load_indexes(ctx: &Ctx) -> Result<Vec<Repo>> {
    let mut out = Vec::new();
    for cfg in repos(ctx)? {
        let p = ctx.state().join("indexes").join(format!("{}.json", cfg.name));
        if !p.exists() {
            eprintln!("aviso: repositório '{}' sem índice; rode `rvpm update`", cfg.name);
            continue;
        }
        let index = serde_json::from_str(&fs::read_to_string(&p)?)?;
        out.push(Repo { cfg, index });
    }
    Ok(out)
}

#[derive(Clone)]
pub struct Candidate {
    pub repo: String,
    pub url: String,
    pub pkg: Package,
    pub build: Build,
    pub score: usize,
}

/// Escolhe a versão mais nova que satisfaz `dep` e, dentro dela, o build mais otimizado
/// que esta CPU consegue rodar. No erro, explica o porquê.
pub fn best(repos: &[Repo], dep: &Dep, host: &Isa) -> Result<Candidate> {
    let mut best: Option<Candidate> = None;
    let mut versions = 0;
    let mut incompat: Vec<String> = Vec::new();
    for r in repos {
        for p in r.index.packages.iter().filter(|p| p.name == dep.name) {
            if !dep.matches(&p.version) {
                continue;
            }
            versions += 1;
            for b in &p.builds {
                match isa::score(host, &b.isa) {
                    Ok(score) => {
                        let better = match &best {
                            None => true,
                            Some(c) => match version::cmp(&p.version, &c.pkg.version) {
                                std::cmp::Ordering::Greater => true,
                                std::cmp::Ordering::Equal => score > c.score,
                                _ => false,
                            },
                        };
                        if better {
                            best = Some(Candidate {
                                repo: r.cfg.name.clone(),
                                url: r.cfg.url.clone(),
                                pkg: p.clone(),
                                build: b.clone(),
                                score,
                            });
                        }
                    }
                    Err(m) => incompat.push(format!("  {} {} [{}] precisa de: {}", p.name, p.version, b.isa, m.join(", "))),
                }
            }
        }
    }
    if let Some(c) = best {
        return Ok(c);
    }
    let exists = repos.iter().any(|r| r.index.packages.iter().any(|p| p.name == dep.name));
    if !exists {
        bail!("pacote '{}' não encontrado (rode `rvpm update` ou `rvpm search`)", dep.name);
    }
    if versions == 0 {
        bail!("nenhuma versão de '{}' satisfaz {}", dep.name, dep);
    }
    bail!(
        "nenhum build de '{}' roda nesta CPU ({}):\n{}",
        dep.name,
        host.short(),
        incompat.join("\n")
    )
}

// ---------- banco de instalados ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FileRec {
    pub path: String,
    /// "file", "dir" ou "link"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Installed {
    pub name: String,
    pub version: String,
    pub isa: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub depends: Vec<String>,
    pub explicit: bool,
    pub repo: String,
    pub installed_at: u64,
    pub files: Vec<FileRec>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Db {
    pub packages: BTreeMap<String, Installed>,
}

impl Db {
    pub fn load(ctx: &Ctx) -> Result<Db> {
        let p = ctx.state().join("installed.json");
        if !p.exists() {
            return Ok(Db::default());
        }
        Ok(serde_json::from_str(&fs::read_to_string(&p)?).context("installed.json corrompido")?)
    }
    pub fn save(&self, ctx: &Ctx) -> Result<()> {
        ctx.ensure()?;
        write_json(&ctx.state().join("installed.json"), self)
    }
    /// Quem depende de `name` (entre os instalados).
    pub fn rdeps(&self, name: &str) -> Vec<String> {
        self.packages
            .values()
            .filter(|p| p.depends.iter().any(|d| Dep::parse(d).map(|d| d.name == name).unwrap_or(false)))
            .map(|p| p.name.clone())
            .collect()
    }
    pub fn owner(&self, path: &str) -> Option<&Installed> {
        self.packages.values().find(|p| p.files.iter().any(|f| f.path == path && f.kind != "dir"))
    }
}

pub fn cached_download(ctx: &Ctx, c: &Candidate) -> Result<PathBuf> {
    ctx.ensure()?;
    let dest = ctx.state().join("cache").join(&c.build.file);
    if dest.exists() && pkg::sha256_file(&dest)? == c.build.sha256 {
        return Ok(dest);
    }
    fetch::fetch(&fetch::join(&c.url, &c.build.file), &dest)?;
    let got = pkg::sha256_file(&dest)?;
    if got != c.build.sha256 {
        let _ = fs::remove_file(&dest);
        bail!("SHA-256 não confere em {} (esperado {}, veio {})", c.build.file, c.build.sha256, got);
    }
    Ok(dest)
}
