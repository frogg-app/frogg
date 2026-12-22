//! In-app daemon update with no Node worker (`daemon-update-service.ts`,
//! `daemon-update-install.ts`, `DaemonSelfUpdateSessionController`):
//! `daemon.update.{check,start,get_status}` and the legacy `daemon.update`.
//!
//! Like Node, the daemon does not update itself: it runs the installed version's
//! `bin/<cli> daemon self-update --json`, which downloads, verifies, installs and
//! hands off to its detached supervisor, and relays the CLI's JSON progress as
//! `daemon.update.run.progress` to every connection ([`events`]).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::AsyncBufReadExt;
use tokio::sync::{broadcast, watch};

const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
const UNAVAILABLE: &str = "Self-update is not available on this daemon.";
const DOCKER_UPDATE_HINT: &str = "This daemon runs in Docker. Pull the new image and re-run install-docker.sh --update on the host.";

/// `DaemonInstallInfo`.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallInfo {
    pub install_dir: PathBuf,
    pub updatable: bool,
    pub reason: Option<String>,
    pub running_root: Option<PathBuf>,
    pub cli_launcher: Option<PathBuf>,
}

fn env(suffix: &str) -> Option<String> {
    crate::branding::env_value(suffix)
}

/// `resolveInstallDir`.
pub fn resolve_install_dir() -> PathBuf {
    if let Some(explicit) = env("INSTALL_DIR") {
        return PathBuf::from(explicit);
    }
    let home = dirs_home();
    if cfg!(windows) {
        let base = std::env::var("LOCALAPPDATA")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        return base.join(crate::branding::INSTALL_ID);
    }
    home.join(".local")
        .join("share")
        .join(crate::branding::INSTALL_ID)
}

fn dirs_home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// `findVersionRoot`: the `<versions>/<v>` ancestor of `path`.
pub fn find_version_root(path: &Path, versions: &Path) -> Option<PathBuf> {
    let versions = crate::realpath::canonicalize(versions).ok()?;
    let path = crate::realpath::canonicalize(path).ok()?;
    let first = path.strip_prefix(&versions).ok()?.components().next()?;
    Some(versions.join(first))
}

/// `launcherCandidates`.
fn launcher_candidates(root: &Path) -> Vec<PathBuf> {
    let ext = if cfg!(windows) { ".cmd" } else { "" };
    let mut names = vec![crate::branding::CLI_NAME, "frogg"];
    names.dedup();
    names
        .into_iter()
        .map(|n| root.join("bin").join(format!("{n}{ext}")))
        .collect()
}

/// `describeDaemonInstall`, for the binary at `exe`.
pub fn describe(install_dir: PathBuf, exe: &Path, docker: bool, desktop: bool) -> InstallInfo {
    let base = |reason: String, running_root: Option<PathBuf>| InstallInfo {
        install_dir: install_dir.clone(),
        updatable: false,
        reason: Some(reason),
        running_root,
        cli_launcher: None,
    };
    if docker {
        return base(DOCKER_UPDATE_HINT.into(), None);
    }
    if desktop {
        return base(
            format!(
                "This daemon is managed by the {} desktop app; updating the app updates it.",
                crate::branding::NAME
            ),
            None,
        );
    }
    let Some(root) = find_version_root(exe, &install_dir.join("versions")) else {
        return base(
            format!(
                "This daemon does not run from a versioned install under {} (a dev checkout or a manual copy); update it the way it was installed.",
                install_dir.display()
            ),
            None,
        );
    };
    let current = install_dir.join("current");
    if std::fs::symlink_metadata(&current).is_err() {
        return base(
            format!(
                "{} has no current link; re-run deploy/install.sh once to repair the layout.",
                install_dir.display()
            ),
            Some(root),
        );
    }
    let candidates = launcher_candidates(&root);
    let launcher = candidates.iter().find(|c| c.exists()).cloned();
    InstallInfo {
        install_dir: install_dir.clone(),
        updatable: launcher.is_some(),
        reason: launcher.is_none().then(|| {
            format!(
                "No launcher found; looked for {}",
                candidates
                    .iter()
                    .map(|c| c.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }),
        running_root: Some(root),
        cli_launcher: launcher,
    }
}

/// This daemon's install, described once from its own binary.
pub fn own_install() -> &'static InstallInfo {
    static INFO: OnceLock<InstallInfo> = OnceLock::new();
    INFO.get_or_init(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let docker = std::env::var("FROGG_DOCKER").as_deref() == Ok("1")
            || Path::new("/.dockerenv").exists();
        let desktop = desktop_managed();
        describe(resolve_install_dir(), &exe, docker, desktop)
    })
}

