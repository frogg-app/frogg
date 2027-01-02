//! The Plugins hub: a compact card grid of installed plugins (host and this client), the catalog
//! and pending updates, filtered by target and search. Each plugin's page is `plugins_detail.rs`.

use std::sync::OnceLock;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::plugins::{consent_perms, incompatible, is_remote_control, s, strings, val, Lists};
use super::plugins_client::{client_updates, status_pill, update_client, ClientBrowse, ClientCat};
use super::plugins_detail::Detail;
use super::plugins_updates::{due, failure, updated_toast, use_published, UpdateBar};
use super::util::{Ask, Confirm};
use crate::components::{Button, ButtonKind, Ico, Icon, Seg, Switch, TextInput};
use crate::i18n::{t, t_with};
use crate::plugins::runtime;
use crate::shell::panel_head::PanelHead;
use crate::state::checkout::online;
use crate::state::plugin_sessions::{self, Tally};
use crate::state::{self};

/// The plugin whose page is open: `(target, id, tab)`, target `host` or `client`. An empty `tab`
/// opens the plugin's own first view, or Overview when it has none.
#[derive(Debug, Clone, PartialEq)]
pub struct Open {
    pub target: String,
    pub id: String,
    pub tab: String,
}

/// Owned by the app root: the first caller is a panel, whose own signals go with it.
pub fn open_sig() -> RwSignal<Option<Open>> {
    static OPEN: OnceLock<RwSignal<Option<Open>>> = OnceLock::new();
    *OPEN.get_or_init(|| {
        let owner = state::app_root();
        let sig = owner.with(|| RwSignal::new(None));
        std::mem::forget(owner);
        sig
    })
}

/// Opens a plugin's page in the Plugins tool, on `tab`.
pub fn open_plugin(target: &str, id: &str, tab: &str) {
    set_open(target, id, tab);
    state::get().ui.set_tool(state::Tool::Plugins);
}

/// The page the Plugins tool shows, without going there.
pub fn set_open(target: &str, id: &str, tab: &str) {
    open_sig().set(Some(Open {
        target: target.to_owned(),
        id: id.to_owned(),
        tab: tab.to_owned(),
    }));
}

/// Leaves a plugin's page for the list of plugins.
pub fn show_list() {
    open_sig().set(None);
}

/// Device pref: where new plugins install by default (`host`, `client` or `ask`).
pub const TARGET_PREF: &str = "pluginInstallTarget";

pub fn default_target() -> String {
    let v = state::get().prefs.text(TARGET_PREF);
    if v.is_empty() {
        "host".into()
    } else {
        v
    }
}

/// A stable tint for a plugin's letter icon.
fn tint(id: &str) -> &'static str {
    const T: [&str; 5] = ["violet", "cyan2", "mint", "amber", "coral"];
    T[id.bytes()
        .fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize))
        % T.len()]
}

fn letter(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

#[component]
pub(super) fn PlIcon(
    #[prop(into)] id: String,
    #[prop(into)] name: String,
    #[prop(optional)] big: bool,
    /// Turns the Plugins icon's ring around the letter while the plugin's sessions work.
    #[prop(optional, into)]
    working: Signal<bool>,
) -> impl IntoView {
    view! {
        <span class="pl-ico t-display" class:big=big style=format!("--pl-tint: var(--{})", tint(&id))>
            {letter(&name)}
            <span class="work-ring" class:on=move || working.get() aria-hidden="true"></span>
        </span>
    }
}

#[component]
pub(super) fn PlToggle(
    #[prop(into)] on: Signal<bool>,
    #[prop(into)] disabled: Signal<bool>,
    #[prop(into)] label: String,
    on_toggle: Callback<()>,
) -> impl IntoView {
    view! {
        <Switch value=on disabled=disabled aria_label=label on_change=Callback::new(move |_| on_toggle.run(())) />
    }
}

/// "1 panel" / "{n} panels".
fn panels_label(n: usize) -> String {
    if n == 1 {
        t("plg.chip.panel").to_owned()
    } else {
        t_with("plg.chip.panels", &[("n", &n.to_string())])
    }
}

/// "1 session" / "{n} sessions".
pub(crate) fn sessions_text(n: usize) -> String {
    t_with(
        if n == 1 {
            "proj.sessions_one"
        } else {
            "proj.sessions_n"
        },
        &[("n", &n.to_string())],
    )
}

/// "{n} working".
pub(crate) fn working_text(n: usize) -> String {
    t_with("proj.state.working", &[("n", &n.to_string())])
}

/// "1 needs attention" / "{n} need attention".
pub(crate) fn attention_text(n: usize) -> String {
    if n == 1 {
        t("sess.attention_one").to_owned()
    } else {
        t_with("sess.attention_n", &[("n", &n.to_string())])
    }
}

/// `(text, tint)` chips; tint is `""`, `warn`, `ok` or `bad`.
pub(super) type Chips = Vec<(String, &'static str)>;

pub(super) fn chips_view(chips: Chips) -> impl IntoView {
    view! {
        <div class="pl-chips">
            {chips.into_iter().map(|(c, k)| view! { <span class=format!("pl-chip t-mono {k}")>{c}</span> }).collect_view()}
        </div>
    }
}

/// Per-plugin counts of declared panels and commands, from `plugins.get_contributions`.
#[derive(Clone, Copy)]
pub(crate) struct Contrib(pub(super) RwSignal<Value>);

impl Contrib {
    fn load(self) {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            if let Ok(v) = val(c.plugins_get_contributions().await) {
                // Unchanged answers must not redraw the cards.
                if self.0.try_with_untracked(|old| *old != v) == Some(true) {
                    self.0.set(v);
                }
            }
        });
    }
    pub(super) fn of(self, id: &str) -> Value {
        self.0.with(|v| {
            v["contributions"]
                .as_array()
                .and_then(|a| a.iter().find(|c| c["pluginId"] == id))
                .cloned()
                .unwrap_or(Value::Null)
        })
    }
}

