//! Frogg Development plugin: a live dev server per session worktree, run by the daemon as a
//! workspace script. The daemon is the source of truth: it launches the script in a terminal,
//! allocates its port and proxy route, reports status through `script_status_update`, and kills
//! it when the workspace is archived. The client only picks which script is "the dev server",
//! starts and stops it, and opens its URL or its log terminal.
//!
//! Which script: a frogg.json script or service named `dev:live:rs`, then `dev:live`, `dev`, any
//! other `dev…` name, then any service. With no frogg.json dev script the daemon offers
//! package.json's `dev` script as a `dev` service.
//!
//! A dev stack launched by `npm run dev:live:rs` passes the launching session's title as
//! `?devTitle=`; the client keeps it per origin, titles the tab `Frogg [title]`, and shows that
//! session's server as running, started by the agent, at this page's own address, when the daemon
//! reports none of its own.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::state::sessions::subwork;
use crate::views::chat::subwork::model::ScriptSrc;

const ENABLED_KEY: &str = "frogg-dev:plugin-enabled";
const TITLE_KEY: &str = "frogg-dev:title";

/// Script names that count as the dev server, most preferred first.
const PREFERRED: [&str; 3] = ["dev:live:rs", "dev:live", "dev"];

#[derive(Debug, Clone, PartialEq)]
pub struct DevServer {
    /// booting | running | stopped | failed
    pub status: String,
    pub url: String,
    pub by_agent: bool,
    /// The script the daemon runs (empty for this page's own launcher stack).
    pub script: String,
    pub workspace: String,
    /// The terminal streaming the script's output.
    pub terminal_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Copy)]
pub struct DevServers {
    pub enabled: RwSignal<bool>,
    /// The session title this page's dev stack was launched from, when it is one.
    pub dev_title: RwSignal<Option<String>>,
    /// Workspace id -> a start in flight or its last error.
    pending: RwSignal<std::collections::HashMap<String, Result<(), String>>>,
}

thread_local! {
    static STORE: std::cell::Cell<Option<DevServers>> = const { std::cell::Cell::new(None) };
}

pub fn get() -> DevServers {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let owner = crate::state::app_root();
    let s = owner.with(|| DevServers {
        enabled: RwSignal::new(super::storage::get_json(ENABLED_KEY).unwrap_or(true)),
        dev_title: RwSignal::new(take_dev_title()),
        pending: RwSignal::new(Default::default()),
    });
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

/// `?devTitle=` from the launcher, kept per origin (each dev stack has its own port) and
/// removed from the address bar.
fn take_dev_title() -> Option<String> {
    let w = web_sys::window()?;
    let url = web_sys::Url::new(&w.location().href().ok()?).ok()?;
    if let Some(t) = url
        .search_params()
        .get("devTitle")
        .filter(|t| !t.is_empty())
    {
        super::storage::set_json(TITLE_KEY, &t);
        url.search_params().delete("devTitle");
        if let Ok(h) = w.history() {
            let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url.href()));
        }
    }
    super::storage::get_json(TITLE_KEY)
}

/// The workspace script that is this workspace's dev server.
pub fn pick_dev_script(list: &[ScriptSrc]) -> Option<&ScriptSrc> {
    PREFERRED
        .iter()
        .find_map(|p| list.iter().find(|s| s.script_name == *p))
        .or_else(|| list.iter().find(|s| s.script_name.starts_with("dev")))
        .or_else(|| list.iter().find(|s| s.kind == "service"))
}

/// Where the script is served: its proxy route, else its bound host and port.
pub fn script_url(s: &ScriptSrc) -> String {
    let proxied = [&s.public_proxy_url, &s.proxy_url, &s.local_proxy_url]
        .into_iter()
        .find_map(|u| u.clone().filter(|u| !u.is_empty()));
    if let Some(u) = proxied {
        return u;
    }
    match s.port.as_u64() {
        Some(p) => {
            let host = if s.hostname.is_empty() || s.hostname.contains('.') {
                "localhost"
            } else {
                s.hostname.as_str()
            };
            format!("http://{host}:{p}")
        }
        None => String::new(),
    }
}

