//! Runs inside the sandbox: starts Playwright's server and connects streams from the host to it.
//! Also runs build jobs (`compute_worker::builds`) and CI jobs (`compute_worker::runs`).
//! Usage: frogg-worker-guest <runtime folder> <channel folder> <work folder> <packs folder>
use compute_worker::{
    builds::{self, guest::Builds},
    frame::{Frame, Kind, MAX_DATA},
    net::Table,
    playwright, ring,
};
use std::{
    collections::HashMap,
    io::{self, BufRead, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicU8, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// The worker reads the reason from this process's output, since the channel may be what broke.
fn fail(why: &str) -> ! {
    println!("{why}{}", memory());
    let _ = io::stdout().flush();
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

type Streams = Arc<Mutex<HashMap<u32, TcpStream>>>;

/// Playwright's own server, for clients of its version.
struct Server {
    version: String,
    port: u16,
    child: Child,
}

impl Server {
    fn start(runtime: &Path, version: String, folder: &Path) -> io::Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let node = runtime.join(if cfg!(windows) { "node.exe" } else { "node" });
        // `--unsafe` lets the client pick browser flags (GPU choice). The sandbox is the boundary.
        let child = Command::new(node)
            .arg(folder.join("cli.js"))
            .args(["run-server", "--unsafe", "--host", "127.0.0.1", "--port"])
            .arg(port.to_string())
            .env("PLAYWRIGHT_BROWSERS_PATH", runtime.join("browsers"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        Ok(Self {
            version,
            port,
            child,
        })
    }
}

/// Connects a stream to a browser server and passes on what the client sent so far.
fn connect(
    id: u32,
    port: u16,
    head: &[u8],
    tx: &mpsc::SyncSender<Frame>,
    streams: &Streams,
) -> io::Result<()> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    s.set_nodelay(true)?;
    s.write_all(head)?;
    streams.lock().unwrap().insert(id, s.try_clone()?);
    let (tx, streams) = (tx.clone(), streams.clone());
    std::thread::spawn(move || {
        let mut b = vec![0; MAX_DATA];
        while let Ok(n @ 1..) = s.read(&mut b) {
            if tx.send(Frame::new(Kind::Data, id, &b[..n])).is_err() {
                break;
            }
        }
        streams.lock().unwrap().remove(&id);
        let _ = tx.send(Frame::new(Kind::Close, id, []));
    });
    Ok(())
}

fn main() -> io::Result<()> {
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
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::Media::timeBeginPeriod(1)
    };
    let started = Instant::now();
    let mut servers = Vec::new();
    for (version, folder) in playwright::versions(&runtime) {
        servers.push(Server::start(&runtime, version, &folder)?);
    }
    if servers.is_empty() {
        return Err(io::Error::other("the runtime folder has no Playwright"));
    }
    let limit = Arc::new(cpu::Limit::new());
    for s in &servers {
        // Before a limit is set, nothing runs in it that would need one.
        let _ = limit.add(&s.child);
    }
    let percent = Arc::new(AtomicU8::new(50));

    let (tx, rx) = mpsc::sync_channel::<Frame>(16);
    for s in &mut servers {
        let out = s
            .child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>);
        let err = s
            .child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>);
        for pipe in [out, err].into_iter().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in io::BufReader::new(pipe).lines().map_while(Result::ok) {
                    let mut b = line.into_bytes();
                    b.truncate(2000);
                    let _ = tx.send(Frame::new(Kind::Log, 0, b));
                }
            });
        }
    }
    for s in &mut servers {
        while TcpStream::connect(("127.0.0.1", s.port)).is_err() {
            if s.child.try_wait()?.is_some() || started.elapsed() > Duration::from_secs(60) {
                let why = format!("the Playwright {} server did not start", s.version);
                return Err(io::Error::other(why));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let (mut to_host, mut from_host) = ring::create(&channel)?;
    std::thread::spawn(move || {
        for f in rx {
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
    let mut ports = Vec::new();
    for mut s in servers {
        ports.push((s.version.clone(), s.port));
        std::thread::spawn(move || {
            let how = s
                .child
                .wait()
                .map_or_else(|e| e.to_string(), |s| s.to_string());
            fail(&format!("the browser server stopped ({how})"));
        });
    }

    let l = limit.clone();
    let to_hub = Mutex::new(tx.clone());
    let net = Table::new(move |f| {
        let tx = to_hub.lock().unwrap().clone();
        tx.send(f)
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
    });
    let mut builds = Builds::new(
        work,
        packs,
        tx.clone(),
        percent.clone(),
        Arc::new(move |c| l.add(c)),
        net.clone(),
    );
    let streams: Streams = Arc::default();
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
                let same = ports.iter().find(|(v, _)| Some(v) == asked.as_ref());
                let port = same.or(ports.last()).unwrap().1;
                if connect(f.stream, port, &head, &tx, &streams).is_err() {
                    let _ = tx.send(Frame::new(Kind::Close, f.stream, []));
                }
            }
            Kind::Data => {
                let s = streams
                    .lock()
                    .unwrap()
                    .get(&f.stream)
                    .and_then(|s| s.try_clone().ok());
                if let Some(mut s) = s {
                    if s.write_all(&f.data).is_err() {
                        let _ = s.shutdown(Shutdown::Both);
                    }
                }
            }
            Kind::Close => {
                heads.remove(&f.stream);
                if let Some(s) = streams.lock().unwrap().remove(&f.stream) {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
            Kind::Reset => {
                builds.reset();
                net.close_all();
                heads.clear();
                for (_, s) in streams.lock().unwrap().drain() {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
            Kind::Cpu => {
                let to = f.data.first().copied().unwrap_or(50).clamp(5, 100);
                percent.store(to, Ordering::Relaxed);
                let text = match limit.set(to) {
                    Ok(()) => format!("CPU limit now {to}%"),
                    Err(e) => format!("could not set the CPU limit: {e}"),
                };
                let _ = tx.send(Frame::new(Kind::Log, 0, text));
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
        pub fn set(&self, _: u8) -> std::io::Result<()> {
            Err(std::io::Error::other("not built for this system yet"))
        }
    }
}
