//! Agent process lifecycle (daemon-rs): the host keeps no cap on agents, warns once when the
//! number of live provider processes crosses a threshold (`agent.processes.warning` push), lists
//! them (`agent.processes.list`) and unloads idle ones (`agent.processes.unload_idle`). An
//! unloaded agent keeps its record and timeline; its next prompt resumes it. Gated on
//! `server_info.features.agentProcessLifecycle`.

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use super::connection::Conn;
use super::AppState;
use crate::shell::toast::{Toast, ToastKind};

pub const FEATURE: &str = "agentProcessLifecycle";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Process {
    pub agent_id: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub live_since: Option<String>,
    #[serde(default)]
    pub idle_since: Option<String>,
    #[serde(default)]
    pub pid: Option<f64>,
    #[serde(default)]
    pub memory_bytes: Option<f64>,
    #[serde(default)]
    pub unloadable: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct List {
    #[serde(default)]
    pub processes: Vec<Process>,
    #[serde(default)]
    pub live_count: f64,
    #[serde(default)]
    pub threshold: f64,
    #[serde(default)]
    pub idle_unload_minutes: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Skip {
    pub agent_id: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Unloaded {
    #[serde(default)]
    pub unloaded: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<Skip>,
}

/// Whether the active host offers the process RPCs (reactive).
pub fn available() -> bool {
    super::config::feature(FEATURE) == Some(true)
}

/// An agent whose provider process the host has unloaded (`processState: "unloaded"`).
pub fn is_unloaded(raw: &Value) -> bool {
    raw.get("processState").and_then(Value::as_str) == Some("unloaded")
}

pub fn parse_list(p: &Value) -> Result<List, String> {
    if let Some(e) = p["error"].as_str().filter(|e| !e.is_empty()) {
        return Err(e.to_owned());
    }
    serde_json::from_value(p.clone()).map_err(|e| e.to_string())
}

pub fn parse_unloaded(p: &Value) -> Result<Unloaded, String> {
    if let Some(e) = p["error"].as_str().filter(|e| !e.is_empty()) {
        return Err(e.to_owned());
    }
    serde_json::from_value(p.clone()).map_err(|e| e.to_string())
}

/// "Unloaded 3, skipped 1 (busy)"
pub fn outcome_title(u: &Unloaded) -> String {
    if u.unloaded.is_empty() && u.skipped.is_empty() {
        return "No idle agents to unload".into();
    }
    if u.skipped.is_empty() {
        return format!("Unloaded {}", u.unloaded.len());
    }
    format!(
        "Unloaded {}, skipped {} (busy)",
        u.unloaded.len(),
        u.skipped.len()
    )
}

/// "12 agent processes running"
pub fn warning_title(live: u64) -> String {
    let p = if live == 1 { "process" } else { "processes" };
    format!("{live} agent {p} running")
}

thread_local! {
    /// Bumped after every unload so open process lists reload.
    static REV: std::cell::Cell<Option<RwSignal<u64>>> = const { std::cell::Cell::new(None) };
}

/// A counter that changes after each unload (reactive).
pub fn rev() -> RwSignal<u64> {
    if let Some(r) = REV.with(|r| r.get()) {
        return r;
    }
    let r = super::checkout::detached(|| RwSignal::new(0u64), |_| {});
    REV.with(|c| c.set(Some(r)));
    r
}

pub async fn list(c: &DaemonClient) -> Result<Value, String> {
    super::config::ns(c, "agent.processes.list.request", json!({})).await
}

/// Unloads the given agents (None: every idle one), toasts the outcome and calls `done`.
pub fn unload(app: AppState, ids: Option<Vec<String>>, done: impl Fn() + 'static) {
    let c = match super::config::need() {
        Ok(c) => c,
        Err(e) => {
            app.toasts.push(Toast::new(ToastKind::Error, e));
            done();
            return;
        }
    };
    let fields = match ids {
        Some(ids) => json!({ "agentIds": ids }),
        None => json!({}),
    };
    spawn_local(async move {
        let res = super::config::call(
            &c,
            "agent.processes.unload_idle.request",
            fields,
            "agent.processes.unload_idle.response",
            Some(60_000),
        )
        .await
        .and_then(|p| parse_unloaded(&p));
        done();
        rev().try_update(|r| *r += 1);
        match res {
            Ok(u) => {
                let kind = if u.skipped.is_empty() {
                    ToastKind::Done
                } else {
                    ToastKind::Info
                };
                app.toasts.push(Toast::new(kind, outcome_title(&u)));
            }
            Err(e) => {
                app.toasts
                    .push(Toast::new(ToastKind::Error, "Couldn't unload agents").detail(e));
            }
        }
    });
}

fn warn(app: AppState, p: &Value) {
    let live = p["liveCount"].as_f64().unwrap_or(0.0) as u64;
    if live == 0 {
        return;
    }
    let idle = p["idleUnloadMinutes"].as_f64().unwrap_or(0.0) as u64;
    let detail = if idle > 0 {
        format!("Idle agents unload on their own after {idle} min. Their next prompt resumes them.")
    } else {
        "Unloading keeps the session; its next prompt resumes it.".into()
    };
    app.toasts.push(
        Toast::new(ToastKind::Info, warning_title(live))
            .detail(detail)
            .sticky()
            .action("Unload idle", move || unload(app, None, || {}))
            .secondary("Show", move || {
                app.ui.set_tool(super::Tool::Settings);
                app.ui.open_settings(Some("resources".into()));
            }),
    );
}

/// Listens for `agent.processes.warning` on the active host. Call once from the app root.
pub fn install(app: AppState) {
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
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
            if f.kind != "agent.processes.warning" {
                return;
            }
            let Ok(p) = f.payload::<Value>() else { return };
            warn(app, &p);
        });
        sub.set_value(Some((c.clone(), id)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list_and_outcome() {
        let l = parse_list(&json!({
            "requestId": "r", "error": null, "liveCount": 2, "threshold": 10, "idleUnloadMinutes": 20,
            "processes": [
                { "agentId": "a", "provider": "claude", "title": "Fix", "status": "idle",
                  "liveSince": "2026-12-18T08:00:00Z", "idleSince": "2026-12-18T08:10:00Z",
                  "pid": 42, "memoryBytes": 1048576, "unloadable": true },
                { "agentId": "b", "provider": "codex", "title": null, "status": "running",
                  "liveSince": null, "idleSince": null, "pid": null, "memoryBytes": null, "unloadable": false }
            ]
        }))
        .unwrap();
        assert_eq!(l.processes.len(), 2);
        assert!(l.processes[0].unloadable && !l.processes[1].unloadable);
        assert_eq!(l.processes[0].memory_bytes, Some(1048576.0));
        assert!(parse_list(&json!({ "error": "nope" })).is_err());

        let u = parse_unloaded(&json!({
            "requestId": "r", "error": null, "unloaded": ["a", "c"],
            "skipped": [{ "agentId": "b", "reason": "busy" }]
        }))
        .unwrap();
        assert_eq!(outcome_title(&u), "Unloaded 2, skipped 1 (busy)");
        assert_eq!(
            outcome_title(&Unloaded::default()),
            "No idle agents to unload"
        );
        assert_eq!(warning_title(12), "12 agent processes running");
        assert!(is_unloaded(&json!({ "processState": "unloaded" })));
        assert!(!is_unloaded(&json!({ "processState": "live" })));
    }
}
