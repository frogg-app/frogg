//! Worktree setup, ported from `worktree-session.ts`
//! (`runWorktreeSetupInBackground`, `handleWorkspaceSetupStatusRequest`),
//! `workspace-setup-runtime.ts`, `utils/worktree.ts` (`runWorktreeSetupCommands`,
//! `resolveWorktreeRuntimeEnv`) and the setup detail half of `worktree-bootstrap.ts`.
//!
//! Setup commands run as child processes with streamed progress, as in TS (they
//! never ran in terminals); `setup_queue.rs` limits how many run at once. The
//! `worktree.terminals` bootstrap for a native agent (`create::spawn_agent_setup`)
//! starts them in Node's terminals.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, watch};

use super::project_config::lifecycle;
use super::{envelope, git, setup_queue, worktree_create};
use crate::agents::procs;

/// Where progress for one setup run goes: the creating client's connection.
pub type Push = Option<mpsc::Sender<Value>>;

/// More than stopping a process tree takes.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const TRUNCATION_MARKER: &str = "\n...<output truncated in the middle>...\n";

// ---------------------------------------------------------------------------
// Snapshots and runs (`workspaceSetupSnapshots`, `WorkspaceSetupRuntime`)

struct Runs {
    snapshots: HashMap<String, Value>,
    cancels: HashMap<String, watch::Sender<bool>>,
    /// The worktree of each setup until it has ended.
    running: Vec<String>,
}

/// Worktrees a setup is running in.
pub fn running_worktrees() -> Vec<String> {
    runs().lock().unwrap().running.clone()
}

/// Lists a worktree in [`running_worktrees`] while it lives.
struct Running(String);

impl Running {
    fn new(worktree: &str) -> Self {
        runs().lock().unwrap().running.push(worktree.into());
        Self(worktree.into())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut runs = runs().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = runs.running.iter().position(|p| *p == self.0) {
            runs.running.swap_remove(i);
        }
    }
}

fn runs() -> &'static Mutex<Runs> {
    static R: OnceLock<Mutex<Runs>> = OnceLock::new();
    R.get_or_init(|| {
        Mutex::new(Runs {
            snapshots: HashMap::new(),
            cancels: HashMap::new(),
            running: Vec::new(),
        })
    })
}

/// The last setup snapshot for a workspace set up natively.
pub fn snapshot(workspace_id: &str) -> Option<Value> {
    runs().lock().unwrap().snapshots.get(workspace_id).cloned()
}

/// `WorkspaceSetupRuntime.stop`: aborts a running setup, and returns once its processes are gone.
pub async fn stop(workspace_id: &str) {
    let cancel = runs().lock().unwrap().cancels.remove(workspace_id);
    let Some(cancel) = cancel else { return };
    let _ = cancel.send(true);
    // The run holds the other end until it has ended.
    if tokio::time::timeout(STOP_TIMEOUT, cancel.closed())
        .await
        .is_err()
    {
        tracing::warn!(workspace = workspace_id, "the setup did not stop");
    }
}

// ---------------------------------------------------------------------------
// frogg.json (`readFroggConfig`)

fn read_config(cwd: &str) -> Result<Option<Value>, String> {
    let path = Path::new(cwd).join("frogg.json");
    match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("Failed to parse {}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// `getWorktreeSetupCommands`.
pub fn setup_commands(cwd: &str) -> Result<Vec<String>, String> {
    Ok(read_config(cwd)?
        .map(|c| lifecycle(c.pointer("/worktree/setup")))
        .map(crate::guest_daemon::project_commands)
        .unwrap_or_default())
}

/// `getWorktreeTerminalSpecs`: (trimmed name, trimmed command) of each entry with a command.
pub fn terminal_spec_list(cwd: &str) -> Vec<(Option<String>, String)> {
    read_config(cwd)
        .ok()
        .flatten()
        .and_then(|c| c.pointer("/worktree/terminals").cloned())
        .and_then(|t| t.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|t| {
            let command = t.get("command")?.as_str()?.trim();
            let name = t
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty());
            (!command.is_empty()).then(|| (name.map(str::to_string), command.to_string()))
        })
        .collect()
}

/// How many `worktree.terminals` entries have a command (`getWorktreeTerminalSpecs`).
pub fn terminal_specs(cwd: &str) -> usize {
    read_config(cwd)
        .ok()
        .flatten()
        .and_then(|c| c.pointer("/worktree/terminals").cloned())
        .and_then(|t| t.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|t| {
            t.get("command")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.trim().is_empty())
        })
        .count()
}

