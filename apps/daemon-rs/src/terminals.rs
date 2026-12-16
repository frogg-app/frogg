//! Native terminals: one registry per daemon, plus per-connection attachments.
//!
//! The [`Registry`] owns the PTYs, like `terminal/terminal-manager.ts`: a
//! terminal lives until it is killed or its process exits, whoever is connected.
//! [`Attachments`] is one connection's view, like `terminal-session-controller.ts`:
//! which terminals it streams on which binary slot, and which directories it
//! watches for `terminals_changed`.
//!
//! Node still owns the terminals it created (workspace scripts, agent hooks,
//! provider sign-in) and every id it issued. Requests for ids not in this
//! registry go upstream, and Node's list replies and `terminals_changed` pushes
//! are merged with ours on the way back, so a client sees one list.

use crate::frames::{self, TerminalOpcode};
use crate::pty::{PtySession, Spawn};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

#[derive(Debug, Deserialize)]
struct ResizePayload {
    rows: u16,
    cols: u16,
}

/// What a terminal runs: the program and its argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
}

/// Host facts the launch resolution depends on, so tests can fake any platform.
pub struct HostShell<'a> {
    pub windows: bool,
    pub shell: Option<String>,
    pub comspec: Option<String>,
    pub find_executable: &'a dyn Fn(&str) -> Option<String>,
}

impl HostShell<'_> {
    fn default_shell(&self) -> String {
        if self.windows {
            self.comspec
                .clone()
                .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_string())
        } else {
            self.shell.clone().unwrap_or_else(|| "/bin/sh".to_string())
        }
    }
}

fn quote_posix_word(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// Resolves a `create_terminal_request` into a launch. An explicit `command`
/// wins; otherwise a `startCommand` runs in the host's shell, which stays open
/// afterwards (Unix: `$SHELL -c '<cmd>\nexec $SHELL'`; Windows: PowerShell
/// `-NoExit -Command`, else `cmd /K`); otherwise a plain shell.
pub fn resolve_launch(
    command: Option<&str>,
    args: &[String],
    start_command: Option<&str>,
    host: &HostShell<'_>,
) -> Launch {
    if let Some(command) = command.filter(|c| !c.is_empty()) {
        return Launch {
            command: command.to_string(),
            args: args.to_vec(),
        };
    }
    let Some(start) = start_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return Launch {
            command: host.default_shell(),
            args: Vec::new(),
        };
    };
    if host.windows {
        for candidate in ["pwsh", "powershell"] {
            if let Some(path) = (host.find_executable)(candidate) {
                return Launch {
                    command: path,
                    args: vec![
                        "-NoLogo".into(),
                        "-NoExit".into(),
                        "-Command".into(),
                        start.to_string(),
                    ],
                };
            }
        }
        return Launch {
            command: host.default_shell(),
            args: vec!["/K".into(), start.to_string()],
        };
    }
    let shell = host.default_shell();
    // A newline rather than `;` so a trailing `&` or `# comment` cannot swallow the exec.
    let script = format!("{start}\nexec {}", quote_posix_word(&shell));
    Launch {
        command: shell,
        args: vec!["-c".into(), script],
    }
}

/// Searches PATH for `name`, trying `.exe` on Windows.
fn find_on_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), name.to_string()]
    } else {
        vec![name.to_string()]
    };
    std::env::split_paths(&path)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|candidate| candidate.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// [`resolve_launch`] against the running host.
pub fn resolve_launch_for_host(
    command: Option<&str>,
    args: &[String],
    start_command: Option<&str>,
) -> Launch {
    let host = HostShell {
        windows: cfg!(windows),
        shell: std::env::var("SHELL").ok().filter(|s| !s.is_empty()),
        comspec: std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .ok(),
        find_executable: &find_on_path,
    };
    resolve_launch(command, args, start_command, &host)
}

/// A terminal as the protocol describes it (`TerminalInfoSchema`).
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub id: String,
    pub name: String,
    pub cwd: String,
    pub workspace_id: String,
    pub title: Option<String>,
}

impl Info {
    /// `toTerminalInfo` (list and change pushes omit `cwd`); create keeps it.
    pub fn to_json(&self, with_cwd: bool) -> Value {
        let mut out = Map::new();
        out.insert("id".into(), json!(self.id));
        out.insert("name".into(), json!(self.name));
        if with_cwd {
            out.insert("cwd".into(), json!(self.cwd));
        }
        out.insert("workspaceId".into(), json!(self.workspace_id));
        if let Some(title) = &self.title {
            out.insert("title".into(), json!(title));
        }
        out.insert("activity".into(), Value::Null);
        Value::Object(out)
    }
}

struct Entry {
    info: Info,
    session: Arc<PtySession>,
}

/// What the registry tells every connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// The set of terminals under `cwd` changed (create, exit, kill, rename).
    Listed { cwd: String },
    /// The terminal is gone; streams on it end with `terminal_stream_exit`.
    Exited { id: String },
}

pub struct Create<'a> {
    pub cwd: &'a str,
    pub workspace_id: &'a str,
    pub name: Option<&'a str>,
    pub launch: &'a Launch,
    pub rows: u16,
    pub cols: u16,
}

