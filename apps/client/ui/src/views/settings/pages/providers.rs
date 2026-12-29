//! "Providers & models" page (classic `provider-settings-host.tsx`, `provider-updates`,
//! `provider-diagnostic-models`, `model-browser`): which providers the host runs, their CLI
//! versions, diagnostics, models (with search and custom model ids) and removal.
//!
//! Every action uses an existing daemon RPC:
//! - on/off and custom models: `set_daemon_config_request` (`providers.<id>.enabled`,
//!   `providers.<id>.additionalModels`)
//! - remove a custom provider: `set_daemon_config_request` with `removeProviders`
//! - versions: `provider.update.check` / `provider.update.install` / `provider.update.set_preferences`
//! - diagnostics: `provider_diagnostic_request`
//! - full model list: `list_provider_models_request`

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::agents::{addable_providers, catalog_provider_patch, replace_gemini_patch};
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::state::config::{self, call, ns, provider_label, s};
use crate::state::signin::{open_sign_in, SignInTarget};
use crate::views::settings::kit::*;

// ----- pure helpers (tested) ------------------------------------------------------------------

fn entries(v: &Option<Value>) -> Vec<Value> {
    v.as_ref()
        .and_then(|p| p.get("entries"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// The host's own providers, and those its plugins registered.
pub fn split_plugins(list: Vec<Value>) -> (Vec<Value>, Vec<Value>) {
    list.into_iter()
        .partition(|e| !e.get("plugin").is_some_and(Value::is_object))
}

/// Whether the page lists a provider, or offers it under "Add a provider": a built-in one that is
/// off or whose CLI isn't on the host is only offered. One added to the config stays, so it can be
/// turned on or uninstalled, except a Gemini CLI that is off: Antigravity has its place.
pub fn in_use(entry: &Value) -> bool {
    let on = entry
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if s(entry, "source") == "custom" {
        return on || s(entry, "provider") != "gemini";
    }
    on && s(entry, "status") != "unavailable"
}

/// A row of "Add a provider".
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub id: String,
    pub title: String,
    pub description: String,
    /// The config patch that adds it.
    pub patch: Value,
}

/// What can be added: the built-in providers not in use, then the catalog's that the host lacks.
pub fn offers(own: &[Value]) -> Vec<Offer> {
    let ids: Vec<String> = own.iter().map(|e| s(e, "provider")).collect();
    let builtin = own
        .iter()
        .filter(|e| !in_use(e) && s(e, "source") != "custom")
        .map(|e| {
            let id = s(e, "provider");
            Offer {
                title: Some(s(e, "label"))
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| provider_label(&id)),
                description: s(e, "description"),
                patch: json!({ "providers": { id.clone(): { "enabled": true } } }),
                id,
            }
        });
    let catalog = addable_providers(&ids).into_iter().map(|p| Offer {
        id: p.id.to_owned(),
        title: p.title.to_owned(),
        description: p.description.to_owned(),
        patch: if p.id == "antigravity"
            && own
                .iter()
                .any(|e| s(e, "provider") == "gemini" && !in_use(e))
        {
            replace_gemini_patch()
        } else {
            catalog_provider_patch(p)
        },
    });
    builtin.chain(catalog).collect()
}

fn status_tint(st: &str) -> &'static str {
    match st {
        "ready" => "mint",
        "error" | "unavailable" => "coral",
        _ => "amber",
    }
}

fn tokens(n: f64) -> String {
    if n >= 1_000_000.0 {
        format!("{}M", n / 1_000_000.0)
    } else {
        format!("{}k", (n / 1000.0).round())
    }
}

