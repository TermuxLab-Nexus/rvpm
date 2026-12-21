//! Versões ("1.10.2") e dependências ("libfoo>=1.2").

use anyhow::{bail, Result};
use std::cmp::Ordering;
use std::fmt;

pub fn cmp(a: &str, b: &str) -> Ordering {
    let sep = |c: char| matches!(c, '.' | '-' | '+' | '_' | '~');
    let pa: Vec<&str> = a.split(sep).collect();
    let pb: Vec<&str> = b.split(sep).collect();
    for i in 0..pa.len().max(pb.len()) {
        let o = match (pa.get(i), pb.get(i)) {
            (Some(x), Some(y)) => match (x.parse::<u64>(), y.parse::<u64>()) {
                (Ok(m), Ok(n)) => m.cmp(&n),
                _ => x.cmp(y),
            },
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => Ordering::Equal,
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    Ordering::Equal
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dep {
    pub name: String,
    pub op: Option<(String, String)>,
}

impl Dep {
    pub fn parse(s: &str) -> Result<Dep> {
        let s = s.trim();
        let Some(i) = s.find(['<', '>', '=']) else {
            check_name(s)?;
            return Ok(Dep { name: s.to_string(), op: None });
        };
        let name = s[..i].trim();
        let rest = &s[i..];
        let oplen = if rest.starts_with(">=") || rest.starts_with("<=") || rest.starts_with("==") { 2 } else { 1 };
        let op = &rest[..oplen];
        let ver = rest[oplen..].trim();
        check_name(name)?;
        if ver.is_empty() {
            bail!("dependência sem versão: {s:?}");
        }
        let op = if op == "==" { "=" } else { op };
        Ok(Dep { name: name.to_string(), op: Some((op.to_string(), ver.to_string())) })
    }

    pub fn matches(&self, v: &str) -> bool {
        let Some((op, want)) = &self.op else { return true };
        let o = cmp(v, want);
        match op.as_str() {
            ">=" => o != Ordering::Less,
            "<=" => o != Ordering::Greater,
            ">" => o == Ordering::Greater,
            "<" => o == Ordering::Less,
            _ => o == Ordering::Equal,
        }
    }
}

impl fmt::Display for Dep {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.op {
            None => f.write_str(&self.name),
            Some((o, v)) => write!(f, "{}{}{}", self.name, o, v),
        }
    }
}

pub fn check_name(s: &str) -> Result<()> {
    if s.is_empty()
        || s.starts_with(['.', '-'])
        || !s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '+' | '-'))
    {
        bail!("nome de pacote inválido: {s:?} (use a-z, 0-9, . _ + -)");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert_eq!(cmp("1.10.0", "1.9.9"), Ordering::Greater);
        assert_eq!(cmp("1.0", "1.0.0"), Ordering::Less);
        assert_eq!(cmp("2.0-rc1", "2.0-rc1"), Ordering::Equal);
        let d = Dep::parse("libx >= 1.2").unwrap();
        assert_eq!(d.name, "libx");
        assert!(d.matches("1.10") && !d.matches("1.1"));
        assert!(Dep::parse("a=1").unwrap().matches("1"));
        assert!(Dep::parse("Mau").is_err());
    }
}