/// Amber is kept for what needs the owner, so lasting facts (remote control, dev link) stay plain.
fn host_chips(p: &Value, panels: usize, rc_allowed: bool) -> Chips {
    let mut out: Chips = Vec::new();
    let enabled = p["enabled"].as_bool().unwrap_or(false);
    let status = s(p, "status");
    if !enabled {
        out.push((t("plg.chip.disabled").into(), ""));
    } else if p["error"].is_string() {
        out.push((t("plg.chip.error").into(), "bad"));
    } else if !status.is_empty() && status != "active" && status != "ok" {
        out.push((status, "warn"));
    }
    if p["remoteControl"] == true && rc_allowed {
        out.push((t("plg.chip.remote_on").into(), ""));
    } else if remote_capable(p) {
        out.push((t("plg.chip.remote_capable").into(), ""));
    }
    if p["scope"] == "hybrid" {
        out.push((t("plg.chip.hybrid").into(), ""));
    }
    if is_dev(p) {
        out.push((t("plg.chip.dev").into(), ""));
    }
    if p["preinstalled"] == true {
        out.push((t("plg.chip.builtin").into(), ""));
    }
    if panels > 0 {
        out.push((panels_label(panels), ""));
    }
    out
}

/// Whether an installed plugin holds a permission that needs remote control.
pub(super) fn remote_capable(p: &Value) -> bool {
    let api = api_of(p);
    strings(&p["grantedCapabilities"])
        .iter()
        .any(|c| is_remote_control(c, api))
}

pub(super) fn api_of(p: &Value) -> f64 {
    p["apiVersion"].as_f64().unwrap_or(1.0)
}

pub(super) fn is_dev(p: &Value) -> bool {
    p["source"] == "dev" || p["devPath"].is_string()
}

/// Remote control works only while the build and the owner both allow it.
pub(super) fn rc_allowed(policy: &Value) -> bool {
    policy["remoteControl"] != "forbidden" && policy["allowRemoteControl"] != false
}

#[component]
pub fn PluginsPanel() -> impl IntoView {
    let l = Lists::new();
    let contrib = Contrib(RwSignal::new(Value::Null));
    let tab = RwSignal::new("installed".to_owned());
    let filter = RwSignal::new("all".to_owned());
    // Browse keeps its own target, seeded from Settings › Plugins, so opening it never hides
    // anything on the other tabs.
    let target = RwSignal::new(match default_target().as_str() {
        "ask" => "all".to_owned(),
        d => d.to_owned(),
    });
    let cat = ClientCat::new();
    let query = RwSignal::new(String::new());
    let ask = RwSignal::new(None::<Ask>);
    let open = open_sig();
    if mock_mode() {
        mock_fill(l, contrib, open);
    }
    Effect::new(move |_| {
        if online() && !mock_mode() {
            l.load_installed();
            contrib.load();
            // Updates are only known once the sources have been read.
            l.load_catalog(false);
            if runtime::store().with_untracked(|s| !s.records.is_empty()) {
                cat.load();
            }
        }
    });
    Effect::new(move |_| {
        if (tab.get() != "installed" || target.get() == "client") && !mock_mode() {
            cat.load_once();
        }
    });
    if let Some(c) = state::get().conn.client() {
        let id = c.subscribe(move |e| {
            if let frogg_client_core::Event::Session(f) = e {
                if f.kind == "plugins.changed" {
                    l.load_installed();
                    contrib.load();
                }
            }
        });
        let c = leptos::__reexports::send_wrapper::SendWrapper::new(c);
        on_cleanup(move || c.unsubscribe(id));
    }
    view! {
        <div class="panel pn pl">
            {move || match open.get() {
                Some(o) => view! { <Detail l=l contrib=contrib ask=ask cat=cat open=o /> }.into_any(),
                None => view! { <Hub l=l contrib=contrib ask=ask tab=tab filter=filter target=target cat=cat query=query /> }.into_any(),
            }}
            <Confirm ask=ask />
        </div>
    }
}

