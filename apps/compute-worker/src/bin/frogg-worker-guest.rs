//! Runs inside the sandbox: starts Playwright's server and connects streams from the host to it.
//! Also runs build jobs (`compute_worker::builds`) and CI jobs (`compute_worker::runs`).
//! Usage: frogg-worker-guest <runtime folder> <channel folder> <work folder> <packs folder>
use compute_worker::{
    builds::{self, guest::Builds},
    frame::{Frame, Kind, MAX_DATA},
    net::Table,
    outbox::{Drain, Outbox},
    playwright, ring,
};
use std::{
    collections::{HashMap, HashSet},
    io::{self, BufRead, Read},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU16, AtomicU8, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

static CHANNEL: OnceLock<PathBuf> = OnceLock::new();

/// The worker reads the reason from a file, since the channel may be what broke.
fn fail(why: &str) -> ! {
    let why = format!("{why}{}", memory());
    if let Some(c) = CHANNEL.get() {
        ring::leave_word(c, &why);
    }
    eprintln!("{why}");
    std::process::exit(1);
}

#[cfg(windows)]
fn memory() -> String {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of_val(&m) as u32;
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return String::new();
    }
    let mb = |b: u64| b >> 20;
    format!(
        "; sandbox memory free: {} of {} MB, with page file {} of {} MB",
        mb(m.ullAvailPhys),
        mb(m.ullTotalPhys),
        mb(m.ullAvailPageFile),
        mb(m.ullTotalPageFile)
    )
}
#[cfg(not(windows))]
fn memory() -> String {
    String::new()
}

type Streams = Arc<Mutex<HashMap<u32, Drain>>>;

/// For a browser server that reads slower than its client sends.
const UNREAD: usize = 64 << 20;

/// Playwright's own server, for clients of its version. Started again when it ends: that costs its
/// clients their browsers, but not the other server's, and not a CI job or build beside it.
struct Server {
    version: String,
    folder: PathBuf,
    runtime: PathBuf,
    /// 0 while it isn't running. Windows takes 2 s to refuse a connection to a closed port.
    port: AtomicU16,
}

/// A server that can't stay up this many times in a row won't.
const TRIES: u32 = 5;
const STARTING: Duration = Duration::from_secs(60);
/// How long a new browser waits for a server that is being started again.
const RESTART: Duration = Duration::from_secs(20);

impl Server {
    fn spawn(&self, log: &Outbox, limit: &cpu::Limit) -> io::Result<Child> {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let node = self
            .runtime
            .join(if cfg!(windows) { "node.exe" } else { "node" });
        // `--unsafe` lets the client pick browser flags (GPU choice). The sandbox is the boundary.
        let mut child = Command::new(node)
            .arg(self.folder.join("cli.js"))
            .args(["run-server", "--unsafe", "--host", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .env("PLAYWRIGHT_BROWSERS_PATH", self.runtime.join("browsers"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let _ = limit.add(&child);
        let out = child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>);
        let err = child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>);
        for pipe in [out, err].into_iter().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    let mut b = line.into_bytes();
                    b.truncate(2000);
                    let _ = log.send(Frame::new(Kind::Log, 0, b));
                }
            });
        }
        let t = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if child.try_wait()?.is_some() || t.elapsed() > STARTING {
                let _ = child.kill();
                let why = format!("the Playwright {} server did not start", self.version);
                return Err(io::Error::other(why));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.port.store(port, Ordering::SeqCst);
        Ok(child)
    }

    /// Never returns while the server can be kept up.
    fn keep(&self, mut child: Child, log: &Outbox, limit: &cpu::Limit) -> String {
        let mut short = 0;
        loop {
            let t = Instant::now();
            let how = child
                .wait()
                .map_or_else(|e| e.to_string(), |s| s.to_string());
            self.port.store(0, Ordering::SeqCst);
            short = if t.elapsed() < STARTING { short + 1 } else { 1 };
            if short >= TRIES {
                return format!("the browser server keeps stopping ({how})");
            }
            let text = format!("the browser server stopped ({how}), starting it again");
            let _ = log.push(Frame::new(Kind::Log, 0, text));
            child = match self.spawn(log, limit) {
                Ok(c) => c,
                Err(e) => return e.to_string(),
            };
        }
    }
}

