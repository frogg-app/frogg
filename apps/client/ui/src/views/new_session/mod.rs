//! New session (ui-next `NewSession.tsx` + `sessions/create.ts` + `sessions/LaunchFields.tsx`):
//! host, agent or terminal, project (with an inline folder browser that adds the picked folder
//! as a project), worktree isolation and its base branch, provider / model / mode / thinking,
//! provider account and extra CLI flags, the first prompt with attachments, and an optional
//! title. Desktop: a centred cut card; phone: a full-screen sheet.

pub mod launch;
use std::collections::{BTreeMap, HashMap};

use frogg_client_core::protocol::inbound;
use frogg_client_core::{CreateTerminalOptions, DaemonClient, FileUploadInput};
use futures::FutureExt as _;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::components::{
    use_presence, Button, ButtonKind, Ico, Icon, ModelPicker, Seg, Select, SelectOption,
    ThinkingSwitch,
};
use crate::native;
use crate::native::picked::{check_limit, PickedFile};
use crate::state::projects::{self, build, conv, err, Project};
use crate::state::sessions::provider_label;
use crate::state::{Conn, Tool};
use crate::theme::OVERLAY_OUT_MS;
use crate::views::sessions::folder::FolderSheet;

// ---- provider snapshot (local decode of GetProvidersSnapshotResponsePayload) ----

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub is_default: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub is_default: Option<bool>,
    pub thinking_options: Option<Vec<Choice>>,
    pub default_thinking_option_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub authenticated: bool,
    /// Host-stored account preferences; `launchArgs` seeds the flags field.
    pub preferences: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderEntry {
    pub provider: String,
    pub status: String,
    pub enabled: bool,
    pub label: Option<String>,
    pub models: Option<Vec<ModelInfo>>,
    pub modes: Option<Vec<Choice>>,
    pub default_mode_id: Option<String>,
    pub accounts: Option<Vec<Account>>,
    pub default_account_id: Option<String>,
}

/// The pick that maps to the primary config dir when the daemon lists no `default:` account.
pub const PRIMARY_ACCOUNT: &str = "__primary";

/// The account picker for a provider (ui-next `accountChoices`). `None` when the provider has no
/// accounts capability (the snapshot carries no `accounts`). The daemon lists the primary config
/// dir as a `default:` account unless the user removed it; no row is synthesised for it, so a
/// provider can have no accounts. A single option still returns: the row shows read-only.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountChoices {
    /// (value, label, hint)
    pub options: Vec<(String, String, Option<String>)>,
    pub initial: String,
    pub primary: String,
}

pub fn account_choices(entry: &ProviderEntry) -> Option<AccountChoices> {
    let accounts = entry.accounts.as_ref()?;
    let listed = accounts.iter().find(|a| a.id.starts_with("default:"));
    let mut options: Vec<(String, String, Option<String>)> = Vec::new();
    for a in accounts {
        let label = if Some(&a.id) == listed.map(|l| &l.id) && a.name == "default" {
            "Default".to_string()
        } else {
            a.name.clone()
        };
        let hint = (!a.authenticated).then(|| "signed out".to_string());
        options.push((a.id.clone(), label, hint));
    }
    let primary = listed.map_or_else(|| PRIMARY_ACCOUNT.to_string(), |l| l.id.clone());
    let initial = entry
        .default_account_id
        .clone()
        .filter(|d| options.iter().any(|o| &o.0 == d))
        .or_else(|| listed.map(|l| l.id.clone()))
        .or_else(|| options.first().map(|o| o.0.clone()))
        .unwrap_or_else(|| primary.clone());
    Some(AccountChoices {
        options,
        initial,
        primary,
    })
}

/// The create-agent `providerAccountId` for a pick: the primary config dir is `null`; no pick
/// leaves the field out so the daemon uses its active account.
pub fn account_id_for(pick: Option<&str>, primary: &str) -> Option<Value> {
    let pick = pick?;
    Some(if pick == primary {
        Value::Null
    } else {
        pick.into()
    })
}

impl ProviderEntry {
    fn models(&self) -> Vec<ModelInfo> {
        self.models.clone().unwrap_or_default()
    }
    fn modes(&self) -> Vec<Choice> {
        self.modes.clone().unwrap_or_default()
    }
    fn name(&self) -> String {
        self.label
            .clone()
            .unwrap_or_else(|| provider_label(&self.provider))
    }
}

/// How long the first pick waits for a provider listed ahead of the ones that are ready.
const PROVIDER_ORDER_WAIT_MS: i32 = 5_000;
const PROVIDER_POLL_MS: i32 = 1_000;

/// The providers to offer, and what is still missing: the host answers while it is still
/// asking some of them.
#[derive(Debug, Default)]
pub(crate) struct Offered {
    pub ready: Vec<ProviderEntry>,
    /// A provider is still being asked.
    loading: bool,
    /// One listed ahead of the first ready one is, so the default pick may still change.
    first_open: bool,
}

/// The project is the one the sandbox has, on its own checkout, with the agent the owner allowed.
fn sandboxed() -> bool {
    crate::state::guest::on_untracked()
}

fn offered(snapshot: &Value) -> Offered {
    let mut out = Offered::default();
    for e in snapshot["entries"].as_array().into_iter().flatten() {
        let Ok(p) = serde_json::from_value::<ProviderEntry>(e.clone()) else {
            continue;
        };
        match p.status.as_str() {
            "ready" if p.enabled => out.ready.push(p),
            "loading" if p.enabled => {
                out.loading = true;
                out.first_open |= out.ready.is_empty();
            }
            _ => {}
        }
    }
    out
}

pub(crate) async fn read_providers(c: &DaemonClient) -> Result<Offered, String> {
    let snap = c.get_providers_snapshot(None, None).await.map_err(err)?;
    // A sandbox offers what its owner allowed; it is always the active host.
    Ok(offered(&crate::state::guest::limit(conv(&snap)?)))
}

/// One branch of a checkout, as the base picker lists it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BranchRow {
    pub name: String,
    pub has_local: bool,
    pub has_remote: bool,
    pub ahead: u64,
    pub behind: u64,
    /// Folder of the checkout that has this branch out, when one does.
    pub worktree: Option<String>,
}

/// What the repo itself says to start from: its default branch (`baseRef`, which may be
/// `origin/…`) and the branch checked out in the project root.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RepoHeads {
    pub default: Option<String>,
    pub current: Option<String>,
}

fn short_ref(r: &str) -> &str {
    r.strip_prefix("refs/heads/")
        .or_else(|| r.strip_prefix("refs/remotes/origin/"))
        .or_else(|| r.strip_prefix("origin/"))
        .unwrap_or(r)
}

fn folder_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_owned()
}

/// Sort for the picker: the repo default, then the current branch, then the well-known
/// trunks, then published branches, with throwaway agent worktree branches last. Within a
/// group the daemon's order (most recent commit first) is kept.
pub fn order_branches(rows: &mut [BranchRow], heads: &RepoHeads) {
    let default = heads.default.as_deref().map(short_ref);
    let current = heads.current.as_deref();
    rows.sort_by_key(|b| {
        let n = b.name.as_str();
        (
            Some(n) != default,
            Some(n) != current,
            !matches!(n, "main" | "master" | "frogg-next"),
            !b.has_remote,
            n.starts_with("worktree-agent-"),
        )
    });
}

/// The base a new session starts from: the repo default branch, else the current branch,
/// else a well-known trunk, else the first listed.
pub fn default_base(rows: &[BranchRow], heads: &RepoHeads) -> Option<String> {
    let has = |n: &str| rows.iter().any(|b| b.name == n);
    heads
        .default
        .as_deref()
        .map(short_ref)
        .filter(|n| has(n))
        .or_else(|| heads.current.as_deref().filter(|n| has(n)))
        .or_else(|| {
            ["main", "master", "frogg-next"]
                .into_iter()
                .find(|n| has(n))
        })
        .map(str::to_owned)
        .or_else(|| rows.first().map(|b| b.name.clone()))
}