/// Every native terminal in the daemon.
pub struct Registry {
    entries: Mutex<Vec<Entry>>,
    changes: broadcast::Sender<Change>,
    /// `$FROGG_HOME`, for the live workspace registry (owner resolution).
    home: Option<PathBuf>,
}

const EXIT_POLL: Duration = Duration::from_millis(200);

impl Registry {
    pub fn new(home: Option<PathBuf>) -> Arc<Self> {
        let (changes, _) = broadcast::channel(256);
        Arc::new(Self {
            entries: Mutex::new(Vec::new()),
            changes,
            home,
        })
    }

    pub fn changes(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self, change: Change) {
        let _ = self.changes.send(change);
    }

    pub fn contains(&self, id: &str) -> bool {
        self.lock().iter().any(|e| e.info.id == id)
    }

    pub fn session(&self, id: &str) -> Option<Arc<PtySession>> {
        self.lock()
            .iter()
            .find(|e| e.info.id == id)
            .map(|e| e.session.clone())
    }

    /// `createTerminal`: spawns the PTY and watches for its exit.
    pub fn create(self: &Arc<Self>, spec: Create<'_>) -> anyhow::Result<Info> {
        if !spec.cwd.starts_with('/') && !is_windows_absolute(spec.cwd) {
            anyhow::bail!("cwd must be absolute path");
        }
        let session = PtySession::spawn(Spawn {
            command: &spec.launch.command,
            args: &spec.launch.args,
            cwd: Some(spec.cwd),
            rows: spec.rows,
            cols: spec.cols,
        })?;
        let info = {
            let mut entries = self.lock();
            let same_cwd = entries.iter().filter(|e| e.info.cwd == spec.cwd).count();
            let info = Info {
                id: uuid::Uuid::new_v4().to_string(),
                name: spec
                    .name
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Terminal {}", same_cwd + 1)),
                cwd: spec.cwd.to_string(),
                workspace_id: spec.workspace_id.to_string(),
                title: None,
            };
            entries.push(Entry {
                info: info.clone(),
                session: session.clone(),
            });
            info
        };
        let registry = Arc::downgrade(self);
        let id = info.id.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(EXIT_POLL).await;
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                if !registry.contains(&id) {
                    return;
                }
                if session.exit_status().is_some() {
                    registry.remove(&id);
                    return;
                }
            }
        });
        self.notify(Change::Listed {
            cwd: info.cwd.clone(),
        });
        Ok(info)
    }

    fn remove(&self, id: &str) -> Option<Entry> {
        let entry = {
            let mut entries = self.lock();
            let index = entries.iter().position(|e| e.info.id == id)?;
            entries.remove(index)
        };
        self.notify(Change::Exited { id: id.to_string() });
        self.notify(Change::Listed {
            cwd: entry.info.cwd.clone(),
        });
        Some(entry)
    }

    /// `killTerminal`. False when the id is not ours.
    pub fn kill(&self, id: &str) -> bool {
        match self.remove(id) {
            Some(entry) => {
                entry.session.kill();
                true
            }
            None => false,
        }
    }

    /// `setTerminalTitle`. None when the id is not ours.
    pub fn rename(&self, id: &str, title: &str) -> Option<()> {
        let cwd = {
            let mut entries = self.lock();
            let entry = entries.iter_mut().find(|e| e.info.id == id)?;
            entry.info.title = Some(title.to_string());
            entry.info.cwd.clone()
        };
        self.notify(Change::Listed { cwd });
        Some(())
    }

    /// The screen text as lines, sliced like `capture_terminal_request`.
    pub fn capture(
        &self,
        id: &str,
        start: Option<i64>,
        end: Option<i64>,
    ) -> Option<(Vec<String>, usize)> {
        let session = self.session(id)?;
        let all: Vec<String> = session
            .visible_text()
            .lines()
            .map(|l| l.trim_end().to_string())
            .collect();
        Some((slice_lines(&all, start, end), all.len()))
    }

    /// Live workspaces from the registry file: (workspaceId, cwd).
    fn workspace_refs(&self) -> Vec<(String, String)> {
        let Some(home) = &self.home else {
            return Vec::new();
        };
        crate::store::registry::load_workspaces(&crate::store::Layout::new(home).workspaces_file())
            .into_iter()
            .filter(|w| w.archived_at.is_none())
            .map(|w| (w.workspace_id, w.cwd))
            .collect()
    }

    /// `resolveLegacyTerminalWorkspaceId`: the workspace owning `cwd`.
    pub fn resolve_workspace_id(&self, cwd: &str) -> Option<String> {
        let refs = self.workspace_refs();
        if let Some((id, _)) = refs.iter().find(|(_, c)| same_path(c, cwd)) {
            return Some(id.clone());
        }
        let roots: Vec<String> = refs.iter().map(|(_, c)| c.clone()).collect();
        let owner = owner_root(cwd, &roots)?;
        refs.into_iter()
            .find(|(_, c)| same_path(c, &owner))
            .map(|(id, _)| id)
    }

    /// `getAllTerminalSessions` (no cwd) or `getTerminalsForWorkspaceRoot`.
    pub fn list(&self, cwd: Option<&str>, workspace_id: Option<&str>) -> Vec<Info> {
        let infos: Vec<Info> = self.lock().iter().map(|e| e.info.clone()).collect();
        let Some(cwd) = cwd else {
            return infos;
        };
        let roots: Vec<String> = self.workspace_refs().into_iter().map(|(_, c)| c).collect();
        infos
            .into_iter()
            .filter(|t| within(cwd, &t.cwd))
            .filter(|t| workspace_id.map_or(true, |w| t.workspace_id == w))
            .filter(|t| {
                roots.is_empty()
                    || match owner_root(&t.cwd, &roots) {
                        Some(owner) => same_path(cwd, &owner),
                        None => within(cwd, &t.cwd),
                    }
            })
            .collect()
    }

    #[cfg(test)]
    pub fn kill_all(&self) {
        let ids: Vec<String> = self.lock().iter().map(|e| e.info.id.clone()).collect();
        for id in ids {
            self.kill(&id);
        }
    }
}

