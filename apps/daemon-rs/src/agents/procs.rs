//! Provider child processes: they die with the daemon, and leftovers from a daemon that
//! died without cleaning up are found and killed at the next start.
//!
//! - Every provider process (the Claude sidecar, Codex app-server, ACP agents, Pi/OMP, the
//!   OpenCode server, voice and plugin hosts: whatever goes through [`spawn`]) starts in its
//!   own process group, so its whole tree can be signalled at once.
//! - Linux: `PR_SET_PDEATHSIG(SIGKILL)` in the child, so a SIGKILLed or crashed daemon takes
//!   its direct children with it. The children belong to the Rust daemon (the process that
//!   holds the Hub), not to the Node worker, so a worker restart never touches them.
//!   The kernel sends that signal when the *thread* that forked the child exits, not the
//!   process, so [`spawn`] forks on one thread that lives as long as the daemon.
//! - Windows: each child is assigned to one kill-on-close job object the daemon holds, so the
//!   children die when the daemon process goes, however it goes.
//! - Everywhere but Windows: spawned PIDs with their start time are recorded in
//!   `$FROGG_HOME/run/provider-processes.json`. The next daemon reads the file at start and
//!   kills the process groups whose leader is still the same process (PID and start time
//!   both match), so an unrelated process that reused a PID is never touched.
//!
//! Grandchildren that leave the group (a provider that `setsid`s its tools) are outside this.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

const FILE: &str = "provider-processes.json";

struct Registry {
    path: PathBuf,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub pid: u32,
    pub start: String,
    pub label: String,
}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

pub fn registry_path(home: &Path) -> PathBuf {
    home.join("run").join(FILE)
}

/// Starts a provider process that dies with the daemon and leads its own process group.
/// Call it inside a tokio runtime; that runtime drives the child's pipes.
///
/// Never call `command.spawn()` directly for these: a tokio worker that runs
/// `block_in_place` becomes a blocking-pool thread and exits after 10 idle seconds, and
/// `PR_SET_PDEATHSIG` would then SIGKILL every child that thread had started.
pub fn spawn(mut command: tokio::process::Command) -> std::io::Result<tokio::process::Child> {
    harden(&mut command);
    #[cfg(target_os = "linux")]
    {
        crate::launch::check(command.as_std())?;
        spawner::spawn(command)
    }
    #[cfg(not(target_os = "linux"))]
    command.spawn()
}

/// The thread every provider process is forked on. It never exits while the daemon runs.
#[cfg(target_os = "linux")]
mod spawner {
    use std::io;
    use std::sync::{mpsc, OnceLock};
    use tokio::process::{Child, Command};
    use tokio::runtime::Handle;

    struct Job {
        command: Command,
        runtime: Handle,
        reply: mpsc::SyncSender<io::Result<Child>>,
    }

    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

    fn jobs() -> &'static mpsc::Sender<Job> {
        JOBS.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Job>();
            std::thread::Builder::new()
                .name("frogg-spawn".into())
                .spawn(move || {
                    for mut job in rx {
                        let _runtime = job.runtime.enter();
                        let _ = job.reply.send(job.command.spawn());
                    }
                })
                .expect("start the provider spawn thread");
            tx
        })
    }

    pub fn spawn(command: Command) -> io::Result<Child> {
        let (reply, result) = mpsc::sync_channel(1);
        let gone = || io::Error::other("the provider spawn thread stopped");
        jobs()
            .send(Job {
                command,
                runtime: Handle::current(),
                reply,
            })
            .map_err(|_| gone())?;
        result.recv().map_err(|_| gone())?
    }
}

/// Sets the child up to die with the daemon and lead its own process group.
fn harden(command: &mut tokio::process::Command) {
    #[cfg(unix)]
    {
        command.process_group(0);
        // A launch sees to the rest itself, without the copy a `pre_exec` costs.
        #[cfg(target_os = "linux")]
        if !crate::launch::is_launch(command.as_std()) {
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: prctl, getppid and _exit are async-signal-safe.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    // The daemon died between fork and prctl: nobody will signal us.
                    if libc::getppid() != parent {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }
    }
    #[cfg(not(unix))]
    let _ = command;
}

/// Force-kills a provider process. On Windows also what it started: killing the cmd.exe that
/// runs an npm-installed command would leave the program itself running.
pub async fn kill(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut taskkill = crate::command::hidden("taskkill");
        taskkill
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), taskkill.output()).await;
    }
    let _ = child.start_kill();
}