/// `?mock=plugins` in the page URL (dev preview and screenshots): canned host plugins, catalog
/// and policy; `&open=<id>&tab=<tab>` opens that plugin's page.
fn mock_mode() -> bool {
    mock_query().is_some()
}

fn mock_query() -> Option<String> {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .filter(|q| q.contains("mock=plugins"))
}

fn mock_fill(l: Lists, contrib: Contrib, open: RwSignal<Option<Open>>) {
    let plugin = |id: &str, name: &str, ver: &str, caps: &[&str], extra: Value| {
        let mut v = serde_json::json!({
            "id": id, "name": name, "version": ver, "apiVersion": 2, "scope": "host",
            "source": "repo", "repoUrl": "https://plugins.frogg.app/index.json",
            "devPath": null, "enabled": true, "status": "active", "error": null,
            "installedAt": "2026-12-01T10:00:00.000Z", "author": "Frogg", "homepage": null,
            "description": format!("{name}: a sample plugin for the preview."),
            "capabilities": caps, "grantedCapabilities": caps,
            "updateAvailable": null, "preinstalled": false, "remoteControl": false,
        });
        if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        v
    };
    l.installed.set(Some(vec![
        plugin("frogg.discord", "Discord", "1.4.2",
            &["settings.store", "network", "agent.read", "agent.write", "agent.manage", "agent.permissions", "ui.contribute"],
            serde_json::json!({ "remoteControl": true, "updateAvailable": "1.5.0", "preinstalled": true })),
        plugin("frogg.linear", "Linear", "0.9.0", &["settings.store", "workspaces.read"],
            serde_json::json!({})),
        plugin("frogg.github-actions", "GitHub Actions", "2.1.0",
            &["settings.store", "workspaces.read", "network"],
            serde_json::json!({ "enabled": false })),
        plugin("dev.metrics", "Metrics", "0.1.0", &["settings.store"],
            serde_json::json!({ "source": "dev", "repoUrl": null, "devPath": "/home/me/metrics",
                "status": "error", "error": "plugin crashed: ENOENT dist/index.js" })),
    ]));
    l.catalog.set(Some(vec![
        plugin(
            "frogg.slack",
            "Slack",
            "1.0.0",
            &["settings.store", "agent.write", "network"],
            serde_json::json!({}),
        ),
        plugin(
            "frogg.jira",
            "Jira",
            "0.4.1",
            &["settings.store", "workspaces.read"],
            serde_json::json!({}),
        ),
    ]));
    l.policy.set(serde_json::json!({
        "enabled": true, "allowUserRepos": true, "developerMode": "allowed",
        "developerModeEnabled": true, "apiVersions": [2], "remoteControl": "allowed",
        "allowRemoteControl": true, "autoUpdate": "brand-repos",
    }));
    contrib.0.set(serde_json::json!({ "contributions": [{
        "pluginId": "frogg.discord",
        "panels": [{ "id": "threads", "title": "Discord threads" }],
        "commands": [{ "id": "relay", "title": "Relay to Discord" }],
    }]}));
    let q = mock_query().unwrap_or_default();
    let param = |k: &str| {
        q.trim_start_matches('?')
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")).map(str::to_owned))
    };
    if let Some(id) = param("open") {
        open.set(Some(Open {
            target: "host".into(),
            id,
            tab: param("tab").unwrap_or_default(),
        }));
    }
}

/// Client plugins on this device (hybrid halves show under their host plugin).
fn client_records() -> Vec<runtime::Record> {
    runtime::store().with(|s| {
        s.records
            .iter()
            .filter(|r| r.scope() == "client")
            .cloned()
            .collect()
    })
}

