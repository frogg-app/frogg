//! The browser-tools broker (`browser-tools/broker.ts`), behind `FROGG_RS_NATIVE_MCP=1`.
//!
//! Clients that advertise the `browserHost` capability in `hello` (the desktop app, the
//! web client with its resident webviews) register here as browser automation hosts. The
//! agent MCP endpoint's `browser_*` tools (`tools.rs`) send
//! `browser.automation.execute.request` frames to a host and wait for its
//! `browser.automation.execute.response`; the host is chosen and remembered per tab the
//! way Node's broker does (tab affinity, stranded tabs after a disconnect, the newest host
//! for `new_tab`, every host for `list_tabs`).
//!
//! `hello` is still forwarded, so Node's broker registers the same hosts. A tool call this
//! front leaves to Node (no host connected here, arguments it does not parse with
//! certainty) runs on Node's broker, and the host's reply reaches Node because the front
//! claims only responses to requests it sent itself.

pub mod tools;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;

use crate::auth::Role;
use crate::authz::Permission;
use crate::session::SessionState;

pub fn enabled() -> bool {
    crate::mcp::enabled()
}

/// `DEFAULT_BROWSER_TOOLS_TIMEOUT_MS`.
pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;

/// `BROWSER_AUTOMATION_COMMAND_NAMES`.
const COMMAND_NAMES: &[&str] = &[
    "list_tabs",
    "new_tab",
    "snapshot",
    "click",
    "fill",
    "wait",
    "type",
    "keypress",
    "navigate",
    "back",
    "forward",
    "reload",
    "screenshot",
    "upload",
    "select",
    "hover",
    "drag",
    "logs",
    "evaluate",
    "scroll",
    "resize",
    "close_tab",
];

/// Sends one text frame to the host's socket; false when the connection is gone.
pub type SendFrame = Box<dyn Fn(String) -> bool + Send + Sync>;

struct Host {
    id: String,
    host_kind: String,
    supported: HashSet<String>,
    registered_at: u64,
    send: Arc<SendFrame>,
}

struct Pending {
    client_id: String,
    remember_affinity: bool,
    reply: oneshot::Sender<Value>,
}

#[derive(Default)]
struct State {
    /// Registration order: the last entry is the most recently registered host.
    hosts: Vec<Host>,
    pending: HashMap<String, Pending>,
    host_by_browser: HashMap<String, String>,
    stranded_by_browser: HashMap<String, String>,
    sequence: u64,
}

#[derive(Default)]
pub struct Broker {
    state: Mutex<State>,
}

/// `browserToolsFailure`.
pub fn failure(request_id: &str, code: &str, message: &str, retryable: bool) -> Value {
    json!({
        "requestId": request_id,
        "ok": false,
        "error": { "code": code, "message": message, "retryable": retryable },
    })
}

fn no_host(request_id: &str) -> Value {
    failure(
        request_id,
        "browser_no_host",
        "No browser automation host is connected.",
        true,
    )
}

fn stranded(request_id: &str, browser_id: &str) -> Value {
    failure(
        request_id,
        "browser_no_host",
        &format!("The app hosting browser tab {browser_id} disconnected."),
        true,
    )
}

/// The daemon-wide broker.
pub fn global() -> &'static Broker {
    static BROKER: OnceLock<Broker> = OnceLock::new();
    BROKER.get_or_init(Broker::default)
}

enum Selected {
    Host(String),
    Failed(Value),
}

impl Broker {
    /// `registerClient`: returns the registration stamp for `unregister`.
    fn register(
        &self,
        id: String,
        host_kind: String,
        supported: Vec<String>,
        send: SendFrame,
    ) -> u64 {
        self.unregister(&id, None);
        let mut state = self.state.lock().unwrap();
        state.sequence += 1;
        let registered_at = state.sequence;
        state.hosts.push(Host {
            id,
            host_kind,
            supported: supported.into_iter().collect(),
            registered_at,
            send: Arc::new(send),
        });
        registered_at
    }

