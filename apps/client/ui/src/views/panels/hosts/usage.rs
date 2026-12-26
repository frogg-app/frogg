//! What is using the host (daemon-rs `hostsvc/usage`): load per agent, the daemon and the rest;
//! advisories with something to do about each; limits on what agents may take; and the toast
//! while the host stays short of CPU or memory (a spike is not worth one). Gated on
//! `server_info.features.hostUsage`.

use frogg_client_core::{DaemonClient, Event, SendMessageOptions};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Cut, Ico, Icon, Select, SelectOption};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::config::{self, fmt_bytes, ns, Rpc};
use crate::state::{AppState, Conn, Tool};
use crate::views::settings::kit::{ErrorLine, Row, Toggle};

pub const FEATURE: &str = "hostUsage";
const POLL_MS: u32 = 5000;
/// The host may be showing its own password dialog.
const APPLY_TIMEOUT_MS: u64 = 150_000;
const LIMITS_ID: &str = "host-limits";
const SECTION_ID: &str = "host-performance";
/// Device pref: no more "this host is short of" toasts.
const MUTE_PREF: &str = "hostPressureMuted";
/// Epoch ms of the last such toast, by host.
const TOLD_KEY: &str = "frogg.next.hostPressure";
const HOUR_MS: f64 = 3_600_000.0;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct UsageRow {
    kind: String,
    agent_id: Option<String>,
    title: Option<String>,
    provider: Option<String>,
    shared_with: Vec<String>,
    cpu_percent: Option<f64>,
    memory_bytes: Option<f64>,
    process_count: Option<f64>,
    compiler_count: Option<f64>,
    browser_count: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Act {
    kind: String,
    label: String,
    text: String,
    agent_id: String,
    fix: String,
    changes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Advisory {
    id: String,
    severity: String,
    title: String,
    detail: String,
    actions: Vec<Act>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
struct Usage {
    unavailable: Option<String>,
    rows: Vec<UsageRow>,
    advisories: Vec<Advisory>,
}

impl UsageRow {
    fn key(&self) -> String {
        self.agent_id.clone().unwrap_or_else(|| self.kind.clone())
    }

    fn name(&self) -> String {
        match self.kind.as_str() {
            "daemon" => "Frogg daemon".into(),
            "other" => "Other".into(),
            _ => self
                .title
                .clone()
                .unwrap_or_else(|| "Untitled session".into()),
        }
    }

    /// "claude · 12 compilers · 6 browsers · 31 processes"
    fn detail(&self) -> String {
        let count = |n: Option<f64>, one: &str, many: &str| {
            let n = n.filter(|n| *n > 0.0)?;
            Some(format!("{n} {}", if n == 1.0 { one } else { many }))
        };
        let what = match self.kind.as_str() {
            "daemon" => Some("with terminals and scripts".into()),
            "other" => Some("everything outside Frogg".into()),
            _ => self.provider.clone(),
        };
        let shared = (!self.shared_with.is_empty())
            .then(|| format!("shared with {}", self.shared_with.join(", ")));
        [
            what,
            count(self.compiler_count, "compiler", "compilers"),
            count(self.browser_count, "browser", "browsers"),
            count(self.process_count, "process", "processes"),
            shared,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

/// A figure, or a dash when the host could not tell.
fn percent(v: Option<f64>) -> String {
    match v {
        None => "—".into(),
        Some(p) if p > 0.0 && p < 1.0 => "<1%".into(),
        Some(p) => format!("{}%", p.round()),
    }
}

fn parse(data: &Value) -> Usage {
    data.get("usage")
        .and_then(|u| serde_json::from_value(u.clone()).ok())
        .unwrap_or_default()
}

/// The host's usage while a page shows it; its polling is what keeps the host sampling.
#[derive(Clone, Copy)]
pub struct Reading {
    rpc: Rpc,
    usage: Memo<Option<Usage>>,
}

/// None where the host does not offer it to this device.
pub fn reading() -> Option<Reading> {
    if config::feature_untracked(FEATURE) != Some(true) || !untrack(offered) {
        return None;
    }

    let app = crate::state::get();
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "daemon.host.get_usage.request", json!({})).await },
        // A reconnect may bring a daemon with or without it.
        Signal::derive(move || app.conn.active_link().conn == Conn::Online && offered()),
        Some(POLL_MS),
    );
    let usage = Memo::new(move |_| rpc.data.get().map(|d| parse(&d)));
    Some(Reading { rpc, usage })
}

/// Whether this device may ask: viewers see no processes.
fn offered() -> bool {
    config::feature(FEATURE) == Some(true) && config::caller_role().as_deref() != Some("viewer")
}

/// "Performance", or how many problems it has something to say about.
fn problems_label(problems: usize) -> String {
    match problems {
        0 => "Performance".into(),
        1 => "1 problem to look at".into(),
        n => format!("{n} problems to look at"),
    }
}

/// In the page's Load card: the way down to [`Performance`], which says when something is wrong.
#[component]
pub fn PerformanceLink(reading: Reading) -> impl IntoView {
    let problems = Memo::new(move |_| {
        reading.usage.with(|u| {
            u.iter()
                .flat_map(|u| &u.advisories)
                .filter(|a| a.severity != "info")
                .count()
        })
    });
    view! {
        <button class="hu-link" class:warn=move || { problems.get() > 0 } on:click=move |_| { show_section(); }>
            {move || problems_label(problems.get())}
            <Icon ico=Ico::ArrowDown size=12.0 />
        </button>
    }
}

fn show_section() -> bool {
    let section = document().get_element_by_id(SECTION_ID);
    if let Some(el) = &section {
        el.scroll_into_view();
    }
    section.is_some()
}

/// The host page's last section: advice, who uses the host and the limits. [`open`] and
/// `frogg://h/<serverId>/performance` lead straight to it.
#[component]
pub fn Performance(reading: Reading, owner: bool) -> impl IntoView {
    let Reading { rpc, usage } = reading;
    let wanted = crate::state::hostview::get().performance;
    // Once there is something to show: until then the page is too short to scroll that far.
    Effect::new(move |_| {
        let ready = usage.with(Option::is_some) || rpc.error.with(Option::is_some);
        if wanted.get() && ready {
            request_animation_frame(move || {
                if show_section() {
                    wanted.set(false);
                }
            });
        }
    });
    // Problems come before the load that shows them; hints after everything.
    view! {
        <section class="hu" id=SECTION_ID aria-labelledby="host-performance-t">
            <h2 class="hu-title" id="host-performance-t">"Performance"</h2>
            <AdviceList usage=usage hints=false owner=owner rpc=rpc />
            <div class="hu-cards">
                <Consumers rpc=rpc usage=usage />
                {owner.then(|| view! { <Limits /> })}
            </div>
            <AdviceList usage=usage hints=true owner=owner rpc=rpc />
        </section>
    }
}

/// The advisories that are hints (`info`), or those that are not. Keyed: a poll must not close a
/// change waiting for approval.
#[component]
fn AdviceList(usage: Memo<Option<Usage>>, hints: bool, owner: bool, rpc: Rpc) -> impl IntoView {
    let ids = Memo::new(move |_| {
        usage.with(|u| {
            u.iter()
                .flat_map(|u| &u.advisories)
                .filter(|a| (a.severity == "info") == hints)
                .map(|a| a.id.clone())
                .collect::<Vec<_>>()
        })
    });
    view! {
        <For each=move || ids.get() key=|id| id.clone() children=move |id| {
            let shown = Memo::new(move |prev: Option<&Advisory>| {
                usage
                    .with(|u| u.as_ref()?.advisories.iter().find(|a| a.id == id).cloned())
                    .or_else(|| prev.cloned())
                    .unwrap_or_default()
            });
            view! { <Advice advisory=shown owner=owner rpc=rpc /> }
        } />
    }
}

#[component]
fn Consumers(rpc: Rpc, usage: Memo<Option<Usage>>) -> impl IntoView {
    let keys = Memo::new(move |_| {
        usage.with(|u| {
            u.iter()
                .flat_map(|u| &u.rows)
                .map(UsageRow::key)
                .collect::<Vec<_>>()
        })
    });
    let unavailable = move || usage.with(|u| u.as_ref()?.unavailable.clone());
    view! {
        <Cut size=10.0 flip=true class="hd-card">
            <span class="hd-card-t">"What's using this host"</span>
            {move || unavailable().map(|why| view! { <span class="muted">{why}</span> })}
            {move || usage.with(Option::is_none).then(|| match rpc.error.get() {
                Some(e) => view! { <ErrorLine text=Some(e) /> }.into_any(),
                None => view! { <span class="muted">"Measuring…"</span> }.into_any(),
            })}
            <Show when=move || keys.with(|k| !k.is_empty())>
                <div class="hu-rows" role="table" aria-label="Load by agent">
                    <div class="hu-row hu-head t-label" role="row">
                        <span role="columnheader">"Agent"</span>
                        <span role="columnheader">"CPU"</span>
                        <span role="columnheader">"Memory"</span>
                    </div>
                    <For each=move || keys.get() key=|k| k.clone() children=move |key| {
                        let row = Memo::new(move |prev: Option<&UsageRow>| {
                            usage
                                .with(|u| u.as_ref()?.rows.iter().find(|r| r.key() == key).cloned())
                                .or_else(|| prev.cloned())
                                .unwrap_or_default()
                        });
                        view! { <Consumer row=row /> }
                    } />
                </div>
                <span class="faint hu-note">"CPU is a share of the whole host. Memory leaves out what programs share."</span>
            </Show>
        </Cut>
    }
}

#[component]
fn Consumer(row: Memo<UsageRow>) -> impl IntoView {
    let app = crate::state::get();
    let agent = row.with_untracked(|r| r.agent_id.clone());
    let level = move || match row.with(|r| r.cpu_percent) {
        Some(p) if p >= 50.0 => "crit",
        Some(p) if p >= 25.0 => "warn",
        _ => "ok",
    };
    let name = move || row.with(UsageRow::name);
    view! {
        <div class="hu-row" role="row">
            <span class="hu-who" role="cell">
                {match agent {
                    Some(id) => view! {
                        <button class="hu-name" title="Open session" on:click=move |_| {
                            app.ui.set_tool(Tool::Sessions);
                            app.ui.select(Some(id.clone()));
                        }>{name}</button>
                    }.into_any(),
                    None => view! { <span class="hu-name">{name}</span> }.into_any(),
                }}
                <span class="hu-sub faint">{move || row.with(UsageRow::detail)}</span>
            </span>
            <span class=move || format!("hu-cpu {}", level()) role="cell">
                <span class="hu-track"><span class="hu-fill" style=move || {
                    format!("transform:scaleX({})", row.with(|r| r.cpu_percent).unwrap_or(0.0).clamp(0.0, 100.0) / 100.0)
                }></span></span>
                <span class="t-mono hu-num">{move || percent(row.with(|r| r.cpu_percent))}</span>
            </span>
            <span class="t-mono hu-num" role="cell">
                {move || row.with(|r| r.memory_bytes).map(fmt_bytes).unwrap_or_else(|| "—".into())}
            </span>
        </div>
    }
}

#[component]
fn Advice(advisory: Memo<Advisory>, owner: bool, rpc: Rpc) -> impl IntoView {
    let actions = Memo::new(move |_| advisory.with(|a| a.actions.clone()));
    let flash = RwSignal::new(None::<Result<String, String>>);
    // The change waiting for approval: its fix and every line of it.
    let asking = RwSignal::new(None::<Act>);
    let busy = RwSignal::new(false);
    let tone = move || advisory.with(|a| a.severity.clone());
    let say = move |r: Result<String, String>| {
        flash.try_set(Some(r));
    };
    let apply = move |fix: String| {
        busy.set(true);
        flash.set(None);
        spawn_local(async move {
            let done = match config::need() {
                Ok(c) => {
                    config::call(
                        &c,
                        "daemon.host.apply_fix.request",
                        json!({ "fix": fix }),
                        "daemon.host.apply_fix.response",
                        Some(APPLY_TIMEOUT_MS),
                    )
                    .await
                }
                Err(e) => Err(e),
            };
            busy.try_set(false);
            asking.try_set(None);
            say(done.and_then(|p| applied(&p)));
            if rpc.data.try_get_untracked().is_some() {
                rpc.reload();
            }
        });
    };
    let press = move |a: Act| match a.kind.as_str() {
        "copy" => spawn_local(async move {
            let done = crate::native::clipboard_write(&a.text).await;
            say(done.map(|()| "Copied.".into()));
        }),
        "ask_agent" => spawn_local(async move {
            let done = match config::need() {
                Ok(c) => c
                    .send_message(
                        &a.agent_id,
                        &a.text,
                        SendMessageOptions {
                            // Into the turn that is running those browsers.
                            active_turn_behavior: Some("steer".into()),
                            ..Default::default()
                        },
                    )
                    .await
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            };
            say(done.map(|()| "Sent to the agent.".into()));
        }),
        "setting" => {
            if let Some(el) = document().get_element_by_id(LIMITS_ID) {
                el.scroll_into_view();
            }
        }
        "apply" => {
            flash.set(None);
            asking.set(Some(a));
        }
        "recheck" => {
            flash.set(None);
            rpc.reload();
        }
        _ => {}
    };
    view! {
        <div class=move || format!("hd-banner hu-advice {}", if tone() == "info" { "" } else { "warn" })
            class:crit=move || tone() == "critical" role="status">
            <span class="hu-ico">
                {move || if tone() == "info" {
                    view! { <Icon ico=Ico::Lightbulb size=18.0 class="cyan2" /> }
                } else {
                    view! { <Icon ico=Ico::AlertTriangle size=18.0 class="amber" /> }
                }}
            </span>
            <div class="hd-banner-text">
                <span class="hd-strong">{move || advisory.with(|a| a.title.clone())}</span>
                <span class="muted">{move || advisory.with(|a| a.detail.clone())}</span>
                {move || asking.get().map(|a| {
                    let fix = a.fix.clone();
                    view! {
                        <div class="hu-change m-enter">
                            <span class="t-label">"This changes the host"</span>
                            <pre class="t-mono">{a.changes.join("\n")}</pre>
                            <div class="set-acts">
                                <Button label="Cancel" disabled=busy on_press=Callback::new(move |_| asking.set(None)) />
                                <Button kind=ButtonKind::Primary label="Apply" busy=busy on_press=Callback::new(move |_| apply(fix.clone())) />
                            </div>
                        </div>
                    }
                })}
                {move || asking.with(Option::is_none).then(|| view! {
                    <div class="set-acts">
                        {actions.get().into_iter().filter(|a| can(a, owner)).map(|a| {
                            let label = a.label.clone();
                            view! { <Button label=label on_press=Callback::new(move |_| press(a.clone())) /> }
                        }).collect_view()}
                    </div>
                })}
                {move || flash.get().map(|r| match r {
                    Ok(m) => view! { <span class="faint">{m}</span> }.into_any(),
                    Err(e) => view! { <span class="hu-err">{e}</span> }.into_any(),
                })}
            </div>
        </div>
    }
}

/// Whether to offer an action: the kinds this app knows, and changes to the host or its config
/// only to owners.
fn can(a: &Act, owner: bool) -> bool {
    match a.kind.as_str() {
        "copy" | "ask_agent" | "recheck" => true,
        "apply" | "setting" => owner,
        _ => false,
    }
}

/// The outcome of `daemon.host.apply_fix` in words.
fn applied(p: &Value) -> Result<String, String> {
    if p["applied"] == true {
        return Ok("Applied.".into());
    }
    let why = p["reason"].as_str().unwrap_or("It could not be applied.");
    Err(format!(
        "{why} Copy the command and run it on the host, then check again."
    ))
}

/// `resources.buildJobs` and `maxConcurrentSetups`: a word or a number, as the picker holds it.
fn choice(v: Option<Value>) -> String {
    match v {
        Some(Value::String(s)) => s,
        Some(Value::Number(n)) => n
            .as_f64()
            .map_or_else(|| "auto".into(), |n| format!("{}", n as i64)),
        _ => "auto".into(),
    }
}

fn unchoice(s: &str) -> Value {
    s.parse::<u64>().map_or_else(|_| json!(s), |n| json!(n))
}

/// `words` first, then the usual numbers, with `current` among them when set by hand.
fn choices(words: &[(&str, &str)], numbers: &[u64], current: &str) -> Vec<SelectOption> {
    let mut numbers = numbers.to_vec();
    if let Ok(n) = current.parse::<u64>() {
        if !numbers.contains(&n) {
            numbers.push(n);
            numbers.sort_unstable();
        }
    }
    words
        .iter()
        .map(|(v, l)| SelectOption::new(*v, *l))
        .chain(
            numbers
                .iter()
                .map(|n| SelectOption::new(n.to_string(), n.to_string())),
        )
        .collect()
}

/// What agents may take of the host (`resources` in the daemon's config).
#[component]
fn Limits() -> impl IntoView {
    let cfg = config::get();
    let app = crate::state::get();
    Effect::new(move |_| {
        if app.conn.active_link().conn == Conn::Online && cfg.config.with_untracked(Option::is_none)
        {
            cfg.load();
        }
    });
    // Absent from a daemon that does not know them.
    let known = Memo::new(move |_| cfg.at("/resources").is_some_and(|r| r.is_object()));
    let jobs = Memo::new(move |_| choice(cfg.at("/resources/buildJobs")));
    let setups = Memo::new(move |_| choice(cfg.at("/resources/maxConcurrentSetups")));
    let low = Signal::derive(move || cfg.flag("/resources/lowerAgentPriority").unwrap_or(true));
    let set = move |key: &'static str, v: Value| cfg.patch(json!({ "resources": { key: v } }));
    move || {
        known.get().then(|| {
            view! {
                <div id=LIMITS_ID>
                <Cut size=10.0 flip=true class="hd-card">
                    <span class="hd-card-t">"Limits for agents"</span>
                    <div class="hu-limits">
                        <Row label="Limit build parallelism" hint="Jobs one build may run at a time">
                            {move || {
                                let now = jobs.get();
                                view! { <Select
                                    options=choices(&[("auto", "Auto"), ("off", "No limit")], &[1, 2, 3, 4, 6, 8, 12, 16], &now)
                                    value=now
                                    on_change=Callback::new(move |v: String| set("buildJobs", unchoice(&v)))
                                    chip=true
                                /> }
                            }}
                        </Row>
                        <Row label="Lower agent priority" hint="The daemon and your own programs go first when the CPU is full">
                            <Toggle value=low on_change=Callback::new(move |v: bool| set("lowerAgentPriority", json!(v))) label="Lower agent priority" />
                        </Row>
                        <Row label="Worktree setups at once" hint="Others wait their turn">
                            {move || {
                                let now = setups.get();
                                view! { <Select
                                    options=choices(&[("auto", "Auto")], &[1, 2, 3, 4, 6, 8], &now)
                                    value=now
                                    on_change=Callback::new(move |v: String| set("maxConcurrentSetups", unchoice(&v)))
                                    chip=true
                                /> }
                            }}
                        </Row>
                    </div>
                    <span class="faint hu-note">"Build and priority limits apply to agents started from now on."</span>
                    <ErrorLine text=cfg.error />
                </Cut>
                </div>
            }
        })
    }
}

/// What the host is short of and what is behind it.
fn pressure_copy(p: &Value) -> Option<(String, String)> {
    let percent = p["percent"].as_f64()?.round();
    let title = match p["kind"].as_str()? {
        "cpu" => format!("Host CPU is at {percent}%"),
        "memory" => format!("Host memory is {percent}% full"),
        _ => return None,
    };
    let detail = match p["topCause"].as_str() {
        Some(who) => format!("Mostly {who}."),
        None => "It has been for over 10 seconds.".into(),
    };
    Some((title, detail))
}

/// Whether a host may be mentioned again.
fn due(last: Option<f64>, now: f64) -> bool {
    last.is_none_or(|at| !(0.0..HOUR_MS).contains(&(now - at)))
}

/// Shows the toast for a push; returns its id.
fn pressed(app: AppState, p: &Value) -> Option<u64> {
    if app
        .prefs
        .all
        .with_untracked(|m| m.get(MUTE_PREF) == Some(&json!(true)))
    {
        return None;
    }
    let (title, detail) = pressure_copy(p)?;
    let host = app.hosts.active_id.get_untracked().unwrap_or_default();
    let mut told: std::collections::BTreeMap<String, f64> =
        crate::state::storage::get_json(TOLD_KEY).unwrap_or_default();
    let now = js_sys::Date::now();
    if !due(told.get(&host).copied(), now) {
        return None;
    }
    told.insert(host, now);
    crate::state::storage::set_json(TOLD_KEY, &told);
    Some(
        app.toasts.push(
            Toast::new(ToastKind::Info, title)
                .detail(detail)
                .sticky()
                .action("Show", move || open(app))
                .secondary("Don't show again", move || app.prefs.set(MUTE_PREF, true)),
        ),
    )
}

/// Opens the active host's page at its Performance section.
pub fn open(app: AppState) {
    let hv = crate::state::hostview::get();
    hv.view(None, true);
    hv.performance.set(true);
    app.ui.set_tool(Tool::Hosts);
}

/// Listens for `daemon.host.pressure` on the active host. Call once from the app root.
pub fn install(app: AppState) {
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    let live = StoredValue::new(None::<u64>);
    let retire = move || {
        if let Some(id) = live.try_update_value(Option::take).flatten() {
            app.toasts.dismiss(id);
        }
    };
    // Another host, or none: nothing would say when the shortage is over.
    let at = Memo::new(move |_| {
        let online = app.conn.active_link().conn == Conn::Online;
        online.then(|| app.hosts.active_id.get()).flatten()
    });
    Effect::new(move |_| {
        at.track();
        retire();
    });
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        if app.conn.active_link().conn != Conn::Online {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            if f.kind != "daemon.host.pressure" {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            if p["kind"] == "none" {
                retire();
            } else if let Some(id) = pressed(app, &p) {
                retire();
                live.set_value(Some(id));
            }
        });
        sub.set_value(Some((c.clone(), id)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_report() {
        let u = parse(&json!({ "usage": {
            "sampledAt": "x", "windowSeconds": 5, "unavailable": null, "swap": null,
            "rows": [
                { "kind": "agent", "agentId": "a", "title": "Fix", "provider": "claude",
                  "sharedWith": ["B"], "cpuPercent": 41.2, "memoryBytes": 1024,
                  "processCount": 31, "compilerCount": 1, "browserCount": 6 },
                { "kind": "daemon", "agentId": null, "title": null, "provider": null,
                  "sharedWith": [], "cpuPercent": null, "memoryBytes": null,
                  "processCount": null, "compilerCount": null, "browserCount": null }
            ],
            "advisories": [{ "id": "x", "severity": "info", "title": "T", "detail": "D",
                "actions": [{ "kind": "copy", "label": "Copy", "text": "t" }] }]
        }}));
        assert_eq!(
            u.rows[0].detail(),
            "claude · 1 compiler · 6 browsers · 31 processes · shared with B"
        );
        assert_eq!(u.rows[1].name(), "Frogg daemon");
        assert_eq!(u.advisories[0].actions[0].text, "t");
        assert_eq!(parse(&json!({ "usage": null })), Usage::default());
    }

    #[test]
    fn unknown_is_a_dash_not_zero() {
        assert_eq!(percent(None), "—");
        assert_eq!(percent(Some(0.0)), "0%");
        assert_eq!(percent(Some(0.4)), "<1%");
        assert_eq!(percent(Some(41.6)), "42%");
    }

    #[test]
    fn host_changes_are_for_owners() {
        let act = |kind: &str| Act {
            kind: kind.into(),
            ..Act::default()
        };
        assert!(can(&act("copy"), false) && !can(&act("apply"), false));
        assert!(can(&act("apply"), true) && !can(&act("from_the_future"), true));
        assert!(applied(&json!({ "applied": true })).is_ok());
        assert!(
            applied(&json!({ "applied": false, "reason": "No rights." }))
                .unwrap_err()
                .starts_with("No rights.")
        );
    }

    #[test]
    fn limit_choices_round_trip() {
        assert_eq!(choice(None), "auto");
        assert_eq!(unchoice(&choice(Some(json!("off")))), json!("off"));
        assert_eq!(unchoice(&choice(Some(json!(5)))), json!(5));
        let l = choices(&[("auto", "Auto")], &[4, 8], "5");
        assert_eq!(l.len(), 4);
        assert_eq!(l[2].value, "5");
    }

    #[test]
    fn the_link_counts_problems() {
        assert_eq!(problems_label(0), "Performance");
        assert_eq!(problems_label(1), "1 problem to look at");
        assert_eq!(problems_label(3), "3 problems to look at");
    }

    #[test]
    fn one_toast_an_hour() {
        assert!(due(None, 5.0));
        assert!(!due(Some(0.0), HOUR_MS - 1.0));
        assert!(due(Some(0.0), HOUR_MS));
        // The clock went back.
        assert!(due(Some(10.0), 5.0));
        let (title, detail) =
            pressure_copy(&json!({ "kind": "cpu", "percent": 97.4, "topCause": "“Fix”" })).unwrap();
        assert_eq!(title, "Host CPU is at 97%");
        assert_eq!(detail, "Mostly “Fix”.");
        assert!(pressure_copy(&json!({ "kind": "disk", "percent": 1 })).is_none());
        assert!(pressure_copy(&json!({ "kind": "none", "percent": 1 })).is_none());
    }
}
