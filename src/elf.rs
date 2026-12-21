//! Leitor mínimo de ELF: máquina, classe e a ISA gravada na seção .riscv.attributes
//! (Tag_RISCV_arch), que diz exatamente quais extensões o binário usa.

pub const EM_RISCV: u16 = 243;
const SHT_RISCV_ATTRIBUTES: u32 = 0x7000_0003;

#[derive(Debug)]
pub struct ElfInfo {
    pub machine: u16,
    pub bits: u32,
    pub flags: u32,
    pub arch: Option<String>,
}

impl ElfInfo {
    pub fn float_abi(&self) -> &'static str {
        match (self.flags >> 1) & 3 {
            0 => "soft",
            1 => "single",
            2 => "double",
            _ => "quad",
        }
    }
}

pub fn machine_name(m: u16) -> &'static str {
    match m {
        3 => "x86",
        62 => "x86-64",
        40 => "ARM",
        183 => "AArch64",
        243 => "RISC-V",
        258 => "LoongArch",
        8 => "MIPS",
        21 => "PowerPC64",
        _ => "outra",
    }
}

pub fn is_elf(d: &[u8]) -> bool {
    d.len() >= 4 && &d[..4] == b"\x7fELF"
}

fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(o..o + 2)?.try_into().ok()?))
}
fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}
fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

pub fn parse(d: &[u8]) -> Option<ElfInfo> {
    if !is_elf(d) || d.len() < 52 || d[5] != 1 {
        return None; // só little-endian
    }
    let bits = match d[4] {
        1 => 32,
        2 => 64,
        _ => return None,
    };
    let machine = u16_at(d, 18)?;
    let (flags, shoff, shentsize, shnum) = if bits == 64 {
        (u32_at(d, 48)?, u64_at(d, 40)? as usize, u16_at(d, 58)? as usize, u16_at(d, 60)? as usize)
    } else {
        (u32_at(d, 36)?, u32_at(d, 32)? as usize, u16_at(d, 46)? as usize, u16_at(d, 48)? as usize)
    };
    let mut arch = None;
    if machine == EM_RISCV && shoff != 0 {
        for i in 0..shnum {
            let sh = shoff + i * shentsize;
            if u32_at(d, sh + 4)? != SHT_RISCV_ATTRIBUTES {
                continue;
            }
            let (off, size) = if bits == 64 {
                (u64_at(d, sh + 24)? as usize, u64_at(d, sh + 32)? as usize)
            } else {
                (u32_at(d, sh + 16)? as usize, u32_at(d, sh + 20)? as usize)
            };
            if let Some(sec) = d.get(off..off.checked_add(size)?) {
                arch = parse_attributes(sec);
            }
            break;
        }
    }
    Some(ElfInfo { machine, bits, flags, arch })
}

fn uleb(d: &[u8], p: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let b = *d.get(*p)?;
        *p += 1;
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// Formato: 'A' | (u32 tamanho | "riscv\0" | (tag 1 | u32 tamanho | atributos)*)*
fn parse_attributes(s: &[u8]) -> Option<String> {
    if s.first() != Some(&b'A') {
        return None;
    }
    let mut p = 1;
    while p + 4 <= s.len() {
        let len = u32_at(s, p)? as usize;
        let end = (p + len).min(s.len());
        let mut q = p + 4;
        let nul = s[q..end].iter().position(|&c| c == 0)?;
        let vendor = &s[q..q + nul];
        q += nul + 1;
        if vendor == b"riscv" {
            while q + 5 <= end {
                let tag = s[q];
                let sub_len = u32_at(s, q + 1)? as usize;
                let sub_end = (q + sub_len).min(end);
                let mut r = q + 5;
                if tag == 1 {
                    while r < sub_end {
                        let t = uleb(s, &mut r)?;
                        if t % 2 == 1 {
                            // atributos de número ímpar são strings terminadas em NUL
                            let n = s[r..sub_end].iter().position(|&c| c == 0)?;
                            let val = &s[r..r + n];
                            r += n + 1;
                            if t == 5 {
                                return Some(String::from_utf8_lossy(val).into_owned());
                            }
                        } else {
                            uleb(s, &mut r)?;
                        }
                    }
                }
                if sub_len == 0 {
                    break;
                }
                q = sub_end;
            }
        }
        if len == 0 {
            break;
        }
        p = end;
    }
    None
}
