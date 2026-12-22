//! `daemon.service.*` with no worker, ported from `session/daemon/daemon-service-installer.ts`
//! and its `daemon-session.ts` handlers.
//!
//! Like Node, the daemon never writes a unit itself: installing runs the CLI's own
//! `daemon install-service --json`. Under systemd that restarts the unit this process lives
//! in, so the work goes to a transient `systemd-run --user` unit outside our cgroup, after the
//! response is on the wire; the result lands in `<home>/service/install-result.json` and is
//! read back by the restarted daemon. Status covers systemd user units (Linux), launchd
//! agents (macOS) and the Windows `.cmd` service script.
//!
//! Everything touching the host goes through [`Deps`], so tests run with fakes only.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::branding;

/// `SERVICE_UNIT_VERSION`: bumped when `install-service` writes a materially different unit.
pub const SERVICE_UNIT_VERSION: u64 = 2;
/// A hand-off that has written no result in this long is treated as finished (and lost).
const INSTALL_STALE_MS: i64 = 3 * 60_000;
/// Let the install response flush before systemd stops this process.
const HANDOFF_DELAY: Duration = Duration::from_millis(300);

fn unit_version_key() -> String {
    format!("{}-unit-version", branding::ID)
}

/// Host access; [`SystemDeps`] in the daemon, fakes in tests.
pub trait Deps: Send + Sync {
    /// Node's `process.platform`: `linux`, `darwin`, `win32`, …
    fn platform(&self) -> String;
    fn env(&self, key: &str) -> Option<String>;
    fn env_all(&self) -> BTreeMap<String, String>;
    fn home_dir(&self) -> PathBuf;
    fn user(&self) -> String;
    fn uid(&self) -> Option<u32>;
    fn exists(&self, file: &Path) -> bool;
    fn read(&self, file: &Path) -> Option<String>;
    fn mtime_ms(&self, file: &Path) -> Option<i64>;
    fn write(&self, file: &Path, contents: &str);
    /// Whether this process runs inside the daemon's own systemd unit.
    fn inside_unit(&self) -> bool;
    /// `loginctl show-user` fallback when the linger marker can't be read.
    fn linger_from_loginctl(&self, user: &str) -> Option<bool>;
    /// Starts `program` detached with exactly `env`, stdio ignored.
    fn spawn_detached(&self, program: &str, args: &[String], env: &BTreeMap<String, String>);
    fn now_ms(&self) -> i64;
}

pub struct SystemDeps;

fn node_platform() -> String {
    match std::env::consts::OS {
        "macos" => "darwin".into(),
        "windows" => "win32".into(),
        other => other.into(),
    }
}

impl Deps for SystemDeps {
    fn platform(&self) -> String {
        node_platform()
    }
    fn env(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
    fn env_all(&self) -> BTreeMap<String, String> {
        std::env::vars().collect()
    }
    fn home_dir(&self) -> PathBuf {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .unwrap_or_default()
    }
    fn user(&self) -> String {
        #[cfg(unix)]
        unsafe {
            let pw = libc::getpwuid(libc::getuid());
            if !pw.is_null() && !(*pw).pw_name.is_null() {
                if let Ok(name) = std::ffi::CStr::from_ptr((*pw).pw_name).to_str() {
                    return name.to_string();
                }
            }
        }
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default()
    }
    fn uid(&self) -> Option<u32> {
        #[cfg(unix)]
        return Some(unsafe { libc::getuid() });
        #[cfg(not(unix))]
        None
    }
    fn exists(&self, file: &Path) -> bool {
        file.exists()
    }
    fn read(&self, file: &Path) -> Option<String> {
        std::fs::read_to_string(file).ok()
    }
    fn mtime_ms(&self, file: &Path) -> Option<i64> {
        let modified = std::fs::metadata(file).ok()?.modified().ok()?;
        let ms = modified
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis();
        Some(ms as i64)
    }
    fn write(&self, file: &Path, contents: &str) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, contents);
    }
    fn inside_unit(&self) -> bool {
        std::fs::read_to_string("/proc/self/cgroup")
            .is_ok_and(|c| c.contains(&format!("{}.service", branding::SERVICE_NAME)))
    }
    fn linger_from_loginctl(&self, user: &str) -> Option<bool> {
        // Read-only query; never a unit operation. Not run under `cargo test`.
        if cfg!(test) {
            panic!("tests must not call loginctl");
        }
        let output = crate::command::hidden_std("loginctl")
            .args(["show-user", user, "--property=Linger"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).contains("Linger=yes"))
    }
    fn spawn_detached(&self, program: &str, args: &[String], env: &BTreeMap<String, String>) {
        // Node's assertServiceHandoffAllowed: a test must never reach the real service.
        if cfg!(test) {
            panic!("tests must not hand off a real service install");
        }
        let mut command = crate::command::hidden_std(program);
        command
            .args(args)
            .env_clear()
            .envs(env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        match command.spawn() {
            // Reap it so it never lingers as a zombie while we're still alive.
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
            }
            Err(error) => tracing::warn!(%error, program, "service install hand-off failed"),
        }
    }
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or_default()
    }
}

