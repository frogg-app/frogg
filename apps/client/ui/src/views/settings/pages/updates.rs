//! Daemon self-update progress (phase stepper, download bar, reconnect countdown) and the
//! connected hosts' versions for About (ui-next `HostUpdate.tsx`, `About.tsx`; classic
//! `reconnectCountdown`). The phase logic is pure so it is unit tested without a daemon.

use leptos::prelude::*;
use serde_json::Value;

use crate::components::Button;
use crate::state::config::fmt_bytes;
use crate::state::Conn;
use crate::views::settings::kit::*;

/// Seconds the client waits for a restarted daemon to check back in. Matches the update
/// supervisor's default `FROGG_HEALTH_TIMEOUT` (90 s), after which it rolls back on its own.
pub const RECONNECT_BUDGET_SECS: u32 = 90;

/// The steps a self-update walks through, in order, with their wire phase names.
pub const STEPS: [(&str, &str); 6] = [
    ("check", "Check"),
    ("download", "Download"),
    ("verify", "Verify"),
    ("install", "Install"),
    ("restart", "Restart"),
    ("health_check", "Health check"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Done,
    Active,
    Pending,
    Failed,
}

impl Step {
    fn class(self) -> &'static str {
        match self {
            Step::Done => "upd-step done",
            Step::Active => "upd-step active",
            Step::Pending => "upd-step",
            Step::Failed => "upd-step failed",
        }
    }
}

/// State of each step for a run's phase. `applied` completes every step; `failed` and
/// `rolled_back` mark the step after the last one reached as failed (`last` is the last
/// non-terminal phase seen, when known). An unknown phase from a newer daemon leaves the
/// stepper on its first pending step rather than guessing.
pub fn steps_for(phase: &str, last: Option<&str>) -> Vec<Step> {
    let idx = |p: &str| STEPS.iter().position(|(id, _)| *id == p);
    match phase {
        "applied" => vec![Step::Done; STEPS.len()],
        "failed" | "rolled_back" => {
            let at = last.and_then(idx).unwrap_or(0);
            (0..STEPS.len())
                .map(|i| match i.cmp(&at) {
                    std::cmp::Ordering::Less => Step::Done,
                    std::cmp::Ordering::Equal => Step::Failed,
                    std::cmp::Ordering::Greater => Step::Pending,
                })
                .collect()
        }
        p => match idx(p) {
            Some(at) => (0..STEPS.len())
                .map(|i| match i.cmp(&at) {
                    std::cmp::Ordering::Less => Step::Done,
                    std::cmp::Ordering::Equal => Step::Active,
                    std::cmp::Ordering::Greater => Step::Pending,
                })
                .collect(),
            None => vec![Step::Pending; STEPS.len()],
        },
    }
}

/// Download progress 0–100 when the run is downloading and reports both byte counts.
pub fn download_percent(run: &Value) -> Option<f64> {
    if run.get("phase").and_then(Value::as_str) != Some("download") {
        return None;
    }
    let got = run.get("receivedBytes").and_then(Value::as_f64)?;
    let total = run
        .get("totalBytes")
        .and_then(Value::as_f64)
        .filter(|t| *t > 0.0)?;
    Some((got / total * 100.0).clamp(0.0, 100.0))
}

/// Whether losing the connection during this phase is the expected restart.
pub fn restarting(phase: &str) -> bool {
    matches!(phase, "install" | "restart" | "health_check")
}

thread_local! {
    static RESTARTING: ArcRwSignal<Option<String>> = ArcRwSignal::new(None);
}

/// The host whose daemon is restarting into an update. Host pages stay mounted for it while
/// the link is down, so the update progress keeps showing instead of "Host offline".
pub fn restarting_host() -> ArcRwSignal<Option<String>> {
    RESTARTING.with(|r| r.clone())
}