/// Connects a stream to a browser server and passes on what the client sent so far.
fn connect(id: u32, port: u16, head: &[u8], tx: &Outbox, streams: &Streams) -> io::Result<()> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    s.set_nodelay(true)?;
    let to = Drain::new(s.try_clone()?, UNREAD);
    to.push(head);
    streams.lock().unwrap().insert(id, to);
    let (tx, streams) = (tx.clone(), streams.clone());
    std::thread::spawn(move || {
        let mut b = vec![0; MAX_DATA];
        while let Ok(n @ 1..) = s.read(&mut b) {
            if tx.send(Frame::new(Kind::Data, id, &b[..n])).is_err() {
                break;
            }
        }
        if let Some(d) = streams.lock().unwrap().remove(&id) {
            d.cut();
        }
        let _ = tx.push(Frame::new(Kind::Close, id, []));
    });
    Ok(())
}

fn main() {
    if builds::helper().is_some() {
        std::process::exit(1);
    }
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(runtime), Some(channel), Some(work), Some(packs)) =
        (args.next(), args.next(), args.next(), args.next())
    else {
        eprintln!("usage: frogg-worker-guest <runtime> <channel> <work> <packs>");
        std::process::exit(2);
    };
    let _ = CHANNEL.set(channel.clone());
    if std::env::var_os(compute_worker::HOST).is_some() {
        // Without a sandbox, the worker first puts this program where it can end all it starts.
        let mut go = String::new();
        if io::stdin().lock().read_line(&mut go).is_err() || go != "go\n" {
            std::process::exit(1);
        }
    }
    let shown = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        ring::leave_word(
            CHANNEL.get().unwrap(),
            &format!("a fault in the helper: {p}"),
        );
        shown(p);
    }));
    if let Err(e) = serve(runtime, channel, work, packs) {
        fail(&e.to_string());
    }
}

