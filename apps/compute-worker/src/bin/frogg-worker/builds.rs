//! Build jobs on the PC's side. The PC only decides whether one may start, keeps toolchain packs as
//! files it never opens, and passes on bytes. What is in them matters only inside the sandbox.
use crate::{app::App, config, policy::Verdict, say};
use compute_worker::{
    builds::{hex, unhex, Header, Sha},
    frame::{Frame, Kind},
    session::{self, In, Msg, Out},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::Ordering,
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    time::{Instant, SystemTime},
};

/// Frames that may wait for the disk. Far more than the sender's window.
pub const QUEUE: usize = 1024;

/// The one build or CI job that may run.
pub struct Build {
    pub stream: u32,
    /// While the PC itself collects packs. Afterwards everything goes to the sandbox.
    pub inbox: Option<SyncSender<Vec<u8>>>,
    /// Set for a CI job: when to end it, whatever the hub says.
    pub until: Option<Instant>,
}

fn no(why: &str) -> io::Error {
    io::Error::other(why.to_string())
}

pub fn packs_dir() -> PathBuf {
    config::dir().join("packs")
}

fn cap_bytes(mb: u64) -> u64 {
    mb.saturating_mul(1 << 20)
}

impl App {
    pub fn open_build(self: &Arc<Self>, stream: u32, header: &[u8]) -> io::Result<()> {
        // Read again, so that turning it off counts at once.
        if !config::load().is_ok_and(|c| c.accept_builds) {
            return Err(no("builds are turned off on this PC"));
        }
        let header = Header::decode(header).ok_or_else(|| no("unreadable build request"))?;
        if let Verdict::Pause(why) = *self.verdict.lock().unwrap() {
            return Err(no(why));
        }
        let mut job = self.job.lock().unwrap();
        if job.build.is_some() {
            return Err(no("already running a build or CI job"));
        }
        if job.sandbox.is_some()
            && job.project.is_some_and(|p| p != header.project)
            && !job.streams.is_empty()
        {
            return Err(no("the sandbox is in use for another project"));
        }
        let (tx, bytes) = mpsc::sync_channel(QUEUE);
        job.build = Some(Build {
            stream,
            inbox: Some(tx),
            until: None,
        });
        drop(job);
        say!("build job started");
        let app = self.clone();
        std::thread::spawn(move || {
            let first = Frame::new(Kind::Build, stream, header.encode());
            if let Err(e) = app.begin(Some(header.project), &header.packs, first, bytes) {
                if app.end_build(Some(stream)) {
                    say!("refused a build: {e}");
                    app.reply(&Frame::new(Kind::Close, stream, e.to_string()));
                }
            }
        });
        Ok(())
    }

    /// Forgets the build, whichever it is with `None`. True when there was one.
    pub fn end_build(&self, stream: Option<u32>) -> bool {
        let mut job = self.job.lock().unwrap();
        let ours = |b: &Build| stream.is_none() || stream == Some(b.stream);
        let ended = job.build.as_ref().is_some_and(ours) && self.finish(&mut job).is_some();
        if ended {
            job.last_used = Instant::now();
        }
        ended
    }

    /// Collects the packs, then starts the job with `first`. A CI job has no project.
    pub fn begin(
        self: &Arc<Self>,
        project: Option<Sha>,
        packs: &[(Sha, u64)],
        first: Frame,
        bytes: mpsc::Receiver<Vec<u8>>,
    ) -> io::Result<()> {
        let stream = first.stream;
        let mine = |b: &Option<Build>| b.as_ref().is_some_and(|b| b.stream == stream);
        let mut job = self.job.lock().unwrap();
        if job.sandbox.is_some() && job.project.is_some_and(|p| Some(p) != project) {
            if !job.streams.is_empty() {
                return Err(no("the sandbox is in use for another project"));
            }
            say!("another project: starting over with a clean sandbox");
            self.take_down(&mut job);
        }
        let fresh = job.sandbox.is_none();
        drop(job);
        // Files added now are invisible to a sandbox that already runs; it asks for them itself.
        if fresh {
            let app = self.clone();
            let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
            let (out, mut input) = session::start(
                move || bytes.recv().map_err(gone),
                move |m| {
                    app.reply(&Frame::new(Kind::Data, stream, m));
                    Ok(())
                },
            );
            let cap = cap_bytes(self.config.lock().unwrap().pack_cache_mb);
            keep(&packs_dir(), packs, cap, &out, &mut input)?;
        }
        let mut job = self.job.lock().unwrap();
        if !mine(&job.build) {
            return Err(no("cancelled"));
        }
        let cpu = match *self.verdict.lock().unwrap() {
            Verdict::Run { cpu, .. } => cpu,
            Verdict::Pause(why) => return Err(no(why)),
        };
        self.start_sandbox(&mut job, cpu)?;
        job.project = project;
        job.build.as_mut().unwrap().inbox = None;
        self.connects.store(project.is_none(), Ordering::Relaxed);
        job.sandbox.as_mut().unwrap().send(&first)
    }
}

/// Whole and unchanged since it was written.
fn intact(file: &Path, sha: &Sha) -> bool {
    let mut h = Sha256::new();
    let read = fs::File::open(file).and_then(|mut f| io::copy(&mut f, &mut h));
    read.is_ok() && h.finalize()[..] == *sha
}

