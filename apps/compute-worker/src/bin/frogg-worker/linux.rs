//! The sandbox on Linux: Bubblewrap for what a job can see, a systemd scope for what it can use.
//! A job gets its own processes, users and network (loopback only), the system's programs and
//! libraries read-only, and nothing of the owner's files. It shares the PC's kernel, unlike in
//! Windows Sandbox, so `filter` also takes away the kernel's riskier calls.
//! Without a sandbox, by the owner's choice, only the scope is left.
use super::*;
use std::{
    ffi::OsString,
    io::{Read, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    sync::{atomic::AtomicU8, mpsc, OnceLock},
};

const UNIT: &str = "frogg-worker-sandbox.scope";
/// Where the filter is when Bubblewrap starts.
const FILTER_FD: i32 = 10;
/// A job writes to the owner's disk. It can't start below the first, and is stopped at the second.
const DISK_START: u64 = 10 << 30;
const DISK_STOP: u64 = 4 << 30;

/// The running sandbox's control group.
static GROUP: Mutex<Option<PathBuf>> = Mutex::new(None);
/// The CPU limit the next sandbox starts with, in percent.
static START_AT: AtomicU8 = AtomicU8::new(10);
/// The end of what the helper printed.
static SAID: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn no(why: impl Into<String>) -> io::Error {
    io::Error::other(why.into())
}

/// With only the variables systemd needs: the sandbox's first process keeps those it was started with.
fn plain(program: &str) -> Command {
    let mut c = Command::new(program);
    let run = std::env::var_os("XDG_RUNTIME_DIR")
        .unwrap_or_else(|| format!("/run/user/{}", unsafe { libc::getuid() }).into());
    c.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("XDG_RUNTIME_DIR", run)
        .stdin(Stdio::null());
    if let Some(bus) = std::env::var_os("DBUS_SESSION_BUS_ADDRESS") {
        c.env("DBUS_SESSION_BUS_ADDRESS", bus);
    }
    c
}

fn systemctl(args: &[&str]) -> io::Result<()> {
    let o = plain("systemctl").arg("--user").args(args).output()?;
    match o.status.success() {
        true => Ok(()),
        false => Err(no(String::from_utf8_lossy(&o.stderr).trim())),
    }
}

/// Running out of memory ends the one program that took it. Older systemds end the whole sandbox, and
/// refuse this setting.
fn spares_the_rest() -> bool {
    let o = plain("systemctl").arg("--version").output();
    let text = o.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let number = text.ok().and_then(|t| {
        let n = t.split_whitespace().nth(1)?;
        n.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse::<u32>()
            .ok()
    });
    number.is_some_and(|n| n >= 253)
}

/// Whether this PC can run the sandbox, else what is missing.
pub fn probe() -> Result<(), String> {
    if !cfg!(target_arch = "x86_64") {
        return Err("Frogg Worker needs a 64-bit Intel or AMD processor".into());
    }
    let o = plain("bwrap")
        .args([
            "--unshare-all",
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "true",
        ])
        .output()
        .map_err(|_| "Bubblewrap isn't installed (package: bubblewrap)".to_string())?;
    if !o.status.success() {
        let why = String::from_utf8_lossy(&o.stderr);
        return Err(format!(
            "this system doesn't let Bubblewrap make a sandbox ({})",
            why.trim()
        ));
    }
    probe_bare()
}

/// What jobs need without a sandbox too.
pub fn probe_bare() -> Result<(), String> {
    systemctl(&["show", "--property=Version"])
        .map_err(|e| format!("systemd isn't running for this user ({e})"))
}

/// The kernel calls a job can't make. They fail, as on a kernel without them.
fn filter() -> Vec<u8> {
    const LOAD: u16 = 0x20;
    const EQUAL: u16 = 0x15;
    const AT_LEAST: u16 = 0x35;
    const ANY_BIT: u16 = 0x45;
    const RETURN: u16 = 0x06;
    const ALLOW: u32 = 0x7fff_0000;
    const FAIL: u32 = 0x0005_0000;
    const KILL: u32 = 0x8000_0000;
    const X86_64: u32 = 0xc000_003e;
    let mut p: Vec<(u16, u8, u8, u32)> = vec![
        (LOAD, 0, 0, 4),
        (EQUAL, 1, 0, X86_64),
        (RETURN, 0, 0, KILL),
        (LOAD, 0, 0, 0),
        // The x32 numbers, a second way to every call.
        (AT_LEAST, 0, 1, 0x4000_0000),
        (RETURN, 0, 0, FAIL | libc::ENOSYS as u32),
    ];
    for call in [
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_io_uring_enter,
        libc::SYS_io_uring_register,
        libc::SYS_add_key,
        libc::SYS_request_key,
        libc::SYS_keyctl,
        libc::SYS_kexec_load,
        libc::SYS_kexec_file_load,
        libc::SYS_init_module,
        libc::SYS_finit_module,
        libc::SYS_delete_module,
        libc::SYS_open_by_handle_at,
        libc::SYS_mount,
        libc::SYS_umount2,
        libc::SYS_pivot_root,
        libc::SYS_fsopen,
        libc::SYS_fsconfig,
        libc::SYS_fsmount,
        libc::SYS_fspick,
        libc::SYS_move_mount,
        libc::SYS_open_tree,
        libc::SYS_mount_setattr,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_swapon,
        libc::SYS_swapoff,
        libc::SYS_acct,
        libc::SYS_quotactl,
        libc::SYS_syslog,
        // Its flags can't be seen here. Programs then use `clone`.
        libc::SYS_clone3,
    ] {
        p.push((EQUAL, 0, 1, call as u32));
        p.push((RETURN, 0, 0, FAIL | libc::ENOSYS as u32));
    }
    let namespaces = libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS
        | libc::CLONE_NEWCGROUP;
    // The first argument's low half is at 16.
    p.extend([
        (EQUAL, 0, 4, libc::SYS_clone as u32),
        (LOAD, 0, 0, 16),
        (ANY_BIT, 0, 1, namespaces as u32),
        (RETURN, 0, 0, FAIL | libc::EPERM as u32),
        (RETURN, 0, 0, ALLOW),
        // Some kinds of socket, such as those to a virtual machine's host, pass a network of its own.
        (EQUAL, 0, 6, libc::SYS_socket as u32),
        (LOAD, 0, 0, 16),
        (EQUAL, 4, 0, libc::AF_UNIX as u32),
        (EQUAL, 3, 0, libc::AF_INET as u32),
        (EQUAL, 2, 0, libc::AF_INET6 as u32),
        (EQUAL, 1, 0, libc::AF_NETLINK as u32),
        (RETURN, 0, 0, FAIL | libc::EAFNOSUPPORT as u32),
        (RETURN, 0, 0, ALLOW),
    ]);
    let mut b = Vec::new();
    for (code, yes, no, k) in p {
        b.extend(code.to_ne_bytes());
        b.extend([yes, no]);
        b.extend(k.to_ne_bytes());
    }
    b
}

fn work(dir: &Path) -> PathBuf {
    dir.join("work")
}

/// Removes a folder a job wrote to. Some tools leave folders in it that nobody may write to.
fn wipe(dir: &Path) -> io::Result<()> {
    fn open_up(dir: &Path) {
        // Never follows a link: these are the folder itself and real folders in it.
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                open_up(&e.path());
            }
        }
    }
    if fs::symlink_metadata(dir).is_err() {
        return Ok(());
    }
    fs::remove_dir_all(dir).or_else(|_| {
        open_up(dir);
        fs::remove_dir_all(dir)
    })
}

