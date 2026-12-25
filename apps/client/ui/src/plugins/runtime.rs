//! Installed client plugins on this device and their running sandboxes (ui-next
//! `client-runtime/runtime-store.ts`). Records live in `localStorage` (the Tauri WebView
//! persists it); each enabled one runs a hidden background sandbox, and each open view runs its
//! own visible sandbox sharing the plugin's grants, settings and events.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use futures::FutureExt;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use wasm_bindgen::JsCast;

use super::bridge::{self, Op};
use super::dev::{self, HostKey};
use super::index::{self, Index, IndexVersion};
use super::sandbox::{CallHandler, OnHandled, Sandbox, Spec, ViewSpec};
use super::verify;
use super::Error;
use crate::shell::toast::{Toast, ToastKind};
use crate::theme::tokens;

const STORAGE_KEY: &str = "frogg.client-plugins.v1";

/// One plugin installed on this device: a `client`-scope plugin, or the client half of a
/// `hybrid` plugin whose daemon half lives on a host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub id: String,
    pub version: String,
    /// official | brand | user
    pub source: String,
    pub repo_url: Option<String>,
    pub enabled: bool,
    pub granted_capabilities: Vec<String>,
    pub manifest: Value,
    /// The verified client entry module.
    pub entry_source: String,
    /// Device-local `ctx.settings` values.
    #[serde(default)]
    pub settings: Map<String, Value>,
    #[serde(default)]
    pub installed_at: String,
    /// The host whose dev link this is; `None` for a verified copy, the only kind stored.
    #[serde(skip)]
    pub dev: Option<HostKey>,
}

