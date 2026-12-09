//! Reader for plugin tarballs (ui-next `client-runtime/tar.ts`): the deterministic ustar+gzip
//! that `frogg plugins pack` writes, or npm-style `package/` tarballs. Regular files only, no
//! links or devices, no absolute or escaping paths, bounded sizes.

use std::io::Read;

use super::index::safe_relative_path;
use super::Error;

pub const MAX_TARBALL_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: usize = 80 * 1024 * 1024;
const MAX_FILES: usize = 5000;
const BLOCK: usize = 512;

#[derive(Debug, Clone, PartialEq)]
pub struct TarFile {
    pub path: String,
    pub data: Vec<u8>,
}

fn bad(why: impl Into<String>) -> Error {
    Error::new("manifest_mismatch", why)
}

fn read_str(buf: &[u8]) -> String {
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn read_octal(buf: &[u8]) -> Result<usize, Error> {
    let s = read_str(buf);
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    usize::from_str_radix(s, 8).map_err(|_| bad("Malformed tar header"))
}

fn pax_path(data: &[u8]) -> Option<String> {
    String::from_utf8_lossy(data).split('\n').find_map(|line| {
        line.split_once(' ')?
            .1
            .strip_prefix("path=")
            .map(str::to_owned)
    })
}

fn gunzip(tgz: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut dec = flate2::read::GzDecoder::new(tgz).take(MAX_UNPACKED_BYTES as u64 + 1);
    dec.read_to_end(&mut out)
        .map_err(|_| bad("Plugin tarball is not valid gzip"))?;
    if out.len() > MAX_UNPACKED_BYTES {
        return Err(bad("Plugin tarball unpacks too large"));
    }
    Ok(out)
}

/// Parses a .tgz into its regular files.
pub fn read_tar_gz(tgz: &[u8]) -> Result<Vec<TarFile>, Error> {
    if tgz.len() > MAX_TARBALL_BYTES {
        return Err(bad("Plugin tarball is too large"));
    }
    let tar = gunzip(tgz)?;
    let mut files = Vec::new();
    let mut offset = 0;
    let mut long_name: Option<String> = None;
    while offset + BLOCK <= tar.len() {
        let h = &tar[offset..offset + BLOCK];
        if h.iter().all(|b| *b == 0) {
            break;
        }
        let size = read_octal(&h[124..136])?;
        let kind = match h[156] {
            0 => b'0',
            k => k,
        };
        let prefix = read_str(&h[345..500]);
        let raw_name = read_str(&h[0..100]);
        let start = offset + BLOCK;
        let end = start
            .checked_add(size)
            .ok_or_else(|| bad("Truncated tarball"))?;
        if end > tar.len() {
            return Err(bad("Truncated tarball"));
        }
        let body = &tar[start..end];
        offset = start + size.div_ceil(BLOCK) * BLOCK;
        match kind {
            b'x' => {
                long_name = pax_path(body);
                continue;
            }
            b'L' => {
                long_name = Some(read_str(body));
                continue;
            }
            b'g' => continue,
            _ => {}
        }
        let name = long_name.take().unwrap_or_else(|| {
            if prefix.is_empty() {
                raw_name
            } else {
                format!("{prefix}/{raw_name}")
            }
        });
        if kind == b'5' {
            continue;
        }
        if kind != b'0' {
            return Err(bad(format!("Unsupported tar entry {name}")));
        }
        if !safe_relative_path(&name) {
            return Err(bad(format!("unsafe path: {name}")));
        }
        files.push(TarFile {
            path: name.trim_start_matches("./").to_owned(),
            data: body.to_vec(),
        });
        if files.len() > MAX_FILES {
            return Err(bad("Too many files in tarball"));
        }
    }
    if !files.is_empty() && files.iter().all(|f| f.path.starts_with("package/")) {
        for f in &mut files {
            f.path = f.path["package/".len()..].to_owned();
        }
    }
    Ok(files)
}

/// Test helper: a ustar+gzip archive of `(path, data, typeflag)` entries.
#[cfg(test)]
pub fn pack(entries: &[(&str, &[u8], u8)]) -> Vec<u8> {
    use std::io::Write;
    let mut tar = Vec::new();
    for (path, data, kind) in entries {
        let mut h = [0u8; BLOCK];
        h[..path.len()].copy_from_slice(path.as_bytes());
        let size = format!("{:011o}\0", data.len());
        h[124..136].copy_from_slice(size.as_bytes());
        h[156] = *kind;
        h[257..263].copy_from_slice(b"ustar\0");
        tar.extend_from_slice(&h);
        tar.extend_from_slice(data);
        tar.resize(tar.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    tar.extend_from_slice(&[0u8; BLOCK * 2]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_files_and_strips_npm_prefix() {
        let tgz = pack(&[
            ("package/", b"", b'5'),
            ("package/frogg-plugin.json", b"{}", b'0'),
            ("package/dist/c.js", b"export {}", b'0'),
        ]);
        let files = read_tar_gz(&tgz).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "frogg-plugin.json");
        assert_eq!(files[1].data, b"export {}");
    }

    #[test]
    fn rejects_links_escapes_and_garbage() {
        assert!(read_tar_gz(&pack(&[("evil", b"", b'2')])).is_err());
        assert!(read_tar_gz(&pack(&[("../x", b"1", b'0')])).is_err());
        assert!(read_tar_gz(&pack(&[("/x", b"1", b'0')])).is_err());
        assert!(read_tar_gz(b"not gzip").is_err());
    }

    #[test]
    fn pax_long_names() {
        let tgz = pack(&[
            ("PaxHeader", b"30 path=long/name/file.js\n", b'x'),
            ("short", b"x", b'0'),
        ]);
        assert_eq!(read_tar_gz(&tgz).unwrap()[0].path, "long/name/file.js");
    }
}