/// The update watchdog's status URL for a directly reachable host: the supervisor listens
/// one port above the daemon while it restarts it. None for relay and TLS hosts, which it
/// cannot serve.
pub fn watchdog_url(endpoint: &str, relay: bool, tls: bool) -> Option<String> {
    if relay || tls {
        return None;
    }
    let (host, port) = endpoint.trim().rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    Some(format!(
        "http://{host}:{}/update-status",
        port.checked_add(1)?
    ))
}

/// Phase line for a watchdog status while the daemon is down.
pub fn watchdog_line(status: &Value) -> Option<String> {
    let phase = status.get("phase").and_then(Value::as_str)?;
    let to = s(status, "to");
    let msg = status
        .get("message")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty());
    let head = match phase {
        "restart" => format!("Watchdog: restarting into {to}"),
        "health_check" => format!("Watchdog: waiting for {to} to answer"),
        "rolling_back" => "Watchdog: health check failed, rolling back".to_owned(),
        "applied" => format!("Watchdog: {to} is up, reconnecting"),
        "rolled_back" => "Watchdog: rolled back to the previous version".to_owned(),
        "failed" => "Watchdog: update failed".to_owned(),
        _ => return None,
    };
    Some(match (msg, phase) {
        (Some(m), "rolling_back" | "rolled_back" | "failed") => format!("{head} ({m})"),
        _ => head,
    })
}

#[cfg(target_arch = "wasm32")]
async fn fetch_watchdog(url: String) -> Option<Value> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let res = JsFuture::from(web_sys::window()?.fetch_with_str(&url))
        .await
        .ok()?
        .dyn_into::<web_sys::Response>()
        .ok()?;
    if !res.ok() {
        return None;
    }
    let text = JsFuture::from(res.text().ok()?).await.ok()?.as_string()?;
    serde_json::from_str::<Value>(&text)
        .ok()
        .filter(|v| !v.is_null())
}

#[cfg(not(target_arch = "wasm32"))]
async fn fetch_watchdog(_url: String) -> Option<Value> {
    None
}

