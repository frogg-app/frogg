//! One plugin's page in the Plugins tool: a tab per view the plugin draws itself, then Overview /
//! Settings / Permissions / Panels & commands / Logs / Danger zone, or those that apply to a
//! client plugin.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::plugins::{
    describe_capability, group_of, is_remote_control, s, strings, val, Lists, PanelGrid,
    PluginPanels,
};
use super::plugins_client::{
    client_updates, linked_from, status_pill, update_client, ClientCat, HostHalf, HybridClient,
    ViewPage,
};
use super::plugins_hub::{
    api_of, is_dev, open_sig, rc_allowed, remote_capable, update_plugin, Contrib, Open, PlIcon,
    PlToggle,
};
use super::util::Ask;
use crate::components::{Button, ButtonKind, Ico, Icon, Seg};
use crate::i18n::{t, t_with};
use crate::plugins::runtime::{self, RunState, ViewHooks};
use crate::state::plugin_contrib::Contribution;
use crate::state::plugin_sessions::{self, Tally};
use crate::state::{self};
use crate::views::sessions::PluginSessions;

/// `linked` names the host whose unsigned code runs here for this plugin.
fn crumb(name: String, linked: Option<Memo<Option<String>>>) -> impl IntoView {
    view! {
        <div class="pl-crumb t-mono" data-testid="plugin-crumb">
            <button class="pl-crumb-back" on:click=move |_| open_sig().set(None)>{move || t("tool.plugins")}</button>
            <span class="faint">" › "</span>
            <span class="pl-crumb-name">{name}</span>
            {move || linked.and_then(|l| l.get()).map(|host| view! {
                <span class="pl-chip warn pl-crumb-from">{t_with("plg.v.dev_chip", &[("host", &host)])}</span>
            })}
        </div>
    }
}

/// A view's tab id. Prefixed, so a view can't take the place of a built-in tab.
const VIEW_TAB: &str = "view:";

type Tabs = Vec<(String, String)>;

fn view_tabs(views: impl IntoIterator<Item = (String, String)>) -> Tabs {
    views
        .into_iter()
        .map(|(id, title)| (format!("{VIEW_TAB}{id}"), title))
        .collect()
}

/// The tab to show: the one asked for while it exists, else the first view, else Overview.
fn pick_tab(asked: &str, tabs: &Tabs) -> String {
    if tabs.iter().any(|(id, _)| id == asked) {
        return asked.to_owned();
    }
    tabs.first()
        .filter(|(id, _)| id.starts_with(VIEW_TAB))
        .map_or_else(|| "overview".to_owned(), |(id, _)| id.clone())
}

const SESSIONS_TAB: &str = "sessions";

/// Whether a plugin's page has the Sessions tab: it may start agents, it owns sessions, or the
/// tab is the one asked for (so it doesn't go as the last session does).
fn has_sessions_tab(caps: &[String], owned: Tally, asked: &str) -> bool {
    caps.iter().any(|c| c == plugin_sessions::START_AGENTS)
        || owned.sessions > 0
        || asked == SESSIONS_TAB
}

fn sessions_tab(owned: Tally) -> (String, String) {
    let label = match owned.sessions {
        0 => t("plg.d.sessions").to_owned(),
        n => format!("{} · {n}", t("plg.d.sessions")),
    };
    (SESSIONS_TAB.to_owned(), label)
}

/// The tab bar; the Sessions tab carries how many of the plugin's sessions need the owner.
#[component]
fn TabBar(
    tabs: Memo<Tabs>,
    shown: Memo<String>,
    tab: RwSignal<String>,
    owned: Memo<Tally>,
) -> impl IntoView {
    view! {
        <div class="pl-tabs">
            {move || {
                let n = owned.with(|o| o.attention);
                let badge = (n > 0).then(|| (SESSIONS_TAB.to_owned(), n, super::plugins_hub::attention_text(n)));
                view! { <Seg options=tabs.get() value=shown badge=badge on_change=Callback::new(move |v| tab.set(v)) /> }
            }}
        </div>
    }
}

fn hooks(open_settings: Option<Callback<()>>) -> ViewHooks {
    ViewHooks {
        close: Some(Callback::new(|_| open_sig().set(None))),
        open_settings,
    }
}