pub fn branch_option(b: &BranchRow) -> SelectOption {
    let parts: Vec<String> = [
        (b.has_remote && !b.has_local).then(|| "remote only".to_string()),
        (b.has_local && b.has_remote).then(|| "published".to_string()),
        (b.has_local && !b.has_remote).then(|| "local".to_string()),
        (b.ahead > 0 || b.behind > 0).then(|| format!("↑{} ↓{}", b.ahead, b.behind)),
        b.worktree.as_ref().map(|w| format!("in {w}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut o = SelectOption::new(&b.name, &b.name);
    o.hint = (!parts.is_empty()).then(|| parts.join(" · "));
    o
}

/// Every local and published branch of a checkout, ordered, plus the default base.
async fn load_branches(
    c: &DaemonClient,
    cwd: &str,
) -> Result<(Vec<SelectOption>, Option<String>, HashMap<String, String>), String> {
    let r = c
        .get_branch_suggestions(cwd, None, Some(200))
        .await
        .map_err(err)?;
    let v: Value = conv(&r)?;
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Err(e.to_owned());
    }
    let details = v["branchDetails"].as_array().cloned().unwrap_or_default();
    let mut rows: Vec<BranchRow> = if details.is_empty() {
        v["branches"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|b| BranchRow {
                        name: b.to_owned(),
                        has_local: true,
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default()
    } else {
        details
            .iter()
            .filter_map(|b| {
                Some(BranchRow {
                    name: b["name"].as_str()?.to_owned(),
                    // Older daemons omit the flags; treat those rows as local.
                    has_local: b["hasLocal"].as_bool().unwrap_or(b["hasRemote"].is_null()),
                    has_remote: b["hasRemote"].as_bool() == Some(true),
                    ahead: b["localAhead"].as_u64().unwrap_or(0),
                    behind: b["localBehind"].as_u64().unwrap_or(0),
                    worktree: None,
                })
            })
            .collect()
    };
    // Repo default / current branch and checked-out worktrees: best effort, the list
    // still works without them.
    let mut heads = RepoHeads::default();
    let mut paths: HashMap<String, String> = HashMap::new();
    if let Ok(s) = c.get_checkout_status(cwd).await {
        let s = s.get("payload").unwrap_or(&s);
        heads.current = s["currentBranch"].as_str().map(str::to_owned);
        heads.default = s["baseRef"].as_str().map(str::to_owned);
        if let Some(cur) = &heads.current {
            let root = s["repoRoot"].as_str().unwrap_or(cwd);
            if let Some(b) = rows.iter_mut().find(|b| &b.name == cur) {
                b.worktree = Some(folder_name(root));
                paths.insert(cur.clone(), root.to_owned());
            }
        }
    }
    if let Ok(w) = c.list_frogg_worktrees(cwd).await {
        let w = w.get("payload").unwrap_or(&w);
        for t in w["worktrees"].as_array().into_iter().flatten() {
            let (Some(branch), Some(path)) = (t["branchName"].as_str(), t["worktreePath"].as_str())
            else {
                continue;
            };
            if let Some(b) = rows.iter_mut().find(|b| b.name == branch) {
                b.worktree.get_or_insert_with(|| folder_name(path));
                paths
                    .entry(branch.to_owned())
                    .or_insert_with(|| path.to_owned());
            }
        }
    }
    order_branches(&mut rows, &heads);
    let base = default_base(&rows, &heads);
    Ok((rows.iter().map(branch_option).collect(), base, paths))
}

/// How a worktree session gets its branch: a new branch off `base`, or the picked branch
/// itself checked out into a fresh worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    BranchOff,
    Checkout,
}

impl StartMode {
    pub fn parse(v: &str) -> Self {
        if v == "checkout" {
            Self::Checkout
        } else {
            Self::BranchOff
        }
    }
}

/// Where a worktree-isolated session runs.
#[derive(Debug, Clone, PartialEq)]
pub enum WorktreePlan {
    /// Ask the daemon for a new worktree (the `worktree` target of `create_agent_request`).
    Create(Value),
    /// The branch is already out in this folder: run the session there instead (git won't
    /// check one branch out twice).
    Open(String),
}

/// Pick the worktree request for a session. `existing` maps branch names to the folder
/// that already has them checked out.
pub fn worktree_plan(
    mode: StartMode,
    new_branch: &str,
    base: &str,
    existing: &HashMap<String, String>,
) -> WorktreePlan {
    match mode {
        StartMode::BranchOff => WorktreePlan::Create(json!({
            "mode": "branch-off",
            "newBranch": new_branch,
            "base": base,
        })),
        StartMode::Checkout => match existing.get(base) {
            Some(path) => WorktreePlan::Open(path.clone()),
            None => WorktreePlan::Create(json!({ "mode": "checkout-branch", "branch": base })),
        },
    }
}

/// A branch name from the title or prompt: lowercase words joined by dashes, at most five.
pub fn slug(text: &str) -> String {
    let s: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let words: Vec<&str> = s.split('-').filter(|w| !w.is_empty()).take(5).collect();
    if words.is_empty() {
        "session".into()
    } else {
        words.join("-")
    }
}

/// Typed flags as SDK extraArgs (ui-next `launch.ts` `parseFlags`): `--x` is a switch,
/// `--x v` and `--x=v` carry a value.
pub fn parse_flags(text: &str) -> Result<BTreeMap<String, Option<String>>, String> {
    let text = text
        .replace(['\u{2014}', '\u{2013}'], "--")
        .replace(['\u{201c}', '\u{201d}'], "\"")
        .replace(['\u{2018}', '\u{2019}'], "'");
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started || !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => cur.push(c),
        }
    }
    if started || !cur.is_empty() {
        tokens.push(cur);
    }
    let mut out = BTreeMap::new();
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if !tok.starts_with("--") || tok.len() < 3 {
            return Err(format!(
                "“{tok}” is not a long flag; write flags as --name or --name value"
            ));
        }
        let (name, val) = match tok.find('=') {
            Some(eq) => (tok[2..eq].to_lowercase(), Some(tok[eq + 1..].to_owned())),
            None => (tok[2..].to_lowercase(), None),
        };
        let ok = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if !ok {
            return Err(format!("“{tok}” is not a flag name"));
        }
        if val.is_some() {
            out.insert(name, val);
            i += 1;
            continue;
        }
        match tokens.get(i + 1) {
            Some(next) if !next.starts_with("--") => {
                out.insert(name, Some(next.clone()));
                i += 2;
            }
            _ => {
                out.insert(name, None);
                i += 1;
            }
        }
    }
    Ok(out)
}

// ---- attachments ----

/// Pictures up to this size go to the model inline.
const INLINE_IMAGE_MAX: u64 = 5 * 1024 * 1024;

#[derive(Clone)]
struct Draft {
    id: u32,
    file: PickedFile,
}

impl Draft {
    /// Small images go to the model inline; everything else is uploaded as a file.
    fn inline_image(&self) -> bool {
        self.file.mime.starts_with("image/") && self.file.size <= INLINE_IMAGE_MAX
    }
}

/// A terminal's start command as create-terminal options. A daemon advertising
/// `terminalStartCommand` gets the raw line and wraps it for its own host shell; an older
/// daemon gets the `sh -c` form, which hands over to the user's shell so the terminal stays
/// open. Empty means a plain shell.
pub fn terminal_command(text: &str, daemon_wraps: bool) -> CreateTerminalOptions {
    let cmd = text.trim();
    if cmd.is_empty() {
        return CreateTerminalOptions::default();
    }
    if daemon_wraps {
        return CreateTerminalOptions {
            start_command: Some(cmd.into()),
            ..Default::default()
        };
    }
    CreateTerminalOptions {
        command: Some("sh".into()),
        args: Some(vec!["-c".into(), format!("{cmd}\nexec \"${{SHELL:-sh}}\"")]),
        ..Default::default()
    }
}

fn base64(bytes: &[u8]) -> String {
    let bin: String = bytes.iter().map(|b| *b as char).collect();
    web_sys::window()
        .and_then(|w| w.btoa(&bin).ok())
        .unwrap_or_default()
}

/// Images ride inline; other files stream to the chosen host first.
async fn prepare(c: &DaemonClient, drafts: &[Draft]) -> Result<(Vec<Value>, Vec<Value>), String> {
    let mut images = Vec::new();
    let mut attachments = Vec::new();
    for d in drafts {
        if d.inline_image() {
            let bytes = d.file.bytes(INLINE_IMAGE_MAX).await?;
            images.push(json!({ "data": base64(&bytes), "mimeType": d.file.mime }));
            continue;
        }
        let read = |start, end| d.file.read(start, end).boxed_local();
        let res = c
            .upload_file_stream(FileUploadInput {
                file_name: d.file.name.clone(),
                mime_type: if d.file.mime.is_empty() {
                    "application/octet-stream".into()
                } else {
                    d.file.mime.clone()
                },
                size: d.file.size,
                modified_at: None,
                chunk_size: None,
                read: &read,
                on_progress: None,
            })
            .await
            .map_err(err)?;
        if let Some(e) = res.error.filter(|e| !e.is_empty()) {
            return Err(e);
        }
        if res.file.is_null() {
            return Err(format!("Could not upload {}", d.file.name));
        }
        attachments.push(res.file);
    }
    Ok((images, attachments))
}

// ---- the sheet ----

#[derive(Clone, Copy)]
struct Form {
    host_id: RwSignal<Option<String>>,
    kind: RwSignal<String>,
    isolation: RwSignal<String>,
    base: RwSignal<String>,
    prompt: RwSignal<String>,
    title: RwSignal<String>,
    /// A terminal's optional start command.
    command: RwSignal<String>,
    busy: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    browsing: RwSignal<bool>,
    projects: RwSignal<Option<Vec<Project>>>,
    project_id: RwSignal<Option<String>>,
    providers: RwSignal<Option<Vec<ProviderEntry>>>,
    provider: RwSignal<Option<String>>,
    model: RwSignal<Option<String>>,
    mode: RwSignal<Option<String>>,
    /// The provider `mode` was last defaulted for.
    mode_provider: RwSignal<Option<String>>,
    thinking: RwSignal<Option<String>>,
    account: RwSignal<Option<String>>,
    flags: RwSignal<String>,
    branches: RwSignal<Option<Vec<SelectOption>>>,
    /// "branch-off" or "checkout" (see [`StartMode`]).
    start: RwSignal<String>,
    /// Branch name to the folder that already has it checked out.
    branch_paths: RwSignal<HashMap<String, String>>,
    drafts: RwSignal<Vec<Draft>>,
    launch: StoredValue<Option<launch::Launch>>,
}

impl Form {
    fn new() -> Self {
        Self {
            host_id: RwSignal::new(None),
            kind: RwSignal::new("agent".into()),
            isolation: RwSignal::new("worktree".into()),
            base: RwSignal::new("main".into()),
            prompt: RwSignal::new(String::new()),
            title: RwSignal::new(String::new()),
            command: RwSignal::new(String::new()),
            busy: RwSignal::new(false),
            error: RwSignal::new(None),
            browsing: RwSignal::new(false),
            projects: RwSignal::new(None),
            project_id: RwSignal::new(None),
            providers: RwSignal::new(None),
            provider: RwSignal::new(None),
            model: RwSignal::new(None),
            mode: RwSignal::new(None),
            mode_provider: RwSignal::new(None),
            thinking: RwSignal::new(None),
            account: RwSignal::new(None),
            flags: RwSignal::new(String::new()),
            branches: RwSignal::new(None),
            start: RwSignal::new("branch-off".into()),
            branch_paths: RwSignal::new(HashMap::new()),
            drafts: RwSignal::new(Vec::new()),
            launch: StoredValue::new(None),
        }
    }

