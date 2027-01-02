//! Plugins (ui-next `PluginsPanel.tsx`, `daemon/plugins.ts`): installed plugins with enable /
//! update / uninstall, the catalog with a permission confirm before install, and plugin sources.

use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Serialize;
use serde_json::Value;

use super::util::Ask;
use super::worker_install::{pairing_link, InstallWorker};
use crate::components::{Button, ButtonKind, Ico, Icon, Select, SelectOption, Sheet, TextInput};
use crate::i18n::t;
use crate::state::{self};

pub(crate) fn val<T: Serialize>(r: frogg_client_core::Result<T>) -> Result<Value, String> {
    let v = r
        .map_err(|e| e.to_string())
        .and_then(|v| serde_json::to_value(v).map_err(|e| e.to_string()))?;
    match &v["error"] {
        Value::String(s) => Err(s.clone()),
        Value::Object(o) => Err(o
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_owned()),
        _ => Ok(v),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Lists {
    pub installed: RwSignal<Option<Vec<Value>>>,
    pub policy: RwSignal<Value>,
    pub catalog: RwSignal<Option<Vec<Value>>>,
    pub repos: RwSignal<Option<Vec<Value>>>,
    /// The sources behind `catalog`, with each one's fetch error.
    pub sources: RwSignal<Vec<Value>>,
    /// A catalog read is running.
    pub checking: RwSignal<bool>,
    pub error: RwSignal<Option<String>>,
    pub busy: RwSignal<Option<String>>,
}

impl Lists {
    pub fn new() -> Self {
        Lists {
            installed: RwSignal::new(None),
            policy: RwSignal::new(Value::Null),
            catalog: RwSignal::new(None),
            repos: RwSignal::new(None),
            sources: RwSignal::new(Vec::new()),
            checking: RwSignal::new(false),
            error: RwSignal::new(None),
            busy: RwSignal::new(None),
        }
    }

    pub fn load_installed(self) {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            match val(c.plugins_list().await) {
                Ok(v) => {
                    // Only real changes redraw: a page keeps its tab's unsaved edits.
                    let next = Some(v["plugins"].as_array().cloned().unwrap_or_default());
                    // `try_`: the panel may have closed while the host answered.
                    if self.installed.try_with_untracked(|i| *i != next) == Some(true) {
                        self.installed.set(next);
                    }
                    if self.policy.try_with_untracked(|p| *p != v["policy"]) == Some(true) {
                        self.policy.set(v["policy"].clone());
                    }
                }
                Err(e) => {
                    let _ = self.error.try_set(Some(e));
                }
            }
        });
    }

    pub fn load_catalog(self, refresh: bool) {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        self.checking.set(true);
        spawn_local(async move {
            let r = val(c.plugins_get_catalog(refresh).await);
            if self.checking.try_set(false).is_some() {
                return; // the panel closed meanwhile
            }
            match r {
                Ok(v) => {
                    self.catalog
                        .set(Some(v["plugins"].as_array().cloned().unwrap_or_default()));
                    self.sources
                        .set(v["repos"].as_array().cloned().unwrap_or_default());
                    // The host only knows about updates once it has read the sources.
                    self.load_installed();
                }
                Err(e) => {
                    self.catalog.set(Some(Vec::new()));
                    self.error.set(Some(e));
                }
            }
        });
    }

    pub fn load_repos(self) {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            match val(c.plugins_repos_list().await) {
                Ok(v) => {
                    let _ = self
                        .repos
                        .try_set(Some(v["repos"].as_array().cloned().unwrap_or_default()));
                }
                Err(e) => {
                    let _ = self.error.try_set(Some(e));
                }
            }
        });
    }

    /// Runs an action for one plugin, then reloads the lists.
    pub fn act<F, Fut>(self, id: String, f: F)
    where
        F: FnOnce(frogg_client_core::DaemonClient) -> Fut + 'static,
        Fut: std::future::Future<Output = Result<Value, String>> + 'static,
    {
        let Some(c) = state::get().conn.client() else {
            return;
        };
        self.busy.set(Some(id));
        self.error.set(None);
        spawn_local(async move {
            let r = f(c).await;
            if self.busy.try_set(None).is_some() {
                return; // the panel closed meanwhile
            }
            if let Err(e) = r {
                self.error.set(Some(e));
            }
            if self.catalog.with_untracked(|c| c.is_some()) {
                self.load_catalog(false);
            } else {
                self.load_installed();
            }
        });
    }
}

pub(crate) fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}

/// Capabilities that let an outside identity drive agents: granted like any other but inert
/// until the host owner turns remote control on (protocol `PLUGIN_REMOTE_CONTROL_CAPABILITIES`).
pub(crate) const REMOTE_CONTROL_CAPS: [&str; 3] =
    ["agent.manage", "agent.permissions", "todos.write"];

/// Whether `c` only works with remote control on, for a plugin built on plugin API `api`:
/// from v2, messaging agents counts too.
pub(crate) fn is_remote_control(c: &str, api: f64) -> bool {
    REMOTE_CONTROL_CAPS.contains(&c) || (api >= 2.0 && c == "agent.write")
}

/// Plain-English capability names (ui-next `daemon/plugins.ts`).
pub(crate) fn describe_capability(c: &str) -> String {
    match c {
        "network" => "Make network requests",
        "filesystem.workspace" => "Read and write files in workspaces",
        "process.spawn" => "Run programs on the host",
        "agent.read" => "Read agent sessions and their events",
        "agent.write" => "Send messages to agents",
        "settings.store" => "Store its own settings",
        "ui.contribute" => "Add commands, buttons and panels",
        "rpc" => "Answer requests from the app",
        "ui.view" => "Show its own views in the app",
        "media.microphone" => "Use the microphone",
        "media.audio" => "Play audio",
        "composer" => "Add composer buttons and insert text",
        "speech" => "Use the host's speech recognition and voices",
        "agent.manage" => "Start, stop and archive agents",
        "agent.permissions" => "Approve or deny agents' permission requests",
        "workspaces.read" => "See projects and workspaces",
        "todos.read" => "Read project to-dos",
        "todos.write" => "Create and update project to-dos",
        "ui.external" => "Open links in your browser",
        other => other,
    }
    .to_owned()
}

/// Capability groups by risk: 0 always granted, 1 reads, 2 acts on the user's behalf.
pub(crate) fn group_of(c: &str) -> u8 {
    match c {
        "network" | "settings.store" | "ui.contribute" | "rpc" | "ui.view" | "ui.external"
        | "composer" | "media.audio" => 0,
        "agent.read" | "workspaces.read" | "todos.read" | "media.microphone" | "speech" => 1,
        _ => 2,
    }
}