    /// `unregisterClient`: strands the host's tabs and fails its pending requests.
    fn unregister(&self, id: &str, registered_at: Option<u64>) {
        let mut state = self.state.lock().unwrap();
        let Some(index) = state.hosts.iter().position(|h| h.id == id) else {
            return;
        };
        if registered_at.is_some_and(|at| state.hosts[index].registered_at != at) {
            return;
        }
        state.hosts.remove(index);
        let owned: Vec<String> = state
            .host_by_browser
            .iter()
            .filter(|(_, owner)| owner.as_str() == id)
            .map(|(browser, _)| browser.clone())
            .collect();
        for browser in owned {
            state.host_by_browser.remove(&browser);
            state.stranded_by_browser.insert(browser, id.to_string());
        }
        let failed: Vec<String> = state
            .pending
            .iter()
            .filter(|(_, p)| p.client_id == id)
            .map(|(request, _)| request.clone())
            .collect();
        for request_id in failed {
            if let Some(pending) = state.pending.remove(&request_id) {
                let _ = pending.reply.send(failure(
                    &request_id,
                    "browser_no_host",
                    "The browser automation host disconnected before responding.",
                    true,
                ));
            }
        }
    }

    pub fn host_count(&self) -> usize {
        self.state.lock().unwrap().hosts.len()
    }

    /// `execute`, for a request already shaped as `BrowserAutomationExecuteRequest`.
    pub async fn execute(&self, request: Value, timeout_ms: u64) -> Value {
        let request_id = request["requestId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let command = request["command"]["command"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if command == "list_tabs" {
            return self.list_tabs(request, &request_id, timeout_ms).await;
        }
        let host = match self.select(&request["command"], &request_id) {
            Selected::Host(id) => id,
            Selected::Failed(payload) => return payload,
        };
        if let Some(unsupported) = self.unsupported(&host, &command, &request_id) {
            return unsupported;
        }
        self.send(&host, request, true, timeout_ms).await
    }

    async fn list_tabs(&self, request: Value, request_id: &str, timeout_ms: u64) -> Value {
        let hosts: Vec<String> = {
            let state = self.state.lock().unwrap();
            state.hosts.iter().map(|h| h.id.clone()).collect()
        };
        if hosts.is_empty() {
            return no_host(request_id);
        }
        for host in &hosts {
            if let Some(unsupported) = self.unsupported(host, "list_tabs", request_id) {
                return unsupported;
            }
        }
        if hosts.len() == 1 {
            return self.send(&hosts[0], request, true, timeout_ms).await;
        }
        let calls = hosts.iter().map(|host| {
            let mut per_host = request.clone();
            per_host["requestId"] = json!(format!("{request_id}:{host}"));
            async move {
                (
                    host.clone(),
                    self.send(host, per_host, false, timeout_ms).await,
                )
            }
        });
        let replies = futures_util::future::join_all(calls).await;
        if let Some((_, failed)) = replies.iter().find(|(_, p)| p["ok"] != json!(true)) {
            let mut failed = failed.clone();
            failed["requestId"] = json!(request_id);
            return failed;
        }
        let mut tabs = Vec::new();
        for (host, payload) in &replies {
            self.remember(host, payload);
            if payload["result"]["command"] == "list_tabs" {
                if let Some(list) = payload["result"]["tabs"].as_array() {
                    tabs.extend(list.iter().cloned());
                }
            }
        }
        json!({
            "requestId": request_id,
            "ok": true,
            "result": { "command": "list_tabs", "tabs": tabs },
        })
    }