#[component]
pub(super) fn Detail(
    l: Lists,
    contrib: Contrib,
    ask: RwSignal<Option<Ask>>,
    cat: ClientCat,
    open: Open,
) -> impl IntoView {
    if open.target == "client" {
        return view! { <ClientDetail cat=cat ask=ask id=open.id tab=open.tab /> }.into_any();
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
    // Plugins the build preinstalls can't be removed, so they have no danger zone.
    let removable =
        Memo::new(move |_| plugin.with(|p| p.as_ref().is_some_and(|p| p["preinstalled"] != true)));
    let views = Memo::new({
        let id = id.clone();
        move |_| {
            let list = contrib.of(&id)["views"].as_array().cloned();
            let list = list.unwrap_or_default();
            view_tabs(list.iter().map(|v| (s(v, "id"), s(v, "title"))))
        }
    });
    let owned = Memo::new({
        let id = id.clone();
        move |_| plugin_sessions::tally(&id)
    });
    let caps = Memo::new(move |_| {
        plugin.with(|p| {
            p.as_ref()
                .map(|p| strings(&p["grantedCapabilities"]))
                .unwrap_or_default()
        })
    });
    let tabs = Memo::new(move |_| {
        let mut tabs = views.get();
        tabs.push(("overview".to_owned(), t("plg.d.overview").to_owned()));
        if caps.with(|c| has_sessions_tab(c, owned.get(), &tab.get())) {
            tabs.push(sessions_tab(owned.get()));
        }
        tabs.extend([
            ("settings".to_owned(), t("plg.d.settings").to_owned()),
            ("permissions".to_owned(), t("plg.d.permissions").to_owned()),
            ("panels".to_owned(), t("plg.d.panels").to_owned()),
            ("logs".to_owned(), t("plg.d.logs").to_owned()),
        ]);
        if removable.get() {
            tabs.push(("danger".to_owned(), t("plg.danger").to_owned()));
        }
        tabs
    });
    let shown = Memo::new(move |_| tabs.with(|tabs| pick_tab(&tab.get(), tabs)));
    let on_view = Memo::new(move |_| shown.with(|t| t.starts_with(VIEW_TAB)));
    let linked = Memo::new({
        let id = id.clone();
        move |_| linked_from(&id)
    });
    view! {
        <div class="panel-scroll pl-body pl-detail" class:pl-on-view=on_view>
            {move || l.error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            {move || match plugin.get() {
                None => view! {
                    {crumb(id.clone(), None)}
                    <span class="faint">{move || if l.installed.with(Option::is_none) { t("plg.loading") } else { t("plg.gone") }}</span>
                    // Its sessions outlive it, and the list may be hiding them.
                    {
                        let id = id.clone();
                        let left = Memo::new(move |_| l.installed.with(Option::is_some) && owned.with(|o| o.sessions > 0));
                        move || left.get().then(|| view! { <PluginSessions plugin=id.clone() /> })
                    }
                }.into_any(),
                Some(p) => {
                    let pid = s(&p, "id");
                    let name = s(&p, "name");
                    let enabled = p["enabled"].as_bool().unwrap_or(false);
                    let api = api_of(&p);
                    let dev = is_dev(&p);
                    let rc_ok = l.policy.with(rc_allowed);
                    let remote_on = p["remoteControl"] == true && rc_ok;
                    let busy = {
                        let id = pid.clone();
                        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
                    };
                    let tid = pid.clone();
                    let meta = format!("v{} · api v{api} · {}", s(&p, "version"), t("plg.installed_on_host"));
                    view! {
                        {crumb(name.clone(), Some(linked))}
                        <div class="pl-head">
                            <PlIcon id=pid.clone() name=name.clone() big=true />
                            <div class="pl-card-titles">
                                <span class="pl-title t-display">{name.clone()}</span>
                                <span class="t-mono pl-ver">{meta}</span>
                            </div>
                            {move || (views.with(Vec::is_empty) && shown.get() != "panels").then(|| view! {
                                <Button
                                    label=Signal::derive(|| t("plg.open_panels").to_owned())
                                    disabled=!enabled
                                    on_press=Callback::new(move |_| tab.set("panels".into()))
                                />
                            })}
                            // A dev link runs until it is unlinked; the host refuses to disable it.
                            {(!dev).then(|| view! {
                                <PlToggle
                                    on=enabled
                                    disabled=busy
                                    label=name.clone()
                                    on_toggle=Callback::new(move |_| {
                                        let id = tid.clone();
                                        l.act(id.clone(), move |c| async move { val(c.plugins_set_enabled(&id, !enabled).await) })
                                    })
                                />
                            })}
                        </div>
                        <TabBar tabs=tabs shown=shown tab=tab owned=owned />
                        {move || (remote_on && !on_view.get() && shown.get() != "permissions").then(|| view! {
                            <div class="pl-banner">
                                <Icon ico=Ico::Radio size=14.0 class="amber" />
                                <span><b>{t("plg.rc.on")}</b>" "{t("plg.rc.on_body")}</span>
                                <span class="pn-grow"></span>
                                <Button label=Signal::derive(|| t("plg.review").to_owned()) on_press=Callback::new(move |_| tab.set("permissions".into())) />
                            </div>
                        })}
                        {move || {
                            let p = p.clone();
                            let shown = shown.get();
                            if let Some(view) = shown.strip_prefix(VIEW_TAB) {
                                let settings = Callback::new(move |_| tab.set("settings".into()));
                                return view! {
                                    <ViewPage id=s(&p, "id") view_id=view.to_owned() host=Some(HostHalf::of(&p)) hooks=hooks(Some(settings)) ask=ask />
                                }.into_any();
                            }
                            match shown.as_str() {
                                SESSIONS_TAB => view! { <PluginSessions plugin=s(&p, "id") /> }.into_any(),
                                "settings" => view! {
                                    <div class="pl-settings">
                                        <crate::views::settings::pages::plugins::PluginSettingsBody id=s(&p, "id") />
                                    </div>
                                }.into_any(),
                                "danger" => view! { <DangerTab l=l ask=ask p=p /> }.into_any(),
                                "permissions" => view! { <PermissionsTab l=l p=p /> }.into_any(),
                                "panels" => view! { <PanelsTab contrib=contrib p=p /> }.into_any(),
                                "logs" => view! { <LogsTab p=p /> }.into_any(),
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
    let dev = is_dev(&p);
    let id = s(&p, "id");
    let busy = Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()));
    let features = strings(&p["features"]);
    let source = if dev {
        s(&p, "devPath")
    } else {
        [s(&p, "source"), s(&p, "repoUrl")]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let homepage = p["homepage"]
        .as_str()
        .filter(|u| super::plugins::http_url(u))
        .map(str::to_owned);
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
            {kv("plg.k.source", source)}
            {kv("plg.k.status", s(&p, "status"))}
            {p["installedAt"].as_str().map(|a| kv("plg.k.installed", local_date(a)))}
            {p["author"].as_str().map(|a| kv("plg.k.author", a.to_owned()))}
            {homepage.map(|u| {
                let label = u.clone();
                view! {
                    <div class="pl-kv">
                        <span class="faint">{move || t("plg.k.homepage")}</span>
                        <button class="t-mono pl-link" on:click=move |_| crate::native::open_external(&u)>{label}</button>
                    </div>
                }
            })}
            {(!features.is_empty()).then(|| kv("plg.k.features", features.join(", ")))}
        </div>
        {p["error"].as_str().map(|e| view! { <span class="pn-error-inline t-mono">{e.to_owned()}</span> })}
        {(p["scope"] == "hybrid").then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.d.client_half")}</div>
            <HybridClient p=p.clone() ask=ask />
        })}
    }
}

#[component]
fn DangerTab(l: Lists, ask: RwSignal<Option<Ask>>, p: Value) -> impl IntoView {
    let id = s(&p, "id");
    let name = s(&p, "name");
    let dev = is_dev(&p);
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
                        let r = val(c.plugins_uninstall(&id).await);
                        // Stay here when it fails, with the reason.
                        if r.is_ok() {
                            open_sig().set(None);
                        }
                        r
                    });
                },
            )
            .danger(),
        ))
    });
    let did = id.clone();
    let on_unlink = Callback::new(move |_| {
        let id = did.clone();
        l.act(id.clone(), move |c| async move {
            let r = val(c.plugins_dev_unlink(&id).await);
            if r.is_ok() {
                open_sig().set(None);
            }
            r
        })
    });
    view! {
        <div class="pl-field">
            <div class="pl-field-l">
                <span>{move || t(if dev { "plg.unlink" } else { "plg.uninstall" })}</span>
                <span class="faint pn-small">{move || t(if dev { "plg.unlink_hint" } else { "plg.uninstall_hint" })}</span>
            </div>
            {if dev {
                view! { <Button kind=ButtonKind::Danger label=Signal::derive(|| t("plg.unlink").to_owned()) disabled=busy on_press=on_unlink /> }.into_any()
            } else {
                view! { <Button kind=ButtonKind::Danger label=Signal::derive(|| format!("{}…", t("plg.uninstall"))) disabled=busy on_press=on_uninstall /> }.into_any()
            }}
        </div>
    }
}

