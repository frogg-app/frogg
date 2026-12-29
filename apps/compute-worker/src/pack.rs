//! The archive build jobs use: files only. It has no way to say link, device or permission, so
//! unpacking one can't create any. Unpacked in the sandbox and on the daemon's host, never on the PC.
//!
//! Each file: path length (`u16`), path with `/`, flag (1: executable), size (`u64`), data. A path
//! length of 0 ends the archive.
use std::{
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const MAX_PATH: usize = 1024;

fn bad(why: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.into())
}

/// A path that stays inside the folder it is joined to, on every system.
pub fn inside(path: &str) -> Option<PathBuf> {
    let part = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && !p.chars().any(|c| c.is_control() || c == '\\' || c == ':')
    };
    (path.len() <= MAX_PATH && path.split('/').all(part)).then(|| path.split('/').collect())
}

pub struct Writer<W>(W);

impl<W: Write> Writer<W> {
    pub fn new(w: W) -> Self {
        Self(w)
    }

    /// Fails when `data` is shorter than `size`, as when a file changes while it is read.
    pub fn file(&mut self, path: &str, exec: bool, size: u64, data: impl Read) -> io::Result<()> {
        inside(path).ok_or_else(|| bad(format!("unusable path {path:?}")))?;
        self.0.write_all(&(path.len() as u16).to_le_bytes())?;
        self.0.write_all(path.as_bytes())?;
        self.0.write_all(&[exec.into()])?;
        self.0.write_all(&size.to_le_bytes())?;
        if io::copy(&mut data.take(size), &mut self.0)? != size {
            return Err(bad(format!("{path} changed while it was being read")));
        }
        Ok(())
    }

    pub fn finish(mut self) -> io::Result<W> {
        self.0.write_all(&[0; 2])?;
        Ok(self.0)
    }

    /// Adds a file, or every file below a folder, as `name`. Skips links.
    pub fn tree(&mut self, from: &Path, name: &str) -> io::Result<()> {
        let kind = fs::symlink_metadata(from)?;
        if kind.is_file() {
            let f = fs::File::open(from)?;
            let m = f.metadata()?;
            #[cfg(unix)]
            let exec = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let exec = false;
            self.file(name, exec, m.len(), f)?;
        } else if kind.is_dir() {
            let mut all = fs::read_dir(from)?.collect::<io::Result<Vec<_>>>()?;
            all.sort_by_key(fs::DirEntry::file_name);
            for e in all {
                let file = e.file_name();
                let file = file.to_str().ok_or_else(|| bad("a file name isn't text"))?;
                self.tree(&e.path(), &format!("{name}/{file}"))?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub struct Entry {
    /// Already checked with `inside`.
    pub path: String,
    pub exec: bool,
    pub size: u64,
}

pub struct Reader<R> {
    from: R,
    left: u64,
}

impl<R: Read> Reader<R> {
    pub fn new(from: R) -> Self {
        Self { from, left: 0 }
    }

    /// The next file. Its data comes from `data`.
    pub fn entry(&mut self) -> io::Result<Option<Entry>> {
        io::copy(&mut self.data(), &mut io::sink())?;
        if self.left > 0 {
            return Err(bad("the archive ends early"));
        }
        let mut n = [0; 2];
        self.from.read_exact(&mut n)?;
        let n = u16::from_le_bytes(n) as usize;
        if n == 0 {
            return Ok(None);
        }
        let mut b = vec![0; n + 9];
        self.from.read_exact(&mut b)?;
        let path = String::from_utf8(b[..n].to_vec()).map_err(|_| bad("unusable path"))?;
        if inside(&path).is_none() {
            return Err(bad(format!("refused the path {path:?}")));
        }
        self.left = u64::from_le_bytes(b[n + 1..].try_into().unwrap());
        Ok(Some(Entry {
            path,
            exec: b[n] == 1,
            size: self.left,
        }))
    }

    pub fn data(&mut self) -> impl Read + '_ {
        Data(self)
    }
}

struct Data<'a, R>(&'a mut Reader<R>);
impl<R: Read> Read for Data<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = b
            .len()
            .min(usize::try_from(self.0.left).unwrap_or(usize::MAX));
        // A decompressor calls reading into nothing an error.
        if n == 0 {
            return Ok(0);
        }
        let n = self.0.from.read(&mut b[..n])?;
        self.0.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let mut w = Writer::new(Vec::new());
        w.file("a/b.txt", true, 3, &b"abc"[..]).unwrap();
        w.file("c", false, 0, &b""[..]).unwrap();
        assert!(w.file("short", false, 9, &b"abc"[..]).is_err());
        let mut w = Writer::new(Vec::new());
        w.file("a/b.txt", true, 3, &b"abc"[..]).unwrap();
        w.file("c", false, 2, &b"xyz"[..]).unwrap();
        let b = w.finish().unwrap();
        let mut r = Reader::new(&b[..]);
        let e = r.entry().unwrap().unwrap();
        assert_eq!((e.path.as_str(), e.exec, e.size), ("a/b.txt", true, 3));
        // Data left unread is skipped.
        assert_eq!(r.entry().unwrap().unwrap().path, "c");
        assert_eq!(io::read_to_string(r.data()).unwrap(), "xy");
        assert_eq!(r.entry().unwrap(), None);
        let mut r = Reader::new(&b[..12]);
        assert!(r.entry().is_err());
    }

    #[test]
    fn refuses_paths_that_leave_the_folder() {
        for p in [
            "", "/a", "../a", "a/../b", "a/./b", "a//b", "a/", "C:/a", "C:a", "a\\b", "..\\a",
            "a\0b", "a:stream", "a/..",
        ] {
            assert_eq!(inside(p), None, "{p:?}");
            let mut b = (p.len() as u16).to_le_bytes().to_vec();
            b.extend_from_slice(p.as_bytes());
            b.extend_from_slice(&[0; 9]);
            if !p.is_empty() {
                assert!(Reader::new(&b[..]).entry().is_err(), "{p:?}");
            }
        }
        assert!(inside("target/release/app").is_some() && inside("..a/b..").is_some());
    }
}
