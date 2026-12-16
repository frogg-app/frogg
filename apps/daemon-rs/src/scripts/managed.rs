//! Port of `managed-processes/managed-processes.ts`: the file-backed registry of
//! helper processes the daemon spawns (`<FROGG_HOME>/runtime/managed-processes/<id>.json`)
//! and the startup reaper that kills leftovers from a previous daemon, but only
//! when the live process still matches the recorded identity.

use crate::store::atomic::write_json_atomic;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GRACEFUL_SHUTDOWN: Duration = Duration::from_secs(5);
const FORCE_SHUTDOWN: Duration = Duration::from_secs(1);
const EXIT_POLL: Duration = Duration::from_millis(50);
/// `ps -o lstart` is a fixed-width 24-char ctime stamp.
const POSIX_LSTART_WIDTH: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub provider: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub command_line: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub owner: Owner,
    pub pid: u32,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub metadata: Map<String, Value>,
    pub identity: Identity,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub command_line: Option<String>,
    pub started_at: Option<String>,
}

#[derive(Debug)]
pub enum Inspection {
    Alive(Snapshot),
    NotFound,
    Error(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ReapResult {
    pub checked: usize,
    pub dead: usize,
    pub mismatched: usize,
    pub removed: usize,
    pub terminated: usize,
    pub errors: Vec<(String, String)>,
}

/// `SystemManagedProcessTable.inspectPosix`.
#[cfg(unix)]
pub async fn inspect_system(pid: u32) -> Inspection {
    if pid == 0 {
        return Inspection::NotFound;
    }
    let output = tokio::process::Command::new("ps")
        .args([
            "-ww",
            "-p",
            &pid.to_string(),
            "-o",
            "lstart=",
            "-o",
            "command=",
        ])
        .output()
        .await;
    let output = match output {
        Ok(o) => o,
        Err(e) => return Inspection::Error(e.to_string()),
    };
    // ps exits non-zero when nothing matches the pid.
    if !output.status.success() {
        return Inspection::NotFound;
    }
    parse_ps_line(&String::from_utf8_lossy(&output.stdout))
}

fn parse_ps_line(stdout: &str) -> Inspection {
    let line = stdout.trim_end();
    if line.is_empty() {
        return Inspection::NotFound;
    }
    let split = line
        .char_indices()
        .nth(POSIX_LSTART_WIDTH)
        .map_or(line.len(), |(i, _)| i);
    let (started, command) = line.split_at(split);
    let some = |s: &str| Some(s.trim().to_string()).filter(|s| !s.is_empty());
    Inspection::Alive(Snapshot {
        started_at: some(started),
        command_line: some(command),
    })
}

fn normalize(command_line: &str) -> String {
    command_line
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn command_line_matches(record: &Record, command_line: &str) -> bool {
    let name = Path::new(&record.command)
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let signature = std::iter::once(name)
        .chain(record.args.iter().map(|a| a.to_lowercase()))
        .collect::<Vec<_>>()
        .join(" ");
    normalize(command_line).contains(&signature)
}

/// `processIdentityMatches`: a reused pid must never be mistaken for our leftover.
pub fn identity_matches(record: &Record, snapshot: &Snapshot) -> bool {
    if let (Some(recorded), Some(live)) = (&record.identity.started_at, &snapshot.started_at) {
        if recorded != live {
            return false;
        }
        return snapshot
            .command_line
            .as_deref()
            .map_or(true, |c| command_line_matches(record, c));
    }
    if let (Some(recorded), Some(live)) = (&record.identity.command_line, &snapshot.command_line) {
        return normalize(recorded) == normalize(live);
    }
    snapshot
        .command_line
        .as_deref()
        .is_some_and(|c| command_line_matches(record, c))
}

/// `new Date().toISOString()`.
fn now_iso() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub struct Registry {
    dir: PathBuf,
}

impl Registry {
    pub fn new(frogg_home: &Path) -> Self {
        Self {
            dir: frogg_home.join("runtime").join("managed-processes"),
        }
    }

    fn path(&self, id: &str) -> anyhow::Result<PathBuf> {
        anyhow::ensure!(valid_id(id), "Invalid managed process record id: {id}");
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn record(
        &self,
        owner: Owner,
        pid: u32,
        command: &str,
        args: &[String],
        metadata: Map<String, Value>,
        inspection: Inspection,
    ) -> anyhow::Result<Record> {
        let snapshot = match inspection {
            Inspection::Alive(s) => Some(s),
            _ => None,
        };
        let record = Record {
            id: uuid::Uuid::new_v4().to_string(),
            owner,
            pid,
            command: command.to_string(),
            args: args.to_vec(),
            metadata,
            identity: Identity {
                command_line: snapshot.as_ref().and_then(|s| s.command_line.clone()),
                started_at: snapshot.and_then(|s| s.started_at),
            },
            created_at: now_iso(),
        };
        write_json_atomic(&self.path(&record.id)?, &serde_json::to_value(&record)?)?;
        Ok(record)
    }

    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        match std::fs::remove_file(self.path(id)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Every readable record; a corrupt file is skipped, not fatal.
    pub fn list(&self) -> Vec<(PathBuf, Record)> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let parsed = std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Record>(&raw).ok())
                .filter(|r| r.pid > 0 && !r.id.is_empty() && !r.command.is_empty());
            match parsed {
                Some(record) => out.push((path, record)),
                None => {
                    tracing::warn!(file = %path.display(), "skipping unreadable managed process record")
                }
            }
        }
        out
    }

    /// `reapStale`: drop records of dead or reused pids, terminate matching leftovers,
    /// and keep records whose inspection failed so a live process is never orphaned.
    pub async fn reap_stale<I, IF, T, TF>(&self, inspect: I, terminate: T) -> ReapResult
    where
        I: Fn(u32) -> IF,
        IF: std::future::Future<Output = Inspection>,
        T: Fn(u32) -> TF,
        TF: std::future::Future<Output = anyhow::Result<()>>,
    {
        let mut result = ReapResult::default();
        for (path, record) in self.list() {
            result.checked += 1;
            let outcome: anyhow::Result<()> = async {
                match inspect(record.pid).await {
                    Inspection::NotFound => {
                        std::fs::remove_file(&path).ok();
                        result.dead += 1;
                        result.removed += 1;
                    }
                    Inspection::Error(message) => {
                        result.errors.push((record.id.clone(), message));
                    }
                    Inspection::Alive(snapshot) if !identity_matches(&record, &snapshot) => {
                        std::fs::remove_file(&path).ok();
                        result.mismatched += 1;
                        result.removed += 1;
                    }
                    Inspection::Alive(_) => {
                        terminate(record.pid).await?;
                        std::fs::remove_file(&path).ok();
                        result.terminated += 1;
                        result.removed += 1;
                    }
                }
                Ok(())
            }
            .await;
            if let Err(err) = outcome {
                result.errors.push((record.id.clone(), err.to_string()));
            }
        }
        result
    }
}

#[cfg(unix)]
fn is_alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks for existence and permission.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// SIGTERM the process group (tree), then SIGKILL after the grace period, polling for exit.
#[cfg(unix)]
pub async fn terminate_pid(pid: u32) -> anyhow::Result<()> {
    let signal = |sig| {
        // SAFETY: plain kill(2) on a pid we recorded and identity-checked.
        unsafe { libc::kill(pid as libc::pid_t, sig) };
    };
    let wait = |limit: Duration| async move {
        let deadline = tokio::time::Instant::now() + limit;
        while tokio::time::Instant::now() < deadline {
            if !is_alive(pid) {
                return true;
            }
            tokio::time::sleep(EXIT_POLL).await;
        }
        !is_alive(pid)
    };
    signal(libc::SIGTERM);
    if wait(GRACEFUL_SHUTDOWN).await {
        return Ok(());
    }
    tracing::warn!(
        pid,
        "managed helper did not exit after SIGTERM; sending SIGKILL"
    );
    signal(libc::SIGKILL);
    if wait(FORCE_SHUTDOWN).await {
        return Ok(());
    }
    anyhow::bail!("process {pid} did not exit after SIGKILL")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-managed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn owner() -> Owner {
        Owner {
            provider: "opencode".into(),
            kind: "helper-server".into(),
        }
    }

    /// A record as the TS registry writes it (`JSON.stringify(record, null, 2)`).
    const TS_RECORD: &str = r#"{
  "id": "0b8a3c52-6a8e-4f0e-9a43-2a9f6a1c1d11",
  "owner": {
    "provider": "opencode",
    "kind": "helper-server"
  },
  "pid": 4101,
  "command": "opencode",
  "args": [
    "serve",
    "--port",
    "4101"
  ],
  "metadata": {
    "port": 4101
  },
  "identity": {
    "commandLine": "opencode serve --port 4101",
    "startedAt": "process-start-token"
  },
  "createdAt": "2026-06-20T10:30:40.000Z"
}"#;

    #[test]
    fn ts_records_round_trip_byte_for_byte() {
        let record: Record = serde_json::from_str(TS_RECORD).unwrap();
        assert_eq!(record.pid, 4101);
        let written = crate::store::atomic::to_json_pretty(&serde_json::to_value(&record).unwrap());
        assert_eq!(written, TS_RECORD);
    }

    #[test]
    fn identity_rules_match_the_ts_daemon() {
        let record: Record = serde_json::from_str(TS_RECORD).unwrap();
        let live = |started: Option<&str>, cmd: Option<&str>| Snapshot {
            started_at: started.map(Into::into),
            command_line: cmd.map(Into::into),
        };
        assert!(identity_matches(
            &record,
            &live(
                Some("process-start-token"),
                Some("/usr/bin/opencode  serve --port 4101")
            )
        ));
        assert!(!identity_matches(
            &record,
            &live(Some("other"), Some("opencode serve --port 4101"))
        ));
        // Scattered tokens are not a match without the start time.
        let mut loose = record.clone();
        loose.identity = Identity {
            command_line: None,
            started_at: None,
        };
        assert!(!identity_matches(
            &loose,
            &live(None, Some("vim opencode --port serve 4101"))
        ));
        assert!(identity_matches(
            &loose,
            &live(None, Some("node opencode serve --port 4101"))
        ));
        assert!(!identity_matches(&loose, &live(None, None)));
    }

    #[test]
    fn timestamps_look_like_to_iso_string() {
        let ts = now_iso();
        assert_eq!(ts.len(), 24, "{ts}");
        assert!(ts.starts_with("20") && ts.ends_with('Z') && &ts[10..11] == "T");
    }

    #[test]
    fn parses_ps_output() {
        match parse_ps_line("Sat Jun 20 10:30:40 2026 opencode serve --port 4101\n") {
            Inspection::Alive(s) => {
                assert_eq!(s.started_at.as_deref(), Some("Sat Jun 20 10:30:40 2026"));
                assert_eq!(
                    s.command_line.as_deref(),
                    Some("opencode serve --port 4101")
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(parse_ps_line("\n"), Inspection::NotFound));
    }

    #[tokio::test]
    async fn reaper_classifies_dead_mismatched_and_failed_records() {
        let home = temp_home();
        let reg = Registry::new(&home);
        let alive = |s: &str| {
            Inspection::Alive(Snapshot {
                started_at: Some(s.into()),
                command_line: Some("opencode serve".into()),
            })
        };
        let args = vec!["serve".to_string()];
        reg.record(owner(), 11, "opencode", &args, Map::new(), alive("a"))
            .unwrap();
        reg.record(owner(), 22, "opencode", &args, Map::new(), alive("b"))
            .unwrap();
        reg.record(owner(), 33, "opencode", &args, Map::new(), alive("c"))
            .unwrap();
        std::fs::write(reg.dir.join("corrupt.json"), "{").unwrap();

        let result = reg
            .reap_stale(
                |pid| async move {
                    match pid {
                        11 => Inspection::NotFound,
                        22 => Inspection::Alive(Snapshot {
                            started_at: Some("reused".into()),
                            command_line: Some("opencode serve".into()),
                        }),
                        _ => Inspection::Error("ps failed".into()),
                    }
                },
                |_| async { panic!("nothing should be terminated") },
            )
            .await;
        assert_eq!(
            (
                result.checked,
                result.dead,
                result.mismatched,
                result.removed
            ),
            (3, 1, 1, 2)
        );
        assert_eq!(result.errors.len(), 1);
        // The failed inspection keeps its record for the next reconcile.
        assert_eq!(
            reg.list()
                .into_iter()
                .map(|(_, r)| r.pid)
                .collect::<Vec<_>>(),
            vec![33]
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reaps_a_real_leftover_process() {
        let home = temp_home();
        let reg = Registry::new(&home);
        // Detached, like a leftover from a previous daemon: not our child, so it never lingers as a zombie.
        let out = std::process::Command::new("sh")
            .args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"])
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        let args = vec!["30".to_string()];
        let record = reg
            .record(
                owner(),
                pid,
                "sleep",
                &args,
                Map::new(),
                inspect_system(pid).await,
            )
            .unwrap();
        assert!(record.identity.started_at.is_some());

        // A "restarted" daemon reads the record back and reaps it.
        let result = Registry::new(&home)
            .reap_stale(inspect_system, terminate_pid)
            .await;
        assert_eq!(result.terminated, 1, "{result:?}");
        assert!(!is_alive(pid));
        assert!(reg.list().is_empty());
        let _ = std::fs::remove_dir_all(home);
    }
}