    fn client(&self) -> Option<DaemonClient> {
        let app = crate::state::get();
        match self.host_id.get_untracked() {
            Some(h) => app.conn.client_of(&h),
            None => app.conn.client(),
        }
    }

    fn host_conn(&self) -> Conn {
        let app = crate::state::get();
        match self.host_id.get() {
            Some(h) => app.conn.link(&h).conn,
            None => app.conn.active_link().conn,
        }
    }

    fn project(&self) -> Option<Project> {
        let id = self.project_id.get()?;
        self.projects
            .with(|p| p.as_ref()?.iter().find(|x| x.project_id == id).cloned())
    }

    fn entry(&self) -> Option<ProviderEntry> {
        let p = self.provider.get();
        self.providers.with(|ps| {
            let ps = ps.as_ref()?;
            ps.iter()
                .find(|x| Some(&x.provider) == p.as_ref())
                .or_else(|| ps.first())
                .cloned()
        })
    }

    fn model_info(&self) -> Option<ModelInfo> {
        let m = self.model.get();
        self.entry()?
            .models()
            .into_iter()
            .find(|x| Some(&x.id) == m.as_ref())
    }

    /// A string preference stored on the picked account, e.g. `defaultThinkingOptionId`.
    fn account_pref(&self, key: &str) -> Option<String> {
        let pick = self.account.get();
        self.entry()?
            .accounts?
            .into_iter()
            .find(|a| Some(&a.id) == pick.as_ref())?
            .preferences?
            .get(key)?
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    }

    fn agent(&self) -> bool {
        self.kind.get() == "agent"
    }

    fn is_git(&self) -> bool {
        self.project().is_some_and(|p| p.is_git())
    }

    fn worktree(&self) -> bool {
        !sandboxed() && self.agent() && self.is_git() && self.isolation.get() == "worktree"
    }

    fn branch(&self) -> String {
        let t = self.title.get();
        let p = self.prompt.get();
        slug(if t.trim().is_empty() { &p } else { &t })
    }

    fn plan(&self) -> WorktreePlan {
        self.branch_paths.with(|m| {
            worktree_plan(
                StartMode::parse(&self.start.get()),
                &self.branch(),
                &self.base.get(),
                m,
            )
        })
    }

    fn flags_supported(&self) -> bool {
        !sandboxed()
            && self.entry().is_some_and(|e| e.provider == "claude")
            && self
                .client()
                .is_some_and(|c| c.has_feature("claudeExtraArgs"))
    }

    fn flags_error(&self) -> Option<String> {
        if !self.flags_supported() || self.flags.get().trim().is_empty() {
            return None;
        }
        parse_flags(&self.flags.get()).err()
    }

    fn can_create(&self) -> bool {
        !self.busy.get()
            && self.project().is_some()
            && self.host_conn() == Conn::Online
            && (!self.agent()
                || (!self.prompt.get().trim().is_empty()
                    && self.entry().is_some()
                    && self.flags_error().is_none()))
    }

    fn reset(&self) {
        self.prompt.set(String::new());
        self.title.set(String::new());
        self.command.set(String::new());
        self.drafts.set(Vec::new());
        self.flags.set(String::new());
        self.error.set(None);
    }
}

/// Last thinking option picked per provider, so the next dialog opens on it.
const THINKING_KEY: &str = "frogg-next:new-session-thinking";

/// The provider's last pick, else the last pick on any provider (stored under `*`).
fn last_thinking(provider: &str) -> Vec<String> {
    let m =
        crate::state::storage::get_json::<std::collections::HashMap<String, String>>(THINKING_KEY)
            .unwrap_or_default();
    [m.get(provider), m.get("*")]
        .into_iter()
        .flatten()
        .cloned()
        .collect()
}

fn remember_thinking(provider: &str, id: &str) {
    let mut m: std::collections::HashMap<String, String> =
        crate::state::storage::get_json(THINKING_KEY).unwrap_or_default();
    m.insert(provider.to_string(), id.to_string());
    m.insert("*".to_string(), id.to_string());
    crate::state::storage::set_json(THINKING_KEY, &m);
}

/// Keeps provider, model, mode, thinking and account valid as the snapshot and choices change.
fn keep_choices_valid(f: Form) {
    Effect::new(move |_| {
        let Some(e) = f.entry() else { return };
        if f.provider.get_untracked().as_ref() != Some(&e.provider) {
            f.provider.set(Some(e.provider.clone()));
        }
        let models = e.models();
        let m = f.model.get_untracked();
        if !models.iter().any(|x| Some(&x.id) == m.as_ref()) {
            f.model.set(
                models
                    .iter()
                    .find(|x| x.is_default == Some(true))
                    .or(models.first())
                    .map(|x| x.id.clone()),
            );
        }
        // Settings → Permission modes: the default mode, and Unattended only where allowed.
        let prefs = crate::state::get().prefs;
        prefs.all.track();
        let wt = f.worktree();
        let modes: Vec<Choice> = e
            .modes()
            .into_iter()
            .filter(|x| crate::state::modes::allowed(prefs, &x.id, &x.label, wt))
            .collect();
        let md = f.mode.get_untracked();
        let provider_changed = f.mode_provider.get_untracked().as_ref() != Some(&e.provider);
        if provider_changed || !modes.iter().any(|x| Some(&x.id) == md.as_ref()) {
            f.mode_provider.set(Some(e.provider.clone()));
            f.mode.set(
                crate::state::modes::default_id(
                    prefs,
                    modes.iter().map(|x| (x.id.as_str(), x.label.as_str())),
                    wt,
                )
                .or_else(|| {
                    e.default_mode_id
                        .clone()
                        .filter(|d| modes.iter().any(|x| &x.id == d))
                })
                .or_else(|| modes.first().map(|x| x.id.clone())),
            );
        }
        let a = f.account.get_untracked();
        match account_choices(&e) {
            Some(c) if !c.options.iter().any(|o| Some(&o.0) == a.as_ref()) => {
                f.account.set(Some(c.initial))
            }
            None if a.is_some() => f.account.set(None),
            _ => {}
        }
    });
    Effect::new(move |_| {
        let opts = f
            .model_info()
            .and_then(|m| m.thinking_options.clone().map(|o| (m, o)));
        match opts {
            Some((m, o)) if !o.is_empty() => {
                // The account's default thinking (Settings > Accounts) wins over the last pick and
                // the model default; it is re-applied when the account or model changes.
                let account_default = f
                    .account_pref("defaultThinkingOptionId")
                    .filter(|id| o.iter().any(|x| &x.id == id));
                if let Some(id) = account_default {
                    f.thinking.set(Some(id));
                    return;
                }
                let t = f.thinking.get_untracked();
                if !o.iter().any(|x| Some(&x.id) == t.as_ref()) {
                    // The entry, not `f.provider`: the provider signal may not be set yet on open.
                    let provider = untrack(|| f.entry())
                        .map(|e| e.provider)
                        .unwrap_or_default();
                    f.thinking.set(
                        last_thinking(&provider)
                            .into_iter()
                            .find(|l| o.iter().any(|x| &x.id == l))
                            .or_else(|| m.default_thinking_option_id.clone())
                            .or_else(|| {
                                o.iter()
                                    .find(|x| x.is_default == Some(true))
                                    .map(|x| x.id.clone())
                            })
                            .or_else(|| o.first().map(|x| x.id.clone())),
                    );
                }
            }
            _ => f.thinking.set(None),
        }
    });
}

