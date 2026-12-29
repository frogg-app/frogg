//! Message channel through two files in a folder shared with the sandbox.
//!
//! Measured on Windows Sandbox: new files made by the host stay invisible inside, but in-place
//! writes to files the guest created show up in about 15 ms or less. So the guest creates both
//! files up front, and each file has exactly one writer. Every slot carries a sequence number and a
//! checksum, so nothing depends on the order in which writes become visible.
//!
//! File layout: one page holding "how far I have read the other file", then `SLOTS` slots.
use crate::frame::{Frame, MAX_DATA};
use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

const PAGE: usize = 4096;
const SLOT: usize = MAX_DATA + PAGE;
const SLOTS: u64 = 64;
const HEAD: usize = 16;
/// The other side has hung if it reads nothing for this long.
const STALL: Duration = Duration::from_secs(30);
/// Windows can keep showing one side an old copy of the other's file. Opening it again helps, so do
/// that when nothing new has shown up for this long.
const REOPEN: Duration = Duration::from_secs(1);
pub const TO_GUEST: &str = "to-guest";
pub const TO_HOST: &str = "to-host";
pub const READY: &str = "ready";

fn read_at(f: &File, b: &mut [u8], at: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(f, b, at);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(f, b, at);
}

fn write_at(f: &File, mut b: &[u8], mut at: u64) -> io::Result<()> {
    while !b.is_empty() {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(f, b, at)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(f, b, at)?;
        b = &b[n..];
        at += n as u64;
    }
    Ok(())
}

fn at(seq: u64) -> u64 {
    PAGE as u64 + (seq % SLOTS) * SLOT as u64
}

fn sum(seq: u64, body: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&seq.to_le_bytes());
    h.update(&(body.len() as u32).to_le_bytes());
    h.update(body);
    h.finalize()
}

/// Polls fast while busy, then eases off so an idle channel costs next to nothing.
struct Backoff(Instant);
impl Backoff {
    fn wait(&self) {
        std::thread::sleep(Duration::from_millis(match self.0.elapsed().as_millis() {
            0..=2000 => 1,
            2001..=30000 => 10,
            _ => 50,
        }));
    }
}

type Open = Arc<dyn Fn() -> io::Result<File> + Send + Sync>;

/// The file the other side writes.
struct Theirs {
    file: File,
    open: Open,
    opened: Instant,
}
impl Theirs {
    fn new(open: Open) -> io::Result<Self> {
        Ok(Self {
            file: open()?,
            open,
            opened: Instant::now(),
        })
    }
    /// True when it was opened again.
    fn refresh(&mut self) -> io::Result<bool> {
        if self.opened.elapsed() < REOPEN {
            return Ok(false);
        }
        self.file = (self.open)()?;
        self.opened = Instant::now();
        Ok(true)
    }
}

fn stalled(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what.to_string())
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "sandbox channel closed")
}

pub struct Sender {
    mine: Arc<File>,
    theirs: Theirs,
    seq: u64,
    acked: u64,
    /// Times opening the file again got a waiting send moving.
    pub rescued: u32,
    stop: Arc<AtomicBool>,
}

pub struct Receiver {
    mine: Arc<File>,
    theirs: Theirs,
    seq: u64,
    acked: u64,
    last: Instant,
    stop: Arc<AtomicBool>,
}

impl Sender {
    pub fn send(&mut self, f: &Frame) -> io::Result<()> {
        let body = f.encode();
        let wait = Backoff(Instant::now());
        let mut reopened = false;
        // Sequence numbers start at 1, so an empty slot never looks valid.
        while self.seq - self.acked >= SLOTS {
            if self.stop.load(Ordering::Relaxed) {
                return Err(gone());
            }
            if wait.0.elapsed() > STALL {
                return Err(stalled(
                    "the other side of the sandbox channel stopped reading",
                ));
            }
            if wait.0.elapsed() > REOPEN {
                reopened |= self.theirs.refresh()?;
            }
            let mut b = [0; HEAD];
            read_at(&self.theirs.file, &mut b, 0)?;
            let ack = u64::from_le_bytes(b[..8].try_into().unwrap());
            let ok = u32::from_le_bytes(b[8..12].try_into().unwrap()) == sum(ack, &[]);
            if ok && ack > self.acked && ack <= self.seq {
                self.acked = ack;
                if reopened {
                    self.rescued += 1;
                    reopened = false;
                }
            } else {
                wait.wait();
            }
        }
        self.seq += 1;
        let mut slot = Vec::with_capacity(HEAD + body.len());
        slot.extend_from_slice(&self.seq.to_le_bytes());
        slot.extend_from_slice(&(body.len() as u32).to_le_bytes());
        slot.extend_from_slice(&sum(self.seq, &body).to_le_bytes());
        slot.extend_from_slice(&body);
        write_at(&self.mine, &slot, at(self.seq))
    }
}