fn is_windows_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'))
        || path.starts_with("\\\\")
}

fn normalize(path: &str) -> String {
    crate::files::resolve(path).to_string_lossy().into_owned()
}

/// `isPathWithinRoot` from `session.ts`.
pub fn within(root: &str, candidate: &str) -> bool {
    let (root, candidate) = (normalize(root), normalize(candidate));
    candidate == root || candidate.starts_with(&format!("{}/", root.trim_end_matches('/')))
}

fn same_path(a: &str, b: &str) -> bool {
    within(a, b) && within(b, a)
}

/// `resolveTerminalOwnerRoot`: the longest workspace root containing `cwd`.
fn owner_root(cwd: &str, roots: &[String]) -> Option<String> {
    let mut owner: Option<&String> = None;
    for root in roots {
        if within(root, cwd) && owner.map_or(true, |o| root.len() > o.len()) {
            owner = Some(root);
        }
    }
    owner.cloned()
}

fn slice_lines(lines: &[String], start: Option<i64>, end: Option<i64>) -> Vec<String> {
    let len = lines.len() as i64;
    let index = |i: i64| if i < 0 { (len + i).max(0) } else { i.min(len) };
    let from = start.map(index).unwrap_or(0);
    let to = end.map(|e| (index(e) + 1).min(len)).unwrap_or(len);
    if from >= to {
        return Vec::new();
    }
    lines[from as usize..to as usize].to_vec()
}

// ---------------------------------------------------------------------------
// One connection.

/// What a connection sends its client from the terminal side.
#[derive(Debug)]
pub enum Out {
    Frame(Vec<u8>),
    Text(String),
}

/// What to do with a client message.
#[derive(Debug, PartialEq)]
pub enum Action {
    /// Answer it here.
    Reply(Value),
    /// Handled here with nothing to say (input, unsubscribe).
    Done,
    /// Not ours: Node handles it.
    Forward,
}

struct Stream {
    id: String,
    pump: tokio::task::JoinHandle<()>,
}

pub struct Attachments {
    registry: Arc<Registry>,
    out: mpsc::Sender<Out>,
    streams: HashMap<u8, Stream>,
    by_id: HashMap<String, u8>,
    /// Slots Node assigned on this connection; ours never collide with them.
    node_slots: HashSet<u8>,
    /// `subscribe_terminals_request` directories, keyed like `terminalSubscriptionKey`.
    watched: HashMap<String, (String, Option<String>)>,
    /// Node's last list per watched key, merged into our pushes.
    node_lists: HashMap<String, Vec<Value>>,
    /// list_terminals requests forwarded to Node, awaiting a merge.
    pending_lists: HashMap<String, (Option<String>, Option<String>)>,
}

fn watch_key(cwd: &str, workspace_id: Option<&str>) -> String {
    format!("{}\u{0}{}", workspace_id.unwrap_or(""), cwd)
}

fn session_message(kind: &str, payload: Value) -> Value {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } })
}

impl Attachments {
    pub fn new(registry: Arc<Registry>, out: mpsc::Sender<Out>) -> Self {
        Self {
            registry,
            out,
            streams: HashMap::new(),
            by_id: HashMap::new(),
            node_slots: HashSet::new(),
            watched: HashMap::new(),
            node_lists: HashMap::new(),
            pending_lists: HashMap::new(),
        }
    }

    pub fn owns_slot(&self, slot: u8) -> bool {
        self.streams.contains_key(&slot)
    }

    /// Ours count down from 255; Node's count up from 0.
    fn free_slot(&self) -> Option<u8> {
        (0u8..=255)
            .rev()
            .find(|s| !self.streams.contains_key(s) && !self.node_slots.contains(s))
    }

    /// `bindActiveStream` + the snapshot a fresh subscriber is sent.
    fn attach(&mut self, id: &str, session: Arc<PtySession>) -> Option<u8> {
        if let Some(&slot) = self.by_id.get(id) {
            let _ = self.out.try_send(Out::Frame(frames::encode_terminal(
                TerminalOpcode::Snapshot,
                slot,
                &session.snapshot(),
            )));
            return Some(slot);
        }
        let slot = self.free_slot()?;
        // Subscribe before snapshotting so no output falls between them.
        let mut rx = session.subscribe();
        let snapshot = frames::encode_terminal(TerminalOpcode::Snapshot, slot, &session.snapshot());
        let out = self.out.clone();
        let pump = tokio::spawn(async move {
            if out.send(Out::Frame(snapshot)).await.is_err() {
                return;
            }
            loop {
                match rx.recv().await {
                    Ok(chunk) => {
                        let frame = frames::encode_terminal(TerminalOpcode::Output, slot, &chunk);
                        if out.send(Out::Frame(frame)).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(slot, dropped = n, "terminal output lagged");
                    }
                    Err(_) => break,
                }
            }
        });
        self.streams.insert(
            slot,
            Stream {
                id: id.to_string(),
                pump,
            },
        );
        self.by_id.insert(id.to_string(), slot);
        Some(slot)
    }

