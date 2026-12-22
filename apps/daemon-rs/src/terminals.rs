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
use crate::term_state::StateOptions;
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
    #[serde(default)]
    intent: Option<String>,
}

/// What a terminal runs: the program and its argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// What was asked for, when `command` had to become something else to run it.
    pub shown: Option<String>,
}

impl Launch {
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            command: command.into(),
            args,
            env: Vec::new(),
            shown: None,
        }
    }
}

/// Holds the command line of a batch script for cmd.exe (see [`resolve_command`]).
const BATCH_LINE_ENV: &str = "FROGG_TERMINAL_COMMAND_LINE";

/// `resolveTerminalSpawnCommand`: Windows starts neither a name without its extension nor
/// a `.cmd` or `.bat`, as npm installs its commands. An unknown command stays as it is, so
/// the terminal shows the error.
fn resolve_command(command: &str, args: &[String], host: &HostShell<'_>) -> Launch {
    let unchanged = Launch::new(command, args.to_vec());
    let Some(path) = host
        .windows
        .then(|| (host.find_executable)(command))
        .flatten()
    else {
        return unchanged;
    };
    let shown = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    let mut launch = if crate::command::is_batch(std::path::Path::new(&path)) {
        // The pty quotes each argument its own way, which cmd.exe misreads. It leaves a
        // plain word alone, so cmd.exe gets one that expands to the finished line.
        let word = format!("%{BATCH_LINE_ENV}%");
        let mut launch = Launch::new(
            host.default_shell(),
            ["/d", "/s", "/c", &word].map(String::from).to_vec(),
        );
        let line = crate::command::batch_line(&path, args);
        launch.env.push((BATCH_LINE_ENV.into(), line));
        launch
    } else {
        Launch::new(path, args.to_vec())
    };
    launch.shown = Some(shown);
    launch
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
        return resolve_command(command, args, host);
    }
    let Some(start) = start_command.map(str::trim).filter(|s| !s.is_empty()) else {
        return Launch::new(host.default_shell(), Vec::new());
    };
    if host.windows {
        for candidate in ["pwsh", "powershell"] {
            if let Some(path) = (host.find_executable)(candidate) {
                return Launch::new(
                    path,
                    vec![
                        "-NoLogo".into(),
                        "-NoExit".into(),
                        "-Command".into(),
                        start.to_string(),
                    ],
                );
            }
        }
        return Launch::new(host.default_shell(), vec!["/K".into(), start.to_string()]);
    }
    let shell = host.default_shell();
    // A newline rather than `;` so a trailing `&` or `# comment` cannot swallow the exec.
    let script = format!("{start}\nexec {}", quote_posix_word(&shell));
    Launch::new(shell, vec!["-c".into(), script])
}

/// [`resolve_launch`] against the running host.
pub fn resolve_launch_for_host(
    command: Option<&str>,
    args: &[String],
    start_command: Option<&str>,
) -> Launch {
    let find = |name: &str| crate::command::find(name).map(|p| p.to_string_lossy().into_owned());
    let host = HostShell {
        windows: cfg!(windows),
        shell: std::env::var("SHELL").ok().filter(|s| !s.is_empty()),
        comspec: std::env::var("ComSpec")
            .or_else(|_| std::env::var("COMSPEC"))
            .ok(),
        find_executable: &find,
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
    /// What an agent in the terminal last reported (`TerminalActivity`).
    pub activity: Activity,
}

/// `TerminalActivityState` as reported to `/api/terminal-activity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    Idle,
    Working,
    Attention,
}

impl ActivityState {
    /// `TERMINAL_ACTIVITY_STATE_MAP`: the hook's wire words.
    pub fn from_report(state: &str) -> Option<Self> {
        match state {
            "running" => Some(Self::Working),
            "idle" => Some(Self::Idle),
            "needs-input" => Some(Self::Attention),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Attention => "attention",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionReason {
    Finished,
    NeedsInput,
}

impl AttentionReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::NeedsInput => "needs_input",
        }
    }

    /// `terminalAttentionTitle`.
    pub fn title(self) -> &'static str {
        match self {
            Self::NeedsInput => "Terminal needs input",
            Self::Finished => "Terminal finished",
        }
    }
}

/// `TerminalActivityTracker`'s snapshot. No state is not idle: a plain shell has no dot.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Activity {
    pub state: Option<ActivityState>,
    pub reason: Option<AttentionReason>,
    pub changed_at: i64,
}

impl Activity {
    /// `TerminalActivityTracker.set`; true when it changed.
    pub fn set(&mut self, state: ActivityState) -> bool {
        if state == ActivityState::Idle && self.state == Some(ActivityState::Working) {
            return self.update(Some(ActivityState::Idle), Some(AttentionReason::Finished));
        }
        if state == ActivityState::Idle && self.reason == Some(AttentionReason::Finished) {
            return false;
        }
        if state == ActivityState::Attention {
            return self.update(Some(ActivityState::Idle), Some(AttentionReason::NeedsInput));
        }
        self.update(Some(state), None)
    }

    /// `clearAttention`.
    pub fn clear_attention(&mut self) -> bool {
        self.reason.is_some() && self.update(Some(ActivityState::Idle), None)
    }

    /// Ctrl-C or Escape stops a working agent's dot.
    pub fn interrupt(&mut self) -> bool {
        self.state == Some(ActivityState::Working) && self.update(None, None)
    }

    fn update(&mut self, state: Option<ActivityState>, reason: Option<AttentionReason>) -> bool {
        if self.state == state && self.reason == reason {
            return false;
        }
        self.state = state;
        self.reason = reason;
        self.changed_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        true
    }

    /// `toTerminalActivity`.
    pub fn to_json(&self) -> Value {
        let Some(state) = self.state else {
            return Value::Null;
        };
        let mut out = Map::new();
        out.insert("state".into(), json!(state.as_str()));
        if let Some(reason) = self.reason {
            out.insert("attentionReason".into(), json!(reason.as_str()));
        }
        out.insert("changedAt".into(), json!(self.changed_at));
        Value::Object(out)
    }
}

/// A terminal now needs the user (`subscribeTerminalActivity` → attention).
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalAttention {
    pub terminal_id: String,
    pub cwd: String,
    pub workspace_id: String,
    pub name: String,
    pub reason: AttentionReason,
}

/// Input that interrupts an agent (`isTerminalActivityInterruptInput`).
fn is_interrupt_input(data: &[u8]) -> bool {
    data == b"\x03" || data == b"\x1b"
}

/// `TERM_PROGRAM`, the terminal's identity and the activity hook's address
/// (`createTerminal` activityEnv + `buildTerminalEnvironment`).
fn activity_env(id: &str, token: &str, url: Option<&str>) -> Vec<(String, String)> {
    let mut env = vec![
        ("TERM_PROGRAM".to_string(), "kitty".to_string()),
        ("FROGG_TERMINAL_ID".to_string(), id.to_string()),
        ("FROGG_ACTIVITY_TOKEN".to_string(), token.to_string()),
    ];
    if let Some(url) = url {
        env.push(("FROGG_TERMINAL_ACTIVITY_URL".to_string(), url.to_string()));
    }
    env
}

/// `prependFroggCliToPath` and `injectFroggHookCli`: `frogg` typed in a terminal is this
/// install's, and so is what agent hooks report through. `set` is what the terminal gets
/// already, which may have a PATH of its own.
fn cli_env(cli: Option<PathBuf>, set: &[(String, String)]) -> Vec<(String, String)> {
    let Some((cli, dir)) = cli.as_ref().and_then(|c| Some((c, c.parent()?))) else {
        return Vec::new();
    };
    let own = set.iter().rfind(|(k, _)| {
        // Windows keeps one variable whatever its case, and usually calls it Path.
        k == "PATH" || (cfg!(windows) && k.eq_ignore_ascii_case("PATH"))
    });
    let current = own
        .map(|(_, v)| std::ffi::OsString::from(v))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let rest = std::env::split_paths(&current).filter(|p| !p.as_os_str().is_empty() && p != dir);
    let path = std::env::join_paths(std::iter::once(dir.to_path_buf()).chain(rest));
    let mut env = vec![("FROGG_HOOK_CLI".to_string(), cli.display().to_string())];
    if let Some(path) = path.ok().and_then(|p| p.into_string().ok()) {
        env.push((own.map_or("PATH", |(k, _)| k).to_string(), path));
    }
    env
}

