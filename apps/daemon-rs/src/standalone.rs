//! The daemon with no Node worker: `frogg-daemond --supervise --no-worker` (or
//! `<PREFIX>_RS_NO_WORKER=1`). It is the same daemon a supervised run is (PID lock, local
//! token, `daemon.log`, sidecars found next to the bundled worker) except that it never
//! spawns the worker: every `FROGG_RS_NATIVE_*` area but Claude defaults on, requests no native handler
//! answers get an `rpc_error`, and `restart_server`/`shutdown_server` act on this process.
//!
//! Rollback to the worker is the supervised run (`--supervise` without `--no-worker`).

use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::{pidlock, supervisor};

/// `--supervise` without `--no-worker` or the env: the pure-Rust daemon is the default, and
/// `<PREFIX>_RS_LEGACY_WORKER=1` (or `<PREFIX>_RS_NO_WORKER=0`) starts the worker again.
pub const NO_WORKER_DEFAULT: bool = true;

/// The native areas that default on. A standalone daemon has nothing to forward to;
/// an explicit `FROGG_RS_NATIVE_<AREA>=0` still turns one off (that area then answers nothing).
pub const NATIVE_AREAS: &[&str] = &[
    "STORE",
    "SERVER_INFO",
    "HOST",
    "WORKSPACES",
    "TERMINALS",
    "AGENTS",
    "MCP",
    "PUSH",
    "RELAY",
    "VOICE",
    "PLUGINS",
];

/// Not a default: Claude runs through the Node provider sidecar on every brand until the
/// native provider (claude_native.rs) does all it does, and `1` opts in.
const NATIVE_CLAUDE: &str = "FROGG_RS_NATIVE_CLAUDE";

/// Set with the defaults, for the image a restart runs in this process.
const DEFAULTS_APPLIED: &str = "FROGG_RS_NATIVE_DEFAULTS";

/// Sets each unset `FROGG_RS_NATIVE_<AREA>` to `1`. Call before anything reads them.
pub fn apply_native_defaults() {
    let set = |key: &str| std::env::var_os(key).is_some();
    let areas_set = || {
        NATIVE_AREAS
            .iter()
            .all(|area| set(&format!("FROGG_RS_NATIVE_{area}")))
    };
    if inherited_claude_default(set(NATIVE_CLAUDE), areas_set(), set(DEFAULTS_APPLIED)) {
        std::env::remove_var(NATIVE_CLAUDE);
    }
    std::env::set_var(DEFAULTS_APPLIED, "1");
    for area in NATIVE_AREAS {
        let key = format!("FROGG_RS_NATIVE_{area}");
        if std::env::var_os(&key).is_none() {
            std::env::set_var(key, "1");
        }
    }
}

/// Daemons up to 1.8.0-next.19 set native Claude with the other areas, and an update restarts
/// into the new image with that environment. Nobody chose it then.
fn inherited_claude_default(claude: bool, every_area: bool, by_this_version: bool) -> bool {
    claude && every_area && !by_this_version
}