    /// `selectHostForCommand`.
    fn select(&self, command: &Value, request_id: &str) -> Selected {
        let mut state = self.state.lock().unwrap();
        let newest = |state: &State| state.hosts.last().map(|h| h.id.clone());
        let browser_id = match command["command"].as_str() {
            Some("new_tab") | Some("list_tabs") => None,
            _ => command["args"]["browserId"].as_str(),
        };
        let Some(browser_id) = browser_id else {
            return newest(&state)
                .map(Selected::Host)
                .unwrap_or_else(|| Selected::Failed(no_host(request_id)));
        };
        let connected = |state: &State, id: &str| state.hosts.iter().any(|h| h.id == id);
        if let Some(owner) = state.host_by_browser.get(browser_id).cloned() {
            return if connected(&state, &owner) {
                Selected::Host(owner)
            } else {
                Selected::Failed(stranded(request_id, browser_id))
            };
        }
        if let Some(owner) = state.stranded_by_browser.get(browser_id).cloned() {
            if connected(&state, &owner) {
                state.stranded_by_browser.remove(browser_id);
                state
                    .host_by_browser
                    .insert(browser_id.to_string(), owner.clone());
                return Selected::Host(owner);
            }
            return Selected::Failed(stranded(request_id, browser_id));
        }
        match state.hosts.len() {
            0 => Selected::Failed(no_host(request_id)),
            1 => Selected::Host(state.hosts[0].id.clone()),
            _ => Selected::Failed(failure(
                request_id,
                "browser_tab_not_found",
                &format!(
                    "Browser tab {browser_id} is not associated with a connected browser automation host. Call browser_list_tabs and use one of the returned browserId values."
                ),
                false,
            )),
        }
    }

    fn unsupported(&self, host: &str, command: &str, request_id: &str) -> Option<Value> {
        let state = self.state.lock().unwrap();
        let host = state.hosts.iter().find(|h| h.id == host)?;
        if host.supported.contains(command) {
            return None;
        }
        let kind = host.host_kind.trim();
        let kind = if kind.is_empty() {
            "browser host"
        } else {
            kind
        };
        Some(failure(
            request_id,
            "browser_unsupported",
            &format!("Browser automation command \"{command}\" is not supported by the {kind}."),
            false,
        ))
    }

    /// `sendRequest`.
    async fn send(&self, host: &str, request: Value, remember: bool, timeout_ms: u64) -> Value {
        let request_id = request["requestId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let (tx, rx) = oneshot::channel();
        let send = {
            let mut state = self.state.lock().unwrap();
            let Some(send) = state
                .hosts
                .iter()
                .find(|h| h.id == host)
                .map(|h| h.send.clone())
            else {
                return no_host(&request_id);
            };
            state.pending.insert(
                request_id.clone(),
                Pending {
                    client_id: host.to_string(),
                    remember_affinity: remember,
                    reply: tx,
                },
            );
            send
        };
        let frame = json!({ "type": "session", "message": request }).to_string();
        if !send(frame) {
            if self
                .state
                .lock()
                .unwrap()
                .pending
                .remove(&request_id)
                .is_some()
            {
                return failure(
                    &request_id,
                    "browser_unknown_error",
                    "Browser automation request failed to send: the connection is closed",
                    false,
                );
            }
        }
        match tokio::time::timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(payload)) => payload,
            _ => {
                self.state.lock().unwrap().pending.remove(&request_id);
                failure(
                    &request_id,
                    "browser_timeout",
                    &format!("Browser automation timed out after {timeout_ms}ms."),
                    true,
                )
            }
        }
    }

    /// `receiveResponse`: true when the response answered a request sent from here.
    pub fn receive(&self, message: &Value) -> bool {
        let Some(request_id) = message["payload"]["requestId"].as_str() else {
            return false;
        };
        let mut state = self.state.lock().unwrap();
        let Some(pending) = state.pending.remove(request_id) else {
            return false;
        };
        let payload = &message["payload"];
        let reply = if valid_payload(payload) {
            if pending.remember_affinity {
                remember_in(&mut state, &pending.client_id, payload);
            }
            payload.clone()
        } else {
            failure(
                request_id,
                "browser_unknown_error",
                "Browser automation response is invalid.",
                false,
            )
        };
        let _ = pending.reply.send(reply);
        true
    }

    fn remember(&self, host: &str, payload: &Value) {
        remember_in(&mut self.state.lock().unwrap(), host, payload);
    }
}

/// The response envelope the tools read. Node validates the whole result schema; this
/// checks the fields the tools and the affinity bookkeeping rely on.
fn valid_payload(payload: &Value) -> bool {
    match payload["ok"].as_bool() {
        Some(true) => payload["result"]["command"]
            .as_str()
            .is_some_and(|c| COMMAND_NAMES.contains(&c)),
        Some(false) => {
            let error = &payload["error"];
            error["code"].is_string()
                && error["message"].is_string()
                && error["retryable"].is_boolean()
        }
        None => false,
    }
}

