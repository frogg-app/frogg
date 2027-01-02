//! Port of `plugins/plugin-service.ts` for the running plugin set. Installed plugins load at
//! start and run in the embedded engine (`engine/`); this answers `plugins.list`, enable/disable,
//! remote control, owner policy, plugin RPC calls, contributions, logs and settings, and reports
//! the built-in features active plugins unlock.
//!
//! The Node plugin host (`host.rs`, `plugin-host.ts`) starts only when something needs it: a
//! plugin the engine cannot run ([`Activation::NeedsNode`]), installed or dev-linked. Repos, the
//! catalog, install, update, uninstall, preinstalls and auto-update (`service/manage.rs`) and
//! dev links with hot reload (`service/dev.rs`) run here; Node re-reads state.json after them. The host asks `plugins.claim` before it starts any
//! plugin and runs only the ones this service hands it, so no plugin runs twice.
//!
//! `state.json` has two writers: each side re-reads it after the other wrote it (the host's
//! `plugins.changed` events and claims here, `sync` there).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use frogg_protocol::release_version::is_stable_version;
use serde_json::{json, Map, Value};
use tokio::sync::{broadcast, mpsc as tmpsc};

use super::bridge::{self, Services};
use super::engine::{Activation, EngineSpec, Outbound, PluginEngine};
use super::host::{error_reply, PluginHost};
use super::logs::Logs;
use super::settings::SettingsFile;
use super::state::{InstalledRecord, StateStore};

pub const MANIFEST_FILENAME: &str = "frogg-plugin.json";
pub const API_VERSIONS: [u64; 2] = [1, 2];
/// `PLUGIN_HOST_FEATURES` (host-features.ts).
const HOST_FEATURES: [&str; 11] = [
    "timeline.cursor",
    "attention",
    "permissions",
    "agents.manage",
    "attachments",
    "workspaces",
    "todos",
    "audit",
    "agent.tools",
    "ui.notices",
    "agents.environment",
];
/// How often the sources are read for updates, and when first after startup.
const CHECK_EVERY: Duration = Duration::from_secs(60 * 60);
const FIRST_CHECK: Duration = Duration::from_secs(60);
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(15);
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const AUTO_UPDATE_MODES: [&str; 3] = ["off", "brand-repos", "all"];

/// `PluginBrandPolicy`, from the brand's resolved `plugins` block.
#[derive(Debug, Clone)]
pub struct Policy {
    pub enabled: bool,
    pub allow_user_repos: bool,
    pub developer_mode: String,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub preinstalled: Vec<String>,
    /// `preinstalled[].version`: the range a preinstall updates within.
    pub preinstalled_ranges: HashMap<String, String>,
    pub official_repo: bool,
    /// Brand repositories as (url, publicKey).
    pub repos: Vec<(String, String)>,
    /// Brand repository names by url.
    pub repo_names: HashMap<String, String>,
    pub auto_update: String,
    pub remote_control: String,
}

impl Default for Policy {
    fn default() -> Self {
        Self::from_value(&json!({}))
    }
}

