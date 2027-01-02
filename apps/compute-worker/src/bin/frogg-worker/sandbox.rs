//! Starts and stops the sandbox, and opens the channel into it.
use compute_worker::{
    frame::{Frame, Kind},
    outbox::Outbox,
    ring::{self, Receiver},
};
// Only a system that can run jobs starts programs.
#[cfg_attr(not(any(windows, feature = "dev-no-sandbox")), allow(unused_imports))]
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const START_LIMIT: Duration = Duration::from_secs(90);

/// Why the channel can't be used any more, for `ended`. Whoever stops using it has to say so: when the
/// reading end once stopped without a word, the sandbox seemed to run until the channel was full.
#[derive(Clone, Default)]
pub struct Broken(Arc<Mutex<Option<String>>>);
impl Broken {
    pub fn set(&self, why: &str) {
        self.0.lock().unwrap().get_or_insert_with(|| why.into());
    }
    fn get(&self) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
}

pub struct Sandbox {
    id: String,
    guest: Child,
    outbox: Outbox,
    /// Why nothing can be sent any more.
    broken: Broken,
    stop: Arc<AtomicBool>,
    channel: PathBuf,
    /// What the owner asked for when it started: no sandbox at all, see [`host`].
    bare: bool,
}

/// Whether `host` runs the jobs. A development build has no sandbox to offer, whatever the owner chose.
/// On Linux `os` does it with and without a sandbox: the control group is there either way.
fn on_host(bare: bool) -> bool {
    (bare && !cfg!(target_os = "linux")) || cfg!(all(not(windows), feature = "dev-no-sandbox"))
}