pub fn desktop_managed() -> bool {
    std::env::var("FROGG_DESKTOP_MANAGED").as_deref() == Ok("1")
}

/// `server_info.features` for the update RPCs, as Node derives them: `daemonUpdateRuns` and
/// `daemonUpdateProgressBytes` whenever the update service answers, `daemonSelfUpdate` (the
/// legacy `daemon.update`) only outside the desktop app and a versioned install.
pub fn advertised(served: bool) -> (bool, bool) {
    if !served {
        return (false, false);
    }
    let legacy = !desktop_managed() && own_install().running_root.is_none();
    (true, legacy)
}

/// `readLastUpdateResult` + `reconcileLastUpdateResult`.
pub fn last_result(install_dir: &Path, running: &str) -> Value {
    let Some(parsed) = std::fs::read_to_string(install_dir.join("last-update.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Value::Null;
    };
    let (Some(to), Some(at), Some(status)) = (
        parsed["to"].as_str(),
        parsed["at"].as_str(),
        parsed["status"].as_str(),
    ) else {
        return Value::Null;
    };
    if !matches!(status, "applied" | "rolled_back" | "failed") {
        return Value::Null;
    }
    let mut result = json!({
        "from": parsed["from"].as_str(),
        "to": to,
        "status": status,
        "reason": parsed["reason"].as_str(),
        "at": at,
    });
    if status != "applied" && to == running {
        result["status"] = json!("applied");
        result["reason"] = Value::Null;
    }
    result
}

/// `defaultUpdateChannel`.
pub fn default_channel(version: &str) -> &'static str {
    if version.contains('-') {
        "beta"
    } else {
        "stable"
    }
}

/// `parseCliEvent`.
fn parse_cli_event(line: &str) -> Option<Value> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    match parsed["event"].as_str()? {
        "progress" if parsed["phase"].is_string() => Some(parsed),
        "result" if parsed["status"].is_string() => Some(parsed),
        _ => None,
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_iso() -> String {
    crate::workspaces::worktrees::iso_millis(now_ms())
}

/// `daemon.update.run.progress` frames for every connection.
pub fn events() -> &'static broadcast::Sender<Value> {
    static TX: OnceLock<broadcast::Sender<Value>> = OnceLock::new();
    TX.get_or_init(|| broadcast::channel(64).0)
}

pub struct Service {
    install: InstallInfo,
    version: String,
    home: PathBuf,
    listen: Option<String>,
    run: Mutex<Option<Value>>,
    /// (runId, CLI result) of the last finished run, for the legacy RPC.
    done: watch::Sender<Option<(String, Value)>>,
}

impl Service {
    pub fn new(install: InstallInfo, version: &str, home: &Path, listen: Option<String>) -> Self {
        Self {
            install,
            version: version.into(),
            home: home.into(),
            listen,
            run: Mutex::new(None),
            done: watch::channel(None).0,
        }
    }

    /// The daemon's own service, described from this binary.
    pub fn global(home: &Path, listen: &str) -> Arc<Service> {
        static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();
        SERVICE
            .get_or_init(|| {
                Arc::new(Service::new(
                    own_install().clone(),
                    crate::branding::VERSION,
                    home,
                    Some(listen.to_string()).filter(|l| !l.is_empty()),
                ))
            })
            .clone()
    }

    fn set_run(&self, run: Option<Value>) {
        let mut slot = self.run.lock().unwrap_or_else(|e| e.into_inner());
        *slot = run;
        if let Some(run) = slot.as_ref() {
            let _ = events().send(json!({ "type": "daemon.update.run.progress", "payload": run }));
        }
    }

