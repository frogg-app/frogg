//! Message channel through two files in a folder shared with the sandbox.
//!
//! Measured on Windows Sandbox: new files made by the host stay invisible inside, but in-place
//! writes to files the guest created show up in about 15 ms or less. So the guest creates both
//! files up front, and each file has exactly one writer. Every slot carries a sequence number and a
//! checksum, so nothing depends on the order in which writes become visible.
//!
//! A write can also never show up on the other side. So what isn't confirmed is written again, and so is
//! the confirmation: without that, one lost write stops the channel for good while both sides are fine.
//!
//! File layout: one page holding "how far I have read the other file", then `SLOTS` slots.
use crate::frame::{Frame, MAX_DATA};
use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const PAGE: usize = 4096;
const SLOT: usize = MAX_DATA + PAGE;
const SLOTS: u64 = 64;
const HEAD: usize = 16;
/// The other side has hung if it reads nothing for this long. Neither side waits for anything but the
/// channel (see `outbox`), so only a frozen sandbox or PC gets here. Longer than a PC under load,
/// which has been seen to hold everything up for 20 s.
const STALL: Duration = Duration::from_secs(120);
/// After this long without a message, reopen less often. Never stop: a job may be silent for minutes,
/// and the first message after that must not go unseen.
const QUIET: Duration = Duration::from_secs(60);
const REOPEN_QUIET: Duration = Duration::from_secs(3);
/// Windows can keep showing one side an old copy of the other's file. Opening it again helps, so do
/// that when nothing new has shown up for this long.
const REOPEN: Duration = Duration::from_secs(1);
/// How often to look for messages that weren't confirmed, and to confirm again.
const TEND: Duration = Duration::from_secs(1);
/// Unconfirmed for this long: write it again. Longer than reading usually takes.
const REPEAT: Duration = Duration::from_secs(3);
/// The oldest few at a time. The other side needs them in order.
const REPEAT_AT_ONCE: usize = 8;
pub const TO_GUEST: &str = "to-guest";
pub const TO_HOST: &str = "to-host";
pub const READY: &str = "ready";
const WORD: &str = "why";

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
    /// True when it was opened again, which it is at most this often.
    fn refresh(&mut self, every: Duration) -> io::Result<bool> {
        if self.opened.elapsed() < every {
            return Ok(false);
        }
        self.file = (self.open)()?;
        self.opened = Instant::now();
        Ok(true)
    }
}

/// Windows' shared folders are much slower than files here. For tests: a wait per message, in ms.
#[cfg(feature = "dev-no-sandbox")]
fn slow() {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let ms = *MS.get_or_init(|| {
        let v = std::env::var("FROGG_DEV_CHANNEL_MS");
        v.ok().and_then(|v| v.parse().ok()).unwrap_or(0)
    });
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms));
    }
}
#[cfg(not(feature = "dev-no-sandbox"))]
fn slow() {}

fn stalled(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, what.to_string())
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "sandbox channel closed")
}

/// The files are in a folder shared with the sandbox, where an access can fail for a moment. Gives up
/// only when that lasts.
#[derive(Default)]
struct Patience(Option<Instant>);
impl Patience {
    /// The result, or `None` to try again.
    fn hold<T>(&mut self, r: io::Result<T>) -> io::Result<Option<T>> {
        match r {
            Ok(v) => {
                self.0 = None;
                Ok(Some(v))
            }
            Err(e) if self.0.get_or_insert_with(Instant::now).elapsed() > STALL => Err(e),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                Ok(None)
            }
        }
    }
}

/// Messages the other side hasn't confirmed. Both threads of a side use it: the receiving one never waits
/// for long, so it sees to repeats also while nothing is sent.
struct Sent {
    slots: VecDeque<(u64, Instant, Vec<u8>)>,
    acked: u64,
}

struct Mine {
    file: File,
    /// Held while writing slots, so that a repeat can't land on a newer message in the same slot.
    sent: Mutex<Sent>,
    repeats: AtomicU32,
}

impl Mine {
    fn confirm(&self, head: &[u8; HEAD]) -> bool {
        let ack = u64::from_le_bytes(head[..8].try_into().unwrap());
        let ok = u32::from_le_bytes(head[8..12].try_into().unwrap()) == sum(ack, &[]);
        let mut sent = self.sent.lock().unwrap();
        let newest = sent.slots.back().map_or(0, |s| s.0);
        if !ok || ack <= sent.acked || ack > newest {
            return false;
        }
        sent.acked = ack;
        while sent.slots.front().is_some_and(|s| s.0 <= ack) {
            sent.slots.pop_front();
        }
        true
    }

    fn acked(&self) -> u64 {
        self.sent.lock().unwrap().acked
    }

