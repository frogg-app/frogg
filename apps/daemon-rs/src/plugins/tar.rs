//! Port of `plugins/tar.ts`: deterministic ustar + gzip, and strict extraction (regular files
//! and directories only, no links or devices, no absolute or escaping paths, bounded sizes).

use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarEntry {
    /// POSIX relative path.
    pub path: String,
    pub data: Vec<u8>,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarError(pub String);

impl std::fmt::Display for TarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for TarError {}

fn err<T>(msg: impl Into<String>) -> Result<T, TarError> {
    Err(TarError(msg.into()))
}

const BLOCK: usize = 512;
pub const MAX_TARBALL_BYTES: usize = 50 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: usize = 200 * 1024 * 1024;
pub const MAX_FILES: usize = 5000;

pub fn assert_safe_entry_path(p: &str) -> Result<(), TarError> {
    if p.is_empty() || p.contains('\0') || p.contains('\\') {
        return err(format!("unsafe path: {p}"));
    }
    let b = p.as_bytes();
    if p.starts_with('/') || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return err(format!("absolute path: {p}"));
    }
    let segs: Vec<&str> = p
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segs.is_empty() || segs.contains(&"..") {
        return err(format!("path escapes plugin directory: {p}"));
    }
    Ok(())
}

fn write_str(buf: &mut [u8], off: usize, len: usize, v: &str) -> Result<(), TarError> {
    let bytes = v.as_bytes();
    if bytes.len() > len {
        return err(format!("tar field too long: {v}"));
    }
    buf[off..off + bytes.len()].copy_from_slice(bytes);
    Ok(())
}

fn write_octal(buf: &mut [u8], off: usize, len: usize, v: u64) -> Result<(), TarError> {
    write_str(buf, off, len, &format!("{:0>w$o}\0", v, w = len - 1))
}

/// JS `lastIndexOf("/", 155)`: the last '/' at char index <= 155.
fn split_name(name: &str) -> Result<(String, String), TarError> {
    if name.len() <= 100 {
        return Ok((name.to_string(), String::new()));
    }
    let chars: Vec<char> = name.chars().collect();
    let start = chars.len().saturating_sub(1).min(155);
    let idx = (0..=start).rev().find(|&i| chars[i] == '/');
    match idx {
        Some(i) if i > 0 => {
            let rest: String = chars[i + 1..].iter().collect();
            if rest.len() > 100 {
                return err(format!("path too long for tar: {name}"));
            }
            Ok((rest, chars[..i].iter().collect()))
        }
        _ => err(format!("path too long for tar: {name}")),
    }
}

fn header(path: &str, size: usize, mode: u32) -> Result<[u8; BLOCK], TarError> {
    let mut buf = [0u8; BLOCK];
    let (name, prefix) = split_name(path)?;
    write_str(&mut buf, 0, 100, &name)?;
    write_octal(&mut buf, 100, 8, mode as u64)?;
    write_octal(&mut buf, 108, 8, 0)?;
    write_octal(&mut buf, 116, 8, 0)?;
    write_octal(&mut buf, 124, 12, size as u64)?;
    write_octal(&mut buf, 136, 12, 0)?;
    buf[148..156].fill(0x20);
    write_str(&mut buf, 156, 1, "0")?;
    write_str(&mut buf, 257, 6, "ustar\0")?;
    write_str(&mut buf, 263, 2, "00")?;
    write_str(&mut buf, 345, 155, &prefix)?;
    let sum: u32 = buf.iter().map(|&b| b as u32).sum();
    write_str(&mut buf, 148, 8, &format!("{:0>6o}\0 ", sum))?;
    Ok(buf)
}