    fn current_run(&self) -> Option<Value> {
        self.run.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// `update(phase, message, bytes)` on the run `run_id`.
    fn progress(&self, run_id: &str, phase: &str, message: Option<&str>, event: Option<&Value>) {
        let Some(mut run) = self.current_run().filter(|r| r["runId"] == run_id) else {
            return;
        };
        run["phase"] = json!(phase);
        run["message"] = json!(message);
        run["at"] = json!(now_iso());
        let obj = run.as_object_mut().expect("object");
        obj.remove("receivedBytes");
        obj.remove("totalBytes");
        if let Some(event) = event {
            if let Some(n) = event.get("receivedBytes").filter(|v| v.is_number()) {
                obj.insert("receivedBytes".into(), n.clone());
            }
            if let Some(n) = event
                .get("totalBytes")
                .filter(|v| v.is_number() || v.is_null())
            {
                obj.insert("totalBytes".into(), n.clone());
            }
        }
        self.set_run(Some(run));
    }

    pub fn status(&self) -> Value {
        json!({
            "updatable": self.install.updatable,
            "reason": self.install.reason,
            "currentVersion": self.version,
            "installDir": self.install.install_dir,
            "run": self.current_run(),
            "lastResult": last_result(&self.install.install_dir, &self.version),
        })
    }

    pub async fn check(&self, channel: Option<&str>) -> Value {
        let channel = channel.unwrap_or_else(|| default_channel(&self.version));
        let mut base = json!({
            "updatable": self.install.updatable,
            "reason": self.install.reason,
            "currentVersion": self.version,
            "channel": channel,
            "latestVersion": null,
            "updateAvailable": false,
            "releaseUrl": null,
            "error": null,
        });
        if self.install.cli_launcher.is_none() {
            return base;
        }
        match self.run_cli(&["--check", "--channel", channel], None).await {
            Ok(None) => base["error"] = json!("self-update check produced no result"),
            Ok(Some(result)) => match result["status"].as_str() {
                Some("not_updatable") => {
                    base["updatable"] = json!(false);
                    if let Some(reason) = result["reason"].as_str() {
                        base["reason"] = json!(reason);
                    }
                }
                Some("failed") => {
                    base["error"] = json!(result["reason"].as_str().unwrap_or("check failed"))
                }
                _ => {
                    base["latestVersion"] = result["targetVersion"].clone();
                    base["updateAvailable"] = json!(result["updateAvailable"] == true);
                    base["releaseUrl"] = json!(result["releaseUrl"].as_str());
                }
            },
            Err(error) => base["error"] = json!(error),
        }
        base
    }

    pub fn start(self: &Arc<Self>, version: Option<&str>, channel: Option<&str>) -> Value {
        let Some(_) = self
            .install
            .cli_launcher
            .as_ref()
            .filter(|_| self.install.updatable)
        else {
            return json!({ "accepted": false, "runId": null, "targetVersion": null, "error": self.install.reason });
        };
        let run_id = uuid::Uuid::new_v4().to_string();
        {
            let mut slot = self.run.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(run) = slot.as_ref() {
                return json!({
                    "accepted": false,
                    "runId": run["runId"],
                    "targetVersion": run["to"],
                    "error": format!("an update to {} is already in progress", run["to"].as_str().unwrap_or("")),
                });
            }
            *slot = Some(json!({
                "runId": run_id,
                "from": self.version,
                "to": version.unwrap_or("latest"),
                "phase": "check",
                "message": "resolving release",
                "at": now_iso(),
            }));
        }
        let run = self.current_run();
        self.set_run(run);
        let channel = channel
            .unwrap_or_else(|| default_channel(&self.version))
            .to_string();
        let mut args = vec!["--no-wait".to_string(), "--channel".into(), channel];
        if let Some(v) = version {
            args.push("--to".into());
            args.push(v.into());
        }
        let (this, id) = (self.clone(), run_id.clone());
        tokio::spawn(async move {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let result = match this.run_cli(&refs, Some(&id)).await {
                Ok(Some(result)) => result,
                Ok(None) => json!({ "event": "result", "status": "failed" }),
                Err(error) => {
                    tracing::error!(%error, run_id = %id, "self-update run failed");
                    json!({ "event": "result", "status": "failed", "reason": error })
                }
            };
            this.finish(&id, &result);
            this.done.send_replace(Some((id, result)));
        });
        json!({ "accepted": true, "runId": run_id, "targetVersion": version, "error": null })
    }

    /// `finishRun` (legacy mode: no retained execution).
    fn finish(&self, run_id: &str, result: &Value) {
        let Some(run) = self.current_run().filter(|r| r["runId"] == run_id) else {
            return;
        };
        let status = result["status"].as_str().unwrap_or("failed");
        if status == "handoff" {
            let to = result["targetVersion"]
                .as_str()
                .or(run["to"].as_str())
                .unwrap_or("");
            self.progress(
                run_id,
                "restart",
                Some(&format!("restarting into {to}")),
                None,
            );
            return;
        }
        let reason = result["reason"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                (status == "up_to_date").then(|| {
                    format!(
                        "already on {}",
                        result["currentVersion"].as_str().unwrap_or(&self.version)
                    )
                })
            })
            .unwrap_or_else(|| format!("self-update ended with {status}"));
        self.progress(run_id, "failed", Some(&reason), None);
        *self.run.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// `startLegacy`: waits for staging or handoff. `(success, error, newVersion)`.
    #[cfg(test)]
    pub async fn start_legacy(self: &Arc<Self>) -> (bool, Option<String>, Option<String>) {
        match self.start_legacy_with(|_| {}).await {
            Ok(r) => r,
            Err(e) => (false, Some(e), None),
        }
    }

    /// `startLegacy` reporting the legacy `DaemonSelfUpdatePhase`s
    /// (`starting`/`downloading`/`installing`/`complete`) through `on_phase`.
    /// `Err` means another update is already running (`already_updating`).
    pub async fn start_legacy_with(
        self: &Arc<Self>,
        on_phase: impl Fn(&'static str),
    ) -> Result<(bool, Option<String>, Option<String>), String> {
        let mut done = self.done.subscribe();
        let mut run_events = events().subscribe();
        if self.current_run().is_some_and(|r| r["phase"] != "failed") {
            return Err(LEGACY_IN_PROGRESS.into());
        }
        let started = self.start(None, None);
        if started["accepted"] != true {
            return Ok((false, started["error"].as_str().map(str::to_owned), None));
        }
        let run_id = started["runId"].as_str().unwrap_or("").to_string();
        let mut last: Option<&'static str> = None;
        let mut emit = |phase: &'static str| {
            if last != Some(phase) {
                last = Some(phase);
                on_phase(phase);
            }
        };
        emit("starting");
        let relay = |rx: &mut broadcast::Receiver<Value>, emit: &mut dyn FnMut(&'static str)| {
            while let Ok(frame) = rx.try_recv() {
                let run = &frame["payload"];
                if run["runId"] != run_id.as_str() {
                    continue;
                }
                match run["phase"].as_str() {
                    Some("download") => emit("downloading"),
                    Some("check") | Some("restart") | Some("failed") | None => {}
                    Some(_) => emit("installing"),
                }
            }
        };
        let result = loop {
            relay(&mut run_events, &mut emit);
            if let Some((id, result)) = done.borrow_and_update().clone() {
                if id == run_id {
                    break result;
                }
            }
            tokio::select! {
                changed = done.changed() => if changed.is_err() {
                    break json!({ "status": "failed" });
                },
                _ = run_events_ready(&mut run_events) => {}
            }
        };
        relay(&mut run_events, &mut emit);
        let status = result["status"].as_str();
        let success = status == Some("handoff");
        if success {
            emit("installing");
            emit("complete");
        }
        let error = (!success).then(|| {
            if status == Some("up_to_date") {
                format!(
                    "Daemon is already up to date ({}); no restart is needed",
                    result["currentVersion"].as_str().unwrap_or(&self.version)
                )
            } else {
                result["reason"]
                    .as_str()
                    .unwrap_or("Daemon update failed before restart")
                    .to_string()
            }
        });
        let new_version = result["targetVersion"]
            .as_str()
            .or(result["currentVersion"].as_str())
            .map(str::to_owned);
        Ok((success, error, new_version))
    }

    async fn run_cli(&self, extra: &[&str], run_id: Option<&str>) -> Result<Option<Value>, String> {
        let launcher = self
            .install
            .cli_launcher
            .clone()
            .ok_or_else(|| UNAVAILABLE.to_string())?;
        let mut command: tokio::process::Command = crate::command::daemon_std(&launcher).into();
        command
            .args(["daemon", "self-update", "--json", "--home"])
            .arg(&self.home)
            .arg("--install-dir")
            .arg(&self.install.install_dir)
            .args(extra)
            .env(format!("{}_HOME", crate::branding::ENV_PREFIX), &self.home)
            .env(
                format!("{}_INSTALL_DIR", crate::branding::ENV_PREFIX),
                &self.install.install_dir,
            )
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(run_id.is_none());
        // The CLI reads only the brand's own keys and prefers `<BRAND>_PUBLIC_LISTEN`:
        // name the address this daemon really serves so the restart keeps it and the
        // verifier probes it (#241). A bare FROGG_LISTEN is ignored by non-default brands.
        let public_listen = crate::branding::env_key("PUBLIC_LISTEN");
        match &self.listen {
            Some(listen) => {
                command
                    .env("FROGG_LISTEN", listen)
                    .env(&public_listen, listen);
            }
            None => {
                command
                    .env_remove("FROGG_LISTEN")
                    .env_remove(&public_listen);
            }
        };
        tracing::info!(launcher = %launcher.display(), args = ?extra, ?run_id, "running daemon self-update");
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let stdout = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let stderr_task = tokio::spawn(async move {
            let mut text = String::new();
            let _ = tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut text).await;
            text
        });
        let work = async {
            let mut lines = tokio::io::BufReader::new(stdout).lines();
            let mut result = None;
            while let Ok(Some(line)) = lines.next_line().await {
                let Some(event) = parse_cli_event(&line) else {
                    continue;
                };
                if event["event"] == "result" {
                    if let (Some(id), Some(target)) = (run_id, event["targetVersion"].as_str()) {
                        let mut slot = self.run.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(run) = slot.as_mut().filter(|r| r["runId"] == id) {
                            run["to"] = json!(target);
                        }
                    }
                    result = Some(event);
                } else if let Some(id) = run_id {
                    self.progress(
                        id,
                        event["phase"].as_str().unwrap_or(""),
                        Some(event["message"].as_str().unwrap_or("")),
                        Some(&event),
                    );
                }
            }
            let status = child.wait().await.map_err(|e| e.to_string())?;
            Ok::<_, String>((result, status))
        };
        let (result, status) = if run_id.is_none() {
            tokio::time::timeout(CHECK_TIMEOUT, work)
                .await
                .map_err(|_| {
                    format!(
                        "self-update check timed out after {}ms",
                        CHECK_TIMEOUT.as_millis()
                    )
                })??
        } else {
            work.await?
        };
        if result.is_some() {
            return Ok(result);
        }
        let stderr = stderr_task.await.unwrap_or_default();
        Err(format!(
            "self-update exited with {}: {}",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "a signal".into()),
            stderr.trim()
        ))
    }
}