/// Used by the sandbox since it started, in microseconds.
pub fn cpu_time() -> Option<u64> {
    let group = GROUP.lock().unwrap().clone()?;
    let text = fs::read_to_string(group.join("cpu.stat")).ok()?;
    let line = text.lines().find_map(|l| l.strip_prefix("usage_usec "))?;
    line.trim().parse().ok()
}

pub fn start(
    _: &Path,
    _: Option<&Path>,
    _: &Path,
    memory_mb: u32,
    dir: &Path,
) -> io::Result<String> {
    clean_up(dir);
    if disk(dir).is_some_and(|d| d.0 < DISK_START) {
        return Err(no("less than 10 GB is free on this PC's disk"));
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    wipe(&work(dir))?;
    fs::create_dir(work(dir))?;
    let etc = dir.join("etc");
    fs::create_dir_all(&etc)?;
    for (name, text) in [
        ("passwd", "job:x:1000:1000:job:/tmp:/bin/sh\n"),
        ("group", "job:x:1000:\n"),
        ("hosts", "127.0.0.1 localhost\n::1 localhost\n"),
        (
            "nsswitch.conf",
            "passwd: files\ngroup: files\nhosts: files dns\n",
        ),
    ] {
        fs::write(etc.join(name), text)?;
    }
    Ok(memory_mb.to_string())
}

fn arguments(runtime: &Path, packs: Option<&Path>, channel: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = Vec::new();
    let mut add = |all: &[&dyn AsRef<std::ffi::OsStr>]| {
        a.extend(all.iter().map(|s| s.as_ref().to_os_string()));
    };
    add(&[
        &"--unshare-all",
        &"--unshare-user",
        &"--die-with-parent",
        &"--new-session",
    ]);
    add(&[
        &"--uid",
        &"1000",
        &"--gid",
        &"1000",
        &"--hostname",
        &"frogg-worker",
    ]);
    add(&[&"--seccomp", &FILTER_FD.to_string()]);
    add(&[&"--ro-bind", &"/usr", &"/usr"]);
    for name in ["/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
        match fs::read_link(name) {
            Ok(to) => add(&[&"--symlink", &to, &name]),
            Err(_) => add(&[&"--ro-bind-try", &name, &name]),
        }
    }
    // Never all of /etc: it can hold this PC's passwords and keys.
    for name in [
        "ld.so.cache",
        "ld.so.conf",
        "ld.so.conf.d",
        "alternatives",
        "fonts",
        "localtime",
        "mime.types",
        "ssl/certs",
        "ssl/openssl.cnf",
        "ca-certificates",
        "pki/tls/certs",
        "pki/ca-trust/extracted",
        "glvnd",
        "vulkan",
        "OpenCL",
    ] {
        let path = Path::new("/etc").join(name);
        add(&[&"--ro-bind-try", &path, &path]);
    }
    let dir = channel.parent().unwrap();
    for name in ["passwd", "group", "hosts", "nsswitch.conf"] {
        add(&[
            &"--ro-bind",
            &dir.join("etc").join(name),
            &Path::new("/etc").join(name),
        ]);
    }
    add(&[&"--proc", &"/proc", &"--dev", &"/dev"]);
    add(&[
        &"--tmpfs",
        &"/tmp",
        &"--tmpfs",
        &"/dev/shm",
        &"--dir",
        &"/var/tmp",
    ]);
    // The graphics card for drawing and computing, not the nodes that control the screen.
    let mut card = false;
    for (folder, wanted) in [("/dev/dri", "renderD"), ("/dev", "nvidia"), ("/dev", "kfd")] {
        for e in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = e.file_name();
            if name.to_string_lossy().starts_with(wanted) && !e.path().is_dir() {
                card = true;
                add(&[&"--dev-bind-try", &e.path(), &e.path()]);
            }
        }
    }
    add(&[
        &"--ro-bind-try",
        &"/sys/devices/system/cpu",
        &"/sys/devices/system/cpu",
    ]);
    if card {
        // How drivers find out what card it is.
        add(&[&"--ro-bind-try", &"/sys/dev/char", &"/sys/dev/char"]);
        for e in fs::read_dir("/sys/devices").into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().starts_with("pci") {
                add(&[&"--ro-bind-try", &e.path(), &e.path()]);
            }
        }
    }
    add(&[&"--ro-bind", &runtime, &"/frogg"]);
    add(&[
        &"--bind",
        &channel,
        &"/channel",
        &"--bind",
        &work(dir),
        &"/work",
    ]);
    if let Some(p) = packs {
        add(&[&"--ro-bind", &p, &"/packs"]);
    }
    add(&[&"--clearenv"]);
    for (name, value) in [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("HOME", "/tmp"),
        ("LANG", "C.UTF-8"),
    ] {
        add(&[&"--setenv", &name, &value]);
    }
    add(&[&"--chdir", &"/work", &"--"]);
    add(&[
        &"/frogg/frogg-worker-guest",
        &"/frogg",
        &"/channel",
        &"/work",
        &"/packs",
    ]);
    a
}