fn truthy(value: Option<String>) -> Option<bool> {
    let value = value?;
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Whether a `--supervise` run starts without the worker. `--no-worker` forces it;
/// otherwise `<PREFIX>_RS_NO_WORKER` decides, and `<PREFIX>_RS_LEGACY_WORKER=1` (or
/// `daemon.legacyWorker: true` in config.json) always keeps the worker, for rollback.
/// `default_on` is the line's default with neither set.
pub fn resolve_no_worker(
    flag: bool,
    no_worker_env: Option<String>,
    legacy_env: Option<String>,
    legacy_config: bool,
    default_on: bool,
) -> bool {
    if truthy(legacy_env) == Some(true) || legacy_config {
        return false;
    }
    if flag {
        return true;
    }
    truthy(no_worker_env).unwrap_or(default_on)
}

/// `daemon.legacyWorker` in config.json.
pub fn legacy_worker_configured(home: Option<&std::path::Path>) -> bool {
    home.and_then(|h| std::fs::read_to_string(h.join("config.json")).ok())
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.pointer("/daemon/legacyWorker").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// The tracing writer for a standalone run: the front's own log lines go to `daemon.log`
/// (rotated like the worker's output is), since nothing else writes there.
#[derive(Clone)]
pub struct LogWriter(pub supervisor::LogFile);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    Shutdown,
    Restart,
}

static ACTIVE: OnceLock<()> = OnceLock::new();
static REQUESTS: OnceLock<mpsc::UnboundedSender<Lifecycle>> = OnceLock::new();
static RESTART: Mutex<bool> = Mutex::new(false);
static LOCK: OnceLock<Arc<pidlock::PidLock>> = OnceLock::new();

/// Marks this process standalone and returns the lifecycle request stream `main` waits on.
pub fn activate(
    lock: pidlock::PidLock,
) -> (Arc<pidlock::PidLock>, mpsc::UnboundedReceiver<Lifecycle>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let lock = Arc::new(lock);
    let _ = ACTIVE.set(());
    let _ = REQUESTS.set(tx);
    let _ = LOCK.set(lock.clone());
    (lock, rx)
}

pub fn active() -> bool {
    ACTIVE.get().is_some()
}

pub fn request(kind: Lifecycle) {
    if kind == Lifecycle::Restart {
        *RESTART.lock().unwrap_or_else(|e| e.into_inner()) = true;
    }
    if let Some(tx) = REQUESTS.get() {
        let _ = tx.send(kind);
    }
}

/// `restart_server_request` / `shutdown_server_request` on a standalone daemon: the
/// `status` reply Node sends (`session.ts`), then the lifecycle request. None otherwise.
pub fn lifecycle_rpc(message: &Value, client_id: &str) -> Option<Value> {
    if !active() {
        return None;
    }
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    let (status, lifecycle) = match kind {
        "restart_server_request" => ("restart_requested", Lifecycle::Restart),
        "shutdown_server_request" => ("shutdown_requested", Lifecycle::Shutdown),
        _ => return None,
    };
    let mut payload = json!({ "status": status, "clientId": client_id, "requestId": request_id });
    if lifecycle == Lifecycle::Restart {
        if let Some(reason) = message
            .get("reason")
            .and_then(Value::as_str)
            .filter(|r| !r.trim().is_empty())
        {
            payload["reason"] = json!(reason);
        }
    }
    tracing::warn!(?lifecycle, "lifecycle requested via websocket");
    // Let the reply reach the client before the listener starts draining.
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        request(lifecycle);
    });
    Some(json!({ "type": "session", "message": { "type": "status", "payload": payload } }))
}

/// Requests this daemon no longer has (`retired-requests.ts`): the prefix, and why.
// COMPAT(betaChannelManagement): retired in v1.6.14, remove after 2027-09-27.
const RETIRED: [(&str, &str); 1] = [(
    "daemon.beta_channel.",
    "The side-by-side beta daemon is no longer supported. Prereleases ship as Frogg Next; \
     switch the daemon update channel to Beta to run a prerelease daemon.",
)];

/// A session message no native handler answered, on a daemon with no worker: an error instead
/// of silence, so the client fails fast rather than waiting out its timeout
/// (`handleInvalidInboundMessage`). None for a known message that expects no reply.
pub fn unsupported(raw_message: &str) -> Option<Value> {
    let message: Value = serde_json::from_str(raw_message).ok()?;
    let kind = message.get("type").and_then(Value::as_str);
    if message.get("requestId").is_some_and(Value::is_string) {
        let retired = RETIRED
            .iter()
            .find(|(prefix, _)| kind.is_some_and(|k| k.starts_with(prefix)));
        if let Some((_, why)) = retired {
            return rpc_error(&message, why, "unsupported");
        }
        let error = format!(
            "Unknown request, try upgrading the daemon (currently v{})",
            crate::DAEMON_VERSION
        );
        return rpc_error(&message, &error, "unknown_schema");
    }
    match kind {
        Some(kind) if crate::authz::requirement(kind).is_some() => None,
        Some(kind) => Some(status_error(&format!("unknown message type {kind}"))),
        None => Some(status_error("no message type")),
    }
}

/// The answer to a text frame that is no message envelope.
pub fn invalid_frame(text: &str) -> Value {
    match serde_json::from_str::<Value>(text) {
        Ok(frame) => rpc_error(&frame, "Invalid message", "invalid_message")
            .unwrap_or_else(|| status_error("unknown envelope")),
        Err(error) => status_error(&error.to_string()),
    }
}

fn status_error(why: &str) -> Value {
    let payload = json!({ "status": "error", "message": format!("Invalid message: {why}") });
    json!({ "type": "session", "message": { "type": "status", "payload": payload } })
}