/// The chip's reading of a script: booting until its health check passes.
pub fn script_status(s: &ScriptSrc) -> &'static str {
    match (s.lifecycle.as_str(), s.health.as_str()) {
        ("running", Some("unhealthy")) => "failed",
        ("running", Some("healthy")) => "running",
        ("running", _) if s.kind == "service" && s.port.as_u64().is_some() => "booting",
        ("running", _) => "running",
        _ if s.exit_code.is_some_and(|c| c != 0.0) => "failed",
        _ => "stopped",
    }
}

fn merge_script(list: &mut Vec<ScriptSrc>, s: ScriptSrc) {
    match list.iter_mut().find(|x| x.script_name == s.script_name) {
        Some(x) => *x = s,
        None => list.push(s),
    }
}

impl DevServers {
    pub fn set_enabled(self, on: bool) {
        super::storage::set_json(ENABLED_KEY, &on);
        self.enabled.set(on);
    }

    /// Whether the session's workspace has a dev script to start (reactive).
    pub fn available(self, agent_id: &str) -> bool {
        subwork::workspace_scripts(agent_id)
            .is_some_and(|(_, list)| pick_dev_script(&list).is_some())
    }

    /// The dev server for a session (reactive): the daemon's script when it runs or is
    /// starting, else this page itself when the session launched this dev stack.
    pub fn for_session(self, agent_id: &str, title: &str) -> Option<DevServer> {
        if let Some((ws, list)) = subwork::workspace_scripts(agent_id) {
            let pending = self.pending.with(|p| p.get(&ws).cloned());
            if let Some(s) = pick_dev_script(&list) {
                let status = script_status(s);
                let starting = matches!(pending, Some(Ok(())));
                if status != "stopped" || starting {
                    return Some(DevServer {
                        status: if status == "stopped" {
                            "booting"
                        } else {
                            status
                        }
                        .into(),
                        url: script_url(s),
                        by_agent: false,
                        script: s.script_name.clone(),
                        workspace: ws,
                        terminal_id: s.terminal_id.clone(),
                        error: pending.and_then(Result::err),
                    });
                }
            }
            if let Some(Err(e)) = pending {
                return Some(DevServer {
                    status: "failed".into(),
                    url: String::new(),
                    by_agent: false,
                    script: String::new(),
                    workspace: ws,
                    terminal_id: None,
                    error: Some(e),
                });
            }
        }
        let own = self.dev_title.with(|t| t.as_deref() == Some(title));
        own.then(|| DevServer {
            status: "running".into(),
            url: web_sys::window()
                .and_then(|w| w.location().origin().ok())
                .unwrap_or_default(),
            by_agent: true,
            script: String::new(),
            workspace: String::new(),
            terminal_id: None,
            error: None,
        })
    }

    /// Asks the daemon to start the session workspace's dev script.
    pub fn start(self, agent_id: String) {
        let Some((ws, list)) = subwork::workspace_scripts(&agent_id) else {
            return;
        };
        let Some(script) = pick_dev_script(&list).map(|s| s.script_name.clone()) else {
            return;
        };
        let Some(c) = crate::state::get().conn.client() else {
            return;
        };
        self.pending.update(|p| {
            p.insert(ws.clone(), Ok(()));
        });
        spawn_local(async move {
            use frogg_client_core::protocol::inbound::{
                SessionMessage, WorkspaceScriptStartRequest,
            };
            let rid = c.new_request_id();
            let msg = SessionMessage::WorkspaceScriptStartRequest(WorkspaceScriptStartRequest {
                workspace_id: ws.clone(),
                script_name: script,
                request_id: rid.clone(),
            });
            let res = match c.request(&rid, &msg).await {
                Ok(f) => {
                    let p = f.payload::<Value>().unwrap_or_default();
                    match p.get("error").and_then(Value::as_str) {
                        Some(e) if !e.is_empty() => Err(e.to_owned()),
                        _ => {
                            apply_script_response(&ws, &p);
                            Ok(())
                        }
                    }
                }
                Err(e) => Err(e.to_string()),
            };
            self.pending.update(|p| match res {
                Ok(()) => {
                    p.remove(&ws);
                }
                Err(e) => {
                    p.insert(ws, Err(e));
                }
            });
        });
    }

