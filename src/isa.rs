//! Strings ISA do RISC-V: leitura, extensões implícitas, perfis e detecção da CPU.

use anyhow::{bail, Context, Result};
use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Isa {
    pub xlen: u32,
    /// Sempre expandido: contém também as extensões implícitas (g -> imafd..., v -> zve64d...).
    pub exts: BTreeSet<String>,
}

/// Ordem canônica das extensões de uma letra.
const LETTER_ORDER: &str = "imafdqlcbkjtpvh";

fn implies(e: &str) -> &'static [&'static str] {
    match e {
        "g" => &["i", "m", "a", "f", "d", "zicsr", "zifencei"],
        "b" => &["zba", "zbb", "zbs"],
        "a" => &["zaamo", "zalrsc"],
        "m" => &["zmmul"],
        "f" => &["zicsr"],
        "d" => &["f"],
        "q" => &["d"],
        "c" => &["zca"],
        "v" => &["zve64d", "zvl128b"],
        "zve64d" => &["zve64f", "d"],
        "zve64f" => &["zve64x", "zve32f"],
        "zve64x" => &["zve32x", "zvl64b"],
        "zve32f" => &["zve32x", "f"],
        "zve32x" => &["zicsr", "zvl32b"],
        "zvfh" => &["zvfhmin", "zfhmin"],
        "zvfhmin" => &["zve32f"],
        "zfh" => &["zfhmin"],
        "zfhmin" => &["f"],
        "zvl4096b" => &["zvl2048b"],
        "zvl2048b" => &["zvl1024b"],
        "zvl1024b" => &["zvl512b"],
        "zvl512b" => &["zvl256b"],
        "zvl256b" => &["zvl128b"],
        "zvl128b" => &["zvl64b"],
        "zvl64b" => &["zvl32b"],
        "zvbb" => &["zvkb"],
        "zvkn" => &["zvkned", "zvknhb", "zvkb", "zvkt"],
        "zvks" => &["zvksed", "zvksh", "zvkb", "zvkt"],
        "zk" => &["zkn", "zkr", "zkt"],
        "zkn" => &["zbkb", "zbkc", "zbkx", "zkne", "zknd", "zknh"],
        "zcb" => &["zca"],
        "zcd" => &["zca", "d"],
        _ => &[],
    }
}

/// Tira o sufixo de versão: "zicsr2p0" -> "zicsr", "zvl128b1p0" -> "zvl128b".
fn strip_ver(t: &str) -> String {
    let mut s = t.trim_end_matches(|c: char| c.is_ascii_digit());
    if s.len() < t.len() {
        if let Some(r) = s.strip_suffix('p') {
            if r.ends_with(|c: char| c.is_ascii_digit()) {
                s = r.trim_end_matches(|c: char| c.is_ascii_digit());
            }
        }
    }
    s.to_string()
}