/// The reply for a request whose handler broke off; None when it expects none.
pub fn failed(message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    let error = format!("{kind} failed in the daemon");
    rpc_error(message, &error, "internal_error")
}

fn rpc_error(message: &Value, error: &str, code: &str) -> Option<Value> {
    let request_id = message.get("requestId")?.as_str()?;
    let mut payload = json!({ "requestId": request_id, "error": error, "code": code });
    if let Some(kind) = message.get("type").filter(|t| t.is_string()) {
        payload["requestType"] = kind.clone();
    }
    Some(json!({ "type": "session", "message": { "type": "rpc_error", "payload": payload } }))
}

/// Leaves the process: releases the PID lock, and on a requested restart replaces this
/// process with a fresh copy of itself (same PID on Unix, so a service manager and the
/// CLI that started it keep tracking it).
pub fn finish(code: i32) -> ! {
    if let Some(lock) = LOCK.get() {
        lock.release();
    }
    if *RESTART.lock().unwrap_or_else(|e| e.into_inner()) {
        reexec();
    }
    std::process::exit(code);
}

/// The daemon's own image again, for an exec in this pid.
#[cfg(unix)]
pub(crate) fn reexec_command(
    exe: &std::path::Path,
    args: &[std::ffi::OsString],
) -> std::process::Command {
    let mut command = crate::command::daemon_std(exe);
    command.args(args);
    crate::sdnotify::restore_to(&mut command);
    command
}

fn reexec() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = reexec_command(&exe, &args).exec();
        eprintln!("restart: exec {} failed: {err}", exe.display());
    }
    #[cfg(not(unix))]
    {
        match crate::command::successor(&exe).args(&args).spawn() {
            Ok(_) => std::process::exit(0),
            Err(err) => eprintln!("restart: spawn {} failed: {err}", exe.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_worker_always_wins() {
        assert!(!resolve_no_worker(
            true,
            Some("1".into()),
            Some("1".into()),
            false,
            true
        ));
        assert!(!resolve_no_worker(true, None, None, true, true));
        assert!(resolve_no_worker(
            true,
            None,
            Some("0".into()),
            false,
            false
        ));
    }

    #[test]
    fn claude_is_native_only_when_someone_chose_it() {
        assert!(!NATIVE_AREAS.contains(&"CLAUDE"));
        // Left by the version before, across the restart of an update.
        assert!(inherited_claude_default(true, true, false));
        // From the service's own environment, and across this version's restarts.
        assert!(!inherited_claude_default(true, false, false));
        assert!(!inherited_claude_default(true, true, true));
        assert!(!inherited_claude_default(false, true, false));
    }

    #[test]
    fn env_then_line_default() {
        assert!(resolve_no_worker(
            false,
            Some("1".into()),
            None,
            false,
            false
        ));
        assert!(!resolve_no_worker(
            false,
            Some("0".into()),
            None,
            false,
            true
        ));
        assert!(resolve_no_worker(false, None, None, false, true));
        assert!(!resolve_no_worker(false, None, None, false, false));
        assert!(!resolve_no_worker(
            false,
            Some("maybe".into()),
            None,
            false,
            false
        ));
    }

    #[test]
    fn reads_legacy_worker_from_config() {
        let dir = std::env::temp_dir().join(format!("frogg-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!legacy_worker_configured(Some(&dir)));
        std::fs::write(
            dir.join("config.json"),
            r#"{"daemon":{"legacyWorker":true}}"#,
        )
        .unwrap();
        assert!(legacy_worker_configured(Some(&dir)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsupported_answers_requests_only() {
        let v = unsupported(r#"{"type":"frobnicate_request","requestId":"r9"}"#).unwrap();
        assert_eq!(v["message"]["type"], "rpc_error");
        assert_eq!(v["message"]["payload"]["requestId"], "r9");
        assert_eq!(v["message"]["payload"]["requestType"], "frobnicate_request");
        assert_eq!(v["message"]["payload"]["code"], "unknown_schema");
        assert!(unsupported(r#"{"type":"client_heartbeat"}"#).is_none());
        let v = unsupported(r#"{"type":"daemon.beta_channel.set.request","requestId":"r"}"#);
        assert_eq!(v.unwrap()["message"]["payload"]["code"], "unsupported");
        let v = unsupported(r#"{"type":"frobnicate"}"#).unwrap();
        assert_eq!(v["message"]["payload"]["status"], "error");
    }
}