/// The uncompressed tar stream `createTarGz` gzips (entries sorted, zero mtime/uid/gid).
pub fn create_tar(entries: &[TarEntry]) -> Result<Vec<u8>, TarError> {
    let mut sorted: Vec<&TarEntry> = entries.iter().collect();
    // localeCompare("en") on plugin paths (ASCII in practice): case-insensitive first.
    sorted.sort_by(|a, b| {
        a.path
            .to_lowercase()
            .cmp(&b.path.to_lowercase())
            .then_with(|| b.path.cmp(&a.path))
    });
    let mut out = Vec::new();
    for e in sorted {
        assert_safe_entry_path(&e.path)?;
        out.extend_from_slice(&header(&e.path, e.data.len(), e.mode)?);
        out.extend_from_slice(&e.data);
        let pad = (BLOCK - e.data.len() % BLOCK) % BLOCK;
        out.resize(out.len() + pad, 0);
    }
    out.resize(out.len() + BLOCK * 2, 0);
    Ok(out)
}

pub fn create_tar_gz(entries: &[TarEntry]) -> Result<Vec<u8>, TarError> {
    let tar = create_tar(entries)?;
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&tar).map_err(|e| TarError(e.to_string()))?;
    enc.finish().map_err(|e| TarError(e.to_string()))
}

fn read_str(buf: &[u8], off: usize, len: usize) -> String {
    let s = &buf[off..off + len];
    let end = s.iter().position(|&b| b == 0).unwrap_or(len);
    String::from_utf8_lossy(&s[..end]).into_owned()
}

fn read_octal(buf: &[u8], off: usize, len: usize) -> usize {
    let s = read_str(buf, off, len);
    let t = s.trim();
    // parseInt(s, 8): leading octal digits.
    let digits: String = t.chars().take_while(|c| ('0'..='7').contains(c)).collect();
    usize::from_str_radix(&digits, 8).unwrap_or(0)
}

fn parse_pax_path(data: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    for line in text.split('\n') {
        if let Some((len, rest)) = line.split_once(' ') {
            if len.chars().all(|c| c.is_ascii_digit()) && !len.is_empty() {
                if let Some(p) = rest.strip_prefix("path=") {
                    return Some(p.to_string());
                }
            }
        }
    }
    None
}

/// Parses a .tgz into file entries, stripping a common `package/` directory.
pub fn read_tar_gz(tgz: &[u8]) -> Result<Vec<TarEntry>, TarError> {
    if tgz.len() > MAX_TARBALL_BYTES {
        return err("tarball too large");
    }
    let mut tar = Vec::new();
    GzDecoder::new(tgz)
        .take(MAX_UNPACKED_BYTES as u64 + 1)
        .read_to_end(&mut tar)
        .map_err(|e| TarError(format!("not a gzip tarball: {e}")))?;
    if tar.len() > MAX_UNPACKED_BYTES {
        return err("not a gzip tarball: Cannot create a Buffer larger than maxOutputLength");
    }
    read_tar(&tar)
}

pub fn read_tar(tar: &[u8]) -> Result<Vec<TarEntry>, TarError> {
    let mut entries = Vec::new();
    let mut off = 0;
    let mut long_name: Option<String> = None;
    while off + BLOCK <= tar.len() {
        let h = &tar[off..off + BLOCK];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        let size = read_octal(h, 124, 12);
        let t = read_str(h, 156, 1);
        let t = if t.is_empty() { "0".to_string() } else { t };
        let prefix = read_str(h, 345, 155);
        let raw = read_str(h, 0, 100);
        let body_end = off + BLOCK + size;
        if body_end > tar.len() {
            return err("truncated tarball");
        }
        let body = &tar[off + BLOCK..body_end];
        off += BLOCK + size.div_ceil(BLOCK) * BLOCK;
        if t == "x" || t == "L" {
            long_name = if t == "x" {
                parse_pax_path(body)
            } else {
                Some(read_str(body, 0, body.len()))
            };
            continue;
        }
        if t == "g" {
            continue;
        }
        let name = long_name.take().unwrap_or_else(|| {
            if prefix.is_empty() {
                raw.clone()
            } else {
                format!("{prefix}/{raw}")
            }
        });
        if t == "5" {
            continue;
        }
        if t != "0" {
            return err(format!("unsupported tar entry type \"{t}\" for {name}"));
        }
        assert_safe_entry_path(&name)?;
        entries.push(TarEntry {
            path: name.strip_prefix("./").unwrap_or(&name).to_string(),
            data: body.to_vec(),
            mode: read_octal(h, 100, 8) as u32,
        });
        if entries.len() > MAX_FILES {
            return err("too many files in tarball");
        }
    }
    if !entries.is_empty() && entries.iter().all(|e| e.path.starts_with("package/")) {
        for e in &mut entries {
            e.path = e.path["package/".len()..].to_string();
        }
    }
    Ok(entries)
}