impl Isa {
    pub fn parse(s: &str) -> Result<Isa> {
        let s = s.trim().to_ascii_lowercase();
        let (xlen, rest) = if let Some(r) = s.strip_prefix("rv64") {
            (64, r)
        } else if let Some(r) = s.strip_prefix("rv32") {
            (32, r)
        } else if let Some(r) = s.strip_prefix("rv128") {
            (128, r)
        } else {
            bail!("string ISA inválida (deve começar com rv32/rv64): {s:?}");
        };
        let mut exts = BTreeSet::new();
        for (ti, tok) in rest.split('_').enumerate() {
            if tok.is_empty() {
                continue;
            }
            let b = tok.as_bytes();
            if ti > 0 && matches!(b[0], b'z' | b's' | b'x') && b.len() > 1 {
                exts.insert(strip_ver(tok));
                continue;
            }
            let mut i = 0;
            while i < b.len() {
                let c = b[i];
                if !c.is_ascii_lowercase() {
                    bail!("caractere inesperado {:?} na ISA {s:?}", c as char);
                }
                if matches!(c, b'z' | b's' | b'x') && i + 1 < b.len() && b[i + 1].is_ascii_lowercase() {
                    exts.insert(strip_ver(&tok[i..]));
                    break;
                }
                exts.insert((c as char).to_string());
                i += 1;
                let start = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i > start && i + 1 < b.len() && b[i] == b'p' && b[i + 1].is_ascii_digit() {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
        }
        Ok(Isa { xlen, exts }.expanded())
    }

    /// Fecha o conjunto sob as implicações.
    pub fn expanded(mut self) -> Isa {
        loop {
            let mut add = Vec::new();
            for e in &self.exts {
                for i in implies(e) {
                    if !self.exts.contains(*i) {
                        add.push(i.to_string());
                    }
                }
            }
            if self.exts.contains("c") && self.exts.contains("d") && !self.exts.contains("zcd") {
                add.push("zcd".into());
            }
            if self.xlen == 32 && self.exts.contains("c") && self.exts.contains("f") && !self.exts.contains("zcf") {
                add.push("zcf".into());
            }
            // Compostas: quem tem todos os componentes tem a composta (zba+zbb+zbs = b).
            for comp in ["b", "zk", "zkn", "zvkn", "zvks"] {
                if !self.exts.contains(comp) && implies(comp).iter().all(|e| self.exts.contains(*e)) {
                    add.push(comp.to_string());
                }
            }
            if add.is_empty() {
                // "g" é só abreviação: fica guardado como imafd + zicsr + zifencei.
                self.exts.remove("g");
                return self;
            }
            self.exts.extend(add);
        }
    }

    /// Extensões que `req` exige e esta ISA não tem (vazio = compatível).
    pub fn missing(&self, req: &Isa) -> Vec<String> {
        let mut m: Vec<String> = req.exts.difference(&self.exts).cloned().collect();
        if req.xlen != self.xlen {
            m.insert(0, format!("rv{}", req.xlen));
        }
        // Mostra só as "raízes": se falta v, não precisa listar zve64d etc.
        let implied: BTreeSet<String> = m.iter().flat_map(|e| closure(e)).collect();
        m.retain(|e| !implied.contains(e));
        m
    }

    pub fn intersect(&self, o: &Isa) -> Isa {
        Isa { xlen: self.xlen, exts: self.exts.intersection(&o.exts).cloned().collect() }
    }

    pub fn union(&self, o: &Isa) -> Isa {
        Isa { xlen: self.xlen.max(o.xlen), exts: self.exts.union(&o.exts).cloned().collect() }.expanded()
    }

    /// Forma curta, sem as extensões implícitas: rv64gcv_zba_zbb...
    pub fn short(&self) -> String {
        let implied: BTreeSet<String> = self.exts.iter().flat_map(|e| closure(e)).collect();
        let mut min: BTreeSet<&str> = self.exts.iter().map(|s| s.as_str()).filter(|e| !implied.contains(*e)).collect();
        if self.exts.contains("c") && self.exts.contains("d") {
            min.remove("zcd");
        }
        let g = ["i", "m", "a", "f", "d", "zicsr", "zifencei"];
        let has_g = g.iter().all(|e| self.exts.contains(*e));
        if has_g {
            for e in g {
                min.remove(e);
            }
        }
        let mut s = format!("rv{}", self.xlen);
        if has_g {
            s.push('g');
        }
        for c in LETTER_ORDER.chars() {
            if min.contains(c.to_string().as_str()) {
                s.push(c);
            }
        }
        for e in min.iter().filter(|e| e.len() > 1) {
            s.push('_');
            s.push_str(e);
        }
        s
    }
}

fn closure(e: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut stack: Vec<&str> = implies(e).to_vec();
    while let Some(x) = stack.pop() {
        if out.insert(x.to_string()) {
            stack.extend_from_slice(implies(x));
        }
    }
    out
}

impl fmt::Display for Isa {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.short())
    }
}

/// ISA de um build de pacote. `None` = noarch (dados, scripts), roda em qualquer lugar.
pub fn build_isa(s: &str) -> Result<Option<Isa>> {
    if s.is_empty() || s == "noarch" || s == "any" {
        Ok(None)
    } else {
        Isa::parse(s).map(Some)
    }
}

/// Pontuação de um build para esta CPU: Err(faltando) se não roda, Ok(n) quanto mais
/// específico (mais extensões usadas) maior.
pub fn score(host: &Isa, build: &str) -> Result<usize, Vec<String>> {
    match build_isa(build) {
        Ok(None) => Ok(0),
        Ok(Some(req)) => {
            let m = host.missing(&req);
            if m.is_empty() {
                Ok(1 + req.exts.len())
            } else {
                Err(m)
            }
        }
        Err(e) => Err(vec![format!("ISA inválida: {e}")]),
    }
}

/// Perfis RVA (aproximação: só o que o kernel mostra em /proc/cpuinfo).
pub fn profiles(isa: &Isa) -> Vec<(&'static str, Vec<String>)> {
    let rva20: &[&str] = &["i", "m", "a", "f", "d", "c", "zicsr"];
    let rva22: &[&str] = &["zihintpause", "zba", "zbb", "zbs", "zicbom", "zicboz", "zfhmin", "zkt"];
    let rva23: &[&str] = &[
        "v", "zvfhmin", "zvbb", "zvkt", "zihintntl", "zicond", "zimop", "zcmop", "zcb", "zfa", "zawrs",
    ];
    let check = |lists: &[&[&str]]| -> Vec<String> {
        let mut m: Vec<String> = lists
            .iter()
            .flat_map(|l| l.iter())
            .filter(|e| !isa.exts.contains(**e))
            .map(|e| e.to_string())
            .collect();
        if isa.xlen != 64 {
            m.insert(0, "rv64".into());
        }
        m
    };
    vec![
        ("RVA20U64", check(&[rva20])),
        ("RVA22U64", check(&[rva20, rva22])),
        ("RVA23U64", check(&[rva20, rva22, rva23])),
    ]
}