// ---------------------------------------------------------------------------
// Runtime env (`resolveWorktreeRuntimeEnv`)

fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("0.0.0.0:0")?
        .local_addr()?
        .port())
}

/// The worktree's runtime env; allocates and persists its port the first time.
pub fn runtime_env(
    worktree_path: &str,
    branch_name: &str,
    repo_root: &str,
) -> Result<Vec<(String, String)>, String> {
    let root = Path::new(worktree_path);
    let persisted = git::read_worktree_metadata(root)
        .and_then(|m| m.pointer("/runtime/worktreePort").and_then(Value::as_u64));
    let port = match persisted {
        Some(port) => {
            std::net::TcpListener::bind(("0.0.0.0", port as u16))
                .map_err(|_| format!("Persisted worktree port {port} is already in use"))?;
            port as u16
        }
        None => {
            let port = free_port().map_err(|e| e.to_string())?;
            worktree_create::write_runtime_port(root, port).map_err(|e| e.to_string())?;
            port
        }
    };
    Ok(vec![
        ("FROGG_SOURCE_CHECKOUT_PATH".into(), repo_root.into()),
        ("FROGG_ROOT_PATH".into(), repo_root.into()),
        ("FROGG_WORKTREE_PATH".into(), worktree_path.into()),
        ("FROGG_BRANCH_NAME".into(), branch_name.into()),
        ("FROGG_WORKTREE_PORT".into(), port.to_string()),
    ])
}

// ---------------------------------------------------------------------------
// Command results and the setup detail (`buildWorktreeSetupDetail`)

#[derive(Debug, Clone, Default)]
pub struct CommandResult {
    pub command: String,
    pub cwd: String,
    /// Interleaved stdout and stderr, middle-truncated.
    head: String,
    tail: String,
    truncated: bool,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
}

fn floor_char(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}
fn ceil_char(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

impl CommandResult {
    fn budgets() -> (usize, usize) {
        let available = MAX_OUTPUT_BYTES - TRUNCATION_MARKER.len();
        (available / 2, available - available / 2)
    }

    /// `appendWorktreeSetupOutputAccumulator`.
    fn append(&mut self, chunk: &str) {
        let (head_bytes, tail_bytes) = Self::budgets();
        if !self.truncated {
            let combined = format!("{}{chunk}", self.head);
            if combined.len() <= MAX_OUTPUT_BYTES {
                self.head = combined;
                return;
            }
            self.head = combined[..floor_char(&combined, head_bytes)].to_string();
            self.tail = combined[ceil_char(&combined, combined.len() - tail_bytes)..].to_string();
            self.truncated = true;
            return;
        }
        let combined = format!("{}{chunk}", self.tail);
        let start = combined.len().saturating_sub(tail_bytes);
        self.tail = combined[ceil_char(&combined, start)..].to_string();
    }

    fn rendered(&self) -> String {
        let text = if self.truncated {
            format!("{}{TRUNCATION_MARKER}{}", self.head, self.tail)
        } else {
            self.head.clone()
        };
        process_carriage_returns(&text)
    }

    fn status(&self) -> &'static str {
        match self.exit_code {
            None => "running",
            Some(0) => "completed",
            Some(_) => "failed",
        }
    }
}

/// `processCarriageReturns`: a bare `\r` rewinds the line.
pub fn process_carriage_returns(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    let mut out = String::new();
    let mut line: Vec<char> = Vec::new();
    let mut cursor = 0;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\r' if chars.get(i + 1) == Some(&'\n') => {
                out.extend(line.drain(..));
                out.push('\n');
                cursor = 0;
                i += 1;
            }
            '\r' => cursor = 0,
            '\n' => {
                out.extend(line.drain(..));
                out.push('\n');
                cursor = 0;
            }
            c => {
                if cursor < line.len() {
                    line[cursor] = c;
                } else {
                    line.push(c);
                }
                cursor += 1;
            }
        }
        i += 1;
    }
    out.extend(line);
    out
}