    /// `detachStream`. True when the terminal was attached here.
    fn detach(&mut self, id: &str) -> bool {
        let Some(slot) = self.by_id.remove(id) else {
            return false;
        };
        if let Some(stream) = self.streams.remove(&slot) {
            stream.pump.abort();
        }
        true
    }

    /// A session message from the client. `node` is false when there is no
    /// Node daemon to forward to, so lists are answered from ours alone.
    pub fn request(&mut self, message: &Value, node: bool) -> Action {
        let str_field = |k: &str| message.get(k).and_then(Value::as_str);
        let request_id = str_field("requestId").unwrap_or_default().to_string();
        let terminal_id = str_field("terminalId").unwrap_or_default().to_string();
        let ours = || self.registry.contains(&terminal_id);
        match str_field("type").unwrap_or_default() {
            "list_terminals_request" => {
                let (cwd, ws) = (
                    str_field("cwd").map(str::to_string),
                    str_field("workspaceId").map(str::to_string),
                );
                if node {
                    self.pending_lists.insert(request_id, (cwd, ws));
                    return Action::Forward;
                }
                let terminals: Vec<Value> = self
                    .registry
                    .list(cwd.as_deref(), ws.as_deref())
                    .iter()
                    .map(|t| t.to_json(false))
                    .collect();
                let mut payload = Map::new();
                if let Some(cwd) = cwd.filter(|c| !c.is_empty()) {
                    payload.insert("cwd".into(), json!(cwd));
                }
                payload.insert("terminals".into(), json!(terminals));
                payload.insert("requestId".into(), json!(request_id));
                Action::Reply(session_message(
                    "list_terminals_response",
                    Value::Object(payload),
                ))
            }
            "subscribe_terminals_request" => {
                let Some(cwd) = str_field("cwd") else {
                    return Action::Forward;
                };
                let ws = str_field("workspaceId");
                let key = watch_key(cwd, ws);
                self.watched
                    .insert(key.clone(), (cwd.to_string(), ws.map(str::to_string)));
                if node {
                    // Node sends its snapshot; we merge ours into it on the way back.
                    Action::Forward
                } else {
                    Action::Reply(self.changed_for(&key))
                }
            }
            "unsubscribe_terminals_request" => {
                if let Some(cwd) = str_field("cwd") {
                    let key = watch_key(cwd, str_field("workspaceId"));
                    self.watched.remove(&key);
                    self.node_lists.remove(&key);
                }
                if node {
                    Action::Forward
                } else {
                    Action::Done
                }
            }
            "create_terminal_request" => self.create(message, &request_id),
            "subscribe_terminal_request" if ours() => {
                let Some(session) = self.registry.session(&terminal_id) else {
                    return Action::Forward;
                };
                if let Some(size) = message.pointer("/restore/size") {
                    let dim = |k: &str| size.get(k).and_then(Value::as_u64).map(|v| v as u16);
                    if let (Some(rows), Some(cols)) = (dim("rows"), dim("cols")) {
                        let _ = session.resize(rows, cols);
                    }
                }
                let payload = match self.attach(&terminal_id, session) {
                    Some(slot) => {
                        json!({ "terminalId": terminal_id, "slot": slot, "error": null, "requestId": request_id })
                    }
                    None => {
                        json!({ "terminalId": terminal_id, "error": "No terminal stream slots available", "requestId": request_id })
                    }
                };
                Action::Reply(session_message("subscribe_terminal_response", payload))
            }
            "unsubscribe_terminal_request" if self.by_id.contains_key(&terminal_id) => {
                self.detach(&terminal_id);
                Action::Done
            }
            "terminal_input" if ours() => {
                if let Some(session) = self.registry.session(&terminal_id) {
                    let inner = message.get("message");
                    match inner.and_then(|m| m.get("type")).and_then(Value::as_str) {
                        Some("input") => {
                            if let Some(data) =
                                inner.and_then(|m| m.get("data")).and_then(Value::as_str)
                            {
                                let _ = session.write_input(data.as_bytes());
                            }
                        }
                        Some("resize") => {
                            let dim =
                                |k: &str| inner.and_then(|m| m.get(k)).and_then(Value::as_f64);
                            if let (Some(rows), Some(cols)) = (dim("rows"), dim("cols")) {
                                let _ = session.resize(rows as u16, cols as u16);
                            }
                        }
                        // Mouse reporting is not ported; the terminal ignores it.
                        _ => {}
                    }
                }
                Action::Done
            }
            "kill_terminal_request" if ours() => {
                self.detach(&terminal_id);
                self.registry.kill(&terminal_id);
                Action::Reply(session_message(
                    "kill_terminal_response",
                    json!({ "terminalId": terminal_id, "success": true, "requestId": request_id }),
                ))
            }
            "capture_terminal_request" if ours() => {
                let line = |k: &str| message.get(k).and_then(Value::as_i64);
                let (lines, total) = self
                    .registry
                    .capture(&terminal_id, line("start"), line("end"))
                    .unwrap_or_default();
                Action::Reply(session_message(
                    "capture_terminal_response",
                    json!({ "terminalId": terminal_id, "lines": lines, "totalLines": total, "requestId": request_id }),
                ))
            }
            "terminal.rename.request" if ours() => {
                let title = str_field("title").unwrap_or_default().trim().to_string();
                let (success, error) = if title.is_empty() {
                    (false, Some("Title is required"))
                } else if title.chars().count() > 200 {
                    (false, Some("Title is too long"))
                } else if self.registry.rename(&terminal_id, &title).is_some() {
                    (true, None)
                } else {
                    (false, Some("Terminal not found"))
                };
                Action::Reply(session_message(
                    "terminal.rename.response",
                    json!({ "requestId": request_id, "success": success, "error": error }),
                ))
            }
            _ => Action::Forward,
        }
    }