/// zsh shell integration (`prepareZshShellIntegrationRuntimeDir`): command
/// marks (OSC 633) and titles, then the user's own ZDOTDIR.
fn zsh_env(home: Option<&std::path::Path>, command: &str) -> Vec<(String, String)> {
    let is_zsh = std::path::Path::new(command)
        .file_name()
        .is_some_and(|n| n == "zsh");
    let Some(home) = home.filter(|_| is_zsh && cfg!(unix)) else {
        return Vec::new();
    };
    let dir = home.join("runtime").join("zsh-shell-integration");
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
        std::fs::write(dir.join(".zshenv"), ZSH_ENV)?;
        std::fs::write(dir.join("frogg-integration.zsh"), ZSH_INTEGRATION)
    };
    if let Err(err) = write() {
        tracing::warn!(error = %err, "zsh shell integration unavailable");
        return Vec::new();
    }
    vec![
        (
            "FROGG_ZSH_ZDOTDIR".to_string(),
            std::env::var("ZDOTDIR").unwrap_or_default(),
        ),
        ("ZDOTDIR".to_string(), dir.display().to_string()),
    ]
}

/// Node's `shell-integration/zsh` files (drift-tested against them).
const ZSH_ENV: &str = r#"typeset -g FROGG_SHELL_INTEGRATION_DIR="${${(%):-%N}:A:h}"

if [[ -n "${FROGG_ZSH_ZDOTDIR-}" ]]; then
  export ZDOTDIR="${FROGG_ZSH_ZDOTDIR}"
else
  unset ZDOTDIR
fi

if [[ -n "${ZDOTDIR-}" ]]; then
  if [[ -f "${ZDOTDIR}/.zshenv" ]]; then
    source "${ZDOTDIR}/.zshenv"
  fi
elif [[ -f "${HOME}/.zshenv" ]]; then
  source "${HOME}/.zshenv"
fi

source "${FROGG_SHELL_INTEGRATION_DIR}/frogg-integration.zsh"
"#;
const ZSH_INTEGRATION: &str = r#"if [[ -n "${_FROGG_ZSH_INTEGRATION_LOADED-}" ]]; then
  return
fi
typeset -g _FROGG_ZSH_INTEGRATION_LOADED=1

autoload -Uz add-zsh-hook

typeset -g _FROGG_ZSH_COMMAND_ACTIVE=0

function _frogg_osc633() {
  printf '\e]633;%s\a' "$1"
}

function _frogg_precmd() {
  local command_status=$?
  if [[ "$_FROGG_ZSH_COMMAND_ACTIVE" == "1" ]]; then
    _frogg_osc633 "D;${command_status}"
    _FROGG_ZSH_COMMAND_ACTIVE=0
  fi
  printf '\e]2;%s\a' "${PWD/#$HOME/~}"
  _frogg_osc633 "A"
}

function _frogg_preexec() {
  _FROGG_ZSH_COMMAND_ACTIVE=1
  _frogg_osc633 "B"
  _frogg_osc633 "C"
  printf '\e]2;%s\a' "$1"
}

add-zsh-hook precmd _frogg_precmd
add-zsh-hook preexec _frogg_preexec
"#;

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
        out.insert("activity".into(), self.activity.to_json());
        Value::Object(out)
    }
}

struct Entry {
    info: Info,
    session: Arc<PtySession>,
    /// A rename fixes the title; program titles no longer replace it.
    manual_title: bool,
    /// The connection whose resizes win (`terminal-size-ownership.ts`).
    size_owner: Option<u64>,
    /// Authenticates `/api/terminal-activity` reports from inside the terminal.
    activity_token: String,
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
    /// The client named the command, so it titles the terminal until the
    /// program sets its own (`humanizeProcessTitle`).
    pub explicit_command: bool,
    pub rows: u16,
    pub cols: u16,
}

/// `resize` intent: a claim takes ownership, an update only applies for the owner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeIntent {
    Claim,
    Update,
}

impl SizeIntent {
    fn parse(value: Option<&Value>) -> Self {
        match value.and_then(Value::as_str) {
            Some("update") => Self::Update,
            // COMPAT(terminalSizeOwnership): no intent means claim.
            _ => Self::Claim,
        }
    }
}

/// Every native terminal in the daemon.
pub struct Registry {
    entries: Mutex<Vec<Entry>>,
    changes: broadcast::Sender<Change>,
    /// `$FROGG_HOME`, for the live workspace registry (owner resolution).
    home: Option<PathBuf>,
    archive_sweep: std::sync::Once,
    attention: broadcast::Sender<TerminalAttention>,
    /// Workspaces whose terminal activity changed.
    activity: broadcast::Sender<String>,
    /// `/api/terminal-activity` on this daemon, once it listens.
    activity_url: Mutex<Option<String>>,
}

/// The workspace of a sign-in terminal opened outside any project.
const PROVIDER_LOGIN_WORKSPACE_ID: &str = "provider-login";
const EXIT_POLL: Duration = Duration::from_millis(200);
/// `TERMINAL_TITLE_DEBOUNCE_MS`.
const TITLE_DEBOUNCE: Duration = Duration::from_millis(150);
/// How often terminals of archived workspaces are looked for.
const ARCHIVE_SWEEP: Duration = Duration::from_secs(1);

impl Registry {
    pub fn new(home: Option<PathBuf>) -> Arc<Self> {
        let (changes, _) = broadcast::channel(256);
        let (attention, _) = broadcast::channel(64);
        Arc::new(Self {
            entries: Mutex::new(Vec::new()),
            changes,
            home,
            archive_sweep: std::sync::Once::new(),
            attention,
            activity: broadcast::channel(256).0,
            activity_url: Mutex::new(None),
        })
    }

    /// Whether this shell says by itself how each command ended.
    pub fn reports_commands(&self, shell: &str) -> bool {
        !zsh_env(self.home.as_deref(), shell).is_empty()
    }

    /// Terminals that now need the user.
    pub fn attention(&self) -> broadcast::Receiver<TerminalAttention> {
        self.attention.subscribe()
    }

    /// The workspace of each terminal whose activity changed, or that closed with one.
    pub fn activity_changes(&self) -> broadcast::Receiver<String> {
        self.activity.subscribe()
    }

    #[cfg(test)]
    pub fn set_activity(&self, id: &str, state: ActivityState) {
        self.update_activity(id, |a| a.set(state));
    }

    /// `getTerminalActivityUrl`: where terminals report activity from now on.
    pub fn set_activity_url(&self, url: Option<String>) {
        *self.activity_url.lock().unwrap_or_else(|e| e.into_inner()) = url;
    }

    /// `/api/terminal-activity`: None when the id is not ours, Some(false) on a bad token.
    pub fn report_activity(&self, id: &str, token: &str, state: ActivityState) -> Option<bool> {
        let mut entries = self.lock();
        let entry = entries.iter_mut().find(|e| e.info.id == id)?;
        if entry.activity_token != token {
            return Some(false);
        }
        drop(entries);
        self.update_activity(id, |a| a.set(state));
        Some(true)
    }

    /// `clearTerminalAttention` (the client focused it).
    pub fn clear_attention(&self, id: &str) -> bool {
        self.update_activity(id, Activity::clear_attention)
    }

    /// Input typed into a terminal; Ctrl-C or Escape interrupts its agent.
    pub fn on_input(&self, id: &str, data: &[u8]) {
        if is_interrupt_input(data) {
            self.update_activity(id, Activity::interrupt);
        }
    }