impl Receiver {
    fn ack(&mut self) -> io::Result<()> {
        let mut b = [0; HEAD];
        b[..8].copy_from_slice(&self.seq.to_le_bytes());
        b[8..12].copy_from_slice(&sum(self.seq, &[]).to_le_bytes());
        write_at(&self.mine, &b, 0)?;
        self.acked = self.seq;
        Ok(())
    }

    fn poll(&self) -> io::Result<Option<Frame>> {
        let next = self.seq + 1;
        let mut b = vec![0; PAGE];
        let n = read_at(&self.theirs.file, &mut b, at(next))?;
        if n < HEAD || u64::from_le_bytes(b[..8].try_into().unwrap()) != next {
            return Ok(None);
        }
        let len = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
        if len > 5 + MAX_DATA {
            return Ok(None);
        }
        let mut have = n;
        b.resize(HEAD + len, 0);
        while have < b.len() {
            let n = read_at(&self.theirs.file, &mut b[have..], at(next) + have as u64)?;
            if n == 0 {
                return Ok(None);
            }
            have += n;
        }
        if sum(next, &b[HEAD..]).to_le_bytes() != b[12..16] {
            return Ok(None); // still being written
        }
        Frame::decode(&b[HEAD..]).map(Some)
    }

    pub fn recv(&mut self) -> io::Result<Frame> {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(gone());
            }
            if let Some(f) = self.poll()? {
                self.seq += 1;
                self.last = Instant::now();
                if self.seq - self.acked >= SLOTS / 4 {
                    self.ack()?;
                }
                return Ok(f);
            }
            // Not when idle for long: it would be opened forever for nothing.
            if (REOPEN..STALL * 2).contains(&self.last.elapsed()) {
                self.theirs.refresh()?;
            }
            Backoff(self.last).wait();
        }
    }
}

fn pair(mine: File, theirs: Open, stop: Arc<AtomicBool>) -> io::Result<(Sender, Receiver)> {
    let mine = Arc::new(mine);
    Ok((
        Sender {
            mine: mine.clone(),
            theirs: Theirs::new(theirs.clone())?,
            seq: 0,
            acked: 0,
            rescued: 0,
            stop: stop.clone(),
        },
        Receiver {
            mine,
            theirs: Theirs::new(theirs)?,
            seq: 0,
            acked: 0,
            last: Instant::now(),
            stop,
        },
    ))
}

/// Guest side: creates the files, then marks them ready.
pub fn create(dir: &Path) -> io::Result<(Sender, Receiver)> {
    let make = |name| -> io::Result<File> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dir.join(name))?;
        let zeros = vec![0; SLOT];
        for i in 0..SLOTS {
            write_at(&f, &zeros, at(i))?;
        }
        write_at(&f, &[0; PAGE], 0)?;
        Ok(f)
    };
    let mine = make(TO_HOST)?;
    drop(make(TO_GUEST)?);
    let theirs = dir.join(TO_GUEST);
    let both = pair(mine, Arc::new(move || File::open(&theirs)), Arc::default())?;
    File::create(dir.join(READY))?;
    Ok(both)
}

/// Host side. The sandbox controls this folder, so refuse links that could point elsewhere.
pub fn open(dir: &Path, stop: Arc<AtomicBool>) -> io::Result<(Sender, Receiver)> {
    let dir = dir.to_path_buf();
    let get = move |name, write| -> io::Result<File> {
        let mut o = OpenOptions::new();
        o.read(true).write(write);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(
            &mut o,
            windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
        );
        let f = o.open(dir.join(name))?;
        let m = f.metadata()?;
        #[cfg(windows)]
        let link = std::os::windows::fs::MetadataExt::file_attributes(&m)
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0;
        #[cfg(unix)]
        let link = false;
        if link || !m.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "sandbox channel is not a plain file",
            ));
        }
        Ok(f)
    };
    // Checked again each time it is reopened.
    pair(
        get(TO_GUEST, true)?,
        Arc::new(move || get(TO_HOST, false)),
        stop,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Kind;

    #[test]
    fn carries_more_than_the_ring_holds_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let (mut gs, mut gr) = create(dir.path()).unwrap();
        let (mut hs, mut hr) = open(dir.path(), Arc::default()).unwrap();
        let echo = std::thread::spawn(move || {
            for _ in 0..1000 {
                gs.send(&gr.recv().unwrap()).unwrap();
            }
        });
        let frame = |i: u32| {
            Frame::new(
                Kind::Data,
                i,
                vec![i as u8; (i as usize * 97) % (MAX_DATA + 1)],
            )
        };
        let send = std::thread::spawn(move || (0..1000).for_each(|i| hs.send(&frame(i)).unwrap()));
        for i in 0..1000 {
            assert_eq!(hr.recv().unwrap(), frame(i));
        }
        send.join().unwrap();
        echo.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn host_refuses_a_link_planted_by_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "x").unwrap();
        create(dir.path()).unwrap();
        std::fs::remove_file(dir.path().join(TO_GUEST)).unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join(TO_GUEST)).unwrap();
        assert!(open(dir.path(), Arc::default()).is_err());
    }
}