#[component]
fn Hub(
    l: Lists,
    contrib: Contrib,
    ask: RwSignal<Option<Ask>>,
    tab: RwSignal<String>,
    filter: RwSignal<String>,
    target: RwSignal<String>,
    cat: ClientCat,
    query: RwSignal<String>,
) -> impl IntoView {
    let refresh = Callback::new(move |_: ()| {
        l.error.set(None);
        contrib.load();
        l.load_catalog(true);
        cat.load();
    });
    let checking = move || l.checking.get() || cat.loading.get();
    let tabs = move || {
        let host = l.installed.with(|i| i.as_ref().map(Vec::len).unwrap_or(0));
        let n = host
            + runtime::store().with(|s| s.records.iter().filter(|r| r.scope() == "client").count());
        let up = l.installed.with(|i| {
            i.as_ref()
                .map(|i| i.iter().filter(|p| due(p).is_some()).count())
                .unwrap_or(0)
        }) + client_updates(cat).len();
        vec![
            (
                "installed".to_owned(),
                format!("{} · {n}", t("plg.tab.installed")),
            ),
            ("browse".to_owned(), t("plg.tab.browse").to_owned()),
            (
                "updates".to_owned(),
                if up > 0 {
                    format!("{} · {up}", t("plg.tab.updates"))
                } else {
                    t("plg.tab.updates").to_owned()
                },
            ),
        ]
    };
    let filters = move || {
        vec![
            ("all".to_owned(), t("plg.filter.all").to_owned()),
            ("host".to_owned(), t("plg.filter.host").to_owned()),
            ("client".to_owned(), t("plg.filter.client").to_owned()),
        ]
    };
    let off = move || l.policy.with(|p| p["enabled"] == false);
    view! {
        <PanelHead title=Signal::derive(|| t("tool.plugins").to_owned())>
            <div class="pn-search pl-search">
                <Icon ico=Ico::Search size=13.0 class="faint" />
                <TextInput value=query placeholder=t("plg.search") />
            </div>
            <Button
                kind=ButtonKind::Primary
                label=Signal::derive(|| t("plg.add_source").to_owned())
                on_press=Callback::new(|_| crate::views::settings::index::jump("plugins", None))
            />
            <button
                class="icon-btn pl-refresh"
                class:busy=checking
                aria-label=move || t("plg.refresh")
                title=move || t("plg.refresh")
                disabled=checking
                on:click=move |_| refresh.run(())
            >
                <Icon ico=Ico::RefreshCw size=14.0 class="faint" />
            </button>
        </PanelHead>
        <div class="pl-bar">
            {move || view! { <Seg options=tabs() value=tab on_change=Callback::new(move |v| tab.set(v)) /> }}
            <span class="pn-grow"></span>
            {move || {
                let sig = if tab.get() == "browse" { target } else { filter };
                view! { <Seg options=filters() value=sig on_change=Callback::new(move |v| sig.set(v)) /> }
            }}
        </div>
        <div class="panel-scroll pl-body">
            {move || l.error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            {move || off().then(|| view! { <span class="faint">{t("plg.off_build")}</span> })}
            {move || match tab.get().as_str() {
                "browse" => view! { <Browse l=l ask=ask cat=cat query=query target=target tab=tab /> }.into_any(),
                "updates" => view! {
                    <UpdateBar l=l cat=cat checking=Signal::derive(checking) refresh=refresh />
                    <Updates l=l contrib=contrib ask=ask cat=cat query=query filter=filter />
                }.into_any(),
                _ => view! {
                    <UpdateBar l=l cat=cat checking=Signal::derive(|| false) refresh=refresh review=Callback::new(move |_| tab.set("updates".into())) />
                    <Installed l=l contrib=contrib ask=ask cat=cat query=query filter=filter />
                }.into_any(),
            }}
        </div>
    }
}

fn matches(q: &str, hay: &[&str]) -> bool {
    q.is_empty() || hay.iter().any(|h| h.to_lowercase().contains(q))
}

#[component]
fn Card(
    target: String,
    id: String,
    name: String,
    meta: String,
    desc: String,
    #[prop(into)] enabled: Signal<bool>,
    #[prop(into)] busy: Signal<bool>,
    chips: Chips,
    /// What went wrong with its last update.
    #[prop(default = None)]
    problem: Option<String>,
    /// Buttons under the chips.
    actions: AnyView,
    /// Whether the switch works: dev links have none, they run until unlinked.
    #[prop(default = true)]
    can_toggle: bool,
    on_toggle: Callback<()>,
) -> impl IntoView {
    let (t2, i2) = (target.clone(), id.clone());
    let (t3, i3) = (target, id.clone());
    let label = name.clone();
    let owned = Memo::new({
        let id = id.clone();
        move |_| plugin_sessions::tally(&id)
    });
    let asked = Memo::new({
        let id = id.clone();
        move |_| {
            crate::state::plugin_contrib::store()
                .with(|c| c.notices.iter().any(|n| n.plugin_id == id))
        }
    });
    let to_sessions = {
        let (target, id) = (t3.clone(), id.clone());
        Callback::new(move |_: ()| open_plugin(&target, &id, "sessions"))
    };
    let chip = move |class: &'static str, text: String| {
        view! {
            <button class=class on:click=move |ev| { ev.stop_propagation(); to_sessions.run(()) }>{text}</button>
        }
    };
    view! {
        <div
            class="pl-card cut flip"
            class:off=move || !enabled.get()
            class:attention=move || asked.get() || owned.with(|o| o.attention > 0)
            role="button"
            tabindex="0"
            on:click=move |_| open_plugin(&t2, &i2, "")
            on:keydown=move |ev| {
                // Only the card itself: its buttons handle their own keys.
                let own = ev.target() == ev.current_target();
                if own && matches!(ev.key().as_str(), "Enter" | " ") {
                    ev.prevent_default();
                    open_plugin(&t3, &i3, "");
                }
            }
        >
            <div class="pl-card-head">
                <PlIcon id=id.clone() name=name.clone() working=Signal::derive(move || owned.with(|o| o.working > 0)) />
                <div class="pl-card-titles">
                    <span class="pl-card-name">{name}</span>
                    <span class="t-mono pl-ver">{meta}</span>
                </div>
                {can_toggle.then(|| view! { <PlToggle on=enabled disabled=busy label=label on_toggle=on_toggle /> })}
            </div>
            {(!desc.is_empty()).then(|| view! { <span class="pl-desc">{desc}</span> })}
            {problem.map(|e| view! { <span class="pn-error-inline pn-small">{e}</span> })}
            <div class="pl-chips">
                // What needs the owner comes first, ahead of what the plugin is.
                {move || {
                    let attention = owned.with(|o| o.attention);
                    view! {
                        {asked.get().then(|| view! { <span class="pl-chip t-mono needs">{t("plg.waiting")}</span> })}
                        {(attention > 0).then(|| chip("pl-chip pl-chip-go t-mono needs", attention_text(attention)))}
                    }
                }}
                {chips.into_iter().map(|(c, k)| view! { <span class=format!("pl-chip t-mono {k}")>{c}</span> }).collect_view()}
                {move || {
                    let Tally { sessions, working, .. } = owned.get();
                    view! {
                        {(sessions > 0).then(|| chip("pl-chip pl-chip-go t-mono", sessions_text(sessions)))}
                        {(working > 0).then(|| chip("pl-chip pl-chip-go t-mono work", working_text(working)))}
                    }
                }}
            </div>
            <div class="pl-acts" on:click=|ev| ev.stop_propagation()>{actions}</div>
        </div>
    }
}

