//! What agents and worktree setups may take of the host (`daemon.resources` in config.json):
//! how many jobs their builds run, at what priority, and how many setups run at once. Many
//! agents each building with every core would otherwise starve each other, the daemon and the
//! person at the machine. The user's own terminals are left alone.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};
use tokio::process::{Child, Command};

use crate::workspaces::host_counters;

pub const CARGO_JOBS: &str = "CARGO_BUILD_JOBS";
pub const CMAKE_JOBS: &str = "CMAKE_BUILD_PARALLEL_LEVEL";
/// The nice value of agents, setups and what they start.
#[cfg(unix)]
pub const NICE: i32 = 10;
pub const MAX_BUILD_JOBS: u64 = 1024;
pub const MAX_SETUPS: u64 = 64;

static HOME: OnceLock<PathBuf> = OnceLock::new();

/// Where the settings are read from. Without it (tests) the defaults apply.
pub fn init(home: &Path) {
    let _ = HOME.set(home.to_path_buf());
}

fn persisted() -> Value {
    HOME.get()
        .map(|home| crate::daemon_config::config_value(home))
        .unwrap_or(Value::Null)
}

fn whole(v: &Value, max: u64) -> Option<u64> {
    let n = v.as_f64().filter(|n| n.fract() == 0.0)?;
    (1.0..=max as f64).contains(&n).then_some(n as u64)
}

pub fn is_build_jobs(v: &Value) -> bool {
    matches!(v.as_str(), Some("auto" | "off")) || whole(v, MAX_BUILD_JOBS).is_some()
}

pub fn is_max_setups(v: &Value) -> bool {
    v.as_str() == Some("auto") || whole(v, MAX_SETUPS).is_some()
}

/// The settings in force: `stored` (`daemon.resources`) over the defaults. A value that does
/// not fit, written by hand, counts as not given.
pub fn resolve(stored: Option<&Value>) -> Value {
    let get = |key: &str, fits: fn(&Value) -> bool| {
        stored.and_then(|s| s.get(key)).filter(|v| fits(v)).cloned()
    };
    json!({
        "buildJobs": get("buildJobs", is_build_jobs).unwrap_or_else(|| json!("auto")),
        "lowerAgentPriority":
            get("lowerAgentPriority", Value::is_boolean).unwrap_or(Value::Bool(true)),
        "maxConcurrentSetups":
            get("maxConcurrentSetups", is_max_setups).unwrap_or_else(|| json!("auto")),
    })
}

fn settings() -> Value {
    resolve(persisted().pointer("/daemon/resources"))
}

fn cores() -> u64 {
    std::thread::available_parallelism().map_or(1, |n| n.get() as u64)
}

/// Memory in units of 10^9 bytes. The kernel keeps some for itself, so a 16 GiB machine reports
/// about 15.6 GiB; counted this way it is still at least 16.
fn ram_gb() -> u64 {
    host_counters::memory().0 / 1_000_000_000
}

fn auto_jobs(cores: u64, ram_gb: u64) -> u64 {
    cores.div_ceil(4).min(ram_gb / 8).clamp(2, 8)
}

fn auto_setups(ram_gb: u64) -> usize {
    match ram_gb {
        64.. => 4,
        32.. => 3,
        16.. => 2,
        _ => 1,
    }
}

/// How many worktree setups may run at once now.
pub fn max_setups() -> usize {
    whole(&settings()["maxConcurrentSetups"], MAX_SETUPS)
        .map_or_else(|| auto_setups(ram_gb()), |n| n as usize)
}

/// Jobs per build; None when builds are not capped.
fn build_jobs(setting: &Value) -> Option<u64> {
    if setting == "off" {
        return None;
    }
    Some(whole(setting, MAX_BUILD_JOBS).unwrap_or_else(|| auto_jobs(cores(), ram_gb())))
}

/// Whether a `.cargo/config.toml` sets `build.jobs`. Only the forms Cargo's own docs use are
/// looked for: `jobs` under `[build]`, `build.jobs` and `build = { jobs = .. }`.
fn sets_build_jobs(text: &str) -> bool {
    let bare = |key: &str| key.replace(['"', '\'', ' ', '\t'], "");
    let mut section = String::new();
    text.lines().any(|line| {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            section = bare(header.split(']').next().unwrap_or(""));
            return false;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| !line.starts_with('#')) else {
            return false;
        };
        match (section.as_str(), bare(key).as_str()) {
            ("build", "jobs") | ("", "build.jobs") => true,
            ("", "build") => value
                .split(['{', ','])
                .any(|part| part.split_once('=').is_some_and(|(k, _)| bare(k) == "jobs")),
            _ => false,
        }
    })
}