/// "1m 05s" / "42s" for the reconnect countdown.
pub fn fmt_remaining(secs: u32) -> String {
    if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

/// The countdown line for `elapsed` seconds without a connection during a restart.
pub fn countdown_line(elapsed: u32) -> String {
    match RECONNECT_BUDGET_SECS.checked_sub(elapsed).filter(|r| *r > 0) {
        Some(r) => format!(
            "Waiting up to {} for the daemon to check back in.",
            fmt_remaining(r)
        ),
        None => "The daemon is taking longer than expected. If it failed to start it rolls back to the previous version on its own.".to_owned(),
    }
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_owned()
}

/// Progress of the active host's self-update run (`daemon.update.get_status` → `run`): a
/// stepper, a byte bar while downloading, and a reconnect countdown once the daemon restarts
/// and the link drops.
#[component]
pub fn RunProgress(#[prop(into)] run: Signal<Option<Value>>) -> impl IntoView {
    let app = crate::state::get();
    let last = StoredValue::new(None::<String>);
    let phase = Memo::new(move |_| {
        let p = run.with(|r| r.as_ref().map(|r| s(r, "phase")));
        if let Some(p) = p.as_deref().filter(|p| STEPS.iter().any(|(id, _)| id == p)) {
            last.set_value(Some(p.to_owned()));
        }
        p
    });
    let down_since = RwSignal::new(None::<f64>);
    let host = Memo::new(move |_| app.hosts.active_id.get());
    // Hold this host's page open across the restart; a terminal phase or another host lets go.
    Effect::new(move |_| {
        let expected = phase.get().as_deref().is_some_and(restarting);
        let id = host.get();
        let flag = restarting_host();
        if expected {
            flag.set(id);
        } else if flag.get_untracked() == id {
            flag.set(None);
        }
    });
    on_cleanup(move || {
        let flag = restarting_host();
        if flag.get_untracked() == host.get_untracked() {
            flag.set(None);
        }
    });
    let tick = RwSignal::new(0u32);
    Effect::new(move |_| {
        let offline = app.conn.active_link().conn != Conn::Online;
        let expected = phase.get().as_deref().is_some_and(restarting);
        if offline && expected {
            if down_since.get_untracked().is_none() {
                down_since.set(Some(js_sys::Date::now()));
            }
        } else if down_since.get_untracked().is_some() {
            down_since.set(None);
        }
    });
    let watchdog = RwSignal::new(None::<Value>);
    let watch_url = Memo::new(move |_| {
        app.hosts
            .active()
            .and_then(|h| watchdog_url(&h.endpoint, h.relay.is_some(), h.tls == Some(true)))
    });
    if let Ok(h) = set_interval_with_handle(
        move || {
            if down_since.try_get_untracked().flatten().is_some() {
                let _ = tick.try_update(|t| *t = t.wrapping_add(1));
                if let Some(url) = watch_url.try_get_untracked().flatten() {
                    leptos::task::spawn_local(async move {
                        if let Some(v) = fetch_watchdog(url).await {
                            let _ = watchdog.try_set(Some(v));
                        }
                    });
                }
            } else if watchdog.try_get_untracked().flatten().is_some() {
                let _ = watchdog.try_set(None);
            }
        },
        std::time::Duration::from_millis(1000),
    ) {
        on_cleanup(move || h.clear());
    }
    move || {
        let r = run.get()?;
        let p = phase.get().unwrap_or_default();
        let steps = steps_for(&p, last.get_value().as_deref());
        let pct = download_percent(&r);
        let bytes = r.get("receivedBytes").and_then(Value::as_f64).map(|got| {
            match r.get("totalBytes").and_then(Value::as_f64) {
                Some(t) => format!("{} of {}", fmt_bytes(got), fmt_bytes(t)),
                None => fmt_bytes(got),
            }
        });
        let title = format!(
            "{} → {}",
            r.get("from").and_then(Value::as_str).unwrap_or("?"),
            s(&r, "to")
        );
        let message = r.get("message").and_then(Value::as_str).map(str::to_owned);
        let hint = message.unwrap_or_default();
        let label = p.replace('_', " ");
        let bytes = (p == "download").then_some(bytes).flatten();
        Some(view! {
            <Section title="Updating">
                <Row label=title hint=hint>
                    <span class="t-mono hu-run">{label}</span>
                </Row>
                <Block>
                    <ol class="upd-steps">
                        {STEPS.iter().zip(steps).map(|((_, label), st)| view! {
                            <li class=st.class()><span class="upd-dot"></span>{*label}</li>
                        }).collect_view()}
                    </ol>
                    {pct.map(|pct| view! {
                        <div class="upd-bar" role="progressbar" aria-valuenow=pct.round().to_string()>
                            <div style=format!("width:{pct}%")></div>
                        </div>
                    })}
                    {bytes.map(|b| view! { <span class="set-row-hint">{b}</span> })}
                    {move || down_since.get().map(|since| {
                        tick.track();
                        let elapsed = ((js_sys::Date::now() - since) / 1000.0).max(0.0) as u32;
                        let live = watchdog.get().as_ref().and_then(watchdog_line);
                        view! {
                            {live.map(|l| view! { <span class="set-row-hint t-mono">{l}</span> })}
                            <span class="set-row-hint">{countdown_line(elapsed)}</span>
                        }
                    })}
                </Block>
            </Section>
        })
    }
}

/// Whether a host's daemon version differs from this app's (ignoring a leading `v`).
pub fn version_differs(host: Option<&str>, app: &str) -> bool {
    host.is_some_and(|h| h.trim().trim_start_matches('v') != app.trim().trim_start_matches('v'))
}

/// Every saved host with the daemon version it last reported; a host whose version differs
/// from the app's offers "Update host", which switches to it and opens its Daemon page.
#[component]
pub fn HostVersions() -> impl IntoView {
    let app = crate::state::get();
    let mine = env!("CARGO_PKG_VERSION");
    view! {
        <Section title="Hosts">
            {move || {
                let hosts = app.hosts.hosts.get();
                if hosts.is_empty() {
                    return view! { <Row label="No hosts" hint="Add a host to see its daemon version" /> }.into_any();
                }
                hosts.into_iter().map(|h| {
                    let link = app.conn.link(&h.id);
                    let online = link.conn == Conn::Online;
                    let differs = version_differs(link.version.as_deref(), mine);
                    let hint = match (&link.version, online, differs) {
                        (None, false, _) => "Offline".to_owned(),
                        (None, true, _) => "Version unknown".to_owned(),
                        (Some(v), _, true) => format!("{v} · version differs from this app"),
                        (Some(v), true, false) => v.clone(),
                        (Some(v), false, false) => format!("{v} · offline"),
                    };
                    let id = h.id.clone();
                    view! {
                        <Row label=h.name.clone() hint=hint>
                            {(differs && online).then(|| view! {
                                <Button
                                    label="Update host"
                                    on_press=Callback::new(move |_| {
                                        app.conn.activate(&id);
                                        app.ui.open_settings(Some("daemon".to_owned()));
                                    })
                                />
                            })}
                        </Row>
                    }
                }).collect_view().into_any()
            }}
        </Section>
    }
}

/// The Updates page: this client, then every saved host with its daemon version and, for the
/// active host, the latest its update check reports. Updating a host switches to it and opens
/// its Daemon & updates page, like the Hosts panel.
#[component]
pub fn Updates() -> impl IntoView {
    view! {
        <super::app::ClientUpdates />
        <HostUpdates />
    }
}

#[component]
fn HostUpdates() -> impl IntoView {
    let app = crate::state::get();
    let mine = env!("CARGO_PKG_VERSION");
    let active = Memo::new(move |_| app.hosts.active_id.get());
    let online = Memo::new(move |_| app.conn.active_link().conn == Conn::Online);
    let check = crate::state::config::use_rpc(
        |c: frogg_client_core::DaemonClient| async move {
            crate::state::config::ns(&c, "daemon.update.check.request", serde_json::json!({})).await
        },
        Signal::derive(move || online.get()),
        None,
    );
    view! {
        <Section title="Hosts">
            {move || {
                let hosts = app.hosts.hosts.get();
                if hosts.is_empty() {
                    return view! { <Row label="No hosts" hint="Add a host to see its daemon version" /> }.into_any();
                }
                let active = active.get();
                let report = check.data.get();
                hosts.into_iter().map(|h| {
                    let link = app.conn.link(&h.id);
                    let is_online = link.conn == Conn::Online;
                    let is_active = active.as_deref() == Some(h.id.as_str());
                    let latest = report
                        .as_ref()
                        .filter(|_| is_active)
                        .and_then(|r| r.get("latestVersion").and_then(Value::as_str).map(str::to_owned));
                    let available = is_active
                        && report.as_ref().and_then(|r| r.get("updateAvailable")) == Some(&Value::Bool(true));
                    let differs = version_differs(link.version.as_deref(), mine);
                    let current = match (&link.version, is_online) {
                        (Some(v), true) => v.clone(),
                        (Some(v), false) => format!("{v} · offline"),
                        (None, true) => "Version unknown".to_owned(),
                        (None, false) => "Offline".to_owned(),
                    };
                    let hint = match &latest {
                        Some(l) if available => format!("{current} · {l} available"),
                        Some(l) => format!("{current} · latest {l}"),
                        None if differs => format!("{current} · differs from this app"),
                        None => current,
                    };
                    let id = h.id.clone();
                    view! {
                        <Row label=h.name.clone() hint=hint>
                            {(is_online && (available || differs)).then(|| view! {
                                <Button
                                    label="Update host"
                                    on_press=Callback::new(move |_| {
                                        app.conn.activate(&id);
                                        app.ui.open_settings(Some("daemon".to_owned()));
                                    })
                                />
                            })}
                        </Row>
                    }
                }).collect_view().into_any()
            }}
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watchdog_url_is_one_port_up_on_direct_hosts_only() {
        assert_eq!(
            watchdog_url("10.0.0.5:6767", false, false).as_deref(),
            Some("http://10.0.0.5:6768/update-status")
        );
        assert_eq!(watchdog_url("10.0.0.5:6767", true, false), None);
        assert_eq!(watchdog_url("10.0.0.5:6767", false, true), None);
        assert_eq!(watchdog_url("nope", false, false), None);
    }

    #[test]
    fn watchdog_line_names_the_phase() {
        let v = json!({ "phase": "rolling_back", "to": "1.2.0", "message": "timed out" });
        assert_eq!(
            watchdog_line(&v).as_deref(),
            Some("Watchdog: health check failed, rolling back (timed out)")
        );
        assert_eq!(watchdog_line(&json!({ "phase": "x" })), None);
    }

    #[test]
    fn active_phase_marks_earlier_steps_done() {
        let st = steps_for("install", None);
        assert_eq!(
            st,
            vec![
                Step::Done,
                Step::Done,
                Step::Done,
                Step::Active,
                Step::Pending,
                Step::Pending
            ]
        );
    }

    #[test]
    fn applied_completes_all() {
        assert!(steps_for("applied", None).iter().all(|s| *s == Step::Done));
    }

    #[test]
    fn failure_marks_last_reached_step() {
        let st = steps_for("rolled_back", Some("health_check"));
        assert_eq!(st[5], Step::Failed);
        assert!(st[..5].iter().all(|s| *s == Step::Done));
        let st = steps_for("failed", Some("download"));
        assert_eq!(st[0], Step::Done);
        assert_eq!(st[1], Step::Failed);
        assert_eq!(st[2], Step::Pending);
        assert_eq!(steps_for("failed", None)[0], Step::Failed);
    }

    #[test]
    fn unknown_phase_does_not_guess() {
        assert!(steps_for("warp", None).iter().all(|s| *s == Step::Pending));
    }

    #[test]
    fn percent_only_while_downloading_with_total() {
        let r = json!({ "phase": "download", "receivedBytes": 25.0, "totalBytes": 100.0 });
        assert_eq!(download_percent(&r), Some(25.0));
        let r = json!({ "phase": "download", "receivedBytes": 25.0, "totalBytes": null });
        assert_eq!(download_percent(&r), None);
        let r = json!({ "phase": "verify", "receivedBytes": 100.0, "totalBytes": 100.0 });
        assert_eq!(download_percent(&r), None);
        let r = json!({ "phase": "download", "receivedBytes": 500.0, "totalBytes": 100.0 });
        assert_eq!(download_percent(&r), Some(100.0));
    }

    #[test]
    fn restart_phases_expect_a_drop() {
        assert!(restarting("restart") && restarting("health_check") && restarting("install"));
        assert!(!restarting("download") && !restarting("applied"));
    }

    #[test]
    fn countdown_counts_down_then_explains() {
        assert_eq!(fmt_remaining(65), "1m 05s");
        assert_eq!(fmt_remaining(9), "9s");
        assert!(countdown_line(0).contains("1m 30s"));
        assert!(countdown_line(80).contains("10s"));
        assert!(countdown_line(90).contains("longer than expected"));
        assert!(countdown_line(500).contains("rolls back"));
    }

    #[test]
    fn version_difference_ignores_v_prefix() {
        assert!(!version_differs(Some("v1.2.3"), "1.2.3"));
        assert!(version_differs(Some("1.2.4-next.1"), "1.2.3"));
        assert!(!version_differs(None, "1.2.3"));
    }
}
