//! The Plugins hub: a compact card grid of installed plugins (host and this client), the catalog
//! and pending updates, filtered by target and search; and each plugin's detail page with
//! Overview / Settings / Permissions / Panels & commands / Logs tabs.

use std::sync::OnceLock;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::plugins::{
    capability_line, describe_capability, incompatible, is_remote_control, s, strings, val, Lists,
    PluginPanels,
};
use super::plugins_client::{status_pill, ClientBrowse, ClientRow, HybridClient};
use super::util::{Ask, Confirm};
use crate::components::{Button, ButtonKind, Ico, Icon, Seg, TextInput};
use crate::i18n::{t, t_with};
use crate::plugins::runtime;
use crate::shell::panel_head::PanelHead;
use crate::state::checkout::online;
use crate::state::{self};

/// The plugin whose page is open: `(target, id, tab)`, target `host` or `client`.
#[derive(Clone, PartialEq)]
pub struct Open {
    pub target: String,
    pub id: String,
    pub tab: String,
}

fn open_sig() -> RwSignal<Option<Open>> {
    static OPEN: OnceLock<RwSignal<Option<Open>>> = OnceLock::new();
    *OPEN.get_or_init(|| RwSignal::new(None))
}

/// Opens a plugin's page in the Plugins tool, on `tab`.
pub fn open_plugin(target: &str, id: &str, tab: &str) {
    open_sig().set(Some(Open {
        target: target.to_owned(),
        id: id.to_owned(),
        tab: tab.to_owned(),
    }));
    state::get().ui.set_tool(state::Tool::Plugins);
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
fn PlIcon(
    #[prop(into)] id: String,
    #[prop(into)] name: String,
    #[prop(optional)] big: bool,
) -> impl IntoView {
    view! {
        <span class="pl-ico t-display" class:big=big style=format!("--pl-tint: var(--{})", tint(&id))>
            {letter(&name)}
        </span>
    }
}

#[component]
fn PlToggle(
    #[prop(into)] on: Signal<bool>,
    #[prop(into)] disabled: Signal<bool>,
    #[prop(into)] label: String,
    on_toggle: Callback<()>,
) -> impl IntoView {
    view! {
        <button
            class="pn-toggle"
            class:on=move || on.get()
            role="switch"
            aria-checked=move || on.get().to_string()
            aria-label=label
            disabled=move || disabled.get()
            on:click=move |ev| {
                ev.stop_propagation();
                on_toggle.run(())
            }
        >
            <span></span>
        </button>
    }
}

/// `(text, tint)` chips; tint is `""`, `warn`, `ok` or `bad`.
type Chips = Vec<(String, &'static str)>;

fn chips_view(chips: Chips) -> impl IntoView {
    view! {
        <div class="pl-chips">
            {chips.into_iter().map(|(c, k)| view! { <span class=format!("pl-chip t-mono {k}")>{c}</span> }).collect_view()}
        </div>
    }
}

/// Per-plugin counts of declared panels and commands, from `plugins.get_contributions`.
#[derive(Clone, Copy)]
struct Contrib(RwSignal<Value>);

impl Contrib {
    fn load(self) {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            if let Ok(v) = val(c.plugins_get_contributions().await) {
                let _ = self.0.try_set(v);
            }
        });
    }
    fn of(self, id: &str) -> Value {
        self.0.with(|v| {
            v["contributions"]
                .as_array()
                .and_then(|a| a.iter().find(|c| c["pluginId"] == id))
                .cloned()
                .unwrap_or(Value::Null)
        })
    }
}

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
        out.push((t("plg.chip.remote_on").into(), "warn"));
    }
    if let Some(u) = p["updateAvailable"].as_str() {
        out.push((t_with("plg.chip.update", &[("version", u)]), "ok"));
    }
    if p["source"] == "dev" || p["devPath"].is_string() {
        out.push((t("plg.chip.dev").into(), "warn"));
    }
    if p["preinstalled"] == true {
        out.push((t("plg.chip.builtin").into(), ""));
    }
    if panels > 0 {
        out.push((t_with("plg.chip.panels", &[("n", &panels.to_string())]), ""));
    }
    out
}

/// Remote control works only while the build and the owner both allow it.
fn rc_allowed(policy: &Value) -> bool {
    policy["remoteControl"] != "forbidden" && policy["allowRemoteControl"] != false
}