/// `buildWorktreeSetupDetail`.
pub fn setup_detail(worktree_path: &str, branch_name: &str, results: &[CommandResult]) -> Value {
    let total = results.len();
    let mut lines = Vec::new();
    let mut any_truncated = false;
    let commands: Vec<Value> = results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let log = r.rendered();
            any_truncated |= r.truncated;
            lines.push(format!("==> [{}/{total}] Running: {}", i + 1, r.command));
            if !log.is_empty() {
                lines.push(log.strip_suffix('\n').unwrap_or(&log).to_string());
            }
            if let Some(code) = r.exit_code {
                lines.push(format!(
                    "<== [{}/{total}] Exit {code} in {:.2}s",
                    i + 1,
                    r.duration_ms as f64 / 1000.0
                ));
            }
            let mut c = json!({ "index": i + 1, "command": r.command, "cwd": r.cwd,
                "log": log, "status": r.status(), "exitCode": r.exit_code });
            if r.duration_ms > 0 {
                c["durationMs"] = json!(r.duration_ms);
            }
            c
        })
        .collect();
    let mut detail = json!({ "type": "worktree_setup", "worktreePath": worktree_path,
        "branchName": branch_name, "log": lines.join("\n"), "commands": commands });
    if any_truncated {
        detail["truncated"] = json!(true);
    }
    detail
}

/// `execSetupCommandStreamed`. Done when its output is, as in Node: what it left in the
/// background may still be writing, and a cancel must reach that too.
async fn run_command(
    command: &str,
    cwd: &str,
    env: &[(String, String)],
    cancel: &mut watch::Receiver<bool>,
    mut on_output: impl FnMut(&str),
) -> CommandResult {
    let started = Instant::now();
    let mut result = CommandResult {
        command: command.into(),
        cwd: cwd.into(),
        ..Default::default()
    };
    if cancel.has_changed().unwrap_or(true) {
        result.exit_code = Some(1);
        return result;
    }
    let mut cmd = crate::command::agent_shell(command);
    cmd.current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    for (k, v) in env {
        cmd.env(k, v);
    }
    crate::command::without_daemon_env(&mut cmd);
    let mut child = match crate::resources::spawn(cmd) {
        Ok(child) => child,
        Err(e) => {
            result.stderr = e.to_string();
            result.append(&e.to_string());
            result.duration_ms = started.elapsed().as_millis() as u64;
            return result;
        }
    };
    procs::track(child.id(), "worktree setup");
    let (mut out, mut err) = (child.stdout.take().unwrap(), child.stderr.take().unwrap());
    let (mut ob, mut eb) = ([0u8; 8192], [0u8; 8192]);
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        tokio::select! {
            n = out.read(&mut ob), if out_open => match n {
                Ok(0) | Err(_) => out_open = false,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&ob[..n]).into_owned();
                    result.append(&text);
                    on_output(&text);
                }
            },
            n = err.read(&mut eb), if err_open => match n {
                Ok(0) | Err(_) => err_open = false,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&eb[..n]).into_owned();
                    result.stderr.push_str(&text);
                    result.append(&text);
                    on_output(&text);
                }
            },
            _ = cancel.changed() => {
                procs::kill_tree(&mut child).await;
                break;
            }
        }
    }
    let status = child.wait().await.ok();
    result.exit_code = status.and_then(|s| s.code());
    if result.exit_code.is_none() {
        result.exit_code = Some(1);
    }
    result.duration_ms = started.elapsed().as_millis() as u64;
    result
}

/// One worktree's setup inputs (`runWorktreeSetupInBackground`'s options).
#[derive(Debug, Clone)]
pub struct Job {
    pub workspace_id: String,
    pub repo_root: String,
    pub worktree_path: String,
    pub branch_name: String,
    pub workspace_cwd: String,
    pub should_bootstrap: bool,
}

/// The log of a setup that has not started because of [`setup_queue`].
const WAITING: &str = "Waiting for another setup to finish";