async fn submit(f: Form) {
    let app = crate::state::get();
    let Some(c) = f.client() else { return };
    let Some(project) = untrack(|| f.project()) else {
        return;
    };
    let agent = untrack(|| f.agent());
    let entry = untrack(|| f.entry());
    let prompt = f.prompt.get_untracked().trim().to_owned();
    if agent && (entry.is_none() || prompt.is_empty()) {
        return;
    }
    f.busy.set(true);
    f.error.set(None);
    let mut cwd = project.project_root_path.clone();
    let plan = untrack(|| f.worktree().then(|| f.plan()));
    if let Some(WorktreePlan::Open(path)) = &plan {
        cwd = path.clone();
    }
    let title = Some(f.title.get_untracked().trim().to_owned()).filter(|t| !t.is_empty());
    let host = f.host_id.get_untracked();
    let res: Result<(), String> = async {
        // A folder listed on this device only: the daemon learns of it now.
        if projects::local::is_local(&project) {
            projects::add_project(&c, &cwd).await?;
        }
        if !agent {
            let launch = terminal_command(
                &f.command.get_untracked(),
                c.has_feature("terminalStartCommand"),
            );
            let r = c
                .create_terminal(
                    &cwd,
                    CreateTerminalOptions {
                        name: title.clone(),
                        ..launch
                    },
                )
                .await
                .map_err(err)?;
            let v: Value = conv(&r)?;
            if let Some(e) = v.get("error").and_then(Value::as_str) {
                return Err(e.to_owned());
            }
            let id = v["terminal"]["id"]
                .as_str()
                .ok_or("Could not start a terminal")?
                .to_owned();
            focus_host(host.as_deref());
            app.ui.set_tool(Tool::Terminals);
            app.ui.open_terminal(Some(id));
            return Ok(());
        }
        let entry = entry.ok_or("No ready agents")?;
        let drafts = f.drafts.get_untracked();
        let (images, attachments) = prepare(&c, &drafts).await?;
        let mut config = json!({
            "provider": entry.provider,
            "cwd": cwd,
        });
        if let Some(m) = f.model.get_untracked() {
            config["model"] = m.into();
        }
        if let Some(m) = f.mode.get_untracked() {
            config["modeId"] = m.into();
        }
        if let Some(t) = f.thinking.get_untracked() {
            remember_thinking(&entry.provider, &t);
            config["thinkingOptionId"] = t.into();
        }
        if let Some(c) = account_choices(&entry) {
            if let Some(v) = account_id_for(f.account.get_untracked().as_deref(), &c.primary) {
                config["providerAccountId"] = v;
            }
        }
        if let Some(t) = &title {
            config["title"] = t.clone().into();
        }
        if let Some(l) = f.launch.get_value() {
            let values = untrack(|| l.feature_values());
            if !values.is_empty() {
                config["featureValues"] = Value::Object(values);
            }
        }
        let flags = f.flags.get_untracked();
        if untrack(|| f.flags_supported()) && !flags.trim().is_empty() {
            let args = parse_flags(&flags)?;
            config["providerOptions"] = json!({ "extraArgs": args });
        }
        // As the classic app does: the daemon records the first prompt itself (and stamps who
        // sent it) only when the create carries a message id.
        let mut req = json!({
            "requestId": "",
            "config": config,
            "initialPrompt": prompt,
            "clientMessageId": c.new_request_id(),
        });
        if !images.is_empty() {
            req["images"] = images.into();
        }
        if !attachments.is_empty() {
            req["attachments"] = attachments.into();
        }
        if let Some(WorktreePlan::Create(target)) = plan {
            req["worktree"] = target;
        }
        let req: inbound::CreateAgentRequest = build(req)?;
        let agent = c.create_agent(&req).await.map_err(err)?;
        focus_host(host.as_deref());
        let id = agent["id"].as_str().unwrap_or_default().to_owned();
        if let (Some(h), Some(s)) = (
            app.hosts.active_id.get_untracked(),
            crate::state::Session::from_entry(&agent, None),
        ) {
            app.agents.by_host.update(|m| {
                let list = m.entry(h).or_default();
                let project = list.get(&id).and_then(|x| x.project.clone());
                list.insert(id.clone(), crate::state::Session { project, ..s });
            });
        }
        app.ui.set_tool(Tool::Sessions);
        app.ui.select(Some(id));
        Ok(())
    }
    .await;
    f.busy.set(false);
    match res {
        Ok(()) => {
            f.reset();
            app.ui.set_new_session(false, None);
        }
        Err(e) => f.error.set(Some(e)),
    }
}

/// The footer line while a create is in flight, so a slow worktree setup doesn't read as a hang.
fn progress_text(agent: bool, worktree: Option<&str>, provider: &str) -> String {
    if !agent {
        return "Opening a terminal…".to_owned();
    }
    let who = if provider.is_empty() {
        "the agent"
    } else {
        provider
    };
    match worktree {
        Some(b) => format!("Creating worktree {b} and starting {who}…"),
        None => format!("Starting {who}…"),
    }
}

/// Makes `host` the active host when it is not already.
fn focus_host(host: Option<&str>) {
    let app = crate::state::get();
    if let Some(h) = host {
        if app.hosts.active_id.get_untracked().as_deref() != Some(h) {
            app.conn.activate(h);
        }
    }
}

#[component]
pub fn NewSession() -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    let open = Signal::derive(move || ui.new_session_open.get());
    let p = use_presence(open, OVERLAY_OUT_MS + 30);
    let f = Form::new();
    f.launch
        .set_value(Some(launch::Launch::new(launch_inputs(f))));
    let close = move || {
        ui.set_new_session(false, None);
        f.error.set(None);
    };
    // Each opening starts on the active host and takes any prompt handed to the sheet.
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        f.host_id.set(app.hosts.active_id.get_untracked());
        if sandboxed() {
            f.kind.set("agent".into());
        }
        if let Some(p) = ui.new_session_project.get_untracked() {
            f.project_id.set(Some(p));
            ui.new_session_project.set(None);
        }
        let seed = ui.new_session_prompt.get_untracked();
        if !seed.is_empty() {
            f.prompt.set(seed);
            ui.new_session_prompt.set(String::new());
        }
    });
    // The chosen host's projects and providers; switching hosts starts the pick over. Keyed on a
    // memo: the host's link changes on every status tick, which would close the folder browser.
    let host_key = Memo::new(move |_| (f.host_id.get(), f.host_conn() == Conn::Online));
    Effect::new(move |_| {
        if !open.get() {
            return;
        }
        let (want, online) = host_key.get();
        f.projects.set(None);
        f.providers.set(None);
        f.browsing.set(false);
        let Some(c) = untrack(|| f.client()).filter(|_| online) else {
            return;
        };
        let c2 = c.clone();
        let want2 = want.clone();
        // A switch while a list is in flight: drop the old host's answer.
        let stale = move |w: &Option<String>| f.host_id.get_untracked() != *w;
        spawn_local(async move {
            let res = projects::list_projects_on(&c).await;
            if stale(&want) {
                return;
            }
            match res {
                Ok(all) => {
                    let ps: Vec<Project> = all
                        .iter()
                        .filter(|p| p.chats != Some(true))
                        .cloned()
                        .collect();
                    // As this device shows the host: pins first, hidden out, local folders in.
                    let host = f.host_id.get_untracked();
                    let mut ps = untrack(|| projects::local::visible(host.as_deref(), &ps));
                    let cur = f.project_id.get_untracked();
                    // Opened from a project's home: keep that project even when the list hides it
                    // (the chats folder, or a project hidden on this device).
                    if let Some(p) = all.iter().find(|p| Some(&p.project_id) == cur.as_ref()) {
                        if !ps.iter().any(|q| q.project_id == p.project_id) {
                            ps.insert(0, p.clone());
                        }
                    }
                    if !ps.iter().any(|p| Some(&p.project_id) == cur.as_ref()) {
                        f.project_id.set(ps.first().map(|p| p.project_id.clone()));
                    }
                    f.projects.set(Some(ps));
                }
                Err(e) => f.error.set(Some(e)),
            }
        });
        spawn_local(async move {
            let mut waited = 0;
            let mut shown = 0;
            loop {
                let res = read_providers(&c2).await;
                if stale(&want2) || !open.get_untracked() {
                    return;
                }
                let now = match res {
                    Ok(now) => now,
                    // A failed re-read leaves what is already on offer.
                    Err(_) if shown > 0 => return,
                    Err(e) => {
                        f.providers.set(Some(Vec::new()));
                        f.error.set(Some(format!("Could not load providers: {e}")));
                        return;
                    }
                };
                let wait = now.loading
                    && (now.ready.is_empty()
                        || (now.first_open && waited < PROVIDER_ORDER_WAIT_MS));
                if !wait && (now.ready.len() > shown || !now.loading) {
                    shown = now.ready.len();
                    f.providers.set(Some(now.ready));
                }
                if !now.loading {
                    return;
                }
                crate::plugins::sandbox::sleep(PROVIDER_POLL_MS).await;
                waited += PROVIDER_POLL_MS;
            }
        });
    });
    // Start from: the picked checkout's branches.
    Effect::new(move |_| {
        f.branches.set(None);
        f.branch_paths.set(HashMap::new());
        if !open.get() || sandboxed() {
            return;
        }
        let Some(p) = f.project().filter(|p| p.is_git()) else {
            return;
        };
        let Some(c) = f.client() else { return };
        spawn_local(async move {
            match load_branches(&c, &p.project_root_path).await {
                Ok((list, default, paths)) => {
                    f.branch_paths.set(paths);
                    // Each load (open or project change) starts from the repo's default.
                    if let Some(d) = default {
                        f.base.set(d);
                    }
                    f.branches.set(Some(list));
                }
                Err(e) => {
                    f.branches.set(Some(Vec::new()));
                    f.error.set(Some(format!("Could not list branches: {e}")));
                }
            }
        });
    });
    keep_choices_valid(f);
    let create = move || {
        if untrack(|| f.can_create()) {
            spawn_local(submit(f));
        }
    };
    crate::shell::modal_stack::use_modal_layer(open, Callback::new(move |_| close()));
    let foot = move || {
        let mut parts = Vec::new();
        if app.hosts.hosts.with(Vec::len) > 1 {
            if let Some(h) = f.host_id.get().and_then(|h| app.hosts.find(&h)) {
                parts.push(h.name);
            }
        }
        if f.worktree() {
            parts.push(match f.plan() {
                WorktreePlan::Open(path) => format!("in {path}"),
                WorktreePlan::Create(_)
                    if StartMode::parse(&f.start.get()) == StartMode::Checkout =>
                {
                    format!("worktree · check out {}", f.base.get())
                }
                WorktreePlan::Create(_) => {
                    format!("worktree · {} from {}", f.branch(), f.base.get())
                }
            });
        } else if let Some(p) = f.project().filter(|_| !sandboxed()) {
            parts.push(format!("in {}", p.project_root_path));
        }
        parts.join(" · ")
    };
    let busy = Signal::derive(move || f.busy.get());
    let foot = move || {
        if f.busy.get() {
            let worktree = (f.agent() && f.worktree())
                .then(|| match f.plan() {
                    WorktreePlan::Create(_)
                        if StartMode::parse(&f.start.get()) == StartMode::Checkout =>
                    {
                        Some(f.base.get())
                    }
                    WorktreePlan::Create(_) => Some(f.branch()),
                    WorktreePlan::Open(_) => None,
                })
                .flatten();
            let provider = f
                .entry()
                .map(|e| e.label.unwrap_or(e.provider))
                .unwrap_or_default();
            return progress_text(f.agent(), worktree.as_deref(), &provider);
        }
        foot()
    };
    let label = move || {
        match (f.agent(), f.busy.get()) {
            (true, false) if sandboxed() => "Start chat",
            (true, false) => "Create session",
            (true, true) => "Creating…",
            (false, false) => "Open terminal",
            (false, true) => "Opening…",
        }
        .to_string()
    };
    view! {
        <Show when=move || p.mounted.get()>
            {move || {
                let phone = app.viewport.phone();
                let closing = p.closing.get();
                if phone {
                    view! {
                        <div class="ns-phone" class:m-sheet-in=!closing class:m-sheet-out=closing>
                            <div class="ns-phone-head">
                                <button class="icon-btn" aria-label="Close" on:click=move |_| close()>
                                    <Icon ico=Ico::X size=20.0 />
                                </button>
                                <span class="t-display ns-heading">{if sandboxed() { "New chat" } else { "New session" }}</span>
                            </div>
                            <div class="ns-phone-content">
                                <Fields f=f phone=true />
                            </div>
                            <div class="ns-phone-foot">
                                <Show when=move || !foot().is_empty()>
                                    <span class="t-mono ns-foot-text">{foot}</span>
                                </Show>
                                <Button
                                    label=Signal::derive(label)
                                    kind=ButtonKind::Primary
                                    grow=true
                                    busy=busy
                                    disabled=Signal::derive(move || !f.can_create())
                                    on_press=Callback::new(move |_| create())
                                />
                            </div>
                        </div>
                    }
                    .into_any()
                } else {
                    view! {
                        <div class="layer ns-layer" class:closing=closing>
                            <div
                                class=move || format!("scrim blur {}", if closing { "m-fade-out" } else { "m-fade-in" })
                                on:click=move |_| close()
                            ></div>
                            <div class=format!("ns-box ns-n3 cut flip {}", if closing { "m-pop-out" } else { "m-rise" }) role="dialog" aria-modal="true">
                                <Fields f=f phone=false on_close=Callback::new(move |_| close()) />
                                <div class="ns-foot">
                                    <span class="t-mono ns-foot-text" role="status" aria-live="polite">{foot}</span>
                                    <Button label="Cancel" on_press=Callback::new(move |_| close()) />
                                    <Button
                                        label=Signal::derive(label)
                                        kind=ButtonKind::Primary
                                        busy=busy
                                        disabled=Signal::derive(move || !f.can_create())
                                        on_press=Callback::new(move |_| create())
                                    />
                                </div>
                            </div>
                        </div>
                    }
                    .into_any()
                }
            }}
        </Show>
    }
}