/// `rememberBrowserHostForPayload`.
fn remember_in(state: &mut State, host: &str, payload: &Value) {
    if payload["ok"] != json!(true) {
        return;
    }
    let result = &payload["result"];
    match result["command"].as_str() {
        Some("list_tabs") => {
            for tab in result["tabs"].as_array().into_iter().flatten() {
                if let Some(id) = tab["browserId"].as_str() {
                    state
                        .host_by_browser
                        .insert(id.to_string(), host.to_string());
                    state.stranded_by_browser.remove(id);
                }
            }
        }
        Some("close_tab") => {
            if let Some(id) = result["browserId"].as_str() {
                state.host_by_browser.remove(id);
                state.stranded_by_browser.remove(id);
            }
        }
        _ => {
            if let Some(id) = result["browserId"].as_str() {
                state
                    .host_by_browser
                    .insert(id.to_string(), host.to_string());
                state.stranded_by_browser.remove(id);
            }
        }
    }
}

/// `BrowserAutomationHostCapabilitySchema`: known commands, deduplicated, at least one.
fn host_capability(capabilities: &Value) -> Option<(String, Vec<String>)> {
    let cap = capabilities.get("browser_host")?;
    let mut supported: Vec<String> = Vec::new();
    for command in cap.get("supportedCommands")?.as_array()? {
        let command = command.as_str()?;
        if COMMAND_NAMES.contains(&command) && !supported.iter().any(|c| c == command) {
            supported.push(command.to_string());
        }
    }
    if supported.is_empty() {
        return None;
    }
    let kind = match cap.get("hostKind") {
        None => "browser host".to_string(),
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(_) => return None,
    };
    Some((kind, supported))
}

/// One WebSocket connection's browser-host registration (`syncBrowserToolsClientRegistration`).
pub struct ConnBrowser {
    conn_id: String,
    send: Arc<SendFrame>,
    registration: Mutex<Option<(String, String, u64)>>,
}

impl ConnBrowser {
    pub fn new(conn_id: String, send: SendFrame) -> Self {
        Self {
            conn_id,
            send: Arc::new(send),
            registration: Mutex::new(None),
        }
    }

    /// Claims a `browser.automation.execute.response` to a request this front sent.
    pub fn claim(&self, text: &str, session: &SessionState) -> bool {
        if !text.contains("browser.automation.execute.response") {
            return false;
        }
        let Ok(frame) = serde_json::from_str::<Value>(text) else {
            return false;
        };
        let message = &frame["message"];
        if frame["type"] != "session" || message["type"] != "browser.automation.execute.response" {
            return false;
        }
        // Node routes a refused response to the session's access error; leave that to it.
        if !allowed(session) {
            return false;
        }
        global().receive(message)
    }

    /// Registers, re-registers or drops this connection after each handled message.
    pub fn sync(&self, session: &SessionState) {
        let wanted = session
            .client()
            .filter(|_| allowed(session))
            .and_then(|client| {
                let capabilities = serde_json::to_value(&client.capabilities).ok()?;
                let (kind, supported) = host_capability(&capabilities)?;
                let id = if session.role() == Some(Role::Owner) {
                    client.client_id.clone()
                } else {
                    format!("{}:{}", self.conn_id, client.client_id)
                };
                let signature = json!([kind, supported]).to_string();
                Some((id, kind, supported, signature))
            });
        let mut registration = self.registration.lock().unwrap();
        match (&*registration, wanted) {
            (Some((_, signature, _)), Some((_, _, _, wanted_sig))) if *signature == wanted_sig => {}
            (current, wanted) => {
                if let Some((id, _, at)) = current {
                    global().unregister(id, Some(*at));
                }
                *registration = wanted.map(|(id, kind, supported, signature)| {
                    let send = self.send.clone();
                    let at = global().register(
                        id.clone(),
                        kind,
                        supported,
                        Box::new(move |frame| send(frame)),
                    );
                    (id, signature, at)
                });
            }
        }
    }
}

impl Drop for ConnBrowser {
    fn drop(&mut self) {
        if let Some((id, _, at)) = self.registration.lock().unwrap().take() {
            global().unregister(&id, Some(at));
        }
    }
}