/// Whether Cargo, started in `cwd`, finds `build.jobs` in a config file.
fn cargo_config_sets_jobs(cwd: &Path, cargo_home: Option<&Path>) -> bool {
    let dirs = cwd.ancestors().map(|dir| dir.join(".cargo"));
    dirs.chain(cargo_home.map(Path::to_path_buf))
        .flat_map(|dir| [dir.join("config.toml"), dir.join("config")])
        .any(|file| std::fs::read_to_string(file).is_ok_and(|text| sets_build_jobs(&text)))
}

fn cap(
    jobs: u64,
    cwd: &Path,
    is_set: impl Fn(&str) -> bool,
    cargo_home: Option<&Path>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if !is_set(CARGO_JOBS) && !cargo_config_sets_jobs(cwd, cargo_home) {
        env.push((CARGO_JOBS.to_string(), jobs.to_string()));
    }
    if !is_set(CMAKE_JOBS) {
        env.push((CMAKE_JOBS.to_string(), jobs.to_string()));
    }
    env
}

fn default_cargo_home() -> Option<PathBuf> {
    let set = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty());
    set("CARGO_HOME").map(PathBuf::from).or_else(|| {
        let home = set("HOME").or_else(|| set("USERPROFILE"))?;
        Some(PathBuf::from(home).join(".cargo"))
    })
}

/// The variables that cap builds started in `cwd`, without any the user has a value for: in the
/// daemon's environment, in `env` (the provider's, the profile's or the project's) or, for
/// Cargo, in its config files.
pub fn build_env(cwd: &Path, env: &[(String, String)]) -> Vec<(String, String)> {
    let Some(jobs) = build_jobs(&settings()["buildJobs"]) else {
        return Vec::new();
    };
    let own = |key: &str| env.iter().rfind(|(k, _)| k == key).map(|(_, v)| v);
    let cargo_home = own("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(default_cargo_home);
    let is_set = |key: &str| own(key).is_some() || std::env::var_os(key).is_some();
    cap(jobs, cwd, is_set, cargo_home.as_deref())
}

/// [`build_env`] for one session of the Node provider sidecar, which adds the env config.json
/// gives `provider` itself.
pub fn sidecar_session_env(
    provider: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> Vec<(String, String)> {
    let config = persisted();
    let own = config["agents"]["providers"][provider]["env"].as_object();
    let own = own.into_iter().flatten();
    let mut all: Vec<_> = own
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect();
    all.extend_from_slice(env);
    build_env(cwd, &all)
}

/// Caps the builds of an agent or setup. Call it when `command` has its folder and environment.
pub fn cap_builds(command: &mut Command) {
    let std = command.as_std();
    let cwd = std
        .get_current_dir()
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    // One removed on purpose stays out too.
    let env: Vec<(String, String)> = std
        .get_envs()
        .filter_map(|(k, v)| {
            let value = v.unwrap_or_default().to_string_lossy().into_owned();
            Some((k.to_str()?.to_string(), value))
        })
        .collect();
    command.envs(build_env(&cwd, &env));
}

/// Starts `command` below the daemon and the user's own programs, unless that is off. What it
/// starts inherits it. Returns whether it did.
fn lower(command: &mut Command) -> bool {
    if settings()["lowerAgentPriority"] == false {
        return false;
    }
    #[cfg(target_os = "linux")]
    if crate::launch::is_launch(command.as_std()) {
        // Lowered from here once it runs: a `pre_exec` would cost what a launch saves.
        return true;
    }
    #[cfg(unix)]
    // SAFETY: getpriority and setpriority are plain system calls, and nothing allocates.
    unsafe {
        command.pre_exec(|| {
            // Best effort. Never raised: the daemon itself may run lower.
            if libc::getpriority(libc::PRIO_PROCESS, 0) < NICE {
                libc::setpriority(libc::PRIO_PROCESS, 0, NICE);
            }
            Ok(())
        });
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW,
        };
        // The flags replace those of `command::hidden`.
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    true
}

/// Runs `spawn` on `command` at the priority agents have.
pub fn spawn_low(
    mut command: Command,
    spawn: impl FnOnce(Command) -> std::io::Result<Child>,
) -> std::io::Result<Child> {
    let lowered = lower(&mut command);
    let child = spawn(command)?;
    #[cfg(target_os = "linux")]
    if let Some(pid) = child.id().filter(|_| lowered) {
        // SAFETY: as in `lower`; the child is not reaped yet, so the id is its own.
        unsafe {
            if libc::getpriority(libc::PRIO_PROCESS, pid) < NICE {
                libc::setpriority(libc::PRIO_PROCESS, pid, NICE);
            }
        }
        crate::autogroup::watch(pid);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = lowered;
    Ok(child)
}

/// [`crate::agents::procs::spawn`] for an agent or a setup of its own: capped and lowered.
pub fn spawn(mut command: Command) -> std::io::Result<Child> {
    cap_builds(&mut command);
    spawn_low(command, crate::agents::procs::spawn)
}

#[cfg(test)]
#[path = "resources_tests.rs"]
mod tests;