impl Record {
    pub fn name(&self) -> String {
        self.manifest["name"]
            .as_str()
            .unwrap_or(&self.id)
            .to_owned()
    }
    pub fn scope(&self) -> &str {
        self.manifest["scope"].as_str().unwrap_or_default()
    }
    /// `contributes.views` as `(id, title)`.
    pub fn views(&self) -> Vec<(String, String)> {
        self.list("views")
    }
    /// `contributes.panels` as `(id, title)`.
    pub fn panels(&self) -> Vec<(String, String)> {
        self.list("panels")
    }
    fn list(&self, key: &str) -> Vec<(String, String)> {
        self.manifest["contributes"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                let id = v["id"].as_str()?;
                Some((id.to_owned(), v["title"].as_str().unwrap_or(id).to_owned()))
            })
            .collect()
    }
    fn valid(&self) -> bool {
        index::valid_id(&self.id)
            && self.manifest["id"] == self.id.as_str()
            && self.manifest.is_object()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum RunState {
    Starting,
    Active,
    Error(String),
    Disabled,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Store {
    pub loaded: bool,
    pub load_error: Option<String>,
    pub records: Vec<Record>,
    pub status: HashMap<String, RunState>,
    /// Methods each running plugin answers with `ctx.rpc.handle`.
    pub handled: HashMap<String, Vec<String>>,
    /// What the active host sent for the plugins it links from a folder.
    pub dev: HashMap<String, dev::Half>,
}

impl Store {
    /// The copy of `id` that may run now: the active host's linked one once accepted, which
    /// stands in for a signed copy, or the signed one.
    pub fn record(&self, id: &str) -> Option<&Record> {
        match self.dev.get(id).filter(|h| h.shadows()) {
            Some(h) => h.record.as_ref().filter(|_| h.state == dev::State::Ready),
            None => self.signed(id),
        }
    }
    /// The verified copy installed on this device.
    pub fn signed(&self, id: &str) -> Option<&Record> {
        self.records.iter().find(|r| r.id == id)
    }
    pub fn active(&self, id: &str) -> bool {
        self.status.get(id) == Some(&RunState::Active)
    }
}

thread_local! {
    static STORE: Cell<Option<RwSignal<Store>>> = const { Cell::new(None) };
    static RUNNING: RefCell<HashMap<String, Rc<Sandbox>>> = RefCell::new(HashMap::new());
    static VIEWS: RefCell<HashMap<String, Vec<Rc<Sandbox>>>> = RefCell::new(HashMap::new());
    /// Bumped per start so a slow start that lost the race never registers.
    static GENERATION: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
    static COMPOSER: Cell<Option<RwSignal<String>>> = const { Cell::new(None) };
    static AUDIO: RefCell<Option<web_sys::HtmlAudioElement>> = const { RefCell::new(None) };
}

pub fn store() -> RwSignal<Store> {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    let owner = crate::state::app_root();
    let s = owner.with(|| RwSignal::new(Store::default()));
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

/// The composer `ctx.composer.insertText` writes into: the last one mounted or focused.
pub fn register_composer(text: RwSignal<String>) {
    COMPOSER.with(|c| c.set(Some(text)));
}

pub fn unregister_composer(text: RwSignal<String>) {
    COMPOSER.with(|c| {
        if c.get() == Some(text) {
            c.set(None);
        }
    });
}

fn set_status(id: &str, s: RunState) {
    store().update(|st| {
        st.status.insert(id.to_owned(), s);
    });
}

// ---- device storage ----------------------------------------------------------------------

fn load_records() -> Result<Vec<Record>, String> {
    let Some(text) = crate::state::storage::get(STORAGE_KEY) else {
        return Ok(Vec::new());
    };
    let raw: Vec<Value> = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value::<Record>(v).ok())
        .filter(Record::valid)
        .collect())
}

fn save_records(records: &[Record]) -> Result<(), Error> {
    let text = serde_json::to_string(records).map_err(|e| Error::new("internal", e.to_string()))?;
    let storage = web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .ok_or_else(|| Error::new("incompatible", "This device has no storage for plugins"))?;
    storage
        .set_item(STORAGE_KEY, &text)
        .map_err(|_| Error::new("internal", "This device's plugin storage is full"))
}

fn persist(record: Record) -> Result<(), Error> {
    let mut records = store().with_untracked(|s| s.records.clone());
    records.retain(|r| r.id != record.id);
    records.push(record);
    save_records(&records)?;
    store().update(|s| s.records = records);
    Ok(())
}

// ---- start / stop -------------------------------------------------------------------------

fn stop(id: &str) {
    if let Some(sb) = RUNNING.with(|r| r.borrow_mut().remove(id)) {
        sb.close();
    }
    for sb in VIEWS
        .with(|v| v.borrow_mut().remove(id))
        .unwrap_or_default()
    {
        sb.close();
    }
    store().update(|s| {
        s.handled.remove(id);
    });
}

fn bump(id: &str) -> u64 {
    GENERATION.with(|g| {
        let mut g = g.borrow_mut();
        let n = g.entry(id.to_owned()).or_default();
        *n += 1;
        *n
    })
}

fn current(id: &str, gen: u64) -> bool {
    GENERATION.with(|g| g.borrow().get(id) == Some(&gen))
}

/// Stops `id`, and any start of it still under way.
pub(super) fn halt(id: &str) {
    stop(id);
    bump(id);
    store().update(|s| {
        s.status.remove(id);
    });
}

pub(super) async fn start(record: Record) {
    let id = record.id.clone();
    // A copy that isn't the one to run now: the host links this id, or stopped doing so.
    let stale = store().with_untracked(|s| s.record(&id).is_none_or(|r| r.dev != record.dev));
    if stale {
        return;
    }
    stop(&id);
    let gen = bump(&id);
    if !record.enabled {
        set_status(&id, RunState::Disabled);
        return;
    }
    set_status(&id, RunState::Starting);
    let on_handled: OnHandled = {
        let id = id.clone();
        Rc::new(move |methods| {
            store().update(|s| {
                s.handled.insert(id.clone(), methods);
            })
        })
    };
    let r = Sandbox::start(
        Spec {
            plugin_id: &id,
            version: &record.version,
            capabilities: &record.granted_capabilities,
            code: &record.entry_source,
            dev: record.dev.as_ref(),
            view: None,
        },
        call_handler(ViewHooks::default()),
        Some(on_handled),
    )
    .await;
    if !current(&id, gen) {
        if let Ok(sb) = r {
            sb.close();
        }
        return;
    }
    match r {
        Ok(sb) => {
            let handled = sb.handled();
            RUNNING.with(|m| m.borrow_mut().insert(id.clone(), sb));
            store().update(|s| {
                s.handled.insert(id.clone(), handled);
            });
            set_status(&id, RunState::Active);
        }
        Err(e) => set_status(&id, RunState::Error(e.message)),
    }
}

/// Reads installed client plugins from device storage and starts the enabled ones. Once.
pub fn load() {
    if store().with_untracked(|s| s.loaded) {
        return;
    }
    match load_records() {
        Ok(records) => {
            store().update(|s| {
                s.loaded = true;
                s.records = records.clone();
            });
            for r in records {
                spawn_local(start(r));
            }
        }
        Err(e) => store().update(|s| {
            s.loaded = true;
            s.load_error = Some(e);
        }),
    }
}

// ---- ctx calls ----------------------------------------------------------------------------

/// What the page around a view does for it.
#[derive(Clone, Copy, Default)]
pub struct ViewHooks {
    pub close: Option<Callback<()>>,
    /// Opens the plugin's Settings tab; `None` when it has none.
    pub open_settings: Option<Callback<()>>,
}

/// Answers ctx calls from one sandbox; `hooks` for the view it renders, if any.
fn call_handler(hooks: ViewHooks) -> CallHandler {
    Rc::new(move |sb: Rc<Sandbox>, op: Value, args: Value| {
        async move { execute(&sb, hooks, &op, &args).await }.boxed_local()
    })
}

async fn execute(
    sb: &Rc<Sandbox>,
    hooks: ViewHooks,
    op: &Value,
    args: &Value,
) -> Result<Value, Error> {
    let id = sb.plugin_id.clone();
    let record = store()
        // Only the copy this sandbox was started for: another one has other grants and settings.
        .with_untracked(|s| s.record(&id).filter(|r| r.dev == sb.dev).cloned())
        .ok_or_else(|| Error::new("not_active", format!("{id} is not installed")))?;
    let op = bridge::check(&id, &record.granted_capabilities, op, args)?;
    let app = crate::state::get();
    Ok(match op {
        Op::Log { level, message } => {
            let line = format!("[plugin {id}] {message}");
            match level.as_str() {
                "error" => web_sys::console::error_1(&line.into()),
                "warn" => web_sys::console::warn_1(&line.into()),
                _ => web_sys::console::info_1(&line.into()),
            }
            Value::Null
        }
        Op::SettingsGet(k) => record.settings.get(&k).cloned().unwrap_or(Value::Null),
        Op::SettingsAll => Value::Object(record.settings.clone()),
        op @ (Op::SettingsSet(..) | Op::SettingsDelete(_)) => {
            // Re-read: another sandbox of this plugin may have written since `record` was taken.
            let latest = store()
                .with_untracked(|s| s.record(&id).filter(|r| r.dev == sb.dev).cloned())
                .ok_or_else(|| Error::new("not_active", "Plugin stopped"))?;
            let settings = bridge::apply_settings(&latest.settings, &op)?;
            match &latest.dev {
                Some(host) => dev::save_settings(host, &id, settings)?,
                None => persist(Record { settings, ..latest })?,
            }
            Value::Null
        }
        Op::RpcCall { method, params } => {
            if record.scope() != "hybrid" {
                return Err(Error::new(
                    "not_active",
                    format!("{id} has no daemon half to call"),
                ));
            }
            let c = match &record.dev {
                Some(host) => dev::client_for(host),
                None => app.conn.client(),
            };
            let c = c.ok_or_else(|| Error::new("not_active", "No host is connected"))?;
            let v = crate::views::panels::plugins::val(
                c.plugins_rpc_call(&id, &method, Some(params)).await,
            )
            .map_err(|e| Error::new("plugin_error", e))?;
            v["result"].clone()
        }
        Op::Notify { message, level } => {
            let kind = match level.as_str() {
                "error" | "warning" => ToastKind::Error,
                "success" => ToastKind::Done,
                _ => ToastKind::Ok,
            };
            app.toasts
                .push(Toast::new(kind, record.name()).detail(message));
            Value::Null
        }
        Op::OpenExternal(url) => {
            crate::native::open_external(&url);
            Value::Bool(true)
        }
        Op::RefuseExternal => Value::Bool(false),
        Op::Emit { event, data } => {
            for other in sandboxes(&id) {
                if !Rc::ptr_eq(&other, sb) {
                    other.deliver_event(&event, &data);
                }
            }
            Value::Null
        }
        Op::CaptureStart | Op::CaptureStop => {
            return Err(Error::new(
                "incompatible",
                "Microphone capture for plugins is not available in this client yet",
            ))
        }
        Op::Play { data, format } => {
            let audio =
                web_sys::HtmlAudioElement::new_with_src(&format!("data:{format};base64,{data}"))
                    .map_err(|_| Error::new("internal", "Cannot play audio"))?;
            if let Some(old) = AUDIO.with(|a| a.borrow_mut().replace(audio.clone())) {
                let _ = old.pause();
            }
            if let Ok(p) = audio.play() {
                wasm_bindgen_futures::JsFuture::from(p)
                    .await
                    .map_err(|_| Error::new("internal", "Audio playback was refused"))?;
            }
            Value::Null
        }
        Op::StopPlayback => {
            if let Some(a) = AUDIO.with(|a| a.borrow_mut().take()) {
                let _ = a.pause();
            }
            Value::Null
        }
        Op::ComposerInsert(text) => match COMPOSER.with(Cell::get) {
            Some(t) => {
                let ok = t
                    .try_update(|cur| {
                        if !cur.is_empty() && !cur.ends_with(char::is_whitespace) {
                            cur.push(' ');
                        }
                        cur.push_str(&text);
                    })
                    .is_some();
                Value::Bool(ok)
            }
            None => Value::Bool(false),
        },
        Op::CopyText(text) => {
            if sb.view.is_none() || !sb.just_used() {
                return Ok(Value::Bool(false));
            }
            let ok = crate::native::clipboard_write(&text).await.is_ok();
            if ok {
                // Always said: `just_used` can be fooled, and the clipboard is the user's.
                app.toasts.push(
                    Toast::new(ToastKind::Done, record.name())
                        .detail(crate::i18n::t("plg.v.copied")),
                );
            }
            Value::Bool(ok)
        }
        Op::CloseView => {
            if let Some(cb) = hooks.close {
                cb.run(());
            }
            Value::Null
        }
        Op::OpenSettings => {
            if let Some(cb) = hooks.open_settings {
                cb.run(());
            }
            Value::Null
        }
    })
}

fn sandboxes(id: &str) -> Vec<Rc<Sandbox>> {
    let mut out: Vec<Rc<Sandbox>> = RUNNING
        .with(|r| r.borrow().get(id).cloned())
        .into_iter()
        .collect();
    VIEWS.with(|v| out.extend(v.borrow().get(id).cloned().unwrap_or_default()));
    out
}

// ---- views --------------------------------------------------------------------------------

/// Renders one of a running plugin's `contributes.views` into `container`. Drop the returned
/// handle's [`ViewHandle::close`] to tear it down.
pub async fn open_view(
    plugin_id: &str,
    view_id: &str,
    container: web_sys::Element,
    hooks: ViewHooks,
) -> Result<ViewHandle, Error> {
    let record = store()
        .with_untracked(|s| {
            s.active(plugin_id)
                .then(|| s.record(plugin_id).cloned())
                .flatten()
        })
        .ok_or_else(|| {
            Error::new(
                "not_active",
                format!("{plugin_id} is not running on this device"),
            )
        })?;
    if !record.granted_capabilities.iter().any(|c| c == "ui.view") {
        return Err(Error::new(
            "forbidden",
            format!("{plugin_id} was not granted \"ui.view\""),
        ));
    }
    let views = record.views();
    let Some((_, title)) = views.iter().find(|(v, _)| v == view_id) else {
        return Err(Error::new(
            "not_found",
            format!("{plugin_id} has no view {view_id}"),
        ));
    };
    let mut supports = vec!["ui.copy_text"];
    if hooks.open_settings.is_some() {
        supports.push("view.open_settings");
    }
    tokens::watch(Box::new(retheme_views));
    let sb = Sandbox::start(
        Spec {
            plugin_id,
            version: &record.version,
            capabilities: &record.granted_capabilities,
            code: &record.entry_source,
            dev: record.dev.as_ref(),
            view: Some(ViewSpec {
                id: view_id,
                title,
                container,
                supports: &supports,
                theme: tokens::snapshot(),
            }),
        },
        call_handler(hooks),
        None,
    )
    .await?;
    VIEWS.with(|v| {
        v.borrow_mut()
            .entry(plugin_id.to_owned())
            .or_default()
            .push(sb.clone())
    });
    // The look may have changed while it started.
    sb.set_theme(&tokens::snapshot());
    Ok(ViewHandle(sb))
}

/// Hands every open view the app's current look.
fn retheme_views() {
    let open: Vec<Rc<Sandbox>> = VIEWS.with(|v| v.borrow().values().flatten().cloned().collect());
    if open.is_empty() {
        return;
    }
    let theme = tokens::snapshot();
    for sb in open {
        sb.set_theme(&theme);
    }
}

pub struct ViewHandle(Rc<Sandbox>);

impl ViewHandle {
    pub fn close(&self) {
        let id = self.0.plugin_id.clone();
        VIEWS.with(|v| {
            if let Some(list) = v.borrow_mut().get_mut(&id) {
                list.retain(|x| !Rc::ptr_eq(x, &self.0));
            }
        });
        self.0.close();
    }
}

// ---- contributions ------------------------------------------------------------------------

/// The background half of `plugin_id`. A linked one answers for its own host only.
fn running(plugin_id: &str) -> Option<Rc<Sandbox>> {
    RUNNING
        .with(|r| r.borrow().get(plugin_id).cloned())
        .filter(|s| s.dev.as_ref().is_none_or(|h| dev::client_for(h).is_some()))
}

/// True when this device's copy of `plugin_id` answers `method` itself.
pub fn handles(plugin_id: &str, method: &str) -> bool {
    running(plugin_id).is_some_and(|s| s.handles(method))
}

pub async fn invoke(plugin_id: &str, method: &str, params: Value) -> Result<Value, Error> {
    let sb = running(plugin_id).ok_or_else(|| {
        Error::new(
            "not_active",
            format!("{plugin_id} is not running on this device"),
        )
    })?;
    sb.invoke(method, params).await
}

/// Declarative contributions of active client-scope plugins, in the `plugins.get_contributions`
/// shape. Hybrid plugins are left out: the host running the daemon half already lists them.
pub fn contributions(s: &Store) -> Value {
    let list: Vec<Value> = s
        .records
        .iter()
        .filter(|r| r.scope() == "client" && s.active(&r.id))
        .map(|r| {
            let c = &r.manifest["contributes"];
            let or_empty = |k: &str| {
                if c[k].is_array() {
                    c[k].clone()
                } else {
                    json!([])
                }
            };
            json!({
                "pluginId": r.id,
                "pluginName": r.name(),
                "commands": or_empty("commands"),
                "sessionActions": or_empty("sessionActions"),
                "composerActions": or_empty("composerActions"),
                "panels": or_empty("panels"),
                "views": or_empty("views"),
            })
        })
        .collect();
    json!({ "contributions": list })
}

// ---- install / manage ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Repo {
    pub url: String,
    pub name: String,
    pub tier: String,
    pub public_key: String,
}

