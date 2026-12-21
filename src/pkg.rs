//! Formato do pacote (.rvpkg = tar.gz com .PKGINFO na frente), criação de pacotes e de índices.

use crate::{elf, isa, version};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Vai como `rvpkg.json` no diretório-fonte e como `.PKGINFO` dentro do pacote.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PkgInfo {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub depends: Vec<String>,
    /// ISA exigida. Vazio no rvpkg.json = descobrir pelos binários.
    #[serde(default)]
    pub isa: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default)]
    pub installed_size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Build {
    pub isa: String,
    pub file: String,
    pub sha256: String,
    pub size: u64,
    #[serde(default)]
    pub installed_size: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Package {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub builds: Vec<Build>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Index {
    pub name: String,
    #[serde(default)]
    pub generated: u64,
    pub packages: Vec<Package>,
}

pub fn sha256_file(p: &Path) -> Result<String> {
    let mut f = fs::File::open(p).with_context(|| format!("abrindo {}", p.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Caminhos dentro do pacote: relativos, sem "..", e fora da área interna do rvpm.
pub fn check_rel_path(p: &Path) -> Result<()> {
    use std::path::Component;
    if p.as_os_str().is_empty() || !p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        bail!("caminho perigoso no pacote: {}", p.display());
    }
    if p.starts_with("var/lib/rvpm") {
        bail!("o pacote não pode escrever na área interna do rvpm: {}", p.display());
    }
    Ok(())
}

/// Lê um arquivo e, se for ELF RISC-V, devolve a ISA que ele exige.
pub fn elf_requirement(path: &Path, rel: &Path) -> Result<Option<(isa::Isa, elf::ElfInfo)>> {
    let mut head = [0u8; 4];
    let mut f = fs::File::open(path)?;
    if f.read(&mut head)? < 4 || !elf::is_elf(&head) {
        return Ok(None);
    }
    let data = fs::read(path)?;
    let Some(info) = elf::parse(&data) else { return Ok(None) };
    if info.machine != elf::EM_RISCV {
        bail!(
            "{} é um binário {} (não RISC-V). Compile para riscv64 antes de empacotar.",
            rel.display(),
            elf::machine_name(info.machine)
        );
    }
    let req = match &info.arch {
        Some(a) => isa::Isa::parse(a)?,
        // sem .riscv.attributes (binário antigo ou "strip" agressivo): assume o mínimo
        None => isa::Isa::parse(if info.bits == 64 { "rv64i" } else { "rv32i" })?,
    };
    Ok(Some((req, info)))
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut ents: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    ents.sort_by_key(|e| e.file_name());
    for e in ents {
        let p = e.path();
        let rel = p.strip_prefix(base)?.to_path_buf();
        if rel == Path::new("rvpkg.json") {
            continue;
        }
        let ft = e.file_type()?;
        out.push(rel);
        if ft.is_dir() {
            walk(&p, base, out)?;
        }
    }
    Ok(())
}

/// `rvpm build DIR`: empacota DIR (com DIR/rvpkg.json) e devolve o caminho do .rvpkg.
pub fn build(dir: &Path, outdir: &Path) -> Result<PathBuf> {
    let manifest = dir.join("rvpkg.json");
    let mut info: PkgInfo = serde_json::from_str(
        &fs::read_to_string(&manifest).with_context(|| format!("lendo {}", manifest.display()))?,
    )
    .with_context(|| format!("{} inválido", manifest.display()))?;
    version::check_name(&info.name)?;
    if info.version.is_empty() || info.version.contains(['/', ' ']) {
        bail!("versão inválida: {:?}", info.version);
    }
    for d in &info.depends {
        version::Dep::parse(d)?;
    }

    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    let mut need: Option<isa::Isa> = None;
    let mut size = 0u64;
    for rel in &files {
        let full = dir.join(rel);
        let md = fs::symlink_metadata(&full)?;
        if md.is_file() {
            size += md.len();
            if let Some((req, e)) = elf_requirement(&full, rel)? {
                println!("  {:<40} ELF{} {} (float {})", rel.display(), e.bits, req.short(), e.float_abi());
                need = Some(match need {
                    None => req,
                    Some(n) => n.union(&req),
                });
            }
        }
    }

    let declared = isa::build_isa(&info.isa)?;
    info.isa = match (declared, need) {
        (None, None) => "noarch".into(),
        (None, Some(n)) if info.isa.is_empty() => n.short(),
        (None, Some(n)) => bail!("pacote declarado noarch, mas tem binários que exigem {}", n.short()),
        (Some(d), None) => d.short(),
        (Some(d), Some(n)) => {
            let falta = d.missing(&n);
            if !falta.is_empty() {
                bail!(
                    "os binários usam extensões que o rvpkg.json não declara ({}): {}\n\
                     Declare isa = \"{}\" ou recompile sem elas.",
                    d.short(),
                    falta.join(", "),
                    d.union(&n).short()
                );
            }
            d.short()
        }
    };
    info.installed_size = size;

    fs::create_dir_all(outdir)?;
    let out = outdir.join(format!("{}-{}-{}.rvpkg", info.name, info.version, info.isa));
    let tmp = out.with_extension("rvpkg.part");
    {
        let f = fs::File::create(&tmp)?;
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::best());
        let mut tb = tar::Builder::new(gz);
        tb.follow_symlinks(false);
        let pkginfo = serde_json::to_vec_pretty(&info)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(pkginfo.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(now());
        h.set_cksum();
        tb.append_data(&mut h, ".PKGINFO", pkginfo.as_slice())?;
        for rel in &files {
            tb.append_path_with_name(dir.join(rel), rel)?;
        }
        tb.into_inner()?.finish()?;
    }
    fs::rename(&tmp, &out)?;
    Ok(out)
}

pub fn read_pkginfo(archive: &Path) -> Result<PkgInfo> {
    let f = fs::File::open(archive).with_context(|| format!("abrindo {}", archive.display()))?;
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(f));
    for e in ar.entries()? {
        let mut e = e?;
        if e.path()?.as_os_str() == ".PKGINFO" {
            let mut s = String::new();
            e.read_to_string(&mut s)?;
            return Ok(serde_json::from_str(&s)?);
        }
        break; // .PKGINFO sempre é a primeira entrada
    }
    bail!("{} não é um pacote rvpm (falta .PKGINFO)", archive.display())
}

/// `rvpm index DIR`: gera DIR/index.json com todos os .rvpkg da pasta.
pub fn make_index(dir: &Path, name: &str) -> Result<Index> {
    let mut groups: BTreeMap<(String, String), Package> = BTreeMap::new();
    let mut ents: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    ents.sort_by_key(|e| e.file_name());
    for e in ents {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("rvpkg") {
            continue;
        }
        let info = read_pkginfo(&p)?;
        let b = Build {
            isa: info.isa.clone(),
            file: e.file_name().to_string_lossy().into_owned(),
            sha256: sha256_file(&p)?,
            size: e.metadata()?.len(),
            installed_size: info.installed_size,
        };
        groups
            .entry((info.name.clone(), info.version.clone()))
            .or_insert_with(|| Package {
                name: info.name.clone(),
                version: info.version.clone(),
                description: info.description.clone(),
                depends: info.depends.clone(),
                license: info.license.clone(),
                builds: vec![],
            })
            .builds
            .push(b);
    }
    let idx = Index { name: name.to_string(), generated: now(), packages: groups.into_values().collect() };
    fs::write(dir.join("index.json"), serde_json::to_vec_pretty(&idx)?)?;
    Ok(idx)
}
