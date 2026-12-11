//! Background service (`daemon.service.*`): whether the host's daemon is registered with its
//! login service manager, on the current unit generation (watchdog), with the supervisor and
//! linger in place, and an owner-only Install / Repair. Two surfaces share this module: the
//! always-present "Background service" section in host settings, and a dismissable call-out on
//! the host page shown only while something is missing and the app can fix it.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::state::config::{self, ago, ns, Rpc};
use crate::views::settings::kit::*;

/// Per-host dismissals of the host-page call-out, persisted in device prefs.
pub const DISMISS_PREF: &str = "serviceHintDismissed";
/// Give up waiting for a hand-off result after this long.
const INSTALL_TIMEOUT_MS: f64 = 180_000.0;

/// What the UI shows, derived from a status payload plus the local install attempt.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Loading,
    /// The platform has no service to install into.
    Unsupported,
    NotInstalled,
    /// Installed, but something (unit generation, supervisor, linger) needs a repair.
    Outdated,
    Installed,
    Installing,
    Failed(String),
}

/// Reads the `status` object of `daemon.service.get_status.response`.
pub fn phase_of(status: Option<&Value>, local: &Local) -> Phase {
    if let Some(err) = &local.error {
        return Phase::Failed(err.clone());
    }
    let Some(s) = status else {
        return if local.started_at.is_some() {
            Phase::Installing
        } else {
            Phase::Loading
        };
    };
    let flag = |p: &str| s.pointer(p).and_then(Value::as_bool);
    if local.started_at.is_some() || flag("/installing") == Some(true) {
        return Phase::Installing;
    }
    if flag("/supported") != Some(true) {
        return Phase::Unsupported;
    }
    if let Some(last) = s.get("lastInstall").filter(|l| !l.is_null()) {
        // Only surface a failure the user caused from here; an old one is history.
        if local.finished && last.get("ok") == Some(&Value::Bool(false)) {
            return Phase::Failed(config::s(last, "message"));
        }
    }
    if flag("/daemon/installed") != Some(true) {
        return Phase::NotInstalled;
    }
    if flag("/needsAction") == Some(true) {
        return Phase::Outdated;
    }
    Phase::Installed
}

/// Short lines naming what is missing, in the order they matter.
pub fn missing(s: &Value) -> Vec<&'static str> {
    let flag = |p: &str| s.pointer(p).and_then(Value::as_bool);
    let mut out = Vec::new();
    if flag("/daemon/installed") != Some(true) {
        out.push("Not registered as a login service: it won't come back after a reboot");
    } else if flag("/daemon/current") != Some(true) {
        out.push("Service is from an older version, without the hang watchdog");
    }
    if flag("/supervisor") == Some(false) {
        out.push("No supervisor status page for when the daemon is down");
    }
    if flag("/linger") == Some(false) {
        out.push("Linger is off: the daemon stops when you log out");
    }
    out
}

/// The local side of an install: when it started, whether the result is in, and a transport
/// error (refusal, or a hand-off that never reported back).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Local {
    pub started_at: Option<f64>,
    pub finished: bool,
    pub error: Option<String>,
}

/// Whether a status shows the hand-off started at `started_at` has finished.
pub fn install_done(status: &Value, started_at: f64) -> bool {
    if status.get("installing") == Some(&Value::Bool(true)) {
        return false;
    }
    status
        .pointer("/lastInstall/at")
        .and_then(Value::as_str)
        .and_then(parse_iso_ms)
        // The result file's mtime is second-granular on some filesystems.
        .is_some_and(|at| at + 2000.0 >= started_at)
}

fn parse_iso_ms(s: &str) -> Option<f64> {
    let ms = js_sys::Date::parse(s);
    (!ms.is_nan()).then_some(ms)
}

fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// Status, install action and the hand-off watcher, shared by both surfaces.
#[derive(Clone, Copy)]
pub struct Service {
    pub rpc: Rpc,
    pub local: RwSignal<Local>,
}

