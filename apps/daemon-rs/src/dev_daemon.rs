//! `daemon.dev_daemon.*`, ported from `session/daemon/dev-daemon-service.ts` and the
//! `handleDevDaemon*Request` handlers in `daemon-session.ts`.
//!
//! Launches and stops dev builds: `npm run dev:live` in a source checkout of this repo, which
//! runs that checkout's daemon and web app on free ports it picks and reports through its
//! control endpoint. One per checkout, any number at once. Each launcher runs in its own process
//! group so stopping it takes its daemon and web app with it.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const STOP_TIMEOUT: Duration = Duration::from_secs(10);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
/// A launcher that dies this soon failed to start; its log says why.
const STARTUP_CHECK: Duration = Duration::from_secs(4);

pub fn claims(kind: &str) -> bool {
    kind.starts_with("daemon.dev_daemon.") && kind.ends_with(".request")
}

#[derive(Clone, Debug)]
struct Control {
    url: String,
    token: String,
    pid: u32,
    daemon_port: Option<f64>,
    web_port: Option<f64>,
}

#[derive(Clone, Debug)]
struct Checkout {
    cwd: String,
    name: String,
    branch: Option<String>,
}

pub struct DevDaemon {
    env: HashMap<String, String>,
    /// The launcher command; `npm run dev:live` outside tests.
    launcher: Vec<String>,
    startup_check: Duration,
    /// Checkouts seen by the last status call, so a bare `stop` can find every running build.
    known: Mutex<BTreeSet<String>>,
}

fn live_dir(cwd: &str) -> PathBuf {
    Path::new(cwd).join(".dev").join("live")
}

fn now_iso() -> String {
    crate::companion::now_iso()
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks the process exists.
    pid > 0 && unsafe { libc::kill(pid as i32, 0) } == 0
}
#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn kill_group(pid: u32, signal: i32) {
    // SAFETY: plain signal delivery.
    unsafe {
        if libc::kill(-(pid as i32), signal) != 0 {
            // A launcher started by hand is not a group leader; it stops its own children.
            libc::kill(pid as i32, signal);
        }
    }
}
#[cfg(not(unix))]
fn kill_group(_pid: u32, _signal: i32) {}

#[cfg(unix)]
const SIGTERM: i32 = libc::SIGTERM;
#[cfg(unix)]
const SIGKILL: i32 = libc::SIGKILL;
#[cfg(not(unix))]
const SIGTERM: i32 = 15;
#[cfg(not(unix))]
const SIGKILL: i32 = 9;

/// Removes ANSI escape sequences (`stripVTControlCharacters`).
fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `: <last error line>` from the launcher log, or "" when there is none.
fn last_log_line(log: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(log) else {
        return String::new();
    };
    let text = strip_ansi(&text);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = &lines[lines.len().saturating_sub(40)..];
    let is_error = |l: &&&str| {
        let word: String = l
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        word == "error" || word.ends_with("Error")
    };
    let line = tail.iter().rev().find(is_error).or(tail.last());
    line.map(|l| format!(": {l}")).unwrap_or_default()
}