/// Repositories this device trusts: the compiled-in official one always wins its URL; repos the
/// active host pinned (TOFU on add) are added, never replacing an official key.
pub async fn trusted_repos() -> Vec<Repo> {
    let mut repos = vec![Repo {
        url: index::OFFICIAL_REPO_URL.into(),
        name: index::OFFICIAL_REPO_NAME.into(),
        tier: "official".into(),
        public_key: index::OFFICIAL_REPO_KEY.into(),
    }];
    if let Some(c) = crate::state::get().conn.client() {
        if let Ok(v) = crate::views::panels::plugins::val(c.plugins_repos_list().await) {
            for r in v["repos"].as_array().into_iter().flatten() {
                let (Some(url), Some(key)) = (r["url"].as_str(), r["publicKey"].as_str()) else {
                    continue;
                };
                let tier = r["tier"].as_str().unwrap_or("user");
                if tier == "official" || repos.iter().any(|x| x.url == url) {
                    continue;
                }
                repos.push(Repo {
                    url: url.into(),
                    name: r["name"].as_str().unwrap_or(url).into(),
                    tier: tier.into(),
                    public_key: key.into(),
                });
            }
        }
    }
    repos
}

async fn fetch_bytes(url: &str) -> Result<Vec<u8>, Error> {
    let fail = |why: String| Error::new("fetch_failed", format!("{url}: {why}"));
    let w = web_sys::window().ok_or_else(|| fail("no window".into()))?;
    let res: web_sys::Response = wasm_bindgen_futures::JsFuture::from(w.fetch_with_str(url))
        .await
        .map_err(|_| fail("network error".into()))?
        .unchecked_into();
    if !res.ok() {
        return Err(fail(format!("HTTP {}", res.status())));
    }
    let buf = wasm_bindgen_futures::JsFuture::from(
        res.array_buffer().map_err(|_| fail("no body".into()))?,
    )
    .await
    .map_err(|_| fail("read failed".into()))?;
    Ok(js_sys::Uint8Array::new(&buf).to_vec())
}