fn allowed(session: &SessionState) -> bool {
    session.allows_permission(Permission::WorkspaceWrite)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broker_with(hosts: &[(&str, &[&str])]) -> (Broker, Arc<Mutex<Vec<String>>>) {
        let broker = Broker::default();
        let sent = Arc::new(Mutex::new(Vec::new()));
        for (id, commands) in hosts {
            let sent = sent.clone();
            broker.register(
                id.to_string(),
                "desktop app".into(),
                commands.iter().map(|c| c.to_string()).collect(),
                Box::new(move |frame| {
                    sent.lock().unwrap().push(frame);
                    true
                }),
            );
        }
        (broker, sent)
    }

    fn request(id: &str, command: Value) -> Value {
        json!({ "type": "browser.automation.execute.request", "requestId": id, "command": command })
    }

    #[tokio::test]
    async fn no_host_and_unsupported_match_node() {
        let broker = Broker::default();
        let reply = broker
            .execute(
                request("r1", json!({ "command": "list_tabs", "args": {} })),
                50,
            )
            .await;
        assert_eq!(reply, no_host("r1"));
        let (broker, _) = broker_with(&[("a", &["list_tabs"])]);
        let reply = broker
            .execute(
                request("r2", json!({ "command": "new_tab", "args": {} })),
                50,
            )
            .await;
        assert_eq!(
            reply["error"]["message"],
            "Browser automation command \"new_tab\" is not supported by the desktop app."
        );
    }

    #[tokio::test]
    async fn routes_replies_and_times_out() {
        let (broker, sent) = broker_with(&[("a", COMMAND_NAMES)]);
        let broker = Arc::new(broker);
        let b = broker.clone();
        let call = tokio::spawn(async move {
            b.execute(
                request("r1", json!({ "command": "new_tab", "args": {} })),
                1_000,
            )
            .await
        });
        while sent.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        let result = json!({ "command": "new_tab", "browserId": "b1", "url": "about:blank" });
        assert!(broker
            .receive(&json!({ "payload": { "requestId": "r1", "ok": true, "result": result } })));
        assert_eq!(call.await.unwrap()["result"], result);
        assert_eq!(
            broker
                .state
                .lock()
                .unwrap()
                .host_by_browser
                .get("b1")
                .map(String::as_str),
            Some("a")
        );

        let reply = broker
            .execute(
                request(
                    "r2",
                    json!({ "command": "snapshot", "args": { "browserId": "b1" } }),
                ),
                20,
            )
            .await;
        assert_eq!(reply["error"]["code"], "browser_timeout");
        assert_eq!(
            reply["error"]["message"],
            "Browser automation timed out after 20ms."
        );
        assert!(!broker.receive(&json!({ "payload": { "requestId": "r2", "ok": true } })));
    }

    #[tokio::test]
    async fn disconnect_strands_tabs() {
        let (broker, _) = broker_with(&[("a", COMMAND_NAMES), ("b", COMMAND_NAMES)]);
        broker
            .state
            .lock()
            .unwrap()
            .host_by_browser
            .insert("t1".into(), "a".into());
        broker.unregister("a", None);
        let reply = broker
            .execute(
                request(
                    "r1",
                    json!({ "command": "snapshot", "args": { "browserId": "t1" } }),
                ),
                20,
            )
            .await;
        assert_eq!(reply, stranded("r1", "t1"));
        let reply = broker
            .execute(
                request(
                    "r2",
                    json!({ "command": "snapshot", "args": { "browserId": "t9" } }),
                ),
                20,
            )
            .await;
        assert_eq!(
            reply["error"]["code"], "browser_timeout",
            "single host takes unknown tabs"
        );
    }

    #[test]
    fn parses_host_capability() {
        let caps = json!({ "browser_host": { "supportedCommands": ["click", "nope", "click"] } });
        assert_eq!(
            host_capability(&caps),
            Some(("browser host".into(), vec!["click".into()]))
        );
        assert_eq!(
            host_capability(&json!({ "browser_host": { "supportedCommands": ["x"] } })),
            None
        );
    }
}