/// Node's `DaemonSelfUpdateInProgressError` message.
const LEGACY_IN_PROGRESS: &str = "An update is already in progress";

/// Waits until a run frame is queued (without consuming it).
async fn run_events_ready(rx: &mut broadcast::Receiver<Value>) {
    while rx.is_empty() {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "daemon.update.request"
            | "daemon.update.check.request"
            | "daemon.update.start.request"
            | "daemon.update.get_status.request"
    )
}

/// Answers one update request: the session messages to send, in order.
#[cfg(test)]
pub async fn handle(service: &Arc<Service>, message: &Value) -> Option<Vec<Value>> {
    handle_with(service, message, |_| {}).await
}

/// [`handle`], sending legacy `daemon.update.progress` frames live through `emit`.
pub async fn handle_with(
    service: &Arc<Service>,
    message: &Value,
    emit: impl Fn(Value),
) -> Option<Vec<Value>> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let str_field = |k: &str| message.get(k).and_then(Value::as_str);
    let (response, mut payload) = match kind {
        "daemon.update.check.request" => (
            "daemon.update.check.response",
            service.check(str_field("channel")).await,
        ),
        "daemon.update.start.request" => (
            "daemon.update.start.response",
            service.start(str_field("version"), str_field("channel")),
        ),
        "daemon.update.get_status.request" => {
            ("daemon.update.get_status.response", service.status())
        }
        _ => {
            let progress = |phase: &str| {
                emit(json!({
                    "type": "daemon.update.progress",
                    "payload": { "requestId": request_id, "phase": phase },
                }))
            };
            let (success, error, new_version) = match service.start_legacy_with(progress).await {
                Ok(r) => r,
                Err(error) => {
                    return Some(vec![json!({
                        "type": "rpc_error",
                        "payload": {
                            "requestId": request_id,
                            "requestType": "daemon.update.request",
                            "error": error,
                            "code": "already_updating",
                        },
                    })]);
                }
            };
            (
                "daemon.update.response",
                json!({
                    "success": success,
                    "error": error,
                    "previousVersion": service.version,
                    "newVersion": new_version,
                }),
            )
        }
    };
    payload["requestId"] = request_id;
    Some(vec![json!({ "type": response, "payload": payload })])
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A versioned install whose launcher is `script`.
    #[cfg(unix)]
    pub(crate) fn install(script: &str) -> (PathBuf, InstallInfo) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let root = dir.join("versions/1.0.0");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::os::unix::fs::symlink(&root, dir.join("current")).unwrap();
        let exe = root.join("bin/frogg-daemond");
        std::fs::write(&exe, "").unwrap();
        let launcher = root.join("bin").join(crate::branding::CLI_NAME);
        std::fs::write(&launcher, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        let info = describe(dir.clone(), &exe, false, false);
        (dir, info)
    }

    #[test]
    fn describe_reports_why_an_install_is_not_updatable() {
        let dir = tmp();
        let exe = dir.join("elsewhere");
        std::fs::write(&exe, "").unwrap();
        let info = describe(dir.clone(), &exe, false, false);
        assert!(!info.updatable);
        assert!(info
            .reason
            .unwrap()
            .contains("does not run from a versioned install"));
        assert_eq!(
            describe(dir.clone(), &exe, true, false).reason.as_deref(),
            Some(DOCKER_UPDATE_HINT)
        );
        assert!(describe(dir, &exe, false, true)
            .reason
            .unwrap()
            .contains("desktop app"));
    }

    #[test]
    fn last_result_reconciles_with_the_running_version() {
        let dir = tmp();
        assert_eq!(last_result(&dir, "1.0.0"), Value::Null);
        std::fs::write(
            dir.join("last-update.json"),
            r#"{"from":"0.9","to":"1.0.0","status":"rolled_back","reason":"verify","at":"t"}"#,
        )
        .unwrap();
        let r = last_result(&dir, "1.0.0");
        assert_eq!(r["status"], "applied");
        assert_eq!(r["reason"], Value::Null);
        assert_eq!(last_result(&dir, "0.9")["status"], "rolled_back");
    }

    #[tokio::test]
    async fn status_and_start_without_an_install() {
        let dir = tmp();
        let info = describe(dir.clone(), &dir.join("x"), true, false);
        let service = Arc::new(Service::new(info, "1.2.3-beta.1", &dir, None));
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.get_status.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["type"], "daemon.update.get_status.response");
        assert_eq!(out[0]["payload"]["updatable"], false);
        assert_eq!(out[0]["payload"]["run"], Value::Null);
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.start.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["payload"]["accepted"], false);
        assert_eq!(out[0]["payload"]["error"], DOCKER_UPDATE_HINT);
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.check.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["payload"]["channel"], "beta");
        assert_eq!(out[0]["payload"]["error"], Value::Null);
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["type"], "daemon.update.response");
        assert_eq!(out[0]["payload"]["success"], false);
        assert_eq!(out[0]["payload"]["previousVersion"], "1.2.3-beta.1");
    }

    /// The CLI must see the address this daemon serves under the brand's own key (#241).
    #[cfg(unix)]
    #[tokio::test]
    async fn the_cli_is_told_the_served_address_under_the_brand_key() {
        let key = crate::branding::env_key("PUBLIC_LISTEN");
        let (dir, info) = install(&format!(
            r#"echo "{{\"event\":\"result\",\"status\":\"up_to_date\",\"targetVersion\":\"${key}\"}}""#
        ));
        let service = Arc::new(Service::new(
            info,
            "1.0.0",
            &dir,
            Some("0.0.0.0:9969".into()),
        ));
        let result = service.run_cli(&["--check"], None).await.unwrap().unwrap();
        assert_eq!(result["targetVersion"], "0.0.0.0:9969");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn check_runs_the_cli_and_reads_its_result() {
        let (dir, info) = install(
            r#"echo noise; echo '{"event":"result","status":"update_available","targetVersion":"1.1.0","updateAvailable":true,"releaseUrl":"u"}'"#,
        );
        assert!(info.updatable, "{info:?}");
        let service = Arc::new(Service::new(
            info,
            "1.0.0",
            &dir,
            Some("127.0.0.1:7".into()),
        ));
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.check.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        let p = &out[0]["payload"];
        assert_eq!(p["channel"], "stable");
        assert_eq!(p["latestVersion"], "1.1.0");
        assert_eq!(p["updateAvailable"], true);
        assert_eq!(p["releaseUrl"], "u");
        assert_eq!(p["error"], Value::Null);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn start_relays_progress_and_legacy_waits_for_handoff() {
        let (dir, info) = install(
            r#"echo '{"event":"progress","phase":"download","message":"dl","receivedBytes":5,"totalBytes":10}'
echo '{"event":"result","status":"handoff","targetVersion":"1.1.0"}'"#,
        );
        let service = Arc::new(Service::new(info, "1.0.0", &dir, None));
        let mut rx = events().subscribe();
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        let p = &out[0]["payload"];
        assert_eq!(p["success"], true, "{p}");
        assert_eq!(p["newVersion"], "1.1.0");
        let mut phases = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            assert_eq!(frame["type"], "daemon.update.run.progress");
            phases.push(frame["payload"]["phase"].as_str().unwrap().to_string());
            if frame["payload"]["phase"] == "download" {
                assert_eq!(frame["payload"]["receivedBytes"], 5);
            }
            if frame["payload"]["phase"] == "restart" {
                assert_eq!(frame["payload"]["to"], "1.1.0");
                assert!(frame["payload"].get("receivedBytes").is_none());
            }
        }
        assert!(
            phases.contains(&"download".into()) && phases.contains(&"restart".into()),
            "{phases:?}"
        );
        // A handed-off run stays current; a second start is refused.
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.start.request", "requestId": "r2" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["payload"]["accepted"], false);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_run_clears_and_reports() {
        let (dir, info) = install("echo boom >&2; exit 3");
        let service = Arc::new(Service::new(info, "1.0.0", &dir, None));
        let (ok, error, _) = service.start_legacy().await;
        assert!(!ok);
        assert!(error.unwrap().contains("exited with 3: boom"));
        assert_eq!(service.status()["run"], Value::Null);
    }

    /// Node's legacy `daemon.update.request` emits `daemon.update.progress` phases (#293).
    #[cfg(unix)]
    #[tokio::test]
    async fn legacy_request_emits_progress_then_refuses_a_second_run() {
        let (dir, info) = install(
            r#"echo '{"event":"progress","phase":"download","message":"dl","receivedBytes":5,"totalBytes":10}'
sleep 0.2
echo '{"event":"progress","phase":"verify","message":"v"}'
echo '{"event":"result","status":"handoff","targetVersion":"1.1.0"}'"#,
        );
        let service = Arc::new(Service::new(info, "1.0.0", &dir, None));
        let seen = std::sync::Mutex::new(Vec::new());
        let out = handle_with(
            &service,
            &json!({ "type": "daemon.update.request", "requestId": "r" }),
            |frame| seen.lock().unwrap().push(frame),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["payload"]["success"], true, "{out:?}");
        let seen = seen.into_inner().unwrap();
        let phases: Vec<_> = seen
            .iter()
            .map(|f| {
                assert_eq!(f["type"], "daemon.update.progress");
                assert_eq!(f["payload"]["requestId"], "r");
                f["payload"]["phase"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            phases,
            ["starting", "downloading", "installing", "complete"]
        );
        let out = handle(
            &service,
            &json!({ "type": "daemon.update.request", "requestId": "r2" }),
        )
        .await
        .unwrap();
        assert_eq!(out[0]["type"], "rpc_error");
        assert_eq!(out[0]["payload"]["code"], "already_updating");
        assert_eq!(out[0]["payload"]["requestType"], "daemon.update.request");
        assert_eq!(out[0]["payload"]["requestId"], "r2");
    }
}