    fn repeat(&self) -> io::Result<()> {
        let mut sent = self.sent.lock().unwrap();
        for (seq, written, slot) in sent.slots.iter_mut().take(REPEAT_AT_ONCE) {
            if written.elapsed() < REPEAT {
                break;
            }
            write_at(&self.file, slot, at(*seq))?;
            *written = Instant::now();
            self.repeats.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

pub struct Sender {
    mine: Arc<Mine>,
    patience: Patience,
    theirs: Theirs,
    seq: u64,
    /// Times opening the file again got a waiting send moving.
    pub rescued: u32,
    stop: Arc<AtomicBool>,
}

pub struct Receiver {
    mine: Arc<Mine>,
    patience: Patience,
    theirs: Theirs,
    seq: u64,
    acked: u64,
    last: Instant,
    tended: Instant,
    stop: Arc<AtomicBool>,
}

impl Sender {
    pub fn send(&mut self, f: &Frame) -> io::Result<()> {
        let body = f.encode();
        let wait = Backoff(Instant::now());
        let mut reopened = false;
        // Sequence numbers start at 1, so an empty slot never looks valid.
        while self.seq - self.mine.acked() >= SLOTS {
            if self.stop.load(Ordering::Relaxed) {
                return Err(gone());
            }
            if wait.0.elapsed() > STALL {
                return Err(stalled(
                    "the other side of the sandbox channel stopped reading",
                ));
            }
            let mut b = [0; HEAD];
            let read = if wait.0.elapsed() > REOPEN {
                self.theirs.refresh(REOPEN)
            } else {
                Ok(false)
            };
            let read = read.and_then(|r| read_at(&self.theirs.file, &mut b, 0).map(|_| r));
            let Some(again) = self.patience.hold(read)? else {
                continue;
            };
            reopened |= again;
            if self.mine.confirm(&b) {
                if reopened {
                    self.rescued += 1;
                    reopened = false;
                }
            } else {
                // Trouble that lasts shows in reading, above.
                let _ = self.mine.repeat();
                wait.wait();
            }
        }
        slow();
        self.seq += 1;
        let mut slot = Vec::with_capacity(HEAD + body.len());
        slot.extend_from_slice(&self.seq.to_le_bytes());
        slot.extend_from_slice(&(body.len() as u32).to_le_bytes());
        slot.extend_from_slice(&sum(self.seq, &body).to_le_bytes());
        slot.extend_from_slice(&body);
        let mut sent = self.mine.sent.lock().unwrap();
        sent.slots
            .push_back((self.seq, Instant::now(), slot.clone()));
        drop(sent);
        loop {
            // Writing it again does no harm: it is the same.
            let sent = self.mine.sent.lock().unwrap();
            let done = write_at(&self.mine.file, &slot, at(self.seq));
            drop(sent);
            if self.patience.hold(done)?.is_some() {
                return Ok(());
            }
            if self.stop.load(Ordering::Relaxed) {
                return Err(gone());
            }
        }
    }
}

impl Receiver {
    fn ack(&mut self) -> io::Result<()> {
        let mut b = [0; HEAD];
        b[..8].copy_from_slice(&self.seq.to_le_bytes());
        b[8..12].copy_from_slice(&sum(self.seq, &[]).to_le_bytes());
        write_at(&self.mine.file, &b, 0)?;
        self.acked = self.seq;
        Ok(())
    }

    /// Both ways of getting stuck on a lost write, once in a while.
    fn tend(&mut self) -> io::Result<()> {
        let mut b = [0; HEAD];
        if read_at(&self.theirs.file, &mut b, 0)? == HEAD {
            self.mine.confirm(&b);
        }
        self.mine.repeat()?;
        self.ack()
    }

    /// Messages of this side that had to be written again.
    pub fn repeats(&self) -> u32 {
        self.mine.repeats.load(Ordering::Relaxed)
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
            // A few are left unconfirmed while they come fast.
            let due = self.seq - self.acked >= SLOTS / 4;
            if due {
                let done = self.ack();
                if self.patience.hold(done)?.is_none() {
                    continue;
                }
            }
            if self.tended.elapsed() > TEND {
                self.tended = Instant::now();
                let done = self.tend();
                if self.patience.hold(done)?.is_none() {
                    continue;
                }
            }
            let got = self.poll();
            let Some(got) = self.patience.hold(got)? else {
                continue;
            };
            if let Some(f) = got {
                self.seq += 1;
                self.last = Instant::now();
                return Ok(f);
            }
            let silent = self.last.elapsed();
            if silent > REOPEN {
                let every = if silent < QUIET { REOPEN } else { REOPEN_QUIET };
                let done = self.theirs.refresh(every);
                if self.patience.hold(done)?.is_none() {
                    continue;
                }
            }
            Backoff(self.last).wait();
        }
    }
}

fn pair(mine: File, theirs: Open, stop: Arc<AtomicBool>) -> io::Result<(Sender, Receiver)> {
    let mine = Arc::new(Mine {
        file: mine,
        sent: Mutex::new(Sent {
            slots: VecDeque::new(),
            acked: 0,
        }),
        repeats: AtomicU32::new(0),
    });
    Ok((
        Sender {
            mine: mine.clone(),
            patience: Patience::default(),
            theirs: Theirs::new(theirs.clone())?,
            seq: 0,
            rescued: 0,
            stop: stop.clone(),
        },
        Receiver {
            mine,
            patience: Patience::default(),
            theirs: Theirs::new(theirs)?,
            seq: 0,
            acked: 0,
            last: Instant::now(),
            tended: Instant::now(),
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

/// Opens a file the sandbox made. It controls this folder, so refuse links that could point elsewhere.
fn plain_file(path: &Path, write: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(write);
    #[cfg(unix)]
    // Opening a pipe in its place would wait for ever.
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut o, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        &mut o,
        windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
    );
    let f = o.open(path)?;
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
}

/// Host side.
pub fn open(dir: &Path, stop: Arc<AtomicBool>) -> io::Result<(Sender, Receiver)> {
    let mine = plain_file(&dir.join(TO_GUEST), true)?;
    // Checked again each time it is reopened.
    let theirs = dir.join(TO_HOST);
    pair(mine, Arc::new(move || plain_file(&theirs, false)), stop)
}

/// Guest side: why it ends. `wsb exec` passes on nothing a program prints, only its exit code.
pub fn leave_word(dir: &Path, why: &str) {
    let _ = std::fs::write(dir.join(WORD), why);
}

/// Host side: what the guest left, short and plain.
pub fn last_word(dir: &Path) -> Option<String> {
    let mut b = [0; 1000];
    let n = read_at(&plain_file(&dir.join(WORD), false).ok()?, &mut b, 0).ok()?;
    let text = String::from_utf8_lossy(&b[..n]);
    let text: String = text.chars().filter(|c| !c.is_control()).take(300).collect();
    (!text.is_empty()).then_some(text)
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

    #[test]
    fn trouble_that_passes_is_waited_out() {
        let dir = tempfile::tempdir().unwrap();
        let (_gs, mut gr) = create(dir.path()).unwrap();
        let (mut hs, _hr) = open(dir.path(), Arc::default()).unwrap();
        // As when the shared folder is away for a moment: opening again fails.
        let (to, away) = (dir.path().join(TO_GUEST), dir.path().join("away"));
        std::fs::rename(&to, &away).unwrap();
        let back = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1600));
            std::fs::rename(&away, &to).unwrap();
            hs.send(&Frame::new(Kind::Ping, 5, [])).unwrap();
        });
        assert_eq!(gr.recv().unwrap().stream, 5);
        back.join().unwrap();
    }

    fn lose(dir: &Path, name: &str, at: u64, len: usize) {
        let f = OpenOptions::new().write(true).open(dir.join(name)).unwrap();
        write_at(&f, &vec![0; len], at).unwrap();
    }

    /// `f` on a thread of its own, or a panic when it takes too long.
    fn soon<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(f()));
        rx.recv_timeout(Duration::from_secs(20)).expect("stuck")
    }

    #[test]
    fn a_lost_message_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let (mut gs, mut gr) = create(dir.path()).unwrap();
        let (_hs, mut hr) = open(dir.path(), Arc::default()).unwrap();
        gs.send(&Frame::new(Kind::Data, 7, vec![1; 5000])).unwrap();
        lose(dir.path(), TO_HOST, at(1), 6000);
        // Nothing more is sent. The guest only listens.
        std::thread::spawn(move || gr.recv());
        assert_eq!(soon(move || hr.recv().unwrap().stream), 7);
    }

    #[test]
    fn a_lost_confirmation_is_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let (mut gs, _gr) = create(dir.path()).unwrap();
        let (_hs, mut hr) = open(dir.path(), Arc::default()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(f) = hr.recv() {
                let _ = tx.send(f.stream);
            }
        });
        let ping = |i| Frame::new(Kind::Data, i, []);
        (0..SLOTS as u32).for_each(|i| gs.send(&ping(i)).unwrap());
        (0..SLOTS as u32).for_each(|i| assert_eq!(rx.recv().unwrap(), i));
        std::thread::sleep(Duration::from_millis(200));
        lose(dir.path(), TO_GUEST, 0, HEAD);
        soon(move || gs.send(&ping(64)).unwrap());
        assert_eq!(rx.recv().unwrap(), 64);
    }

    #[test]
    fn the_guest_says_why_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(last_word(dir.path()), None);
        leave_word(dir.path(), &format!("a\nb{}", "c".repeat(5000)));
        let word = last_word(dir.path()).unwrap();
        assert!(word.starts_with("abcc") && word.len() == 300);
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