    fn create(&mut self, message: &Value, request_id: &str) -> Action {
        let str_field = |k: &str| message.get(k).and_then(Value::as_str);
        // Provider sign-in terminals need Node's provider accounts.
        if message.get("providerAccountId").is_some() {
            return Action::Forward;
        }
        let fail = |error: String| {
            Action::Reply(session_message(
                "create_terminal_response",
                json!({ "terminal": null, "error": error, "requestId": request_id }),
            ))
        };
        if let Some(agent) = str_field("agentId") {
            return fail(format!(
                "Agent-backed terminals are no longer supported for agent {agent}"
            ));
        }
        let cwd = str_field("cwd").unwrap_or_default();
        let workspace_id = match str_field("workspaceId") {
            Some(id) => id.to_string(),
            None => match self.registry.resolve_workspace_id(cwd) {
                Some(id) => id,
                None => return fail("workspaceId is required".into()),
            },
        };
        let args: Vec<String> = message
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let launch =
            resolve_launch_for_host(str_field("command"), &args, str_field("startCommand"));
        let dim = |k: &str, d: u16| {
            message
                .pointer(&format!("/size/{k}"))
                .and_then(Value::as_u64)
                .map_or(d, |v| v as u16)
        };
        match self.registry.create(Create {
            cwd,
            workspace_id: &workspace_id,
            name: str_field("name"),
            launch: &launch,
            rows: dim("rows", 24),
            cols: dim("cols", 80),
        }) {
            Ok(info) => Action::Reply(session_message(
                "create_terminal_response",
                json!({ "terminal": info.to_json(true), "error": null, "requestId": request_id }),
            )),
            Err(error) => fail(error.to_string()),
        }
    }

    /// A binary terminal frame from the client. False when the slot is not ours.
    pub fn frame(&mut self, opcode: TerminalOpcode, slot: u8, payload: &[u8]) -> bool {
        let Some(stream) = self.streams.get(&slot) else {
            return false;
        };
        let Some(session) = self.registry.session(&stream.id) else {
            let id = stream.id.clone();
            self.detach(&id);
            let _ = self.out.try_send(Out::Text(exit_message(&id)));
            return true;
        };
        match opcode {
            TerminalOpcode::Input => {
                if !payload.is_empty() {
                    if let Err(err) = session.write_input(payload) {
                        tracing::warn!(slot, error = %err, "terminal input failed");
                    }
                }
            }
            TerminalOpcode::Resize => match serde_json::from_slice::<ResizePayload>(payload) {
                Ok(size) => {
                    if let Err(err) = session.resize(size.rows, size.cols) {
                        tracing::warn!(slot, error = %err, "terminal resize failed");
                    }
                }
                Err(err) => tracing::warn!(slot, error = %err, "undecodable resize payload"),
            },
            TerminalOpcode::Snapshot | TerminalOpcode::Restore => {
                let frame =
                    frames::encode_terminal(TerminalOpcode::Snapshot, slot, &session.snapshot());
                let _ = self.out.try_send(Out::Frame(frame));
            }
            TerminalOpcode::Output => {}
        }
        true
    }

    /// Our list for a watched key merged after Node's last one, as `terminals_changed`.
    fn changed_for(&self, key: &str) -> Value {
        let (cwd, ws) = &self.watched[key];
        let mut terminals = self.node_lists.get(key).cloned().unwrap_or_default();
        terminals.extend(
            self.registry
                .list(Some(cwd), ws.as_deref())
                .iter()
                .map(|t| t.to_json(false)),
        );
        session_message(
            "terminals_changed",
            json!({ "cwd": cwd, "terminals": terminals }),
        )
    }

    /// A registry change: what to tell this client.
    pub fn on_change(&mut self, change: &Change) -> Vec<String> {
        match change {
            Change::Exited { id } => {
                if self.detach(id) {
                    vec![exit_message(id)]
                } else {
                    Vec::new()
                }
            }
            Change::Listed { cwd } => {
                let keys: Vec<String> = self
                    .watched
                    .iter()
                    .filter(|(_, (root, _))| within(root, cwd))
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.iter()
                    .map(|k| self.changed_for(k).to_string())
                    .collect()
            }
        }
    }

