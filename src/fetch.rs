//! Download: caminho local, file://, http(s):// via curl ou wget, e um cliente HTTP
//! embutido (só http://) para sistemas mínimos sem nenhum dos dois.

use anyhow::{bail, Context, Result};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub fn join(base: &str, file: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), file)
}

pub fn fetch(url: &str, dest: &Path) -> Result<()> {
    if let Some(p) = url.strip_prefix("file://") {
        fs::copy(p, dest).with_context(|| format!("copiando {p}"))?;
        return Ok(());
    }
    if !url.contains("://") {
        fs::copy(url, dest).with_context(|| format!("copiando {url}"))?;
        return Ok(());
    }
    let part = dest.with_extension("part");
    let tools: [(&str, Vec<&str>); 2] =
        [("curl", vec!["-fsSL", "--retry", "2", "-o"]), ("wget", vec!["-q", "-O"])];
    for (tool, args) in tools {
        match Command::new(tool).args(&args).arg(&part).arg(url).stdin(Stdio::null()).status() {
            Ok(s) if s.success() => {
                fs::rename(&part, dest)?;
                return Ok(());
            }
            Ok(s) => {
                let _ = fs::remove_file(&part);
                bail!("{tool} falhou ({s}) baixando {url}");
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    if url.starts_with("http://") {
        http_get(url, &part)?;
        fs::rename(&part, dest)?;
        return Ok(());
    }
    bail!("para baixar {url} instale curl ou wget (o cliente embutido só fala http://)")
}

fn http_get(url: &str, dest: &Path) -> Result<()> {
    let rest = &url["http://".len()..];
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let addr = if hostport.contains(':') { hostport.to_string() } else { format!("{hostport}:80") };
    let mut s = TcpStream::connect(&addr).with_context(|| format!("conectando em {addr}"))?;
    s.set_read_timeout(Some(Duration::from_secs(30)))?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: {hostport}\r\nUser-Agent: rvpm\r\nConnection: close\r\n\r\n")?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf)?;
    let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        bail!("resposta HTTP inválida de {url}");
    };
    let head = String::from_utf8_lossy(&buf[..hdr_end]);
    let status = head.lines().next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("200") {
        bail!("{url}: {status}");
    }
    fs::write(dest, &buf[hdr_end + 4..])?;
    Ok(())
}