/// Writes entries under `dest`, refusing anything that resolves outside it.
pub fn write_entries(entries: &[TarEntry], dest: &Path) -> Result<(), TarError> {
    let root = normalize(&std::path::absolute(dest).map_err(|e| TarError(e.to_string()))?);
    for e in entries {
        let mut target = root.clone();
        for seg in e.path.split('/') {
            target.push(seg);
        }
        let target = normalize(&target);
        if target == root || !target.starts_with(&root) {
            return err(format!("path escapes plugin directory: {}", e.path));
        }
        let io = |x: std::io::Error| TarError(x.to_string());
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        std::fs::write(&target, &e.data).map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(e.mode & 0o755))
                .map_err(io)?;
        }
    }
    Ok(())
}

fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, data: &str) -> TarEntry {
        TarEntry {
            path: path.into(),
            data: data.as_bytes().to_vec(),
            mode: 0o644,
        }
    }

    #[test]
    fn reads_node_tarball_and_strips_package_dir() {
        let got = read_tar_gz(include_bytes!("../../tests/fixtures/plugins/node.tgz")).unwrap();
        let paths: Vec<_> = got.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"frogg-plugin.json"));
        assert!(paths.contains(&"dist/index.js"));
        let js = got.iter().find(|e| e.path == "dist/index.js").unwrap();
        assert_eq!(js.mode, 0o755);
        assert!(got
            .iter()
            .any(|e| e.path.ends_with("/f.txt") && e.data == b"deep"));
    }

    #[test]
    fn tar_stream_matches_node_bytes() {
        let mut node = Vec::new();
        GzDecoder::new(&include_bytes!("../../tests/fixtures/plugins/node.tgz")[..])
            .read_to_end(&mut node)
            .unwrap();
        let ours = create_tar(&[
            entry("package/frogg-plugin.json", "{\"id\":\"x\"}"),
            TarEntry {
                mode: 0o755,
                ..entry("package/dist/index.js", "export {}\n")
            },
            entry(&format!("package/{}f.txt", "d/".repeat(60)), "deep"),
        ])
        .unwrap();
        assert_eq!(ours, node);
        let back = read_tar_gz(&create_tar_gz(&read_tar(&ours).unwrap()).unwrap()).unwrap();
        assert_eq!(back.len(), 3);
    }

    #[test]
    fn rejects_unsafe_paths_and_links() {
        for p in ["", "/etc/x", "C:x", "a/../../b", "..", "a\\b", "."] {
            assert!(assert_safe_entry_path(p).is_err(), "{p}");
        }
        let mut tar = create_tar(&[entry("ok", "1")]).unwrap();
        tar[156] = b'2';
        // recompute checksum is unnecessary: we never verify it (neither does TS)
        assert!(read_tar(&tar)
            .unwrap_err()
            .0
            .contains("unsupported tar entry type"));
        let mut tar = create_tar(&[entry("ok", "1")]).unwrap();
        tar[0..6].copy_from_slice(b"../x\0\0");
        assert!(read_tar(&tar).is_err());
    }

    #[test]
    fn writes_entries_within_dest() {
        let dir = std::env::temp_dir().join(format!("frogg-tar-{}", uuid::Uuid::new_v4()));
        write_entries(&[entry("a/b.txt", "hi")], &dir).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a/b.txt")).unwrap(), "hi");
        assert!(write_entries(&[entry("../x", "no")], &dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