/// A labelled row: label left and control right on wide layouts, stacked on phones.
/// The launch fields' inputs, built once per form.
fn launch_inputs(f: Form) -> launch::Inputs {
    let app = crate::state::get();
    let host = Memo::new(move |_| {
        let h = f.host_id.get();
        let online = match &h {
            Some(h) => app.conn.link(h).conn,
            None => app.conn.active_link().conn,
        } == Conn::Online;
        (h, online)
    });
    let provider = Memo::new(move |_| f.agent().then(|| f.provider.get()).flatten());
    let root = Memo::new(move |_| f.project().map(|p| p.project_root_path));
    let account_args = Memo::new(move |_| {
        let pick = f.account.get();
        f.entry()
            .and_then(|e| e.accounts)
            .unwrap_or_default()
            .into_iter()
            .find(|a| Some(&a.id) == pick.as_ref())
            .and_then(|a| a.preferences)
            .and_then(|p| p.get("launchArgs").cloned())
            .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
            .unwrap_or_default()
    });
    launch::Inputs {
        host,
        provider,
        root,
        account_args: account_args.into(),
        flags: f.flags,
        flags_on: Signal::derive(move || f.flags_supported()),
    }
}

fn launch_row(label: String, phone: bool, body: AnyView) -> AnyView {
    view! { <Row label=label phone=phone>{body}</Row> }.into_any()
}

#[component]
fn Row(#[prop(into)] label: Signal<String>, phone: bool, children: Children) -> impl IntoView {
    view! {
        <div class=if phone { "ns-field phone" } else { "ns-field" }>
            <span class="ns-label">{move || label.get()}</span>
            <div class="ns-body">{children()}</div>
        </div>
    }
}

fn opts(list: Vec<(String, String, Option<String>)>) -> Vec<SelectOption> {
    list.into_iter()
        .map(|(v, l, h)| {
            let mut o = SelectOption::new(v, l);
            o.hint = h;
            o
        })
        .collect()
}

/// Sentinel value for the Account dropdown's "add" entry; never a real account id.
const ADD_ACCOUNT: &str = "\u{0}add-account";

fn opt_signal(s: RwSignal<Option<String>>) -> Signal<String> {
    Signal::derive(move || s.get().unwrap_or_default())
}

/// Sets thinking and remembers it straight away, so a cancelled dialog still keeps the pick.
fn thinking_set(f: Form) -> Callback<String> {
    Callback::new(move |v: String| {
        if let Some(e) = untrack(|| f.entry()) {
            remember_thinking(&e.provider, &v);
        }
        f.thinking.set(Some(v));
    })
}

fn opt_set(s: RwSignal<Option<String>>) -> Callback<String> {
    Callback::new(move |v: String| s.set(Some(v)))
}