/// Models whose id, label or description contain every word of `query` (case-insensitive).
pub fn filter_models(models: &[Value], query: &str) -> Vec<Value> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return models.to_vec();
    }
    models
        .iter()
        .filter(|m| {
            let hay =
                format!("{} {} {}", s(m, "id"), s(m, "label"), s(m, "description")).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .cloned()
        .collect()
}

/// The provider's custom model list with `id` added (no-op when blank or already there).
pub fn with_custom_model(current: &[Value], id: &str) -> Option<Vec<Value>> {
    let id = id.trim();
    if id.is_empty() || current.iter().any(|m| s(m, "id") == id) {
        return None;
    }
    let mut next = current.to_vec();
    next.push(json!({ "id": id, "label": id }));
    Some(next)
}

/// The provider's custom model list without `id`.
pub fn without_custom_model(current: &[Value], id: &str) -> Vec<Value> {
    current
        .iter()
        .filter(|m| s(m, "id") != id)
        .cloned()
        .collect()
}

/// The config patch that sets a provider's custom models.
pub fn custom_models_patch(provider: &str, models: Vec<Value>) -> Value {
    json!({ "providers": { provider: { "additionalModels": models } } })
}

/// The config patch that removes a (custom) provider from the host.
pub fn remove_patch(provider: &str) -> Value {
    json!({ "removeProviders": [provider] })
}

/// What the version line offers for one `provider.update.check` entry. `Install` opens the
/// set-up sheet, which installs with one tap or shows the command to copy.
#[derive(Debug, PartialEq, Eq)]
pub enum VersionAction {
    Install,
    Update,
    None,
}

pub fn version_action(entry: &Value) -> VersionAction {
    let updatable = entry.get("updatable").and_then(Value::as_bool) == Some(true);
    match (s(entry, "status").as_str(), updatable) {
        ("not-installed", _) => VersionAction::Install,
        ("update-available", true) => VersionAction::Update,
        _ => VersionAction::None,
    }
}

/// One line describing the installed version of a provider's CLI.
pub fn version_text(entry: &Value) -> String {
    let v = |k: &str| entry.get(k).and_then(Value::as_str).map(str::to_owned);
    let installed = v("installedVersion");
    let latest = v("latestVersion");
    match s(entry, "status").as_str() {
        "not-installed" => "Not installed".into(),
        "update-available" => format!(
            "{} → {} available",
            installed.unwrap_or_else(|| "?".into()),
            latest.unwrap_or_else(|| "?".into())
        ),
        "up-to-date" => format!("{} · up to date", installed.unwrap_or_else(|| "?".into())),
        "unmanaged" => format!(
            "{} · managed outside Frogg",
            installed.unwrap_or_else(|| "installed".into())
        ),
        _ => installed.unwrap_or_else(|| "Version unknown".into()),
    }
}

fn find_version(snapshot: &Option<Value>, provider: &str) -> Option<Value> {
    snapshot
        .as_ref()?
        .get("entries")?
        .as_array()?
        .iter()
        .find(|e| s(e, "provider") == provider)
        .cloned()
}

// ----- page -----------------------------------------------------------------------------------

/// Page-wide state shared by the rows.
#[derive(Clone, Copy)]
struct Versions {
    data: RwSignal<Option<Value>>,
    error: RwSignal<Option<String>>,
    checking: RwSignal<bool>,
}

impl Versions {
    fn check(self, force: bool) {
        let Ok(c) = config::need() else { return };
        self.checking.set(true);
        spawn_local(async move {
            match call(
                &c,
                "provider.update.check.request",
                json!({ "forceRefresh": force }),
                "provider.update.check.response",
                Some(60_000),
            )
            .await
            {
                Ok(v) => {
                    self.data.set(Some(v));
                    self.error.set(None);
                }
                Err(e) => self.error.set(Some(e)),
            }
            self.checking.set(false);
        });
    }
}

#[component]
pub fn Providers() -> impl IntoView {
    let cfg = config::get();
    let open = RwSignal::new(None::<String>);
    let versions = Versions {
        data: RwSignal::new(None),
        error: RwSignal::new(None),
        checking: RwSignal::new(false),
    };
    versions.check(false);
    // Re-read while a provider is still probing its CLI.
    Effect::new(move |_| {
        let probing = cfg
            .providers
            .with(|p| entries(p).iter().any(|e| s(e, "status") == "loading"));
        if probing {
            set_timeout(
                move || cfg.load_providers(),
                std::time::Duration::from_millis(2500),
            );
        }
    });
    let owner = config::is_owner();
    let auto = Signal::derive(move || {
        versions.data.with(|d| {
            d.as_ref()
                .and_then(|d| d.pointer("/preferences/autoUpdate"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
    });
    let set_auto = Callback::new(move |on: bool| {
        let Ok(c) = config::need() else { return };
        spawn_local(async move {
            match ns(
                &c,
                "provider.update.set_preferences.request",
                json!({ "autoUpdate": on }),
            )
            .await
            {
                Ok(v) => versions.data.set(Some(v)),
                Err(e) => versions.error.set(Some(e)),
            }
        });
    });
    view! {
        {move || {
            if cfg.providers.with(Option::is_none) {
                return view! { <span class="t-label">"loading…"</span> }.into_any();
            }
            let list = cfg.providers.with(entries);
            let (list, from_plugins) = split_plugins(list);
            let offered = offers(&list);
            let list: Vec<Value> = list.into_iter().filter(in_use).collect();
            view! {
                <Section title="Installed providers">
                    {list.is_empty().then(|| view! { <Item title="No providers yet" sub="Add one below to start agents on this host." /> })}
                    {list.into_iter().map(|e| view! { <ProviderRow entry=e open=open can_edit=owner versions=versions /> }).collect_view()}
                </Section>
                {(!from_plugins.is_empty()).then(|| view! {
                    <Section title="From plugins">
                        {from_plugins.into_iter().map(|e| view! { <PluginProviderRow entry=e /> }).collect_view()}
                    </Section>
                    <Note>"These come and go with their plugin. Manage it under Plugins."</Note>
                })}
                {owner.then(|| view! { <AddProviders offered=offered /> })}
            }
            .into_any()
        }}
        <Section title="Provider updates">
            <Row label="Update provider CLIs automatically" hint="The host installs new releases of the providers it can update.">
                <Toggle value=auto on_change=set_auto disabled=Signal::derive(move || !owner || versions.data.with(Option::is_none)) label="Update provider CLIs automatically" />
            </Row>
            <Row label="Check for new versions" hint=Signal::derive(move || {
                versions.data.with(|d| d.as_ref().and_then(|d| d.get("checkedAt")).and_then(Value::as_str).map(|t| format!("Checked {}", config::ago(t)))).unwrap_or_default()
            })>
                <Button
                    label=Signal::derive(move || if versions.checking.get() { "Checking…".to_owned() } else { "Check now".to_owned() })
                    disabled=versions.checking
                    on_press=Callback::new(move |_| versions.check(true))
                />
            </Row>
            <ErrorLine text=versions.error />
        </Section>
        <Note>
            {if owner {
                "Turning a provider off moves it to Add a provider. It stays installed, but can't start new agents on this host."
            } else {
                "Only the host's owner can change providers."
            }}
        </Note>
    }
}

#[component]
fn AddProviders(offered: Vec<Offer>) -> impl IntoView {
    (!offered.is_empty()).then(|| {
        view! {
            <Section title="Add a provider">
                {offered.into_iter().map(|o| view! { <AddRow offer=o /> }).collect_view()}
            </Section>
        }
    })
}

async fn refresh_snapshot(provider: String) {
    if let Ok(c) = config::need() {
        let _ = call(
            &c,
            "refresh_providers_snapshot_request",
            json!({ "providers": [provider] }),
            "refresh_providers_snapshot_response",
            Some(120_000),
        )
        .await;
    }
}

/// Install (when missing) and sign in, in one sheet.
fn open_setup(provider: String) {
    open_sign_in(SignInTarget {
        host_id: None,
        provider,
        install_first: true,
        ..Default::default()
    });
}

#[component]
fn AddRow(offer: Offer) -> impl IntoView {
    let Offer {
        id,
        title,
        description,
        patch,
    } = offer;
    let cfg = config::get();
    let busy = RwSignal::new(false);
    let add = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        cfg.patch(patch.clone());
        let id = id.clone();
        spawn_local(async move {
            open_setup(id.clone());
            refresh_snapshot(id).await;
            cfg.load();
            busy.set(false);
        });
    });
    view! {
        <Item title=title sub=description>
            <Button
                label=Signal::derive(move || if busy.get() { "Adding…".to_owned() } else { "Add".to_owned() })
                disabled=busy
                on_press=add
            />
        </Item>
    }
}

/// A plugin's provider: the plugin sets it up, so there is nothing to change here.
#[component]
fn PluginProviderRow(entry: Value) -> impl IntoView {
    let id = s(&entry, "provider");
    let title = Some(s(&entry, "label"))
        .filter(|l| !l.is_empty())
        .unwrap_or(id);
    let plugin = entry
        .pointer("/plugin/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let detail = ["error", "description"]
        .iter()
        .map(|k| s(&entry, k))
        .find(|t| !t.is_empty());
    let sub = match detail {
        Some(d) => format!("{plugin} · {d}"),
        None => plugin.to_owned(),
    };
    let status = s(&entry, "status");
    let tint = status_tint(&status);
    view! { <Item title=title sub=sub><Pill text=status tint=tint /></Item> }
}

#[component]
fn ProviderRow(
    entry: Value,
    open: RwSignal<Option<String>>,
    can_edit: bool,
    versions: Versions,
) -> impl IntoView {
    let cfg = config::get();
    let id = s(&entry, "provider");
    let label = entry
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| provider_label(&id));
    let enabled = entry
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let custom = s(&entry, "source") == "custom";
    let status = s(&entry, "status");
    let error = entry
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let count = entry
        .get("models")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let fetched = entry
        .get("fetchedAt")
        .and_then(Value::as_str)
        .map(config::ago);
    let hint = error.clone().unwrap_or_else(|| {
        format!(
            "{count} model{}{}",
            if count == 1 { "" } else { "s" },
            fetched
                .map(|f| format!(" · checked {f}"))
                .unwrap_or_default()
        )
    });
    let id_s = StoredValue::new(id.clone());
    let snap = StoredValue::new(
        entry
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );
    let busy = RwSignal::new(false);
    let is_open = Memo::new(move |_| open.get().as_deref() == Some(id_s.get_value().as_str()));
    let set_enabled = Callback::new(move |on: bool| {
        let pid = id_s.get_value();
        busy.set(true);
        cfg.patch(json!({ "providers": { pid.clone(): { "enabled": on } } }));
        spawn_local(async move {
            if on {
                refresh_snapshot(pid).await;
            }
            cfg.load();
            busy.set(false);
        });
    });
    let label2 = label.clone();
    let label3 = StoredValue::new(label.clone());
    view! {
        <div class="prov">
            <div class="prov-head">
                <button
                    class="prov-row"
                    aria-expanded=move || is_open.get().to_string()
                    aria-label=format!("Show {label2} settings")
                    on:click=move |_| {
                        let me = id_s.get_value();
                        open.update(|o| *o = if o.as_deref() == Some(me.as_str()) { None } else { Some(me) });
                    }
                >
                    <span class="chev" class:open=move || is_open.get()><Icon ico=Ico::ChevronRight size=13.0 /></span>
                    <span class="prov-text">
                        <span class="set-row-label">{label.clone()}</span>
                        <span class="set-row-hint" class:bad=error.is_some()>{hint}</span>
                    </span>
                    {if enabled {
                        view! { <Pill text=status.clone() tint=status_tint(&status) /> }.into_any()
                    } else {
                        view! { <Pill text="off" /> }.into_any()
                    }}
                </button>
                <span class="prov-switch">
                    <Toggle
                        value=enabled
                        on_change=set_enabled
                        disabled=Signal::derive(move || !can_edit || busy.get())
                        label=format!("{} {label}", if enabled { "Turn off" } else { "Turn on" })
                    />
                </span>
            </div>
            <Show when=move || is_open.get()>
                <div class="prov-body m-enter">
                    <VersionLine provider=id_s.get_value() versions=versions can_edit=can_edit />
                    <Diagnostics provider=id_s.get_value() />
                    <Models provider=id_s.get_value() snapshot=snap.get_value() can_edit=can_edit />
                    {(custom && can_edit && id_s.get_value() == "gemini").then(|| view! { <ReplaceGemini /> })}
                    {(custom && can_edit).then(|| view! { <RemoveProvider provider=id_s.get_value() label=label3.get_value() /> })}
                </div>
            </Show>
        </div>
    }
}

#[component]
fn VersionLine(provider: String, versions: Versions, can_edit: bool) -> impl IntoView {
    let pid = StoredValue::new(provider);
    let installing = RwSignal::new(false);
    let output = RwSignal::new(None::<String>);
    let err = RwSignal::new(None::<String>);
    let entry = Memo::new(move |_| versions.data.with(|d| find_version(d, &pid.get_value())));
    let install = Callback::new(move |_| {
        let Ok(c) = config::need() else { return };
        installing.set(true);
        err.set(None);
        output.set(None);
        spawn_local(async move {
            let p = pid.get_value();
            match call(
                &c,
                "provider.update.install.request",
                json!({ "provider": p }),
                "provider.update.install.response",
                Some(600_000),
            )
            .await
            {
                Ok(v) => {
                    if let Some(e) = v.get("error").and_then(Value::as_str) {
                        err.set(Some(e.to_owned()));
                        output.set(v.get("output").and_then(Value::as_str).map(str::to_owned));
                    }
                }
                Err(e) => err.set(Some(e)),
            }
            installing.set(false);
            versions.check(false);
            refresh_snapshot(p).await;
            config::get().load_providers();
        });
    });
    view! {
        <div class="prov-sect">
            <span class="prov-sect-t t-label">"Version"</span>
            <div class="prov-line">
                <span class="set-row-hint t-mono grow">
                    {move || match entry.get() {
                        Some(e) => version_text(&e),
                        None if versions.checking.get() => "Checking…".to_owned(),
                        None => "Version unknown".to_owned(),
                    }}
                </span>
                {move || {
                    let e = entry.get()?;
                    let label = match version_action(&e) {
                        VersionAction::Install => {
                            return can_edit.then(|| view! {
                                <Button
                                    icon=Ico::Download
                                    label="Install"
                                    on_press=Callback::new(move |_| open_setup(pid.get_value()))
                                />
                            }.into_any());
                        }
                        VersionAction::Update => "Update",
                        VersionAction::None => return None,
                    };
                    can_edit.then(|| view! {
                        <Button
                            icon=Ico::Download
                            label=Signal::derive(move || if installing.get() { "Installing…".to_owned() } else { label.to_owned() })
                            disabled=installing
                            on_press=install
                        />
                    }.into_any())
                }}
            </div>
            <ErrorLine text=err />
            {move || output.get().map(|o| view! { <pre class="set-pre">{o}</pre> })}
        </div>
    }
}

#[component]
fn Diagnostics(provider: String) -> impl IntoView {
    let pid = StoredValue::new(provider);
    let running = RwSignal::new(false);
    let text = RwSignal::new(None::<String>);
    let err = RwSignal::new(None::<String>);
    let run = Callback::new(move |_| {
        let Ok(c) = config::need() else { return };
        running.set(true);
        err.set(None);
        spawn_local(async move {
            match call(
                &c,
                "provider_diagnostic_request",
                json!({ "provider": pid.get_value() }),
                "provider_diagnostic_response",
                Some(120_000),
            )
            .await
            {
                Ok(v) => text.set(Some(s(&v, "diagnostic"))),
                Err(e) => err.set(Some(e)),
            }
            running.set(false);
        });
    });
    view! {
        <div class="prov-sect">
            <span class="prov-sect-t t-label">"Diagnostics"</span>
            <div class="prov-line">
                <span class="set-row-hint grow">"Checks the CLI, its sign-in and what it reports."</span>
                <Button
                    icon=Ico::Activity
                    label=Signal::derive(move || if running.get() { "Running…".to_owned() } else { "Run diagnostics".to_owned() })
                    disabled=running
                    on_press=run
                />
            </div>
            <ErrorLine text=err />
            {move || text.get().map(|t| view! { <pre class="set-pre prov-diag">{t}</pre> })}
        </div>
    }
}

#[component]
fn Models(provider: String, snapshot: Vec<Value>, can_edit: bool) -> impl IntoView {
    let cfg = config::get();
    let pid = StoredValue::new(provider);
    let snap = StoredValue::new(snapshot);
    let fresh = RwSignal::new(None::<Vec<Value>>);
    let loading = RwSignal::new(true);
    let models_err = RwSignal::new(None::<String>);
    let query = RwSignal::new(String::new());
    let new_id = RwSignal::new(String::new());
    // Opening a provider asks it for the full, current list.
    if let Ok(c) = config::need() {
        spawn_local(async move {
            match call(
                &c,
                "list_provider_models_request",
                json!({ "provider": pid.get_value() }),
                "list_provider_models_response",
                Some(90_000),
            )
            .await
            {
                Ok(v) => fresh.set(Some(
                    v.get("models")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                )),
                Err(e) => models_err.set(Some(e)),
            }
            loading.set(false);
        });
    } else {
        loading.set(false);
    }
    let custom = Memo::new(move |_| {
        cfg.at(&format!("/providers/{}/additionalModels", pid.get_value()))
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default()
    });
    let add = Callback::new(move |_| {
        if let Some(next) = with_custom_model(&custom.get_untracked(), &new_id.get_untracked()) {
            cfg.patch(custom_models_patch(&pid.get_value(), next));
            new_id.set(String::new());
        }
    });
    view! {
        <div class="prov-sect">
            <span class="prov-sect-t t-label">"Models"</span>
            <div class="prov-line">
                <span class="prov-search">
                    <Icon ico=Ico::Search size=13.0 class="faint" />
                    <Input value=query placeholder="Search models" grow=true />
                </span>
            </div>
            <div class="prov-models">
                {move || {
                    let all = fresh.get().unwrap_or_else(|| snap.get_value());
                    let total = all.len();
                    let list = filter_models(&all, &query.get());
                    let empty = list.is_empty();
                    let q = !query.with(String::is_empty);
                    view! {
                        {list.into_iter().map(|m| view! { <ModelRow m=m /> }).collect_view()}
                        {(empty && q).then(|| view! { <span class="set-row-hint">"No model matches."</span> })}
                        {(total == 0 && !loading.get()).then(|| view! { <span class="set-row-hint">"This provider reports no models."</span> })}
                        {loading.get().then(|| view! { <span class="set-row-hint">"Asking the provider for its full list…"</span> })}
                        {move || models_err.get().filter(|_| total == 0).map(|e| view! { <span class="set-err t-mono">{e}</span> })}
                    }
                }}
            </div>
            <span class="prov-sect-t t-label">"Custom model IDs"</span>
            {move || {
                let list = custom.get();
                (!list.is_empty()).then(|| view! {
                    <div class="prov-models">
                        {list.into_iter().map(|m| {
                            let mid = s(&m, "id");
                            let mid2 = mid.clone();
                            view! {
                                <div class="model">
                                    <span class="t-mono model-id grow">{mid.clone()}</span>
                                    {can_edit.then(|| view! {
                                        <Button
                                            kind=ButtonKind::Ghost
                                            label="Remove"
                                            on_press=Callback::new(move |_| {
                                                let next = without_custom_model(&custom.get_untracked(), &mid2);
                                                cfg.patch(custom_models_patch(&pid.get_value(), next));
                                            })
                                        />
                                    })}
                                </div>
                            }
                        }).collect_view()}
                    </div>
                })
            }}
            {can_edit.then(|| view! {
                <div class="prov-line">
                    <Input value=new_id placeholder="model-id the provider accepts" mono=true grow=true on_enter=add />
                    <Button
                        label="Add model"
                        disabled=Signal::derive(move || new_id.with(|v| v.trim().is_empty()))
                        on_press=add
                    />
                </div>
            })}
            <span class="set-row-hint">"Models the provider accepts but doesn't list. They appear in every model picker."</span>
        </div>
    }
}

#[component]
fn ModelRow(m: Value) -> impl IntoView {
    let label = m
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| s(&m, "id"));
    let hidden = m.get("isSelectable") == Some(&Value::Bool(false));
    let default = m.get("isDefault") == Some(&Value::Bool(true));
    let ctx = m.get("contextWindowMaxTokens").and_then(Value::as_f64);
    view! {
        <div class="model">
            <div class="model-text">
                <span class="model-head">
                    <span class:muted=hidden>{label}</span>
                    {default.then(|| view! { <Pill text="default" tint="cyan2" /> })}
                    {hidden.then(|| view! { <Pill text="hidden" /> })}
                </span>
                {m.get("description").and_then(Value::as_str).map(|d| view! { <span class="set-row-hint clamp2">{d.to_owned()}</span> })}
            </div>
            {ctx.map(|c| view! { <span class="t-mono faint">{format!("{} ctx", tokens(c))}</span> })}
            <span class="t-mono model-id">{s(&m, "id")}</span>
        </div>
    }
}

/// Google ended personal sign-ins in Gemini CLI: puts Antigravity in its place and sets it up.
#[component]
fn ReplaceGemini() -> impl IntoView {
    let pending = RwSignal::new(false);
    let err = RwSignal::new(None::<String>);
    let replace = Callback::new(move |_| {
        let Ok(c) = config::need() else { return };
        pending.set(true);
        err.set(None);
        spawn_local(async move {
            let res = call(
                &c,
                "set_daemon_config_request",
                json!({ "config": replace_gemini_patch() }),
                "set_daemon_config_response",
                None,
            )
            .await;
            pending.set(false);
            match res {
                Ok(_) => {
                    open_setup("antigravity".to_owned());
                    refresh_snapshot("antigravity".to_owned()).await;
                    config::get().load();
                }
                Err(e) => err.set(Some(e)),
            }
        });
    });
    view! {
        <div class="prov-sect">
            <div class="prov-line">
                <span class="set-row-hint grow">
                    "Google's Antigravity replaces Gemini CLI. Gemini's agents stay in history but can't continue, and you sign in again."
                </span>
                <Confirm
                    label="Replace with Antigravity"
                    confirm="Replace Gemini CLI"
                    on_confirm=replace
                    pending=pending
                />
            </div>
            <ErrorLine text=err />
        </div>
    }
}

#[component]
fn RemoveProvider(provider: String, label: String) -> impl IntoView {
    let pid = StoredValue::new(provider);
    let pending = RwSignal::new(false);
    let err = RwSignal::new(None::<String>);
    let remove = Callback::new(move |_| {
        let Ok(c) = config::need() else { return };
        pending.set(true);
        spawn_local(async move {
            let res = call(
                &c,
                "set_daemon_config_request",
                json!({ "config": remove_patch(&pid.get_value()) }),
                "set_daemon_config_response",
                None,
            )
            .await;
            pending.set(false);
            match res {
                Ok(_) => config::get().load(),
                Err(e) => err.set(Some(e)),
            }
        });
    });
    view! {
        <div class="prov-sect">
            <div class="prov-line">
                <span class="set-row-hint grow">{format!("Removes {label} from this host's config. Its agents stay in history.")}</span>
                <Confirm label="Uninstall" confirm="Uninstall provider" on_confirm=remove pending=pending />
            </div>
            <ErrorLine text=err />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models() -> Vec<Value> {
        vec![
            json!({ "id": "claude-opus-4", "label": "Opus", "description": "Most capable" }),
            json!({ "id": "claude-haiku", "label": "Haiku", "description": "Fast and small" }),
        ]
    }

    #[test]
    fn plugin_providers_are_listed_apart() {
        let (own, plugins) = split_plugins(vec![
            json!({ "provider": "claude" }),
            json!({ "provider": "x", "plugin": { "id": "a.b", "name": "B" } }),
        ]);
        assert_eq!(own[0]["provider"], "claude");
        assert_eq!((own.len(), plugins.len()), (1, 1));
        assert_eq!(plugins[0]["provider"], "x");
    }

    #[test]
    fn only_providers_in_use_are_listed_and_the_rest_offered() {
        let e = |id: &str, on: bool, status: &str, source: &str| json!({ "provider": id, "label": id, "enabled": on, "status": status, "source": source });
        let own = [
            e("claude", true, "ready", "builtin"),
            e("codex", false, "unavailable", "builtin"),
            e("cursor", true, "unavailable", "builtin"),
            e("opencode", true, "error", "builtin"),
            e("mine", false, "unavailable", "custom"),
            e("gemini", false, "unavailable", "custom"),
        ];
        let listed: Vec<String> = own
            .iter()
            .filter(|e| in_use(e))
            .map(|e| s(e, "provider"))
            .collect();
        assert_eq!(listed, ["claude", "opencode", "mine"]);
        let offered = offers(&own);
        let ids: Vec<&str> = offered.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, ["codex", "cursor", "antigravity", "hermes"]);
        assert_eq!(offered[0].patch["providers"]["codex"]["enabled"], true);
        // Antigravity clears away the Gemini CLI that is off; one in use is left alone.
        assert_eq!(offered[2].patch, replace_gemini_patch());
        let on = offers(&[e("gemini", true, "ready", "custom")]);
        assert!(on[0].patch.get("removeProviders").is_none());
    }

    #[test]
    fn search_matches_id_label_and_description() {
        assert_eq!(filter_models(&models(), "").len(), 2);
        assert_eq!(filter_models(&models(), "OPUS").len(), 1);
        assert_eq!(filter_models(&models(), "fast")[0]["id"], "claude-haiku");
        assert_eq!(filter_models(&models(), "claude small").len(), 1);
        assert!(filter_models(&models(), "gpt").is_empty());
    }

    #[test]
    fn custom_models_add_dedupe_and_remove() {
        let one = with_custom_model(&[], " my-model ").unwrap();
        assert_eq!(one, vec![json!({ "id": "my-model", "label": "my-model" })]);
        assert!(with_custom_model(&one, "my-model").is_none());
        assert!(with_custom_model(&one, "  ").is_none());
        assert!(without_custom_model(&one, "my-model").is_empty());
        let p = custom_models_patch("codex", one);
        assert_eq!(
            p["providers"]["codex"]["additionalModels"][0]["id"],
            "my-model"
        );
    }

    #[test]
    fn remove_uses_remove_providers() {
        assert_eq!(
            remove_patch("gemini"),
            json!({ "removeProviders": ["gemini"] })
        );
    }

    #[test]
    fn version_actions_follow_status_and_updatable() {
        let e = |st: &str, up: bool| json!({ "status": st, "updatable": up });
        assert_eq!(
            version_action(&e("not-installed", true)),
            VersionAction::Install
        );
        // Not installable by the host: Install still opens the sheet with the command to copy.
        assert_eq!(
            version_action(&e("not-installed", false)),
            VersionAction::Install
        );
        assert_eq!(
            version_action(&e("update-available", true)),
            VersionAction::Update
        );
        assert_eq!(
            version_action(&e("update-available", false)),
            VersionAction::None
        );
        assert_eq!(version_action(&e("up-to-date", true)), VersionAction::None);
    }

    #[test]
    fn version_text_reads_naturally() {
        let e = json!({ "status": "update-available", "installedVersion": "1.0.0", "latestVersion": "1.1.0" });
        assert_eq!(version_text(&e), "1.0.0 → 1.1.0 available");
        assert_eq!(
            version_text(&json!({ "status": "not-installed" })),
            "Not installed"
        );
        let snap = Some(
            json!({ "entries": [{ "provider": "codex", "status": "up-to-date", "installedVersion": "2" }] }),
        );
        assert_eq!(
            version_text(&find_version(&snap, "codex").unwrap()),
            "2 · up to date"
        );
        assert!(find_version(&snap, "claude").is_none());
    }
}