    /// A text frame from Node on its way to the client. Returns a replacement
    /// when ours must be merged in; None to pass it through unchanged.
    pub fn merge_from_node(&mut self, text: &str) -> Option<String> {
        if !(text.contains("list_terminals_response")
            || text.contains("terminals_changed")
            || text.contains("subscribe_terminal_response"))
        {
            return None;
        }
        let mut value: Value = serde_json::from_str(text).ok()?;
        let message = value.get_mut("message")?;
        let kind = message.get("type")?.as_str()?.to_string();
        let payload = message.get_mut("payload")?;
        match kind.as_str() {
            "subscribe_terminal_response" => {
                if let Some(slot) = payload.get("slot").and_then(Value::as_u64) {
                    self.node_slots.insert(slot as u8);
                }
                None
            }
            "list_terminals_response" => {
                let request_id = payload.get("requestId")?.as_str()?.to_string();
                let (cwd, ws) = self.pending_lists.remove(&request_id)?;
                let ours = self.registry.list(cwd.as_deref(), ws.as_deref());
                payload
                    .get_mut("terminals")?
                    .as_array_mut()?
                    .extend(ours.iter().map(|t| t.to_json(false)));
                Some(value.to_string())
            }
            "terminals_changed" => {
                let cwd = payload.get("cwd")?.as_str()?.to_string();
                let list = payload.get("terminals")?.as_array()?.clone();
                // Node keys its subscriptions the same way; find the matching one(s).
                let keys: Vec<String> = self
                    .watched
                    .iter()
                    .filter(|(_, (c, _))| *c == cwd)
                    .map(|(k, _)| k.clone())
                    .collect();
                let key = keys.first()?;
                for k in &keys {
                    self.node_lists.insert(k.clone(), list.clone());
                }
                Some(self.changed_for(key).to_string())
            }
            _ => None,
        }
    }
}

fn exit_message(id: &str) -> String {
    session_message("terminal_stream_exit", json!({ "terminalId": id })).to_string()
}

impl Drop for Attachments {
    fn drop(&mut self) {
        // Detach only: terminals outlive the connection.
        for (_, stream) in self.streams.drain() {
            stream.pump.abort();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn shell() -> Launch {
        resolve_launch_for_host(None, &[], None)
    }

    fn unix_host<'a>(find: &'a dyn Fn(&str) -> Option<String>) -> HostShell<'a> {
        HostShell {
            windows: false,
            shell: Some("/bin/zsh".into()),
            comspec: None,
            find_executable: find,
        }
    }