fn open_button(key: &'static str, target: &'static str, id: String, tab: &'static str) -> AnyView {
    view! {
        <Button
            label=Signal::derive(move || t(key).to_owned())
            on_press=Callback::new(move |_| open_plugin(target, &id, tab))
        />
    }
    .into_any()
}

fn host_meta(p: &Value) -> String {
    format!("v{} · {}", s(p, "version"), t("plg.target.host"))
}

fn host_card(l: Lists, contrib: Contrib, ask: RwSignal<Option<Ask>>, p: Value) -> impl IntoView {
    let id = s(&p, "id");
    let enabled = p["enabled"].as_bool().unwrap_or(false);
    let panels = contrib.of(&id)["panels"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let rc = l.policy.with_untracked(rc_allowed);
    let busy = {
        let id = id.clone();
        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
    };
    let tid = id.clone();
    let dev = is_dev(&p);
    let p2 = p.clone();
    let actions = view! {
        {due(&p).map(|v| view! {
            <Button
                kind=if dev { ButtonKind::default() } else { ButtonKind::Primary }
                label=Signal::derive(move || {
                    let key = if dev { "plg.published.use" } else { "plg.chip.update" };
                    if busy.get() { t("plg.updating").to_owned() } else { t_with(key, &[("version", &v)]) }
                })
                disabled=busy
                on_press=Callback::new(move |_| if dev { use_published(l, ask, &p2) } else { update_plugin(l, ask, &p2) })
            />
        })}
        {(enabled && panels > 0).then(|| open_button("plg.open_panels", "host", id.clone(), "panels"))}
        {(p["remoteControl"] == true && rc).then(|| open_button("plg.review", "host", id.clone(), "permissions"))}
    }
    .into_any();
    view! {
        <Card
            target="host".to_owned()
            id=id
            name=s(&p, "name")
            meta=host_meta(&p)
            desc=s(&p, "description")
            enabled=enabled
            busy=busy
            chips=host_chips(&p, panels, rc)
            problem=failure(&p)
            actions=actions
            can_toggle=!dev
            on_toggle=Callback::new(move |_| {
                let id = tid.clone();
                l.act(id.clone(), move |c| async move { val(c.plugins_set_enabled(&id, !enabled).await) })
            })
        />
    }
}

fn client_card(cat: ClientCat, ask: RwSignal<Option<Ask>>, r: runtime::Record) -> impl IntoView {
    let id = r.id.clone();
    let enabled = r.enabled;
    let st = runtime::store().with_untracked(|s| s.status.get(&id).cloned());
    let mut chips: Chips = Vec::new();
    if !enabled {
        chips.push((t("plg.chip.disabled").into(), ""));
    } else if let Some((text, bad)) = status_pill(st) {
        chips.push((text, if bad { "bad" } else { "warn" }));
    }
    let panels = r.panels().len() + r.views().len();
    if panels > 0 {
        chips.push((panels_label(panels), ""));
    }
    let update = client_updates(cat).into_iter().find(|e| e.id == id);
    let busy = {
        let id = id.clone();
        Signal::derive(move || cat.busy.get().as_deref() == Some(id.as_str()))
    };
    let actions = view! {
        {update.map(|u| view! {
            <Button
                kind=ButtonKind::Primary
                label=Signal::derive({
                    let v = u.latest.version.clone();
                    move || if busy.get() { t("plg.updating").to_owned() } else { t_with("plg.chip.update", &[("version", &v)]) }
                })
                disabled=busy
                on_press=Callback::new(move |_| update_client(cat, ask, &u))
            />
        })}
        {(enabled && panels > 0).then(|| open_button("plg.open_panels", "client", id.clone(), ""))}
    }
    .into_any();
    let tid = id.clone();
    view! {
        <Card
            target="client".to_owned()
            id=id
            name=r.name()
            meta=format!("v{} · {}", r.version, t("plg.target.client"))
            desc=r.manifest["description"].as_str().unwrap_or_default().to_owned()
            enabled=enabled
            busy=busy
            chips=chips
            actions=actions
            on_toggle=Callback::new(move |_| {
                let id = tid.clone();
                spawn_local(async move {
                    let _ = runtime::set_enabled(&id, !enabled).await;
                });
            })
        />
    }
}

#[component]
fn Installed(
    l: Lists,
    contrib: Contrib,
    ask: RwSignal<Option<Ask>>,
    cat: ClientCat,
    query: RwSignal<String>,
    filter: RwSignal<String>,
) -> impl IntoView {
    move || {
        let q = query.get().to_lowercase();
        let f = filter.get();
        contrib.0.track();
        let host: Vec<Value> = if f != "client" {
            match l.installed.get() {
                Some(h) => h,
                None => {
                    return view! { <span class="t-label">{t("plg.loading")}</span> }.into_any()
                }
            }
        } else {
            Vec::new()
        };
        let client = if f != "host" {
            client_records()
        } else {
            Vec::new()
        };
        let host: Vec<Value> = host
            .into_iter()
            .filter(|p| matches(&q, &[&s(p, "name"), &s(p, "description")]))
            .collect();
        let client: Vec<runtime::Record> = client
            .into_iter()
            .filter(|r| {
                matches(
                    &q,
                    &[
                        &r.name(),
                        r.manifest["description"].as_str().unwrap_or_default(),
                    ],
                )
            })
            .collect();
        if host.is_empty() && client.is_empty() {
            let key = if q.is_empty() {
                "plg.none_installed"
            } else {
                "plg.no_match"
            };
            return view! { <span class="faint">{t(key)}</span> }.into_any();
        }
        view! {
            <div class="pl-grid">
                {host.into_iter().map(|p| host_card(l, contrib, ask, p)).collect_view()}
                {client.into_iter().map(|r| client_card(cat, ask, r)).collect_view()}
            </div>
        }
        .into_any()
    }
}

/// Updates a host plugin to the newest version.
pub(super) fn update_plugin(l: Lists, ask: RwSignal<Option<Ask>>, p: &Value) {
    change_version(l, ask, p, None, None);
}

/// Moves a host plugin to `to`, or the newest version. One that asks for more than was granted
/// goes back through consent with that version's new capabilities from the catalog.
pub(super) fn change_version(
    l: Lists,
    ask: RwSignal<Option<Ask>>,
    p: &Value,
    to: Option<String>,
    pinned: Option<bool>,
) {
    let (id, name, granted) = (s(p, "id"), s(p, "name"), strings(&p["grantedCapabilities"]));
    let version = to
        .clone()
        .or_else(|| p["updateAvailable"].as_str().map(str::to_owned));
    let was = s(p, "version");
    let forbidden = !l.policy.with_untracked(rc_allowed);
    let Some(c) = state::get().conn.client() else {
        return;
    };
    l.busy.set(Some(id.clone()));
    l.error.set(None);
    spawn_local(async move {
        let r = c.plugins_update(&id, to.as_deref(), pinned, None).await;
        let consent = matches!(&r, Err(frogg_client_core::Error::Rpc { code: Some(code), .. }) if code == "consent_required");
        if l.busy.try_set(None).is_some() {
            return; // the panel closed meanwhile
        }
        if !consent {
            match val(r) {
                Ok(v) if v["plugin"]["version"] != was.as_str() => {
                    updated_toast(&name, &s(&v["plugin"], "version"))
                }
                Ok(_) => {}
                Err(e) => l.error.set(Some(format!("{name}: {e}"))),
            }
            l.load_installed();
            return;
        }
        let latest = val(c.plugins_get_catalog(false).await)
            .ok()
            .and_then(|v| {
                v["plugins"]
                    .as_array()?
                    .iter()
                    .find(|x| x["id"] == id.as_str())
                    .map(|x| {
                        let asked = to.as_deref().and_then(|to| {
                            x["versions"]
                                .as_array()?
                                .iter()
                                .find(|v| v["version"] == to)
                        });
                        let v = asked.unwrap_or(&x["latest"]);
                        (strings(&v["capabilities"]), api_of(v))
                    })
            })
            .unwrap_or_default();
        let (latest, api) = latest;
        let added: Vec<String> = latest
            .into_iter()
            .filter(|c| !granted.contains(c))
            .collect();
        let unlisted = added.is_empty();
        let version = version.clone().unwrap_or_else(|| "latest".into());
        let body = format!(
            "{}{}",
            t_with("plg.update.more", &[("version", &version)]),
            if unlisted {
                format!("\n{}", t("plg.update.unlisted"))
            } else {
                String::new()
            }
        );
        let shown = added.clone();
        let mut all = granted.clone();
        all.extend(added);
        let next = Ask::new(
            t_with("plg.update.title", &[("name", &name)]),
            body,
            t("plg.update.grant"),
            move || {
                let (id, all, to) = (id.clone(), all.clone(), to.clone());
                l.act(id.clone(), move |c| async move {
                    val(c
                        .plugins_update(&id, to.as_deref(), pinned, Some(&all))
                        .await)
                })
            },
        );
        let _ = ask.try_set(Some(if unlisted {
            next
        } else {
            next.detail(move || consent_perms(&shown, api, !forbidden))
        }));
    });
}

#[component]
fn Updates(
    l: Lists,
    contrib: Contrib,
    ask: RwSignal<Option<Ask>>,
    cat: ClientCat,
    query: RwSignal<String>,
    filter: RwSignal<String>,
) -> impl IntoView {
    move || {
        let q = query.get().to_lowercase();
        let f = filter.get();
        contrib.0.track();
        let host: Vec<Value> = l
            .installed
            .get()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| f != "client" && due(p).is_some())
            .filter(|p| matches(&q, &[&s(p, "name"), &s(p, "description")]))
            .collect();
        let due = client_updates(cat);
        let client: Vec<runtime::Record> = client_records()
            .into_iter()
            .filter(|r| f != "host" && due.iter().any(|e| e.id == r.id))
            .filter(|r| matches(&q, &[&r.name()]))
            .collect();
        if host.is_empty() && client.is_empty() {
            // With nothing due, the bar above says so.
            return (!q.is_empty())
                .then(|| view! { <span class="faint">{t("plg.no_match")}</span> })
                .into_any();
        }
        view! {
            <div class="pl-grid">
                {host.into_iter().map(|p| host_card(l, contrib, ask, p)).collect_view()}
                {client.into_iter().map(|r| client_card(cat, ask, r)).collect_view()}
            </div>
        }
        .into_any()
    }
}