pub struct Host {
    pub isa: Isa,
    pub harts: usize,
    pub uarch: Option<String>,
    pub vlen: Option<u64>,
    pub simulated: bool,
}

pub fn detect(override_isa: Option<&str>) -> Result<Host> {
    if let Some(s) = override_isa {
        return Ok(Host { isa: Isa::parse(s)?, harts: 0, uarch: None, vlen: None, simulated: true });
    }
    let txt = std::fs::read_to_string("/proc/cpuinfo").context("lendo /proc/cpuinfo")?;
    let mut isa: Option<Isa> = None;
    let mut harts = 0;
    let mut uarch = None;
    for line in txt.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        match k.trim() {
            "isa" => {
                harts += 1;
                let h = Isa::parse(v.trim()).with_context(|| format!("ISA do hart: {}", v.trim()))?;
                // Em CPUs heterogêneas só vale o que TODOS os harts têm.
                isa = Some(match isa {
                    None => h,
                    Some(a) => a.intersect(&h),
                });
            }
            "uarch" if uarch.is_none() => uarch = Some(v.trim().to_string()),
            _ => {}
        }
    }
    let Some(mut isa) = isa else {
        bail!(
            "esta máquina não parece RISC-V (sem linha 'isa' em /proc/cpuinfo).\n\
             Para simular uma CPU use --isa, por exemplo: --isa rv64gcv_zba_zbb"
        );
    };
    let mut vlen = None;
    if isa.exts.contains("v") {
        let v = vlenb() * 8;
        if v > 0 {
            vlen = Some(v);
            isa.exts.insert(format!("zvl{v}b"));
            isa = isa.expanded();
        }
    }
    Ok(Host { isa, harts, uarch, vlen, simulated: false })
}

/// Lê o CSR vlenb (tamanho do registrador vetorial em bytes). Só chamar se a CPU tem V.
#[cfg(target_arch = "riscv64")]
fn vlenb() -> u64 {
    let v: u64;
    unsafe { core::arch::asm!("csrr {0}, 0xc22", out(reg) v) };
    v
}

#[cfg(not(target_arch = "riscv64"))]
fn vlenb() -> u64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cpuinfo_k1() {
        let s = "rv64imafdcv_zicbom_zicboz_zicntr_zicond_zicsr_zifencei_zihintpause_zihpm_zba_zbb_zbc_zbs_zkt_zve64d_zvfh";
        let i = Isa::parse(s).unwrap();
        assert!(i.exts.contains("zve32x") && i.exts.contains("zvl128b") && i.exts.contains("zfhmin"));
        assert_eq!(i.short(), "rv64gcbv_zbc_zicbom_zicboz_zicntr_zicond_zihintpause_zihpm_zkt_zvfh");
        assert!(!i.exts.contains("g"));
    }

    #[test]
    fn parse_llvm_attr() {
        let s = "rv64i2p1_m2p0_a2p1_f2p2_d2p2_c2p0_zicsr2p0_zifencei2p0_zmmul1p0_zaamo1p0_zalrsc1p0_zca1p0_zcd1p0";
        assert_eq!(Isa::parse(s).unwrap().short(), "rv64gc");
        assert_eq!(Isa::parse("rv64i2p1_m2p0_v1p0_zvl128b1p0").unwrap().short(), "rv64imv");
    }

    #[test]
    fn compat() {
        let host = Isa::parse("rv64gcv_zba_zbb").unwrap();
        assert!(score(&host, "rv64gc").is_ok());
        assert!(score(&host, "rv64gcv").unwrap() > score(&host, "rv64gc").unwrap());
        assert_eq!(score(&host, "rv64gcv_zvbb").unwrap_err(), vec!["zvbb".to_string()]);
        assert_eq!(score(&Isa::parse("rv64gc").unwrap(), "rv64gcv").unwrap_err(), vec!["v".to_string()]);
        assert_eq!(score(&host, "noarch"), Ok(0));
        assert!(score(&host, "rv32gc").is_err());
        // como o kernel escreve (sem "g"): tem que aceitar builds "rv64gc" e "b"
        let k = Isa::parse("rv64imafdcv_zicsr_zifencei_zba_zbb_zbs").unwrap();
        assert!(score(&k, "rv64gc").is_ok() && score(&k, "rv64gcb").is_ok());
        assert_eq!(score(&Isa::parse("rv64imafdc").unwrap(), "rv64gc").unwrap_err(), vec!["zifencei".to_string()]);
    }
}