/// A checkout `dev:live` can run in: this repo's launcher script and its package script.
pub fn is_dev_checkout(cwd: &str) -> bool {
    let root = Path::new(cwd);
    if !root.join("scripts/dev/preview.mts").exists() {
        return false;
    }
    std::fs::read_to_string(root.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|p| p["scripts"]["dev:live"].is_string())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// One request to a launcher's control endpoint: (status, body).
async fn control_request(url: &str, method: &str, token: &str) -> Result<(u16, Value), String> {
    use http_body_util::{BodyExt, Empty};
    use hyper_util::client::legacy::Client;
    use hyper_util::rt::TokioExecutor;
    let client: Client<_, Empty<hyper::body::Bytes>> =
        Client::builder(TokioExecutor::new()).build_http();
    let request = hyper::Request::builder()
        .method(method)
        .uri(url)
        .header("authorization", format!("Bearer {token}"))
        .body(Empty::new())
        .map_err(|e| e.to_string())?;
    let fut = async {
        let response = client.request(request).await.map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    };
    tokio::time::timeout(CONTROL_TIMEOUT, fut)
        .await
        .map_err(|_| "The operation was aborted due to timeout".to_string())?
}

impl DevDaemon {
    pub fn new(env: HashMap<String, String>) -> Self {
        Self {
            env,
            launcher: vec!["npm".into(), "run".into(), "dev:live".into()],
            startup_check: STARTUP_CHECK,
            known: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn from_process_env() -> Self {
        Self::new(std::env::vars().collect())
    }

    pub fn unsupported_reason(&self) -> Option<&'static str> {
        cfg!(windows).then_some("Launching a dev build needs Linux or macOS.")
    }

    /// This daemon is a dev build: `dev:live` hands it its launcher's control file.
    fn is_self(&self) -> bool {
        self.env
            .get("FROGG_DEV_CONTROL_FILE")
            .is_some_and(|v| !v.is_empty())
    }

    fn self_root(&self) -> Option<String> {
        if let Some(root) = self.env.get("FROGG_DEV_ROOT") {
            return Some(root.clone());
        }
        let file = self
            .env
            .get("FROGG_DEV_CONTROL_FILE")
            .filter(|v| !v.is_empty())?;
        let dir = Path::new(file).parent()?.join("../..");
        Some(normalize(&dir))
    }

    fn read_control(&self, file: &Path) -> Option<Control> {
        let v = read_json(file)?;
        let pid = v["pid"].as_f64()? as u32;
        if !pid_alive(pid) {
            return None;
        }
        Some(Control {
            url: v["url"].as_str()?.to_string(),
            token: v["token"].as_str()?.to_string(),
            pid,
            daemon_port: v["daemonPort"].as_f64(),
            web_port: v["webPort"].as_f64(),
        })
    }

    fn control_for(&self, cwd: &str) -> Option<Control> {
        if self.is_self() && Some(cwd) == self.self_root().as_deref() {
            let file = self.env.get("FROGG_DEV_CONTROL_FILE")?;
            return self.read_control(Path::new(file));
        }
        self.read_control(&live_dir(cwd).join("control.json"))
    }

    /// `launcher.json`: (pid, startedAt) while that pid lives.
    fn launch_record(&self, cwd: &str) -> Option<(u32, Value)> {
        let v = read_json(&live_dir(cwd).join("launcher.json"))?;
        let pid = v["pid"].as_f64()? as u32;
        pid_alive(pid).then(|| (pid, v["startedAt"].clone()))
    }

    fn launcher_pid(&self, cwd: &str) -> Option<u32> {
        self.control_for(cwd)
            .map(|c| c.pid)
            .or_else(|| self.launch_record(cwd).map(|(pid, _)| pid))
    }

    async fn launcher_status(&self, control: &Control) -> Option<Value> {
        match control_request(&format!("{}/status", control.url), "GET", &control.token).await {
            Ok((status, body)) if (200..300).contains(&status) && body.is_object() => Some(body),
            _ => None,
        }
    }

    /// Asks a launcher to rebuild: the one in `cwd`, else this daemon's own, else the first
    /// running one. Returns an error message, or None once it has accepted.
    pub async fn rebuild(&self, target: &str, cwd: Option<&str>) -> Option<String> {
        let resolved = cwd
            .map(str::to_string)
            .or_else(|| self.self_root())
            .or_else(|| {
                let known = self.known.lock().unwrap().clone();
                known.into_iter().find(|c| self.control_for(c).is_some())
            });
        let Some(control) = resolved.and_then(|c| self.control_for(&c)) else {
            return Some("That dev build's launcher is not running.".into());
        };
        let url = format!("{}/rebuild?target={target}", control.url);
        match control_request(&url, "POST", &control.token).await {
            Ok((status, _)) if (200..300).contains(&status) => None,
            Ok((status, body)) => Some(
                body["error"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("The launcher answered {status}.")),
            ),
            Err(e) => Some(e),
        }
    }

    /// `DaemonDevDaemonStatus` over the host's workspaces (`projects/workspaces.json`).
    pub async fn status(&self, workspaces: &[crate::store::registry::WorkspaceRecord]) -> Value {
        let reason = self.unsupported_reason();
        let mut checkouts: Vec<Checkout> = Vec::new();
        for w in workspaces {
            if w.archived_at.is_some() || checkouts.iter().any(|c| c.cwd == w.cwd) {
                continue;
            }
            if !is_dev_checkout(&w.cwd) {
                continue;
            }
            let name = w
                .title
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| w.display_name.clone());
            checkouts.push(Checkout {
                cwd: w.cwd.clone(),
                name,
                branch: w.branch.clone(),
            });
        }
        let self_root = if self.is_self() {
            self.self_root()
        } else {
            None
        };
        if let Some(root) = &self_root {
            if !checkouts.iter().any(|c| &c.cwd == root) {
                let name = Path::new(root)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                checkouts.push(Checkout {
                    cwd: root.clone(),
                    name,
                    branch: None,
                });
            }
        }
        *self.known.lock().unwrap() = checkouts.iter().map(|c| c.cwd.clone()).collect();
        let mut instances = Vec::new();
        for checkout in &checkouts {
            if let Some(instance) = self.instance(checkout).await {
                instances.push(instance);
            }
        }
        // Older clients read one dev build from the top-level fields: this daemon's own, else
        // the first.
        let primary = instances
            .iter()
            .find(|i| self_root.as_deref().is_some_and(|r| i["cwd"] == r))
            .or(instances.first());
        let mut out = json!({
            "supported": reason.is_none(),
            "reason": reason,
            "checkouts": checkouts.iter().map(|c| json!({
                "cwd": c.cwd, "name": c.name, "branch": c.branch,
            })).collect::<Vec<_>>(),
            "isSelf": self.is_self(),
        });
        let legacy = match primary {
            // COMPAT(devBuilds): the single dev build clients older than `instances` read.
            Some(b) => json!({
                "running": true, "ready": b["ready"], "cwd": b["cwd"], "branch": b["branch"],
                "startedAt": b["startedAt"],
                "daemonPort": if b["daemonPort"].is_null() { json!(0) } else { b["daemonPort"].clone() },
                "webPort": if b["webPort"].is_null() { json!(0) } else { b["webPort"].clone() },
                "logPath": b["logPath"], "canRebuild": b["canRebuild"], "webReady": b["webReady"],
                "daemonStale": b["daemonStale"], "webStale": b["webStale"], "busy": b["busy"],
                "lastError": b["lastError"], "behindMain": b["behindMain"],
            }),
            None => json!({
                "running": false, "ready": false, "cwd": null, "branch": null,
                "startedAt": null, "daemonPort": 0, "webPort": 0, "logPath": null,
                "canRebuild": false,
            }),
        };
        for (k, v) in legacy.as_object().unwrap() {
            out[k] = v.clone();
        }
        out["selfCwd"] = json!(self_root);
        out["instances"] = json!(instances);
        out
    }

    async fn instance(&self, checkout: &Checkout) -> Option<Value> {
        let control = self.control_for(&checkout.cwd);
        let record = self.launch_record(&checkout.cwd);
        if control.is_none() && record.is_none() {
            return None;
        }
        let launcher = match &control {
            Some(c) => self.launcher_status(c).await,
            None => None,
        };
        let mut out = json!({
            "cwd": checkout.cwd,
            "name": checkout.name,
            "startedAt": record.map(|(_, s)| s).filter(Value::is_string),
            "logPath": live_dir(&checkout.cwd).join("launcher.log").to_string_lossy(),
            "canRebuild": control.is_some(),
        });
        let port = |l: Option<&Value>, c: Option<f64>| match l.and_then(Value::as_f64) {
            Some(p) => json!(p),
            None => json!(c),
        };
        let fields = match &launcher {
            None => json!({
                "branch": checkout.branch,
                "daemonPort": control.as_ref().and_then(|c| c.daemon_port),
                "webPort": control.as_ref().and_then(|c| c.web_port),
                "ready": false, "webReady": false, "daemonStale": [], "webStale": [],
                "busy": null, "lastError": null, "behindMain": null,
            }),
            Some(l) => json!({
                "branch": l["branch"],
                "daemonPort": port(l.get("daemonPort"), control.as_ref().and_then(|c| c.daemon_port)),
                "webPort": port(l.get("webPort"), control.as_ref().and_then(|c| c.web_port)),
                "ready": l["daemon"]["running"].as_bool().unwrap_or(false),
                "webReady": l["web"]["running"].as_bool().unwrap_or(false),
                "daemonStale": l["daemon"]["stale"].as_array().cloned().unwrap_or_default(),
                "webStale": l["web"]["stale"].as_array().cloned().unwrap_or_default(),
                "busy": l["busy"], "lastError": l["lastError"], "behindMain": l["behindMain"],
            }),
        };
        for (k, v) in fields.as_object().unwrap() {
            out[k] = v.clone();
        }
        // Normalise integral ports to integers, as JSON numbers from Node are.
        for key in ["daemonPort", "webPort"] {
            if let Some(p) = out[key].as_f64() {
                if p.fract() == 0.0 {
                    out[key] = json!(p as i64);
                }
            }
        }
        Some(out)
    }

    /// Returns an error message, or None once the launcher is running (or already was).
    pub async fn start(&self, cwd: &str) -> Option<String> {
        if let Some(reason) = self.unsupported_reason() {
            return Some(reason.into());
        }
        if !is_dev_checkout(cwd) {
            return Some(format!(
                "{cwd} is not a {} source checkout.",
                crate::branding::NAME
            ));
        }
        if !Path::new(cwd).join("node_modules").exists() {
            return Some(format!(
                "{cwd} has no node_modules; run npm ci there first."
            ));
        }
        if self.launcher_pid(cwd).is_some() {
            return None;
        }
        let dir = live_dir(cwd);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            return Some(e.to_string());
        }
        let log_path = dir.join("launcher.log");
        let record_path = dir.join("launcher.json");
        // Nothing aimed at this daemon (its home, listen address, production mode) may reach the
        // launcher, which sets its own and picks its own ports.
        let brand_prefix = format!("{}_", crate::branding::ENV_PREFIX);
        let env: HashMap<&String, &String> = self
            .env
            .iter()
            .filter(|(k, _)| {
                !(k.starts_with("FROGG_")
                    || k.starts_with(&brand_prefix)
                    || matches!(k.as_str(), "NODE_ENV" | "PREVIEW_PORT" | "LIVE_DAEMON_PORT"))
            })
            .collect();
        let log = match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            Ok(f) => f,
            Err(e) => return Some(e.to_string()),
        };
        let log_err = match log.try_clone() {
            Ok(f) => f,
            Err(e) => return Some(e.to_string()),
        };
        let mut command = crate::command::hidden_std(&self.launcher[0]);
        command
            .args(&self.launcher[1..])
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .stdin(std::process::Stdio::null())
            .stdout(log)
            .stderr(log_err);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = match command.spawn() {
            Ok(c) => c,
            Err(e) => return Some(e.to_string()),
        };
        let pid = child.id();
        let record = json!({ "pid": pid, "startedAt": now_iso() });
        if let Err(e) = std::fs::write(&record_path, record.to_string()) {
            return Some(e.to_string());
        }
        // Reap the launcher when it exits so it does not linger as a zombie (which `kill 0`
        // would still count as alive).
        let exited = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let exited = exited.clone();
            std::thread::spawn(move || {
                let _ = child.wait();
                exited.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        let alive = || !exited.load(std::sync::atomic::Ordering::SeqCst);
        let deadline = Instant::now() + self.startup_check;
        while Instant::now() < deadline && alive() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !alive() {
            let _ = std::fs::remove_file(&record_path);
            return Some(format!(
                "The dev build exited while starting{}",
                last_log_line(&log_path)
            ));
        }
        tracing::info!(cwd, pid, "dev build launched");
        None
    }

    /// Stops the dev build in `cwd`, or every one this daemon knows of when `cwd` is omitted
    /// (what older clients send). A dev build cannot stop itself.
    pub async fn stop(&self, cwd: Option<&str>) -> Option<String> {
        let self_root = if self.is_self() {
            self.self_root()
        } else {
            None
        };
        if cwd.is_some() && cwd == self_root.as_deref() {
            return Some("This is that dev build; stop it from the daemon that started it.".into());
        }
        let targets: Vec<String> = match cwd {
            Some(c) => vec![c.to_string()],
            None => self.known.lock().unwrap().iter().cloned().collect(),
        };
        for target in targets {
            if Some(&target) == self_root.as_ref() {
                continue;
            }
            self.stop_one(&target).await;
        }
        None
    }

    async fn stop_one(&self, cwd: &str) {
        if let Some(pid) = self.launcher_pid(cwd) {
            kill_group(pid, SIGTERM);
            let deadline = Instant::now() + STOP_TIMEOUT;
            while pid_alive(pid) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            if pid_alive(pid) {
                kill_group(pid, SIGKILL);
            }
            tracing::info!(cwd, pid, "dev build stopped");
        }
        let _ = std::fs::remove_file(live_dir(cwd).join("launcher.json"));
    }
}

/// `path.resolve` without touching the filesystem.
fn normalize(path: &Path) -> String {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

/// The process-wide service, created on first use.
pub fn global() -> &'static DevDaemon {
    static SERVICE: std::sync::OnceLock<DevDaemon> = std::sync::OnceLock::new();
    SERVICE.get_or_init(DevDaemon::from_process_env)
}

/// Answers one `daemon.dev_daemon.*` request the way `daemon-session.ts` does.
pub async fn handle(service: &DevDaemon, home: &Path, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    let cwd = message.get("cwd").and_then(Value::as_str);
    let result = |error: Option<String>| {
        json!({
            "type": kind.replace(".request", ".response"),
            "payload": { "requestId": request_id, "error": error },
        })
    };
    Some(match kind {
        "daemon.dev_daemon.get_status.request" => {
            let file = crate::store::Layout::new(home).workspaces_file();
            let workspaces = crate::store::registry::load_workspaces(&file);
            let mut payload = service.status(&workspaces).await;
            payload["requestId"] = json!(request_id);
            payload["error"] = Value::Null;
            json!({ "type": "daemon.dev_daemon.get_status.response", "payload": payload })
        }
        "daemon.dev_daemon.start.request" => result(service.start(cwd.unwrap_or_default()).await),
        "daemon.dev_daemon.rebuild.request" => {
            let target = message
                .get("target")
                .and_then(Value::as_str)
                .unwrap_or("daemon");
            result(service.rebuild(target, cwd).await)
        }
        "daemon.dev_daemon.stop.request" => result(service.stop(cwd).await),
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    pub(crate) struct Tmp(PathBuf);
    impl Tmp {
        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    pub(crate) fn tempdir() -> Tmp {
        let dir = std::env::temp_dir().join(format!("frogg-devd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Tmp(dir)
    }

    fn checkout(root: &Path) -> String {
        std::fs::create_dir_all(root.join("scripts/dev")).unwrap();
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::fs::write(root.join("scripts/dev/preview.mts"), "").unwrap();
        std::fs::write(root.join("package.json"), r#"{"scripts":{"dev:live":"x"}}"#).unwrap();
        root.to_string_lossy().into_owned()
    }

    fn workspace(cwd: &str) -> crate::store::registry::WorkspaceRecord {
        serde_json::from_value(json!({
            "workspaceId": "w1", "projectId": "p", "cwd": cwd, "kind": "local_checkout",
            "displayName": "repo", "createdAt": "c", "updatedAt": "u", "archivedAt": null,
        }))
        .unwrap()
    }

    fn service(launcher: &[&str], env: &[(&str, &str)]) -> DevDaemon {
        let mut s = DevDaemon::new(
            env.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        s.launcher = launcher.iter().map(|s| s.to_string()).collect();
        s.startup_check = Duration::from_millis(600);
        s
    }

    #[test]
    fn recognises_checkouts_and_log_errors() {
        let tmp = tempdir();
        assert!(!is_dev_checkout(&tmp.path().to_string_lossy()));
        assert!(is_dev_checkout(&checkout(tmp.path())));
        let log = tmp.path().join("l.log");
        std::fs::write(&log, "\x1b[31mTypeError: boom\x1b[0m\nnoise\n").unwrap();
        assert_eq!(last_log_line(&log), ": TypeError: boom");
        std::fs::write(&log, "a\nlast\n").unwrap();
        assert_eq!(last_log_line(&log), ": last");
    }

    #[tokio::test]
    async fn starts_lists_and_stops_a_launcher() {
        let tmp = tempdir();
        let cwd = checkout(tmp.path());
        let s = service(&["sh", "-c", "sleep 30"], &[("PATH", "/usr/bin:/bin")]);
        assert_eq!(s.start(&cwd).await, None);
        let record = read_json(&live_dir(&cwd).join("launcher.json")).unwrap();
        let pid = record["pid"].as_u64().unwrap() as u32;
        assert!(pid_alive(pid));

        let status = s.status(&[workspace(&cwd)]).await;
        assert_eq!(status["supported"], true);
        assert_eq!(status["checkouts"][0]["name"], "repo");
        assert_eq!(status["running"], true);
        assert_eq!(status["canRebuild"], false);
        assert_eq!(status["instances"][0]["daemonPort"], Value::Null);
        assert_eq!(status["daemonPort"], 0);

        assert_eq!(s.stop(None).await, None);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!live_dir(&cwd).join("launcher.json").exists());
        let status = s.status(&[workspace(&cwd)]).await;
        assert_eq!(status["running"], false);
        assert_eq!(status["instances"], json!([]));
    }

    #[tokio::test]
    async fn reports_a_launcher_that_dies_while_starting() {
        let tmp = tempdir();
        let cwd = checkout(tmp.path());
        let s = service(&["sh", "-c", "echo 'Error: no port'; exit 1"], &[]);
        let err = s.start(&cwd).await.unwrap();
        assert_eq!(err, "The dev build exited while starting: Error: no port");
        assert!(!live_dir(&cwd).join("launcher.json").exists());
        let other = tmp.path().join("not");
        std::fs::create_dir_all(&other).unwrap();
        assert!(s
            .start(&other.to_string_lossy())
            .await
            .unwrap()
            .contains("source checkout"));
    }

    #[tokio::test]
    async fn reads_the_launcher_control_endpoint() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let ok_auth = req.to_lowercase().contains("authorization: bearer tok");
                let (code, body) = if !ok_auth {
                    ("401 Unauthorized", "{}".to_string())
                } else if req.starts_with("GET /status") {
                    (
                        "200 OK",
                        json!({
                            "daemon": {"running": true, "stale": ["x"]},
                            "web": {"running": false, "stale": []},
                            "busy": null, "lastError": null, "behindMain": 2,
                            "branch": "feat", "daemonPort": 7001, "webPort": 7002,
                        })
                        .to_string(),
                    )
                } else if req.starts_with("POST /rebuild?target=web") {
                    ("409 Conflict", json!({"error": "busy"}).to_string())
                } else {
                    ("200 OK", "{}".to_string())
                };
                let reply = format!(
                    "HTTP/1.1 {code}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
            }
        });
        let tmp = tempdir();
        let cwd = checkout(tmp.path());
        std::fs::create_dir_all(live_dir(&cwd)).unwrap();
        std::fs::write(
            live_dir(&cwd).join("control.json"),
            json!({ "url": format!("http://127.0.0.1:{port}"), "token": "tok",
                    "pid": std::process::id() })
            .to_string(),
        )
        .unwrap();
        let s = service(&["true"], &[]);
        let status = s.status(&[workspace(&cwd)]).await;
        let b = &status["instances"][0];
        assert_eq!(b["ready"], true);
        assert_eq!(b["branch"], "feat");
        assert_eq!(b["daemonPort"], 7001);
        assert_eq!(b["daemonStale"], json!(["x"]));
        assert_eq!(b["canRebuild"], true);
        assert_eq!(status["webPort"], 7002);
        assert_eq!(s.rebuild("daemon", None).await, None);
        assert_eq!(s.rebuild("web", Some(&cwd)).await.as_deref(), Some("busy"));
        // A running launcher is reused, not started again.
        assert_eq!(s.start(&cwd).await, None);
    }

    #[tokio::test]
    async fn a_dev_build_cannot_stop_itself() {
        let s = service(
            &["true"],
            &[("FROGG_DEV_CONTROL_FILE", "/r/.dev/live/control.json")],
        );
        assert_eq!(s.self_root().as_deref(), Some("/r"));
        assert!(s
            .stop(Some("/r"))
            .await
            .unwrap()
            .contains("stop it from the daemon"));
        let status = s.status(&[]).await;
        assert_eq!(status["isSelf"], true);
        assert_eq!(status["selfCwd"], "/r");
        assert_eq!(status["checkouts"][0]["name"], "r");
        let tmp = tempdir();
        let home = tmp.path();
        let reply = handle(
            &s,
            home,
            &json!({
                "type": "daemon.dev_daemon.rebuild.request", "requestId": "q", "target": "web",
            }),
        )
        .await
        .unwrap();
        assert_eq!(reply["type"], "daemon.dev_daemon.rebuild.response");
        assert_eq!(
            reply["payload"]["error"],
            "That dev build's launcher is not running."
        );
    }
}