impl Service {
    pub fn status(&self) -> Option<Value> {
        self.rpc
            .data
            .get()
            .and_then(|d| d.get("status").filter(|s| !s.is_null()).cloned())
    }

    pub fn phase(&self) -> Phase {
        let status = self.status();
        let local = self.local.get();
        if status.is_none() {
            if let Some(e) = self.rpc.error.get() {
                if local.started_at.is_none() {
                    return Phase::Failed(e);
                }
            }
        }
        phase_of(status.as_ref(), &local)
    }

    pub fn install(&self) {
        let (rpc, local) = (self.rpc, self.local);
        let Ok(c) = config::need() else { return };
        local.set(Local {
            started_at: Some(now_ms()),
            finished: false,
            error: None,
        });
        spawn_local(async move {
            match ns(&c, "daemon.service.install.request", json!({})).await {
                Ok(v) if v.get("accepted") == Some(&Value::Bool(true)) => rpc.reload(),
                Ok(v) => local.set(Local {
                    error: Some(
                        config::payload_error(&v)
                            .unwrap_or_else(|| "The host refused the install.".to_owned()),
                    ),
                    ..Local::default()
                }),
                // The daemon may already be restarting; the watcher picks the result up.
                Err(_) => rpc.reload(),
            }
        });
    }

    pub fn retry(&self) {
        self.local.set(Local::default());
        self.install();
    }
}

pub fn use_service() -> Service {
    let enabled = Signal::derive(|| config::feature("daemonService") == Some(true));
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "daemon.service.get_status.request", json!({})).await },
        enabled,
        None,
    );
    let local = RwSignal::new(Local::default());
    // While a hand-off runs the daemon restarts; keep asking until its result is in.
    if let Ok(h) = set_interval_with_handle(
        move || {
            let Some(l) = local.try_get_untracked() else {
                return;
            };
            let Some(started) = l.started_at else { return };
            let status = rpc
                .data
                .get_untracked()
                .and_then(|d| d.get("status").cloned())
                .filter(|s| !s.is_null());
            if status.as_ref().is_some_and(|s| install_done(s, started)) {
                local.set(Local {
                    started_at: None,
                    finished: true,
                    error: None,
                });
            } else if now_ms() - started > INSTALL_TIMEOUT_MS {
                local.set(Local {
                    error: Some(
                        "The host didn't report back. Check it with: frogg daemon status"
                            .to_owned(),
                    ),
                    ..Local::default()
                });
            } else {
                rpc.reload();
            }
        },
        std::time::Duration::from_millis(2500),
    ) {
        on_cleanup(move || h.clear());
    }
    Service { rpc, local }
}

fn yes_no(v: Option<bool>, yes: &str, no: &str) -> String {
    match v {
        Some(true) => yes.to_owned(),
        Some(false) => no.to_owned(),
        None => "n/a".to_owned(),
    }
}

/// "Background service" section of host settings. Always present; explains itself when the
/// daemon is too old to report.
#[component]
pub fn BackgroundService() -> impl IntoView {
    let supported = config::feature_untracked("daemonService") == Some(true);
    if !supported {
        return view! {
            <Section title="Background service">
                <Row label="Status" hint="Update this host to manage its background service from the app" />
            </Section>
        }
        .into_any();
    }
    let svc = use_service();
    view! {
        <Section title="Background service">
            <ServiceRows svc=svc />
        </Section>
    }
    .into_any()
}