    fn windows_host<'a>(find: &'a dyn Fn(&str) -> Option<String>) -> HostShell<'a> {
        HostShell {
            windows: true,
            shell: None,
            comspec: Some(r"C:\Windows\cmd.exe".into()),
            find_executable: find,
        }
    }

    #[test]
    fn explicit_command_and_args_are_honoured() {
        let none = |_: &str| None;
        let launch = resolve_launch(
            Some("htop"),
            &["-d".into(), "5".into()],
            Some("ignored"),
            &unix_host(&none),
        );
        assert_eq!(
            launch,
            Launch {
                command: "htop".into(),
                args: vec!["-d".into(), "5".into()]
            }
        );
    }

    #[test]
    fn no_command_opens_the_plain_host_shell() {
        let none = |_: &str| None;
        assert_eq!(
            resolve_launch(None, &[], Some("  "), &unix_host(&none)),
            Launch {
                command: "/bin/zsh".into(),
                args: vec![]
            }
        );
        assert_eq!(
            resolve_launch(None, &[], None, &windows_host(&none)).command,
            r"C:\Windows\cmd.exe"
        );
    }

    #[test]
    fn unix_start_command_runs_in_shell_then_execs_it() {
        let none = |_: &str| None;
        let launch = resolve_launch(None, &[], Some("npm run dev &"), &unix_host(&none));
        assert_eq!(launch.command, "/bin/zsh");
        assert_eq!(
            launch.args,
            vec![
                "-c".to_string(),
                "npm run dev &\nexec '/bin/zsh'".to_string()
            ]
        );
    }

    #[test]
    fn windows_start_command_prefers_powershell_then_cmd() {
        let pwsh = |name: &str| (name == "pwsh").then(|| r"C:\pwsh.exe".to_string());
        let launch = resolve_launch(None, &[], Some("npm run dev"), &windows_host(&pwsh));
        assert_eq!(launch.command, r"C:\pwsh.exe");
        assert_eq!(
            launch.args,
            ["-NoLogo", "-NoExit", "-Command", "npm run dev"]
        );

        let legacy = |name: &str| (name == "powershell").then(|| r"C:\powershell.exe".to_string());
        assert_eq!(
            resolve_launch(None, &[], Some("x"), &windows_host(&legacy)).command,
            r"C:\powershell.exe"
        );

        let none = |_: &str| None;
        let launch = resolve_launch(None, &[], Some("npm run dev"), &windows_host(&none));
        assert_eq!(launch.command, r"C:\Windows\cmd.exe");
        assert_eq!(launch.args, ["/K", "npm run dev"]);
    }

    fn registry() -> Arc<Registry> {
        Registry::new(None)
    }

    fn create(registry: &Arc<Registry>, cwd: &str) -> Info {
        registry
            .create(Create {
                cwd,
                workspace_id: "w1",
                name: None,
                launch: &shell(),
                rows: 24,
                cols: 80,
            })
            .unwrap()
    }

    async fn wait_text(rx: &mut mpsc::Receiver<Out>, slot: u8, needle: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Out::Frame(frame))) =
                tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            {
                if frame[1] == slot {
                    seen.extend_from_slice(&frame[2..]);
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return true;
                    }
                }
            }
        }
        false
    }

    fn reply(action: Action) -> Value {
        match action {
            Action::Reply(v) => v["message"]["payload"].clone(),
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn names_terminals_per_cwd_like_the_manager() {
        let r = registry();
        assert_eq!(create(&r, "/tmp").name, "Terminal 1");
        assert_eq!(create(&r, "/tmp").name, "Terminal 2");
        assert_eq!(create(&r, "/").name, "Terminal 1");
        assert!(r
            .create(Create {
                cwd: "rel",
                workspace_id: "w",
                name: None,
                launch: &shell(),
                rows: 24,
                cols: 80
            })
            .is_err());
        r.kill_all();
    }

    #[tokio::test]
    async fn two_clients_stream_the_same_terminal_and_it_survives_a_disconnect() {
        let r = registry();
        let info = create(&r, "/tmp");
        let (tx_a, mut rx_a) = mpsc::channel(256);
        let (tx_b, mut rx_b) = mpsc::channel(256);
        let mut a = Attachments::new(r.clone(), tx_a);
        let mut b = Attachments::new(r.clone(), tx_b);
        let sub =
            json!({"type":"subscribe_terminal_request","terminalId": info.id,"requestId":"s"});
        let slot_a = reply(a.request(&sub, true))["slot"].as_u64().unwrap() as u8;
        let slot_b = reply(b.request(&sub, true))["slot"].as_u64().unwrap() as u8;
        assert_eq!(slot_a, 255, "native slots count down from 255");

        assert!(a.frame(TerminalOpcode::Input, slot_a, b"echo SHARED_OUT\n"));
        assert!(wait_text(&mut rx_a, slot_a, "SHARED_OUT").await);
        assert!(wait_text(&mut rx_b, slot_b, "SHARED_OUT").await);

        // Client A goes away; the terminal and client B carry on.
        drop(a);
        assert!(r.contains(&info.id));
        assert!(b.frame(TerminalOpcode::Input, slot_b, b"echo AFTER_DROP\n"));
        assert!(wait_text(&mut rx_b, slot_b, "AFTER_DROP").await);

        // A reconnecting client can attach again and gets a snapshot first.
        let (tx_c, mut rx_c) = mpsc::channel(256);
        let mut c = Attachments::new(r.clone(), tx_c);
        let slot_c = reply(c.request(&sub, true))["slot"].as_u64().unwrap() as u8;
        let Some(Out::Frame(first)) = rx_c.recv().await else {
            panic!()
        };
        assert_eq!(
            (first[0], first[1]),
            (TerminalOpcode::Snapshot as u8, slot_c)
        );
        r.kill_all();
    }

    #[tokio::test]
    async fn exit_detaches_streams_and_notifies_watchers() {
        let r = registry();
        let mut changes = r.changes();
        let info = create(&r, "/tmp");
        assert_eq!(
            changes.recv().await.unwrap(),
            Change::Listed { cwd: "/tmp".into() }
        );
        let (tx, mut rx) = mpsc::channel(256);
        let mut a = Attachments::new(r.clone(), tx);
        let sub =
            json!({"type":"subscribe_terminal_request","terminalId": info.id,"requestId":"s"});
        let slot = reply(a.request(&sub, false))["slot"].as_u64().unwrap() as u8;
        a.request(
            &json!({"type":"subscribe_terminals_request","cwd":"/"}),
            false,
        );
        assert!(a.frame(TerminalOpcode::Input, slot, b"exit\n"));

        let exited = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let change = changes.recv().await.unwrap();
                let texts = a.on_change(&change);
                if matches!(change, Change::Exited { .. }) {
                    return texts;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(exited, vec![exit_message(&info.id)]);
        assert!(!r.contains(&info.id));
        assert!(!a.owns_slot(slot));
        let listed = a.on_change(&changes.recv().await.unwrap());
        let pushed: Value = serde_json::from_str(&listed[0]).unwrap();
        assert_eq!(pushed["message"]["type"], "terminals_changed");
        assert_eq!(pushed["message"]["payload"]["terminals"], json!([]));
        drop(rx.try_recv());
    }

    #[tokio::test]
    async fn requests_for_node_ids_are_forwarded() {
        let r = registry();
        let (tx, _rx) = mpsc::channel(16);
        let mut a = Attachments::new(r, tx);
        for kind in [
            "subscribe_terminal_request",
            "kill_terminal_request",
            "capture_terminal_request",
            "terminal.rename.request",
            "terminal_input",
            "unsubscribe_terminal_request",
        ] {
            let m = json!({"type": kind, "terminalId": "node-1", "requestId": "r", "title": "x"});
            assert_eq!(a.request(&m, true), Action::Forward, "{kind}");
        }
        let account = json!({"type":"create_terminal_request","cwd":"/tmp","providerAccountId":"acc","requestId":"r"});
        assert_eq!(a.request(&account, true), Action::Forward);
        assert!(
            !a.frame(TerminalOpcode::Input, 3, b"x"),
            "unknown slots go upstream"
        );
    }

    #[tokio::test]
    async fn create_matches_the_ts_controller() {
        let r = registry();
        let (tx, _rx) = mpsc::channel(16);
        let mut a = Attachments::new(r.clone(), tx);
        let p = reply(a.request(
            &json!({"type":"create_terminal_request","cwd":"/tmp","agentId":"ag","requestId":"r"}),
            true,
        ));
        assert_eq!(
            p["error"],
            "Agent-backed terminals are no longer supported for agent ag"
        );
        let p = reply(a.request(
            &json!({"type":"create_terminal_request","cwd":"/tmp","requestId":"r"}),
            true,
        ));
        assert_eq!(p["error"], "workspaceId is required");
        let p = reply(a.request(
            &json!({"type":"create_terminal_request","cwd":"/tmp","workspaceId":"w9","name":"dev","requestId":"r"}),
            true,
        ));
        assert_eq!(p["error"], Value::Null);
        let t = &p["terminal"];
        assert_eq!(
            t.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["id", "name", "cwd", "workspaceId", "activity"]
        );
        assert_eq!(
            (
                t["name"].as_str(),
                t["cwd"].as_str(),
                t["workspaceId"].as_str()
            ),
            (Some("dev"), Some("/tmp"), Some("w9"))
        );
        let id = t["id"].as_str().unwrap().to_string();

        let p = reply(a.request(&json!({"type":"terminal.rename.request","terminalId": id,"title":"  ","requestId":"r"}), true));
        assert_eq!(
            (p["success"].as_bool(), p["error"].as_str()),
            (Some(false), Some("Title is required"))
        );
        let p = reply(a.request(&json!({"type":"terminal.rename.request","terminalId": id,"title":"Logs","requestId":"r"}), true));
        assert_eq!(p["success"], true);
        assert_eq!(r.list(None, None)[0].title.as_deref(), Some("Logs"));

        let p = reply(a.request(
            &json!({"type":"kill_terminal_request","terminalId": id,"requestId":"r"}),
            true,
        ));
        assert_eq!(p["success"], true);
        assert!(!r.contains(&id));
    }

    #[tokio::test]
    async fn lists_merge_node_terminals_with_ours() {
        let r = registry();
        let ours = create(&r, "/tmp");
        let (tx, _rx) = mpsc::channel(16);
        let mut a = Attachments::new(r.clone(), tx);
        let list = json!({"type":"list_terminals_request","cwd":"/tmp","requestId":"L1"});
        assert_eq!(a.request(&list, true), Action::Forward);
        let node = json!({"type":"session","message":{"type":"list_terminals_response","payload":{
            "cwd":"/tmp","terminals":[{"id":"node-1","name":"Terminal 1","workspaceId":"w1","activity":null}],"requestId":"L1"}}});
        let merged: Value =
            serde_json::from_str(&a.merge_from_node(&node.to_string()).unwrap()).unwrap();
        let ids: Vec<&str> = merged["message"]["payload"]["terminals"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["node-1", ours.id.as_str()]);
        // Unrelated replies and a second copy pass through untouched.
        assert!(a.merge_from_node(&node.to_string()).is_none());

        // Without Node, lists come from the registry alone.
        let p = reply(a.request(&list, false));
        assert_eq!(p["terminals"].as_array().unwrap().len(), 1);
        assert_eq!(p["cwd"], "/tmp");

        // Node's pushes carry ours too.
        a.request(
            &json!({"type":"subscribe_terminals_request","cwd":"/tmp"}),
            true,
        );
        let push = json!({"type":"session","message":{"type":"terminals_changed","payload":{"cwd":"/tmp","terminals":[]}}});
        let merged: Value =
            serde_json::from_str(&a.merge_from_node(&push.to_string()).unwrap()).unwrap();
        assert_eq!(
            merged["message"]["payload"]["terminals"][0]["id"],
            ours.id.as_str()
        );

        // Slots Node hands out are never reused for ours.
        let sub = json!({"type":"session","message":{"type":"subscribe_terminal_response","payload":{
            "terminalId":"node-1","slot":255,"error":null,"requestId":"s"}}});
        assert!(a.merge_from_node(&sub.to_string()).is_none());
        let p = reply(a.request(
            &json!({"type":"subscribe_terminal_request","terminalId": ours.id,"requestId":"s2"}),
            true,
        ));
        assert_eq!(p["slot"], 254);
        r.kill_all();
    }

    #[test]
    fn capture_slices_like_the_ts_handler() {
        let lines: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(slice_lines(&lines, None, None), lines);
        assert_eq!(slice_lines(&lines, Some(1), Some(2)), ["b", "c"]);
        assert_eq!(slice_lines(&lines, Some(-2), None), ["c", "d"]);
        assert_eq!(slice_lines(&lines, Some(3), Some(1)), Vec::<String>::new());
    }

    #[test]
    fn workspace_root_matching() {
        assert!(within("/a/b", "/a/b/c"));
        assert!(within("/a/b/", "/a/b"));
        assert!(!within("/a/b", "/a/bc"));
        let roots = vec!["/a".to_string(), "/a/b".to_string()];
        assert_eq!(owner_root("/a/b/c", &roots).as_deref(), Some("/a/b"));
        assert_eq!(owner_root("/z", &roots), None);
    }
}