/// `readUnitVersion`: the stamp out of a unit, or None.
pub fn read_unit_version(unit: &str) -> Option<u64> {
    let key = unit_version_key();
    unit.lines().find_map(|line| {
        let rest = line.trim_end().strip_prefix('#')?.trim_start();
        let value = rest.strip_prefix(key.as_str())?.strip_prefix(':')?.trim();
        (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
            .then(|| value.parse().ok())
            .flatten()
    })
}

/// `parseInstallResult`: `{ ok, message }` out of whatever `install-service --json` printed.
pub fn parse_install_result(text: &str) -> (bool, String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (false, "The installer printed nothing.".into());
    }
    let lines: Vec<&str> = trimmed
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .collect();
    for candidate in std::iter::once(trimmed).chain(lines.iter().rev().copied()) {
        let Ok(parsed) = serde_json::from_str::<Value>(candidate) else {
            continue;
        };
        if let Some(found) = find_result(&parsed) {
            return found;
        }
    }
    let first: String = lines
        .first()
        .map(|l| l.chars().take(300).collect())
        .unwrap_or_default();
    (false, first)
}

fn find_result(value: &Value) -> Option<(bool, String)> {
    let record = value.as_object()?;
    if let Some(action) = record.get("action").and_then(Value::as_str) {
        let message = record
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(action);
        return Some((action == "installed", message.to_string()));
    }
    if let Some(message) = record
        .get("error")
        .filter(|e| e.is_object())
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
    {
        return Some((false, message.to_string()));
    }
    ["data", "result", "payload"]
        .iter()
        .find_map(|key| record.get(*key).and_then(find_result))
}

pub struct ServiceInstaller {
    home: PathBuf,
    cli_launcher: Option<String>,
    desktop_managed: bool,
    deps: Arc<dyn Deps>,
}

impl ServiceInstaller {
    pub fn new(
        home: PathBuf,
        cli_launcher: Option<String>,
        desktop_managed: bool,
        deps: Arc<dyn Deps>,
    ) -> Self {
        let cli_launcher = cli_launcher.or_else(|| {
            deps.env(&branding::env_key("CLI"))
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        });
        Self {
            home,
            cli_launcher,
            desktop_managed,
            deps,
        }
    }

    /// This daemon's installer, from its own install description.
    pub fn for_host(home: &Path) -> Self {
        let launcher = crate::daemon_update::own_install()
            .cli_launcher
            .as_ref()
            .map(|p| p.display().to_string());
        Self::new(
            home.to_path_buf(),
            launcher,
            crate::daemon_update::desktop_managed(),
            Arc::new(SystemDeps),
        )
    }

    fn result_file(&self) -> PathBuf {
        self.home.join("service").join("install-result.json")
    }

    fn started_file(&self) -> PathBuf {
        self.home.join("service").join("install-started.json")
    }