fn serve(runtime: PathBuf, channel: PathBuf, work: PathBuf, packs: PathBuf) -> io::Result<()> {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1)
    };
    let started = Instant::now();
    let limit = Arc::new(cpu::Limit::new());
    let percent = Arc::new(AtomicU8::new(50));
    // Only the threads that bring data may wait for room in it; this one, which reads what the PC
    // sends, never does.
    let tx = Outbox::default();
    let mut servers = Vec::new();
    for (version, folder) in playwright::versions(&runtime) {
        let server = Arc::new(Server {
            version,
            folder,
            runtime: runtime.clone(),
            port: AtomicU16::new(0),
        });
        let (s, log, l) = (server.clone(), tx.clone(), limit.clone());
        servers.push((server, std::thread::spawn(move || s.spawn(&log, &l))));
    }
    if servers.is_empty() {
        return Err(io::Error::other("the runtime folder has no Playwright"));
    }
    let mut ports = Vec::new();
    for (server, started) in servers {
        let child = started.join().map_err(|_| io::Error::other("a fault"))??;
        ports.push(server.clone());
        let (log, l) = (tx.clone(), limit.clone());
        std::thread::spawn(move || fail(&server.keep(child, &log, &l)));
    }

    let (mut to_host, mut from_host) = ring::create(&channel)?;
    let rx = tx.clone();
    std::thread::spawn(move || {
        while let Some(f) = rx.recv() {
            let before = to_host.rescued;
            if let Err(e) = to_host.send(&f) {
                fail(&format!("{e}"));
            }
            if to_host.rescued != before {
                let text = "the channel stalled and recovered";
                let _ = to_host.send(&Frame::new(Kind::Log, 0, text));
            }
        }
    });
    let _ = tx.send(Frame::new(
        Kind::Log,
        0,
        format!(
            "browser server ready in {} ms",
            started.elapsed().as_millis()
        ),
    ));
    let l = limit.clone();
    let to_hub = tx.clone();
    let net = Table::new(move |f| to_hub.send(f));
    let mut builds = Builds::new(
        work,
        packs,
        tx.clone(),
        percent.clone(),
        Arc::new(move |c| l.add(c)),
        net.clone(),
    );
    let streams: Streams = Arc::default();
    let opening: Arc<Mutex<HashSet<u32>>> = Arc::default();
    // Streams whose request hasn't come in full, so that it isn't known which server they need.
    let mut heads: HashMap<u32, Vec<u8>> = HashMap::new();
    loop {
        let f = from_host
            .recv()
            .unwrap_or_else(|e| fail(&format!("reading from the PC: {e}")));
        match f.kind {
            Kind::Open => {
                heads.insert(f.stream, Vec::new());
            }
            Kind::Build => builds.open(f.stream, &f.data),
            Kind::Run => builds.open_run(f.stream, &f.data),
            // The hub never asks for a connection, only the job does.
            Kind::Net => drop(net.handle(&f)),
            Kind::Data if builds.data(&f) => {}
            Kind::Close if builds.close(f.stream) => {}
            Kind::Data if heads.contains_key(&f.stream) => {
                let head = heads.get_mut(&f.stream).unwrap();
                head.extend_from_slice(&f.data);
                if !playwright::whole(head) && head.len() < playwright::MAX_HEAD {
                    continue;
                }
                let head = heads.remove(&f.stream).unwrap();
                // One it doesn't have gets the newest, which tells the client so.
                let asked = playwright::asked(&head);
                let same = ports.iter().find(|s| Some(&s.version) == asked.as_ref());
                let server = same.or(ports.last()).unwrap().clone();
                opening.lock().unwrap().insert(f.stream);
                let (id, tx) = (f.stream, tx.clone());
                let (streams, opening) = (streams.clone(), opening.clone());
                // Nothing more comes for it before the server has answered.
                std::thread::spawn(move || {
                    let until = Instant::now() + RESTART;
                    loop {
                        // Held until it is among the streams, so that a `Close` finds it in one place.
                        let mut opening = opening.lock().unwrap();
                        if !opening.contains(&id) {
                            return;
                        }
                        let port = server.port.load(Ordering::SeqCst);
                        let done = match port {
                            0 => Err(io::ErrorKind::ConnectionRefused.into()),
                            _ => connect(id, port, &head, &tx, &streams),
                        };
                        if done.is_ok() || Instant::now() > until {
                            opening.remove(&id);
                            if done.is_err() {
                                let _ = tx.push(Frame::new(Kind::Close, id, []));
                            }
                            return;
                        }
                        drop(opening);
                        std::thread::sleep(Duration::from_millis(100));
                    }
                });
            }
            Kind::Data => {
                if let Some(s) = streams.lock().unwrap().get(&f.stream) {
                    s.push(&f.data);
                }
            }
            Kind::Close => {
                heads.remove(&f.stream);
                opening.lock().unwrap().remove(&f.stream);
                if let Some(s) = streams.lock().unwrap().remove(&f.stream) {
                    s.cut();
                }
            }
            Kind::Reset => {
                builds.reset();
                net.close_all();
                heads.clear();
                opening.lock().unwrap().clear();
                for (_, s) in streams.lock().unwrap().drain() {
                    s.cut();
                }
            }
            Kind::Cpu => {
                let to = f.data.first().copied().unwrap_or(50).clamp(5, 100);
                percent.store(to, Ordering::Relaxed);
                let text = match limit.set(to) {
                    Ok(()) => format!("CPU limit now {to}%"),
                    Err(e) => format!("could not set the CPU limit: {e}"),
                };
                let _ = tx.push(Frame::new(Kind::Log, 0, text));
            }
            _ => {}
        }
    }
}

#[cfg(windows)]
mod cpu {
    use std::{io, os::windows::io::AsRawHandle, process::Child};
    use windows_sys::Win32::System::JobObjects::*;

    /// Hard CPU cap over the browser server, builds and everything they start.
    pub struct Limit(isize);
    impl Limit {
        pub fn new() -> Self {
            Self(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) } as isize)
        }
        pub fn add(&self, child: &Child) -> io::Result<()> {
            match unsafe { AssignProcessToJobObject(self.0 as _, child.as_raw_handle() as _) } {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        }
        pub fn set(&self, percent: u8) -> io::Result<()> {
            let mut info: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { std::mem::zeroed() };
            info.ControlFlags =
                JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            info.Anonymous.CpuRate = u32::from(percent) * 100;
            let ok = unsafe {
                SetInformationJobObject(
                    self.0 as _,
                    JobObjectCpuRateControlInformation,
                    std::ptr::from_ref(&info).cast(),
                    size_of_val(&info) as u32,
                )
            };
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(not(windows))]
mod cpu {
    pub struct Limit;
    impl Limit {
        pub fn new() -> Self {
            Self
        }
        pub fn add(&self, _: &std::process::Child) -> std::io::Result<()> {
            Ok(())
        }
        /// The worker limits the sandbox from outside.
        pub fn set(&self, _: u8) -> std::io::Result<()> {
            match cfg!(all(target_os = "linux", not(feature = "dev-no-sandbox"))) {
                true => Ok(()),
                false => Err(std::io::Error::other("not built for this system yet")),
            }
        }
    }
}