/// Stops a process and everything it started, and returns once they are gone.
pub async fn kill_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    let pid = child.id();
    #[cfg(unix)]
    if let Some(pid) = pid {
        let _ = tokio::task::spawn_blocking(move || kill_group(pid)).await;
    }
    kill(child).await;
    let _ = child.wait().await;
    // A killed process still holds its files for a moment.
    #[cfg(unix)]
    if let Some(pid) = pid {
        for _ in 0..100 {
            // SAFETY: signal 0 only asks whether the group has members.
            if unsafe { libc::kill(-(pid as libc::pid_t), 0) } != 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
}

/// Records a spawned child (and on Windows, ties it to the daemon's job).
pub fn track(pid: Option<u32>, label: &str) {
    let Some(pid) = pid else { return };
    #[cfg(windows)]
    win::assign(pid);
    let mut registry = REGISTRY.lock().unwrap();
    let Some(registry) = registry.as_mut() else {
        return;
    };
    let Some(start) = start_time(pid) else { return };
    // Drop entries whose process is gone, so the file stays small.
    registry
        .entries
        .retain(|e| e.pid != pid && start_time(e.pid).as_deref() == Some(e.start.as_str()));
    registry.entries.push(Entry {
        pid,
        start,
        label: label.to_string(),
    });
    write(&registry.path, &registry.entries);
}

/// Kills what a previous daemon left behind and starts recording this daemon's children.
/// Returns the PIDs killed.
pub fn init(home: &Path) -> Vec<u32> {
    let path = registry_path(home);
    let killed = sweep(&path);
    write(&path, &[]);
    *REGISTRY.lock().unwrap() = Some(Registry {
        path,
        entries: Vec::new(),
    });
    killed
}

/// Reads the registry file and kills each recorded group whose leader is still the recorded
/// process. Entries for exited or reused PIDs are skipped.
pub fn sweep(path: &Path) -> Vec<u32> {
    let entries = read(path);
    let mut killed = Vec::new();
    for entry in entries {
        if entry.pid == std::process::id() {
            continue;
        }
        if start_time(entry.pid).as_deref() != Some(entry.start.as_str()) {
            continue;
        }
        if kill_group(entry.pid) {
            tracing::warn!(pid = entry.pid, label = %entry.label,
                "killed provider process left by a previous daemon");
            killed.push(entry.pid);
        }
    }
    killed
}

fn read(path: &Path) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    doc.get("children")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(Entry {
                pid: u32::try_from(c.get("pid")?.as_u64()?).ok()?,
                start: c.get("start")?.as_str()?.to_string(),
                label: c.get("label").and_then(Value::as_str).unwrap_or("").into(),
            })
        })
        .collect()
}

fn write(path: &Path, entries: &[Entry]) {
    let children: Vec<Value> = entries
        .iter()
        .map(|e| json!({ "pid": e.pid, "start": e.start, "label": e.label }))
        .collect();
    let doc = json!({ "daemonPid": std::process::id(), "children": children });
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = crate::store::atomic::write_json_atomic(path, &doc) {
        tracing::debug!(%error, "could not write the provider process registry");
    }
}

/// A process's start time, as an opaque string that changes when the PID is reused.
#[cfg(target_os = "linux")]
pub fn start_time(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22 (starttime); the command name in field 2 may hold spaces and parens.
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(19).map(str::to_owned)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn start_time(pid: u32) -> Option<String> {
    let out = crate::command::quick_std("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

#[cfg(windows)]
pub fn start_time(_pid: u32) -> Option<String> {
    // The job object covers Windows; nothing is recorded.
    None
}

/// Resident memory in bytes, where cheap (Linux `/proc`).
pub fn rss_bytes(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = status.lines().find(|l| l.starts_with("VmRSS:"))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb * 1024)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(unix)]
fn kill_group(pid: u32) -> bool {
    let pgid = pid as libc::pid_t;
    // SAFETY: plain signal sends. The group is the one the recorded leader made.
    unsafe {
        if libc::kill(-pgid, libc::SIGTERM) != 0 && libc::kill(pgid, libc::SIGTERM) != 0 {
            return false;
        }
    }
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if start_time(pid).is_none() {
            break;
        }
    }
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
        libc::kill(pgid, libc::SIGKILL);
    }
    true
}

#[cfg(windows)]
fn kill_group(_pid: u32) -> bool {
    false
}