#[component]
fn Fields(f: Form, phone: bool, #[prop(optional)] on_close: Option<Callback<()>>) -> impl IntoView {
    let on_close = on_close.unwrap_or(Callback::new(|_| ()));
    let app = crate::state::get();
    let host_options = move || {
        let active = app.hosts.active_id.get();
        app.hosts
            .hosts
            .get()
            .into_iter()
            .map(|h| {
                let link = if Some(&h.id) == active.as_ref() {
                    app.conn.active_link()
                } else {
                    app.conn.link(&h.id)
                };
                let state = match link.conn {
                    Conn::Online => "connected",
                    Conn::Connecting => "connecting…",
                    Conn::Offline => "offline",
                };
                (
                    h.id.clone(),
                    h.name.clone(),
                    Some(format!("{} · {state}", h.endpoint)),
                )
            })
            .collect::<Vec<_>>()
    };
    let kinds = vec![
        ("agent".to_string(), "Agent".to_string()),
        ("terminal".to_string(), "Terminal".to_string()),
    ];
    let isolations = StoredValue::new(vec![
        ("worktree".to_string(), "New worktree".to_string()),
        ("local".to_string(), "Local checkout".to_string()),
    ]);
    let host_signal = Signal::derive(move || f.host_id.get().unwrap_or_default());
    // Picking an offline host dials it once (a network change left it offline), so nobody has to
    // open Hosts first. The select shows "connecting…" meanwhile and "offline" if it fails again.
    let pick_host = Callback::new(move |id: String| {
        f.host_id.set(Some(id.clone()));
        app.conn.retry_once(&id);
    });
    let project_paths = Signal::derive(move || {
        f.projects
            .get()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.project_root_path)
            .collect::<Vec<_>>()
    });
    let pick = RwSignal::new(None::<String>);
    let pick_cwd = RwSignal::new(None::<String>);
    let adding = RwSignal::new(false);
    let pick_err = RwSignal::new(None::<String>);
    let use_folder = move || {
        let Some(folder) = pick.get_untracked().or_else(|| pick_cwd.get_untracked()) else {
            return;
        };
        let Some(c) = f.client() else { return };
        adding.set(true);
        pick_err.set(None);
        spawn_local(async move {
            let res = async {
                projects::add_project(&c, &folder).await?;
                projects::list_projects_on(&c).await
            }
            .await;
            adding.set(false);
            match res {
                Ok(ps) => {
                    let ps: Vec<Project> =
                        ps.into_iter().filter(|p| p.chats != Some(true)).collect();
                    if let Some(hit) = ps.iter().find(|p| p.project_root_path == folder) {
                        f.project_id.set(Some(hit.project_id.clone()));
                    }
                    f.projects.set(Some(ps));
                    f.browsing.set(false);
                }
                Err(e) => pick_err.set(Some(e)),
            }
        });
    };
    // Drops the files over the device's limit, saying why.
    let within_limit = move |mut files: Vec<PickedFile>| {
        files.retain(|x| match check_limit(&x.name, x.size) {
            Ok(()) => true,
            Err(e) => {
                f.error.set(Some(e));
                false
            }
        });
        files
    };
    // Pasted or dropped pictures and files join the drafts (ui-next 268ce86e).
    let add_drafts = move |files: Vec<web_sys::File>| {
        spawn_local(async move {
            let files = within_limit(crate::views::chat::composer::read_files(files).await);
            f.drafts.update(|d| {
                let base = d.iter().map(|x| x.id).max().unwrap_or(0);
                for (next, file) in (base + 1..).zip(files) {
                    if !d
                        .iter()
                        .any(|x| x.file.name == file.name && x.file.size == file.size)
                    {
                        d.push(Draft { id: next, file });
                    }
                }
            });
        });
    };
    let attach = move || {
        spawn_local(async move {
            match native::pick_files(true).await {
                Ok(files) => f.drafts.update(|d| {
                    let base = d.iter().map(|x| x.id).max().unwrap_or(0);
                    for (next, file) in (base + 1..).zip(within_limit(files)) {
                        d.push(Draft { id: next, file });
                    }
                }),
                Err(e) => f.error.set(Some(e)),
            }
        });
    };
    let width = move |w: u32| {
        if phone {
            "100%".to_string()
        } else {
            format!("{w}px")
        }
    };
    let kinds = StoredValue::new(kinds);
    let host_select = move || {
        view! {
            <div class="ns-select ns-host" style=format!("width:{}", width(240))>
                {move || view! {
                    <Select options=opts(host_options()) value=host_signal on_change=pick_host />
                }}
            </div>
        }
        .into_any()
    };
    let sandboxed = sandboxed();
    let many_hosts = move || !sandboxed && app.hosts.hosts.with(|h| h.len() > 1);
    let kind_seg = move || {
        view! { <Seg options=kinds.get_value() value=f.kind on_change=Callback::new(move |v| f.kind.set(v)) /> }
            .into_any()
    };
    let start_browse = move || {
        pick.set(None);
        pick_err.set(None);
        f.browsing.set(true);
    };
    let project_select = move || {
        view! {
            {move || {
                let o = opts(
                    f.projects
                        .get()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| (p.project_id.clone(), p.name(), Some(p.project_root_path.clone())))
                        .collect(),
                );
                let placeholder = if f.host_conn() == Conn::Connecting {
                    "Connecting to host…"
                } else if f.host_conn() != Conn::Online {
                    "Host offline"
                } else if f.projects.with(Option::is_some) {
                    "No projects yet"
                } else {
                    "Loading projects…"
                };
                view! { <Select options=o value=opt_signal(f.project_id) on_change=opt_set(f.project_id) placeholder=placeholder /> }
            }}
        }
        .into_any()
    };
    let browser = move || {
        // Folder browser B1: a sheet stacked over this dialog (views/sessions/folder.rs).
        view! {
            {move || {
                let host = f.host_id.get();
                let from = untrack(|| f.project()).map(|p| p.project_root_path);
                let cancel = Callback::new(move |_| f.browsing.set(false));
                let select = Callback::new(move |_| use_folder());
                let open = Signal::derive(move || f.browsing.get());
                match from {
                    Some(from) => view! { <FolderSheet open=open picked=pick cwd=pick_cwd host_id=host from=from project_paths=project_paths busy=adding error=pick_err on_cancel=cancel on_select=select /> }.into_any(),
                    None => view! { <FolderSheet open=open picked=pick cwd=pick_cwd host_id=host project_paths=project_paths busy=adding error=pick_err on_cancel=cancel on_select=select /> }.into_any(),
                }
            }}
        }
        .into_any()
    };
    let isolation_seg = move |short: bool| {
        let o = if short {
            vec![
                ("worktree".to_string(), "Worktree".to_string()),
                ("local".to_string(), "Local".to_string()),
            ]
        } else {
            isolations.get_value()
        };
        view! { <Seg options=o value=f.isolation on_change=Callback::new(move |v| f.isolation.set(v)) /> }.into_any()
    };
    let branch_row = move || {
        view! {
            <div class="ns-branch-row">
                <Seg
                    options=vec![
                        ("branch-off".to_string(), "Branch off".to_string()),
                        ("checkout".to_string(), "Check out".to_string()),
                    ]
                    value=f.start
                    on_change=Callback::new(move |v| f.start.set(v))
                />
                <Icon ico=Ico::GitBranch size=13.0 class="faint" />
                <div class="ns-select" style=format!("width:{}", width(240))>
                    {move || {
                        let mut list = f.branches.get().unwrap_or_default();
                        let base = f.base.get();
                        if !list.iter().any(|b| b.value == base) {
                            list.insert(0, SelectOption::new(base.clone(), base));
                        }
                        let placeholder = if f.branches.with(Option::is_some) { "No branches" } else { "Loading branches…" };
                        view! { <Select options=list value=f.base on_change=Callback::new(move |v| f.base.set(v)) mono=true searchable=true placeholder=placeholder /> }
                    }}
                </div>
                {move || match f.plan() {
                    WorktreePlan::Open(path) => Some(view! {
                        <span class="faint ns-branch-note" title=path.clone()>
                            {format!("Already checked out in {}: opens there", folder_name(&path))}
                        </span>
                    }),
                    WorktreePlan::Create(_) => None,
                }}
            </div>
        }
        .into_any()
    };
    // The prompt card; on wide layouts the per-run agent choices ride in its footer as chips.
    let prompt_box = move || {
        view! {
            <div class="ns-prompt" class:ns-prompt-grow=!phone>
                <Show when=move || f.drafts.with(|d| !d.is_empty())>
                    <div class="ns-chips">
                        <For
                            each=move || f.drafts.get()
                            key=|d| d.id
                            children=move |d| {
                                let id = d.id;
                                let ico = if d.file.mime.starts_with("image/") { Ico::Image } else { Ico::FileText };
                                view! {
                                    <span class="ns-chip">
                                        <Icon ico=ico size=12.0 class="muted" />
                                        <span class="t-mono ns-chip-name">{d.file.name.clone()}</span>
                                        <button class="icon-btn" aria-label=format!("Remove {}", d.file.name) on:click=move |_| f.drafts.update(|x| x.retain(|y| y.id != id))>
                                            <Icon ico=Ico::X size=11.0 />
                                        </button>
                                    </span>
                                }
                            }
                        />
                    </div>
                </Show>
                <textarea
                    class="ns-prompt-in"
                    class:phone=phone
                    autofocus=!phone
                    placeholder="What should the agent do?"
                    prop:value=move || f.prompt.get()
                    on:input=move |ev| f.prompt.set(event_target_value(&ev))
                    on:keydown=move |ev| {
                        // Same keys as the chat composer: Enter creates, Shift/Ctrl/⌘+Enter is a new line.
                        if crate::views::chat::composer::enter_sends(&ev) {
                            ev.prevent_default();
                            if untrack(|| f.can_create()) {
                                spawn_local(submit(f));
                            }
                        }
                    }
                    on:paste=move |ev| {
                        let files = crate::views::chat::composer::paste_pictures(&ev);
                        if !files.is_empty() {
                            ev.prevent_default();
                            add_drafts(files);
                        }
                    }
                    on:dragover=move |ev: leptos::ev::DragEvent| ev.prevent_default()
                    on:drop=move |ev: leptos::ev::DragEvent| {
                        let files = crate::views::chat::composer::transfer_files(ev.as_ref(), "dataTransfer");
                        if !files.is_empty() {
                            ev.prevent_default();
                            add_drafts(files);
                        }
                    }
                ></textarea>
                <div class="ns-prompt-foot">
                    <button class="ns-attach" aria-label="Attach files" title="Attach files" on:click=move |_| attach()>
                        <Icon ico=Ico::Paperclip size=14.0 />
                        {phone.then(|| view! { <span>"Attach"</span> })}
                    </button>
                    {(!phone).then(|| view! {
                        <AgentChips f=f />
                    })}
                </div>
            </div>
        }
        .into_any()
    };
    let error_box = move || {
        view! {
            {move || f.error.get().map(|e| view! {
                <div class="ns-error">
                    <span class="ns-error-head">{if f.agent() { "Could not create the session" } else { "Could not start the terminal" }}</span>
                    <span class="t-mono ns-error-text">{e}</span>
                </div>
            })}
        }
        .into_any()
    };
    let command_input = move || {
        view! {
            <input
                class="input t-mono ns-command"
                placeholder="npm run dev"
                spellcheck="false"
                autocomplete="off"
                prop:value=move || f.command.get()
                on:input=move |ev| f.command.set(event_target_value(&ev))
            />
        }
        .into_any()
    };
    if !phone {
        let extras = RwSignal::new(false);
        return view! {
            <div class="ns-strip">
                <span class="t-display ns-heading">{if sandboxed { "New chat" } else { "New session" }}</span>
                <Show when=many_hosts>{host_select()}</Show>
                {(!sandboxed).then(kind_seg)}
                <span class="grow1"></span>
                <Show when=move || f.agent()>
                    <input
                        class="ns-title"
                        placeholder="Title (optional)"
                        prop:value=move || f.title.get()
                        on:input=move |ev| f.title.set(event_target_value(&ev))
                    />
                </Show>
                {move || crate::state::keymap::hint(crate::state::keymap::Action::NewSession).map(|k| view! { <span class="t-mono ns-kbd">{k}</span> })}
                <button class="icon-btn" aria-label="Close" on:click=move |_| on_close.run(())>
                    <Icon ico=Ico::X size=16.0 />
                </button>
            </div>
            <div class="ns-split" class:solo=sandboxed>
                <div class="ns-main">
                    {browser()}
                    <Show when=move || f.agent()>{prompt_box()}</Show>
                    <Show when=move || !f.agent()>
                        <div class="ns-term">
                            <span class="t-label">"Start command (optional)"</span>
                            {command_input()}
                            <span class="t-mono ns-hint">"Leave empty for a plain shell in the workspace."</span>
                        </div>
                        <input
                            class="input ns-name ns-term-name"
                            placeholder="Name (optional)"
                            prop:value=move || f.title.get()
                            on:input=move |ev| f.title.set(event_target_value(&ev))
                        />
                    </Show>
                    {error_box()}
                </div>
                {(!sandboxed).then(|| view! { <div class="ns-side">
                    <div class="ns-card cut">
                        <span class="t-label">"Workspace"</span>
                        <Row label="Project" phone=false>
                            <div class="ns-project-row">
                                <div class="ns-select">{project_select()}</div>
                                <button
                                    class="icon-btn ns-iconbox"
                                    aria-label="Choose folder"
                                    title="Choose folder…"
                                    disabled=move || f.browsing.get() || f.host_conn() != Conn::Online
                                    on:click=move |_| start_browse()
                                >
                                    <Icon ico=Ico::Folder size=14.0 />
                                </button>
                            </div>
                        </Row>
                        <Show when=move || f.agent() && f.is_git()>
                            <Row label="Isolation" phone=false>{isolation_seg(true)}</Row>
                        </Show>
                        <Show when=move || f.worktree()>
                            <Row label="From" phone=false>{branch_row()}</Row>
                        </Show>
                    </div>
                    <Show when=move || f.agent()>
                        <span class="grow1"></span>
                        <button class="ns-attach ns-extras-btn" on:click=move |_| extras.update(|x| *x = !*x)>
                            {move || if extras.get() { "− Extra flags" } else { "+ Extra flags" }}
                        </button>
                        <Show when=move || extras.get() || !f.flags.get().trim().is_empty()>
                            <div class="ns-extras">
                                <AgentFields f=f phone=true extras_only=true />
                            </div>
                        </Show>
                    </Show>
                </div> })}
            </div>
        }
        .into_any();
    }
    view! {
        <Show when=many_hosts>
            <Row label="Host" phone=phone>{host_select()}</Row>
        </Show>
        {(!sandboxed).then(|| view! { <Row label="Type" phone=phone>{kind_seg()}</Row>
        <Row label="Project" phone=phone>
            <div class="ns-project-row" class:phone=phone>
                <div class="ns-select" style=format!("width:{}", width(260))>{project_select()}</div>
                <Show when=move || !f.browsing.get() && f.host_conn() == Conn::Online>
                    <Button label="Choose folder…" on_press=Callback::new(move |_| start_browse()) />
                </Show>
            </div>
        </Row>
        {browser()}
        <Show when=move || f.agent() && f.is_git()>
            <Row label="Isolation" phone=phone>{isolation_seg(false)}</Row>
        </Show> })}
        <Show when=move || f.worktree()>
            <Row label="Start from" phone=phone>{branch_row()}</Row>
        </Show>
        <Show when=move || f.agent()>
            <AgentFields f=f phone=phone extras_only=false />
        </Show>
        <Show when=move || f.agent()>{prompt_box()}</Show>
        <Show when=move || !f.agent()>
            <Row label="Start command" phone=phone>{command_input()}</Row>
        </Show>
        <Row label=Signal::derive(move || if f.agent() { "Title" } else { "Name" }.to_string()) phone=phone>
            <input
                class="input ns-name"
                placeholder=move || if f.agent() { "Optional — named from the prompt otherwise" } else { "Optional" }
                prop:value=move || f.title.get()
                on:input=move |ev| f.title.set(event_target_value(&ev))
            />
        </Row>
        {error_box()}
    }
    .into_any()
}