impl Policy {
    pub fn from_value(v: &Value) -> Self {
        let s = |k: &str, d: &str| v.get(k).and_then(Value::as_str).unwrap_or(d).to_string();
        let list = |k: &str| -> Vec<String> {
            v.get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            allow_user_repos: v
                .get("allowUserRepos")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            developer_mode: s("developerMode", "allowed"),
            allow: list("allow"),
            deny: list("deny"),
            preinstalled: v
                .get("preinstalled")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| e.get("id").and_then(Value::as_str).map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            preinstalled_ranges: v
                .get("preinstalled")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| {
                            Some((
                                e.get("id")?.as_str()?.to_string(),
                                e.get("version")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            official_repo: v
                .get("officialRepo")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            repos: v
                .get("repos")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| {
                            Some((
                                r.get("url")?.as_str()?.to_string(),
                                r.get("publicKey")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            repo_names: v
                .get("repos")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|r| {
                            Some((
                                r.get("url")?.as_str()?.to_string(),
                                r.get("name")?.as_str()?.to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default(),
            auto_update: s("autoUpdate", "brand-repos"),
            remote_control: s("remoteControl", "allowed"),
        }
    }

    pub fn brand() -> Self {
        serde_json::from_str::<Value>(crate::branding::PLUGINS_POLICY)
            .map(|v| Self::from_value(&v))
            .unwrap_or_default()
    }

    /// `isPluginIdAllowed`: deny wins; an empty allow list allows everything.
    pub fn allows(&self, id: &str) -> bool {
        if self.deny.iter().any(|g| glob_match(id, g)) {
            return false;
        }
        self.allow.is_empty() || self.allow.iter().any(|g| glob_match(id, g))
    }
}

/// `pluginIdMatchesGlob`: `*` matches any run of characters.
pub fn glob_match(id: &str, glob: &str) -> bool {
    let parts: Vec<&str> = glob.split('*').collect();
    if parts.len() == 1 {
        return id == glob;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !id.starts_with(first) || id.len() < first.len() + last.len() || !id.ends_with(last) {
        return false;
    }
    let mut rest = &id[first.len()..id.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(at) => rest = &rest[at + mid.len()..],
            None => return false,
        }
    }
    true
}

/// A `PluginServiceError`: code, message, and the capabilities a consent error names.
struct Fail(String, String, Option<Vec<String>>);

fn err(code: &str, message: impl Into<String>) -> Fail {
    Fail(code.to_string(), message.into(), None)
}

/// One installed or dev-linked plugin this service knows.
struct Loaded {
    /// The linked folder, for dev links (`record` is then synthetic: every capability granted).
    dev: Option<PathBuf>,
    manifest: Value,
    root: PathBuf,
    record: InstalledRecord,
    engine: Option<Arc<PluginEngine>>,
    status: String,
    error: Option<String>,
    /// The engine cannot run it: the Node host does.
    node: bool,
    badges: Arc<Mutex<Value>>,
    notices: Arc<Mutex<Value>>,
}

struct Running {
    engine: Arc<PluginEngine>,
    watch_agents: Arc<AtomicBool>,
}

pub struct PluginService {
    plugins_dir: PathBuf,
    policy: Policy,
    local_linking: bool,
    version: String,
    state: StateStore,
    plugins: tokio::sync::Mutex<BTreeMap<String, Loaded>>,
    /// Running engines by plugin id, for pushes that must not wait on `plugins`.
    running: Mutex<HashMap<String, Running>>,
    settings: Mutex<HashMap<String, Arc<SettingsFile>>>,
    logs: Logs,
    events: broadcast::Sender<Value>,
    host: Option<Arc<PluginHost>>,
    services: OnceLock<Services>,
    watch_todos: AtomicBool,
    node_companion: AtomicBool,
    reported_companion: Mutex<Option<bool>>,
    stopping: AtomicBool,
    /// Every plugin this daemon had at startup has been loaded.
    booted: AtomicBool,
    audit: tokio::sync::Mutex<()>,
    /// Repo indexes, for "update available" on the plugins this service runs.
    indexes: super::updates::IndexCache,
    refreshing: AtomicBool,
    /// The last update of a plugin that failed, until one works.
    failed_updates: Mutex<HashMap<String, FailedUpdate>>,
    /// `exclusive`: one install, update, uninstall or repo change at a time.
    manage: tokio::sync::Mutex<()>,
    /// Hot-reload watchers of dev links, by plugin id.
    dev_watchers: Mutex<HashMap<String, notify::RecommendedWatcher>>,
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// `readPluginManifest`: for a plugin about to be added, or one its author is working on.
pub fn read_new_manifest(dir: &Path) -> Result<Value, (bool, String)> {
    let manifest = read_manifest(dir)?;
    let issues = super::manifest::issues(&manifest);
    if issues.is_empty() {
        return Ok(manifest);
    }
    let file = dir.join(MANIFEST_FILENAME);
    let issues = issues.join("; ");
    Err((
        false,
        format!("{}: invalid manifest: {issues}", file.display()),
    ))
}

/// The checks the service relies on, for a plugin that is here already.
pub fn read_manifest(dir: &Path) -> Result<Value, (bool, String)> {
    let file = dir.join(MANIFEST_FILENAME);
    let text = std::fs::read_to_string(&file)
        .map_err(|_| (false, format!("{}: not found", file.display())))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| (false, format!("{}: invalid JSON: {e}", file.display())))?;
    for key in ["id", "name", "version", "scope"] {
        if !v.get(key).is_some_and(Value::is_string) {
            return Err((false, format!("{}: {key} is required", file.display())));
        }
    }
    let api = v.get("apiVersion").and_then(Value::as_u64);
    match api {
        Some(a) if API_VERSIONS.contains(&a) => Ok(v),
        Some(a) => Err((
            true,
            format!(
                "{}: apiVersion {a} is not supported by this host",
                file.display()
            ),
        )),
        None => Err((false, format!("{}: apiVersion is required", file.display()))),
    }
}

/// `plugins[].updateError`.
#[derive(Debug, Clone)]
struct FailedUpdate {
    version: String,
    message: String,
    /// The version was tried and did not start: updating by itself does not try it again.
    broken: bool,
}

static GLOBAL: OnceLock<std::sync::Weak<PluginService>> = OnceLock::new();

/// `callableAgentTools`: declared, `rpc` granted and the plugin running.
fn callable_tools(manifest: &Value, status: &str, granted: &[String]) -> Vec<Value> {
    if status != "active" || !granted.iter().any(|g| g == "rpc") {
        return Vec::new();
    }
    manifest
        .pointer("/contributes/agentTools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// One entry of `projectAgentConnectors`; None for a disabled install.
fn agent_connector(
    manifest: &Value,
    status: &str,
    error: Option<&str>,
    granted: &[String],
    enabled: bool,
) -> Option<Value> {
    if !enabled {
        return None;
    }
    let tools: Vec<Value> = callable_tools(manifest, status, granted)
        .iter()
        .map(|t| {
            json!({ "name": t["id"], "title": t["title"], "description": t["description"],
                "inputSchema": t.get("inputSchema").cloned().unwrap_or(Value::Null) })
        })
        .collect();
    Some(json!({
        "id": manifest["id"], "name": manifest["name"], "version": manifest["version"],
        "description": manifest.get("description").cloned().unwrap_or(Value::Null),
        "status": status, "error": error, "capabilities": granted, "tools": tools,
    }))
}

/// `agentConnectorSummary`: one paragraph for the agent's hidden system context, or "" when
/// no connector is running. Names only; `list_connectors` has the detail.
pub fn agent_connector_summary(connectors: &[Value]) -> String {
    let parts: Vec<String> = connectors
        .iter()
        .filter(|c| c["status"] == "active")
        .map(|c| {
            let tools: Vec<&str> = c["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["name"].as_str())
                .collect();
            let (name, id) = (s(c, "name"), s(c, "id"));
            if tools.is_empty() {
                format!("{name} ({id}; no agent tools)")
            } else {
                format!("{name} ({id}; tools: {})", tools.join(", "))
            }
        })
        .collect();
    if parts.is_empty() {
        return String::new();
    }
    [
        format!("Frogg connectors running on this host: {}.", parts.join("; ")),
        "Call connector tools with the Frogg MCP tool call_connector_tool; list_connectors shows their input schemas.".into(),
        "Do not read plugin settings or data files for credentials; use the connector tools instead.".into(),
    ]
    .join(" ")
}

impl PluginService {
    pub fn new(home: &Path, host: Option<Arc<PluginHost>>) -> Arc<Self> {
        let me = Self::with(home, host, Policy::brand(), crate::branding::VERSION);
        let _ = GLOBAL.set(Arc::downgrade(&me));
        me
    }

    pub fn with(
        home: &Path,
        host: Option<Arc<PluginHost>>,
        policy: Policy,
        version: &str,
    ) -> Arc<Self> {
        let plugins_dir = home.join("plugins");
        let me = Arc::new(Self {
            state: StateStore::new(&plugins_dir),
            plugins_dir,
            policy,
            local_linking: !is_stable_version(version),
            version: version.to_string(),
            plugins: Default::default(),
            running: Default::default(),
            settings: Default::default(),
            logs: Logs::default(),
            events: broadcast::channel(256).0,
            host,
            services: OnceLock::new(),
            watch_todos: Default::default(),
            node_companion: Default::default(),
            reported_companion: Default::default(),
            stopping: Default::default(),
            booted: Default::default(),
            audit: Default::default(),
            indexes: Default::default(),
            refreshing: Default::default(),
            failed_updates: Default::default(),
            manage: Default::default(),
            dev_watchers: Default::default(),
        });
        if let Some(host) = me.host.as_ref() {
            let weak = Arc::downgrade(&me);
            host.set_intercept(Arc::new(move |method, params| {
                let weak = weak.clone();
                Box::pin(async move {
                    let me = weak.upgrade()?;
                    me.node_call(&method, &params).await
                })
            }));
            me.relay_node_events(host.subscribe());
        }
        me
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.events.subscribe()
    }

    fn emit(&self, event: Value) {
        let _ = self.events.send(event);
    }

    fn changed(&self, plugin_id: Option<&str>, reason: &str) {
        self.emit(json!({ "type": "plugins.changed", "payload": { "pluginId": plugin_id, "reason": reason } }));
    }

    // ----------------------------------------------------------------- lifecycle

    /// The host services engines (and the Node host) call; set once, before `start`.
    pub fn set_services(self: &Arc<Self>, services: Services) {
        if let Some(host) = self.host.as_ref() {
            host.set_services(services.clone());
        }
        let hub = services.agents.clone();
        if self.services.set(services).is_err() {
            return;
        }
        // Locked until the plugins have loaded.
        self.gate_companion(false);
        let Some(hub) = hub else { return };
        let me = Arc::downgrade(self);
        let mut frames = hub.subscribe();
        tokio::spawn(async move {
            loop {
                let event = match frames.recv().await {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(me) = me.upgrade() else { return };
                if event.kind == crate::agents::EventKind::Subagents {
                    continue;
                }
                let targets: Vec<Arc<PluginEngine>> = me
                    .running
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|r| r.watch_agents.load(Ordering::Relaxed))
                    .map(|r| r.engine.clone())
                    .collect();
                if targets.is_empty() {
                    continue;
                }
                for frame in event.frames() {
                    if let Ok(frame) = serde_json::from_str::<Value>(frame) {
                        for e in &targets {
                            e.push("agents.frame", json!({ "frame": frame }));
                        }
                    }
                }
            }
        });
        let me = Arc::downgrade(self);
        let mut attention = hub.attention();
        tokio::spawn(async move {
            while let Some(a) = crate::agents::next_user_attention(&mut attention).await {
                let Some(me) = me.upgrade() else { return };
                let message = if a.reason == "permission" {
                    None
                } else {
                    a.last_message
                };
                let active = me
                    .services
                    .get()
                    .is_some_and(|s| s.client_active(&a.agent_id));
                let params = json!({ "agentId": a.agent_id, "reason": a.reason,
                    "message": message, "clientActive": active });
                for e in me.engines() {
                    e.push("attention", params.clone());
                }
            }
        });
    }

    fn engines(&self) -> Vec<Arc<PluginEngine>> {
        self.running
            .lock()
            .unwrap()
            .values()
            .map(|r| r.engine.clone())
            .collect()
    }

    /// Loads installed plugins and starts the Node host if anything needs it.
    pub fn start(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move { me.boot().await });
    }

    pub async fn boot(self: &Arc<Self>) {
        let state = self.state.load();
        if !self.policy.enabled {
            return;
        }
        let mut need_node = false;
        {
            let mut plugins = self.plugins.lock().await;
            for record in state.installed.values() {
                need_node |= self.load_installed(&mut plugins, record.clone()).await;
            }
        }
        if self.dev_mode_active() {
            for link in &state.dev_links {
                if let Ok((_, node)) = self.load_dev_link(Path::new(&link.path), false).await {
                    need_node |= node;
                }
            }
        }
        self.booted.store(true, Ordering::Relaxed);
        if !state.dev_links.is_empty() {
            // A client that connected meanwhile has seen a list without them.
            self.changed(None, "reloaded");
        }
        if need_node {
            self.start_node();
        }
        let missing_preinstall = self
            .policy
            .preinstalled
            .iter()
            .any(|id| !state.installed.contains_key(id));
        if missing_preinstall && !cfg!(test) {
            let me = self.clone();
            tokio::spawn(async move { me.install_preinstalled().await });
        }
        self.report_features().await;
        self.refresh_own_updates().await;
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let first = tokio::time::Instant::now() + FIRST_CHECK;
            let mut every = tokio::time::interval_at(first, CHECK_EVERY);
            // After the computer slept, one check is enough.
            every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                every.tick().await;
                let Some(me) = me.upgrade() else { return };
                let ids = me.update_records().await;
                me.read_sources(ids).await;
                me.auto_update().await;
            }
        });
    }

    pub async fn stop(self: &Arc<Self>) {
        self.stopping.store(true, Ordering::Relaxed);
        let engines: Vec<Arc<PluginEngine>> = {
            let mut plugins = self.plugins.lock().await;
            plugins
                .values_mut()
                .filter_map(|p| p.engine.take())
                .collect()
        };
        self.running.lock().unwrap().clear();
        for e in engines {
            e.deactivate().await;
        }
        self.logs.close();
        if let Some(host) = self.host.as_ref() {
            host.stop().await;
        }
    }

    fn start_node(&self) {
        match self.host.as_ref() {
            Some(host) => host.start(),
            None => tracing::warn!("a plugin needs the Node plugin host, which is not available"),
        }
    }

    /// The Node host's `plugins.changed` and friends go to clients; installs, updates and
    /// uninstalls it made, and links it reloaded, are re-read here first.
    fn relay_node_events(self: &Arc<Self>, mut events: broadcast::Receiver<Value>) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let event = match events.recv().await {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return,
                };
                let Some(me) = me.upgrade() else { return };
                if event["type"] == "plugins.changed" {
                    let reason = event["payload"]["reason"].as_str().unwrap_or("");
                    if matches!(
                        reason,
                        "installed" | "updated" | "uninstalled" | "policy" | "reloaded"
                    ) {
                        me.reconcile().await;
                    }
                }
                me.emit(event);
            }
        });
    }

    /// Host calls the Node host makes that this service answers.
    async fn node_call(self: &Arc<Self>, method: &str, params: &Value) -> Option<Value> {
        match method {
            "plugins.claim" => {
                let id = s(params, "pluginId").to_string();
                let run = self.claim(&id).await;
                Some(json!({ "result": { "run": run } }))
            }
            "features.report" => {
                let companion = params.get("companion").and_then(Value::as_bool) == Some(true);
                self.node_companion.store(companion, Ordering::Relaxed);
                self.report_features().await;
                Some(json!({ "result": {} }))
            }
            _ => None,
        }
    }

    /// Whether the Node host should run `id`: only plugins the engine cannot run, and dev links.
    pub async fn claim(self: &Arc<Self>, id: &str) -> bool {
        self.reconcile().await;
        match self.plugins.lock().await.get(id) {
            Some(p) => p.node,
            None => true,
        }
    }

    /// Re-reads state.json and brings the loaded set in line with it.
    async fn reconcile(self: &Arc<Self>) {
        if self.stopping.load(Ordering::Relaxed) {
            return;
        }
        let state = self.state.load();
        let mut need_node = false;
        {
            let mut plugins = self.plugins.lock().await;
            let gone: Vec<String> = plugins
                .iter()
                .filter(|(id, p)| match &p.dev {
                    None => !state.installed.contains_key(*id),
                    // A link the Node host runs, unlinked there.
                    Some(dir) => {
                        p.node
                            && !state
                                .dev_links
                                .iter()
                                .any(|l| Path::new(&l.path) == dir.as_path())
                    }
                })
                .map(|(id, _)| id)
                .cloned()
                .collect();
            for id in gone {
                if let Some(p) = plugins.remove(&id) {
                    self.stop_engine(&id, p.engine).await;
                }
                self.settings.lock().unwrap().remove(&id);
                self.logs.drop_plugin(&id);
            }
            dev::refresh_node_links(&mut plugins);
            for record in state.installed.values() {
                if plugins.get(&record.id).is_some_and(|p| p.dev.is_some()) {
                    continue;
                }
                let same = plugins.get(&record.id).is_some_and(|p| {
                    p.record.version == record.version
                        && p.record.enabled == record.enabled
                        && p.record.granted_capabilities == record.granted_capabilities
                });
                if same {
                    if let Some(p) = plugins.get_mut(&record.id) {
                        p.record = record.clone();
                    }
                } else {
                    need_node |= self.load_installed(&mut plugins, record.clone()).await;
                }
            }
        }
        if need_node {
            self.start_node();
        }
        self.report_features().await;
    }

    // ------------------------------------------------------------------ policy

    fn dev_mode_active(&self) -> bool {
        self.policy.developer_mode == "allowed" && self.local_linking
    }

    fn owner_allows_remote_control(&self) -> bool {
        self.state
            .get()
            .owner_policy
            .allow_remote_control
            .unwrap_or(true)
    }

    fn auto_update_mode(&self) -> String {
        self.state
            .get()
            .owner_policy
            .auto_update
            .unwrap_or_else(|| self.policy.auto_update.clone())
    }

    pub fn is_remote_control_enabled(&self, id: &str) -> bool {
        self.policy.remote_control == "allowed"
            && self.owner_allows_remote_control()
            && self.state.get().remote_control.iter().any(|x| x == id)
    }

    pub fn policy_view(&self) -> Value {
        json!({
            "enabled": self.policy.enabled,
            "allowUserRepos": self.policy.allow_user_repos,
            "developerMode": self.policy.developer_mode,
            "developerModeEnabled": self.dev_mode_active(),
            "apiVersions": API_VERSIONS,
            "remoteControl": self.policy.remote_control,
            "allowRemoteControl": self.owner_allows_remote_control(),
            "autoUpdate": self.auto_update_mode(),
            "updateCheckMinutes": CHECK_EVERY.as_secs() / 60,
        })
    }

    // ----------------------------------------------------------------- running

    fn data_dir(&self, id: &str) -> PathBuf {
        self.plugins_dir.join("data").join(id)
    }

    fn settings_for(self: &Arc<Self>, id: &str) -> Arc<SettingsFile> {
        let mut map = self.settings.lock().unwrap();
        if let Some(s) = map.get(id) {
            return s.clone();
        }
        let file = Arc::new(SettingsFile::new(&self.data_dir(id)));
        let me = Arc::downgrade(self);
        let owner = id.to_string();
        let weak_file = Arc::downgrade(&file);
        file.on_change(move |key| {
            let (Some(me), Some(file)) = (me.upgrade(), weak_file.upgrade()) else {
                return;
            };
            let engine = me
                .running
                .lock()
                .unwrap()
                .get(&owner)
                .map(|r| r.engine.clone());
            if let Some(e) = engine {
                let value = file.get(key).unwrap_or(Value::Null);
                e.push("settings.change", json!({ "key": key, "value": value }));
            }
        });
        map.insert(id.to_string(), file.clone());
        file
    }

    async fn stop_engine(&self, id: &str, engine: Option<Arc<PluginEngine>>) {
        self.running.lock().unwrap().remove(id);
        if let Some(e) = engine {
            e.deactivate().await;
            // A plugin that did not stop in time leaves its providers behind.
            if let Some(hub) = self.services.get().and_then(|s| s.agents.as_ref()) {
                hub.unregister_plugin_providers(|p| p.plugin_id == id);
                hub.unregister_plugin_env(|_, plugin| plugin == id);
            }
            self.logs.append(id, "info", "stopped", &Value::Null);
        }
    }

    /// Reads and starts one installed plugin; true when the Node host has to run it.
    async fn load_installed(
        self: &Arc<Self>,
        plugins: &mut BTreeMap<String, Loaded>,
        record: InstalledRecord,
    ) -> bool {
        if let Some(old) = plugins.remove(&record.id) {
            self.stop_engine(&record.id, old.engine).await;
        }
        let root = self.plugins_dir.join(&record.id).join(&record.version);
        let mut p = match read_manifest(&root) {
            Ok(manifest) => {
                let issues = super::manifest::issues(&manifest);
                if !issues.is_empty() {
                    tracing::warn!(plugin = %record.id, ?issues, "installed plugin has an invalid manifest");
                }
                Loaded {
                    dev: None,
                    manifest,
                    root,
                    record,
                    engine: None,
                    status: "inactive".into(),
                    error: None,
                    node: false,
                    badges: Arc::new(Mutex::new(json!({}))),
                    notices: Arc::new(Mutex::new(json!([]))),
                }
            }
            Err((incompatible, message)) => {
                tracing::warn!(plugin = %record.id, error = %message, "installed plugin is unreadable");
                // A placeholder so the user can see and uninstall it.
                let manifest = json!({ "id": record.id, "name": record.id, "version": record.version,
                    "apiVersion": 1, "scope": "daemon", "capabilities": [] });
                let id = record.id.clone();
                plugins.insert(
                    id,
                    Loaded {
                        dev: None,
                        manifest,
                        root,
                        record,
                        engine: None,
                        status: if incompatible {
                            "incompatible"
                        } else {
                            "error"
                        }
                        .into(),
                        error: Some(message),
                        node: false,
                        badges: Arc::new(Mutex::new(json!({}))),
                        notices: Arc::new(Mutex::new(json!([]))),
                    },
                );
                return false;
            }
        };
        self.start_runtime(&mut p).await;
        let node = p.node;
        plugins.insert(p.record.id.clone(), p);
        node
    }

    /// `startRuntime`: the policy checks, then the engine.
    async fn start_runtime(self: &Arc<Self>, p: &mut Loaded) {
        let id = s(&p.manifest, "id").to_string();
        if let Some(e) = p.engine.take() {
            self.stop_engine(&id, Some(e)).await;
        }
        p.node = false;
        *p.badges.lock().unwrap() = json!({});
        *p.notices.lock().unwrap() = json!([]);
        let api = p
            .manifest
            .get("apiVersion")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let scope = s(&p.manifest, "scope");
        if !API_VERSIONS.contains(&api) {
            p.status = "incompatible".into();
            p.error = Some(format!(
                "apiVersion {api} is not supported (host supports 1, 2)"
            ));
            return;
        }
        if !self.policy.allows(&id) {
            p.status = "blocked".into();
            p.error = Some("Blocked by this build's plugin policy".into());
            return;
        }
        if !p.record.enabled {
            p.status = "disabled".into();
            p.error = None;
            return;
        }
        if p.manifest
            .pointer("/entry/daemon")
            .and_then(Value::as_str)
            .is_none()
            || scope == "client"
            || scope == "build"
        {
            p.status = "inactive".into();
            p.error = None;
            return;
        }
        let availability = self
            .services
            .get()
            .map(bridge::availability)
            .unwrap_or_else(|| {
                json!({ "agents": false, "providers": false, "workspaces": false, "todos": false,
                    "speech": { "stt": false, "tts": false } })
            });
        // Globals only the Node host has would fail at their first use, long after activation.
        let entry = p
            .manifest
            .pointer("/entry/daemon")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if self.host.is_some() {
            if let Some(why) = super::node_scan::needs_node(&p.root, entry) {
                tracing::info!(plugin = %id, reason = %why, "plugin runs in the Node plugin host");
                p.status = "inactive".into();
                p.error = None;
                p.node = true;
                return;
            }
        }
        let spec = EngineSpec {
            manifest: p.manifest.clone(),
            root_dir: p.root.clone(),
            data_dir: self.data_dir(&id),
            dev: p.dev.is_some(),
            granted: p.record.granted_capabilities.clone(),
            remote_control: self.is_remote_control_enabled(&id),
            host_version: self.version.clone(),
            features: HOST_FEATURES
                .into_iter()
                .chain((availability["providers"] == true).then_some("providers"))
                .map(str::to_string)
                .collect(),
            availability,
            activate_timeout: ACTIVATE_TIMEOUT,
            rpc_timeout: RPC_TIMEOUT,
        };
        let (tx, rx) = tmpsc::unbounded_channel();
        let engine = match PluginEngine::spawn(spec, tx) {
            Ok(e) => Arc::new(e),
            Err(e) => {
                p.status = "error".into();
                p.error = Some(format!("The plugin engine failed to start: {e}"));
                return;
            }
        };
        let watch_agents = Arc::new(AtomicBool::new(false));
        self.serve_engine(
            &id,
            rx,
            (p.badges.clone(), p.notices.clone()),
            watch_agents.clone(),
        );
        // Settings changes reach the engine once it is registered.
        let _ = self.settings_for(&id);
        self.running.lock().unwrap().insert(
            id.clone(),
            Running {
                engine: engine.clone(),
                watch_agents,
            },
        );
        match engine.activate().await {
            Activation::Active => {
                p.status = "active".into();
                p.error = None;
                p.engine = Some(engine);
                let version = s(&p.manifest, "version").to_string();
                self.logs
                    .append(&id, "info", &format!("started v{version}"), &Value::Null);
            }
            Activation::Inactive => {
                self.running.lock().unwrap().remove(&id);
                p.status = "inactive".into();
                p.error = None;
            }
            Activation::Error(e) => {
                self.running.lock().unwrap().remove(&id);
                engine.deactivate().await;
                p.status = "error".into();
                p.error = Some(e);
            }
            Activation::NeedsNode(why) => {
                self.running.lock().unwrap().remove(&id);
                engine.deactivate().await;
                tracing::info!(plugin = %id, reason = %why, "plugin runs in the Node plugin host");
                p.status = "inactive".into();
                p.error = None;
                p.node = true;
            }
        }
    }

    /// Answers one engine's host calls and records what it reports.
    fn serve_engine(
        self: &Arc<Self>,
        id: &str,
        mut rx: tmpsc::UnboundedReceiver<Outbound>,
        (badges, notices): (Arc<Mutex<Value>>, Arc<Mutex<Value>>),
        watch_agents: Arc<AtomicBool>,
    ) {
        let me = Arc::downgrade(self);
        let id = id.to_string();
        tokio::spawn(async move {
            while let Some(out) = rx.recv().await {
                let Some(me) = me.upgrade() else { return };
                match out {
                    Outbound::Call {
                        method,
                        params,
                        reply,
                    } => {
                        let (me, id, watch) = (me.clone(), id.clone(), watch_agents.clone());
                        tokio::spawn(async move {
                            reply.send(me.engine_call(&id, &method, &params, &watch).await);
                        });
                    }
                    Outbound::Notify { message, level } => me.emit(json!({
                        "type": "plugins.notify",
                        "payload": { "pluginId": id, "message": message, "level": level },
                    })),
                    Outbound::Event { event, data } => me.emit(json!({
                        "type": "plugins.event",
                        "payload": { "pluginId": id, "event": event, "data": data },
                    })),
                    Outbound::Badges(v) => {
                        *badges.lock().unwrap() = v;
                        me.changed(Some(&id), "contributions");
                    }
                    Outbound::Notices(v) => {
                        *notices.lock().unwrap() = v;
                        me.changed(Some(&id), "contributions");
                    }
                    Outbound::RefreshPanel(_) => me.changed(Some(&id), "contributions"),
                    Outbound::Log {
                        level,
                        message,
                        detail,
                        ..
                    } => me.logs.append(&id, &level, &message, &detail),
                    Outbound::Audit(entry) => me.append_audit(entry).await,
                }
            }
        });
    }

    async fn engine_call(
        self: &Arc<Self>,
        id: &str,
        method: &str,
        params: &Value,
        watch_agents: &AtomicBool,
    ) -> Value {
        match method {
            "settings.get" => {
                json!({ "result": self.settings_for(id).get(s(params, "key")).unwrap_or(Value::Null) })
            }
            "settings.all" => json!({ "result": self.settings_for(id).all() }),
            "settings.set" => {
                let values = params
                    .get("values")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                match self.settings_for(id).set_many(&values) {
                    Ok(()) => json!({ "result": null }),
                    Err(e) => json!({ "error": { "code": "internal", "message": e.to_string() } }),
                }
            }
            "agents.watch" => {
                watch_agents.store(true, Ordering::Relaxed);
                json!({ "result": {} })
            }
            "todos.watch" => {
                self.watch_todos();
                json!({ "result": {} })
            }
            _ => {
                let svc = self.services.get().cloned().unwrap_or_default();
                bridge::answer(&svc, method, params).await
            }
        }
    }

    /// Long-polls to-do changes for the engines once one subscribes.
    fn watch_todos(self: &Arc<Self>) {
        if self.watch_todos.swap(true, Ordering::Relaxed) {
            return;
        }
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut after = Value::Null;
            loop {
                let Some(me) = me.upgrade() else { return };
                let Some(svc) = me.services.get().cloned() else {
                    return;
                };
                let reply = bridge::answer(&svc, "todos.changes", &json!({ "after": after })).await;
                let Some(result) = reply.get("result") else {
                    drop(me);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                };
                after = result.get("seq").cloned().unwrap_or(Value::Null);
                if let Some(changes) = result.get("changes").and_then(Value::as_array) {
                    let engines = me.engines();
                    for change in changes {
                        for e in &engines {
                            e.push("todos.change", change.clone());
                        }
                    }
                }
            }
        });
    }

    /// Appends to `$FROGG_HOME/plugins/audit.jsonl`; failures are logged, never thrown.
    async fn append_audit(&self, entry: Value) {
        let _guard = self.audit.lock().await;
        let file = self.plugins_dir.join("audit.jsonl");
        let line = format!("{entry}\n");
        let result = (|| {
            use std::io::Write;
            std::fs::create_dir_all(&self.plugins_dir)?;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file)?
                .write_all(line.as_bytes())
        })();
        if let Err(e) = result {
            tracing::warn!(error = %e, "writing the plugin audit log failed");
        }
    }

    // --------------------------------------------------------------- features

    /// Official and brand installs whose plugin is active and declares the feature.
    pub async fn is_feature_unlocked(&self, feature: &str) -> bool {
        if !self.policy.enabled {
            return false;
        }
        let rust = self.plugins.lock().await.values().any(|p| {
            p.status == "active"
                && match p.dev {
                    Some(_) => self.dev_mode_active(),
                    None => matches!(p.record.tier.as_str(), "official" | "brand"),
                }
                && str_list(p.manifest.pointer("/contributes/features"))
                    .iter()
                    .any(|f| f == feature)
        });
        rust || (feature == "companion" && self.node_companion.load(Ordering::Relaxed))
    }

    /// The Companion's gate here. A build with plugins switched off keeps it a plain built-in.
    fn gate_companion(&self, unlocked: bool) {
        if let Some(rt) = crate::companion::runtime() {
            let id = crate::companion::model::PLUGIN_ID;
            rt.set_plugin_gate(
                !self.policy.enabled || unlocked,
                self.feature_plugin_source(id),
            );
        }
    }

    /// `featurePluginSource`: where a client installs the plugin for a feature, or None when this
    /// build cannot.
    fn feature_plugin_source(&self, id: &str) -> Option<Value> {
        (self.policy.enabled && self.policy.official_repo && self.policy.allows(id))
            .then(|| json!({ "id": id, "repoUrl": super::updates::OFFICIAL_URL }))
    }

    /// Tells the Companion's gate, here and in Node, whether it is unlocked, when that changed.
    async fn report_features(&self) {
        let companion = self.is_feature_unlocked("companion").await;
        {
            let mut last = self.reported_companion.lock().unwrap();
            if *last == Some(companion) {
                return;
            }
            *last = Some(companion);
        }
        self.gate_companion(companion);
        if let Some(svc) = self.services.get() {
            let _ =
                bridge::answer(svc, "features.report", &json!({ "companion": companion })).await;
        }
    }

    // ------------------------------------------------------------- agent tools

    /// The service `PluginService::new` built, for the agent MCP tools.
    pub fn global() -> Option<Arc<Self>> {
        GLOBAL.get().and_then(std::sync::Weak::upgrade)
    }

    /// `listAgentConnectors`: plugins this service runs, then the Node host's (dev links and
    /// plugins the engine cannot run) when it is up.
    pub async fn list_agent_connectors(&self) -> Vec<Value> {
        if !self.policy.enabled {
            return Vec::new();
        }
        let mut out: BTreeMap<String, Value> = BTreeMap::new();
        {
            let plugins = self.plugins.lock().await;
            for (id, p) in plugins.iter().filter(|(_, p)| !p.node) {
                if let Some(c) = agent_connector(
                    &p.manifest,
                    &p.status,
                    p.error.as_deref(),
                    &p.record.granted_capabilities,
                    p.record.enabled,
                ) {
                    out.insert(id.clone(), c);
                }
            }
        }
        if let Some(Ok(reply)) = match self.host.as_ref() {
            Some(h) => h.call_if_running("agentConnectors", json!({})).await,
            None => None,
        } {
            for c in reply["connectors"].as_array().cloned().unwrap_or_default() {
                let id = s(&c, "id").to_string();
                if !self.owns(&id).await {
                    out.entry(id).or_insert(c);
                }
            }
        }
        out.into_values().collect()
    }

    /// `callAgentTool` on behalf of `agent_id`; only declared tools of running plugins.
    pub async fn call_agent_tool(
        self: &Arc<Self>,
        plugin_id: &str,
        tool: &str,
        args: Value,
        agent_id: &str,
    ) -> Result<Value, (String, String)> {
        let fail = |c: &str, m: String| Err((c.to_string(), m));
        if !self.policy.enabled {
            return fail("forbidden", "Plugins are disabled for this build".into());
        }
        let engine = {
            let plugins = self.plugins.lock().await;
            match plugins.get(plugin_id) {
                Some(p) if !p.node => {
                    if !p.record.enabled {
                        return fail("not_active", format!("Plugin {plugin_id} is disabled"));
                    }
                    let engine = self
                        .running
                        .lock()
                        .unwrap()
                        .get(plugin_id)
                        .map(|r| r.engine.clone());
                    let Some(engine) = engine.filter(|_| p.status == "active") else {
                        return fail("not_active", format!("Plugin {plugin_id} is {}", p.status));
                    };
                    if !callable_tools(&p.manifest, &p.status, &p.record.granted_capabilities)
                        .iter()
                        .any(|t| t["id"] == tool)
                    {
                        return fail(
                            "not_found",
                            format!("Plugin {plugin_id} has no agent tool {tool}"),
                        );
                    }
                    Some(engine)
                }
                _ => None,
            }
        };
        if let Some(engine) = engine {
            return engine
                .call(
                    &format!("tool.{tool}"),
                    args,
                    json!({ "agentId": agent_id }),
                )
                .await
                .map_err(|e| (e.code, e.message));
        }
        // Not ours: the Node host's, when it is up.
        let reply = match self.host.as_ref() {
            Some(h) => h
                .call_if_running(
                    "agentTool",
                    json!({ "pluginId": plugin_id, "tool": tool, "args": args, "agentId": agent_id }),
                )
                .await,
            None => None,
        };
        match reply {
            Some(Ok(r)) if r.get("error").is_some_and(Value::is_object) => fail(
                s(&r["error"], "code"),
                s(&r["error"], "message").to_string(),
            ),
            Some(Ok(r)) => Ok(r.get("result").cloned().unwrap_or(Value::Null)),
            Some(Err(e)) => fail("internal", e),
            None => fail("not_found", format!("Plugin {plugin_id} is not installed")),
        }
    }

    // ----------------------------------------------------------------- updates

    /// `repos()`: (url, publicKey) for the official, brand and user repositories.
    fn repos(&self) -> Vec<(String, String)> {
        use super::updates::{OFFICIAL_KEY, OFFICIAL_URL};
        let mut out = Vec::new();
        if self.policy.official_repo {
            out.push((OFFICIAL_URL.to_string(), OFFICIAL_KEY.to_string()));
        }
        out.extend(self.policy.repos.iter().cloned());
        if self.policy.allow_user_repos {
            for r in self.state.get().user_repos {
                out.push((r.url, r.public_key));
            }
        }
        out
    }

    /// `findRepo`, by `sameUrl`.
    fn find_repo(&self, url: &str) -> Option<(String, String)> {
        let trim = |u: &str| u.trim_end_matches('/').to_string();
        self.repos().into_iter().find(|(u, _)| trim(u) == trim(url))
    }

    /// `cachedUpdate`.
    fn cached_update(&self, record: &InstalledRecord) -> Option<String> {
        if record.pinned == Some(true) {
            return None;
        }
        let url = self
            .find_repo(&record.repo_url)
            .map_or_else(|| record.repo_url.clone(), |(u, _)| u);
        let range = if record.preinstalled == Some(true) {
            self.policy
                .preinstalled_ranges
                .get(&record.id)
                .map(String::as_str)
        } else {
            None
        };
        self.indexes
            .update_for(&url, &record.id, &record.version, range)
    }

    /// The newer version a source has: of an installed plugin, or of a dev link's plugin.
    fn offered(&self, record: &InstalledRecord) -> Option<String> {
        if record.tier == "dev" {
            self.published(record).map(|(_, v)| v.version)
        } else {
            self.cached_update(record)
        }
    }

    /// Refetches stale indexes of the repos these plugins could be updated from; clients refetch
    /// when an update appears or goes.
    async fn read_sources(self: &Arc<Self>, ids: Vec<(String, InstalledRecord)>) {
        let repos: Vec<(String, String)> = {
            let mut seen = Vec::new();
            for (_, r) in &ids {
                // A dev link came from no source: any may have its plugin.
                let from: Vec<(String, String)> = if r.tier == "dev" {
                    self.resolved_repos()
                        .into_iter()
                        .map(|r| (r.url, r.public_key))
                        .collect()
                } else {
                    self.find_repo(&r.repo_url).into_iter().collect()
                };
                for repo in from {
                    if self.indexes.stale(&repo.0) && !seen.contains(&repo) {
                        seen.push(repo);
                    }
                }
            }
            seen
        };
        if repos.is_empty() || self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        let before: Vec<Option<String>> = ids.iter().map(|(_, r)| self.offered(r)).collect();
        for (url, key) in repos {
            let r = super::updates::fetch_index(&url, &key).await;
            if let Err(e) = &r {
                tracing::warn!(url, error = %e, "could not read a plugin source");
            }
            self.indexes.put_result(&url, r);
        }
        self.refreshing.store(false, Ordering::SeqCst);
        for ((id, r), was) in ids.iter().zip(before) {
            if self.offered(r) != was {
                self.changed(Some(id), "status");
            }
        }
    }

    async fn update_records(&self) -> Vec<(String, InstalledRecord)> {
        self.plugins
            .lock()
            .await
            .iter()
            .map(|(id, p)| (id.clone(), p.record.clone()))
            .collect()
    }

    /// Reads stale sources in the background.
    async fn refresh_own_updates(self: &Arc<Self>) {
        if cfg!(test) {
            return;
        }
        let ids = self.update_records().await;
        let me = self.clone();
        tokio::spawn(async move { me.read_sources(ids).await });
    }

    /// What this service knows of a plugin's updates, whichever host runs it.
    fn add_update_state(&self, v: &mut Value, p: &Loaded) {
        let id = &p.record.id;
        if p.dev.is_some() {
            v["published"] = match self.published(&p.record) {
                Some((repo, ver)) => json!({
                    "version": ver.version, "apiVersion": ver.api_version,
                    "capabilities": ver.capabilities, "repoUrl": repo.url, "repoName": repo.name,
                }),
                None => Value::Null,
            };
        } else {
            v["updateAvailable"] = json!(self.cached_update(&p.record));
        }
        v["updateError"] = match self.failed_updates.lock().unwrap().get(id) {
            Some(f) => json!({ "version": f.version, "message": f.message }),
            None => Value::Null,
        };
    }

    // ------------------------------------------------------------------- views

    fn view(&self, p: &Loaded) -> Value {
        let mut v = self.base_view(p);
        self.add_update_state(&mut v, p);
        v
    }

    fn base_view(&self, p: &Loaded) -> Value {
        let m = &p.manifest;
        let opt = |k: &str| m.get(k).cloned().unwrap_or(Value::Null);
        if let Some(dir) = &p.dev {
            return json!({
                "id": m["id"], "name": m["name"], "version": m["version"],
                "apiVersion": m["apiVersion"], "scope": m["scope"],
                "description": opt("description"), "author": opt("author"),
                "homepage": opt("homepage"),
                "source": "dev", "repoUrl": null, "devPath": dir.to_string_lossy(),
                "enabled": true,
                "status": p.status, "error": p.error,
                "capabilities": m.get("capabilities").cloned().unwrap_or(json!([])),
                "grantedCapabilities": p.record.granted_capabilities,
                "updateAvailable": null, "preinstalled": false,
                "features": str_list(m.pointer("/contributes/features")),
                "installedAt": null,
                "remoteControl": self.is_remote_control_enabled(&p.record.id),
            });
        }
        json!({
            "id": m["id"], "name": m["name"], "version": m["version"],
            "apiVersion": m["apiVersion"], "scope": m["scope"],
            "description": opt("description"), "author": opt("author"), "homepage": opt("homepage"),
            "source": p.record.tier, "repoUrl": p.record.repo_url, "devPath": null,
            "enabled": p.record.enabled,
            "status": p.status, "error": p.error,
            "capabilities": m.get("capabilities").cloned().unwrap_or(json!([])),
            "grantedCapabilities": p.record.granted_capabilities,
            "updateAvailable": self.cached_update(&p.record),
            "pinned": p.record.pinned == Some(true),
            "preinstalled": p.record.preinstalled == Some(true),
            "features": str_list(m.pointer("/contributes/features")),
            "installedAt": p.record.installed_at,
            "remoteControl": self.is_remote_control_enabled(&p.record.id),
        })
    }

    /// The Node host's answer to a request, when it is up.
    async fn node_session_if_running(&self, client_id: &str, message: Value) -> Option<Value> {
        let host = self.host.as_ref()?;
        let r = host
            .call_if_running(
                "session",
                json!({ "clientId": client_id, "message": message }),
            )
            .await?
            .ok()?;
        r.get("messages")?
            .as_array()?
            .first()?
            .get("payload")
            .cloned()
    }

    async fn list(self: &Arc<Self>, client_id: &str) -> Value {
        if !self.policy.enabled {
            return json!({ "plugins": [], "policy": self.policy_view() });
        }
        let node = self
            .node_session_if_running(
                client_id,
                json!({ "type": "plugins.list.request", "requestId": "rs" }),
            )
            .await;
        let node_views: HashMap<String, Value> = node
            .as_ref()
            .and_then(|n| n.get("plugins"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|v| (s(v, "id").to_string(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut out: BTreeMap<String, Value> = BTreeMap::new();
        {
            let plugins = self.plugins.lock().await;
            for (id, p) in plugins.iter() {
                let view = match node_views.get(id) {
                    Some(nv) if p.node => {
                        // The Node host reads no sources.
                        let mut v = nv.clone();
                        self.add_update_state(&mut v, p);
                        v
                    }
                    _ => self.view(p),
                };
                out.insert(id.clone(), view);
            }
            for (id, nv) in node_views {
                out.entry(id).or_insert(nv);
            }
        }
        self.refresh_own_updates().await;
        json!({ "plugins": out.into_values().collect::<Vec<_>>(), "policy": self.policy_view() })
    }

    async fn contributions(self: &Arc<Self>, client_id: &str) -> Value {
        let mut out: BTreeMap<String, Value> = BTreeMap::new();
        let mut rust_ids = std::collections::HashSet::new();
        {
            let plugins = self.plugins.lock().await;
            for (id, p) in plugins.iter() {
                if p.node {
                    continue;
                }
                rust_ids.insert(id.clone());
                let Some(c) = p.manifest.get("contributes") else {
                    continue;
                };
                if p.status != "active" {
                    continue;
                }
                let granted = &p.record.granted_capabilities;
                let has = |c: &str| granted.iter().any(|g| g == c);
                if !has("ui.contribute") && !has("rpc") && !has("settings.store") {
                    continue;
                }
                let list = |k: &str| c.get(k).cloned().unwrap_or(json!([]));
                out.insert(
                    id.clone(),
                    json!({
                        "pluginId": id, "pluginName": p.manifest["name"], "dev": p.dev.is_some(),
                        "commands": list("commands"), "sessionActions": list("sessionActions"),
                        "panels": list("panels"), "views": list("views"),
                        "composerActions": list("composerActions"), "tabs": list("tabs"),
                        "settings": list("settings"),
                        "themes": if has("ui.contribute") { list("themes") } else { json!([]) },
                        "layouts": if has("ui.contribute") { list("layouts") } else { json!([]) },
                        "badges": p.badges.lock().unwrap().clone(),
                        "notices": p.notices.lock().unwrap().clone(),
                    }),
                );
            }
        }
        if let Some(node) = self
            .node_session_if_running(
                client_id,
                json!({ "type": "plugins.get_contributions.request", "requestId": "rs" }),
            )
            .await
        {
            for c in node["contributions"]
                .as_array()
                .cloned()
                .unwrap_or_default()
            {
                let id = s(&c, "pluginId").to_string();
                if !rust_ids.contains(&id) {
                    out.insert(id, c);
                }
            }
        }
        json!({ "contributions": out.into_values().collect::<Vec<_>>() })
    }

    // --------------------------------------------------------------- requests

    /// Whether this service runs `id` itself (installed, and not handed to Node).
    async fn owns(&self, id: &str) -> bool {
        self.plugins.lock().await.get(id).is_some_and(|p| !p.node)
    }

    /// Runs one `plugins.*` session message; returns the session messages to send back.
    pub async fn session(self: &Arc<Self>, client_id: &str, message: &Value) -> Vec<Value> {
        let kind = s(message, "type");
        let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
        let response_type = kind
            .strip_suffix(".request")
            .map(|b| format!("{b}.response"))
            .unwrap_or_default();
        let id_field = match kind {
            "plugins.rpc.call.request" => "pluginId",
            _ => "id",
        };
        let id = s(message, id_field).to_string();
        let native = match kind {
            "plugins.list.request"
            | "plugins.get_contributions.request"
            | "plugins.policy.set.request"
            | "plugins.dev.set_enabled.request"
            | "plugins.repos.list.request"
            | "plugins.repos.add.request"
            | "plugins.repos.remove.request"
            | "plugins.get_catalog.request"
            | "plugins.install.request"
            | "plugins.dev.link.request"
            // The folder is known here even when the Node host runs the plugin.
            | dev::GET_CLIENT => true,
            "plugins.update.request"
            | "plugins.uninstall.request"
            | "plugins.dev.unlink.request" => {
                self.plugins.lock().await.contains_key(&id) || !self.node_may_know(&id).await
            }
            "plugins.set_enabled.request"
            | "plugins.set_remote_control.request"
            | "plugins.rpc.call.request"
            | "plugins.get_logs.request"
            | "plugins.settings.get.request"
            | "plugins.settings.set.request" => {
                // Plugins the Node host runs (and dev links) are its to answer.
                self.owns(&id).await || !self.node_may_know(&id).await
            }
            _ => false,
        };
        if !native {
            return self.forward(client_id, message, kind, &id).await;
        }
        let result = if !self.policy.enabled && kind != "plugins.list.request" {
            Err(err("forbidden", "Plugins are disabled for this build"))
        } else {
            self.native(client_id, kind, &id, message).await
        };
        let reply = match result {
            Ok(mut fields) => {
                fields["requestId"] = request_id;
                fields["error"] = Value::Null;
                json!({ "type": response_type, "payload": fields })
            }
            Err(Fail(code, msg, caps)) => {
                let mut reply = error_reply(message, &code, &msg);
                if let Some(caps) = caps {
                    reply["payload"]["error"]["capabilities"] = json!(caps);
                }
                reply
            }
        };
        vec![reply]
    }

    /// Whether the Node host may hold `id` (a plugin it runs or a dev link).
    async fn node_may_know(&self, id: &str) -> bool {
        self.plugins.lock().await.get(id).is_some_and(|p| p.node)
    }

    async fn native(
        self: &Arc<Self>,
        client_id: &str,
        kind: &str,
        id: &str,
        m: &Value,
    ) -> Result<Value, Fail> {
        let enabled = m.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        match kind {
            "plugins.list.request" => Ok(self.list(client_id).await),
            "plugins.get_contributions.request" => Ok(self.contributions(client_id).await),
            "plugins.dev.set_enabled.request" => Ok(json!({ "policy": self.policy_view() })),
            "plugins.repos.list.request" => self.list_repos(),
            "plugins.repos.add.request" => self.add_repo(m).await,
            "plugins.repos.remove.request" => self.remove_repo(s(m, "url")).await,
            "plugins.get_catalog.request" => {
                self.catalog(m.get("refresh").and_then(Value::as_bool) == Some(true))
                    .await
            }
            "plugins.install.request" => self.install(m, false).await,
            "plugins.update.request" => self.update(m).await,
            "plugins.uninstall.request" => self.uninstall(id).await,
            "plugins.dev.link.request" => self.dev_link(client_id, m).await,
            "plugins.dev.unlink.request" => self.dev_unlink(id).await,
            dev::GET_CLIENT => self.dev_client(id).await,
            "plugins.policy.set.request" => self.set_owner_policy(client_id, m).await,
            "plugins.set_enabled.request" => self.set_enabled(id, enabled).await,
            "plugins.set_remote_control.request" => self.set_remote_control(id, enabled).await,
            "plugins.rpc.call.request" => {
                let engine = {
                    let plugins = self.plugins.lock().await;
                    let p = plugins
                        .get(id)
                        .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))?;
                    p.engine
                        .clone()
                        .ok_or_else(|| err("not_active", format!("Plugin {id} is {}", p.status)))?
                };
                let context = if client_id.is_empty() {
                    json!({})
                } else {
                    json!({ "clientId": client_id })
                };
                let params = m.get("params").cloned().unwrap_or(Value::Null);
                match engine.call(s(m, "method"), params, context).await {
                    Ok(result) => Ok(json!({ "result": result })),
                    Err(e) => Err(Fail(e.code, e.message, None)),
                }
            }
            "plugins.get_logs.request" => {
                self.require(id).await?;
                let after = m.get("after").and_then(Value::as_u64).unwrap_or(0);
                let wait = m.get("waitMs").and_then(Value::as_u64).unwrap_or(0);
                Ok(self.logs.read(id, after, wait).await)
            }
            "plugins.settings.get.request" => {
                let manifest = self.require(id).await?;
                let fields = manifest
                    .pointer("/contributes/settings")
                    .cloned()
                    .unwrap_or(json!([]));
                let stored = self.settings_for(id).all();
                let mut values = Map::new();
                for f in fields.as_array().cloned().unwrap_or_default() {
                    let key = s(&f, "key");
                    if let Some(v) = stored.get(key) {
                        let v = if s(&f, "type") == "secret" {
                            json!("")
                        } else {
                            v.clone()
                        };
                        values.insert(key.to_string(), v);
                    }
                }
                Ok(json!({ "fields": fields, "values": values }))
            }
            "plugins.settings.set.request" => {
                let (manifest, granted) = {
                    let plugins = self.plugins.lock().await;
                    let p = plugins
                        .get(id)
                        .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))?;
                    (p.manifest.clone(), p.record.granted_capabilities.clone())
                };
                if !granted.iter().any(|g| g == "settings.store") {
                    return Err(err("forbidden", format!("{id} has no settings store")));
                }
                let fields: HashMap<String, Value> = manifest
                    .pointer("/contributes/settings")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|f| (s(f, "key").to_string(), f.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut clean = Map::new();
                let values = m
                    .get("values")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                for (key, value) in values {
                    let field = fields.get(&key).ok_or_else(|| {
                        err("invalid_request", format!("{key} is not a setting of {id}"))
                    })?;
                    if !value.is_null() && !valid_setting(field, &value) {
                        return Err(err(
                            "invalid_request",
                            format!("{key} must be a valid {}", s(field, "type")),
                        ));
                    }
                    clean.insert(key, value);
                }
                self.settings_for(id)
                    .set_many(&clean)
                    .map_err(|e| err("internal", e.to_string()))?;
                self.changed(Some(id), "settings");
                Ok(json!({ "success": true }))
            }
            _ => Err(err("invalid_request", format!("Unknown request {kind}"))),
        }
    }

    async fn require(&self, id: &str) -> Result<Value, Fail> {
        self.plugins
            .lock()
            .await
            .get(id)
            .map(|p| p.manifest.clone())
            .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))
    }