#[cfg(windows)]
mod win {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    struct Job(HANDLE);
    // SAFETY: a job handle is a process-wide kernel handle; it is only passed to Win32 calls.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    static JOB: OnceLock<Option<Job>> = OnceLock::new();

    fn job() -> Option<HANDLE> {
        JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }
            // Held for the life of the process: the kernel closes it, and kills the job,
            // when the daemon exits.
            Some(Job(job))
        })
        .as_ref()
        .map(|j| j.0)
    }

    pub fn assign(pid: u32) {
        let Some(job) = job() else { return };
        // SAFETY: a handle we open and close; the job handle lives for the process.
        unsafe {
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return;
            }
            AssignProcessToJobObject(job, process);
            CloseHandle(process);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn spawn_sleeper() -> tokio::process::Child {
        let mut command = tokio::process::Command::new("sleep");
        command.arg("60");
        spawn(command).unwrap()
    }

    /// `block_in_place` retires the worker thread it ran on; the children that thread started
    /// used to be SIGKILLed with it, about 10 seconds later.
    #[cfg(target_os = "linux")]
    #[test]
    fn children_outlive_the_thread_that_asked_for_them() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_keep_alive(std::time::Duration::from_millis(50))
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::spawn(async {
                let mut child = spawn_sleeper();
                tokio::task::block_in_place(|| {
                    std::thread::sleep(std::time::Duration::from_millis(50))
                });
                let wait = std::time::Duration::from_secs(2);
                if let Ok(status) = tokio::time::timeout(wait, child.wait()).await {
                    panic!("the child died with its thread: {status:?}");
                }
                child.kill().await.unwrap();
            })
            .await
            .unwrap();
        });
    }

    #[tokio::test]
    async fn sweep_kills_recorded_children_and_skips_reused_pids() {
        let dir = std::env::temp_dir().join(format!("frogg-procs-{}", uuid::Uuid::new_v4()));
        let path = registry_path(&dir);
        let mut child = spawn_sleeper();
        let pid = child.id().unwrap();
        let start = start_time(pid).unwrap();
        // A live process recorded with a different start time stands for a reused PID.
        let mut other = spawn_sleeper();
        let other_pid = other.id().unwrap();
        write(
            &path,
            &[
                Entry {
                    pid,
                    start,
                    label: "test".into(),
                },
                Entry {
                    pid: other_pid,
                    start: "0".into(),
                    label: "reused".into(),
                },
                Entry {
                    pid: 999_999_999,
                    start: "1".into(),
                    label: "gone".into(),
                },
            ],
        );
        let killed = sweep(&path);
        assert_eq!(killed, vec![pid]);
        let status = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(!status.success());
        assert!(
            start_time(other_pid).is_some(),
            "an unrelated process survives"
        );
        other.kill().await.unwrap();
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn hardened_children_lead_their_own_group() {
        let mut child = spawn_sleeper();
        let pid = child.id().unwrap() as libc::pid_t;
        assert_eq!(unsafe { libc::getpgid(pid) }, pid);
        child.kill().await.unwrap();
    }

    /// The stand-in daemon for `children_die_with_a_killed_parent`: spawns a hardened child,
    /// prints its PID and waits to be killed. Runs only when that test launches it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore]
    async fn helper_parent() {
        if std::env::var_os("FROGG_PROCS_HELPER").is_none() {
            return;
        }
        let child = spawn_sleeper();
        println!("CHILD_PID={}", child.id().unwrap());
        std::mem::forget(child);
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }

    /// A daemon killed with SIGKILL takes its provider children with it (Linux).
    #[cfg(target_os = "linux")]
    #[test]
    fn children_die_with_a_killed_parent() {
        use std::io::BufRead;
        let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "agents::procs::tests::helper_parent",
                "--ignored",
                "--nocapture",
            ])
            .env("FROGG_PROCS_HELPER", "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = std::io::BufReader::new(parent.stdout.take().unwrap());
        let child: u32 = stdout
            .lines()
            .map_while(Result::ok)
            .find_map(|l| {
                l.strip_prefix("CHILD_PID=")
                    .map(|p| p.trim().parse().unwrap())
            })
            .expect("helper reported its child");
        assert!(start_time(child).is_some());
        parent.kill().unwrap();
        parent.wait().unwrap();
        let mut gone = false;
        for _ in 0..100 {
            let stat = std::fs::read_to_string(format!("/proc/{child}/stat")).ok();
            if stat.as_deref().is_none_or(|s| s.contains(") Z ")) {
                gone = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(gone, "the hardened child outlived its killed parent");
    }
}