/// Runs setup commands, emitting `workspace_setup_progress` to `push` and
/// caching the snapshot. Ok(results) on success; Err((message, started)).
pub async fn run_setup(job: &Job, push: &Push) -> Result<Vec<CommandResult>, (String, bool)> {
    run_setup_in(setup_queue::global(), job, push, &|_| {}).await
}

/// [`run_setup`] in its turn in `queue`; `on_wait` gets the detail to show when it has to wait
/// and again when it starts.
pub async fn run_setup_in(
    queue: &Arc<setup_queue::Queue>,
    job: &Job,
    push: &Push,
    on_wait: &(dyn Fn(Value) + Sync),
) -> Result<Vec<CommandResult>, (String, bool)> {
    let _running = Running::new(&job.worktree_path);
    let (cancel_tx, mut cancel) = watch::channel(false);
    runs()
        .lock()
        .unwrap()
        .cancels
        .insert(job.workspace_id.clone(), cancel_tx);
    let emit_detail = |status: &str, detail: Value, error: Option<&str>| {
        let snapshot = json!({ "status": status, "detail": detail, "error": error });
        runs()
            .lock()
            .unwrap()
            .snapshots
            .insert(job.workspace_id.clone(), snapshot.clone());
        if let Some(push) = push {
            let mut payload = snapshot;
            payload["workspaceId"] = json!(job.workspace_id);
            let _ = push.try_send(envelope("workspace_setup_progress", payload));
        }
    };
    let detail =
        |results: &[CommandResult]| setup_detail(&job.worktree_path, &job.branch_name, results);
    let emit = |status: &str, results: &[CommandResult], error: Option<&str>| {
        emit_detail(status, detail(results), error)
    };
    emit("running", &[], None);
    let outcome = async {
        if !job.should_bootstrap {
            return Ok(Vec::new());
        }
        let commands = setup_commands(&job.workspace_cwd).map_err(|e| (e, false))?;
        if commands.is_empty() {
            return Ok(Vec::new());
        }
        let mut waited = false;
        let slot = queue
            .acquire(&mut cancel, || {
                waited = true;
                super::setup_status::queued(&job.worktree_path, true);
                let mut waiting = detail(&[]);
                waiting["log"] = json!(WAITING);
                emit_detail("running", waiting.clone(), None);
                on_wait(waiting);
            })
            .await;
        if waited {
            super::setup_status::queued(&job.worktree_path, false);
            emit("running", &[], None);
            on_wait(detail(&[]));
        }
        let Some(_slot) = slot else {
            // Counts as started: it was stopped, and did not fail to start.
            return Err(("Worktree setup was cancelled".into(), true));
        };
        let env = runtime_env(&job.worktree_path, &job.branch_name, &job.repo_root)
            .map_err(|e| (e, false))?;
        let mut results: Vec<CommandResult> = Vec::new();
        for command in &commands {
            let mut current = CommandResult {
                command: command.clone(),
                cwd: job.workspace_cwd.clone(),
                ..Default::default()
            };
            let mut last_emit = Instant::now() - Duration::from_secs(1);
            let result = run_command(command, &job.workspace_cwd, &env, &mut cancel, |chunk| {
                current.append(chunk);
                if last_emit.elapsed() >= Duration::from_millis(100) {
                    last_emit = Instant::now();
                    let mut shown = results.clone();
                    shown.push(current.clone());
                    emit("running", &shown, None);
                }
            })
            .await;
            let failed = result.exit_code != Some(0);
            let stderr = result.stderr.clone();
            results.push(result);
            if failed {
                emit("running", &results, None);
                return Err((
                    format!("Worktree setup command failed: {command}\n{stderr}")
                        .trim()
                        .to_string(),
                    true,
                ));
            }
            emit("running", &results, None);
        }
        Ok(results)
    }
    .await;
    runs().lock().unwrap().cancels.remove(&job.workspace_id);
    let status = if outcome.is_ok() {
        "completed"
    } else {
        "failed"
    };
    super::setup_status::finish(&job.worktree_path, status);
    match &outcome {
        Ok(results) => emit("completed", results, None),
        Err((message, _)) => {
            let partial = runs()
                .lock()
                .unwrap()
                .snapshots
                .get(&job.workspace_id)
                .and_then(|s| s.get("detail").cloned());
            let mut snapshot = json!({ "status": "failed", "error": message,
                "detail": partial.unwrap_or_else(|| setup_detail(&job.worktree_path, &job.branch_name, &[])) });
            runs()
                .lock()
                .unwrap()
                .snapshots
                .insert(job.workspace_id.clone(), snapshot.clone());
            if let Some(push) = push {
                snapshot["workspaceId"] = json!(job.workspace_id);
                let _ = push.try_send(envelope("workspace_setup_progress", snapshot));
            }
        }
    }
    outcome
}