/// The permissions a consent dialog asks for, riskiest first, with the ones that stay off until
/// remote control is on called out. `rc` is whether the build and the owner allow it.
pub(crate) fn consent_perms(caps: &[String], api: f64, rc: bool) -> AnyView {
    if caps.is_empty() {
        return view! { <span class="faint pn-small">{t("plg.consent.none")}</span> }.into_any();
    }
    let group = |g: u8, title: &'static str| {
        let list: Vec<String> = caps.iter().filter(|c| group_of(c) == g).cloned().collect();
        (!list.is_empty()).then(|| {
            view! {
                <div class="pl-consent-grp" class:acts=g == 2>
                    <span class="t-label">{t(title)}</span>
                    {list.into_iter().map(|c| view! {
                        <div class="pl-consent-cap">
                            <i class="pl-dot"></i>
                            <span>{describe_capability(&c)}</span>
                            {is_remote_control(&c, api).then(|| view! {
                                <span class="pl-chip t-mono warn">{t("plg.rc")}</span>
                            })}
                        </div>
                    }).collect_view()}
                </div>
            }
        })
    };
    let remote = caps.iter().any(|c| is_remote_control(c, api));
    view! {
        <div class="pl-consent">
            {group(2, "plg.perm.acts")}
            {group(1, "plg.perm.reads")}
            {group(0, "plg.perm.always")}
            {remote.then(|| view! {
                <span class="pn-small amber">{t(if rc { "plg.consent.rc" } else { "plg.consent.rc_off" })}</span>
            })}
        </div>
    }
    .into_any()
}

pub(crate) fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| c.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Panels as cards, each rendered through `panel.<id>.render` as markdown, a list or a form
/// (submitted to `panel.<id>.submit`): two to a row where there is room. A form, a long text or a card with nothing
/// beside it takes the whole row.
#[component]
pub(crate) fn PanelGrid(plugin_id: String, panels: Vec<(String, String)>) -> impl IntoView {
    // What each card wants, once its content is known.
    let wants = RwSignal::new(vec![false; panels.len()]);
    let spans = Memo::new(move |_| wants.with(|w| row_spans(w)));
    view! {
        <div class="pl-panel-grid">
            {panels.into_iter().enumerate().map(|(i, (id, title))| view! {
                <PluginPanel
                    plugin_id=plugin_id.clone()
                    id=id
                    title=title
                    wide=Signal::derive(move || spans.with(|s| s[i]))
                    wants_wide=Callback::new(move |w| {
                        if wants.with_untracked(|v| v[i] != w) {
                            wants.update(|v| v[i] = w);
                        }
                    })
                />
            }).collect_view()}
        </div>
    }
}

/// Which cards span both columns: those that ask to, and any left alone in their row.
fn row_spans(wants: &[bool]) -> Vec<bool> {
    let mut out = wants.to_vec();
    let mut i = 0;
    while i < out.len() {
        if out[i] {
            i += 1;
        } else if out.get(i + 1) == Some(&false) {
            i += 2;
        } else {
            out[i] = true;
            i += 1;
        }
    }
    out
}

/// Whether a panel's content needs the full width.
fn wants_wide(v: &Value) -> bool {
    match v["kind"].as_str() {
        Some("form") => v["fields"].as_array().is_some_and(|f| f.len() > 3),
        Some("list") => has_details(v),
        Some("markdown") => {
            let md = v["markdown"].as_str().unwrap_or_default();
            md.chars().count() > 600
                || md
                    .lines()
                    .any(|l| l.starts_with("```") || l.trim_start().starts_with('|'))
        }
        _ => false,
    }
}