/// `runtime` is shared read-only, and so is `packs` when builds or CI jobs are on. `channel` is the only folder
/// the sandbox can write to. With `bare` there is no sandbox: the helper runs on this PC itself, as
/// its owner, and nothing above holds. `cpu` is the limit to start with, where it is set from outside.
pub fn start(
    runtime: &Path,
    packs: Option<&Path>,
    dir: &Path,
    memory_mb: u32,
    cpu: u8,
    bare: bool,
    abort: &AtomicBool,
) -> io::Result<(Sandbox, Receiver)> {
    let t = Instant::now();
    let _ = cpu;
    let channel = dir.join("channel");
    let _ = fs::remove_dir_all(&channel);
    fs::create_dir_all(&channel)?;
    let host = on_host(bare);
    let stop_it = |id: &str| match host {
        true => host::stop(dir),
        false => os::stop(id, dir),
    };
    let id = match host {
        true => host::start(dir).map(|()| "host".to_string())?,
        false => os::start(runtime, packs, &channel, memory_mb, dir)?,
    };
    let started = match host {
        true => host::guest(runtime, packs, &channel),
        false => {
            #[cfg(target_os = "linux")]
            {
                os::start_at(cpu);
                os::guest(&id, runtime, packs, &channel, bare)
            }
            #[cfg(not(target_os = "linux"))]
            os::guest(&id, runtime, packs, &channel)
        }
    };
    let mut guest = match started {
        Ok(g) => g,
        Err(e) => {
            stop_it(&id);
            return Err(e);
        }
    };
    let failed = loop {
        if channel.join(ring::READY).exists() {
            break None;
        } else if abort.load(Ordering::Relaxed) {
            break Some("paused while starting".to_string());
        } else if let Some(s) = guest.try_wait()? {
            let said = ring::last_word(&channel).unwrap_or_else(|| s.to_string());
            break Some(format!("the helper inside the sandbox stopped: {said}"));
        } else if t.elapsed() > START_LIMIT {
            break Some("the sandbox took too long to start".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stop = Arc::new(AtomicBool::new(false));
    let opened = match failed {
        Some(e) => Err(io::Error::other(e)),
        None if host => ring::open(&channel, stop.clone()),
        None => os::ready(&guest).and_then(|()| ring::open(&channel, stop.clone())),
    };
    match opened {
        Ok((mut sender, receiver)) => {
            let (outbox, broken) = (Outbox::default(), Broken::default());
            let (o, b) = (outbox.clone(), broken.clone());
            std::thread::spawn(move || {
                while let Some(f) = o.recv() {
                    if let Err(e) = sender.send(&f) {
                        b.set(&format!("sending to it: {e}"));
                        o.close();
                    }
                }
            });
            let what = if host || bare { "helper" } else { "sandbox" };
            crate::say!("{what} ready in {:.1} s", t.elapsed().as_secs_f32());
            Ok((
                Sandbox {
                    id,
                    guest,
                    outbox,
                    broken,
                    stop,
                    channel,
                    bare,
                },
                receiver,
            ))
        }
        Err(e) => {
            let _ = guest.kill();
            let _ = guest.wait();
            stop_it(&id);
            Err(e)
        }
    }
}

impl Sandbox {
    /// Whether it was started without a sandbox, by the owner's choice.
    pub fn bare(&self) -> bool {
        self.bare
    }

    pub fn broken(&self) -> Broken {
        self.broken.clone()
    }

    /// Never waits, so that it can be used with the job locked.
    pub fn push(&self, f: Frame) -> io::Result<()> {
        self.outbox.push(f)
    }

    /// For data, which waits for room: only without the job locked. The thread that takes what the
    /// sandbox sends needs that lock, and the sandbox may be waiting for it.
    pub fn outbox(&self) -> Outbox {
        self.outbox.clone()
    }

    /// Setting this ends any send or receive that is waiting on the sandbox.
    pub fn stopper(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    /// Like `push`, never waits for the sandbox. On Linux the limit is also set from outside.
    pub fn limit_cpu(&self, percent: u8) -> io::Result<()> {
        if !on_host(self.bare) {
            os::limit_cpu(percent)?;
        }
        self.push(Frame::new(Kind::Cpu, 0, [percent]))
    }

    /// Why it can't go on; `None` while it can.
    pub fn ended(&mut self) -> Option<String> {
        if !on_host(self.bare) {
            if let Some(why) = os::trouble(&self.channel) {
                return Some(why);
            }
        }
        let broken = self.broken.get();
        let status = match self.guest.try_wait() {
            Ok(None) if broken.is_none() => return None,
            Ok(s) => s,
            Err(_) => None,
        };
        // The helper's own words say more than that the channel broke.
        let said = ring::last_word(&self.channel).or(broken);
        Some(said.unwrap_or_else(|| {
            let how = status.map_or("no status".into(), |s| s.to_string());
            let output = match on_host(self.bare) {
                true => String::new(),
                false => os::output(&mut self.guest),
            };
            format!("it gave no reason ({how}){output}")
        }))
    }

    pub fn stop(mut self, dir: &Path) {
        self.stop.store(true, Ordering::Relaxed);
        self.outbox.close();
        match on_host(self.bare) {
            true => host::stop(dir),
            false => os::stop(&self.id, dir),
        }
        let _ = self.guest.kill();
        let _ = self.guest.wait();
        let _ = fs::remove_dir_all(&self.channel);
        crate::say!("sandbox stopped");
    }
}

/// What a crash left behind.
pub fn clean_up(dir: &Path) {
    if !on_host(false) {
        os::clean_up(dir);
    }
    host::stop(dir);
}

/// CPU time of all that runs without a sandbox, in 100 ns. `None` when nothing does.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn host_time() -> Option<u64> {
    host::time()
}

/// All that runs without a sandbox now.
#[cfg(windows)]
pub fn host_processes() -> std::collections::HashSet<usize> {
    host::processes()
}

#[cfg(target_os = "linux")]
pub use os::cpu_time;
#[cfg(not(windows))]
pub use os::probe;
#[cfg(target_os = "linux")]
pub use os::probe_bare;

/// What only the Linux sandbox does.
#[cfg(not(target_os = "linux"))]
mod plain {
    use super::*;

    pub fn ready(_: &Child) -> io::Result<()> {
        Ok(())
    }
    pub fn limit_cpu(_: u8) -> io::Result<()> {
        Ok(())
    }
    pub fn trouble(_: &Path) -> Option<String> {
        None
    }
}

/// Free and all, in bytes, on the disk that holds `path`.
#[cfg(target_os = "linux")]
pub fn disk(path: &Path) -> Option<(u64, u64)> {
    let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0)
        .then(|| (s.f_bavail * s.f_frsize, s.f_blocks * s.f_frsize))
}

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod os;

#[cfg(windows)]
mod os {
    pub use super::plain::*;
    use super::*;
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const OWN_ID: &str = "sandbox-id";

    fn wsb(args: &[&str]) -> io::Result<String> {
        let missing =
            |e: io::Error| io::Error::other(format!("Windows Sandbox is not available (wsb: {e})"));
        let o = Command::new("wsb.exe")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(missing)?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        if o.status.success() {
            Ok(text)
        } else {
            Err(io::Error::other(format!(
                "wsb {}: {}",
                args[0],
                text.trim()
            )))
        }
    }

    fn find_id(text: &str) -> Option<String> {
        text.split(|c: char| !c.is_ascii_hexdigit() && c != '-')
            .find(|w| w.len() == 36 && w.split('-').map(str::len).eq([8, 4, 4, 4, 12]))
            .map(str::to_string)
    }

    fn escape(p: &Path) -> String {
        p.to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    pub fn start(
        runtime: &Path,
        packs: Option<&Path>,
        channel: &Path,
        memory_mb: u32,
        dir: &Path,
    ) -> io::Result<String> {
        clean_up(dir);
        if find_id(&wsb(&["list"])?).is_some() {
            return Err(io::Error::other(
                "a Windows Sandbox is already open on this PC",
            ));
        }
        let map = |host: &Path, guest: &str, ro: bool| {
            format!("<MappedFolder><HostFolder>{}</HostFolder><SandboxFolder>{guest}</SandboxFolder><ReadOnly>{ro}</ReadOnly></MappedFolder>", escape(host))
        };
        let config = format!(
            "<Configuration><VGpu>Enable</VGpu><Networking>Disable</Networking><ClipboardRedirection>Disable</ClipboardRedirection><AudioInput>Disable</AudioInput><VideoInput>Disable</VideoInput><PrinterRedirection>Disable</PrinterRedirection><MemoryInMB>{memory_mb}</MemoryInMB><MappedFolders>{}{}{}</MappedFolders></Configuration>",
            map(runtime, "C:\\frogg", true),
            map(channel, "C:\\channel", false),
            packs.map_or(String::new(), |p| map(p, "C:\\packs", true)),
        );
        let text = wsb(&["start", "--config", &config])?;
        let id = find_id(&text)
            .ok_or_else(|| io::Error::other(format!("wsb start gave no ID: {}", text.trim())))?;
        let _ = fs::write(dir.join(OWN_ID), &id);
        Ok(id)
    }

    pub fn guest(id: &str, _: &Path, _: Option<&Path>, _: &Path) -> io::Result<Child> {
        Command::new("wsb.exe")
            .args(["exec", "--id", id, "-r", "System", "--raw", "-c"])
            .arg("C:\\frogg\\frogg-worker-guest.exe C:\\frogg C:\\channel C:\\f C:\\packs")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }

    pub fn output(guest: &mut Child) -> String {
        let mut s = String::new();
        if let Some(o) = &mut guest.stdout {
            let _ = io::Read::read_to_string(o, &mut s);
        }
        format!(": {}", s.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    pub fn stop(id: &str, dir: &Path) {
        match wsb(&["stop", "--id", id]) {
            Ok(_) => drop(fs::remove_file(dir.join(OWN_ID))),
            Err(e) => crate::say!("could not stop the sandbox: {e}"),
        }
    }

    /// Stops a sandbox left behind by a crash. Never touches one the user opened.
    pub fn clean_up(dir: &Path) {
        let Ok(id) = fs::read_to_string(dir.join(OWN_ID)) else {
            return;
        };
        if wsb(&["list"]).is_ok_and(|l| l.to_lowercase().contains(&id.to_lowercase())) {
            stop(&id, dir);
        } else {
            let _ = fs::remove_file(dir.join(OWN_ID));
        }
    }
}

/// No sandbox: the helper and all it starts run on this PC, as its owner. A job object stands in for
/// what the sandbox does by going away, which is to end every process of the jobs.
#[cfg(windows)]
mod host {
    use super::*;
    use std::os::windows::{io::AsRawHandle, process::CommandExt};
    use windows_sys::Win32::{Foundation::CloseHandle, System::JobObjects::*};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// The job object, as a number; 0 without one. Held while it is read, so it isn't closed meanwhile.
    static JOB: Mutex<isize> = Mutex::new(0);

    pub fn start(dir: &Path) -> io::Result<()> {
        stop(dir);
        crate::say!("WARNING: jobs run on this PC itself, WITHOUT a sandbox");
        Ok(())
    }

    /// Windows ends all that is in it when the worker goes, however it goes.
    fn contain(guest: &Child) -> io::Result<()> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of_val(&info) as u32,
            );
            if set == 0 || AssignProcessToJobObject(job, guest.as_raw_handle() as _) == 0 {
                let e = io::Error::last_os_error();
                CloseHandle(job);
                return Err(e);
            }
            *JOB.lock().unwrap() = job as isize;
        }
        Ok(())
    }

    pub fn guest(runtime: &Path, packs: Option<&Path>, channel: &Path) -> io::Result<Child> {
        let work = channel.with_file_name("work");
        let mut guest = Command::new(runtime.join("frogg-worker-guest.exe"))
            .args([runtime, channel, &work, packs.unwrap_or(Path::new("none"))])
            .env(compute_worker::HOST, "1")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        // It starts nothing before it is told to, so nothing is left outside the job object.
        if let Err(e) = contain(&guest).and_then(|()| go(&mut guest)) {
            let _ = guest.kill();
            let _ = guest.wait();
            return Err(e);
        }
        Ok(guest)
    }

    pub fn stop(dir: &Path) {
        let job = std::mem::take(&mut *JOB.lock().unwrap());
        if job != 0 {
            unsafe {
                TerminateJobObject(job as _, 1);
                CloseHandle(job as _);
            }
        }
        // A program that just ended may hold its files a moment longer.
        let work = dir.join("work");
        for _ in 0..40 {
            if fs::remove_dir_all(&work).is_ok() || !work.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        crate::say!("could not empty the jobs' folder");
    }

    /// The IDs of all that is in the job object, also in others inside it.
    pub fn processes() -> std::collections::HashSet<usize> {
        let job = JOB.lock().unwrap();
        if *job == 0 {
            return Default::default();
        }
        // JOBOBJECT_BASIC_PROCESS_ID_LIST: two u32, how many there are and are listed, then the IDs.
        let mut buf = vec![0usize; 1024];
        loop {
            let ok = unsafe {
                QueryInformationJobObject(
                    *job as _,
                    JobObjectBasicProcessIdList,
                    buf.as_mut_ptr().cast(),
                    size_of_val(&buf[..]) as u32,
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 {
                let listed = buf[0] >> 32;
                return buf[1..].iter().take(listed).copied().collect();
            }
            if buf.len() > 1 << 16 {
                return Default::default();
            }
            buf = vec![0; buf.len() * 4];
        }
    }

    pub fn time() -> Option<u64> {
        let job = JOB.lock().unwrap();
        if *job == 0 {
            return None;
        }
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                *job as _,
                JobObjectBasicAccountingInformation,
                std::ptr::from_mut(&mut info).cast(),
                size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then(|| (info.TotalUserTime + info.TotalKernelTime) as u64)
    }
}

#[cfg(all(not(windows), feature = "dev-no-sandbox"))]
mod host {
    use super::*;

    pub fn start(dir: &Path) -> io::Result<()> {
        let _ = fs::remove_dir_all(dir.join("work"));
        crate::say!("WARNING: development build, jobs run WITHOUT a sandbox");
        Ok(())
    }
    pub fn guest(runtime: &Path, packs: Option<&Path>, channel: &Path) -> io::Result<Child> {
        let work = channel.with_file_name("work");
        let mut guest = Command::new(runtime.join("frogg-worker-guest"))
            .args([runtime, channel, &work, packs.unwrap_or(Path::new("none"))])
            // Marks all it starts, for `stop`.
            .env("FROGG_DEV_WORK", &work)
            .env(compute_worker::HOST, "1")
            .stdin(Stdio::piped())
            .spawn()?;
        go(&mut guest).map(|()| guest)
    }
    /// What the real sandbox does by going away: ends every process of the job and empties its folder.
    pub fn stop(dir: &Path) {
        let work = dir.join("work").to_string_lossy().into_owned();
        for p in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let id = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok());
            let Some(id) = id.filter(|i| *i != std::process::id() as i32) else {
                continue;
            };
            let has = |f: &str| {
                let text = fs::read(p.path().join(f)).unwrap_or_default();
                String::from_utf8_lossy(&text).contains(&work)
            };
            if has("environ") || has("cmdline") {
                unsafe { libc::kill(id, libc::SIGKILL) };
            }
        }
        let _ = fs::remove_dir_all(work);
    }
    pub fn time() -> Option<u64> {
        None
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    pub use super::plain::*;
    use super::*;

    pub fn probe() -> Result<(), String> {
        Err("Frogg Workers can't run jobs on this system yet".into())
    }

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::other(
            "Frogg Workers can't run jobs on this system yet",
        ))
    }
    pub fn start(_: &Path, _: Option<&Path>, _: &Path, _: u32, _: &Path) -> io::Result<String> {
        unsupported()
    }
    pub fn guest(_: &str, _: &Path, _: Option<&Path>, _: &Path) -> io::Result<Child> {
        unsupported()
    }
    pub fn output(_: &mut Child) -> String {
        String::new()
    }
    pub fn stop(_: &str, _: &Path) {}
    pub fn clean_up(_: &Path) {}
}

#[cfg(all(not(windows), not(feature = "dev-no-sandbox")))]
mod host {
    use super::*;

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::other(
            "Frogg Workers can't run jobs on this system yet",
        ))
    }
    pub fn start(_: &Path) -> io::Result<()> {
        unsupported()
    }
    pub fn guest(_: &Path, _: Option<&Path>, _: &Path) -> io::Result<Child> {
        unsupported()
    }
    pub fn stop(_: &Path) {}
    pub fn time() -> Option<u64> {
        None
    }
}

/// Lets a helper that runs without a sandbox begin. It waits for this, see `frogg-worker-guest`.
#[cfg(any(windows, target_os = "linux", feature = "dev-no-sandbox"))]
fn go(guest: &mut Child) -> io::Result<()> {
    io::Write::write_all(&mut guest.stdin.take().expect("piped"), b"go\n")
}