    fn unit_dir(&self) -> PathBuf {
        let config_home = self
            .deps
            .env("XDG_CONFIG_HOME")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.deps.home_dir().join(".config"));
        config_home.join("systemd").join("user")
    }

    fn service_file(&self) -> Option<PathBuf> {
        match self.deps.platform().as_str() {
            "linux" => Some(
                self.unit_dir()
                    .join(format!("{}.service", branding::SERVICE_NAME)),
            ),
            "darwin" => Some(
                self.deps
                    .home_dir()
                    .join("Library")
                    .join("LaunchAgents")
                    .join(format!("{}.plist", branding::LAUNCHD_LABEL)),
            ),
            "win32" => Some(
                self.home
                    .join("service")
                    .join(format!("{}.cmd", branding::SERVICE_NAME)),
            ),
            _ => None,
        }
    }

    fn install_blocker(&self) -> Option<String> {
        let platform = self.deps.platform();
        if platform != "linux" && platform != "darwin" {
            return Some(format!(
                "Installing the service from the app isn't supported on {platform} yet. Run: {} daemon install-service",
                branding::CLI_NAME
            ));
        }
        if self.desktop_managed {
            return Some(format!(
                "This daemon is managed by the {} desktop app.",
                branding::NAME
            ));
        }
        if self.deps.env("FROGG_DOCKER").as_deref() == Some("1") {
            return Some(
                "This daemon runs in a container; its container runtime keeps it running.".into(),
            );
        }
        if self.cli_launcher.is_none() {
            return Some(format!(
                "This daemon wasn't started from an installed {0} CLI. Run: {0} daemon install-service",
                branding::CLI_NAME
            ));
        }
        None
    }

    fn linger(&self) -> Option<bool> {
        if self.deps.platform() != "linux" {
            return None;
        }
        let user = self.deps.user();
        if user.is_empty() {
            return None;
        }
        if self
            .deps
            .exists(&Path::new("/var/lib/systemd/linger").join(&user))
        {
            return Some(true);
        }
        Some(self.deps.linger_from_loginctl(&user).unwrap_or(false))
    }

    fn last_install(&self) -> Value {
        let file = self.result_file();
        // Empty while a run is in flight: the shell redirect truncates it as the CLI starts.
        match (self.deps.read(&file), self.deps.mtime_ms(&file)) {
            (Some(text), Some(at)) if !text.trim().is_empty() => {
                let (ok, message) = parse_install_result(&text);
                json!({ "at": crate::files::iso_from_ms(at), "ok": ok, "message": message })
            }
            _ => Value::Null,
        }
    }

    fn installing(&self) -> bool {
        let Some(started) = self.deps.mtime_ms(&self.started_file()) else {
            return false;
        };
        if self.deps.now_ms() - started > INSTALL_STALE_MS {
            return false;
        }
        let Some(finished) = self.deps.mtime_ms(&self.result_file()) else {
            return true;
        };
        // Only a result written after the start marker with content in it means "done".
        finished < started
            || self
                .deps
                .read(&self.result_file())
                .is_none_or(|t| t.trim().is_empty())
    }

    /// `DaemonServiceStatus`.
    pub fn status(&self) -> Value {
        let platform = self.deps.platform();
        let linux = platform == "linux";
        let supported = matches!(platform.as_str(), "linux" | "darwin" | "win32");
        let file = self.service_file();
        let unit = file.as_deref().and_then(|f| self.deps.read(f));
        let installed = file
            .as_deref()
            .is_some_and(|f| unit.is_some() || self.deps.exists(f));
        let unit_version = if linux {
            unit.as_deref().and_then(read_unit_version)
        } else {
            None
        };
        let current = if installed && linux {
            unit_version.unwrap_or(0) >= SERVICE_UNIT_VERSION
        } else {
            installed
        };
        let supervisor = linux.then(|| {
            self.deps.exists(
                &self
                    .unit_dir()
                    .join(format!("{}-supervisor.service", branding::SERVICE_NAME)),
            )
        });
        let linger = self.linger();
        let blocker = self.install_blocker();
        let needs_action = supported
            && (!installed || !current || supervisor == Some(false) || linger == Some(false));
        json!({
            "platform": platform,
            "supported": supported,
            "canInstall": blocker.is_none(),
            "reason": blocker,
            "underService": linux.then(|| self.deps.inside_unit()),
            "daemon": {
                "installed": installed,
                "current": current,
                "file": file.map(|f| f.display().to_string()),
                "unitVersion": unit_version,
                "latestVersion": SERVICE_UNIT_VERSION,
            },
            "supervisor": supervisor,
            "linger": linger,
            "needsAction": needs_action,
            "installing": self.installing(),
            "lastInstall": self.last_install(),
        })
    }

    /// Validates and returns `(accepted, restarting, error)`; the caller replies, then
    /// calls [`Self::hand_off`].
    pub fn prepare(&self) -> (bool, bool, Option<String>) {
        if let Some(blocker) = self.install_blocker() {
            return (false, false, Some(blocker));
        }
        if self.installing() {
            return (false, false, Some("An install is already running.".into()));
        }
        (true, true, None)
    }

    pub fn hand_off(&self) {
        let Some(launcher) = self.cli_launcher.clone() else {
            return;
        };
        self.deps.write(
            &self.started_file(),
            &json!({ "at": crate::files::iso_from_ms(self.deps.now_ms()) }).to_string(),
        );
        let home = self.home.display().to_string();
        let result_file = self.result_file().display().to_string();
        let inside = self.deps.inside_unit();
        let linux = self.deps.platform() == "linux";
        // Not under the service: this daemon holds the port, so it stops first and the
        // service's own daemon takes over. Under the service, install-service's restart does
        // it. A failed install must not leave the user with no daemon: bring the old one back.
        let script = if inside {
            r#""$0" daemon install-service --json --home "$1" >"$2" 2>&1"#.to_string()
        } else {
            concat!(
                r#""$0" daemon stop --home "$1" >/dev/null 2>&1; "#,
                r#""$0" daemon install-service --json --home "$1" >"$2" 2>&1 || "#,
                r#""$0" daemon start --home "$1" >/dev/null 2>&1"#
            )
            .to_string()
        };
        let sh_args = vec![
            "-c".to_string(),
            script,
            launcher,
            home.clone(),
            result_file,
        ];
        let mut env = self.deps.env_all();
        env.insert(branding::env_key("HOME"), home.clone());
        env.remove("NOTIFY_SOCKET");
        env.remove("INVOCATION_ID");
        // `systemctl --user` needs the user bus; a daemon started outside a login session lacks it.
        if linux && env.get("XDG_RUNTIME_DIR").is_none_or(|v| v.is_empty()) {
            if let Some(uid) = self.deps.uid() {
                env.insert("XDG_RUNTIME_DIR".into(), format!("/run/user/{uid}"));
            }
        }
        if linux && inside {
            // PUBLIC_LISTEN names the daemon's real address; behind the Rust front LISTEN is
            // the worker's loopback port and must never reach the unit (#241).
            let mut setenv: Vec<(String, String)> = Vec::new();
            for key in [
                "PATH".to_string(),
                "HOME".into(),
                "XDG_CONFIG_HOME".into(),
                "XDG_RUNTIME_DIR".into(),
                "FROGG_LISTEN".into(),
                "FROGG_PUBLIC_LISTEN".into(),
                branding::env_key("PUBLIC_LISTEN"),
            ] {
                if let Some(value) = env.get(&key).filter(|v| !v.is_empty()) {
                    if !setenv.iter().any(|(k, _)| *k == key) {
                        setenv.push((key, value.clone()));
                    }
                }
            }
            // systemd-run rejects a repeated --setenv.
            let home_key = branding::env_key("HOME");
            setenv.retain(|(k, _)| *k != home_key);
            setenv.push((home_key, home));
            let mut args = vec![
                "--user".to_string(),
                "--collect".into(),
                "--quiet".into(),
                format!(
                    "--unit={}-service-install-{}",
                    branding::ID,
                    self.deps.now_ms()
                ),
            ];
            args.extend(setenv.into_iter().map(|(k, v)| format!("--setenv={k}={v}")));
            args.push("--".into());
            args.push("/bin/sh".into());
            args.extend(sh_args);
            tracing::info!("handing service install to a transient systemd unit");
            self.deps.spawn_detached("systemd-run", &args, &env);
            return;
        }
        tracing::info!(inside, "running service install detached");
        self.deps.spawn_detached("/bin/sh", &sh_args, &env);
    }
}

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "daemon.service.get_status.request" | "daemon.service.install.request"
    )
}