/// `workspace_setup_status_request` for a workspace set up natively.
pub fn status_reply(request_id: &str, workspace_id: &str) -> Value {
    envelope(
        "workspace_setup_status_response",
        json!({ "requestId": request_id, "workspaceId": workspace_id,
            "snapshot": snapshot(workspace_id) }),
    )
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn carriage_returns_and_truncation() {
        assert_eq!(process_carriage_returns("abc\rX\n1\r\n"), "Xbc\n1\n");
        let mut r = CommandResult::default();
        r.append(&"a".repeat(MAX_OUTPUT_BYTES));
        assert!(!r.truncated);
        r.append("tail-end");
        assert!(r.truncated && r.rendered().ends_with("tail-end"));
        assert!(r.rendered().contains("output truncated"));
    }

    /// A setup in a fresh worktree whose `frogg.json` is `config`, and its source repository.
    async fn job(id: &str, config: Value) -> (Job, String) {
        let cwd = temp_repo().display().to_string();
        let ctx = git::Ctx::for_home(temp_dir());
        let request = worktree_create::Request {
            cwd: cwd.clone(),
            worktree_slug: Some("setup-test".into()),
            ..Default::default()
        };
        let created = worktree_create::create(&request, &ctx).await.unwrap();
        let file = Path::new(&created.worktree_path).join("frogg.json");
        std::fs::write(file, config.to_string()).unwrap();
        let job = Job {
            workspace_id: id.into(),
            repo_root: created.repo_root.clone(),
            worktree_path: created.worktree_path.clone(),
            branch_name: created.branch_name.clone(),
            workspace_cwd: created.worktree_path.clone(),
            should_bootstrap: true,
        };
        (job, cwd)
    }

    /// Regression (WSP-02): a setup or teardown may be one string, which is one command.
    #[tokio::test]
    async fn a_setup_and_teardown_written_as_one_string_run() {
        let config = json!({ "worktree": {
            "setup": "x=one\necho $x two > setup.txt", "teardown": "echo down > teardown.txt" } });
        let (job, _) = job("wks_string", config).await;
        assert_eq!(run_setup(&job, &None).await.unwrap().len(), 1);
        let root = Path::new(&job.worktree_path);
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("setup.txt"), "one two\n");
        super::super::archive_disk::run_teardown(&job.worktree_path, &job.worktree_path, None)
            .await
            .unwrap();
        assert_eq!(read("teardown.txt"), "down\n");
        std::fs::write(
            root.join("frogg.json"),
            r#"{"worktree":{"setup":["", " ", " true"]}}"#,
        )
        .unwrap();
        assert_eq!(setup_commands(&job.worktree_path).unwrap(), [" true"]);
    }

    /// Regression (WSP-21): a stopped setup leaves nothing writing into its folder.
    #[cfg(unix)]
    #[tokio::test]
    async fn stopping_a_setup_ends_everything_it_started() {
        // The writer ignores the polite signal, and outlives the shell that started it.
        let writer = "bash -c 'trap \"\" TERM; while :; do echo x >> beat; sleep 0.02; done' & echo up; wait";
        let config = json!({ "worktree": { "setup": [writer, "touch second"] } });
        let (job, _) = job("wks_stop", config).await;
        let beat = Path::new(&job.worktree_path).join("beat");
        let run = tokio::spawn({
            let job = job.clone();
            async move { run_setup(&job, &None).await }
        });
        for _ in 0..500 {
            if beat.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(beat.exists());
        stop("wks_stop").await;
        let size = || std::fs::metadata(&beat).unwrap().len();
        let before = size();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(size(), before);
        assert!(!beat.with_file_name("second").exists());
        assert!(run.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn a_setup_in_line_says_so_and_can_be_stopped() {
        let queue = setup_queue::Queue::new(Duration::from_secs(600), || 1);
        let (_keep, mut cancel) = watch::channel(false);
        let busy = queue.acquire(&mut cancel, || {}).await;
        let config = json!({ "worktree": { "setup": "touch ran" } });
        let (job, _) = job("wks_queued", config).await;
        super::super::setup_status::begin(&job);
        let file = git::worktree_metadata_path(Path::new(&job.worktree_path))
            .with_file_name("setup-status.json");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let start = || {
            let (queue, job, seen) = (queue.clone(), job.clone(), seen.clone());
            tokio::spawn(async move {
                let on_wait = |detail: Value| seen.lock().unwrap().push(detail["log"].clone());
                run_setup_in(&queue, &job, &None, &on_wait).await
            })
        };
        let waiting = || {
            snapshot("wks_queued")
                .is_some_and(|s| s["status"] == "running" && s["detail"]["log"] == WAITING)
        };
        let run = start();
        while !waiting() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let status = std::fs::read_to_string(&file).unwrap();
        assert_eq!(status, "{\"status\":\"running\",\"queued\":true}\n");
        stop("wks_queued").await;
        let (message, started) = run.await.unwrap().unwrap_err();
        assert!(started && message.contains("cancelled"), "{message}");
        assert_eq!(snapshot("wks_queued").unwrap()["status"], "failed");
        let ran = Path::new(&job.worktree_path).join("ran");
        assert!(!ran.exists());
        // The next one runs when its turn comes.
        let run = start();
        while !waiting() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(busy);
        assert_eq!(run.await.unwrap().unwrap().len(), 1);
        assert!(ran.exists());
        assert_eq!(*seen.lock().unwrap(), [WAITING, "", WAITING, ""]);
    }

    #[tokio::test]
    async fn setup_runs_commands_and_records_failure() {
        let config = json!({ "worktree": { "setup":
            ["echo hi $FROGG_BRANCH_NAME > out.txt; echo done", "exit 3"] } });
        let (job, cwd) = job("wks_setup", config).await;
        // Agents that start meanwhile are told, wherever in the worktree they start.
        super::super::setup_status::begin(&job);
        let status_file = git::worktree_metadata_path(Path::new(&job.worktree_path))
            .with_file_name("setup-status.json");
        let status = || std::fs::read_to_string(&status_file).unwrap();
        assert_eq!(status(), "{\"status\":\"running\"}\n");
        let inside = Path::new(&job.worktree_path).join("sub");
        std::fs::create_dir(&inside).unwrap();
        let prompt = super::super::setup_status::prompt_for(inside.to_str().unwrap()).unwrap();
        assert!(prompt.contains("- `exit 3`"), "{prompt}");
        assert!(prompt.contains(status_file.to_str().unwrap()), "{prompt}");
        assert!(super::super::setup_status::prompt_for(&cwd).is_none());
        let (tx, mut rx) = mpsc::channel(256);
        let err = run_setup(&job, &Some(tx)).await.unwrap_err();
        assert!(err.0.starts_with("Worktree setup command failed: exit 3"));
        assert!(err.1);
        assert_eq!(status(), "{\"status\":\"failed\"}\n");
        assert!(super::super::setup_status::prompt_for(inside.to_str().unwrap()).is_none());
        let out = std::fs::read_to_string(Path::new(&job.worktree_path).join("out.txt")).unwrap();
        assert_eq!(out.trim(), "hi setup-test");
        let snap = snapshot("wks_setup").unwrap();
        assert_eq!(snap["status"], "failed");
        assert_eq!(snap["detail"]["commands"][0]["status"], "completed");
        assert_eq!(snap["detail"]["commands"][1]["exitCode"], 3);
        let meta = git::read_worktree_metadata(Path::new(&job.worktree_path)).unwrap();
        assert!(meta["runtime"]["worktreePort"].as_u64().is_some());
        let mut last = None;
        while let Ok(frame) = rx.try_recv() {
            last = Some(frame);
        }
        assert_eq!(last.unwrap()["message"]["payload"]["status"], "failed");
    }
}