#[component]
pub fn PluginsPanel() -> impl IntoView {
    let l = Lists::new();
    let contrib = Contrib(RwSignal::new(Value::Null));
    let tab = RwSignal::new("installed".to_owned());
    let filter = RwSignal::new("all".to_owned());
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
        }
    });
    Effect::new(move |_| {
        if tab.get() == "browse" && l.catalog.with_untracked(|c| c.is_none()) {
            l.load_catalog(false);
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
                Some(o) => view! { <Detail l=l contrib=contrib ask=ask open=o /> }.into_any(),
                None => view! { <Hub l=l contrib=contrib ask=ask tab=tab filter=filter query=query /> }.into_any(),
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
            tab: param("tab").unwrap_or_else(|| "overview".into()),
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
    query: RwSignal<String>,
) -> impl IntoView {
    let refresh = move |_| {
        l.error.set(None);
        l.load_installed();
        contrib.load();
        if tab.get_untracked() == "browse" {
            l.load_catalog(true);
        }
    };
    let tabs = move || {
        let host = l.installed.with(|i| i.as_ref().map(Vec::len).unwrap_or(0));
        let n = host
            + runtime::store().with(|s| s.records.iter().filter(|r| r.scope() == "client").count());
        let up = l.installed.with(|i| {
            i.as_ref()
                .map(|i| {
                    i.iter()
                        .filter(|p| p["updateAvailable"].is_string())
                        .count()
                })
                .unwrap_or(0)
        });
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
            <button class="icon-btn" aria-label=move || t("plg.refresh") on:click=refresh>
                <Icon ico=Ico::RefreshCw size=14.0 class="faint" />
            </button>
        </PanelHead>
        <div class="pl-bar">
            {move || view! { <Seg options=tabs() value=tab on_change=Callback::new(move |v| tab.set(v)) /> }}
            <span class="pn-grow"></span>
            {move || view! { <Seg options=filters() value=filter on_change=Callback::new(move |v| filter.set(v)) /> }}
        </div>
        <div class="panel-scroll pl-body">
            {move || l.error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            {move || off().then(|| view! { <span class="faint">{t("plg.off_build")}</span> })}
            {move || match tab.get().as_str() {
                "browse" => view! { <Browse l=l ask=ask query=query filter=filter tab=tab /> }.into_any(),
                "updates" => view! { <Updates l=l contrib=contrib ask=ask query=query /> }.into_any(),
                _ => view! { <Installed l=l contrib=contrib query=query filter=filter /> }.into_any(),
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
    on_toggle: Callback<()>,
) -> impl IntoView {
    let (t2, i2) = (target.clone(), id.clone());
    let label = name.clone();
    view! {
        <div
            class="pl-card cut flip"
            class:off=move || !enabled.get()
            role="button"
            tabindex="0"
            on:click=move |_| open_plugin(&t2, &i2, "overview")
        >
            <div class="pl-card-head">
                <PlIcon id=id.clone() name=name.clone() />
                <div class="pl-card-titles">
                    <span class="pl-card-name">{name}</span>
                    <span class="t-mono pl-ver">{meta}</span>
                </div>
                <PlToggle on=enabled disabled=busy label=label on_toggle=on_toggle />
            </div>
            {(!desc.is_empty()).then(|| view! { <span class="pl-desc">{desc}</span> })}
            {chips_view(chips)}
        </div>
    }
}

fn host_meta(p: &Value) -> String {
    format!("v{} · {}", s(p, "version"), t("plg.target.host"))
}

fn host_card(l: Lists, contrib: Contrib, p: Value) -> impl IntoView {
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
            on_toggle=Callback::new(move |_| {
                let id = tid.clone();
                l.act(id.clone(), move |c| async move { val(c.plugins_set_enabled(&id, !enabled).await) })
            })
        />
    }
}

fn client_card(r: runtime::Record) -> impl IntoView {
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
        chips.push((t_with("plg.chip.panels", &[("n", &panels.to_string())]), ""));
    }
    let tid = id.clone();
    view! {
        <Card
            target="client".to_owned()
            id=id
            name=r.name()
            meta=format!("v{} · {}", r.version, t("plg.target.client"))
            desc=r.manifest["description"].as_str().unwrap_or_default().to_owned()
            enabled=enabled
            busy=false
            chips=chips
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
            return view! { <span class="faint">{t("plg.none_installed")}</span> }.into_any();
        }
        view! {
            <div class="pl-grid">
                {host.into_iter().map(|p| host_card(l, contrib, p)).collect_view()}
                {client.into_iter().map(client_card).collect_view()}
            </div>
        }
        .into_any()
    }
}

/// Updates a host plugin; an update that asks for more than was granted goes back through
/// consent with the new capabilities from the catalog's latest version.
fn update_plugin(l: Lists, ask: RwSignal<Option<Ask>>, p: &Value) {
    let (id, name, granted, version) = (
        s(p, "id"),
        s(p, "name"),
        strings(&p["grantedCapabilities"]),
        p["updateAvailable"].as_str().map(str::to_owned),
    );
    let forbidden = !l.policy.with_untracked(rc_allowed);
    let Some(c) = state::get().conn.client() else {
        return;
    };
    l.busy.set(Some(id.clone()));
    l.error.set(None);
    spawn_local(async move {
        let r = c.plugins_update(&id, None, None).await;
        let consent = matches!(&r, Err(frogg_client_core::Error::Rpc { code: Some(code), .. }) if code == "consent_required");
        l.busy.set(None);
        if !consent {
            if let Err(e) = val(r) {
                l.error.set(Some(e));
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
                    .map(|x| strings(&x["latest"]["capabilities"]))
            })
            .unwrap_or_default();
        let added: Vec<String> = latest
            .into_iter()
            .filter(|c| !granted.contains(c))
            .collect();
        let body = format!(
            "{}\n{}",
            t_with(
                "plg.update.more",
                &[(
                    "version",
                    &version.clone().unwrap_or_else(|| "latest".into())
                )]
            ),
            if added.is_empty() {
                format!("· {}", t("plg.update.unlisted"))
            } else {
                added
                    .iter()
                    .map(|c| capability_line(c, forbidden))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        );
        let mut all = granted.clone();
        all.extend(added);
        ask.set(Some(Ask::new(
            t_with("plg.update.title", &[("name", &name)]),
            body,
            t("plg.update.grant"),
            move || {
                let (id, all) = (id.clone(), all.clone());
                l.act(id.clone(), move |c| async move {
                    val(c.plugins_update(&id, None, Some(&all)).await)
                })
            },
        )));
    });
}

#[component]
fn Updates(
    l: Lists,
    contrib: Contrib,
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
) -> impl IntoView {
    move || {
        let q = query.get().to_lowercase();
        let list: Vec<Value> = l
            .installed
            .get()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p["updateAvailable"].is_string() && matches(&q, &[&s(p, "name")]))
            .collect();
        if list.is_empty() {
            return view! { <span class="faint">{t("plg.no_updates")}</span> }.into_any();
        }
        view! {
            <div class="pl-grid">
                {list.into_iter().map(|p| {
                    let p2 = p.clone();
                    let id = s(&p, "id");
                    let busy = Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()));
                    let dev = p["source"] == "dev" || p["devPath"].is_string();
                    view! {
                        <div class="pl-upd">
                            {host_card(l, contrib, p)}
                            {(!dev).then(|| view! {
                                <Button
                                    kind=ButtonKind::Primary
                                    label=Signal::derive(|| t("plg.update").to_owned())
                                    disabled=busy
                                    on_press=Callback::new(move |_| update_plugin(l, ask, &p2))
                                />
                            })}
                        </div>
                    }
                }).collect_view()}
            </div>
        }
        .into_any()
    }
}

#[component]
fn Browse(
    l: Lists,
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
    filter: RwSignal<String>,
    tab: RwSignal<String>,
) -> impl IntoView {
    // The install target is chosen here: the Host/Client filter, seeded from Settings › Plugins.
    if filter.get_untracked() == "all" {
        let d = default_target();
        if d == "host" || d == "client" {
            filter.set(d);
        }
    }
    move || {
        let f = filter.get();
        let host =
            (f != "client").then(|| view! { <HostBrowse l=l ask=ask query=query filter=filter /> });
        let client = (f != "host").then(|| view! {
            <div class="pl-sec">
                <span class="t-label">{t("plg.browse.client")}</span>
                <span class="faint pn-small">{t("plg.client_hint")}</span>
                <ClientBrowse ask=ask query=query on_installed=Callback::new(move |_| tab.set("installed".into())) />
            </div>
        });
        view! { {host} {client} }
    }
}

#[component]
fn HostBrowse(
    l: Lists,
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
    filter: RwSignal<String>,
) -> impl IntoView {
    move || {
        let forbidden = !l.policy.with(rc_allowed);
        let Some(list) = l.catalog.get() else {
            return view! { <span class="t-label">{t("plg.loading_catalog")}</span> }.into_any();
        };
        if list.is_empty() {
            return view! { <span class="faint">{t("plg.no_sources")}</span> }.into_any();
        }
        let q = query.get().to_lowercase();
        let host_name = state::get()
            .conn
            .client()
            .map(|_| t("plg.target.this_host").to_owned())
            .unwrap_or_default();
        view! {
            <div class="pl-grid">
                {list.into_iter()
                    .filter(|p| matches(&q, &[&s(p, "name"), &s(p, "description"), &s(p, "category")]))
                    .map(|p| {
                        let id = s(&p, "id");
                        let name = s(&p, "name");
                        let latest = p["latest"].clone();
                        let caps = strings(&latest["capabilities"]);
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
                        if caps.iter().any(|c| is_remote_control(c)) {
                            chips.push((t("plg.chip.remote_capable").into(), "warn"));
                        }
                        if scope == "hybrid" {
                            chips.push((t("plg.chip.hybrid").into(), ""));
                        }
                        let (repo, repo_name, host_name) = (s(&p, "repoUrl"), s(&p, "repoName"), host_name.clone());
                        let action = match installed {
                            Some(v) => view! { <span class="pl-chip t-mono ok">{t_with("plg.installed_v", &[("version", &v)])}</span> }.into_any(),
                            None if client_only => view! {
                                <Button label=Signal::derive(|| t("plg.install_client").to_owned()) on_press=Callback::new(move |_| filter.set("client".into())) />
                            }.into_any(),
                            None => view! {
                                <Button
                                    kind=ButtonKind::Primary
                                    label=Signal::derive(move || t(if busy.get() { "plg.installing" } else { "plg.install" }).to_owned())
                                    disabled=Signal::derive(move || !compatible || busy.get())
                                    on_press=Callback::new(move |_| {
                                        let (id, repo, version, caps) = (id.clone(), repo.clone(), version.clone(), caps.clone());
                                        let perms = if caps.is_empty() {
                                            t("plg.consent.none").to_owned()
                                        } else {
                                            caps.iter().map(|c| capability_line(c, forbidden)).collect::<Vec<_>>().join("\n")
                                        };
                                        let body = t_with("plg.consent.body", &[
                                            ("target", &host_name),
                                            ("source", &repo_name),
                                            ("version", version.as_deref().unwrap_or("?")),
                                            ("perms", &perms),
                                        ]).replace("\\n", "\n");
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
                                        )))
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

// ----- Detail -------------------------------------------------------------------------------------

#[component]
fn Detail(l: Lists, contrib: Contrib, ask: RwSignal<Option<Ask>>, open: Open) -> impl IntoView {
    let back = move |_| open_sig().set(None);
    let crumb = move |name: String| {
        view! {
            <div class="pl-crumb t-mono">
                <button class="pl-crumb-back" on:click=back>{move || t("tool.plugins")}</button>
                <span class="faint">" › "</span>
                <span>{name}</span>
            </div>
        }
    };
    if open.target == "client" {
        let id = open.id.clone();
        let rec = runtime::store().with_untracked(|s| s.record(&id).cloned());
        let name = rec.as_ref().map(|r| r.name()).unwrap_or_else(|| id.clone());
        return view! {
            <div class="panel-scroll pl-body pl-detail">
                {crumb(name.clone())}
                <div class="pl-head">
                    <PlIcon id=id.clone() name=name.clone() big=true />
                    <div class="pl-card-titles">
                        <span class="pl-title t-display">{name}</span>
                        <span class="t-mono pl-ver">
                            {rec.as_ref().map(|r| format!("v{} · {}", r.version, t("plg.target.client"))).unwrap_or_default()}
                        </span>
                    </div>
                </div>
                <span class="faint pn-small">{t("plg.client_hint")}</span>
                <ClientRow ask=ask id=id />
            </div>
        }
        .into_any();
    }
    let id = open.id.clone();
    let tab = RwSignal::new(open.tab.clone());
    let plugin = Memo::new({
        let id = id.clone();
        move |_| {
            l.installed.with(|i| {
                i.as_ref()
                    .and_then(|i| i.iter().find(|p| p["id"] == id.as_str()).cloned())
            })
        }
    });
    let tabs = move || {
        vec![
            ("overview".to_owned(), t("plg.d.overview").to_owned()),
            ("settings".to_owned(), t("plg.d.settings").to_owned()),
            ("permissions".to_owned(), t("plg.d.permissions").to_owned()),
            ("panels".to_owned(), t("plg.d.panels").to_owned()),
            ("logs".to_owned(), t("plg.d.logs").to_owned()),
        ]
    };
    view! {
        <div class="panel-scroll pl-body pl-detail">
            {move || match plugin.get() {
                None => view! {
                    {crumb(id.clone())}
                    <span class="faint">{move || if l.installed.with(Option::is_none) { t("plg.loading") } else { t("plg.gone") }}</span>
                }.into_any(),
                Some(p) => {
                    let pid = s(&p, "id");
                    let name = s(&p, "name");
                    let enabled = p["enabled"].as_bool().unwrap_or(false);
                    let api = p["apiVersion"].as_f64().unwrap_or(1.0);
                    let rc_ok = l.policy.with(rc_allowed);
                    let remote_on = p["remoteControl"] == true && rc_ok;
                    let busy = {
                        let id = pid.clone();
                        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
                    };
                    let tid = pid.clone();
                    let meta = format!("v{} · api v{api} · {}", s(&p, "version"), t("plg.installed_on_host"));
                    view! {
                        {crumb(name.clone())}
                        <div class="pl-head">
                            <PlIcon id=pid.clone() name=name.clone() big=true />
                            <div class="pl-card-titles">
                                <span class="pl-title t-display">{name.clone()}</span>
                                <span class="t-mono pl-ver">{meta}</span>
                            </div>
                            <Button
                                label=Signal::derive(|| t("plg.open_panels").to_owned())
                                disabled=!enabled
                                on_press=Callback::new(move |_| tab.set("panels".into()))
                            />
                            <PlToggle
                                on=enabled
                                disabled=busy
                                label=name.clone()
                                on_toggle=Callback::new(move |_| {
                                    let id = tid.clone();
                                    l.act(id.clone(), move |c| async move { val(c.plugins_set_enabled(&id, !enabled).await) })
                                })
                            />
                        </div>
                        <div class="pl-tabs">
                            {move || view! { <Seg options=tabs() value=tab on_change=Callback::new(move |v| tab.set(v)) /> }}
                        </div>
                        {remote_on.then(|| view! {
                            <div class="pl-banner">
                                <Icon ico=Ico::Radio size=14.0 class="amber" />
                                <span><b>{t("plg.rc.on")}</b>" "{t("plg.rc.on_body")}</span>
                                <span class="pn-grow"></span>
                                <Button label=Signal::derive(|| t("plg.review").to_owned()) on_press=Callback::new(move |_| tab.set("permissions".into())) />
                            </div>
                        })}
                        {move || {
                            let p = p.clone();
                            match tab.get().as_str() {
                                "settings" => view! { <SettingsTab l=l ask=ask p=p /> }.into_any(),
                                "permissions" => view! { <PermissionsTab l=l p=p /> }.into_any(),
                                "panels" => view! { <PanelsTab contrib=contrib p=p /> }.into_any(),
                                "logs" => logs_tab(&p).into_any(),
                                _ => view! { <OverviewTab l=l ask=ask p=p /> }.into_any(),
                            }
                        }}
                    }.into_any()
                }
            }}
        </div>
    }
    .into_any()
}

fn kv(k: &'static str, v: String) -> impl IntoView {
    view! {
        <div class="pl-kv">
            <span class="faint">{move || t(k)}</span>
            <span class="t-mono">{v}</span>
        </div>
    }
}

#[component]
fn OverviewTab(l: Lists, ask: RwSignal<Option<Ask>>, p: Value) -> impl IntoView {
    let update = p["updateAvailable"].as_str().map(str::to_owned);
    let dev = p["source"] == "dev" || p["devPath"].is_string();
    let id = s(&p, "id");
    let busy = Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()));
    let features = strings(&p["features"]);
    let p2 = p.clone();
    view! {
        {p["description"].as_str().map(|d| view! { <p class="pl-lead">{d.to_owned()}</p> })}
        {update.filter(|_| !dev).map(|u| view! {
            <div class="pl-banner ok">
                <span>{t_with("plg.update_ready", &[("version", &u)])}</span>
                <span class="pn-grow"></span>
                <Button kind=ButtonKind::Primary label=Signal::derive(|| t("plg.update").to_owned()) disabled=busy on_press=Callback::new(move |_| update_plugin(l, ask, &p2)) />
            </div>
        })}
        <div class="pl-grp t-label">{move || t("plg.d.about")}</div>
        <div class="pl-kvs">
            {kv("plg.k.version", s(&p, "version"))}
            {kv("plg.k.source", if dev { s(&p, "devPath") } else { s(&p, "source") })}
            {kv("plg.k.status", s(&p, "status"))}
            {p["installedAt"].as_str().map(|a| kv("plg.k.installed", a.to_owned()))}
            {(!features.is_empty()).then(|| kv("plg.k.features", features.join(", ")))}
        </div>
        {p["error"].as_str().map(|e| view! { <span class="pn-error-inline t-mono">{e.to_owned()}</span> })}
        {(p["scope"] == "hybrid").then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.d.client_half")}</div>
            <HybridClient p=p.clone() />
        })}
    }
}

#[component]
fn SettingsTab(l: Lists, ask: RwSignal<Option<Ask>>, p: Value) -> impl IntoView {
    let id = s(&p, "id");
    let name = s(&p, "name");
    let dev = p["source"] == "dev" || p["devPath"].is_string();
    let preinstalled = p["preinstalled"] == true;
    let busy = {
        let id = id.clone();
        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
    };
    let uid = id.clone();
    let on_uninstall = Callback::new(move |_| {
        let id = uid.clone();
        ask.set(Some(
            Ask::new(
                t_with("plg.uninstall.title", &[("name", &name)]),
                t_with("plg.uninstall.body", &[("name", &name)]),
                t("plg.uninstall"),
                move || {
                    let id = id.clone();
                    l.act(id.clone(), move |c| async move {
                        val(c.plugins_uninstall(&id).await)
                    });
                    open_sig().set(None);
                },
            )
            .danger(),
        ))
    });
    let did = id.clone();
    let on_unlink = Callback::new(move |_| {
        let id = did.clone();
        l.act(id.clone(), move |c| async move {
            val(c.plugins_dev_unlink(&id).await)
        })
    });
    view! {
        <div class="pl-settings">
            <crate::views::settings::pages::plugins::PluginSettingsBody id=id />
        </div>
        {(!preinstalled).then(|| view! {
            <div class="pl-grp t-label coral">{move || t("plg.danger")}</div>
            <div class="pl-field">
                <div class="pl-field-l">
                    <span>{move || t(if dev { "plg.unlink" } else { "plg.uninstall" })}</span>
                    <span class="faint pn-small">{move || t(if dev { "plg.unlink_hint" } else { "plg.uninstall_hint" })}</span>
                </div>
                {if dev {
                    view! { <Button label=Signal::derive(|| t("plg.unlink").to_owned()) disabled=busy on_press=on_unlink /> }.into_any()
                } else {
                    view! { <Button kind=ButtonKind::Danger label=Signal::derive(|| format!("{}…", t("plg.uninstall"))) disabled=busy on_press=on_uninstall /> }.into_any()
                }}
            </div>
        })}
    }
}

/// Capability groups by risk.
fn group_of(c: &str) -> u8 {
    match c {
        "network" | "settings.store" | "ui.contribute" | "rpc" | "ui.view" | "ui.external"
        | "composer" | "media.audio" => 0,
        "agent.read" | "workspaces.read" | "todos.read" | "media.microphone" | "speech" => 1,
        _ => 2,
    }
}

#[component]
fn PermissionsTab(l: Lists, p: Value) -> impl IntoView {
    let granted = strings(&p["grantedCapabilities"]);
    let id = s(&p, "id");
    let policy = l.policy.get_untracked();
    let build_forbids = policy["remoteControl"] == "forbidden";
    let owner_off = policy["allowRemoteControl"] == false;
    let remote = p["remoteControl"] == true;
    let has_rc = p["remoteControl"].is_boolean() && granted.iter().any(|c| is_remote_control(c));
    let busy = {
        let id = id.clone();
        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
    };
    let group = |g: u8| {
        granted
            .iter()
            .filter(|c| group_of(c) == g)
            .cloned()
            .collect::<Vec<_>>()
    };
    let (always, reads, acts) = (group(0), group(1), group(2));
    let row = move |c: String, live: bool| {
        view! {
            <div class="pl-perm" class:off=!live>
                <span>{describe_capability(&c)}</span>
                <span class="t-mono pn-small faint">{c.clone()}</span>
                <i class="pl-dot" class:on=live></i>
            </div>
        }
    };
    let rid = id.clone();
    view! {
        {granted.is_empty().then(|| view! { <span class="faint">{move || t("plg.perm.none")}</span> })}
        {(!always.is_empty()).then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.perm.always")}</div>
            <div class="pl-perms">
                <div class="pl-perm"><span>{always.iter().map(|c| describe_capability(c)).collect::<Vec<_>>().join(" · ")}</span></div>
            </div>
        })}
        {(!reads.is_empty()).then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.perm.reads")}</div>
            <div class="pl-perms">{reads.into_iter().map(|c| row(c, true)).collect_view()}</div>
        })}
        {(!acts.is_empty()).then(|| view! {
            <div class="pl-grp t-label amber">{move || t("plg.perm.acts")}</div>
            <div class="pl-perms">
                {has_rc.then(|| view! {
                    <div class="pl-perm pl-perm-head">
                        <div class="pl-field-l">
                            <span>{move || t("plg.rc")}</span>
                            <span class="faint pn-small">{move || t(if build_forbids { "plg.rc.forbidden" } else if owner_off { "plg.rc.owner_off" } else { "plg.rc.hint" })}</span>
                        </div>
                        <PlToggle
                            on=remote
                            disabled=Signal::derive(move || busy.get() || build_forbids || owner_off)
                            label=t("plg.rc").to_owned()
                            on_toggle=Callback::new(move |_| {
                                let id = rid.clone();
                                l.act(id.clone(), move |c| async move { val(c.plugins_set_remote_control(&id, !remote).await) })
                            })
                        />
                    </div>
                })}
                {acts.into_iter().map(|c| {
                    let live = !is_remote_control(&c) || (remote && !build_forbids && !owner_off);
                    row(c, live)
                }).collect_view()}
            </div>
        })}
        <p class="faint pn-small pl-note">{move || t("plg.perm.note")}</p>
    }
}