/// The reply to a `daemon.service.*` request; for an accepted install, the hand-off is
/// scheduled after [`HANDOFF_DELAY`] so the reply goes out first.
pub fn handle(installer: Arc<ServiceInstaller>, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    match kind {
        "daemon.service.get_status.request" => Some(json!({
            "type": "daemon.service.get_status.response",
            "payload": { "requestId": request_id, "status": installer.status(), "error": null },
        })),
        "daemon.service.install.request" => {
            let (accepted, restarting, error) = installer.prepare();
            if accepted {
                std::thread::spawn(move || {
                    std::thread::sleep(HANDOFF_DELAY);
                    installer.hand_off();
                });
            }
            Some(json!({
                "type": "daemon.service.install.response",
                "payload": {
                    "requestId": request_id, "accepted": accepted,
                    "restarting": restarting, "error": error,
                },
            }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        platform: String,
        env: BTreeMap<String, String>,
        files: Mutex<HashMap<PathBuf, (String, i64)>>,
        inside: bool,
        linger: Option<bool>,
        now: i64,
        spawned: Mutex<Vec<(String, Vec<String>, BTreeMap<String, String>)>>,
    }

    impl Fake {
        fn linux() -> Self {
            Self {
                platform: "linux".into(),
                env: [("PATH".to_string(), "/usr/bin".to_string())].into(),
                now: 1_000_000_000,
                ..Default::default()
            }
        }
        fn put(&self, file: PathBuf, text: &str, at: i64) {
            self.files.lock().unwrap().insert(file, (text.into(), at));
        }
    }

    impl Deps for Fake {
        fn platform(&self) -> String {
            self.platform.clone()
        }
        fn env(&self, key: &str) -> Option<String> {
            self.env.get(key).cloned()
        }
        fn env_all(&self) -> BTreeMap<String, String> {
            self.env.clone()
        }
        fn home_dir(&self) -> PathBuf {
            "/home/u".into()
        }
        fn user(&self) -> String {
            "u".into()
        }
        fn uid(&self) -> Option<u32> {
            Some(1000)
        }
        fn exists(&self, file: &Path) -> bool {
            self.files.lock().unwrap().contains_key(file)
        }
        fn read(&self, file: &Path) -> Option<String> {
            self.files.lock().unwrap().get(file).map(|f| f.0.clone())
        }
        fn mtime_ms(&self, file: &Path) -> Option<i64> {
            self.files.lock().unwrap().get(file).map(|f| f.1)
        }
        fn write(&self, file: &Path, contents: &str) {
            self.put(file.to_path_buf(), contents, self.now);
        }
        fn inside_unit(&self) -> bool {
            self.inside
        }
        fn linger_from_loginctl(&self, _: &str) -> Option<bool> {
            self.linger
        }
        fn spawn_detached(&self, program: &str, args: &[String], env: &BTreeMap<String, String>) {
            self.spawned
                .lock()
                .unwrap()
                .push((program.into(), args.to_vec(), env.clone()));
        }
        fn now_ms(&self) -> i64 {
            self.now
        }
    }

    const HOME: &str = "/home/u/.frogg-test";

    fn installer(fake: Fake, launcher: Option<&str>) -> (ServiceInstaller, Arc<Fake>) {
        let fake = Arc::new(fake);
        let deps: Arc<dyn Deps> = fake.clone();
        (
            ServiceInstaller::new(HOME.into(), launcher.map(String::from), false, deps),
            fake,
        )
    }

    fn unit_path() -> PathBuf {
        PathBuf::from(format!(
            "/home/u/.config/systemd/user/{}.service",
            branding::SERVICE_NAME
        ))
    }

    fn stamped(v: u64) -> String {
        format!("[Unit]\n# {}: {v}\n", unit_version_key())
    }

    #[test]
    fn reads_the_unit_stamp() {
        assert_eq!(read_unit_version(&stamped(2)), Some(2));
        assert_eq!(read_unit_version("[Unit]\n"), None);
        assert_eq!(
            read_unit_version(&format!("#  {}:7  ", unit_version_key())),
            Some(7)
        );
    }

    #[test]
    fn parses_install_results_like_node() {
        assert_eq!(parse_install_result("").0, false);
        assert_eq!(
            parse_install_result("noise\n{\"action\":\"installed\",\"message\":\"done\"}"),
            (true, "done".into())
        );
        assert_eq!(
            parse_install_result("{\"data\":{\"action\":\"skipped\"}}"),
            (false, "skipped".into())
        );
        assert_eq!(
            parse_install_result("{\"error\":{\"message\":\"boom\"}}"),
            (false, "boom".into())
        );
        assert_eq!(parse_install_result("plain\nfail"), (false, "plain".into()));
    }

    #[test]
    fn linux_status_flags_an_outdated_unit_and_missing_linger() {
        let (svc, fake) = installer(Fake::linux(), Some("/opt/bin/frogg"));
        fake.put(unit_path(), &stamped(1), 1);
        let s = svc.status();
        assert_eq!(s["platform"], "linux");
        assert_eq!(s["canInstall"], true);
        assert_eq!(s["daemon"]["installed"], true);
        assert_eq!(s["daemon"]["current"], false);
        assert_eq!(s["daemon"]["unitVersion"], 1);
        assert_eq!(s["daemon"]["latestVersion"], SERVICE_UNIT_VERSION);
        assert_eq!(s["supervisor"], false);
        assert_eq!(s["linger"], false);
        assert_eq!(s["underService"], false);
        assert_eq!(s["needsAction"], true);
        assert_eq!(s["installing"], false);
        assert_eq!(s["lastInstall"], Value::Null);

        fake.put(unit_path(), &stamped(2), 1);
        fake.put(
            PathBuf::from(format!(
                "/home/u/.config/systemd/user/{}-supervisor.service",
                branding::SERVICE_NAME
            )),
            "",
            1,
        );
        fake.put("/var/lib/systemd/linger/u".into(), "", 1);
        let s = svc.status();
        assert_eq!(s["daemon"]["current"], true);
        assert_eq!(s["linger"], true);
        assert_eq!(s["needsAction"], false);
    }

    #[test]
    fn darwin_and_windows_status() {
        let mut mac = Fake::linux();
        mac.platform = "darwin".into();
        let (svc, fake) = installer(mac, Some("/opt/bin/frogg"));
        let plist = PathBuf::from(format!(
            "/home/u/Library/LaunchAgents/{}.plist",
            branding::LAUNCHD_LABEL
        ));
        fake.put(plist.clone(), "<plist/>", 1);
        let s = svc.status();
        assert_eq!(s["daemon"]["file"], plist.display().to_string());
        assert_eq!(s["daemon"]["current"], true);
        assert_eq!(s["supervisor"], Value::Null);
        assert_eq!(s["linger"], Value::Null);
        assert_eq!(s["underService"], Value::Null);
        assert_eq!(s["needsAction"], false);
        assert_eq!(s["canInstall"], true);

        let mut win = Fake::linux();
        win.platform = "win32".into();
        let (svc, _) = installer(win, Some("C:/frogg.cmd"));
        let s = svc.status();
        assert_eq!(s["supported"], true);
        assert_eq!(s["canInstall"], false);
        assert!(s["reason"]
            .as_str()
            .unwrap()
            .contains("isn't supported on win32"));
        assert_eq!(s["daemon"]["installed"], false);
        assert_eq!(s["needsAction"], true);
        assert!(svc.prepare().2.is_some());

        let mut other = Fake::linux();
        other.platform = "freebsd".into();
        let (svc, _) = installer(other, Some("/x"));
        let s = svc.status();
        assert_eq!(s["supported"], false);
        assert_eq!(s["daemon"]["file"], Value::Null);
        assert_eq!(s["needsAction"], false);
    }

    #[test]
    fn blockers() {
        let (svc, _) = installer(Fake::linux(), None);
        assert!(svc
            .prepare()
            .2
            .unwrap()
            .contains("wasn't started from an installed"));
        let mut docker = Fake::linux();
        docker.env.insert("FROGG_DOCKER".into(), "1".into());
        let (svc, _) = installer(docker, Some("/x"));
        assert!(svc.prepare().2.unwrap().contains("container"));
        let fake: Arc<dyn Deps> = Arc::new(Fake::linux());
        let svc = ServiceInstaller::new(HOME.into(), Some("/x".into()), true, fake);
        assert!(svc.prepare().2.unwrap().contains("desktop app"));
        let mut via_env = Fake::linux();
        via_env
            .env
            .insert(branding::env_key("CLI"), "/opt/cli".into());
        let (svc, _) = installer(via_env, None);
        assert_eq!(svc.prepare(), (true, true, None));
    }

    #[test]
    fn hand_off_outside_the_unit_stops_installs_and_restores() {
        let (svc, fake) = installer(Fake::linux(), Some("/opt/bin/frogg"));
        svc.hand_off();
        let spawned = fake.spawned.lock().unwrap();
        let (program, args, env) = &spawned[0];
        assert_eq!(program, "/bin/sh");
        assert_eq!(args[0], "-c");
        assert!(args[1].contains("daemon stop"));
        assert!(args[1].contains("|| \"$0\" daemon start"));
        assert_eq!(args[2], "/opt/bin/frogg");
        assert_eq!(args[3], HOME);
        assert_eq!(args[4], format!("{HOME}/service/install-result.json"));
        assert_eq!(env[&branding::env_key("HOME")], HOME);
        assert_eq!(env["XDG_RUNTIME_DIR"], "/run/user/1000");
        drop(spawned);
        // The start marker makes a second install wait.
        assert!(svc.installing());
        assert_eq!(
            svc.prepare().2.as_deref(),
            Some("An install is already running.")
        );
    }

    #[test]
    fn hand_off_inside_the_unit_uses_systemd_run() {
        let mut f = Fake::linux();
        f.inside = true;
        f.env.insert("NOTIFY_SOCKET".into(), "/run/x".into());
        f.env.insert("FROGG_LISTEN".into(), "127.0.0.1:1".into());
        let (svc, fake) = installer(f, Some("/opt/bin/frogg"));
        svc.hand_off();
        let spawned = fake.spawned.lock().unwrap();
        let (program, args, env) = &spawned[0];
        assert_eq!(program, "systemd-run");
        assert_eq!(&args[..3], ["--user", "--collect", "--quiet"]);
        assert!(args[3].starts_with(&format!("--unit={}-service-install-", branding::ID)));
        assert!(args.contains(&"--setenv=PATH=/usr/bin".to_string()));
        assert!(args.contains(&format!("--setenv={}={HOME}", branding::env_key("HOME"))));
        let sh = args.iter().position(|a| a == "/bin/sh").unwrap();
        assert_eq!(args[sh - 1], "--");
        assert!(!args[sh + 2].contains("daemon stop"));
        assert!(!env.contains_key("NOTIFY_SOCKET"));
        let setenvs = args.iter().filter(|a| a.starts_with("--setenv=")).count();
        let unique: std::collections::HashSet<_> = args
            .iter()
            .filter_map(|a| a.strip_prefix("--setenv=")?.split('=').next())
            .collect();
        assert_eq!(setenvs, unique.len());
    }

    #[test]
    fn installing_and_last_install_follow_the_files() {
        let (svc, fake) = installer(Fake::linux(), Some("/x"));
        let started = PathBuf::from(format!("{HOME}/service/install-started.json"));
        let result = PathBuf::from(format!("{HOME}/service/install-result.json"));
        fake.put(started.clone(), "{}", fake.now - 1000);
        fake.put(result.clone(), "", fake.now - 500);
        assert!(svc.installing());
        assert_eq!(svc.status()["lastInstall"], Value::Null);
        fake.put(
            result.clone(),
            "{\"action\":\"installed\",\"message\":\"ok\"}",
            fake.now - 500,
        );
        assert!(!svc.installing());
        let last = &svc.status()["lastInstall"];
        assert_eq!(last["ok"], true);
        assert_eq!(last["message"], "ok");
        // Stale marker: not installing.
        fake.put(started, "{}", fake.now - INSTALL_STALE_MS - 1);
        fake.put(result, "", fake.now - 500);
        assert!(!svc.installing());
    }

    #[test]
    fn rpc_replies() {
        let (svc, fake) = installer(Fake::linux(), None);
        let svc = Arc::new(svc);
        let s = handle(
            svc.clone(),
            &json!({"type":"daemon.service.get_status.request","requestId":"r"}),
        )
        .unwrap();
        assert_eq!(s["type"], "daemon.service.get_status.response");
        assert_eq!(s["payload"]["error"], Value::Null);
        assert_eq!(s["payload"]["status"]["platform"], "linux");
        let i = handle(
            svc,
            &json!({"type":"daemon.service.install.request","requestId":"r"}),
        )
        .unwrap();
        assert_eq!(i["payload"]["accepted"], false);
        assert!(i["payload"]["error"].is_string());
        assert!(fake.spawned.lock().unwrap().is_empty());
    }
}