async fn fetch_index_file(url: &str, key: &str) -> Result<Index, Error> {
    let body = fetch_bytes(url).await?;
    let sig = fetch_bytes(&format!("{url}.sig")).await?;
    verify::verified_index(url, &body, &String::from_utf8_lossy(&sig), key)
}

/// `index.v2.json` (every API version), falling back to `index.json` when v2 cannot be fetched.
pub async fn fetch_index(repo: &Repo) -> Result<Index, Error> {
    if let Some(v2) = index::v2_url(&repo.url) {
        match fetch_index_file(&v2, &repo.public_key).await {
            Err(e) if e.code == "fetch_failed" => {}
            r => return r,
        }
    }
    fetch_index_file(&repo.url, &repo.public_key).await
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub repo: Repo,
    pub latest: IndexVersion,
}

/// Client-scope plugins across every trusted repo, each index signature-checked on device.
pub async fn catalog() -> (Vec<CatalogEntry>, Vec<String>) {
    let mut entries = Vec::new();
    let mut failures = Vec::new();
    for repo in trusted_repos().await {
        match fetch_index(&repo).await {
            Ok(idx) => {
                for p in idx.plugins {
                    let client: Vec<IndexVersion> = p
                        .versions
                        .into_iter()
                        .filter(|v| v.scope == "client")
                        .collect();
                    let Some(latest) = index::pick_version(&client, None, true).cloned() else {
                        continue;
                    };
                    entries.push(CatalogEntry {
                        name: latest.name.clone().unwrap_or_else(|| p.id.clone()),
                        description: latest.description.clone(),
                        id: p.id,
                        category: p.category,
                        repo: repo.clone(),
                        latest,
                    });
                }
            }
            Err(e) => failures.push(format!("{}: {}", repo.name, e.message)),
        }
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    (entries, failures)
}

fn now_iso() -> String {
    js_sys::Date::new_0()
        .to_iso_string()
        .as_string()
        .unwrap_or_default()
}

/// Fetches, verifies, stores and starts a client plugin (or a hybrid plugin's client half).
/// `granted` must cover every capability the verified manifest declares.
pub async fn install(
    repo: &Repo,
    id: &str,
    version: Option<&str>,
    granted: &[String],
) -> Result<Record, Error> {
    let idx = fetch_index(repo).await?;
    let v = index::resolve_version(&idx, id, version)?.clone();
    if v.scope != "client" && v.scope != "hybrid" {
        return Err(Error::new(
            "invalid_request",
            format!("{id} has no client half"),
        ));
    }
    let tarball = fetch_bytes(&v.tarball).await?;
    let bundle = verify::verified_bundle(id, &v, &tarball)?;
    let caps: Vec<String> = bundle.manifest["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_owned))
        .collect();
    let missing: Vec<&str> = caps
        .iter()
        .filter(|c| !granted.contains(c))
        .map(String::as_str)
        .collect();
    if !missing.is_empty() {
        return Err(Error::new(
            "consent_required",
            format!("Not granted: {}", missing.join(", ")),
        ));
    }
    let previous = store().with_untracked(|s| s.signed(id).cloned());
    let record = Record {
        id: id.to_owned(),
        version: v.version.clone(),
        source: repo.tier.clone(),
        repo_url: Some(repo.url.clone()),
        enabled: true,
        granted_capabilities: caps,
        manifest: bundle.manifest,
        entry_source: bundle.entry_source,
        settings: previous.map(|p| p.settings).unwrap_or_default(),
        installed_at: now_iso(),
        dev: None,
    };
    persist(record.clone())?;
    start(record.clone()).await;
    // It may take an id the host links.
    dev::sync();
    Ok(record)
}

pub async fn set_enabled(id: &str, enabled: bool) -> Result<(), Error> {
    let record = store()
        .with_untracked(|s| s.signed(id).cloned())
        .ok_or_else(|| Error::new("not_found", format!("{id} is not installed on this device")))?;
    let next = Record { enabled, ..record };
    persist(next.clone())?;
    start(next).await;
    Ok(())
}

pub async fn reload(id: &str) {
    if let Some(r) = store().with_untracked(|s| s.record(id).cloned()) {
        start(r).await;
    }
}

pub fn uninstall(id: &str) -> Result<(), Error> {
    stop(id);
    bump(id);
    let mut records = store().with_untracked(|s| s.records.clone());
    records.retain(|r| r.id != id);
    save_records(&records)?;
    store().update(|s| {
        s.records = records;
        s.status.remove(id);
    });
    dev::sync();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, scope: &str) -> Record {
        Record {
            id: id.into(),
            version: "1.0.0".into(),
            source: "official".into(),
            repo_url: None,
            enabled: true,
            granted_capabilities: vec![],
            manifest: json!({"id": id, "name": "N", "scope": scope,
                "contributes": {"commands": [{"id": "go", "title": "Go"}], "views": [{"id": "main", "title": "Main"}]}}),
            entry_source: String::new(),
            settings: Map::new(),
            installed_at: String::new(),
            dev: None,
        }
    }

    #[test]
    fn record_round_trip_and_validity() {
        let r = rec("acme.a", "client");
        let back: Record = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert_eq!(back, r);
        assert!(r.valid());
        let mut bad = r.clone();
        bad.manifest["id"] = json!("acme.b");
        assert!(!bad.valid());
        assert_eq!(r.views(), vec![("main".to_owned(), "Main".to_owned())]);
    }

    #[test]
    fn contributions_only_active_client_scope() {
        let mut s = Store::default();
        s.records = vec![
            rec("acme.a", "client"),
            rec("acme.h", "hybrid"),
            rec("acme.off", "client"),
        ];
        s.status.insert("acme.a".into(), RunState::Active);
        s.status.insert("acme.h".into(), RunState::Active);
        s.status.insert("acme.off".into(), RunState::Disabled);
        let v = contributions(&s);
        let list = v["contributions"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["pluginId"], "acme.a");
        assert_eq!(list[0]["commands"][0]["id"], "go");
        assert_eq!(list[0]["sessionActions"], json!([]));
    }
}