#[component]
fn PanelsTab(contrib: Contrib, p: Value) -> impl IntoView {
    let id = s(&p, "id");
    let enabled = p["enabled"] == true;
    let c = contrib.of(&id);
    let list = |k: &str| c[k].as_array().cloned().unwrap_or_default();
    let commands = list("commands");
    let actions = list("sessionActions");
    view! {
        {(!commands.is_empty() || !actions.is_empty()).then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.d.commands")}</div>
            <div class="pl-perms">
                {commands.into_iter().chain(actions).map(|x| view! {
                    <div class="pl-perm">
                        <span>{s(&x, "title")}</span>
                        <span class="t-mono pn-small faint">{s(&x, "id")}</span>
                    </div>
                }).collect_view()}
            </div>
        })}
        <div class="pl-grp t-label">{move || t("plg.d.panels_h")}</div>
        {if enabled {
            view! { <PluginPanels plugin_id=id /> }.into_any()
        } else {
            view! { <span class="faint">{move || t("plg.enable_for_panels")}</span> }.into_any()
        }}
    }
}

/// No per-plugin log stream exists yet: shows status and the last error, and says where the
/// plugin's output goes.
fn logs_tab(p: &Value) -> impl IntoView {
    let err = p["error"].as_str().map(str::to_owned);
    view! {
        <div class="pl-kvs">
            {kv("plg.k.status", s(p, "status"))}
            {kv("plg.k.last_error", err.clone().unwrap_or_else(|| "—".into()))}
        </div>
        <p class="faint pn-small pl-note">{move || t("plg.logs.note")}</p>
    }
}