#[component]
pub fn ServiceRows(svc: Service) -> impl IntoView {
    let owner = Signal::derive(move || {
        crate::state::get()
            .conn
            .client()
            .and_then(|c| c.server_info())
            .and_then(|i| i.caller_role.clone())
            .map(|r| r == "owner")
            .unwrap_or(true)
    });
    move || {
        let phase = svc.phase();
        let status = svc.status().unwrap_or(Value::Null);
        let flag = |p: &str| status.pointer(p).and_then(Value::as_bool);
        let can = flag("/canInstall") == Some(true) && owner.get();
        let reason = status
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let (pill, tint, hint) = match &phase {
            Phase::Loading => (
                "checking",
                "faint",
                "Reading the host's service setup…".to_owned(),
            ),
            Phase::Unsupported => (
                "unsupported",
                "faint",
                "This platform has no login service to register with".to_owned(),
            ),
            Phase::NotInstalled => (
                "not installed",
                "amber",
                "Runs only while started by hand; gone after a reboot".to_owned(),
            ),
            Phase::Outdated => ("needs repair", "amber", missing(&status).join(" · ")),
            Phase::Installed => (
                "installed",
                "mint",
                "Starts at login, restarts on crash or hang".to_owned(),
            ),
            Phase::Installing => (
                "installing",
                "cyan2",
                "Installing… the daemon restarts and this host reconnects".to_owned(),
            ),
            Phase::Failed(_) => (
                "failed",
                "coral",
                "The last install didn't finish".to_owned(),
            ),
        };
        let action = match &phase {
            Phase::NotInstalled => Some("Install"),
            Phase::Outdated | Phase::Installed => Some("Repair"),
            Phase::Failed(_) => Some("Retry"),
            _ => None,
        };
        let busy = phase == Phase::Installing;
        let err = match &phase {
            Phase::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let last = status.get("lastInstall").filter(|l| !l.is_null()).map(|l| {
            let when = l
                .get("at")
                .and_then(Value::as_str)
                .map(ago)
                .unwrap_or_default();
            let ok = l.get("ok") == Some(&Value::Bool(true));
            format!("{} {when}", if ok { "Installed" } else { "Failed" })
        });
        let unit_hint = match (
            flag("/daemon/current"),
            status
                .pointer("/daemon/unitVersion")
                .and_then(Value::as_u64),
            status
                .pointer("/daemon/latestVersion")
                .and_then(Value::as_u64),
        ) {
            (Some(true), _, _) => "Current, with the hang watchdog".to_owned(),
            (_, Some(v), Some(l)) => format!("Generation {v} of {l}: repair to update"),
            (_, None, _) if flag("/daemon/installed") == Some(true) => {
                "Older unit without the hang watchdog".to_owned()
            }
            _ => "Not installed".to_owned(),
        };
        let retry = matches!(phase, Phase::Failed(_));
        let reason = (!can && phase != Phase::Loading)
            .then_some(reason)
            .flatten();
        let supervisor = flag("/supervisor");
        let linger = flag("/linger");
        let file = status.is_object().then(|| {
            status
                .pointer("/daemon/file")
                .and_then(Value::as_str)
                .unwrap_or("—")
                .to_owned()
        });
        view! {
            <Row label="Status" hint=hint>
                <span class="svc-pill" data-tint=tint>
                    {busy.then(|| view! { <Icon ico=Ico::Loader size=12.0 class="spin" /> })}
                    {pill}
                </span>
                {action.filter(|_| can).map(|label| {
                    view! {
                        <Button
                            kind=if label == "Repair" { ButtonKind::Ghost } else { ButtonKind::Primary }
                            label=label
                            on_press=Callback::new(move |_| if retry { svc.retry() } else { svc.install() })
                        />
                    }
                })}
            </Row>
            {err.map(|e| view! { <div class="svc-err t-mono" role="alert">{e}</div> })}
            {reason.map(|r| view! {
                <Row label="Install from the app" hint=r />
            })}
            {file.map(|file| {
                view! {
                    <Row label="Service unit" hint=unit_hint.clone()>
                        <Value text=file />
                    </Row>
                    {supervisor.is_some().then(|| view! {
                        <Row label="Supervisor" hint="Status page that stays up while the daemon is down">
                            <Value text=yes_no(supervisor, "installed", "missing") />
                        </Row>
                    })}
                    {linger.is_some().then(|| view! {
                        <Row label="Linger" hint="Keeps the daemon running after you log out">
                            <Value text=yes_no(linger, "on", "off") />
                        </Row>
                    })}
                    {last.clone().map(|l| view! { <Row label="Last install" hint=l /> })}
                }
            })}
        }
    }
}

/// The host-page call-out: only when something is missing, the app can fix it, the caller owns
/// the host, and it wasn't dismissed for this host. Stays up while installing and on failure.
#[component]
pub fn ServiceHint(#[prop(into)] host_id: String) -> impl IntoView {
    let app = crate::state::get();
    if config::feature_untracked("daemonService") != Some(true) {
        return ().into_any();
    }
    let svc = use_service();
    let host_id = StoredValue::new(host_id);
    let dismissed = Memo::new(move |_| {
        app.prefs
            .get::<Value>(DISMISS_PREF)
            .get(host_id.get_value())
            .is_some()
    });
    let dismiss = Callback::new(move |_| {
        let mut all = app.prefs.get_untracked::<Value>(DISMISS_PREF);
        if !all.is_object() {
            all = json!({});
        }
        all[host_id.get_value()] = json!(true);
        app.prefs.set(DISMISS_PREF, all);
    });
    let done_at = RwSignal::new(None::<f64>);
    (move || {
        let phase = svc.phase();
        let status = svc.status();
        let local = svc.local.get();
        if local.finished && phase == Phase::Installed && done_at.get_untracked().is_none() {
            done_at.set(Some(now_ms()));
        }
        let owner = app
            .conn
            .client()
            .and_then(|c| c.server_info())
            .and_then(|i| i.caller_role.clone())
            .map(|r| r == "owner")
            .unwrap_or(true);
        let can = status
            .as_ref()
            .and_then(|s| s.get("canInstall"))
            .and_then(Value::as_bool)
            == Some(true);
        let active = matches!(phase, Phase::Installing | Phase::Failed(_)) && local != Local::default();
        if !owner || (!active && (dismissed.get() || !can)) {
            return ().into_any();
        }
        match phase {
            Phase::Installed if done_at.get().is_some() => view! {
                <div class="svc-hint ok m-enter" data-service-hint="done">
                    <Icon ico=Ico::Check size=18.0 class="mint" />
                    <div class="svc-hint-text">
                        <span class="svc-hint-t">"Background service installed"</span>
                        <span class="svc-hint-b">"This host now starts at login and restarts itself on a crash or hang."</span>
                    </div>
                    <div class="set-acts">
                        <Button label="Done" on_press=Callback::new(move |_| { svc.local.set(Local::default()); done_at.set(None); })/>
                    </div>
                </div>
            }.into_any(),
            Phase::NotInstalled | Phase::Outdated => {
                let s = status.unwrap_or(Value::Null);
                let fresh = phase == Phase::NotInstalled;
                let lines = missing(&s);
                view! {
                    <div class="svc-hint m-enter" data-service-hint="suggest">
                        <Icon ico=Ico::Server size=18.0 class="cyan2" />
                        <div class="svc-hint-text">
                            <span class="svc-hint-t">{if fresh { "Keep this host running in the background" } else { "Repair this host's background service" }}</span>
                            <span class="svc-hint-b">{lines.join(". ")}"."</span>
                        </div>
                        <div class="set-acts">
                            <Button kind=ButtonKind::Ghost label="Not now" on_press=dismiss />
                            <Button kind=ButtonKind::Primary label=if fresh { "Install" } else { "Repair" } on_press=Callback::new(move |_| svc.install()) />
                        </div>
                    </div>
                }.into_any()
            }
            Phase::Installing => view! {
                <div class="svc-hint busy" data-service-hint="installing">
                    <Icon ico=Ico::Loader size=18.0 class="cyan2 spin" />
                    <div class="svc-hint-text">
                        <span class="svc-hint-t">"Installing the background service…"</span>
                        <span class="svc-hint-b">"The daemon restarts under the service; this host reconnects on its own."</span>
                    </div>
                    <div class="svc-bar"><span></span></div>
                </div>
            }.into_any(),
            Phase::Failed(e) => view! {
                <div class="svc-hint bad m-enter" data-service-hint="failed">
                    <Icon ico=Ico::AlertTriangle size=18.0 class="coral" />
                    <div class="svc-hint-text">
                        <span class="svc-hint-t">"Couldn't install the background service"</span>
                        <span class="svc-hint-b t-mono">{e}</span>
                    </div>
                    <div class="set-acts">
                        <Button kind=ButtonKind::Ghost label="Dismiss" on_press=Callback::new(move |_| { svc.local.set(Local::default()); dismiss.run(()); }) />
                        <Button kind=ButtonKind::Primary label="Retry" on_press=Callback::new(move |_| svc.retry()) />
                    </div>
                </div>
            }.into_any(),
            _ => ().into_any(),
        }
    })
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(v: Value) -> Value {
        let mut base = json!({
            "platform": "linux", "supported": true, "canInstall": true, "reason": null,
            "underService": true,
            "daemon": { "installed": true, "current": true, "file": "/u", "unitVersion": 2, "latestVersion": 2 },
            "supervisor": true, "linger": true, "needsAction": false, "installing": false, "lastInstall": null
        });
        json_patch(&mut base, v);
        base
    }

    fn json_patch(a: &mut Value, b: Value) {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                for (k, v) in b {
                    json_patch(a.entry(k).or_insert(Value::Null), v);
                }
            }
            (a, b) => *a = b,
        }
    }

    #[test]
    fn phases() {
        let l = Local::default();
        assert_eq!(phase_of(None, &l), Phase::Loading);
        assert_eq!(phase_of(Some(&status(json!({}))), &l), Phase::Installed);
        assert_eq!(
            phase_of(
                Some(&status(
                    json!({ "daemon": { "installed": false }, "needsAction": true })
                )),
                &l
            ),
            Phase::NotInstalled
        );
        assert_eq!(
            phase_of(
                Some(&status(
                    json!({ "daemon": { "current": false }, "needsAction": true })
                )),
                &l
            ),
            Phase::Outdated
        );
        assert_eq!(
            phase_of(Some(&status(json!({ "installing": true }))), &l),
            Phase::Installing
        );
        assert_eq!(
            phase_of(Some(&status(json!({ "supported": false }))), &l),
            Phase::Unsupported
        );
        let started = Local {
            started_at: Some(1.0),
            ..Local::default()
        };
        assert_eq!(phase_of(None, &started), Phase::Installing);
        let err = Local {
            error: Some("nope".into()),
            ..Local::default()
        };
        assert_eq!(
            phase_of(Some(&status(json!({}))), &err),
            Phase::Failed("nope".into())
        );
    }

    #[test]
    fn a_failed_result_shows_only_after_our_own_install() {
        let s = status(json!({ "lastInstall": { "at": "x", "ok": false, "message": "boom" } }));
        assert_eq!(phase_of(Some(&s), &Local::default()), Phase::Installed);
        let done = Local {
            finished: true,
            ..Local::default()
        };
        assert_eq!(phase_of(Some(&s), &done), Phase::Failed("boom".into()));
    }

    #[test]
    fn missing_lines() {
        assert!(missing(&status(json!({}))).is_empty());
        let m = missing(&status(
            json!({ "daemon": { "current": false }, "supervisor": false, "linger": false }),
        ));
        assert_eq!(m.len(), 3);
        assert!(m[0].contains("watchdog"));
        let m = missing(&status(json!({ "daemon": { "installed": false } })));
        assert!(m[0].contains("reboot"));
    }
}