/// Whether a list's items have details, so it shows as a list beside the picked item.
fn has_details(v: &Value) -> bool {
    v["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|i| i["detail"].is_string()))
}

/// `md` without a first heading that only repeats the panel's title.
fn without_title(md: &str, title: &str) -> String {
    let text = md.trim_start();
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let level = first.bytes().take_while(|b| *b == b'#').count();
    let heading = first[level..].trim().trim_end_matches('#').trim();
    let same = |a: &str, b: &str| a.trim_end_matches(':').to_lowercase() == b.to_lowercase();
    if (1..=6).contains(&level) && same(heading, title.trim()) {
        rest.trim_start_matches(['\r', '\n']).to_owned()
    } else {
        md.to_owned()
    }
}

async fn plugin_rpc(
    plugin_id: String,
    method: String,
    params: Option<Value>,
) -> Result<Value, String> {
    call_plugin(&plugin_id, &method, params).await
}

/// The one place a contribution (command, action, panel render/submit/item) is invoked: a method
/// this device's client half registered with `ctx.rpc.handle` runs in its sandbox; anything else
/// goes to the host's `plugins.rpc.call` (ui-next `client-runtime/route.ts`).
pub(crate) async fn call_plugin(
    plugin_id: &str,
    method: &str,
    params: Option<Value>,
) -> Result<Value, String> {
    use crate::plugins::runtime;
    if runtime::handles(plugin_id, method) {
        let params = params.unwrap_or_else(|| serde_json::json!({}));
        return runtime::invoke(plugin_id, method, params)
            .await
            .map_err(|e| e.message);
    }
    let c = state::get().conn.client().ok_or("Host is not connected.")?;
    let v = val(c.plugins_rpc_call(plugin_id, method, params).await)?;
    Ok(v["result"].clone())
}

#[component]
fn PluginPanel(
    plugin_id: String,
    id: String,
    title: String,
    wide: Signal<bool>,
    wants_wide: Callback<bool>,
) -> impl IntoView {
    let name = StoredValue::new(title.clone());
    let busy = RwSignal::new(false);
    let content = RwSignal::new(None::<Value>);
    let meters = RwSignal::new(HashMap::<String, Vec<Meter>>::new());
    let error = RwSignal::new(None::<String>);
    let ids = StoredValue::new((plugin_id, id));
    let load = move || {
        error.set(None);
        busy.set(true);
        let (p, i) = ids.get_value();
        spawn_local(async move {
            let r = plugin_rpc(p, format!("panel.{i}.render"), None).await;
            if busy.try_set(false).is_some() {
                return; // the tab closed meanwhile
            }
            match r {
                Ok(mut v) if matches!(v["kind"].as_str(), Some("markdown" | "list" | "form")) => {
                    let _ = meters.try_set(take_meters(&mut v));
                    // Bars move often. A list that is otherwise the same stays, with its focus and
                    // a button waiting for its second press.
                    if v["kind"] == "list"
                        && content.try_with_untracked(|c| c.as_ref() == Some(&v)) == Some(true)
                    {
                        return;
                    }
                    wants_wide.run(self::wants_wide(&v));
                    let _ = content.try_set(Some(v));
                }
                Ok(_) => {
                    let _ = error.try_set(Some(
                        "Plugin returned an unsupported panel response.".into(),
                    ));
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                }
            }
        });
    };
    load();
    // Kept here, so an item stays picked when the list is drawn again.
    let picked = RwSignal::new(None::<String>);
    // The item whose dialog is open. Also here, so it stays while the list is drawn again.
    let opened = RwSignal::new(None::<String>);
    // `ctx.ui.refreshPanel` arrives as a change to the plugin's contributions. A form is left alone:
    // reloading would drop what is being typed.
    if let Some(c) = state::get().conn.client() {
        let sub = c.subscribe(move |e| {
            if let frogg_client_core::Event::Session(f) = e {
                if f.kind != "plugins.changed" {
                    return;
                }
                let p = f.payload::<Value>().unwrap_or_default();
                let mine = p["reason"] == "contributions"
                    && ids.try_with_value(|i| p["pluginId"] == i.0.as_str()) == Some(true);
                let form =
                    content.try_with_untracked(|c| c.as_ref().is_some_and(|c| c["kind"] == "form"));
                if mine && form == Some(false) {
                    load();
                }
            }
        });
        let c = leptos::__reexports::send_wrapper::SendWrapper::new(c);
        on_cleanup(move || c.unsubscribe(sub));
    }
    view! {
        <section class="pl-panel" class:wide=wide aria-label=title.clone()>
            <div class="pl-panel-head">
                <span class="pl-panel-title pn-grow">{name.get_value()}</span>
                <button
                    class="icon-btn pl-refresh"
                    class:busy=busy
                    aria-label=move || t("plg.p.refresh")
                    title=move || t("plg.p.refresh")
                    disabled=busy
                    on:click=move |_| load()
                >
                    <Icon ico=Ico::RefreshCw size=13.0 class="faint" />
                </button>
            </div>
            {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            {move || {
                let Some(v) = content.get() else {
                    return error.with(Option::is_none).then(|| view! { <span class="faint">"Loading…"</span> }.into_any());
                };
                Some(match v["kind"].as_str().unwrap_or_default() {
                    "markdown" => {
                        let md = without_title(&s(&v, "markdown"), &name.get_value());
                        let link = ids.with_value(|(p, i)| pairing_link(p, i, &md));
                        let text = view! {
                            <frogg_render::Markdown text=md on_link=Callback::new(|u: String| crate::native::open_external(&u)) />
                        };
                        match link.filter(|_| crate::native::worker::worker().is_some()) {
                            // One button does it all here, so the steps wait out of the way.
                            Some(link) => view! {
                                <InstallWorker link />
                                <details class="pl-worker-hand">
                                    <summary>{move || t("plg.worker.by_hand")}</summary>
                                    {text}
                                </details>
                            }.into_any(),
                            None => text.into_any(),
                        }
                    }
                    "list" => {
                        let items = v["items"].as_array().cloned().unwrap_or_default();
                        if items.is_empty() {
                            let empty = v["emptyText"].as_str().unwrap_or("No items.").to_owned();
                            view! { <span class="faint">{empty}</span> }.into_any()
                        } else if has_details(&v) {
                            view! { <SplitList plugin_id=ids.get_value().0 items meters picked reload=Callback::new(move |_| load()) /> }.into_any()
                        } else {
                            items
                                .into_iter()
                                .map(|item| view! { <PanelItem plugin_id=ids.get_value().0 item=item meters opened reload=Callback::new(move |_| load()) /> })
                                .collect_view()
                                .into_any()
                        }
                    }
                    _ => {
                        let fields = v["fields"].as_array().cloned().unwrap_or_default();
                        let label = v["submitLabel"].as_str().unwrap_or("Save").to_owned();
                        let (p, i) = ids.get_value();
                        view! {
                            <PluginForm
                                fields=fields
                                initial=v["values"].clone()
                                label=label
                                submit=Callback::new(move |values: Value| {
                                    let (p, i) = (p.clone(), i.clone());
                                    Box::pin(async move {
                                        plugin_rpc(p, format!("panel.{i}.submit"), Some(serde_json::json!({ "values": values }))).await.map(|_| ())
                                    }) as SubmitFuture
                                })
                            />
                        }
                        .into_any()
                    }
                })
            }}
            <ItemDialog plugin_id=ids.get_value().0 content meters opened reload=Callback::new(move |_| load()) />
        </section>
    }
}

pub(crate) fn http_url(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// A small labelled bar in a list item.
#[derive(Debug, Clone, PartialEq)]
struct Meter {
    label: String,
    percent: f64,
    text: String,
    detail: Option<String>,
    tone: &'static str,
    /// Over time, oldest first. With these it is a line on a row of its own, not a bar.
    values: Vec<f64>,
    /// When the first value begins and how long each lasts, in ms.
    times: Option<(f64, f64)>,
    /// On a row of its own.
    wide: bool,
    /// Goes on without saying how far it is: the bar moves instead of filling up.
    busy: bool,
}

/// Where a meter goes, from top to bottom.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Full,
    Shared,
    Line,
}

impl Meter {
    fn row(&self) -> Row {
        match (self.values.len() > 1, self.wide) {
            (true, _) => Row::Line,
            (_, true) => Row::Full,
            _ => Row::Shared,
        }
    }
}

/// The most points a line can have.
const MAX_POINTS: usize = 200;

/// The line through `values` in a box of 100 by 100, from 0 at its foot to the highest value. Less
/// than 1 counts as 1, so that a line of nothing lies on the foot.
fn line(values: &[f64]) -> String {
    let top = values.iter().copied().fold(1.0, f64::max);
    let step = 100.0 / (values.len().max(2) - 1) as f64;
    let at =
        |(i, v): (usize, &f64)| format!("{:.2},{:.2}", i as f64 * step, 100.0 - 100.0 * v / top);
    values
        .iter()
        .enumerate()
        .map(at)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The value nearest to `at`, a part of the line's width from 0 to 1.
fn nearest(at: f64, len: usize) -> usize {
    (at.clamp(0.0, 1.0) * len.saturating_sub(1) as f64).round() as usize
}

/// Takes the bars out of a list, by item, so they can move without drawing the list again.
fn take_meters(v: &mut Value) -> HashMap<String, Vec<Meter>> {
    let mut out = HashMap::new();
    for item in v["items"].as_array_mut().into_iter().flatten() {
        let Some(Value::Array(all)) = item.as_object_mut().and_then(|i| i.remove("meters")) else {
            continue;
        };
        let read = |m: &Value| {
            let values: Vec<f64> = m["values"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| v.as_f64().unwrap_or(0.0).max(0.0))
                .take(MAX_POINTS)
                .collect();
            let percent = match m["percent"].as_f64() {
                Some(p) => p.clamp(0.0, 100.0),
                None if values.len() > 1 => 0.0,
                None => return None,
            };
            Some(Meter {
                label: m["label"].as_str().filter(|l| !l.is_empty())?.to_owned(),
                percent,
                text: match m["text"].as_str() {
                    Some(t) => t.to_owned(),
                    None => format!("{percent:.0}%"),
                },
                detail: m["detail"].as_str().map(str::to_owned),
                tone: match m["tone"].as_str() {
                    Some("good") => "good",
                    Some("warn") => "warn",
                    Some("bad") => "bad",
                    Some("neutral") => "neutral",
                    _ => "info",
                },
                values,
                times: m["start"]
                    .as_f64()
                    .zip(m["step"].as_f64().filter(|s| *s > 0.0)),
                wide: m["wide"] == true,
                busy: m["busy"] == true,
            })
        };
        out.insert(s(item, "id"), all.iter().filter_map(read).take(6).collect());
    }
    out
}

#[component]
fn ItemMeters(
    id: StoredValue<String>,
    all: RwSignal<HashMap<String, Vec<Meter>>>,
) -> impl IntoView {
    let mine = Memo::new(move |_| {
        all.with(|a| id.with_value(|i| a.get(i).cloned()))
            .unwrap_or_default()
    });
    let labels = move |row: Row| {
        let all = mine.get().into_iter();
        let some = all.filter(|m| m.row() == row);
        some.map(|m| m.label).collect::<Vec<_>>()
    };
    let bar = move |label: String| {
        let name = label.clone();
        let m = Memo::new(move |_| mine.with(|a| a.iter().find(|m| m.label == label).cloned()));
        let get = move |f: fn(Meter) -> String| move || m.get().map(f).unwrap_or_default();
        if m.with_untracked(|m| m.as_ref().is_some_and(|m| m.values.len() > 1)) {
            // The part of the width that is pointed at, so it stays put when the values move on.
            let at = RwSignal::new(None::<f64>);
            let point = move |ev: web_sys::PointerEvent| {
                let Some(el) = ev
                    .current_target()
                    .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                else {
                    return;
                };
                let r = el.get_bounding_client_rect();
                if r.width() > 0.0 {
                    at.set(Some((ev.client_x() as f64 - r.left()) / r.width()));
                }
            };
            let picked = Memo::new(move |_| {
                let (at, m) = (at.get()?, m.get()?);
                let i = nearest(at, m.values.len());
                let v = *m.values.get(i)?;
                let text = match m.times {
                    Some((start, step)) => {
                        let from = start + i as f64 * step;
                        let when = crate::views::chat::sender::span_text(from, from + step);
                        format!("{when} · {v}")
                    }
                    None => v.to_string(),
                };
                let top = m.values.iter().copied().fold(1.0, f64::max);
                let x = 100.0 * i as f64 / (m.values.len().max(2) - 1) as f64;
                Some((x, 100.0 - 100.0 * v / top, text))
            });
            return view! {
                <div
                    class="pn-meter pn-meter-wide"
                    data-tone=move || m.get().map(|m| m.tone)
                    on:pointerdown=point
                    on:pointermove=point
                    on:pointerleave=move |_| at.set(None)
                    on:pointercancel=move |_| at.set(None)
                >
                    <span class="pn-meter-label" title=move || m.get().and_then(|m| m.detail)>{name.clone()}</span>
                    <span class="pn-meter-text t-mono">
                        {move || picked.get().map_or_else(get(|m| m.text), |p| p.2)}
                    </span>
                    <div class="pn-meter-plot">
                    <svg
                        class="pn-meter-line"
                        role="img"
                        aria-label=move || format!("{name}: {}", get(|m| m.text)())
                        viewBox="0 0 100 100"
                        preserveAspectRatio="none"
                    >
                        <polygon points=get(|m| format!("0,100 {} 100,100", line(&m.values))) />
                        <polyline points=get(|m| line(&m.values)) />
                    </svg>
                    {move || picked.get().map(|(x, y, _)| view! {
                        <i class="pn-meter-guide" style:left=format!("{x}%")></i>
                        <i class="pn-meter-dot" style:left=format!("{x}%") style:top=format!("{y}%")></i>
                    })}
                    </div>
                </div>
            }
            .into_any();
        }
        view! {
            <div
                class="pn-meter"
                class:pn-meter-full=move || m.get().is_some_and(|m| m.wide)
                class:pn-meter-busy=move || m.get().is_some_and(|m| m.busy)
                data-tone=move || m.get().map(|m| m.tone)
                title=move || m.get().and_then(|m| m.detail)
            >
                <span class="pn-meter-label">{name.clone()}</span>
                <span class="pn-meter-text t-mono">{get(|m| m.text)}</span>
                <span
                    class="pn-meter-bar"
                    role="meter"
                    aria-label=name
                    aria-valuemin="0"
                    aria-valuemax="100"
                    aria-valuenow=move || m.get().filter(|m| !m.busy).map(|m| format!("{:.0}", m.percent))
                    aria-valuetext=get(|m| m.text)
                >
                    <i style:width=get(|m| if m.busy { "30%".into() } else { format!("{}%", m.percent) })></i>
                </span>
            </div>
        }
        .into_any()
    };
    view! {
        <Show when=move || mine.with(|m| !m.is_empty())>
            <For each=move || labels(Row::Full) key=String::clone children=bar />
            <div class="pn-meters">
                <For each=move || labels(Row::Shared) key=String::clone children=bar />
            </div>
            <For each=move || labels(Row::Line) key=String::clone children=bar />
        </Show>
    }
}

/// A list whose items have details: rows to pick from, and the picked one beside them. Where there
/// is no room for both, picking an item swaps the list for it.
#[component]
fn SplitList(
    plugin_id: String,
    items: Vec<Value>,
    meters: RwSignal<HashMap<String, Vec<Meter>>>,
    picked: RwSignal<Option<String>>,
    reload: Callback<()>,
) -> impl IntoView {
    let first = items.first().map(|i| s(i, "id")).unwrap_or_default();
    let ids: Vec<String> = items.iter().map(|i| s(i, "id")).collect();
    // The first one until a person picks, or when the picked one is gone.
    let shown = Memo::new(move |_| {
        picked
            .get()
            .filter(|p| ids.contains(p))
            .unwrap_or_else(|| first.clone())
    });
    let rows = items
        .iter()
        .map(|item| {
            let id = StoredValue::new(s(item, "id"));
            let on = Memo::new(move |_| shown.with(|p| id.with_value(|i| i == p)));
            let attention = item["tone"] == "warn";
            view! {
                <button
                    type="button"
                    class="pn-plugin-item pl-split-row"
                    class:on=on
                    class:attention=attention
                    aria-current=move || on.get().then_some("true")
                    on:click=move |_| picked.set(Some(id.get_value()))
                >
                    {attention.then(|| view! { <Icon ico=Ico::AlertTriangle size=14.0 class="amber" /> })}
                    <ItemText item=item.clone() />
                    <ItemBadge item=item.clone() />
                </button>
            }
        })
        .collect_view();
    let items = StoredValue::new(items);
    view! {
        <div class="pl-split" class:picked=move || picked.with(Option::is_some)>
            <div class="pl-split-list">{rows}</div>
            {move || {
                let item = items.with_value(|v| shown.with(|p| v.iter().find(|i| s(i, "id") == *p).cloned()))?;
                let error = RwSignal::new(None::<String>);
                let title = s(&item, "title");
                let label = title.clone();
                let id = StoredValue::new(s(&item, "id"));
                Some(view! {
                    <div class="pl-split-detail" role="region" aria-label=label>
                        <button type="button" class="pl-split-back" on:click=move |_| picked.set(None)>
                            <Icon ico=Ico::ArrowLeft size=14.0 />
                            <span>{move || t("plg.p.all")}</span>
                        </button>
                        <div class="pl-split-head">
                            <span class="pl-panel-title pn-grow">{title}</span>
                            <ItemBadge item=item.clone() />
                        </div>
                        {item["detail"].as_str().map(|md| view! {
                            <frogg_render::Markdown
                                text=md.to_owned()
                                on_link=Callback::new(|u: String| crate::native::open_external(&u))
                            />
                        })}
                        <ItemMeters id all=meters />
                        <div class="pl-split-actions">
                            <ItemButtons plugin_id=plugin_id.clone() item=item.clone() reload error />
                        </div>
                        {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
                    </div>
                })
            }}
        </div>
    }
}

#[component]
fn PanelItem(
    plugin_id: String,
    item: Value,
    meters: RwSignal<HashMap<String, Vec<Meter>>>,
    opened: RwSignal<Option<String>>,
    reload: Callback<()>,
) -> impl IntoView {
    let id = StoredValue::new(s(&item, "id"));
    let error = RwSignal::new(None::<String>);
    let opens = item["dialog"].is_object();
    // Anywhere on the row but its buttons. The title is a button too, for the keyboard.
    let open = move |ev: web_sys::MouseEvent| {
        let on_button = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            .and_then(|t| t.closest("button").ok().flatten())
            .is_some_and(|b| !b.class_list().contains("pn-plugin-item-open"));
        if opens && !on_button {
            opened.set(Some(id.get_value()));
        }
    };
    view! {
        <div class="pn-plugin-item" class:opens=opens on:click=open>
            {if opens {
                view! {
                    <button type="button" class="pn-plugin-item-open" aria-haspopup="dialog">
                        <ItemText item=item.clone() />
                    </button>
                }.into_any()
            } else {
                view! { <ItemText item=item.clone() /> }.into_any()
            }}
            <ItemBadge item=item.clone() />
            <ItemButtons plugin_id item reload error />
            <ItemMeters id all=meters />
            {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        </div>
    }
}

/// What a click on an item with a `dialog` opens: its bars, more about it, its settings and buttons.
#[component]
fn ItemDialog(
    plugin_id: String,
    content: RwSignal<Option<Value>>,
    meters: RwSignal<HashMap<String, Vec<Meter>>>,
    opened: RwSignal<Option<String>>,
    reload: Callback<()>,
) -> impl IntoView {
    let plugin = StoredValue::new(plugin_id);
    let found = Memo::new(move |_| {
        let id = opened.get()?;
        content.with(|c| {
            let items = c.as_ref()?["items"].as_array()?;
            let item = items.iter().find(|i| s(i, "id") == id)?;
            item["dialog"].is_object().then(|| item.clone())
        })
    });
    // The last one stays while the dialog closes.
    let item = Memo::new(move |last: Option<&Value>| {
        found.get().or_else(|| last.cloned()).unwrap_or(Value::Null)
    });
    let open = Memo::new(move |_| found.with(Option::is_some));
    let close = Callback::new(move |()| opened.set(None));
    let error = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        opened.track();
        error.set(None);
    });
    let id = Memo::new(move |_| item.with(|i| s(i, "id")));
    let text = Memo::new(move |_| item.with(|i| s(&i["dialog"], "markdown")));
    // Not its values: after saving, the form stays and says so.
    let fields = Memo::new(move |_| {
        let of = item.with(|i| i["dialog"]["fields"].as_array().cloned());
        (id.get(), of.unwrap_or_default())
    });
    let rows = Memo::new(move |_| item.with(|i| i["dialog"]["rows"].as_array().cloned()));
    let about_rows = Memo::new(move |_| {
        item.with(|i| (s(&i["dialog"], "rowsTitle"), s(&i["dialog"], "rowsEmpty")))
    });
    // Each by all it shows, so the others stay, with a button waiting for its second press.
    let each = move || rows.get().unwrap_or_default();
    let buttons = Memo::new(move |_| {
        item.with(|i| {
            let of = |v: &Value| v["actions"].as_array().cloned().unwrap_or_default();
            let all = [of(&i["dialog"]), of(i)].concat();
            serde_json::json!({ "actions": all, "action": i["action"], "url": i["url"] })
        })
    });
    let form = move || {
        let (_, fields) = fields.get();
        if fields.is_empty() {
            return None;
        }
        let d = item.with_untracked(|i| i["dialog"].clone());
        let label = d["submitLabel"].as_str().unwrap_or("Save").to_owned();
        let initial = d["values"].clone();
        let submit = Callback::new(move |values: Value| {
            let mut params = d["params"].as_object().cloned().unwrap_or_default();
            params.insert("values".into(), values);
            let method = s(&d, "method");
            Box::pin(async move {
                plugin_rpc(plugin.get_value(), method, Some(Value::Object(params))).await?;
                reload.run(());
                Ok(())
            }) as SubmitFuture
        });
        Some(view! { <PluginForm fields initial label submit /> })
    };
    view! {
        <Sheet open=open on_close=close width=560.0>
            <div class="pl-item-dialog">
                <div class="pl-item-dialog-head">
                    <span class="t-display sheet-title pn-grow">{move || item.with(|i| s(i, "title"))}</span>
                    {move || view! { <ItemBadge item=item.get() /> }}
                    <button class="icon-btn" aria-label="Close" on:click=move |_| close.run(())>
                        <Icon ico=Ico::X size=16.0 />
                    </button>
                </div>
                {move || view! { <ItemMeters id=StoredValue::new(id.get()) all=meters /> }}
                <Show when=move || rows.with(Option::is_some)>
                    <section class="pl-dialog-rows">
                        <span class="pl-panel-title">{move || about_rows.get().0}</span>
                        <Show
                            when=move || rows.with(|r| r.as_ref().is_some_and(|r| !r.is_empty()))
                            fallback=move || view! { <span class="faint pn-small">{about_rows.get().1}</span> }
                        >
                            <div class="pl-dialog-list">
                                <For each=each key=|r| r.to_string() let:row>
                                    <DialogRow plugin_id=plugin.get_value() row reload error />
                                </For>
                            </div>
                        </Show>
                    </section>
                </Show>
                {move || (!text.with(String::is_empty)).then(|| view! {
                    <div class="pl-dialog-about">
                        <frogg_render::Markdown
                            text=text.get()
                            on_link=Callback::new(|u: String| crate::native::open_external(&u))
                        />
                    </div>
                })}
                {form}
                <div class="pl-split-actions">
                    {move || view! { <ItemButtons plugin_id=plugin.get_value() item=buttons.get() reload error /> }}
                </div>
                {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            </div>
        </Sheet>
    }
}

/// A job or the like in a dialog: what, when, for how long and how it went.
#[component]
fn DialogRow(
    plugin_id: String,
    row: Value,
    reload: Callback<()>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let when = row["start"].as_f64().map(|start| {
        let at = crate::views::chat::sender::moment_text(start);
        match row["end"].as_f64() {
            Some(end) => format!("{at} · {}", took(end - start)),
            None => at,
        }
    });
    view! {
        <div class="pl-dialog-row">
            <ItemText item=row.clone() />
            {when.map(|w| view! { <span class="t-mono pn-small faint pl-dialog-when">{w}</span> })}
            <ItemBadge item=row.clone() />
            <ItemButtons plugin_id item=row reload error />
        </div>
    }
}

/// "4 s", "3 min 20 s" or "1 h 5 min".
fn took(ms: f64) -> String {
    let s = (ms / 1000.0).round().max(0.0) as u64;
    match (s / 3600, s / 60 % 60, s % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, 0) => format!("{m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, 0, _) => format!("{h} h"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

#[component]
fn ItemText(item: Value) -> impl IntoView {
    view! {
        <span class="pn-plugin-item-text">
            <span>{s(&item, "title")}</span>
            {item["subtitle"].as_str().map(|t| view! { <span class="t-mono pn-small faint">{t.to_owned()}</span> })}
        </span>
    }
}

#[component]
fn ItemBadge(item: Value) -> impl IntoView {
    item["badge"].as_str().map(|b| {
        view! {
            <span class=format!("pn-pill t-mono {}", badge_class(item["tone"].as_str()))>{b.to_owned()}</span>
        }
    })
}

/// A list item's labelled buttons, or a single Open for its action or link.
#[component]
fn ItemButtons(
    plugin_id: String,
    item: Value,
    reload: Callback<()>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    let action = item["action"].clone();
    let url = item["url"]
        .as_str()
        .filter(|u| http_url(u))
        .map(str::to_owned);
    let buttons: Vec<Value> = item["actions"].as_array().cloned().unwrap_or_default();
    if !buttons.is_empty() {
        return buttons
            .into_iter()
            .map(|button| view! { <PanelButton plugin_id=plugin_id.clone() button reload error /> })
            .collect_view()
            .into_any();
    }
    if action.is_null() && url.is_none() {
        return ().into_any();
    }
    let run = move |()| {
        if busy.get_untracked() {
            return;
        }
        if action.is_null() {
            if let Some(u) = &url {
                crate::native::open_external(u);
            }
            return;
        }
        busy.set(true);
        error.set(None);
        let (p, a) = (plugin_id.clone(), action.clone());
        spawn_local(async move {
            let r = plugin_rpc(
                p,
                s(&a, "method"),
                (!a["params"].is_null()).then(|| a["params"].clone()),
            )
            .await;
            let _ = busy.try_set(false);
            match r {
                Ok(_) => reload.run(()),
                Err(e) => {
                    let _ = error.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <Button
            label=Signal::derive(move || if busy.get() { "Opening…".to_owned() } else { "Open".to_owned() })
            disabled=busy
            on_press=Callback::new(run)
        />
    }
    .into_any()
}

/// A list item's labelled button. One with `confirm` asks in place and runs on the second press.
#[component]
fn PanelButton(
    plugin_id: String,
    button: Value,
    reload: Callback<()>,
    error: RwSignal<Option<String>>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    let armed = RwSignal::new(false);
    let label = s(&button, "label");
    let confirm = button["confirm"].as_str().map(str::to_owned);
    let asks = confirm.is_some();
    let shown = move || match &confirm {
        Some(c) if armed.get() => c.clone(),
        _ => label.clone(),
    };
    let run = move |()| {
        if busy.get_untracked() {
            return;
        }
        if asks && !armed.get_untracked() {
            armed.set(true);
            return;
        }
        busy.set(true);
        error.set(None);
        let (p, b) = (plugin_id.clone(), button.clone());
        spawn_local(async move {
            let params = (!b["params"].is_null()).then(|| b["params"].clone());
            let r = plugin_rpc(p, s(&b, "method"), params).await;
            let _ = busy.try_set(false);
            let _ = armed.try_set(false);
            match r {
                Ok(_) => reload.run(()),
                Err(e) => {
                    let _ = error.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <Button
            label=Signal::derive(shown)
            kind=if asks { ButtonKind::Danger } else { ButtonKind::Ghost }
            busy=busy
            on_press=Callback::new(run)
        />
    }
}

/// The colour a plugin asked for on a list item's badge; unknown ones keep the plain look.
fn badge_class(tone: Option<&str>) -> &'static str {
    match tone {
        Some("good") => "pn-pill-mint",
        Some("info") => "pn-pill-info",
        Some("warn") => "pn-pill-warn",
        Some("bad") => "pn-pill-bad",
        Some("neutral") => "pn-pill-neutral",
        _ => "",
    }
}

type SubmitFuture = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>>>>;

/// A plugin-declared form: text, secret, number, boolean and select fields, required and number
/// checks, then submit (ui-next `tools/PluginForm.tsx`).
#[component]
fn PluginForm(
    fields: Vec<Value>,
    initial: Value,
    label: String,
    submit: Callback<Value, SubmitFuture>,
) -> impl IntoView {
    let values = RwSignal::new(
        fields
            .iter()
            .map(|f| {
                let k = s(f, "key");
                let v = if !initial[&k].is_null() {
                    initial[&k].clone()
                } else if !f["default"].is_null() {
                    f["default"].clone()
                } else if f["type"] == "boolean" {
                    Value::Bool(false)
                } else {
                    Value::String(String::new())
                };
                (k, v)
            })
            .collect::<serde_json::Map<String, Value>>(),
    );
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let saved = RwSignal::new(false);
    let rows = one_row_fields(&fields);
    let fields = StoredValue::new(fields);
    // A form the plugin fills in edits something that exists: there is nothing to save until it
    // changes. One without values asks for input, and can be sent as it is.
    let edits = initial.as_object().is_some_and(|o| !o.is_empty());
    let baseline = RwSignal::new(values.get_untracked());
    let clean = Memo::new(move |_| edits && baseline.with(|b| values.with(|v| v == b)));
    let mut group = String::new();
    let save = move |_| {
        if busy.get_untracked() {
            return;
        }
        let mut out = values.get_untracked();
        for f in fields.get_value() {
            let k = s(&f, "key");
            let v = out.get(&k).cloned().unwrap_or(Value::Null);
            let empty = v.is_null() || v == "";
            if f["required"].as_bool().unwrap_or(false) && empty {
                error.set(Some(format!("{} is required.", s(&f, "title"))));
                return;
            }
            if f["type"] == "number" && !empty {
                let n = v
                    .as_f64()
                    .or_else(|| v.as_str().and_then(|t| t.trim().parse::<f64>().ok()))
                    .filter(|n| n.is_finite());
                match n {
                    Some(n) => {
                        out.insert(k, serde_json::json!(n));
                    }
                    None => {
                        error.set(Some(format!("{} must be a number.", s(&f, "title"))));
                        return;
                    }
                }
            }
        }
        busy.set(true);
        error.set(None);
        saved.set(false);
        let sent = values.get_untracked();
        let fut = submit.run(Value::Object(out));
        spawn_local(async move {
            let r = fut.await;
            let _ = busy.try_set(false);
            match r {
                Ok(()) => {
                    let _ = baseline.try_set(sent);
                    let _ = saved.try_set(true);
                }
                Err(e) => {
                    let _ = error.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <div class="pn-plugin-form" class:rows=rows>
            {fields.get_value().into_iter().map(move |f| {
                let k = s(&f, "key");
                let title = format!("{}{}", s(&f, "title"), if f["required"].as_bool().unwrap_or(false) { " *" } else { "" });
                let ty = s(&f, "type");
                let set = {
                    let k = k.clone();
                    move |v: Value| {
                        values.update(|m| {
                            m.insert(k.clone(), v);
                        });
                        saved.set(false);
                    }
                };
                let get = {
                    let k = k.clone();
                    move || values.with(|m| m.get(&k).cloned().unwrap_or(Value::Null))
                };
                let control = match ty.as_str() {
                    "boolean" => {
                        let get2 = get.clone();
                        view! {
                            <button
                                class="pn-toggle"
                                class:on=move || get2() == Value::Bool(true)
                                role="switch"
                                aria-label=s(&f, "title")
                                on:click=move |_| set(Value::Bool(get() != Value::Bool(true)))
                            >
                                <span></span>
                            </button>
                        }
                        .into_any()
                    }
                    "select" => {
                        let options = f["options"]
                            .as_array()
                            .map(|o| o.iter().map(|x| SelectOption::new(s(x, "value"), s(x, "label"))).collect())
                            .unwrap_or_default();
                        view! {
                            <Select
                                options=options
                                value=Signal::derive(move || get().as_str().unwrap_or_default().to_owned())
                                on_change=Callback::new(move |v: String| set(Value::String(v)))
                            />
                        }
                        .into_any()
                    }
                    "number" if f["min"].is_number() && f["max"].is_number() => {
                        let (min, max) = (f["min"].as_f64().unwrap_or(0.0), f["max"].as_f64().unwrap_or(100.0));
                        let unit = s(&f, "unit");
                        let now = Signal::derive(move || {
                            let v = get();
                            v.as_f64().or_else(|| v.as_str()?.parse().ok()).unwrap_or(min)
                        });
                        let said = move || format!("{}{unit}", now.get());
                        view! {
                            <span class="pn-range">
                                <input
                                    type="range"
                                    aria-label=s(&f, "title")
                                    aria-valuetext=said.clone()
                                    min=min
                                    max=max
                                    step=f["step"].as_f64().unwrap_or(1.0)
                                    style=move || {
                                        let part = (now.get() - min) / (max - min).max(f64::EPSILON);
                                        format!("--v:{}%", part.clamp(0.0, 1.0) * 100.0)
                                    }
                                    prop:value=move || now.get().to_string()
                                    on:input=move |e| {
                                        if let Ok(n) = event_target_value(&e).parse::<f64>() {
                                            // As the plugin gave it, so that going back is no change.
                                            set(if n.fract() == 0.0 { serde_json::json!(n as i64) } else { serde_json::json!(n) });
                                        }
                                    }
                                />
                                <span class="t-mono pn-range-value">{said}</span>
                            </span>
                        }
                        .into_any()
                    }
                    _ => view! {
                        <input
                            class="input"
                            aria-label=s(&f, "title")
                            type=if ty == "secret" { "password" } else { "text" }
                            inputmode=if ty == "number" { "decimal" } else { "text" }
                            autocapitalize="off"
                            prop:value=move || match get() {
                                Value::String(t) => t,
                                Value::Null => String::new(),
                                other => other.to_string(),
                            }
                            on:input=move |e| set(Value::String(event_target_value(&e)))
                        />
                    }
                    .into_any(),
                };
                let heading = Some(s(&f, "group")).filter(|g| !g.is_empty() && *g != group);
                group = s(&f, "group");
                view! {
                    {heading.map(|g| view! { <span class="t-label pn-plugin-group">{g}</span> })}
                    <label class="pn-plugin-field">
                        <span class="pn-plugin-label">
                            <span>{title}</span>
                            {f["description"].as_str().map(|d| view! { <span class="pn-small faint">{d.to_owned()}</span> })}
                        </span>
                        <span class="pn-plugin-control">{control}</span>
                    </label>
                }
            }).collect_view()}
            <div class="pn-plugin-save">
                {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono" role="alert">{e}</span> })}
                {move || saved.get().then(|| view! { <span class="mint pn-small" role="status">{t("plg.p.saved")}</span> })}
                <Button
                    kind=ButtonKind::Primary
                    label=label
                    busy=busy
                    disabled=clean
                    on_press=Callback::new(save)
                />
            </div>
        </div>
    }
}

/// Whether every field is short enough for its label and control to share a row.
fn one_row_fields(fields: &[Value]) -> bool {
    !fields.is_empty()
        && fields
            .iter()
            .all(|f| matches!(f["type"].as_str(), Some("select" | "boolean" | "number")))
}

/// Why a listed plugin has no version this host can load.
pub(crate) fn incompatible(p: &Value) -> String {
    let api = p["versions"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(|x| x["apiVersion"].as_f64())
                .fold(0.0f64, f64::max)
        })
        .unwrap_or(0.0);
    if api > 0.0 {
        format!("needs a newer host (plugin API v{api})")
    } else {
        "no compatible version".into()
    }
}

#[component]
pub(crate) fn Sources(l: Lists, ask: RwSignal<Option<Ask>>) -> impl IntoView {
    let url = RwSignal::new(String::new());
    let key = RwSignal::new(String::new());
    let add = Callback::new(move |_| {
        let (u, k) = (
            url.get_untracked().trim().to_owned(),
            key.get_untracked().trim().to_owned(),
        );
        if u.is_empty() {
            return;
        }
        let Some(c) = state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            match val(c
                .plugins_repos_add(&u, (!k.is_empty()).then_some(k.as_str()), None)
                .await)
            {
                Ok(_) => {
                    url.set(String::new());
                    key.set(String::new());
                    l.load_repos();
                }
                Err(e) => l.error.set(Some(e)),
            }
        });
    });
    view! {
        {move || match l.repos.get() {
            None => view! { <span class="t-label">"loading sources…"</span> }.into_any(),
            Some(list) => list
                .into_iter()
                .map(|r| {
                    let u = s(&r, "url");
                    let name = s(&r, "name");
                    let removable = r["removable"].as_bool().unwrap_or(false);
                    let meta = [
                        Some(s(&r, "tier")),
                        r["pluginCount"].as_f64().map(|n| format!("{n} plugins")),
                    ]
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>()
                    .join(" · ");
                    view! {
                        <div class="pn-ucard">
                            <div class="pn-ucard-head">
                                <div class="pn-ucard-titles">
                                    <span class="pn-ucard-name">{name.clone()}</span>
                                    <span class="t-mono pn-row-meta">{u.clone()}</span>
                                    <span class="t-mono pn-row-meta">{meta}</span>
                                </div>
                                {removable.then(|| {
                                    let u = u.clone();
                                    view! {
                                        <button class="icon-btn" aria-label=format!("Remove {name}") on:click=move |_| {
                                            let u = u.clone();
                                            ask.set(Some(Ask::new("Remove this source?", u.clone(), "Remove", move || {
                                                let u = u.clone();
                                                if let Some(c) = state::get().conn.client() {
                                                    spawn_local(async move {
                                                        if let Err(e) = val(c.plugins_repos_remove(&u).await) {
                                                            l.error.set(Some(e));
                                                        }
                                                        l.load_repos();
                                                    });
                                                }
                                            }).danger()))
                                        }>
                                            <Icon ico=Ico::X size=13.0 class="faint" />
                                        </button>
                                    }
                                })}
                            </div>
                            {r["error"].as_str().map(|e| view! { <span class="pn-error-inline t-mono">{e.to_owned()}</span> })}
                        </div>
                    }
                })
                .collect_view()
                .into_any(),
        }}
        <div class="pn-ucard">
            <span class="t-label">"Add a source"</span>
            <TextInput value=url placeholder="https://… plugin repository URL" mono=true on_enter=add />
            <TextInput value=key placeholder="Public key (optional)" mono=true on_enter=add />
            <div class="pn-sync">
                <Button kind=ButtonKind::Primary label="Add source" on_press=add />
            </div>
        </div>
    }
}

/// Plugin themes (`contributes.themes`, styles/THEMING.md): whenever the active host comes
/// online, and on every `plugins.changed`, the contributed themes are re-read and handed to the
/// theme store, which lists them in Settings → You. Hosts without plugins contribute none.
pub fn init_plugin_themes() {
    let app = state::get();
    // Changes come in bursts and replies can overtake each other: an older one must not bring back
    // what a newer one took away.
    let asked = StoredValue::new(0u64);
    let applied = StoredValue::new(0u64);
    let reload = move || {
        let Some(c) = app.conn.client().filter(|c| c.is_connected()) else {
            return;
        };
        asked.update_value(|n| *n += 1);
        let turn = asked.get_value();
        spawn_local(async move {
            let Ok(v) = state::config::ns(
                &c,
                "plugins.get_contributions.request",
                serde_json::json!({}),
            )
            .await
            else {
                return;
            };
            if turn < applied.get_value() {
                return;
            }
            applied.set_value(turn);
            app.theme
                .set_contributed(&contributed_themes(&v), &contributed_layouts(&v));
            crate::state::plugin_contrib::sync_notices(&v);
            crate::state::plugin_contrib::set_host(crate::state::plugin_contrib::parse(&v));
        });
    };
    Effect::new(
        move |prev: Option<Option<frogg_client_core::DaemonClient>>| {
            let online = state::config::feature("plugins") == Some(true);
            let client = app.conn.client().filter(|_| online);
            let had = prev.flatten();
            match client.as_ref() {
                Some(c) => {
                    if !had.as_ref().is_some_and(|p| p.same_as(c)) {
                        c.subscribe(move |e| {
                            if let frogg_client_core::Event::Session(f) = e {
                                if f.kind == "plugins.changed" {
                                    reload();
                                } else if f.kind == "plugins.notify" {
                                    crate::state::plugin_contrib::notify(
                                        &f.payload().unwrap_or_default(),
                                    );
                                }
                            }
                        });
                    }
                    reload();
                }
                None if had.is_some() => {
                    app.theme.set_contributed(&[], &[]);
                    crate::state::plugin_contrib::sync_notices(&Value::Null);
                    crate::state::plugin_contrib::set_host(Default::default());
                }
                None => {}
            }
            client
        },
    );
}

/// `(pluginId, spec)` for every theme in a `plugins.get_contributions` payload.
pub fn contributed_themes(v: &Value) -> Vec<(String, crate::theme::ThemeSpec)> {
    contributed(v, "themes")
}

/// `(pluginId, spec)` for every layout in it.
pub fn contributed_layouts(v: &Value) -> Vec<(String, crate::theme::LayoutSpec)> {
    contributed(v, "layouts")
}

fn contributed<T: serde::de::DeserializeOwned>(v: &Value, kind: &str) -> Vec<(String, T)> {
    v["contributions"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| {
            let owner = c["pluginId"].as_str().unwrap_or_default().to_owned();
            c[kind]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |t| {
                    serde_json::from_value::<T>(t.clone())
                        .ok()
                        .map(|s| (owner.clone(), s))
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_card_is_left_beside_a_hole() {
        let spans = |w: &[bool]| row_spans(w);
        assert_eq!(spans(&[]), Vec::<bool>::new());
        assert_eq!(spans(&[false]), [true]);
        assert_eq!(spans(&[false, false]), [false, false]);
        // Two texts, a wide form, a list.
        assert_eq!(
            spans(&[false, false, true, false]),
            [false, false, true, true]
        );
        assert_eq!(
            spans(&[false, true, false, false]),
            [true, true, false, false]
        );
    }

    #[test]
    fn meters_leave_the_list() {
        let mut v = json!({"kind": "list", "items": [
            {"id": "a", "title": "A", "meters": [
                {"label": "CPU", "percent": 140, "tone": "new"},
                {"label": "RAM", "percent": 50, "text": "1 of 2", "tone": "warn"},
                {"label": "", "percent": 1}, {"label": "x"}]},
            {"id": "b", "title": "B"}]});
        let all = take_meters(&mut v);
        assert_eq!(v["items"][0], json!({"id": "a", "title": "A"}));
        assert_eq!(all.len(), 1);
        let a = &all["a"];
        assert_eq!(a.len(), 2);
        assert_eq!(
            (a[0].percent, &*a[0].text, a[0].tone),
            (100.0, "100%", "info")
        );
        assert_eq!((&*a[1].text, a[1].tone), ("1 of 2", "warn"));
        assert!(take_meters(&mut json!({"kind": "markdown"})).is_empty());
    }

    #[test]
    fn a_meter_with_values_is_a_line() {
        let mut v = json!({"kind": "list", "items": [{"id": "a", "meters": [
            {"label": "Jobs", "values": [0, 4, -1, "x"], "text": "4"},
            {"label": "Short", "values": [1]}]}]});
        let all = take_meters(&mut v);
        assert_eq!(all["a"].len(), 1);
        assert_eq!(all["a"][0].values, [0.0, 4.0, 0.0, 0.0]);
        assert_eq!(all["a"][0].times, None);
        let mut v = json!({"items": [{"id": "a", "meters": [
            {"label": "Jobs", "values": [0, 4], "start": 1000, "step": 500}]}]});
        assert_eq!(take_meters(&mut v)["a"][0].times, Some((1000.0, 500.0)));
        let mut v = json!({"items": [{"id": "a", "meters": [
            {"label": "Update", "percent": 0, "wide": true, "busy": true}, {"label": "CPU", "percent": 1}]}]});
        let all = take_meters(&mut v);
        assert!(all["a"][0].busy && !all["a"][1].busy);
        assert_eq!(
            (all["a"][0].row(), all["a"][1].row()),
            (Row::Full, Row::Shared)
        );
        assert_eq!(
            [-1.0, 0.24, 0.26, 2.0].map(|at| nearest(at, 3)),
            [0, 0, 1, 2]
        );
        assert_eq!(
            line(&[0.0, 4.0, 2.0]),
            "0.00,100.00 50.00,0.00 100.00,50.00"
        );
        assert_eq!(line(&[0.0, 0.0]), "0.00,100.00 100.00,100.00");
    }

    #[test]
    fn durations_in_words() {
        let all = [4_400.0, 120_000.0, 200_000.0, 3_900_000.0, -1.0].map(took);
        assert_eq!(all, ["4 s", "2 min", "3 min 20 s", "1 h 5 min", "0 s"]);
    }

    #[test]
    fn wide_content() {
        let form = |n: usize| json!({"kind": "form", "fields": vec![json!({}); n]});
        assert!(!wants_wide(&form(3)) && wants_wide(&form(4)));
        let md = |t: &str| json!({"kind": "markdown", "markdown": t});
        assert!(!wants_wide(&md("short")) && wants_wide(&md(&"x".repeat(601))));
        assert!(wants_wide(&md("| a | b |")) && wants_wide(&md("```sh\nx\n```")));
        assert!(!wants_wide(&json!({"kind": "list", "items": []})));
    }

    #[test]
    fn repeated_heading_is_dropped() {
        let f = |md: &str| without_title(md, "Setup steps");
        assert_eq!(f("## Setup steps\n\nDo this"), "Do this");
        assert_eq!(f("\n# setup steps: #\nDo"), "Do");
        assert_eq!(f("# Setup steps"), "");
        assert_eq!(f("# Setup\nDo"), "# Setup\nDo");
        assert_eq!(f("Setup steps\nDo"), "Setup steps\nDo");
        assert_eq!(f("Intro\n# Setup steps"), "Intro\n# Setup steps");
        assert_eq!(f(""), "");
    }

    #[test]
    fn rows_only_for_short_fields() {
        let f = |t: &str| json!({"type": t});
        assert!(one_row_fields(&[f("select"), f("boolean"), f("number")]));
        assert!(!one_row_fields(&[f("select"), f("string")]));
        assert!(!one_row_fields(&[]));
    }
}
