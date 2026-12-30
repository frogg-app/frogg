//! Starts and stops the sandbox, and opens the channel into it.
use compute_worker::{
    frame::Frame,
    outbox::Outbox,
    ring::{self, Receiver},
};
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
}

/// `runtime` is shared read-only, and so is `packs` when builds or CI jobs are on. `channel` is the only folder
/// the sandbox can write to.
pub fn start(
    runtime: &Path,
    packs: Option<&Path>,
    dir: &Path,
    memory_mb: u32,
    abort: &AtomicBool,
) -> io::Result<(Sandbox, Receiver)> {
    let t = Instant::now();
    let channel = dir.join("channel");
    let _ = fs::remove_dir_all(&channel);
    fs::create_dir_all(&channel)?;
    let id = os::start(runtime, packs, &channel, memory_mb, dir)?;
    let mut guest = match os::guest(&id, runtime, packs, &channel) {
        Ok(g) => g,
        Err(e) => {
            os::stop(&id, dir);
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
        None => ring::open(&channel, stop.clone()),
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
            crate::say!("sandbox ready in {:.1} s", t.elapsed().as_secs_f32());
            Ok((
                Sandbox {
                    id,
                    guest,
                    outbox,
                    broken,
                    stop,
                    channel,
                },
                receiver,
            ))
        }
        Err(e) => {
            let _ = guest.kill();
            let _ = guest.wait();
            os::stop(&id, dir);
            Err(e)
        }
    }
}

impl Sandbox {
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

    /// Why it can't go on; `None` while it can.
    pub fn ended(&mut self) -> Option<String> {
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
            format!("it gave no reason ({how}){}", os::output(&mut self.guest))
        }))
    }

    pub fn stop(mut self, dir: &Path) {
        self.stop.store(true, Ordering::Relaxed);
        self.outbox.close();
        os::stop(&self.id, dir);
        let _ = self.guest.kill();
        let _ = self.guest.wait();
        let _ = fs::remove_dir_all(&self.channel);
        crate::say!("sandbox stopped");
    }
}

pub use os::clean_up;

#[cfg(windows)]
mod os {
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

#[cfg(all(not(windows), feature = "dev-no-sandbox"))]
mod os {
    use super::*;

    pub fn start(_: &Path, _: Option<&Path>, _: &Path, _: u32, dir: &Path) -> io::Result<String> {
        let _ = fs::remove_dir_all(dir.join("work"));
        crate::say!("WARNING: development build, jobs run WITHOUT a sandbox");
        Ok("dev".into())
    }
    pub fn guest(
        _: &str,
        runtime: &Path,
        packs: Option<&Path>,
        channel: &Path,
    ) -> io::Result<Child> {
        let work = channel.with_file_name("work");
        Command::new(runtime.join("frogg-worker-guest"))
            .args([runtime, channel, &work, packs.unwrap_or(Path::new("none"))])
            // Marks all it starts, for `stop`.
            .env("FROGG_DEV_WORK", &work)
            .stdin(Stdio::null())
            .spawn()
    }
    pub fn output(_: &mut Child) -> String {
        String::new()
    }
    /// What the real sandbox does by going away: ends every process of the job and empties its folder.
    pub fn stop(_: &str, dir: &Path) {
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
    pub fn clean_up(_: &Path) {}
}

#[cfg(all(not(windows), not(feature = "dev-no-sandbox")))]
mod os {
    use super::*;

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