#[component]
fn AgentFields(f: Form, phone: bool, extras_only: bool) -> impl IntoView {
    let width = move |w: u32| {
        if phone {
            "100%".to_string()
        } else {
            format!("{w}px")
        }
    };
    let provider_options = move || {
        opts(
            f.providers
                .get()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.provider.clone(), p.name(), None))
                .collect(),
        )
    };
    let model_options = move || {
        opts(
            f.entry()
                .map(|e| e.models())
                .unwrap_or_default()
                .into_iter()
                .map(|m| (m.id, m.label, None))
                .collect(),
        )
    };
    let mode_options = move || {
        opts(
            f.entry()
                .map(|e| e.modes())
                .unwrap_or_default()
                .into_iter()
                .filter(|m| {
                    crate::state::modes::allowed(
                        crate::state::get().prefs,
                        &m.id,
                        &m.label,
                        f.worktree(),
                    )
                })
                .map(|m| (m.id, m.label, m.description))
                .collect(),
        )
    };
    let thinking_options = move || {
        opts(
            f.model_info()
                .and_then(|m| m.thinking_options)
                .unwrap_or_default()
                .into_iter()
                .map(|m| (m.id, m.label, m.description))
                .collect(),
        )
    };
    let account_choices_now = Memo::new(move |_| {
        f.entry()
            .filter(|_| !sandboxed())
            .as_ref()
            .and_then(account_choices)
    });
    let account_options = move || {
        opts(
            account_choices_now
                .get()
                .map(|c| c.options)
                .unwrap_or_default(),
        )
    };
    let add_account = move |_: ()| {
        let ui = crate::state::get().ui;
        ui.new_session_open.set(false);
        ui.set_tool(Tool::Settings);
        ui.open_settings(Some("accounts".to_owned()));
    };
    let provider_select = move || {
        view! {
            <div class="ns-select" style=format!("width:{}", width(150))>
                {move || {
                    let options = provider_options();
                    if options.is_empty() {
                        let text = if f.providers.with(Option::is_some) { "No ready agents" } else { "Loading agents…" };
                        return view! { <span class="ns-select-empty">{text}</span> }.into_any();
                    }
                    view! { <Select options=options value=opt_signal(f.provider) on_change=opt_set(f.provider) /> }.into_any()
                }}
            </div>
        }
    };
    let model_select = move || {
        view! {
            <Show when=move || !model_options().is_empty()>
                <div class="ns-select" style=format!("width:{}", width(170))>
                    {move || view! { <ModelPicker groups=vec![(f.entry().map(|e| e.name()).unwrap_or_default(), model_options())] value=opt_signal(f.model) on_change=opt_set(f.model) /> }}
                </div>
            </Show>
        }
    };
    let mode_select = move || {
        view! {
            <Show when=move || !mode_options().is_empty()>
                <div class="ns-select" style=format!("width:{}", width(150))>
                    {move || view! { <Select options=mode_options() value=opt_signal(f.mode) on_change=opt_set(f.mode) /> }}
                </div>
            </Show>
        }
    };
    view! {
        {(!extras_only).then(|| view! {
            <Row label="Agent" phone=phone>{provider_select()}</Row>
            <Show when=move || !model_options().is_empty()>
                <Row label="Model" phone=phone>{model_select()}</Row>
            </Show>
            <Show when=move || !mode_options().is_empty()>
                <Row label="Mode" phone=phone>{mode_select()}</Row>
            </Show>
            <Show when=move || !thinking_options().is_empty()>
                <Row label="Thinking" phone=phone>
                    <div class="ns-select" style=format!("width:{}", width(170))>
                        {move || view! { <Select options=thinking_options() value=opt_signal(f.thinking) on_change=thinking_set(f) /> }}
                    </div>
                </Row>
            </Show>
        })}
        <Show when=move || account_choices_now.with(Option::is_some)>
            <Row label="Account" phone=phone>
                <div class="ns-select" style=format!("width:{}", width(220))>
                    {move || {
                        let mut o = account_options();
                        let first = o.first().map(|x| x.value.clone()).unwrap_or_default();
                        o.push(SelectOption::new(ADD_ACCOUNT, "Add or sign in to another account…"));
                        let value = Signal::derive(move || f.account.get().unwrap_or_else(|| first.clone()));
                        let on_change = Callback::new(move |v: String| {
                            if v == ADD_ACCOUNT { add_account(()) } else { f.account.set(Some(v)) }
                        });
                        view! { <Select options=o value=value on_change=on_change /> }
                    }}
                </div>
            </Row>
        </Show>
        <Show when=move || f.flags_supported()>
            <Row label="Extra flags" phone=phone>
                <div class="ns-flags" style=format!("width:{}", width(330))>
                    <input
                        class="input t-mono"
                        placeholder="--add-dir /path --chrome"
                        spellcheck="false"
                        autocomplete="off"
                        prop:value=move || f.flags.get()
                        on:input=move |ev| f.flags.set(launch::plain_flags(&event_target_value(&ev)))
                    />
                    {move || f.flags_error().map(|e| view! { <span class="field-err">{e}</span> })}
                </div>
            </Row>
        </Show>
        // The host runs Claude but its daemon predates extra flags: say why the field is missing.
        <Show when=move || {
            !sandboxed()
                && f.entry().is_some_and(|e| e.provider == "claude")
                && f.host_conn() == Conn::Online
                && f.client().is_some_and(|c| !c.has_feature("claudeExtraArgs"))
        }>
            <Row label="Extra flags" phone=phone>
                <span class="ns-gate-hint">"This host's daemon is too old for extra flags. Update it in Settings › Daemon."</span>
            </Row>
        </Show>
        {f.launch.get_value().filter(|_| !sandboxed()).map(|l| view! {
            <launch::LaunchFeatures launch=l phone=phone row=launch_row />
        })}
    }
}