    fn update_activity(&self, id: &str, apply: impl FnOnce(&mut Activity) -> bool) -> bool {
        let (cwd, workspace, attention) = {
            let mut entries = self.lock();
            let Some(entry) = entries.iter_mut().find(|e| e.info.id == id) else {
                return false;
            };
            if !apply(&mut entry.info.activity) {
                return false;
            }
            let attention = entry.info.activity.reason.map(|reason| TerminalAttention {
                terminal_id: entry.info.id.clone(),
                cwd: entry.info.cwd.clone(),
                workspace_id: entry.info.workspace_id.clone(),
                name: entry.info.name.clone(),
                reason,
            });
            (
                entry.info.cwd.clone(),
                entry.info.workspace_id.clone(),
                attention,
            )
        };
        self.notify(Change::Listed { cwd });
        let _ = self.activity.send(workspace);
        if let Some(attention) = attention {
            let _ = self.attention.send(attention);
        }
        true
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

    pub fn title(&self, id: &str) -> Option<String> {
        self.lock()
            .iter()
            .find(|e| e.info.id == id)
            .and_then(|e| e.info.title.clone())
    }

    /// The sign-in launch for a provider account on this host.
    fn account_launch(&self, id: &str) -> Option<crate::agents::provider_rpc::AccountLaunch> {
        let user_home = PathBuf::from(crate::agents::user_home());
        crate::agents::provider_rpc::account_launch(self.home.as_deref()?, &user_home, id)
    }

    /// `createTerminal`: spawns the PTY and watches for its exit and titles.
    pub fn create(self: &Arc<Self>, spec: Create<'_>) -> anyhow::Result<Info> {
        self.create_with_env(spec, &[])
    }

    /// [`Registry::create`] with extra environment on top (a workspace service's ports).
    pub fn create_with_env(
        self: &Arc<Self>,
        spec: Create<'_>,
        extra_env: &[(String, String)],
    ) -> anyhow::Result<Info> {
        if !spec.cwd.starts_with('/') && !is_windows_absolute(spec.cwd) {
            anyhow::bail!("cwd must be absolute path");
        }
        // Without this the shell would start in the home folder instead.
        match std::fs::metadata(spec.cwd) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => anyhow::bail!("Not a folder: {}", spec.cwd),
            Err(error) => anyhow::bail!("Cannot open the folder {}: {error}", spec.cwd),
        }
        // Node's registerCwdEnv: terminals in a set-up worktree see its runtime env.
        let mut env = crate::workspaces::runtime_env::for_cwd(spec.cwd);
        env.push((
            "FROGG_WORKSPACE_ID".to_string(),
            spec.workspace_id.to_string(),
        ));
        let id = uuid::Uuid::new_v4().to_string();
        let activity_token = uuid::Uuid::new_v4().simple().to_string();
        let url = self
            .activity_url
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        env.extend(activity_env(&id, &activity_token, url.as_deref()));
        env.extend(zsh_env(self.home.as_deref(), &spec.launch.command));
        env.extend(extra_env.iter().cloned());
        env.extend(spec.launch.env.iter().cloned());
        env.extend(cli_env(crate::command::own_cli(), &env));
        let session = PtySession::spawn(Spawn {
            command: &spec.launch.command,
            args: &spec.launch.args,
            cwd: Some(spec.cwd),
            rows: spec.rows,
            cols: spec.cols,
            env: &env,
        })
        // The whole reason: callers show only the outermost message.
        .map_err(|error| anyhow::anyhow!("{error:#}"))?;
        let initial_title = spec.explicit_command.then(|| {
            let process = spec.launch.shown.clone().unwrap_or_else(|| {
                std::iter::once(spec.launch.command.as_str())
                    .chain(spec.launch.args.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            crate::term_state::humanize_process_title(&process)
        });
        let info = {
            let mut entries = self.lock();
            let same_cwd = entries.iter().filter(|e| e.info.cwd == spec.cwd).count();
            let info = Info {
                id,
                name: spec
                    .name
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Terminal {}", same_cwd + 1)),
                cwd: spec.cwd.to_string(),
                workspace_id: spec.workspace_id.to_string(),
                title: initial_title.flatten(),
                activity: Activity::default(),
            };
            entries.push(Entry {
                info: info.clone(),
                session: session.clone(),
                manual_title: false,
                size_owner: None,
                activity_token,
            });
            info
        };
        let registry = Arc::downgrade(self);
        let id = info.id.clone();
        let exit_session = session.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(EXIT_POLL).await;
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                if !registry.contains(&id) {
                    return;
                }
                if exit_session.exit_status().is_some() {
                    registry.remove(&id);
                    return;
                }
            }
        });
        self.watch_titles(&info.id, session.titles());
        self.start_archive_sweep();
        self.notify(Change::Listed {
            cwd: info.cwd.clone(),
        });
        Ok(info)
    }

    /// Program titles (OSC 0/2), debounced, become the terminal's title.
    fn watch_titles(
        self: &Arc<Self>,
        id: &str,
        mut titles: tokio::sync::watch::Receiver<Option<String>>,
    ) {
        let registry = Arc::downgrade(self);
        let id = id.to_string();
        tokio::spawn(async move {
            while titles.changed().await.is_ok() {
                // Settle: each new title restarts the wait.
                loop {
                    tokio::select! {
                        _ = tokio::time::sleep(TITLE_DEBOUNCE) => break,
                        changed = titles.changed() => if changed.is_err() { return },
                    }
                }
                let raw = titles.borrow_and_update().clone();
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                let next = raw.filter(|t| !t.trim().is_empty());
                let cwd = {
                    let mut entries = registry.lock();
                    let Some(entry) = entries.iter_mut().find(|e| e.info.id == id) else {
                        return;
                    };
                    if entry.manual_title || entry.info.title == next {
                        continue;
                    }
                    entry.info.title = next;
                    entry.info.cwd.clone()
                };
                registry.notify(Change::Listed { cwd });
            }
        });
    }