/// Makes sure the packs are on disk, asking for those that aren't. A pack too big for the cache is
/// left out; the sandbox asks for it.
fn keep(dir: &Path, packs: &[(Sha, u64)], cap: u64, out: &Out, input: &mut In) -> io::Result<()> {
    // One just cancelled may still be tidying up.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    fs::create_dir_all(dir)?;
    let wanted: Vec<Sha> = packs.iter().map(|p| p.0).collect();
    for (i, (sha, size)) in packs.iter().enumerate() {
        let file = dir.join(hex(sha));
        if intact(&file, sha) {
            // Marks it as used just now, for `make_room`.
            let _ = fs::File::options()
                .append(true)
                .open(&file)
                .and_then(|f| f.set_modified(SystemTime::now()));
            continue;
        }
        let _ = fs::remove_file(&file);
        if !make_room(dir, &wanted, *size, cap)? {
            continue;
        }
        say!("receiving a tool pack, {} MB", size >> 20);
        out.send(Msg::NeedPack, &[i as u8])?;
        let part = dir.join("incoming.part");
        let done = receive(&part, sha, *size, input);
        if let Err(e) = done.and_then(|()| fs::rename(&part, &file)) {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    }
    Ok(())
}

fn receive(part: &Path, sha: &Sha, size: u64, input: &mut In) -> io::Result<()> {
    let mut f = fs::File::create(part)?;
    let (mut h, mut n) = (Sha256::new(), 0u64);
    let mut from = input.bulk();
    let mut b = vec![0; session::CHUNK];
    loop {
        let got = from.read(&mut b)?;
        if got == 0 {
            break;
        }
        n += got as u64;
        if n > size {
            return Err(no("a pack is larger than announced"));
        }
        h.update(&b[..got]);
        f.write_all(&b[..got])?;
    }
    if n != size || h.finalize()[..] != *sha {
        return Err(no("a pack arrived damaged"));
    }
    Ok(())
}

/// Deletes the packs unused for longest until `size` more bytes fit under `cap`. False, and
/// nothing deleted, when they can't.
fn make_room(dir: &Path, wanted: &[Sha], size: u64, cap: u64) -> io::Result<bool> {
    let (mut old, mut used, mut fixed) = (Vec::new(), 0u64, 0u64);
    for e in fs::read_dir(dir)?.flatten() {
        let (name, m) = (e.file_name(), e.metadata()?);
        used += m.len();
        let sha = name.to_str().and_then(unhex);
        if sha.is_some_and(|s| wanted.contains(&s)) {
            fixed += m.len();
        } else {
            old.push((m.modified()?, m.len(), e.path()));
        }
    }
    if fixed.saturating_add(size) > cap {
        return Ok(false);
    }
    old.sort();
    for (_, len, path) in old {
        if used + size <= cap {
            break;
        }
        fs::remove_file(path)?;
        used -= len;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn put(dir: &Path, sha: u8, len: usize, age: u64) {
        let p = dir.join(hex(&[sha; 32]));
        fs::write(&p, vec![0; len]).unwrap();
        let t = SystemTime::now() - Duration::from_secs(age);
        let f = fs::File::options().append(true).open(p).unwrap();
        f.set_modified(t).unwrap();
    }

    #[test]
    fn the_cache_drops_the_oldest_packs_and_never_grows_past_its_cap() {
        let d = tempfile::tempdir().unwrap();
        let has = |n: u8| d.path().join(hex(&[n; 32])).exists();
        for (sha, age) in [(1, 30), (2, 20), (3, 10)] {
            put(d.path(), sha, 100, age);
        }
        assert!(make_room(d.path(), &[[1; 32]], 100, 300).unwrap());
        assert!(has(1) && !has(2) && has(3));
        assert!(!make_room(d.path(), &[[1; 32]], 250, 300).unwrap());
        assert!(!make_room(d.path(), &[], u64::MAX, 300).unwrap());
        assert!(has(1) && has(3));
    }

    /// Runs `keep` against a client that sends `data` for whatever is asked.
    fn cache(dir: &Path, header: &Header, data: &'static [u8]) -> io::Result<()> {
        let (to_host, from_client) = mpsc::channel::<Vec<u8>>();
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        let (out, mut input) = session::start(
            move || from_client.recv().map_err(gone),
            move |m| {
                if m[0] == Msg::NeedPack as u8 {
                    to_host.send(session::encode(Msg::Chunk, data)).unwrap();
                    to_host.send(session::encode(Msg::End, &[])).unwrap();
                }
                Ok(())
            },
        );
        keep(dir, &header.packs, 1000, &out, &mut input)
    }

    #[test]
    fn keeps_a_pack_only_when_it_is_what_was_announced() {
        let d = tempfile::tempdir().unwrap();
        let sha: Sha = Sha256::digest(b"pack").into();
        let header = |size| Header {
            project: [0; 32],
            packs: vec![(sha, size)],
        };
        let file = d.path().join(hex(&sha));
        assert!(cache(d.path(), &header(4), b"evil").is_err());
        assert!(cache(d.path(), &header(3), b"pack").is_err());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 0);
        cache(d.path(), &header(4), b"pack").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"pack");
        // Changed on disk: fetched again.
        fs::write(&file, b"evil").unwrap();
        cache(d.path(), &header(4), b"pack").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"pack");
        // Too big for the cache: left to the sandbox.
        let big = Header {
            project: [0; 32],
            packs: vec![([9; 32], 5000)],
        };
        cache(d.path(), &big, b"").unwrap();
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }
}