/// Linux ends the sandbox with the thread that started it (`--die-with-parent`), so that is one that
/// lives as long as the worker.
fn spawn(c: Command) -> io::Result<Child> {
    type Ask = (Command, mpsc::Sender<io::Result<Child>>);
    static STARTER: OnceLock<mpsc::Sender<Ask>> = OnceLock::new();
    let starter = STARTER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Ask>();
        std::thread::spawn(move || {
            for (mut c, back) in rx {
                let _ = back.send(c.spawn());
            }
        });
        tx
    });
    let (tx, rx) = mpsc::channel();
    let gone = || no("couldn't start the sandbox");
    starter.send((c, tx)).map_err(|_| gone())?;
    rx.recv().map_err(|_| gone())?
}

pub fn guest(
    memory_mb: &str,
    runtime: &Path,
    packs: Option<&Path>,
    channel: &Path,
    bare: bool,
) -> io::Result<Child> {
    let fd = unsafe { libc::memfd_create(c"filter".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut calls = unsafe { fs::File::from_raw_fd(fd) };
    calls.write_all(&filter())?;
    calls.rewind()?;
    let mut c = match bare {
        false => plain("systemd-run"),
        // As the owner would start it.
        true => Command::new("systemd-run"),
    };
    c.args(["--user", "--scope", "--quiet", "--collect", "--unit", UNIT])
        .arg(format!("--property=MemoryMax={memory_mb}M"))
        .args(
            [
                "MemorySwapMax=0",
                "TasksMax=8192",
                "CPUWeight=10",
                "IOWeight=10",
            ]
            .map(|p| format!("--property={p}")),
        )
        .arg(format!(
            "--property=CPUQuota={}%",
            quota(START_AT.load(Ordering::Relaxed))
        ))
        .args(spares_the_rest().then_some("--property=OOMPolicy=continue"))
        .arg("--")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if bare {
        crate::say!("WARNING: jobs run on this PC itself, WITHOUT a sandbox");
        c.arg(runtime.join("frogg-worker-guest"))
            .args([runtime, channel, &work(channel.parent().unwrap())])
            .arg(packs.unwrap_or(Path::new("none")))
            .env(compute_worker::HOST, "1")
            .stdin(Stdio::piped());
        // The helper goes with the worker. What a job started goes when the next worker cleans up.
        unsafe {
            c.pre_exec(
                || match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) {
                    -1 => Err(io::Error::last_os_error()),
                    _ => Ok(()),
                },
            )
        };
    } else {
        c.arg("bwrap").args(arguments(runtime, packs, channel));
        unsafe {
            c.pre_exec(move || match libc::dup2(calls.as_raw_fd(), FILTER_FD) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            })
        };
    }
    let mut child = spawn(c)?;
    if bare {
        // Only reaches it once it is in the scope: systemd-run becomes the helper there.
        if let Err(e) = go(&mut child) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    SAID.lock().unwrap().clear();
    let mut from = child.stderr.take().expect("piped");
    std::thread::spawn(move || {
        let mut b = [0; 1024];
        while let Ok(n @ 1..) = from.read(&mut b) {
            let mut said = SAID.lock().unwrap();
            said.extend_from_slice(&b[..n]);
            let extra = said.len().saturating_sub(300);
            said.drain(..extra);
        }
    });
    Ok(child)
}

pub fn start_at(percent: u8) {
    START_AT.store(percent, Ordering::Relaxed);
}

/// Of the whole PC, as systemd counts: 100% is one processor.
fn quota(percent: u8) -> usize {
    let all = std::thread::available_parallelism().map_or(1, usize::from);
    (all * usize::from(percent)).max(5)
}

/// Finds the control group, and makes sure its limits are real: systemd leaves out, without an error,
/// those this user may not set.
pub fn ready(guest: &Child) -> io::Result<()> {
    let text = fs::read_to_string(format!("/proc/{}/cgroup", guest.id()))?;
    let own = text.lines().find_map(|l| l.strip_prefix("0::/"));
    let own = own.filter(|p| p.ends_with(UNIT));
    let own = own.ok_or_else(|| no("the sandbox has no control group of its own"))?;
    let group = Path::new("/sys/fs/cgroup").join(own);
    for file in ["cpu.max", "memory.max", "pids.max"] {
        let limit = fs::read_to_string(group.join(file)).unwrap_or_default();
        if limit.is_empty() || limit.starts_with("max") {
            return Err(no(format!("this system doesn't let the worker set {file}")));
        }
    }
    *GROUP.lock().unwrap() = Some(group);
    Ok(())
}

/// From outside, where a job can't undo it.
pub fn limit_cpu(percent: u8) -> io::Result<()> {
    let to = format!("CPUQuota={}%", quota(percent));
    systemctl(&["set-property", "--runtime", UNIT, &to])
}

/// A reason to stop a sandbox that still works.
pub fn trouble(channel: &Path) -> Option<String> {
    let low = disk(channel).is_some_and(|d| d.0 < DISK_STOP);
    low.then(|| "this PC's disk is almost full".into())
}

pub fn output(guest: &mut Child) -> String {
    use std::os::unix::process::ExitStatusExt;
    let ended = guest.try_wait().ok().flatten();
    if ended.is_some_and(|s| s.signal() == Some(libc::SIGTERM)) {
        return ": it probably ran out of memory".into();
    }
    let said = SAID.lock().unwrap();
    let said = String::from_utf8_lossy(&said);
    let said: String = said.chars().filter(|c| !c.is_control()).collect();
    match said.is_empty() {
        true => String::new(),
        false => format!(": {said}"),
    }
}

pub fn stop(_: &str, dir: &Path) {
    clean_up(dir);
}

/// Ends the sandbox, also one left behind by a crash, and removes what it wrote.
pub fn clean_up(dir: &Path) {
    let group = GROUP.lock().unwrap().take();
    // Fails when there is none, which is as good.
    let _ = systemctl(&["kill", "--signal=KILL", UNIT]);
    let _ = systemctl(&["stop", UNIT]);
    let t = Instant::now();
    while group.as_ref().is_some_and(|g| {
        fs::read_to_string(g.join("cgroup.events")).is_ok_and(|e| e.contains("populated 1"))
    }) && t.elapsed() < Duration::from_secs(5)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Err(e) = wipe(&work(dir)) {
        crate::say!("could not empty the jobs' folder: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_jump_in_the_filter_stays_inside_and_it_ends_in_an_answer() {
        let b = filter();
        let all: Vec<&[u8]> = b.chunks(8).collect();
        assert!(all.len() < 4096 && all.last().unwrap()[0] == 0x06);
        for (i, f) in all.iter().enumerate() {
            if f[0] & 7 == 5 {
                assert!(i + 1 + usize::from(f[2].max(f[3])) < all.len());
            }
        }
    }

    #[test]
    fn a_jobs_folder_goes_whatever_it_did_to_it() {
        let t = tempfile::tempdir().unwrap();
        let (dir, kept) = (t.path().join("work"), t.path().join("kept"));
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::create_dir(&kept).unwrap();
        fs::write(kept.join("file"), "x").unwrap();
        fs::write(dir.join("a/b/file"), "x").unwrap();
        std::os::unix::fs::symlink(&kept, dir.join("a/link")).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode();
        let before = mode(&kept);
        for d in ["a/b", "a"] {
            fs::set_permissions(dir.join(d), fs::Permissions::from_mode(0o500)).unwrap();
        }
        wipe(&dir).unwrap();
        assert!(!dir.exists() && kept.join("file").exists());
        assert_eq!(mode(&kept), before);
        wipe(&dir).unwrap();
    }

    #[test]
    fn only_named_parts_of_the_pc_are_shared() {
        let a = arguments(
            Path::new("/r"),
            None,
            Path::new("/home/me/.frogg-worker/channel"),
        );
        let a: Vec<_> = a.iter().map(|s| s.to_string_lossy()).collect();
        assert!(!a
            .iter()
            .any(|s| ["/", "/etc", "/home", "/run", "/var"].contains(&&**s)));
        // The only places a job can write to on disk.
        let binds = a
            .windows(3)
            .filter(|w| w[0] == "--bind")
            .map(|w| w[2].to_string());
        assert_eq!(binds.collect::<Vec<_>>(), ["/channel", "/work"]);
    }
}
