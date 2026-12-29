//! Runs build and CI jobs inside the sandbox, one at a time. It belongs to one project, so what
//! a build leaves behind (sources, `target`, unpacked crates) speeds up the next one.
use super::{hex, process::Running, Header, Job, Sha, Source};
use crate::{
    frame::{Frame, Kind},
    net::Table,
    pack, runs,
    session::{self, BulkIn, In, Msg, Out},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc::{self, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

/// Frames a build may have waiting. Far more than its window; a sender past it is broken.
const QUEUE: usize = 1024;

pub type Limit = Arc<dyn Fn(&Child) -> io::Result<()> + Send + Sync>;

enum What {
    Build(Header),
    Run(runs::Header),
}

struct Start {
    stream: u32,
    what: What,
    bytes: mpsc::Receiver<Vec<u8>>,
}

pub struct Builds {
    start: mpsc::Sender<Start>,
    streams: HashMap<u32, SyncSender<Vec<u8>>>,
}

impl Builds {
    /// `work` is this module's own folder. `percent` is the CPU limit, to choose how many jobs
    /// cargo runs. `net` is for CI jobs only.
    pub fn new(
        work: PathBuf,
        packs: PathBuf,
        frames: SyncSender<Frame>,
        percent: Arc<AtomicU8>,
        limit: Limit,
        net: Arc<Table>,
    ) -> Self {
        let (start, starts) = mpsc::channel::<Start>();
        std::thread::spawn(move || {
            let mut place = Place {
                work,
                packs,
                percent,
                limit,
                project: None,
                unpacked: HashSet::new(),
                sources: BTreeSet::new(),
            };
            for s in starts {
                let (stream, tx) = (s.stream, frames.clone());
                let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
                let (out, input) = session::start(
                    move || s.bytes.recv().map_err(gone),
                    move |m| {
                        let f = Frame::new(Kind::Data, stream, m);
                        tx.send(f)
                            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
                    },
                );
                let done = match &s.what {
                    What::Build(h) => place.run(h, &out, input, &frames),
                    What::Run(h) => {
                        let around = runs::guest::Around {
                            work: &place.work,
                            packs: &place.packs,
                            limit: &place.limit,
                            log: &frames,
                            net: &net,
                            parallel: place.parallel(),
                        };
                        runs::guest::run(h, &around, &out, input)
                    }
                };
                if let Err(e) = done {
                    let _ = out.text(Msg::Refused, &e.to_string());
                }
                let _ = frames.send(Frame::new(Kind::Close, stream, []));
            }
        });
        Self {
            start,
            streams: HashMap::new(),
        }
    }

    pub fn open(&mut self, stream: u32, header: &[u8]) {
        if let Some(h) = Header::decode(header) {
            self.start(stream, What::Build(h));
        }
    }

    pub fn open_run(&mut self, stream: u32, header: &[u8]) {
        if let Some(h) = runs::Header::decode(header) {
            self.start(stream, What::Run(h));
        }
    }

    fn start(&mut self, stream: u32, what: What) {
        let (tx, bytes) = mpsc::sync_channel(QUEUE);
        self.streams.insert(stream, tx);
        let _ = self.start.send(Start {
            stream,
            what,
            bytes,
        });
    }

    /// True when the stream is a build's. Never waits.
    pub fn data(&mut self, f: &Frame) -> bool {
        let Some(tx) = self.streams.get(&f.stream) else {
            return false;
        };
        if tx.try_send(f.data.clone()).is_err() {
            self.streams.remove(&f.stream);
        }
        true
    }

    /// Ends the build; dropping its sender is what stops it.
    pub fn close(&mut self, stream: u32) -> bool {
        self.streams.remove(&stream).is_some()
    }

    pub fn reset(&mut self) {
        self.streams.clear();
    }
}

fn refuse(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// Lets Windows handle paths over 260 characters, which crates have.
pub fn long(p: &Path) -> PathBuf {
    if cfg!(windows) && p.is_absolute() {
        format!(r"\\?\{}", p.display()).replace('/', "\\").into()
    } else {
        p.into()
    }
}

struct HashRead<R> {
    from: R,
    hash: Sha256,
}
impl<R: Read> Read for HashRead<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(b)?;
        self.hash.update(&b[..n]);
        Ok(n)
    }
}

fn sha_of(p: &Path) -> io::Result<String> {
    let mut h = Sha256::new();
    io::copy(&mut fs::File::open(p)?, &mut h)?;
    Ok(hex(&h.finalize()))
}

fn write(root: &Path, e: &pack::Entry, mut data: impl Read) -> io::Result<()> {
    let to = long(&root.join(pack::inside(&e.path).ok_or_else(|| refuse("unusable path"))?));
    fs::create_dir_all(to.parent().unwrap())?;
    if to.is_dir() {
        fs::remove_dir_all(&to)?;
    }
    let n = io::copy(&mut data, &mut fs::File::create(&to)?)?;
    if n != e.size {
        return Err(refuse(format!("{} arrived incomplete", e.path)));
    }
    #[cfg(unix)]
    fs::set_permissions(
        &to,
        std::os::unix::fs::PermissionsExt::from_mode(if e.exec { 0o755 } else { 0o644 }),
    )?;
    Ok(())
}

fn unpack(from: impl Read, root: &Path) -> io::Result<u64> {
    let mut all = pack::Reader::new(zstd::Decoder::new(from)?);
    let mut n = 0;
    while let Some(e) = all.entry()? {
        write(root, &e, all.data())?;
        n += 1;
    }
    Ok(n)
}

struct Place {
    work: PathBuf,
    packs: PathBuf,
    percent: Arc<AtomicU8>,
    limit: Limit,
    project: Option<Sha>,
    unpacked: HashSet<Sha>,
    /// Files the last build got, so ones deleted since are deleted here too.
    sources: BTreeSet<String>,
}

impl Place {
    fn parallel(&self) -> usize {
        parallel(self.percent.load(Ordering::Relaxed), memory_gb())
    }

    fn run(
        &mut self,
        header: &Header,
        out: &Out,
        mut input: In,
        log: &SyncSender<Frame>,
    ) -> io::Result<()> {
        // The PC resets the sandbox between projects. Check it here too.
        if *self.project.get_or_insert(header.project) != header.project {
            return Err(refuse("this sandbox belongs to another project"));
        }
        out.send(Msg::NeedJob, &[])?;
        let job: Job = {
            let mut b = input.bulk();
            let job = serde_json::from_reader(zstd::Decoder::new(&mut b)?)?;
            b.finish()?;
            job
        };
        if job.command.is_empty() {
            return Err(refuse("no command"));
        }
        let sources = self.work.join("s");
        let dir = match job.dir.as_str() {
            "" => sources.clone(),
            d => sources.join(pack::inside(d).ok_or_else(|| refuse("unusable folder"))?),
        };
        let tools = match job.toolchain {
            Some(i) => {
                let sha = header
                    .packs
                    .get(i as usize)
                    .ok_or_else(|| refuse("no such pack"))?
                    .0;
                let to = self.work.join(format!("t{}", hex(&sha[..4])));
                self.pack(i, sha, &to, out, &mut input)?;
                Some(programs(&to))
            }
            None => None,
        };
        let crates = self.work.join("r");
        if let Some(i) = job.crates {
            let sha = header
                .packs
                .get(i as usize)
                .ok_or_else(|| refuse("no such pack"))?
                .0;
            self.pack(i, sha, &crates, out, &mut input)?;
        }
        self.receive(&job.files, &sources, out, &mut input)?;
        fs::create_dir_all(&dir)?;
        let home = self.home(&crates)?;

        let line = job.command.join(" ");
        let _ = log.send(Frame::new(
            Kind::Log,
            0,
            format!("build: {}", line.chars().take(300).collect::<String>()),
        ));
        let began = Instant::now();
        let mut path = tools.unwrap_or_default();
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let path = std::env::join_paths(path).map_err(io::Error::other)?;
        let jobs = self.parallel();
        let env = |c: &mut Command| {
            c.env("PATH", &path)
                .env("CARGO_HOME", &home)
                .env("CARGO_NET_OFFLINE", "true")
                .env("CARGO_BUILD_JOBS", jobs.to_string())
                .envs(&job.env);
        };
        let mut running = Running::start(&job.command, &dir, env, &*self.limit)?;
        let pumps = [
            pump(running.child.stdout.take(), Msg::Out, out),
            pump(running.child.stderr.take(), Msg::Err, out),
        ];
        let status = loop {
            if out.is_closed() {
                running.end();
                let _ = log.send(Frame::new(Kind::Log, 0, "build cancelled"));
                return Ok(());
            }
            if let Some(s) = running.child.try_wait()? {
                break s;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        running.end();
        pumps.into_iter().for_each(|p| drop(p.join()));
        let code = status.code().unwrap_or(1);
        let _ = log.send(Frame::new(
            Kind::Log,
            0,
            format!(
                "build ended with code {code} after {} s",
                began.elapsed().as_secs()
            ),
        ));
        out.send(Msg::Exit, &code.to_le_bytes())?;
        let mut zip = pack::Writer::new(zstd::Encoder::new(out.bulk(), 3)?);
        for o in &job.outputs {
            let from = dir.join(pack::inside(o).ok_or_else(|| refuse("unusable output path"))?);
            // Not there: the client says so.
            if from.symlink_metadata().is_ok() {
                zip.tree(&long(&from), o)?;
            }
        }
        zip.finish()?.finish()?.finish()?;
        // Stay until the client has it all: it closes the session.
        while input.recv().is_ok() {}
        Ok(())
    }

    /// Unpacks a pack once.
    fn pack(
        &mut self,
        index: u8,
        sha: Sha,
        to: &Path,
        out: &Out,
        input: &mut In,
    ) -> io::Result<()> {
        if self.unpacked.contains(&sha) {
            return Ok(());
        }
        let done = fetch(&self.packs, index, sha, to, out, input)?;
        self.unpacked.insert(sha);
        out.text(Msg::Note, &done)
    }

    fn receive(
        &mut self,
        files: &[Source],
        root: &Path,
        out: &Out,
        input: &mut In,
    ) -> io::Result<()> {
        if files.len() > session::CHUNK * 8 {
            return Err(refuse("too many source files"));
        }
        let mut need = vec![0u8; files.len().div_ceil(8)];
        let mut now = BTreeSet::new();
        for (i, f) in files.iter().enumerate() {
            let p = pack::inside(&f.path).ok_or_else(|| refuse("unusable source path"))?;
            let p = long(&root.join(p));
            let same = fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() == f.size)
                && sha_of(&p).is_ok_and(|s| s == f.sha);
            if !same {
                need[i / 8] |= 1 << (i % 8);
            }
            now.insert(f.path.clone());
        }
        for old in self.sources.difference(&now) {
            if let Some(p) = pack::inside(old) {
                let _ = fs::remove_file(long(&root.join(p)));
            }
        }
        self.sources = now;
        out.send(Msg::NeedFiles, &need)?;
        let mut b = input.bulk();
        unpack(&mut b, root)?;
        b.finish()
    }

    /// Cargo's own folder, told to take crates from the pack.
    fn home(&self, crates: &Path) -> io::Result<PathBuf> {
        let home = self.work.join("h");
        fs::create_dir_all(&home)?;
        if crates.is_dir() {
            let dir = serde_json::to_string(&crates.to_string_lossy())?;
            fs::write(
                home.join("config.toml"),
                format!("[source.crates-io]\nreplace-with = \"frogg\"\n[source.frogg]\nlocal-registry = {dir}\n"),
            )?;
        }
        Ok(home)
    }
}

/// Where a toolchain keeps its programs. Rust for windows-gnu has a linker and `dlltool` of its own,
/// but only finds the linker by itself.
fn programs(toolchain: &Path) -> Vec<PathBuf> {
    let targets = fs::read_dir(toolchain.join("lib").join("rustlib"));
    let own = targets.into_iter().flatten().flatten();
    let own = own.map(|t| t.path().join("bin").join("self-contained"));
    std::iter::once(toolchain.join("bin"))
        .chain(own.filter(|p| p.is_dir()))
        .collect()
}

/// Unpacks a pack and says so. Takes it from the folder shared by the PC, or asks for it.
pub fn fetch(
    packs: &Path,
    index: u8,
    sha: Sha,
    to: &Path,
    out: &Out,
    input: &mut In,
) -> io::Result<String> {
    let t = Instant::now();
    let (n, how) = match fs::File::open(packs.join(hex(&sha))) {
        Ok(f) => (checked(io::BufReader::new(f), sha, to)?, "kept on the PC"),
        Err(_) => {
            out.send(Msg::NeedPack, &[index])?;
            let mut b: BulkIn = input.bulk();
            let n = checked(&mut b, sha, to)?;
            b.finish()?;
            (n, "sent")
        }
    };
    let took = t.elapsed().as_secs_f32();
    Ok(format!("unpacked {n} tool files in {took:.1} s ({how})"))
}

fn checked(from: impl Read, sha: Sha, to: &Path) -> io::Result<u64> {
    let mut from = HashRead {
        from,
        hash: Sha256::new(),
    };
    let done = unpack(&mut from, to);
    if done.is_ok() {
        io::copy(&mut from, &mut io::sink())?;
        if from.hash.finalize()[..] == sha {
            return done;
        }
    }
    // Never build with half a toolchain.
    let _ = fs::remove_dir_all(long(to));
    done.and(Err(refuse("a pack arrived damaged")))
}

pub fn pump(
    from: Option<impl Read + Send + 'static>,
    kind: Msg,
    out: &Out,
) -> std::thread::JoinHandle<()> {
    let out = out.clone();
    std::thread::spawn(move || {
        let Some(mut from) = from else { return };
        let mut b = vec![0; session::CHUNK];
        while let Ok(n @ 1..) = from.read(&mut b) {
            if out.send(kind, &b[..n]).is_err() {
                break;
            }
        }
    })
}

/// More compilers than the CPU limit can feed only use memory, about 1 GB each.
fn parallel(percent: u8, memory_gb: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    (cores * usize::from(percent) / 100).clamp(1, memory_gb.max(1))
}

#[cfg(windows)]
fn memory_gb() -> usize {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of_val(&m) as u32;
    unsafe { GlobalMemoryStatusEx(&mut m) };
    (m.ullTotalPhys >> 30) as usize
}
#[cfg(not(windows))]
fn memory_gb() -> usize {
    4
}