    /// Archiving a workspace in Node kills its terminals there
    /// (`killTerminalsForWorkspace`); ours are found from the registry file.
    fn start_archive_sweep(self: &Arc<Self>) {
        if self.home.is_none() {
            return;
        }
        let registry = Arc::downgrade(self);
        self.archive_sweep.call_once(|| {
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(ARCHIVE_SWEEP).await;
                    let Some(registry) = registry.upgrade() else {
                        return;
                    };
                    registry.kill_archived();
                }
            });
        });
    }

    fn kill_archived(&self) {
        let Some(home) = &self.home else {
            return;
        };
        let ids: Vec<String> = {
            let entries = self.lock();
            if entries.is_empty() {
                return;
            }
            let archived: HashSet<String> = crate::store::registry::load_workspaces(
                &crate::store::Layout::new(home).workspaces_file(),
            )
            .into_iter()
            .filter(|w| w.archived_at.is_some())
            .map(|w| w.workspace_id)
            .collect();
            entries
                .iter()
                .filter(|e| archived.contains(&e.info.workspace_id))
                .map(|e| e.info.id.clone())
                .collect()
        };
        for id in ids {
            self.kill(&id);
        }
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
        if entry.info.activity.state.is_some() {
            let _ = self.activity.send(entry.info.workspace_id.clone());
        }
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

    /// `killTerminalsForWorkspace` (workspace archive): every terminal of the workspace.
    pub fn kill_workspace(&self, workspace_id: &str) -> usize {
        let ids: Vec<String> = self
            .lock()
            .iter()
            .filter(|e| e.info.workspace_id == workspace_id)
            .map(|e| e.info.id.clone())
            .collect();
        ids.iter().filter(|id| self.kill(id)).count()
    }

    /// `setTerminalTitle`. None when the id is not ours.
    pub fn rename(&self, id: &str, title: &str) -> Option<()> {
        let cwd = {
            let mut entries = self.lock();
            let entry = entries.iter_mut().find(|e| e.info.id == id)?;
            entry.manual_title = true;
            entry.info.title = Some(title.to_string());
            entry.info.cwd.clone()
        };
        self.notify(Change::Listed { cwd });
        Some(())
    }

    /// `applyTerminalSize`: a claim takes the size over; an update from a
    /// connection that does not own it is ignored.
    pub fn apply_size(
        &self,
        id: &str,
        owner: u64,
        rows: u16,
        cols: u16,
        intent: SizeIntent,
    ) -> bool {
        let session = {
            let mut entries = self.lock();
            let Some(entry) = entries.iter_mut().find(|e| e.info.id == id) else {
                return false;
            };
            if intent == SizeIntent::Update && entry.size_owner != Some(owner) {
                return false;
            }
            if intent == SizeIntent::Claim {
                entry.size_owner = Some(owner);
            }
            entry.session.clone()
        };
        if session.size() != (rows.max(1), cols.max(1)) {
            if let Err(err) = session.resize(rows, cols) {
                tracing::warn!(error = %err, "terminal resize failed");
            }
        }
        true
    }

    /// `captureTerminalLines`: scrollback and screen as plain lines, sliced.
    pub fn capture(
        &self,
        id: &str,
        start: Option<i64>,
        end: Option<i64>,
    ) -> Option<(Vec<String>, usize)> {
        let session = self.session(id)?;
        let all = crate::term_state::plain_lines(&session.state(None, StateOptions::default()));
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

/// `isPathWithinRoot` from `session.ts`.
pub fn within(root: &str, candidate: &str) -> bool {
    crate::files::resolve(candidate).starts_with(crate::files::resolve(root))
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

/// `resolveCaptureLineIndex` + slice: indices clamp into range, negatives
/// count from the end, start past end is empty.
fn slice_lines(lines: &[String], start: Option<i64>, end: Option<i64>) -> Vec<String> {
    let len = lines.len() as i64;
    if len == 0 {
        return Vec::new();
    }
    let index = |value: Option<i64>, default: i64| match value {
        None => default,
        Some(i) => (if i < 0 { len + i } else { i }).clamp(0, len - 1),
    };
    let (from, to) = (index(start, 0), index(end, len - 1));
    if from > to {
        return Vec::new();
    }
    lines[from as usize..=to as usize].to_vec()
}

// ---------------------------------------------------------------------------
// One connection.

/// What a connection sends its client from the terminal side.
#[derive(Debug)]
pub enum Out {
    Frame(Vec<u8>),
    Text(String),
    /// A frame whose sender waits until it is written to the client.
    FrameThen(Vec<u8>, tokio::sync::oneshot::Sender<()>),
    /// Streamed output, counted in [`QueuedBytes`] until the guard drops
    /// (after the write to the client).
    Output(Vec<u8>, QueuedGuard),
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

/// `subscribe_terminal_request.restore`.
#[derive(Debug, Clone, PartialEq)]
enum Restore {
    /// Stream only what comes next.
    Live,
    /// The screen plus a bounded scrollback, as ANSI.
    Visible(usize),
    /// The screen plus all scrollback, as ANSI.
    Full,
}

/// `DEFAULT_VISIBLE_RESTORE_SCROLLBACK_LINES` / `MAX_VISIBLE_RESTORE_SCROLLBACK_LINES`.
const DEFAULT_VISIBLE_SCROLLBACK: usize = 200;
const MAX_VISIBLE_SCROLLBACK: usize = 500;
/// `MAX_TERMINAL_OUTPUT_FRAME_BYTES`: output since the last snapshot past
/// which a backed-up client is caught up with a snapshot instead.
const MAX_OUTPUT_SINCE_SNAPSHOT: usize = 256 * 1024;
/// `DEFAULT_FLUSH_DELAY_MS` of the output coalescer.
const SNAPSHOT_GAP: Duration = Duration::from_millis(5);
/// Free outbound slots the client must drain before a resnapshot is built.
const BACKED_UP_FREE_SLOTS: usize = 32;
/// `MAX_CLIENT_BUFFERED_BYTES`: output queued for a client and not yet
/// written past which a far-behind stream is caught up with a snapshot.
const MAX_CLIENT_QUEUED_BYTES: usize = 4 * 1024 * 1024;
/// Upper bound of one pty chunk (`pty::Chunk`), to size a broadcast backlog.
const MAX_CHUNK_BYTES: usize = 8 * 1024;
/// How often a stream blocked on a full outbound queue rechecks the bytes queued.
const QUEUED_RECHECK: Duration = Duration::from_millis(20);

impl Restore {
    fn parse(value: Option<&Value>) -> Option<Self> {
        let value = value?;
        Some(match value.get("mode").and_then(Value::as_str)? {
            "live" => Self::Live,
            "visible-snapshot" => Self::Visible(
                value
                    .get("scrollbackLines")
                    .and_then(Value::as_f64)
                    .map_or(DEFAULT_VISIBLE_SCROLLBACK, |n| {
                        (n.max(0.0) as usize).min(MAX_VISIBLE_SCROLLBACK)
                    }),
            ),
            _ => Self::Full,
        })
    }
}

static NEXT_CONNECTION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Bytes of terminal output queued for one connection and not yet written to
/// the client: the stand-in for Node's `ws.bufferedAmount` (#258). A client that
/// stops draining fills it; a client that drains, however slowly, holds the pty
/// back through the bounded queue and the reader throttle and stays under it.
#[derive(Clone, Default)]
pub struct QueuedBytes(Arc<std::sync::atomic::AtomicUsize>);

impl QueuedBytes {
    fn guard(&self, bytes: usize) -> QueuedGuard {
        self.0
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
        QueuedGuard(self.0.clone(), bytes)
    }

    fn get(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// One output frame's share of [`QueuedBytes`], released on drop.
#[derive(Debug)]
pub struct QueuedGuard(Arc<std::sync::atomic::AtomicUsize>, usize);

impl Drop for QueuedGuard {
    fn drop(&mut self) {
        self.0
            .fetch_sub(self.1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct Attachments {
    registry: Arc<Registry>,
    out: mpsc::Sender<Out>,
    queued: QueuedBytes,
    /// Serializes overflow resnapshots across this connection's streams.
    catch_up_gate: Arc<tokio::sync::Semaphore>,
    /// Identifies this connection as a terminal size owner.
    connection: u64,
    /// The client rejoins wrapped lines (`terminal_reflowable_snapshot`), so it is told which
    /// rows are.
    pub wrap_flags: bool,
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

/// The frame a (re)subscriber is caught up with, if any (`trySendSnapshot`).
/// Built from the typed snapshot and serialized straight to bytes: a full
/// scrollback as a `serde_json::Value` tree cost ~100 MB per snapshot.
fn catch_up_frame(
    screen: &mut crate::pty::Screen,
    slot: u8,
    restore: Option<&Restore>,
    title: Option<&str>,
    wrap_flags: bool,
) -> Option<Vec<u8>> {
    let snapshot = |screen: &mut crate::pty::Screen, scrollback_lines: Option<usize>| {
        crate::term_state::snapshot(
            &mut screen.parser,
            title,
            StateOptions {
                scrollback_lines,
                include_wrap_flags: wrap_flags,
            },
        )
    };
    match restore {
        None => {
            let state = snapshot(screen, None);
            Some(frames::encode_terminal(
                TerminalOpcode::Snapshot,
                slot,
                state.to_json().as_bytes(),
            ))
        }
        Some(Restore::Live) => None,
        Some(Restore::Visible(n)) => {
            let state = snapshot(screen, Some(*n));
            Some(restore_frame(screen, slot, &state))
        }
        Some(Restore::Full) => {
            let state = snapshot(screen, None);
            Some(restore_frame(screen, slot, &state))
        }
    }
}

fn restore_frame(
    screen: &crate::pty::Screen,
    slot: u8,
    state: &crate::term_state::Snapshot,
) -> Vec<u8> {
    let mut ansi = String::new();
    // A full-screen program goes back on the client's alternate buffer.
    if screen.parser.screen().alternate_screen() {
        ansi.push_str("\x1b[?1049h\x1b[H");
    }
    ansi.push_str(&crate::term_state::render_ansi(state));
    frames::encode_terminal(TerminalOpcode::Restore, slot, ansi.as_bytes())
}

/// One stream's pump: catch-up frame, input-mode preamble, then output. A
/// client that is both far behind and backed up gets a fresh snapshot
/// instead of the backlog (the controller's output-overflow path).
/// A subscription taken at attach time: output after chunk `.0`.
type Subscription = (
    u64,
    broadcast::Receiver<crate::pty::Chunk>,
    Option<(Taken, u64)>,
);
/// A catch-up frame and the replay preamble.
type Taken = (Option<Vec<u8>>, String);

fn take_catch_up(
    screen: &mut crate::pty::Screen,
    slot: u8,
    restore: Option<&Restore>,
    title: Option<&str>,
    wrap_flags: bool,
) -> Taken {
    (
        catch_up_frame(screen, slot, restore, title, wrap_flags),
        screen.modes.preamble(),
    )
}

async fn pump(
    registry: Arc<Registry>,
    id: String,
    session: Arc<PtySession>,
    slot: u8,
    mut restore: Option<Restore>,
    out: mpsc::Sender<Out>,
    first: Subscription,
    queued: QueuedBytes,
    catch_up_gate: Arc<tokio::sync::Semaphore>,
    wrap_flags: bool,
) {
    let mut next = Some(first);
    // Held from building a resnapshot until it is written (see `catch_up_gate`).
    let mut gate: Option<tokio::sync::OwnedSemaphorePermit> = None;
    loop {
        // Subscribe first, then snapshot a screen parsed at least that far
        // (Node's revision handshake): chunks the snapshot holds are skipped.
        let (at, mut rx, taken) = next.take().unwrap_or_else(|| {
            let (at, rx) = session.subscribe_at();
            (at, rx, None)
        });
        let ((catch_up, preamble), parsed) = match taken {
            Some(taken) => taken,
            None => {
                let title = registry.title(&id);
                session
                    .screen_at(at, |screen| {
                        take_catch_up(screen, slot, restore.as_ref(), title.as_deref(), wrap_flags)
                    })
                    .await
            }
        };
        if let Some(frame) = catch_up {
            // Node fetches the snapshot from its terminal worker after the
            // subscribe response; clients rely on the two not arriving together.
            tokio::time::sleep(SNAPSHOT_GAP).await;
            let (written, on_written) = tokio::sync::oneshot::channel();
            if out.send(Out::FrameThen(frame, written)).await.is_err() {
                return;
            }
            // The coalescer's trailing window (`markFlushed`): what follows a
            // snapshot is not written back-to-back with it.
            let _ = on_written.await;
            gate = None;
            tokio::time::sleep(SNAPSHOT_GAP).await;
        }
        drop(gate.take());
        if !preamble.is_empty() {
            let frame = frames::encode_terminal(TerminalOpcode::Output, slot, preamble.as_bytes());
            if out.send(Out::Frame(frame)).await.is_err() {
                return;
            }
        }
        let mut since_snapshot = 0usize;
        let overflowed = loop {
            match rx.recv().await {
                Ok((seq, _)) if seq <= parsed => {}
                Ok((_, chunk)) => {
                    since_snapshot += chunk.len();
                    let frame = frames::encode_terminal(TerminalOpcode::Output, slot, &chunk);
                    let len = frame.len();
                    drop(chunk);
                    let frame = Out::Output(frame, queued.guard(len));
                    let frame = match out.try_send(frame) {
                        Ok(()) => continue,
                        Err(mpsc::error::TrySendError::Closed(_)) => return,
                        Err(mpsc::error::TrySendError::Full(frame)) => frame,
                    };
                    // Backpressure, as Node's output flush: a stream far behind
                    // (`MAX_TERMINAL_OUTPUT_FRAME_BYTES`) whose client has more
                    // than `MAX_CLIENT_BUFFERED_BYTES` queued is caught up with a
                    // snapshot. Queued counts the outbound queue, the write in
                    // flight and this stream's broadcast backlog (which a client
                    // that stopped draining grows once the reader stops waiting
                    // on it). Otherwise the client is waited for, and the pty
                    // reader waits on this stream in turn.
                    let mut send = std::pin::pin!(out.send(frame));
                    let overflow = loop {
                        let behind = queued.get() + rx.len() * MAX_CHUNK_BYTES;
                        if since_snapshot > MAX_OUTPUT_SINCE_SNAPSHOT
                            && behind > MAX_CLIENT_QUEUED_BYTES
                        {
                            break true;
                        }
                        tokio::select! {
                            sent = &mut send => match sent {
                                Ok(()) => break false,
                                Err(_) => return,
                            },
                            () = tokio::time::sleep(QUEUED_RECHECK) => {}
                        }
                    };
                    if overflow {
                        break true;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::debug!(slot, dropped = n, "terminal output lagged; resnapshotting");
                    break true;
                }
                Err(_) => return,
            }
        };
        if !overflowed {
            return;
        }
        drop(rx);
        // `resolveRestoreAfterOutputOverflow`: a live stream catches up on the visible screen.
        if restore == Some(Restore::Live) {
            restore = Some(Restore::Visible(DEFAULT_VISIBLE_SCROLLBACK));
        }
        // One resnapshot at a time per connection: a stall stalls every
        // stream on it at once, and 16 full-scrollback snapshots built and
        // queued together held hundreds of MB and buried the client in
        // snapshot bytes, so it stalled again (the R-05 fan-out spiral).
        let Ok(permit) = catch_up_gate.clone().acquire_owned().await else {
            return;
        };
        gate = Some(permit);
        // Wait for the client to drain before snapshotting what it missed.
        // Reserving queues fairly behind the streams still sending; polling
        // `capacity()` starved while any other stream kept the queue full.
        match out.reserve_many(BACKED_UP_FREE_SLOTS).await {
            Ok(permits) => drop(permits),
            Err(_) => return,
        }
    }
}

impl Attachments {
    pub fn new(registry: Arc<Registry>, out: mpsc::Sender<Out>) -> Self {
        Self {
            registry,
            out,
            queued: QueuedBytes::default(),
            catch_up_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            connection: NEXT_CONNECTION.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            wrap_flags: false,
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

    /// `bindActiveStream`: a resubscribe keeps its slot and is caught up again.
    fn attach(
        &mut self,
        id: &str,
        session: Arc<PtySession>,
        restore: Option<Restore>,
    ) -> Option<u8> {
        let slot = match self.by_id.get(id) {
            Some(&slot) => {
                if let Some(stream) = self.streams.remove(&slot) {
                    stream.pump.abort();
                }
                slot
            }
            None => self.free_slot()?,
        };
        // Subscribed now, so the stream starts no later than this request.
        let (at, rx) = session.subscribe_at();
        // The screen as of this request when the parser has caught up, which
        // it nearly always has; otherwise the pump waits for it.
        let title = self.registry.title(id);
        let wrap_flags = self.wrap_flags;
        let taken = session.try_screen_at(at, |screen| {
            take_catch_up(screen, slot, restore.as_ref(), title.as_deref(), wrap_flags)
        });
        let first = (at, rx, taken);
        let pump = tokio::spawn(pump(
            self.registry.clone(),
            id.to_string(),
            session,
            slot,
            restore,
            self.out.clone(),
            first,
            self.queued.clone(),
            self.catch_up_gate.clone(),
            wrap_flags,
        ));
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
                let restore_value = message.get("restore");
                if let Some(size) = restore_value.and_then(|r| r.get("size")) {
                    let dim = |k: &str| size.get(k).and_then(Value::as_f64).map(|v| v as u16);
                    if let (Some(rows), Some(cols)) = (dim("rows"), dim("cols")) {
                        self.registry.apply_size(
                            &terminal_id,
                            self.connection,
                            rows,
                            cols,
                            SizeIntent::Claim,
                        );
                    }
                }
                let payload = match self.attach(
                    &terminal_id,
                    session,
                    Restore::parse(restore_value),
                ) {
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
                    let field = |k: &str| inner.and_then(|m| m.get(k));
                    match field("type").and_then(Value::as_str) {
                        Some("input") => {
                            if let Some(data) = field("data").and_then(Value::as_str) {
                                self.registry.on_input(&terminal_id, data.as_bytes());
                                let _ = session.write_input(data.as_bytes());
                            }
                        }
                        Some("resize") => {
                            let dim = |k: &str| field(k).and_then(Value::as_f64);
                            if let (Some(rows), Some(cols)) = (dim("rows"), dim("cols")) {
                                self.registry.apply_size(
                                    &terminal_id,
                                    self.connection,
                                    rows as u16,
                                    cols as u16,
                                    SizeIntent::parse(field("intent")),
                                );
                            }
                        }
                        // `terminal.ts` ignores mouse events; so do we.
                        _ => {}
                    }
                }
                Action::Done
            }
            // The exit reaches every attached connection, this one included,
            // through the registry's `Exited` change.
            "kill_terminal_request" if ours() => {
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
            // No Node to own the id: answer as Node does for an unknown terminal.
            "subscribe_terminal_request" if !node => Action::Reply(session_message(
                "subscribe_terminal_response",
                json!({ "terminalId": terminal_id, "error": "Terminal not found", "requestId": request_id }),
            )),
            "capture_terminal_request" if !node => Action::Reply(session_message(
                "capture_terminal_response",
                json!({ "terminalId": terminal_id, "lines": [], "totalLines": 0, "requestId": request_id }),
            )),
            // Node's `killTerminalForClose` reports success for any id.
            "kill_terminal_request" if !node => Action::Reply(session_message(
                "kill_terminal_response",
                json!({ "terminalId": terminal_id, "success": true, "requestId": request_id }),
            )),
            "terminal.rename.request" if !node => {
                let title = str_field("title").unwrap_or_default().trim().to_string();
                let error = if title.is_empty() {
                    "Title is required"
                } else if title.encode_utf16().count() > 200 {
                    "Title is too long"
                } else {
                    "Terminal not found"
                };
                Action::Reply(session_message(
                    "terminal.rename.response",
                    json!({ "requestId": request_id, "success": false, "error": error }),
                ))
            }
            // Fire-and-forget in Node: an unknown id is logged and dropped.
            "terminal_input" | "unsubscribe_terminal_request" if !node => Action::Done,
            _ => Action::Forward,
        }
    }

    fn create(&mut self, message: &Value, request_id: &str) -> Action {
        let str_field = |k: &str| message.get(k).and_then(Value::as_str);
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
        let account_id = str_field("providerAccountId").filter(|id| !id.is_empty());
        let workspace_id = match str_field("workspaceId") {
            Some(id) => id.to_string(),
            None => match self.registry.resolve_workspace_id(cwd) {
                Some(id) => id,
                // A sign-in needs no project: a host with none yet must still sign in.
                None if account_id.is_some() => PROVIDER_LOGIN_WORKSPACE_ID.to_string(),
                None => return fail("workspaceId is required".into()),
            },
        };
        let mut args: Vec<String> = message
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let mut command = str_field("command")
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let start_command = str_field("startCommand").filter(|c| !c.trim().is_empty());
        let mut env = Vec::new();
        if let Some(id) = account_id {
            let Some(account) = self.registry.account_launch(id) else {
                return fail(format!("Unknown or disabled provider account {id}"));
            };
            env = account.env;
            // With no command of its own the terminal runs the provider's login.
            if command.is_none() && start_command.is_none() {
                command = Some(account.command);
                args = account.args;
            }
        }
        let launch = resolve_launch_for_host(command.as_deref(), &args, start_command);
        let dim = |k: &str, d: u16| {
            message
                .pointer(&format!("/size/{k}"))
                .and_then(Value::as_u64)
                .map_or(d, |v| v as u16)
        };
        let spec = Create {
            cwd,
            workspace_id: &workspace_id,
            name: str_field("name"),
            launch: &launch,
            explicit_command: command.is_some(),
            rows: dim("rows", 24),
            cols: dim("cols", 80),
        };
        match self.registry.create_with_env(spec, &env) {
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
                    self.registry.on_input(&stream.id, payload);
                    if let Err(err) = session.write_input(payload) {
                        tracing::warn!(slot, error = %err, "terminal input failed");
                    }
                }
            }
            TerminalOpcode::Resize => match serde_json::from_slice::<ResizePayload>(payload) {
                Ok(size) => {
                    let id = stream.id.clone();
                    let intent = SizeIntent::parse(size.intent.map(Value::String).as_ref());
                    self.registry
                        .apply_size(&id, self.connection, size.rows, size.cols, intent);
                }
                Err(err) => tracing::warn!(slot, error = %err, "undecodable resize payload"),
            },
            // `handleBinaryFrame` only acts on input and resize.
            _ => {}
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
    /// Whether a missed [`Change`] could have mattered to this connection.
    pub fn follows_changes(&self) -> bool {
        !self.watched.is_empty() || !self.streams.is_empty()
    }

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
        assert_eq!(launch, Launch::new("htop", vec!["-d".into(), "5".into()]));
    }

    #[test]
    fn no_command_opens_the_plain_host_shell() {
        let none = |_: &str| None;
        assert_eq!(
            resolve_launch(None, &[], Some("  "), &unix_host(&none)),
            Launch::new("/bin/zsh", vec![])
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

    #[test]
    fn windows_commands_are_resolved_and_npm_shims_run_through_cmd() {
        let find = |name: &str| match name {
            "claude" => Some(r"C:\Program Files\nodejs\claude.cmd".to_string()),
            "git" => Some(r"C:\Git\git.exe".to_string()),
            _ => None,
        };
        let host = windows_host(&find);
        let run = |command: &str, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            resolve_launch(Some(command), &args, None, &host)
        };
        let launch = run("claude", &["--name", "a & b"]);
        assert_eq!(launch.command, r"C:\Windows\cmd.exe");
        assert_eq!(
            launch.args,
            ["/d", "/s", "/c", "%FROGG_TERMINAL_COMMAND_LINE%"]
        );
        // No argument may need quoting: the pty would escape it in a way cmd.exe misreads.
        assert!(launch.args.iter().all(|a| !a.contains([' ', '"'])));
        assert_eq!(launch.env[0].0, "FROGG_TERMINAL_COMMAND_LINE");
        assert_eq!(
            launch.env[0].1,
            r#"C:\Program^ Files\nodejs\claude.cmd ^^^"--name^^^" ^^^"a^^^ ^^^&^^^ b^^^""#
        );
        assert_eq!(launch.shown.as_deref(), Some("claude --name a & b"));

        let launch = run("git", &["log", "a b"]);
        assert_eq!(launch.command, r"C:\Git\git.exe");
        assert_eq!(launch.args, ["log", "a b"]);
        assert_eq!(run("nope", &["x"]), Launch::new("nope", vec!["x".into()]));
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
                explicit_command: false,
                rows: 24,
                cols: 80,
            })
            .unwrap()
    }

    #[test]
    fn activity_tracker_matches_node() {
        let mut a = Activity::default();
        assert_eq!(a.to_json(), Value::Null);
        assert!(a.set(ActivityState::Working));
        assert_eq!(a.to_json()["state"], "working");
        assert!(a.set(ActivityState::Idle));
        assert_eq!(a.reason, Some(AttentionReason::Finished));
        // A later idle keeps the finished notice.
        assert!(!a.set(ActivityState::Idle));
        assert!(a.clear_attention());
        assert_eq!(a.to_json()["state"], "idle");
        assert!(a.to_json().get("attentionReason").is_none());
        assert!(a.set(ActivityState::Attention));
        assert_eq!(a.to_json()["attentionReason"], "needs_input");
        assert!(a.set(ActivityState::Working));
        assert!(a.interrupt());
        assert_eq!(a.to_json(), Value::Null);
        assert_eq!(
            ActivityState::from_report("needs-input"),
            Some(ActivityState::Attention)
        );
        assert_eq!(ActivityState::from_report("bogus"), None);
    }

    #[test]
    fn zsh_integration_matches_node() {
        let dir = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packages/server/src/terminal/shell-integration/zsh/"
        );
        assert_eq!(
            std::fs::read_to_string(format!("{dir}.zshenv")).unwrap(),
            ZSH_ENV
        );
        assert_eq!(
            std::fs::read_to_string(format!("{dir}frogg-integration.zsh")).unwrap(),
            ZSH_INTEGRATION
        );
    }

    #[test]
    fn the_terminal_finds_this_installs_client_first() {
        let cli = Some(PathBuf::from("/opt/x/bin/frogg"));
        let set = |v: &str| vec![("PATH".to_string(), v.to_string())];
        let env = cli_env(cli.clone(), &set("/usr/bin:/opt/x/bin:/bin"));
        assert_eq!(
            env,
            [
                ("FROGG_HOOK_CLI".to_string(), "/opt/x/bin/frogg".to_string()),
                ("PATH".to_string(), "/opt/x/bin:/usr/bin:/bin".to_string()),
            ]
        );
        let inherited = cli_env(cli, &[]);
        let path = std::env::var("PATH").unwrap();
        let first = path.split(':').next().unwrap();
        assert!(inherited[1].1.starts_with(&format!("/opt/x/bin:{first}")));
        assert!(cli_env(None, &[]).is_empty());
    }

    /// The daemon's own switches and what a session it was started from set for itself.
    #[tokio::test]
    async fn a_shell_does_not_see_the_daemons_private_variables() {
        // Read when a terminal starts, so other tests are not affected by an extra name.
        std::env::set_var("FROGG_RS_TEST_PRIVATE", "secret");
        let r = registry();
        let dir = std::env::temp_dir().join(format!("frogg-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("env");
        let launch = Launch::new(
            "/bin/sh",
            vec![
                "-c".into(),
                format!("env > {0}.tmp; mv {0}.tmp {0}; sleep 5", out.display()),
            ],
        );
        r.create_with_env(
            Create {
                cwd: "/tmp",
                workspace_id: "w1",
                name: None,
                launch: &launch,
                explicit_command: true,
                rows: 24,
                cols: 80,
            },
            &[("FROGG_RS_SET_FOR_IT".into(), "kept".into())],
        )
        .unwrap();
        let mut text = String::new();
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if let Ok(read) = std::fs::read_to_string(&out) {
                text = read;
                break;
            }
        }
        assert!(text.contains("FROGG_TERMINAL_ID="), "{text}");
        assert!(text.contains("FROGG_RS_SET_FOR_IT=kept"));
        assert!(!text.contains("FROGG_RS_TEST_PRIVATE"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn activity_reports_need_the_token_and_raise_attention() {
        let r = registry();
        r.set_activity_url(Some("http://127.0.0.1:1/api/terminal-activity".into()));
        let launch = Launch::new(
            "/bin/sh",
            vec![
                "-c".into(),
                "echo \"$TERM_PROGRAM|$FROGG_TERMINAL_ID|$FROGG_TERMINAL_ACTIVITY_URL|$FROGG_ACTIVITY_TOKEN\"; sleep 5".into(),
            ],
        );
        let info = r
            .create(Create {
                cwd: "/tmp",
                workspace_id: "w1",
                name: None,
                launch: &launch,
                explicit_command: true,
                rows: 24,
                cols: 200,
            })
            .unwrap();
        let mut line = String::new();
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let (lines, _) = r.capture(&info.id, None, None).unwrap();
            if let Some(l) = lines.iter().find(|l| l.starts_with("kitty|")) {
                line = l.trim().to_string();
                break;
            }
        }
        let fields: Vec<&str> = line.split('|').collect();
        assert_eq!(fields[1], info.id);
        assert_eq!(fields[2], "http://127.0.0.1:1/api/terminal-activity");
        let token = fields[3].to_string();
        assert_eq!(
            r.report_activity("nope", &token, ActivityState::Working),
            None
        );
        assert_eq!(
            r.report_activity(&info.id, "bad", ActivityState::Working),
            Some(false)
        );
        let mut attention = r.attention();
        assert_eq!(
            r.report_activity(&info.id, &token, ActivityState::Working),
            Some(true)
        );
        assert_eq!(
            r.list(None, None)[0].activity.state,
            Some(ActivityState::Working)
        );
        r.on_input(&info.id, b"\x03");
        assert_eq!(r.list(None, None)[0].activity.state, None);
        r.report_activity(&info.id, &token, ActivityState::Attention);
        let event = attention.try_recv().unwrap();
        assert_eq!(event.reason, AttentionReason::NeedsInput);
        assert_eq!(event.terminal_id, info.id);
        assert!(r.clear_attention(&info.id));
        assert!(!r.clear_attention(&info.id));
        r.kill_all();
    }

    /// The next binary frame, acknowledging writes like the connection loop.
    async fn next_frame(rx: &mut mpsc::Receiver<Out>) -> Option<Vec<u8>> {
        loop {
            match rx.recv().await? {
                Out::Frame(frame) | Out::Output(frame, _) => return Some(frame),
                Out::FrameThen(frame, written) => {
                    let _ = written.send(());
                    return Some(frame);
                }
                Out::Text(_) => {}
            }
        }
    }

    async fn wait_text(rx: &mut mpsc::Receiver<Out>, slot: u8, needle: &str) -> bool {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_millis(300), next_frame(rx)).await
            {
                if frame[1] == slot && frame[0] == TerminalOpcode::Snapshot as u8 {
                    // A snapshot holds the screen as cells; read it as text.
                    let state: Value = serde_json::from_slice(&frame[2..]).unwrap();
                    seen.extend_from_slice(
                        crate::term_state::plain_lines(&state).join("\n").as_bytes(),
                    );
                    if String::from_utf8_lossy(&seen).contains(needle) {
                        return true;
                    }
                } else if frame[1] == slot {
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
    async fn a_terminal_that_cannot_start_says_why() {
        let r = registry();
        let (tx, _rx) = mpsc::channel(8);
        let mut a = Attachments::new(r.clone(), tx);
        let mut error = |cwd: &str, command: &str| {
            let create = json!({ "type": "create_terminal_request", "requestId": "c",
                "cwd": cwd, "workspaceId": "w", "command": command });
            let reply = reply(a.request(&create, false));
            assert_eq!(reply["terminal"], Value::Null);
            reply["error"].as_str().unwrap().to_string()
        };
        let missing = error("/tmp", "nope-cmd-for-sure");
        assert!(missing.contains("nope-cmd-for-sure"), "{missing}");
        assert!(missing.contains("not found"), "{missing}");
        let gone = error("/tmp/no/such/folder", "/bin/sh");
        assert!(gone.contains("/tmp/no/such/folder"), "{gone}");
        assert!(error("/etc/hosts", "/bin/sh").starts_with("Not a folder"));
        assert!(r.lock().is_empty());
    }

    /// TRM-09: only a client that asked for them gets wrap flags, in every kind of catch-up.
    #[tokio::test]
    async fn wrapped_lines_are_marked_for_clients_that_rejoin_them() {
        let r = registry();
        let info = create(&r, "/tmp");
        let session = r.session(&info.id).unwrap();
        session
            // Cleared first: behind a long prompt the echoed command wraps too.
            .write_input(b"printf '\\033[H\\033[J'; printf 'W%.0s' $(seq 100); echo; echo DO''NE\n")
            .unwrap();
        for _ in 0..200 {
            if session.visible_text().contains("DONE") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for flags in [true, false] {
            let (tx, mut rx) = mpsc::channel(64);
            let mut a = Attachments::new(r.clone(), tx);
            a.wrap_flags = flags;
            let mut sub = json!({ "type": "subscribe_terminal_request",
                "terminalId": info.id, "requestId": "s" });
            reply(a.request(&sub, false));
            let frame = next_frame(&mut rx).await.unwrap();
            let state: Value = serde_json::from_slice(&frame[2..]).unwrap();
            let wrapped = state["gridWrapped"].as_array();
            let count = wrapped.map(|rows| rows.iter().filter(|w| **w == true).count());
            assert_eq!(count, flags.then_some(1), "{:?}", state["gridWrapped"]);
            // Replayed as one line of 100 characters, or as two rows.
            sub["restore"] = json!({ "mode": "visible-snapshot" });
            reply(a.request(&sub, false));
            let frame = next_frame(&mut rx).await.unwrap();
            let text = String::from_utf8_lossy(&frame[2..]).into_owned();
            assert_eq!(text.contains(&"W".repeat(100)), flags, "{text:?}");
        }
        r.kill_all();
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
                explicit_command: false,
                rows: 24,
                cols: 80
            })
            .is_err());
        r.kill_all();
    }

    /// Reads output frames until `needle`, sleeping `pause` every 16 frames.
    /// Returns (output bytes, snapshots after the first, found).
    async fn drain_until(
        rx: &mut mpsc::Receiver<Out>,
        needle: &[u8],
        pause: Duration,
    ) -> (usize, usize, bool) {
        let (mut output, mut snapshots, mut frames) = (0usize, 0usize, 0usize);
        let mut tail: Vec<u8> = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(frame)) =
                tokio::time::timeout(Duration::from_secs(5), next_frame(rx)).await
            else {
                break;
            };
            frames += 1;
            if frames % 16 == 0 && !pause.is_zero() {
                tokio::time::sleep(pause).await;
            }
            if frame[0] == TerminalOpcode::Snapshot as u8 {
                snapshots += 1;
                let state: Value = serde_json::from_slice(&frame[2..]).unwrap();
                tail = crate::term_state::plain_lines(&state)
                    .join("\n")
                    .into_bytes();
            } else if frame[0] == TerminalOpcode::Output as u8 {
                output += frame.len() - 2;
                tail.extend_from_slice(&frame[2..]);
            }
            if tail.windows(needle.len()).any(|w| w == needle) {
                return (output, snapshots.saturating_sub(1), true);
            }
            let keep = tail.len().saturating_sub(needle.len() + 64);
            tail.drain(..keep);
        }
        (output, snapshots.saturating_sub(1), false)
    }

    /// The R-05/L-06 stall: a burst far past the broadcast backlog used to lag
    /// the stream out, buffer the rest in the daemon and end in a snapshot,
    /// so the client never saw the tail of the output stream.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_slow_client_gets_every_byte_of_a_burst_without_a_resnapshot() {
        let r = registry();
        let info = create(&r, "/tmp");
        let (tx, mut rx) = mpsc::channel(256);
        let mut a = Attachments::new(r.clone(), tx);
        let sub =
            json!({"type":"subscribe_terminal_request","terminalId": info.id,"requestId":"s"});
        let slot = reply(a.request(&sub, true))["slot"].as_u64().unwrap() as u8;
        // 24 MB: three times the broadcast ring and ~100x the snapshot threshold.
        assert!(a.frame(
            TerminalOpcode::Input,
            slot,
            b"head -c 24000000 /dev/zero | tr '\\0' x; echo; echo BURST_$((6*7))_END\n"
        ));
        let (output, resnapshots, found) =
            drain_until(&mut rx, b"BURST_42_END", Duration::from_millis(3)).await;
        r.kill_all();
        assert!(found, "end marker never arrived ({output} bytes)");
        assert_eq!(
            resnapshots, 0,
            "a draining client must not be resnapshotted"
        );
        assert!(output >= 24_000_000, "only {output} bytes streamed");
    }

    /// The visible rows of a snapshot frame, without reading its scrollback: parsing all 9 MB
    /// of one takes over a second unoptimized, during which this client reads nothing.
    fn visible_text(snapshot: &[u8]) -> String {
        const SCROLLBACK: &[u8] = b",\"scrollback\":";
        let end = snapshot
            .windows(SCROLLBACK.len())
            .position(|w| w == SCROLLBACK)
            .expect("the scrollback follows the grid");
        let head = [&snapshot[..end], b"}"].concat();
        let state: Value = serde_json::from_slice(&head).unwrap();
        crate::term_state::plain_lines(&state).join("\n")
    }

    /// R-05 fan-out: many fast terminals on one connection, and the client
    /// stalls once. The stall overflows every stream at the same moment;
    /// their full-scrollback resnapshots (MBs each) used to be built and
    /// queued all at once, holding hundreds of MB and burying the client in
    /// snapshot bytes. They go one at a time, and every terminal still ends.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn many_fast_terminals_on_one_connection_resnapshot_one_at_a_time() {
        const N: usize = 12;
        let r = registry();
        let (tx, mut rx) = mpsc::channel(256);
        let mut a = Attachments::new(r.clone(), tx);
        let mut slots = HashMap::new();
        for i in 0..N {
            let info = create(&r, "/tmp");
            let sub = json!({"type":"subscribe_terminal_request","terminalId": info.id,"requestId":format!("s{i}")});
            let slot = reply(a.request(&sub, true))["slot"].as_u64().unwrap() as u8;
            slots.insert(slot, i);
        }
        for (&slot, &i) in &slots {
            let cmd = format!(
                "head -c 6000000 /dev/zero | tr '\\0' x; echo; echo FAN_$(({i}*1000+7))_END\n"
            );
            assert!(a.frame(TerminalOpcode::Input, slot, cmd.as_bytes()));
        }
        let mut first_snapshot = HashSet::new();
        let mut tails: HashMap<u8, Vec<u8>> = HashMap::new();
        let mut done = HashSet::new();
        let (mut frames, mut resnapshots, mut overlapping) = (0usize, 0usize, 0usize);
        // The write of the resnapshot in flight, acknowledged a little late.
        let mut unacked: Option<(tokio::time::Instant, tokio::sync::oneshot::Sender<()>)> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while done.len() < N && tokio::time::Instant::now() < deadline {
            if unacked
                .as_ref()
                .is_some_and(|(at, _)| at.elapsed() >= Duration::from_millis(100))
            {
                let _ = unacked.take().unwrap().1.send(());
            }
            let Ok(Some(out)) = tokio::time::timeout(Duration::from_millis(20), rx.recv()).await
            else {
                continue;
            };
            let frame = match out {
                Out::Frame(frame) | Out::Output(frame, _) => frame,
                Out::FrameThen(frame, written) => {
                    if first_snapshot.insert(frame[1]) {
                        let _ = written.send(());
                    } else {
                        resnapshots += 1;
                        if unacked.is_some() {
                            overlapping += 1;
                            let _ = written.send(());
                        } else {
                            unacked = Some((tokio::time::Instant::now(), written));
                        }
                    }
                    frame
                }
                Out::Text(_) => continue,
            };
            frames += 1;
            // One client stall, once every stream is well underway.
            if frames == 600 {
                // Not reading: the queue fills and the backlog grows past
                // `MAX_CLIENT_QUEUED_BYTES`.
                tokio::time::sleep(Duration::from_millis(1200)).await;
            }
            let slot = frame[1];
            let Some(&i) = slots.get(&slot) else { continue };
            let tail = tails.entry(slot).or_default();
            if frame[0] == TerminalOpcode::Snapshot as u8 {
                *tail = visible_text(&frame[2..]).into_bytes();
            } else if frame[0] == TerminalOpcode::Output as u8 {
                tail.extend_from_slice(&frame[2..]);
            }
            let needle = format!("FAN_{}_END", i * 1000 + 7);
            if tail.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                done.insert(slot);
            }
            let keep = tail.len().saturating_sub(needle.len() + 64);
            tail.drain(..keep);
        }
        r.kill_all();
        assert_eq!(
            done.len(),
            N,
            "only {} of {N} terminals finished",
            done.len()
        );
        assert!(
            resnapshots >= 2,
            "the stall should overflow several streams ({resnapshots})"
        );
        // One stall, one catch-up per stream: a second round means the
        // snapshots themselves backed the client up again, and streams
        // waiting to resnapshot were starved behind the ones still sending.
        assert!(
            resnapshots <= N + N / 4,
            "{resnapshots} resnapshots for {N} streams after a single stall"
        );
        assert_eq!(
            overlapping, 0,
            "{overlapping} of {resnapshots} resnapshots were queued while another was still being written"
        );
    }

    /// A client that stops reading must not hold the terminal: the program
    /// runs to completion, and the client is caught up with a snapshot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stalled_client_does_not_block_the_terminal_and_is_caught_up() {
        let r = registry();
        let info = create(&r, "/tmp");
        let (tx, mut rx) = mpsc::channel(256);
        let mut a = Attachments::new(r.clone(), tx);
        let sub =
            json!({"type":"subscribe_terminal_request","terminalId": info.id,"requestId":"s"});
        let slot = reply(a.request(&sub, true))["slot"].as_u64().unwrap() as u8;
        assert!(a.frame(
            TerminalOpcode::Input,
            slot,
            b"head -c 24000000 /dev/zero | tr '\\0' y; echo; echo STALL_$((6*7))_END\n"
        ));
        // Nobody reads `rx`; the shell still gets through all of it.
        let session = r.session(&info.id).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !session.visible_text().contains("STALL_42_END") {
            assert!(
                std::time::Instant::now() < deadline,
                "terminal blocked on a stalled client"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (_, resnapshots, found) = drain_until(&mut rx, b"STALL_42_END", Duration::ZERO).await;
        r.kill_all();
        assert!(found, "the stalled client was never caught up");
        assert!(
            resnapshots >= 1,
            "catch-up should be a snapshot, not the backlog"
        );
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
        let Some(first) = next_frame(&mut rx_c).await else {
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
        assert!(
            !a.frame(TerminalOpcode::Input, 3, b"x"),
            "unknown slots go upstream"
        );
    }

    #[tokio::test]
    async fn sign_in_terminals_need_no_worker_or_workspace() {
        let home = std::env::temp_dir().join(format!("frogg-login-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.json"),
            r#"{"providerAccounts":{"claude":{"accounts":[
                {"id":"acc","provider":"claude","configDir":"/acct/one"}]}}}"#,
        )
        .unwrap();
        let r = Registry::new(Some(home.clone()));
        let (tx, _rx) = mpsc::channel(16);
        let mut a = Attachments::new(r.clone(), tx);

        let unknown = json!({"type":"create_terminal_request","cwd":"/tmp","providerAccountId":"nope","requestId":"r"});
        assert_eq!(
            reply(a.request(&unknown, false))["error"],
            "Unknown or disabled provider account nope"
        );

        let p = reply(a.request(
            &json!({
                "type": "create_terminal_request", "cwd": "/tmp", "providerAccountId": "acc",
                "command": "/bin/sh", "args": ["-c", "echo DIR=$CLAUDE_CONFIG_DIR; sleep 30"],
                "requestId": "r",
            }),
            false,
        ));
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["terminal"]["workspaceId"], "provider-login");
        let id = p["terminal"]["id"].as_str().unwrap();
        let session = r.session(id).unwrap();
        let mut shown = false;
        for _ in 0..200 {
            shown = session.visible_text().contains("DIR=/acct/one");
            if shown {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(shown, "the account's config dir never reached the terminal");
        r.kill(id);
        std::fs::remove_dir_all(&home).unwrap();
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
    async fn unknown_ids_without_node_answer_like_node() {
        let (tx, _rx) = mpsc::channel(16);
        let mut a = Attachments::new(registry(), tx);
        let p = reply(a.request(
            &json!({"type":"kill_terminal_request","terminalId":"nope","requestId":"r"}),
            false,
        ));
        assert_eq!(
            p,
            json!({"terminalId":"nope","success":true,"requestId":"r"})
        );
        for (title, error) in [(" ", "Title is required"), ("x", "Terminal not found")] {
            let p = reply(a.request(
                &json!({"type":"terminal.rename.request","terminalId":"nope","title":title,"requestId":"r"}),
                false,
            ));
            assert_eq!(p, json!({"requestId":"r","success":false,"error":error}));
        }
        let input = json!({"type":"terminal_input","terminalId":"nope","message":{"type":"input","data":"x"}});
        assert_eq!(a.request(&input, false), Action::Done);
        let unsub = json!({"type":"unsubscribe_terminal_request","terminalId":"nope"});
        assert_eq!(a.request(&unsub, false), Action::Done);
        // With Node, unknown ids still go to it.
        assert_eq!(a.request(&unsub, true), Action::Forward);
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
        assert!(within("/", "/a"));
        #[cfg(windows)]
        {
            assert!(within(r"D:\proj", r"d:/proj/sub"));
            assert!(!within(r"D:\proj", r"C:\proj\sub"));
        }
        let roots = vec!["/a".to_string(), "/a/b".to_string()];
        assert_eq!(owner_root("/a/b/c", &roots).as_deref(), Some("/a/b"));
        assert_eq!(owner_root("/z", &roots), None);
    }
}