    async fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<Value, Fail> {
        let (view, node) = {
            let mut plugins = self.plugins.lock().await;
            let p = plugins
                .get_mut(id)
                .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))?;
            if p.dev.is_some() {
                return Err(err(
                    "invalid_request",
                    format!("{id} is dev-linked; unlink it to stop it"),
                ));
            }
            let mut next = p.record.clone();
            next.enabled = enabled;
            let saved = next.clone();
            self.state
                .update(|s| {
                    s.installed.insert(saved.id.clone(), saved);
                })
                .map_err(|e| err("internal", e.to_string()))?;
            p.record = next;
            self.start_runtime(p).await;
            (self.view(p), p.node)
        };
        // Node's copy of the record follows; a plugin that needs Node starts there.
        self.sync_node(id, node).await;
        self.changed(Some(id), if enabled { "enabled" } else { "disabled" });
        self.report_features().await;
        Ok(json!({ "plugin": view }))
    }

    async fn set_remote_control(self: &Arc<Self>, id: &str, enabled: bool) -> Result<Value, Fail> {
        let view = {
            let plugins = self.plugins.lock().await;
            let p = plugins
                .get(id)
                .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))?;
            if enabled && self.policy.remote_control == "forbidden" {
                return Err(err(
                    "forbidden",
                    "This build does not allow plugin remote control",
                ));
            }
            self.state
                .update(|s| {
                    s.remote_control.retain(|x| x != id);
                    if enabled {
                        s.remote_control.push(id.to_string());
                    }
                })
                .map_err(|e| err("internal", e.to_string()))?;
            if let Some(e) = p.engine.as_ref() {
                e.set_remote_control(self.is_remote_control_enabled(id));
            }
            self.view(p)
        };
        self.sync_node(id, false).await;
        self.changed(Some(id), "remote_control");
        Ok(json!({ "plugin": view }))
    }

    async fn set_owner_policy(self: &Arc<Self>, client_id: &str, m: &Value) -> Result<Value, Fail> {
        let auto_update = m
            .get("autoUpdate")
            .and_then(Value::as_str)
            .map(String::from);
        let allow = m.get("allowRemoteControl").and_then(Value::as_bool);
        if let Some(a) = auto_update.as_deref() {
            if !AUTO_UPDATE_MODES.contains(&a) {
                return Err(err(
                    "invalid_request",
                    format!("autoUpdate must be one of {}", AUTO_UPDATE_MODES.join(", ")),
                ));
            }
        }
        let plugins = self.plugins.lock().await;
        let before: Vec<(String, bool)> = plugins
            .keys()
            .map(|id| (id.clone(), self.is_remote_control_enabled(id)))
            .collect();
        // The Node host flips its own plugins' remote control when it writes the policy.
        let by_node = self
            .node_session_if_running(client_id, m.clone())
            .await
            .is_some_and(|p| p["error"].is_null());
        if by_node {
            self.state.load();
        } else {
            self.state
                .update(|s| {
                    if let Some(a) = allow {
                        s.owner_policy.allow_remote_control = Some(a);
                    }
                    if let Some(a) = auto_update.clone() {
                        s.owner_policy.auto_update = Some(a);
                    }
                })
                .map_err(|e| err("internal", e.to_string()))?;
        }
        for (id, was) in before {
            let now = self.is_remote_control_enabled(&id);
            if now != was {
                if let Some(e) = plugins.get(&id).and_then(|p| p.engine.as_ref()) {
                    e.set_remote_control(now);
                }
            }
        }
        drop(plugins);
        if !by_node {
            self.changed(None, "policy");
        }
        Ok(json!({ "policy": self.policy_view() }))
    }

    /// After this service wrote state.json: the Node host re-reads it, and (re)starts `id` when it
    /// has to run it.
    async fn sync_node(self: &Arc<Self>, id: &str, start: bool) {
        let Some(host) = self.host.as_ref() else {
            if start {
                self.start_node();
            }
            return;
        };
        let params = json!({ "pluginId": id });
        if start {
            // Node's start loads and claims every plugin; if it was already up, reload this one.
            if let Err(e) = host.call("sync", params).await {
                tracing::warn!(plugin = %id, error = %e, "the Node plugin host did not take the plugin");
            }
        } else if let Some(Err(e)) = host.call_if_running("sync", json!({})).await {
            tracing::warn!(error = %e, "the Node plugin host did not re-read plugin state");
        }
    }

    /// Requests the Node host answers: anything about a plugin it runs.
    async fn forward(
        self: &Arc<Self>,
        client_id: &str,
        message: &Value,
        kind: &str,
        id: &str,
    ) -> Vec<Value> {
        let Some(host) = self.host.as_ref() else {
            return vec![error_reply(
                message,
                "not_active",
                "The plugin host is not available",
            )];
        };
        // An update or uninstall replaces the files under a running engine: stop it first.
        // Reconcile restarts it when the request fails.
        if matches!(kind, "plugins.update.request" | "plugins.uninstall.request") {
            let mut plugins = self.plugins.lock().await;
            if plugins.get(id).is_some_and(|p| !p.node) {
                if let Some(p) = plugins.remove(id) {
                    self.stop_engine(id, p.engine).await;
                }
            }
        }
        let mut out = host.session(client_id, message).await;
        if matches!(
            kind,
            "plugins.install.request"
                | "plugins.update.request"
                | "plugins.uninstall.request"
                | "plugins.set_enabled.request"
                | "plugins.set_remote_control.request"
        ) {
            self.reconcile().await;
        }
        // Views of plugins this service runs come from here.
        for reply in out.iter_mut() {
            let pid = s(&reply["payload"]["plugin"], "id").to_string();
            if pid.is_empty() {
                continue;
            }
            let plugins = self.plugins.lock().await;
            if let Some(p) = plugins.get(&pid).filter(|p| !p.node) {
                reply["payload"]["plugin"] = self.view(p);
            }
        }
        out
    }

    /// Updates plugins the auto-update mode covers.
    async fn auto_update(self: &Arc<Self>) {
        let updated = self.run_auto_update().await;
        if !updated.is_empty() {
            tracing::info!(plugins = ?updated, "auto-updated plugins");
        }
    }
}

/// `isValidSettingValue`.
fn valid_setting(field: &Value, value: &Value) -> bool {
    match s(field, "type") {
        "string" | "secret" => value.is_string(),
        "number" => value.as_f64().is_some_and(f64::is_finite),
        "boolean" => value.is_boolean(),
        "select" => value.as_str().is_some_and(|v| {
            field["options"]
                .as_array()
                .is_some_and(|o| o.iter().any(|o| o["value"] == v))
        }),
        _ => false,
    }
}

mod dev;
mod manage;
#[cfg(test)]
mod tests;