fn caps_in(granted: &[String], g: u8) -> Vec<String> {
    granted
        .iter()
        .filter(|c| group_of(c) == g)
        .cloned()
        .collect()
}

fn perm_row(c: String, live: bool) -> impl IntoView {
    view! {
        <div class="pl-perm" class:off=!live>
            <span>{describe_capability(&c)}</span>
            <span class="t-mono pn-small faint pl-perm-id">{c.clone()}</span>
            <i class="pl-dot" class:on=live></i>
        </div>
    }
}

fn always_group(always: &[String]) -> Option<impl IntoView> {
    (!always.is_empty()).then(|| {
        let list = always
            .iter()
            .map(|c| describe_capability(c))
            .collect::<Vec<_>>()
            .join(" · ");
        view! {
            <div class="pl-grp t-label">{move || t("plg.perm.always")}</div>
            <div class="pl-perms"><div class="pl-perm"><span>{list}</span></div></div>
        }
    })
}

#[component]
fn PermissionsTab(l: Lists, p: Value) -> impl IntoView {
    let granted = strings(&p["grantedCapabilities"]);
    let id = s(&p, "id");
    let policy = l.policy.get_untracked();
    let build_forbids = policy["remoteControl"] == "forbidden";
    let owner_off = policy["allowRemoteControl"] == false;
    let remote = p["remoteControl"] == true;
    let api = api_of(&p);
    let has_rc = p["remoteControl"].is_boolean() && remote_capable(&p);
    let busy = {
        let id = id.clone();
        Signal::derive(move || l.busy.get().as_deref() == Some(id.as_str()))
    };
    let group = |g: u8| caps_in(&granted, g);
    let (always, reads, acts) = (group(0), group(1), group(2));
    let rid = id.clone();
    view! {
        {granted.is_empty().then(|| view! { <span class="faint">{move || t("plg.perm.none")}</span> })}
        {always_group(&always)}
        {(!reads.is_empty()).then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.perm.reads")}</div>
            <div class="pl-perms">{reads.into_iter().map(|c| perm_row(c, true)).collect_view()}</div>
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
                    let live = !is_remote_control(&c, api) || (remote && !build_forbids && !owner_off);
                    perm_row(c, live)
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
    // Only the lists shown: a plugin's badges change often and must not redraw a form in use.
    let lists = Memo::new({
        let id = id.clone();
        move |_| {
            let c = contrib.of(&id);
            (c["commands"].clone(), c["sessionActions"].clone())
        }
    });
    let pid = StoredValue::new(id.clone());
    view! {
        {if enabled {
            view! { <PluginPanels plugin_id=id /> }.into_any()
        } else {
            view! { <span class="faint">{move || t("plg.enable_for_panels")}</span> }.into_any()
        }}
        {move || {
            let (commands, actions) = lists.get();
            commands_card(&pid.get_value(), &commands, &actions)
        }}
    }
}

/// The plugin's commands with a button to run each, and its session actions, which need a session.
fn commands_card(plugin_id: &str, commands: &Value, actions: &Value) -> Option<impl IntoView> {
    let list = |key: &str, v: &Value| {
        crate::state::plugin_contrib::parse(
            &json!({ "contributions": [{ "pluginId": plugin_id, key: v }] }),
        )
    };
    let commands = list("commands", commands).commands;
    let actions = list("sessionActions", actions).session_actions;
    let row = |c: Contribution, run: bool| {
        let hint = if run {
            c.description.clone()
        } else {
            Some(t("plg.p.in_session").to_owned())
        };
        view! {
            <div class="pl-perm">
                <div class="pl-field-l">
                    <span>{c.title.clone()}</span>
                    {hint.map(|h| view! { <span class="faint pn-small">{h}</span> })}
                </div>
                {run.then(|| view! {
                    <Button
                        label=Signal::derive(|| t("plg.p.run").to_owned())
                        on_press=Callback::new(move |_| crate::state::plugin_contrib::invoke(&c, json!({})))
                    />
                })}
            </div>
        }
    };
    (!commands.is_empty() || !actions.is_empty()).then(|| {
        view! {
            <section class="pl-panel pl-commands">
                <div class="pl-panel-head">
                    <span class="pl-panel-title">{move || t("plg.d.commands")}</span>
                </div>
                <div class="pl-perms">
                    {commands.into_iter().map(|c| row(c, true)).collect_view()}
                    {actions.into_iter().map(|c| row(c, false)).collect_view()}
                </div>
            </section>
        }
    })
}

/// One shown log line; `key` is ours, since the host's sequence restarts with it.
#[derive(Clone)]
struct LogLine {
    key: u64,
    time: String,
    level: String,
    message: String,
    detail: Option<String>,
}

impl LogLine {
    fn row_class(&self) -> String {
        format!("pl-log-row {}", self.level)
    }
}

const MAX_LOG_LINES: usize = 500;

/// Status, last error and the plugin's own output as it happens: each read waits on the host
/// for the next line. Older hosts have no log to read, and the tab says where output goes.
#[component]
fn LogsTab(p: Value) -> impl IntoView {
    let id = s(&p, "id");
    let supported = crate::state::config::feature_untracked("pluginLogs") == Some(true);
    let err = p["error"].as_str().map(str::to_owned);
    let lines = RwSignal::new(std::collections::VecDeque::<LogLine>::new());
    let failed = RwSignal::new(None::<String>);
    let ready = RwSignal::new(false);
    let frame = NodeRef::<leptos::html::Div>::new();
    if let Some(c) = state::get().conn.client().filter(|_| supported) {
        spawn_local(async move {
            let (mut after, mut key) = (0.0, 0u64);
            // Ends when the tab goes away: its signals are disposed and `try_*` says so.
            loop {
                let wait = if ready.try_get_untracked().unwrap_or(false) {
                    20_000
                } else {
                    0
                };
                match c.plugins_get_logs(&id, after, wait).await {
                    Ok(r) => {
                        after = r.next;
                        let pinned = frame.try_get_untracked().flatten().is_none_or(|f| {
                            f.scroll_height() - f.scroll_top() - f.client_height() < 40
                        });
                        if failed.try_set(None).is_some() || ready.try_set(true).is_some() {
                            return;
                        }
                        if r.entries.is_empty() {
                            continue;
                        }
                        let gone = lines.try_update(|l| {
                            for e in r.entries {
                                key += 1;
                                l.push_back(LogLine {
                                    key,
                                    time: local_time(&e.time),
                                    level: e.level,
                                    message: e.message,
                                    detail: e.detail,
                                });
                            }
                            while l.len() > MAX_LOG_LINES {
                                l.pop_front();
                            }
                        });
                        if gone.is_none() {
                            return;
                        }
                        // Follow the tail unless the reader has scrolled up.
                        if pinned {
                            crate::plugins::sandbox::sleep(0).await;
                            if let Some(f) = frame.try_get_untracked().flatten() {
                                f.set_scroll_top(f.scroll_height());
                            }
                        }
                    }
                    Err(e) => {
                        if failed.try_set(Some(e.to_string())).is_some() {
                            return;
                        }
                        crate::plugins::sandbox::sleep(2_000).await;
                    }
                }
            }
        });
    }
    view! {
        <div class="pl-kvs">
            {kv("plg.k.status", s(&p, "status"))}
            {kv("plg.k.last_error", err.unwrap_or_else(|| "—".into()))}
        </div>
        {if supported {
            view! {
                {move || failed.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
                <div class="pl-log t-mono" node_ref=frame role="log" tabindex="0" aria-label=move || t("plg.d.logs")>
                    {move || lines.with(|l| l.is_empty()).then(|| view! {
                        <span class="faint">{t(if ready.get() { "plg.logs.empty" } else { "plg.loading" })}</span>
                    })}
                    <For each=move || lines.get() key=|l| l.key let:l>
                        <div class={l.row_class()}>
                            <span class="pl-log-time">{l.time.clone()}</span>
                            <span class="pl-log-level">{l.level.clone()}</span>
                            <span class="pl-log-text">
                                {l.message.clone()}
                                {l.detail.clone().map(|d| view! { <span class="pl-log-detail">{d}</span> })}
                            </span>
                        </div>
                    </For>
                </div>
            }.into_any()
        } else {
            view! { <p class="faint pn-small pl-note">{move || t("plg.logs.note")}</p> }.into_any()
        }}
    }
}

fn js_date(iso: &str) -> Option<js_sys::Date> {
    let d = js_sys::Date::new(&iso.into());
    d.get_time().is_finite().then_some(d)
}

fn local_date(iso: &str) -> String {
    js_date(iso)
        .map(|d| {
            format!(
                "{}-{:02}-{:02} {:02}:{:02}",
                d.get_full_year(),
                d.get_month() + 1,
                d.get_date(),
                d.get_hours(),
                d.get_minutes()
            )
        })
        .unwrap_or_else(|| iso.to_owned())
}

fn local_time(iso: &str) -> String {
    js_date(iso)
        .map(|d| {
            format!(
                "{:02}:{:02}:{:02}",
                d.get_hours(),
                d.get_minutes(),
                d.get_seconds()
            )
        })
        .unwrap_or_else(|| iso.to_owned())
}

// ----- Client plugins -----------------------------------------------------------------------------

/// The page of a plugin installed on this device.
#[component]
fn ClientDetail(
    cat: ClientCat,
    ask: RwSignal<Option<Ask>>,
    id: String,
    tab: String,
) -> impl IntoView {
    let tab = RwSignal::new(match tab.as_str() {
        // Client plugins keep their settings to themselves and have no host log.
        "settings" | "logs" => "overview".to_owned(),
        _ => tab,
    });
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let pid = StoredValue::new(id);
    let rec = Memo::new(move |_| {
        runtime::store().with(|s| {
            let id = pid.get_value();
            // Without its settings: a view that saves one must not be redrawn, and so restarted.
            s.record(&id).map(|r| {
                let mut r = r.clone();
                r.settings.clear();
                (r, s.status.get(&id).cloned())
            })
        })
    });
    let views = Memo::new(move |_| rec.with(|r| view_tabs(r.iter().flat_map(|(r, _)| r.views()))));
    let owned = Memo::new(move |_| plugin_sessions::tally(&pid.get_value()));
    let tabs = Memo::new(move |_| {
        let caps = rec.with(|r| {
            r.as_ref()
                .map(|(r, _)| r.granted_capabilities.clone())
                .unwrap_or_default()
        });
        let mut tabs = views.get();
        tabs.push(("overview".to_owned(), t("plg.d.overview").to_owned()));
        if has_sessions_tab(&caps, owned.get(), &tab.get()) {
            tabs.push(sessions_tab(owned.get()));
        }
        tabs.extend(
            [
                ("permissions", "plg.d.permissions"),
                ("panels", "plg.d.panels"),
                ("danger", "plg.danger"),
            ]
            .map(|(k, key)| (k.to_owned(), t(key).to_owned())),
        );
        tabs
    });
    let shown = Memo::new(move |_| tabs.with(|tabs| pick_tab(&tab.get(), tabs)));
    let on_view = Memo::new(move |_| shown.with(|t| t.starts_with(VIEW_TAB)));
    view! {
        <div class="panel-scroll pl-body pl-detail" class:pl-on-view=on_view>
            {move || error.get().or_else(|| cat.error.get()).map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            {move || {
                let Some((r, st)) = rec.get() else {
                    return view! {
                        {crumb(pid.get_value(), None)}
                        <span class="faint">{move || t("plg.gone")}</span>
                    }.into_any();
                };
                let name = r.name();
                let enabled = r.enabled;
                let running = st == Some(RunState::Active);
                let toggle = Callback::new(move |_| {
                    busy.set(true);
                    error.set(None);
                    spawn_local(async move {
                        if let Err(e) = runtime::set_enabled(&pid.get_value(), !enabled).await {
                            let _ = error.try_set(Some(e.message));
                        }
                        let _ = busy.try_set(false);
                    });
                });
                view! {
                    {crumb(name.clone(), None)}
                    <div class="pl-head">
                        <PlIcon id=r.id.clone() name=name.clone() big=true />
                        <div class="pl-card-titles">
                            <span class="pl-title t-display">{name.clone()}</span>
                            <span class="t-mono pl-ver">{format!("v{} · {}", r.version, t("plg.target.client"))}</span>
                        </div>
                        {move || (views.with(Vec::is_empty) && shown.get() != "panels").then(|| view! {
                            <Button
                                label=Signal::derive(|| t("plg.open_panels").to_owned())
                                disabled=!enabled
                                on_press=Callback::new(move |_| tab.set("panels".into()))
                            />
                        })}
                        <PlToggle on=enabled disabled=busy label=name on_toggle=toggle />
                    </div>
                    <TabBar tabs=tabs shown=shown tab=tab owned=owned />
                    {move || {
                        let r = r.clone();
                        let shown = shown.get();
                        if let Some(view) = shown.strip_prefix(VIEW_TAB) {
                            return view! { <ViewPage id=r.id view_id=view.to_owned() host=None hooks=hooks(None) ask=ask /> }.into_any();
                        }
                        match shown.as_str() {
                            SESSIONS_TAB => view! { <PluginSessions plugin=r.id /> }.into_any(),
                            "permissions" => client_permissions(&r).into_any(),
                            "panels" => view! { <ClientPanels r=r running=running /> }.into_any(),
                            "danger" => client_danger(ask, error, r).into_any(),
                            _ => client_overview(cat, ask, r, st.clone()).into_any(),
                        }
                    }}
                }.into_any()
            }}
        </div>
    }
}

fn client_overview(
    cat: ClientCat,
    ask: RwSignal<Option<Ask>>,
    r: runtime::Record,
    st: Option<RunState>,
) -> impl IntoView {
    let update = client_updates(cat).into_iter().find(|e| e.id == r.id);
    let failure = match &st {
        Some(RunState::Error(e)) => Some(e.clone()),
        _ => None,
    };
    let status = status_pill(st).map_or("active".to_owned(), |(t, _)| t);
    let id = r.id.clone();
    let source = [r.source.clone(), r.repo_url.clone().unwrap_or_default()]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    view! {
        {r.manifest["description"].as_str().map(|d| view! { <p class="pl-lead">{d.to_owned()}</p> })}
        {update.map(|u| view! {
            <div class="pl-banner ok">
                <span>{t_with("plg.update_ready", &[("version", &u.latest.version)])}</span>
                <span class="pn-grow"></span>
                <Button kind=ButtonKind::Primary label=Signal::derive(|| t("plg.update").to_owned()) disabled=Signal::derive(move || cat.busy.get().is_some()) on_press=Callback::new(move |_| update_client(cat, ask, &u)) />
            </div>
        })}
        <div class="pl-grp t-label">{move || t("plg.d.about")}</div>
        <div class="pl-kvs">
            {kv("plg.k.version", r.version.clone())}
            {kv("plg.k.source", source)}
            {kv("plg.k.status", status)}
            {(!r.installed_at.is_empty()).then(|| kv("plg.k.installed", local_date(&r.installed_at)))}
        </div>
        {failure.map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        <div class="pl-reload">
            <span class="faint pn-small">{move || t("plg.client_hint")}</span>
            <Button
                label=Signal::derive(|| t("plg.reload").to_owned())
                disabled=!r.enabled
                on_press=Callback::new(move |_| {
                    let id = id.clone();
                    spawn_local(async move { runtime::reload(&id).await });
                })
            />
        </div>
    }
}

fn client_permissions(r: &runtime::Record) -> impl IntoView {
    let group = |g: u8| caps_in(&r.granted_capabilities, g);
    let (always, reads, acts) = (group(0), group(1), group(2));
    view! {
        {r.granted_capabilities.is_empty().then(|| view! { <span class="faint">{move || t("plg.perm.none")}</span> })}
        {always_group(&always)}
        {(!reads.is_empty()).then(|| view! {
            <div class="pl-grp t-label">{move || t("plg.perm.reads")}</div>
            <div class="pl-perms">{reads.into_iter().map(|c| perm_row(c, true)).collect_view()}</div>
        })}
        {(!acts.is_empty()).then(|| view! {
            <div class="pl-grp t-label amber">{move || t("plg.perm.acts")}</div>
            <div class="pl-perms">{acts.into_iter().map(|c| perm_row(c, true)).collect_view()}</div>
        })}
        <p class="faint pn-small pl-note">{move || t("plg.client_hint")}</p>
    }
}

#[component]
fn ClientPanels(r: runtime::Record, running: bool) -> impl IntoView {
    if !running {
        return view! { <span class="faint">{move || t("plg.enable_for_panels")}</span> }
            .into_any();
    }
    let panels = r.panels();
    if panels.is_empty() {
        return view! { <span class="faint">{move || t("plg.no_panels")}</span> }.into_any();
    }
    view! {
        <div class="pn-plugin-panels">
            <PanelGrid plugin_id=r.id panels=panels />
        </div>
    }
    .into_any()
}

fn client_danger(
    ask: RwSignal<Option<Ask>>,
    error: RwSignal<Option<String>>,
    r: runtime::Record,
) -> impl IntoView {
    let name = r.name();
    let id = r.id;
    let on_uninstall = Callback::new(move |_| {
        let id = id.clone();
        ask.set(Some(
            Ask::new(
                t_with("plg.uninstall.title", &[("name", &name)]),
                t("plg.uninstall.client_body"),
                t("plg.uninstall"),
                move || match runtime::uninstall(&id) {
                    Ok(()) => open_sig().set(None),
                    Err(e) => error.set(Some(e.message)),
                },
            )
            .danger(),
        ))
    });
    view! {
        <div class="pl-field">
            <div class="pl-field-l">
                <span>{move || t("plg.uninstall")}</span>
                <span class="faint pn-small">{move || t("plg.uninstall.client_body")}</span>
            </div>
            <Button kind=ButtonKind::Danger label=Signal::derive(|| format!("{}…", t("plg.uninstall"))) on_press=on_uninstall />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_on_the_first_view() {
        let own = || vec![("overview".to_owned(), "Overview".to_owned())];
        let mut tabs = view_tabs([
            ("main".to_owned(), "Main".to_owned()),
            ("overview".to_owned(), "Second".to_owned()),
        ]);
        tabs.extend(own());
        assert_eq!(pick_tab("", &tabs), "view:main");
        assert_eq!(pick_tab("overview", &tabs), "overview");
        assert_eq!(pick_tab("view:overview", &tabs), "view:overview");
        // A tab that went away, and a plugin without views.
        assert_eq!(pick_tab("view:gone", &tabs), "view:main");
        assert_eq!(pick_tab("", &own()), "overview");
        assert_eq!(pick_tab("view:main", &own()), "overview");
    }

    #[test]
    fn sessions_tab_is_for_plugins_that_start_agents_or_own_sessions() {
        let caps = |c: &[&str]| c.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let none = Tally::default();
        let some = Tally {
            sessions: 1,
            attention: 0,
        };
        assert!(has_sessions_tab(&caps(&["rpc", "agent.manage"]), none, ""));
        let others = caps(&[
            "agent.read",
            "agent.write",
            "agent.permissions",
            "process.spawn",
        ]);
        assert!(!has_sessions_tab(&others, none, ""));
        assert!(has_sessions_tab(&others, some, ""));
        assert!(has_sessions_tab(&others, none, SESSIONS_TAB));
    }
}