/// Provider, model, mode and thinking as compact chip selects in the prompt footer (wide layouts).
#[component]
fn AgentChips(f: Form) -> impl IntoView {
    let accounts = Memo::new(move |_| {
        f.entry()
            .filter(|_| !sandboxed())
            .as_ref()
            .and_then(account_choices)
    });
    let providers = move || {
        opts(
            f.providers
                .get()
                .unwrap_or_default()
                .into_iter()
                .map(|p| (p.provider.clone(), p.name(), None))
                .collect(),
        )
    };
    let models = move || {
        opts(
            f.entry()
                .map(|e| e.models())
                .unwrap_or_default()
                .into_iter()
                .map(|m| (m.id, m.label, None))
                .collect(),
        )
    };
    let modes = move || {
        opts(
            f.entry()
                .map(|e| e.modes())
                .unwrap_or_default()
                .into_iter()
                .filter(|m| {
                    crate::state::modes::allowed(
                        crate::state::get().prefs,
                        &m.id,
                        &m.label,
                        f.worktree(),
                    )
                })
                .map(|m| (m.id, m.label, m.description))
                .collect(),
        )
    };
    let thinking = move || {
        opts(
            f.model_info()
                .and_then(|m| m.thinking_options)
                .unwrap_or_default()
                .into_iter()
                .map(|m| (m.id, m.label, m.description))
                .collect(),
        )
    };
    view! {
        <div class="ns-chip-sel" title="Agent">
            {move || {
                let options = providers();
                if options.is_empty() {
                    let text = if f.providers.with(Option::is_some) { "No ready agents" } else { "Loading agents…" };
                    return view! { <span class="ns-select-empty">{text}</span> }.into_any();
                }
                view! { <Select options=options value=opt_signal(f.provider) on_change=opt_set(f.provider) chip=true /> }.into_any()
            }}
        </div>
        <Show when=move || accounts.with(Option::is_some)>
            <div class="ns-chip-sel" title="Account">
                {move || {
                    let mut o = opts(accounts.get().map(|c| c.options).unwrap_or_default());
                    let first = o.first().map(|x| x.value.clone()).unwrap_or_default();
                    o.push(SelectOption::new(ADD_ACCOUNT, "Add or sign in to another account…"));
                    let value = Signal::derive(move || f.account.get().unwrap_or_else(|| first.clone()));
                    let on_change = Callback::new(move |v: String| {
                        if v == ADD_ACCOUNT {
                            let ui = crate::state::get().ui;
                            ui.new_session_open.set(false);
                            ui.set_tool(Tool::Settings);
                            ui.open_settings(Some("accounts".to_owned()));
                        } else {
                            f.account.set(Some(v))
                        }
                    });
                    view! { <Select options=o value=value on_change=on_change chip=true /> }
                }}
            </div>
        </Show>
        <Show when=move || !models().is_empty()>
            <div class="ns-chip-sel model" title="Model">
                {move || {
                    // "Extended thinking" sets the same level as the Thinking chip.
                    let default = f.model_info().and_then(|m| m.default_thinking_option_id);
                    let think = ThinkingSwitch::new(&thinking(), default.as_deref(), opt_signal(f.thinking), thinking_set(f));
                    view! { <ModelPicker groups=vec![(f.entry().map(|e| e.name()).unwrap_or_default(), models())] value=opt_signal(f.model) on_change=opt_set(f.model) chip=true thinking=think /> }
                }}
            </div>
        </Show>
        <Show when=move || !modes().is_empty()>
            <div class="ns-chip-sel" title="Mode">
                {move || view! { <Select options=modes() value=opt_signal(f.mode) on_change=opt_set(f.mode) chip=true /> }}
            </div>
        </Show>
        <Show when=move || !thinking().is_empty()>
            <div class="ns-chip-sel" title="Thinking">
                {move || view! { <Select options=thinking() value=opt_signal(f.thinking) on_change=thinking_set(f) chip=true /> }}
            </div>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::{
        account_choices, account_id_for, progress_text, Account, ProviderEntry, PRIMARY_ACCOUNT,
    };

    #[test]
    fn providers_are_offered_while_others_are_still_asked() {
        let entry = |id: &str, status: &str| serde_json::json!({ "provider": id, "status": status, "enabled": true });
        let read = |entries: Vec<Value>| offered(&serde_json::json!({ "entries": entries }));
        let o = read(vec![entry("claude", "ready"), entry("codex", "loading")]);
        assert_eq!((o.ready.len(), o.loading, o.first_open), (1, true, false));
        let o = read(vec![entry("claude", "loading"), entry("codex", "ready")]);
        assert_eq!((o.ready.len(), o.loading, o.first_open), (1, true, true));
        let o = read(vec![entry("claude", "error"), entry("codex", "ready")]);
        assert_eq!((o.ready.len(), o.loading, o.first_open), (1, false, false));
    }

    #[test]
    fn progress_names_the_worktree_and_agent() {
        assert_eq!(
            progress_text(true, Some("spin-up-a-dev-server"), "Claude"),
            "Creating worktree spin-up-a-dev-server and starting Claude…"
        );
        assert_eq!(progress_text(true, None, "Codex"), "Starting Codex…");
        assert_eq!(progress_text(true, None, ""), "Starting the agent…");
        assert_eq!(
            progress_text(false, Some("x"), "Claude"),
            "Opening a terminal…"
        );
    }

    fn acct(id: &str, name: &str) -> Account {
        Account {
            id: id.into(),
            name: name.into(),
            authenticated: true,
            preferences: None,
        }
    }

    #[test]
    fn account_row_needs_the_capability() {
        assert_eq!(account_choices(&ProviderEntry::default()), None);
    }

    #[test]
    fn empty_account_list_offers_no_default() {
        let e = ProviderEntry {
            accounts: Some(vec![]),
            ..Default::default()
        };
        let c = account_choices(&e).unwrap();
        assert!(c.options.is_empty());
        assert_eq!(c.initial, PRIMARY_ACCOUNT);
    }

    #[test]
    fn one_extra_account_gives_two_choices_and_active_initial() {
        let e = ProviderEntry {
            accounts: Some(vec![acct("work", "work")]),
            default_account_id: Some("work".into()),
            ..Default::default()
        };
        let c = account_choices(&e).unwrap();
        assert_eq!(c.options.len(), 1);
        assert_eq!(c.initial, "work");
        assert_eq!(
            account_id_for(Some("work"), &c.primary),
            Some("work".into())
        );
        assert_eq!(
            account_id_for(Some(PRIMARY_ACCOUNT), &c.primary),
            Some(serde_json::Value::Null)
        );
        assert_eq!(account_id_for(None, &c.primary), None);
    }

    #[test]
    fn listed_default_account_is_not_duplicated() {
        let e = ProviderEntry {
            accounts: Some(vec![acct("default:claude", "default")]),
            ..Default::default()
        };
        let c = account_choices(&e).unwrap();
        assert_eq!(c.options.len(), 1);
        assert_eq!(c.options[0].1, "Default");
        assert_eq!(c.primary, "default:claude");
    }
    use super::*;

    #[test]
    fn terminal_commands() {
        let plain = terminal_command("  ", true);
        assert!(plain.command.is_none() && plain.start_command.is_none());
        let raw = terminal_command(" npm run dev ", true);
        assert_eq!(raw.start_command.as_deref(), Some("npm run dev"));
        assert!(raw.command.is_none() && raw.args.is_none());
        let legacy = terminal_command(" npm run dev ", false);
        assert_eq!(legacy.command.as_deref(), Some("sh"));
        assert!(legacy.start_command.is_none());
        assert_eq!(
            legacy.args.unwrap()[1],
            "npm run dev\nexec \"${SHELL:-sh}\""
        );
    }

    #[test]
    fn slugs() {
        assert_eq!(
            slug("Fix the login bug, please now ok"),
            "fix-the-login-bug-please"
        );
        assert_eq!(slug("  !! "), "session");
    }

    fn row(name: &str, local: bool, remote: bool) -> BranchRow {
        BranchRow {
            name: name.into(),
            has_local: local,
            has_remote: remote,
            ..Default::default()
        }
    }

    #[test]
    fn branch_order_puts_default_current_trunks_published_first() {
        let mut rows = vec![
            row("worktree-agent-x", true, false),
            row("feature", true, true),
            row("local-only", true, false),
            row("main", true, true),
            row("dev", true, true),
            row("frogg-next", true, true),
        ];
        let heads = RepoHeads {
            default: Some("origin/dev".into()),
            current: Some("local-only".into()),
        };
        order_branches(&mut rows, &heads);
        let names: Vec<_> = rows.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "dev",
                "local-only",
                "main",
                "frogg-next",
                "feature",
                "worktree-agent-x"
            ]
        );
    }

    #[test]
    fn default_base_prefers_repo_default_then_current_then_trunk() {
        let rows = vec![
            row("feature", true, true),
            row("main", true, true),
            row("dev", true, false),
        ];
        let h = |d: Option<&str>, c: Option<&str>| RepoHeads {
            default: d.map(Into::into),
            current: c.map(Into::into),
        };
        assert_eq!(
            default_base(&rows, &h(Some("refs/remotes/origin/dev"), Some("feature"))).as_deref(),
            Some("dev")
        );
        assert_eq!(
            default_base(&rows, &h(Some("gone"), Some("feature"))).as_deref(),
            Some("feature")
        );
        assert_eq!(default_base(&rows, &h(None, None)).as_deref(), Some("main"));
        assert_eq!(
            default_base(&rows[..1], &h(None, None)).as_deref(),
            Some("feature")
        );
        assert_eq!(default_base(&[], &h(Some("main"), None)), None);
    }

    #[test]
    fn worktree_plan_branch_off_checkout_and_open_existing() {
        let mut existing = HashMap::new();
        existing.insert("feat".to_string(), "/repo/.wt/feat".to_string());
        assert_eq!(
            worktree_plan(StartMode::BranchOff, "fix-it", "feat", &existing),
            WorktreePlan::Create(
                json!({"mode": "branch-off", "newBranch": "fix-it", "base": "feat"})
            )
        );
        assert_eq!(
            worktree_plan(StartMode::Checkout, "fix-it", "other", &existing),
            WorktreePlan::Create(json!({"mode": "checkout-branch", "branch": "other"}))
        );
        assert_eq!(
            worktree_plan(StartMode::Checkout, "fix-it", "feat", &existing),
            WorktreePlan::Open("/repo/.wt/feat".into())
        );
        assert_eq!(StartMode::parse("checkout"), StartMode::Checkout);
        assert_eq!(StartMode::parse("x"), StartMode::BranchOff);
        // The request the plan builds is one the protocol accepts.
        let req: Result<inbound::CreateAgentRequest, _> = build(json!({
            "requestId": "",
            "config": {"provider": "claude", "cwd": "/repo"},
            "worktree": {"mode": "checkout-branch", "branch": "other"},
        }));
        assert!(req.is_ok(), "{:?}", req.err());
    }

    #[test]
    fn branch_hints_label_remote_only_and_worktree() {
        let mut b = row("feat", false, true);
        assert_eq!(branch_option(&b).hint.as_deref(), Some("remote only"));
        b.has_local = true;
        b.worktree = Some(folder_name("/repos/wt/my-feat/"));
        assert_eq!(
            branch_option(&b).hint.as_deref(),
            Some("published · in my-feat")
        );
    }

    #[test]
    fn flags() {
        let a = parse_flags("--chrome --add-dir /x --model=opus").unwrap();
        assert_eq!(a.get("chrome"), Some(&None));
        assert_eq!(a.get("add-dir"), Some(&Some("/x".into())));
        assert_eq!(a.get("model"), Some(&Some("opus".into())));
        assert!(parse_flags("-x").is_err());
        let q = parse_flags("--append \"a b\"").unwrap();
        assert_eq!(q.get("append"), Some(&Some("a b".into())));
    }
}