#[component]
fn Browse(
    l: Lists,
    ask: RwSignal<Option<Ask>>,
    cat: ClientCat,
    query: RwSignal<String>,
    target: RwSignal<String>,
    tab: RwSignal<String>,
) -> impl IntoView {
    move || {
        let f = target.get();
        let host =
            (f != "client").then(|| view! { <HostBrowse l=l ask=ask query=query target=target /> });
        let client = (f != "host").then(|| {
            view! {
                <div class="pl-sec">
                    <span class="t-label">{t("plg.browse.client")}</span>
                    <span class="faint pn-small">{t("plg.client_hint")}</span>
                    <ClientBrowse cat=cat ask=ask query=query tab=tab />
                </div>
            }
        });
        view! { {host} {client} }
    }
}

#[component]
fn HostBrowse(
    l: Lists,
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
    target: RwSignal<String>,
) -> impl IntoView {
    move || {
        let forbidden = !l.policy.with(rc_allowed);
        let Some(list) = l.catalog.get() else {
            return view! { <span class="t-label">{t("plg.loading_catalog")}</span> }.into_any();
        };
        let sources = l.sources.get();
        let failed = sources
            .iter()
            .filter_map(|r| Some(format!("{}: {}", s(r, "name"), r["error"].as_str()?)))
            .map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })
            .collect_view();
        let q = query.get().to_lowercase();
        let list: Vec<Value> = list
            .into_iter()
            .filter(|p| {
                matches(
                    &q,
                    &[&s(p, "name"), &s(p, "description"), &s(p, "category")],
                )
            })
            .collect();
        if list.is_empty() {
            let key = if !q.is_empty() {
                "plg.no_match"
            } else if sources.is_empty() {
                "plg.no_sources"
            } else {
                "plg.none_found"
            };
            return view! { {failed} <span class="faint">{t(key)}</span> }.into_any();
        }
        let host_name = state::get()
            .conn
            .client()
            .map(|_| t("plg.target.this_host").to_owned())
            .unwrap_or_default();
        view! {
            {failed}
            <div class="pl-grid">
                {list.into_iter()
                    .map(|p| {
                        let id = s(&p, "id");
                        let name = s(&p, "name");
                        let latest = p["latest"].clone();
                        let caps = strings(&latest["capabilities"]);
                        let api = api_of(&latest);
                        let compatible = latest["compatible"].as_bool().unwrap_or(!latest.is_null());
                        let version = latest["version"].as_str().map(str::to_owned);
                        let installed = p["installedVersion"].as_str().map(str::to_owned);
                        let scope = s(&latest, "scope");
                        let client_only = scope == "client";
                        let busy = {
                            let id = id.clone();
                            Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
                        };
                        let meta = [
                            Some(version.clone().map(|v| format!("v{v}")).unwrap_or_else(|| incompatible(&p))),
                            Some(s(&p, "repoName")),
                            p["category"].as_str().map(str::to_owned),
                        ]
                        .into_iter()
                        .flatten()
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                        let mut chips: Chips = Vec::new();
                        if caps.iter().any(|c| is_remote_control(c, api)) {
                            chips.push((t("plg.chip.remote_capable").into(), "warn"));
                        }
                        if scope == "hybrid" {
                            chips.push((t("plg.chip.hybrid").into(), ""));
                        }
                        let (repo, repo_name, host_name) = (s(&p, "repoUrl"), s(&p, "repoName"), host_name.clone());
                        let action = match installed {
                            Some(v) => view! { <span class="pl-chip t-mono ok">{t_with("plg.installed_v", &[("version", &v)])}</span> }.into_any(),
                            None if client_only => view! {
                                <Button label=Signal::derive(|| t("plg.install_client").to_owned()) on_press=Callback::new(move |_| target.set("client".into())) />
                            }.into_any(),
                            None => view! {
                                <Button
                                    kind=ButtonKind::Primary
                                    label=Signal::derive(move || t(if busy.get() { "plg.installing" } else { "plg.install" }).to_owned())
                                    disabled=Signal::derive(move || !compatible || busy.get())
                                    on_press=Callback::new(move |_| {
                                        let (id, repo, version, caps) = (id.clone(), repo.clone(), version.clone(), caps.clone());
                                        let body = t_with("plg.consent.body", &[
                                            ("target", &host_name),
                                            ("source", &repo_name),
                                            ("version", version.as_deref().unwrap_or("?")),
                                        ]).replace("\\n", "\n");
                                        let shown = caps.clone();
                                        ask.set(Some(Ask::new(
                                            t_with("plg.consent.title", &[("name", &name)]),
                                            body,
                                            t("plg.consent.grant"),
                                            move || {
                                                let (id, repo, version, caps) = (id.clone(), repo.clone(), version.clone(), caps.clone());
                                                l.act(id.clone(), move |c| async move {
                                                    val(c.plugins_install(&id, &repo, &caps, version.as_deref()).await)
                                                })
                                            },
                                        ).detail(move || consent_perms(&shown, api, !forbidden))))
                                    })
                                />
                            }.into_any(),
                        };
                        view! {
                            <div class="pl-card cut flip pl-static">
                                <div class="pl-card-head">
                                    <PlIcon id=s(&p, "id") name=s(&p, "name") />
                                    <div class="pl-card-titles">
                                        <span class="pl-card-name">{s(&p, "name")}</span>
                                        <span class="t-mono pl-ver">{meta}</span>
                                    </div>
                                    {action}
                                </div>
                                {p["description"].as_str().map(|d| view! { <span class="pl-desc">{d.to_owned()}</span> })}
                                {chips_view(chips)}
                            </div>
                        }
                    })
                    .collect_view()}
            </div>
        }
        .into_any()
    }
}
