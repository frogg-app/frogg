//! The session list's own state (ui-next `sessions/directory.ts`, list half): scope, display
//! prefs, hidden ids and the open sheet, persisted per device. Also the derived reads on a
//! `Session` the list needs (workspace, labels, branch, last error) and small path/time helpers.

use std::cell::Cell;

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{storage, Session};

const KEY: &str = "frogg-next:session-list";
/// The label a child session carries naming the agent that started it.
pub const PARENT_AGENT_ID_LABEL: &str = "frogg.parent-agent-id";
/// Stamped by the daemon on agents a plugin created: `plugin:<plugin id>` (#189).
pub const CREATED_BY_LABEL: &str = "frogg.createdBy";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Show {
    pub project: bool,
    pub branch: bool,
    pub host: bool,
    pub labels: bool,
    pub provider: bool,
    /// The row's `+N −N` uncommitted-diff line.
    pub diff: bool,
}

impl Default for Show {
    fn default() -> Self {
        Self {
            project: true,
            branch: true,
            // The host headings (`by_host`) already name it.
            host: false,
            labels: true,
            provider: true,
            diff: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListPrefs {
    /// "attention" | "project" | "labels"
    pub group: String,
    /// "smart" (unread first, then needs you, failed, working, idle; recent first within each,
    /// #217) | "recent" | "created" | "title" | "state"
    pub sort: String,
    /// "title" | "branch"
    pub title: String,
    pub show: Show,
    pub label: Option<String>,
    #[serde(rename = "showHidden")]
    pub show_hidden: bool,
    /// Subagents nested under their session: "none" | "active" | "all".
    pub subagents: String,
    /// One collapsible section per host, outermost, with `group` nested inside.
    #[serde(rename = "byHost")]
    pub by_host: bool,
    /// Host ids whose section is collapsed.
    #[serde(rename = "collapsedHosts")]
    pub collapsed_hosts: Vec<String>,
    /// Project group keys whose sessions are collapsed.
    #[serde(rename = "collapsedProjects", default)]
    pub collapsed_projects: Vec<String>,
    /// Plugin-created sessions: "hide" (the default) | "group" (own section) | "inline".
    pub plugins: String,
}

impl Default for ListPrefs {
    fn default() -> Self {
        Self {
            group: "project".into(),
            sort: "smart".into(),
            title: "title".into(),
            show: Show::default(),
            label: None,
            show_hidden: false,
            subagents: "active".into(),
            by_host: true,
            collapsed_hosts: Vec::new(),
            collapsed_projects: Vec::new(),
            plugins: "hide".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Sheet {
    Labels(String),
    Rename(String),
    Archive(String),
    Import,
    /// Import, for the sessions of one folder.
    ImportFrom(String),
    AddProject,
    RenameProject(super::projects::Project),
    RemoveProject(super::projects::Project),
    /// This device's project list (pin, hide, list local folders).
    Projects,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    prefs: ListPrefs,
    #[serde(default)]
    hidden: Vec<String>,
    #[serde(default)]
    scope: Option<String>,
    /// Plugin sessions default to hidden since 1.8. Every list saved before holds the old default
    /// "group", chosen or not, so it moves over once; a "group" saved with this set was chosen.
    #[serde(default, rename = "pluginsHide")]
    plugins_hide: bool,
}

impl Saved {
    fn moved(mut self) -> Self {
        if !self.plugins_hide && self.prefs.plugins == "group" {
            self.prefs.plugins = "hide".into();
        }
        self.plugins_hide = true;
        self
    }
}

#[derive(Clone, Copy)]
pub struct SessionList {
    /// "all", "chats", "archived", or a project id.
    pub scope: RwSignal<String>,
    pub prefs: RwSignal<ListPrefs>,
    /// Hidden from the list on this device only.
    pub hidden: RwSignal<Vec<String>>,
    pub sheet: RwSignal<Option<Sheet>>,
}

thread_local! {
    static LIST: Cell<Option<SessionList>> = const { Cell::new(None) };
}

/// The list state, built on first use.
pub fn get() -> SessionList {
    if let Some(l) = LIST.with(Cell::get) {
        return l;
    }
    let owner = crate::state::app_root();
    let l = owner.with(SessionList::build);
    std::mem::forget(owner);
    LIST.with(|c| c.set(Some(l)));
    l
}

impl SessionList {
    fn build() -> Self {
        let saved = storage::get_json::<Saved>(KEY).unwrap_or_default().moved();
        let l = Self {
            scope: RwSignal::new(saved.scope.unwrap_or_else(|| "all".into())),
            prefs: RwSignal::new(saved.prefs),
            hidden: RwSignal::new(saved.hidden),
            sheet: RwSignal::new(None),
        };
        Effect::new(move |_| {
            let saved = Saved {
                prefs: l.prefs.get(),
                hidden: l.hidden.get(),
                scope: Some(l.scope.get()),
                plugins_hide: true,
            };
            storage::set_json(KEY, &saved);
        });
        // A host switch closes any open dialog (it pointed into the old host).
        let app = super::get();
        Effect::new(move |prev: Option<Option<String>>| {
            let host = app.hosts.active_id.get();
            if prev.is_some() && prev.as_ref() != Some(&host) {
                l.sheet.set(None);
                let scope = l.scope.get_untracked();
                if scope != "all" && scope != "chats" && scope != "archived" {
                    l.scope.set("all".into());
                }
            }
            host
        });
        l
    }

    pub fn open(&self, sheet: Sheet) {
        self.sheet.set(Some(sheet));
    }

    pub fn close(&self) {
        self.sheet.set(None);
    }

    pub fn toggle_hidden(&self, id: &str) {
        self.hidden.update(|h| {
            if let Some(i) = h.iter().position(|x| x == id) {
                h.remove(i);
            } else {
                h.push(id.to_owned());
            }
        });
    }
}

/// Reads on a session's raw snapshot that the shell's `Agent` struct does not carry.
pub trait SessionExt {
    fn workspace_id(&self) -> Option<String>;
    fn last_error(&self) -> Option<String>;
    fn attention_at(&self) -> String;
    fn branch(&self) -> Option<String>;
    fn project_name(&self) -> String;
    fn parent_id(&self) -> Option<String>;
    /// The plugin id that created this session, from the daemon-set `frogg.createdBy` label.
    fn plugin_owner(&self) -> Option<String>;
    fn first_permission(&self) -> Option<Value>;
}

impl SessionExt for Session {
    fn workspace_id(&self) -> Option<String> {
        match self.agent.raw.get("workspaceId")? {
            Value::String(s) => Some(s.clone()),
            Value::Null => None,
            v => Some(v.to_string()),
        }
    }

    fn last_error(&self) -> Option<String> {
        self.agent
            .raw
            .get("lastError")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    fn attention_at(&self) -> String {
        self.agent
            .raw
            .get("attentionTimestamp")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| self.agent.updated_at.clone())
    }

    fn branch(&self) -> Option<String> {
        let c = &self.project.as_ref()?.checkout;
        if c.get("isGit").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        c.get("currentBranch")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn project_name(&self) -> String {
        self.project
            .as_ref()
            .map(|p| p.project_name.clone())
            .unwrap_or_else(|| paths::base_name(&self.agent.cwd))
    }

    fn parent_id(&self) -> Option<String> {
        self.agent
            .raw
            .get("labels")?
            .get(PARENT_AGENT_ID_LABEL)?
            .as_str()
            .filter(|id| *id != self.agent.id)
            .map(str::to_owned)
    }

    fn plugin_owner(&self) -> Option<String> {
        self.agent
            .raw
            .get("labels")?
            .get(CREATED_BY_LABEL)?
            .as_str()?
            .strip_prefix("plugin:")
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    }

    fn first_permission(&self) -> Option<Value> {
        self.agent.pending_permissions.first().cloned()
    }
}

/// Milliseconds since the epoch for an ISO timestamp (0 when unparseable).
pub fn parse_ms(iso: &str) -> f64 {
    let v = js_sys::Date::parse(iso);
    if v.is_nan() {
        0.0
    } else {
        v
    }
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// Compact age: "now", "5m", "3h", "2d", "4w", "1y".
pub fn ago(iso: &str) -> String {
    let t = parse_ms(iso);
    if t == 0.0 {
        return String::new();
    }
    let s = ((now_ms() - t) / 1000.0).max(0.0);
    if s < 45.0 {
        "now".into()
    } else if s < 3600.0 {
        format!("{}m", (s / 60.0).round().max(1.0))
    } else if s < 86400.0 {
        format!("{}h", (s / 3600.0).floor())
    } else if s < 86400.0 * 7.0 {
        format!("{}d", (s / 86400.0).floor())
    } else if s < 86400.0 * 365.0 {
        format!("{}w", (s / (86400.0 * 7.0)).floor())
    } else {
        format!("{}y", (s / (86400.0 * 365.0)).floor())
    }
}

/// Calendar bucket for a past session, newest first.
pub fn age_group(iso: &str) -> &'static str {
    const DAY: f64 = 86_400_000.0;
    let now = now_ms();
    let t = parse_ms(iso);
    let today = js_sys::Date::new_0();
    today.set_hours(0);
    today.set_minutes(0);
    today.set_seconds(0);
    today.set_milliseconds(0);
    let midnight = today.get_time();
    if t >= midnight {
        "Today"
    } else if t >= midnight - DAY {
        "Yesterday"
    } else if now - t < 7.0 * DAY {
        "Previous 7 days"
    } else if now - t < 30.0 * DAY {
        "This month"
    } else {
        "Older"
    }
}

pub fn provider_label(id: &str) -> String {
    match id {
        "claude" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "gemini" => "Gemini".into(),
        "antigravity" => "Antigravity".into(),
        "opencode" => "OpenCode".into(),
        "copilot" => "Copilot".into(),
        "cursor" => "Cursor".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_stats_shown_unless_turned_off() {
        // Prefs saved before the toggle existed keep showing the diff line.
        let old: ListPrefs = serde_json::from_str(r#"{"show":{"provider":true}}"#).unwrap();
        assert!(old.show.diff && old.show.provider);
        let mut p = ListPrefs::default();
        p.show.diff = false;
        let back: ListPrefs = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert!(!back.show.diff);
    }

    #[test]
    fn plugin_sessions_hide_by_default_and_old_lists_move_once() {
        let load = |json: &str| serde_json::from_str::<Saved>(json).unwrap().moved();
        assert_eq!(ListPrefs::default().plugins, "hide");
        assert_eq!(Saved::default().moved().prefs.plugins, "hide");
        // Saved before the setting existed, and with the old default written out.
        assert_eq!(load(r#"{"prefs":{"sort":"title"}}"#).prefs.plugins, "hide");
        let old = load(r#"{"prefs":{"plugins":"group","sort":"title"},"scope":"chats"}"#);
        assert_eq!(old.prefs.plugins, "hide");
        assert_eq!(
            (old.prefs.sort.as_str(), old.scope.as_deref()),
            ("title", Some("chats"))
        );
        // Never a default, so chosen.
        assert_eq!(
            load(r#"{"prefs":{"plugins":"inline"}}"#).prefs.plugins,
            "inline"
        );
        // Choosing Group after the move sticks.
        let mut chosen = old;
        chosen.prefs.plugins = "group".into();
        let back = load(&serde_json::to_string(&chosen).unwrap());
        assert_eq!(back.prefs.plugins, "group");
    }
}

/// Host path helpers (ui-next `sessions/paths.ts`).
pub mod paths {
    pub fn is_windows(p: &str) -> bool {
        let b = p.as_bytes();
        (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()) || p.starts_with("\\\\")
    }

    pub fn is_system_folder(name: &str) -> bool {
        let n = name.to_lowercase();
        n.starts_with('$')
            || matches!(
                n.as_str(),
                "system volume information" | "recovery" | "config.msi" | "msocache"
            )
    }

    fn sep(p: &str) -> char {
        if is_windows(p) {
            '\\'
        } else {
            '/'
        }
    }

    pub fn join(dir: &str, name: &str) -> String {
        let s = sep(dir);
        if dir.ends_with(s) {
            format!("{dir}{name}")
        } else {
            format!("{dir}{s}{name}")
        }
    }

    pub fn is_drive_root(p: &str) -> bool {
        is_windows(p) && p.trim_end_matches(['\\', '/']).len() <= 2
    }

    pub fn parent(p: &str) -> String {
        let s = sep(p);
        let t = p.trim_end_matches(s);
        if is_drive_root(p) {
            return p.to_owned();
        }
        match t.rfind(s) {
            Some(0) | None if s == '/' => "/".into(),
            Some(i) => {
                let head = &t[..i];
                if is_windows(head) && head.len() == 2 {
                    format!("{head}\\")
                } else {
                    head.to_owned()
                }
            }
            None => p.to_owned(),
        }
    }

    pub fn base_name(p: &str) -> String {
        p.trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .to_owned()
    }

    /// `/home/me/x` → `~/x` (display only).
    pub fn tilde(p: &str) -> String {
        let parts: Vec<&str> = p.split('/').collect();
        if parts.len() >= 3 && parts[0].is_empty() && (parts[1] == "home" || parts[1] == "Users") {
            let rest = parts[3..].join("/");
            if rest.is_empty() {
                "~".into()
            } else {
                format!("~/{rest}")
            }
        } else {
            p.to_owned()
        }
    }

    /// A typed path, trimmed of quotes and whitespace.
    pub fn typed(p: &str) -> String {
        p.trim().trim_matches(['"', '\'']).trim().to_owned()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn unix() {
            assert_eq!(parent("/home/me/x"), "/home/me");
            assert_eq!(parent("/home"), "/");
            assert_eq!(parent("/"), "/");
            assert_eq!(join("/", "a"), "/a");
            assert_eq!(base_name("/a/b/"), "b");
            assert_eq!(tilde("/home/me/src"), "~/src");
        }

        #[test]
        fn windows() {
            assert_eq!(parent("C:\\Users\\me"), "C:\\Users");
            assert_eq!(parent("C:\\Users"), "C:\\");
            assert!(is_drive_root("C:\\"));
            assert_eq!(join("C:\\", "x"), "C:\\x");
        }
    }
}

/// Running sub-work per session for the list's row chips and the "N sub-processes running"
/// caption (ui-next `daemon/subwork.ts` `useRunningSubWork`, `subwork/hooks.ts`): each running
/// session's provider subagents on the active host, listed once and kept live from
/// `agent.provider_subagents.update` pushes. Workspace scripts aren't counted here yet.
pub mod subwork {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, HashMap, HashSet};

    use leptos::prelude::*;
    use leptos::task::spawn_local;
    use serde_json::Value;

    use frogg_client_core::{DaemonClient, Event, SessionFrame};

    /// Session id -> (subagent id -> descriptor), ordered by id so the list holds still.
    type Map = HashMap<String, BTreeMap<String, Value>>;

    thread_local! {
        static STORE: Cell<Option<RwSignal<Map>>> = const { Cell::new(None) };
        static STARTED: Cell<bool> = const { Cell::new(false) };
        /// Sessions already listed on the current host, and that host.
        static LISTED: RefCell<(Option<String>, HashSet<String>)> = RefCell::new((None, HashSet::new()));
        /// Workspace id -> its scripts, and session id -> workspace id (active host).
        static SCRIPTS: Cell<Option<RwSignal<Scripts>>> = const { Cell::new(None) };
    }

    use crate::views::chat::subwork::model::{self, ScriptSrc};

    #[derive(Default)]
    struct Scripts {
        by_ws: HashMap<String, Vec<ScriptSrc>>,
        ws_of: HashMap<String, String>,
    }

    fn scripts() -> RwSignal<Scripts> {
        if let Some(s) = SCRIPTS.with(Cell::get) {
            return s;
        }
        let owner = crate::state::app_root();
        let s = owner.with(|| RwSignal::new(Scripts::default()));
        std::mem::forget(owner);
        SCRIPTS.with(|c| c.set(Some(s)));
        s
    }

    fn apply_scripts(p: &Value) {
        let Some(ws) = p.get("workspaceId").and_then(Value::as_str) else {
            return;
        };
        let Some(list) = p
            .get("scripts")
            .and_then(|v| serde_json::from_value::<Vec<ScriptSrc>>(v.clone()).ok())
        else {
            return;
        };
        scripts().update(|s| {
            s.by_ws.insert(ws.to_owned(), list);
        });
    }

    /// Running workspace scripts (the sub-work model's reading of a script's state).
    fn running_scripts(list: &[ScriptSrc]) -> usize {
        list.iter()
            .filter(|sc| model::from_script("", "", sc).status == model::Status::Running)
            .count()
    }

    fn store() -> RwSignal<Map> {
        if let Some(s) = STORE.with(Cell::get) {
            return s;
        }
        let owner = crate::state::app_root();
        let s = owner.with(|| RwSignal::new(Map::new()));
        std::mem::forget(owner);
        STORE.with(|c| c.set(Some(s)));
        s
    }

    /// Whether a subagent push only carries a row of its timeline, without decoding the row.
    pub fn is_timeline_row(f: &SessionFrame) -> bool {
        #[derive(serde::Deserialize)]
        struct P {
            #[serde(default)]
            kind: Option<String>,
        }
        f.payload::<P>()
            .is_ok_and(|p| p.kind.as_deref() == Some("timeline"))
    }

    fn apply(p: &Value) {
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        match p.get("kind").and_then(Value::as_str) {
            Some("upsert") => {
                let Some(sub) = p.get("subagent") else { return };
                let (Some(parent), Some(id)) = (s(sub, "parentAgentId"), s(sub, "id")) else {
                    return;
                };
                store().update(|m| {
                    m.entry(parent).or_default().insert(id, sub.clone());
                });
            }
            Some("remove") => {
                let (Some(parent), Some(id)) = (s(p, "parentAgentId"), s(p, "subagentId")) else {
                    return;
                };
                store().update(|m| {
                    if let Some(x) = m.get_mut(&parent) {
                        x.remove(&id);
                    }
                });
            }
            _ => {}
        }
    }

    /// Keeps the counts for the active host's running sessions, for the life of the app. Safe
    /// to call on every list mount; only the first starts it.
    pub fn watch() {
        if STARTED.with(|s| s.replace(true)) {
            return;
        }
        let owner = crate::state::app_root();
        owner.with(start);
        std::mem::forget(owner);
    }

    fn start() {
        let app = crate::state::get();
        // `conn.client()` and `has_feature` aren't reactive, so both effects below key on the
        // active host's link going online (server info in hand): before, the push listener was
        // only installed if a client already existed when the active host was set, and the
        // listing could run before the features arrived and never retry.
        let online = Memo::new(move |_| {
            app.hosts
                .active_id
                .get()
                .is_some_and(|h| app.conn.link(&h).conn == crate::state::connection::Conn::Online)
        });
        let online = move || online.get();
        // One push listener per online client; a new connection starts from a fresh listing.
        Effect::new(move |prev: Option<Option<(DaemonClient, u64)>>| {
            let host = app.hosts.active_id.get();
            let client = online().then(|| app.conn.client()).flatten();
            if let Some(Some((c, id))) = &prev {
                c.unsubscribe(*id);
            }
            store().set(Map::new());
            scripts().set(Scripts::default());
            LISTED.with(|l| *l.borrow_mut() = (host.clone(), HashSet::new()));
            let (Some(_), Some(c)) = (host, client) else {
                return None;
            };
            let id = c.subscribe(|e| {
                let Event::Session(f) = e else { return };
                let script = f.kind == "script_status_update";
                if f.kind != "agent.provider_subagents.update" && !script {
                    return;
                }
                // Every running subagent's output comes this way too; only the list matters here.
                if !script && is_timeline_row(f) {
                    return;
                }
                if let Ok(p) = f.payload::<Value>() {
                    if script {
                        apply_scripts(&p);
                    } else {
                        apply(&p);
                    }
                }
            });
            Some((c, id))
        });
        // List each workspace's scripts once; pushes keep them current.
        Effect::new(move |_| {
            let Some(c) = app.conn.client() else { return };
            let mut ws_of = HashMap::new();
            for s in app.sessions() {
                if let Some(ws) = s.agent.raw.get("workspaceId").and_then(Value::as_str) {
                    ws_of.insert(s.agent.id.clone(), ws.to_owned());
                }
            }
            let fresh: HashSet<String> = ws_of
                .values()
                .filter(|ws| LISTED.with(|l| l.borrow_mut().1.insert(format!("ws:{ws}"))))
                .cloned()
                .collect();
            scripts().update(|s| s.ws_of = ws_of);
            for ws in fresh {
                let c = c.clone();
                spawn_local(async move {
                    use frogg_client_core::protocol::inbound::{
                        SessionMessage, WorkspaceScriptListRequest,
                    };
                    let rid = c.new_request_id();
                    let msg =
                        SessionMessage::WorkspaceScriptListRequest(WorkspaceScriptListRequest {
                            workspace_id: ws.clone(),
                            request_id: rid.clone(),
                        });
                    let Ok(f) = c.request(&rid, &msg).await else {
                        return;
                    };
                    let Ok(p) = f.payload::<Value>() else { return };
                    let Some(list) = p
                        .get("scripts")
                        .and_then(|v| serde_json::from_value::<Vec<ScriptSrc>>(v.clone()).ok())
                    else {
                        return;
                    };
                    scripts().update(|s| {
                        s.by_ws.insert(ws, list);
                    });
                });
            }
        });
        // List every session's subagents (idle parents can still have running ones), again
        // whenever its status changes; pushes keep them current in between.
        Effect::new(move |_| {
            if !online() {
                return;
            }
            let Some(c) = app.conn.client() else { return };
            if !c.has_feature("providerSubagents") {
                return;
            }
            for s in app.sessions() {
                let id = s.agent.id.clone();
                let key = list_key(&id, &s.agent.status);
                let fresh = LISTED.with(|l| l.borrow_mut().1.insert(key));
                if !fresh {
                    continue;
                }
                let c = c.clone();
                spawn_local(async move {
                    let Ok(r) = c.list_provider_subagents(&id, None).await else {
                        return;
                    };
                    let Ok(v) = serde_json::to_value(&r.subagents) else {
                        return;
                    };
                    let subs: BTreeMap<String, Value> = v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|x| Some((x.get("id")?.as_str()?.to_owned(), x.clone())))
                        .collect();
                    store().update(|m| {
                        m.insert(id, subs);
                    });
                });
            }
        });
    }

    /// The `LISTED` key for a session's subagent listing: one fetch per session per status, so
    /// a status change (e.g. running -> idle with background subagents) refetches.
    fn list_key(id: &str, status: &str) -> String {
        format!("sub:{id}:{status}")
    }

    fn is_running(v: &Value) -> bool {
        v.get("status").and_then(Value::as_str).unwrap_or("running") == "running"
    }

    /// One session's provider subagents as sub-work items, oldest first (reactive).
    pub fn subagents_of(session: &str) -> Vec<model::Item> {
        let mut out: Vec<model::Item> = store().with(|m| {
            m.get(session)
                .into_iter()
                .flat_map(|x| x.values())
                .filter_map(|v| serde_json::from_value::<model::SubagentSrc>(v.clone()).ok())
                .map(|a| model::from_subagent(session, &a))
                .collect()
        });
        out.sort_by(|a, b| {
            a.started_at
                .unwrap_or(0.0)
                .total_cmp(&b.started_at.unwrap_or(0.0))
        });
        out
    }

    /// Each of a session's subagents' own status (`running`, `completed`, `failed`, ...), in a
    /// stable order (reactive). Empty when the session has none on the active host.
    pub fn subagent_states(session: &str) -> Vec<String> {
        store().with(|m| {
            m.get(session)
                .map(|x| {
                    x.values()
                        .map(|v| {
                            v.get("status")
                                .and_then(Value::as_str)
                                .unwrap_or("running")
                                .to_owned()
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    pub fn running_subagents(session: &str) -> usize {
        store().with(|m| {
            m.get(session)
                .map(|x| x.values().filter(|s| is_running(s)).count())
                .unwrap_or(0)
        })
    }

    /// Running sub-work of one session: its subagents and its workspace's scripts (reactive).
    pub fn running(session: &str) -> usize {
        let sc = scripts().with(|s| {
            s.ws_of
                .get(session)
                .and_then(|ws| s.by_ws.get(ws))
                .map_or(0, |l| running_scripts(l))
        });
        running_subagents(session) + sc
    }

    /// A session's workspace id and its workspace's scripts as the daemon last reported them
    /// (reactive). Starts the watcher if nothing has yet.
    pub fn workspace_scripts(session: &str) -> Option<(String, Vec<ScriptSrc>)> {
        watch();
        scripts().with(|s| {
            let ws = s.ws_of.get(session)?;
            Some((ws.clone(), s.by_ws.get(ws).cloned().unwrap_or_default()))
        })
    }

    /// One workspace's scripts, without tracking.
    pub fn workspace_scripts_untracked(workspace: &str) -> Vec<ScriptSrc> {
        scripts().with_untracked(|s| s.by_ws.get(workspace).cloned().unwrap_or_default())
    }

    /// Applies a script list from a start/stop response straight away.
    pub fn set_workspace_scripts(workspace: &str, list: Vec<ScriptSrc>) {
        scripts().update(|s| {
            s.by_ws.insert(workspace.to_owned(), list);
        });
    }

    /// Running sub-work across these sessions (reactive); a workspace's scripts count once.
    pub fn running_in(sessions: &[String]) -> usize {
        let subs: usize = sessions.iter().map(|s| running_subagents(s)).sum();
        let sc = scripts().with(|s| {
            let ws: HashSet<&String> = sessions.iter().filter_map(|id| s.ws_of.get(id)).collect();
            ws.into_iter()
                .filter_map(|w| s.by_ws.get(w))
                .map(|l| running_scripts(l))
                .sum::<usize>()
        });
        subs + sc
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn list_key_refetches_on_status_change_only() {
            assert_eq!(list_key("a", "idle"), list_key("a", "idle"));
            assert_ne!(list_key("a", "running"), list_key("a", "idle"));
            assert_ne!(list_key("a", "idle"), list_key("b", "idle"));
            // Never collides with the workspace-script keys sharing the set.
            assert!(!list_key("x", "idle").starts_with("ws:"));
        }
    }
}
