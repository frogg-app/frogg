//! Files chosen in `pick_files`. They stay open here and the UI reads them a range at a time
//! (`read_picked`), so a file of any size can be uploaded without loading it whole.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Picked(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    next: u32,
    open: HashMap<u32, Arc<Mutex<File>>>,
}

impl Picked {
    /// Keeps `file` open; returns its id and size.
    pub fn add(&self, file: File) -> std::io::Result<(u32, u64)> {
        let size = file.metadata()?.len();
        let mut inner = self.0.lock().unwrap();
        inner.next += 1;
        let id = inner.next;
        inner.open.insert(id, Arc::new(Mutex::new(file)));
        Ok((id, size))
    }

    /// The bytes `[start, end)`, short at the end of the file.
    pub fn read(&self, id: u32, start: u64, end: u64) -> Result<Vec<u8>, String> {
        let file = self.0.lock().unwrap().open.get(&id).cloned();
        let file = file.ok_or("the file is no longer open")?;
        let mut file = file.lock().unwrap();
        file.seek(SeekFrom::Start(start))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        (&mut *file)
            .take(end.saturating_sub(start))
            .read_to_end(&mut out)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }

    pub fn release(&self, id: u32) {
        self.0.lock().unwrap().open.remove(&id);
    }
}

/// `file` itself when it can be read at any offset. Android's cloud providers hand back a pipe:
/// that is copied to a temporary file in `dir` first.
pub fn seekable(mut file: File, dir: &Path) -> std::io::Result<File> {
    if file.metadata()?.is_file() {
        return Ok(file);
    }
    std::fs::create_dir_all(dir)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("picked-{stamp}"));
    let copied = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut copy| std::io::copy(&mut file, &mut copy).map(|_| copy));
    // Unlinked while open: the space comes back when the file is released or the app exits.
    let _ = std::fs::remove_file(&path);
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ranges_until_released() {
        let path = std::env::temp_dir().join(format!("frogg-picked-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        let picked = Picked::default();
        let (id, size) = picked.add(File::open(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(size, 10);
        assert_eq!(picked.read(id, 4, 7).unwrap(), b"456");
        assert_eq!(picked.read(id, 0, 2).unwrap(), b"01");
        assert_eq!(picked.read(id, 8, 20).unwrap(), b"89");
        picked.release(id);
        assert!(picked.read(id, 0, 1).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_copied_to_a_file() {
        use std::io::Write;
        use std::os::fd::OwnedFd;
        let (rx, mut tx) = std::os::unix::net::UnixStream::pair().unwrap();
        tx.write_all(b"from a pipe").unwrap();
        drop(tx);
        let dir = std::env::temp_dir().join(format!("frogg-pipe-{}", std::process::id()));
        let file = seekable(File::from(OwnedFd::from(rx)), &dir).unwrap();
        let picked = Picked::default();
        let (id, size) = picked.add(file).unwrap();
        assert_eq!(size, 11);
        assert_eq!(picked.read(id, 5, 11).unwrap(), b"a pipe");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