    /// Clears a failed start so the chip offers to start again.
    pub fn dismiss(self, workspace: &str) {
        self.pending.update(|p| {
            p.remove(workspace);
        });
    }

    /// Asks the daemon to stop the dev script.
    pub fn stop(self, srv: &DevServer) {
        let (ws, script) = (srv.workspace.clone(), srv.script.clone());
        if ws.is_empty() || script.is_empty() {
            return;
        }
        let Some(c) = crate::state::get().conn.client() else {
            return;
        };
        spawn_local(async move {
            use frogg_client_core::protocol::inbound::{
                SessionMessage, WorkspaceScriptStopRequest,
            };
            let rid = c.new_request_id();
            let msg = SessionMessage::WorkspaceScriptStopRequest(WorkspaceScriptStopRequest {
                workspace_id: ws.clone(),
                script_name: script,
                request_id: rid.clone(),
            });
            if let Ok(f) = c.request(&rid, &msg).await {
                if let Ok(p) = f.payload::<Value>() {
                    apply_script_response(&ws, &p);
                }
            }
        });
    }
}

/// Folds a start/stop response's script record into the workspace's list (pushes follow).
fn apply_script_response(ws: &str, p: &Value) {
    let Some(s) = p
        .get("script")
        .and_then(|v| serde_json::from_value::<ScriptSrc>(v.clone()).ok())
    else {
        return;
    };
    let mut list = subwork::workspace_scripts_untracked(ws);
    merge_script(&mut list, s);
    subwork::set_workspace_scripts(ws, list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sc(v: Value) -> ScriptSrc {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn prefers_dev_live_rs_then_dev_then_services() {
        let list = vec![
            sc(json!({"scriptName": "web", "type": "service"})),
            sc(json!({"scriptName": "dev", "type": "service"})),
            sc(json!({"scriptName": "dev:live:rs", "type": "script"})),
        ];
        assert_eq!(pick_dev_script(&list).unwrap().script_name, "dev:live:rs");
        assert_eq!(pick_dev_script(&list[..2]).unwrap().script_name, "dev");
        assert_eq!(pick_dev_script(&list[..1]).unwrap().script_name, "web");
        let plain = vec![sc(json!({"scriptName": "typecheck", "type": "script"}))];
        assert!(pick_dev_script(&plain).is_none());
    }

    #[test]
    fn url_prefers_proxy_then_port() {
        let s = sc(
            json!({"scriptName": "dev", "hostname": "dev.main.app.localhost",
            "port": 4100, "proxyUrl": "http://dev.main.app.localhost:9969"}),
        );
        assert_eq!(script_url(&s), "http://dev.main.app.localhost:9969");
        let s =
            sc(json!({"scriptName": "dev", "hostname": "dev.main.app.localhost", "port": 4100}));
        assert_eq!(script_url(&s), "http://localhost:4100");
        let s = sc(json!({"scriptName": "dev", "port": null}));
        assert_eq!(script_url(&s), "");
    }

    #[test]
    fn status_reads_lifecycle_and_health() {
        let st = |v: Value| script_status(&sc(v));
        assert_eq!(
            st(json!({"lifecycle": "running", "type": "service", "port": 1, "health": null})),
            "booting"
        );
        assert_eq!(
            st(json!({"lifecycle": "running", "type": "service", "port": 1, "health": "healthy"})),
            "running"
        );
        assert_eq!(
            st(json!({"lifecycle": "running", "health": "unhealthy"})),
            "failed"
        );
        assert_eq!(
            st(json!({"lifecycle": "running", "type": "script"})),
            "running"
        );
        assert_eq!(
            st(json!({"lifecycle": "stopped", "exitCode": 1.0})),
            "failed"
        );
        assert_eq!(st(json!({"lifecycle": "stopped"})), "stopped");
    }
}
