//! The front's push service (`FROGG_RS_NATIVE_PUSH=1`): token registration, client presence,
//! the attention decision and delivery, all here.
//!
//! - `register_push_token`, `push.unregister.request` and the token renewal on
//!   `client_heartbeat` are handled per connection ([`ConnPush`]); heartbeats still reach a worker,
//!   which uses them for terminal focus; with no worker they stop here (`claim_push`).
//! - Attention comes from the native agent hub (`FROGG_RS_NATIVE_AGENTS`), which also gets its
//!   in-app `agent_attention_required` notices from here, or from Node's outbox while Node runs
//!   agents and terminals: each event carries the focus target, and this side applies the policy.
//! - A mention goes to the phones of the person it names, and to nobody else (`push_mention`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::policy::{
    compute_notification_plan, is_push_eligible, ClientPresenceState, FocusTarget,
};
use super::store::TokenStore;
use super::time::{now_ms, parse_iso_ms};

type Sink = Box<dyn Fn(String) -> bool + Send + Sync>;
/// Whether the client takes `agent_attention_required` (`selective_agent_timeline`).
type Selective = Box<dyn Fn() -> bool + Send + Sync>;

struct Conn {
    /// Connection order, so "ties keep the first" matches Node's session order.
    order: u64,
    presence: Option<ClientPresenceState>,
    token: Option<String>,
    /// The paired device it registered the token as.
    device: Option<String>,
    sink: Sink,
    selective: Selective,
}

pub struct PushService {
    store: Mutex<TokenStore>,
    conns: Mutex<HashMap<u64, Conn>>,
    next_id: std::sync::atomic::AtomicU64,
    server_id: String,
    home: std::path::PathBuf,
    expo_url: String,
    /// Native terminals, so a focused terminal's attention clears (`clearFocusedTerminalAttention`).
    terminals: Mutex<Option<std::sync::Weak<crate::terminals::Registry>>>,
    /// Native agents, so a tapped mention opens the session in its workspace.
    hub: Mutex<Option<std::sync::Weak<crate::agents::Hub>>>,
}

/// What the connection loop does with a frame after [`ConnPush::intercept`].
pub enum Intercept {
    /// Not (only) ours: forward to Node as usual.
    Forward,
    /// Handled here; send the reply, if any, and do not forward.
    Claimed(Option<Value>),
}

pub struct ConnPush {
    service: Arc<PushService>,
    id: u64,
}

impl PushService {
    pub fn new(home: &Path, server_id: String) -> Arc<Self> {
        Arc::new(Self {
            store: Mutex::new(TokenStore::load(home.join("push-tokens.json"), now_ms())),
            conns: Mutex::new(HashMap::new()),
            next_id: Default::default(),
            server_id,
            home: home.to_path_buf(),
            expo_url: super::expo_url(),
            terminals: Mutex::new(None),
            hub: Mutex::new(None),
        })
    }

    /// Registers an authenticated connection; `sink` sends a text frame to its client.
    pub fn connect(self: &Arc<Self>, sink: Sink, selective: Selective) -> ConnPush {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.conns.lock().unwrap().insert(
            id,
            Conn {
                order: id,
                presence: None,
                token: None,
                device: None,
                sink,
                selective,
            },
        );
        ConnPush {
            service: self.clone(),
            id,
        }
    }

    /// `getClientActivityState` for every connection, in connection order.
    fn presence(&self) -> Vec<(u64, ClientPresenceState)> {
        let conns = self.conns.lock().unwrap();
        let mut states: Vec<(u64, ClientPresenceState)> = conns
            .iter()
            .map(|(id, conn)| {
                let state = conn.presence.clone().unwrap_or(ClientPresenceState {
                    app_visible: false,
                    last_activity_at_ms: None,
                    focused_agent_id: None,
                    focused_terminal_id: None,
                });
                (*id, state)
            })
            .collect();
        states.sort_by_key(|(id, _)| conns[id].order);
        states
    }

    /// Applies the attention policy; pushes when nobody is present. Returns the connection
    /// that should show the in-app notice, if any.
    pub fn attention(
        self: &Arc<Self>,
        payload: Value,
        target: &FocusTarget,
        push_eligible: bool,
    ) -> (Vec<u64>, Option<u64>) {
        let entries = self.presence();
        let states: Vec<ClientPresenceState> = entries.iter().map(|(_, s)| s.clone()).collect();
        let plan = compute_notification_plan(&states, Some(target), push_eligible, now_ms());
        if plan.should_push {
            self.push(payload);
        }
        let ids = entries.iter().map(|(id, _)| *id).collect();
        let recipient = plan.in_app_recipient_index.map(|i| entries[i].0);
        (ids, recipient)
    }

    /// `publishPluginAttention`'s `clientActive`: whether a push about the agent would be skipped
    /// because someone is using an app, whatever the reason's own push eligibility. Sends nothing.
    pub fn client_active(&self, agent_id: &str) -> bool {
        let states: Vec<ClientPresenceState> =
            self.presence().into_iter().map(|(_, s)| s).collect();
        let target = FocusTarget::Agent {
            id: agent_id.to_string(),
        };
        !compute_notification_plan(&states, Some(&target), true, now_ms()).should_push
    }

    /// A push about the host rather than an agent or terminal.
    pub fn push_kind(self: &Arc<Self>, kind: &str, title: &str, body: &str) {
        self.push(json!({ "title": title, "body": body,
            "data": { "serverId": self.server_id, "kind": kind } }));
    }

    /// Sends `payload` to every active token, dropping the ones Expo rejects.
    pub fn push(self: &Arc<Self>, payload: Value) {
        let tokens = self.store.lock().unwrap().active(now_ms());
        self.deliver(tokens, payload);
    }

    fn deliver(self: &Arc<Self>, tokens: Vec<String>, payload: Value) {
        tracing::info!(token_count = tokens.len(), "Sending push notification");
        if tokens.is_empty() {
            return;
        }
        let service = self.clone();
        tokio::spawn(async move {
            let revoked = super::send_push(&service.expo_url, &tokens, &payload).await;
            let mut store = service.store.lock().unwrap();
            for token in revoked {
                store.revoke(&token);
            }
        });
    }

    /// Mentions to the phones of the person named, and the tokens of revoked devices dropped, for
    /// the process's life.
    pub fn watch_devices(self: &Arc<Self>) {
        use crate::device_rpc::DeviceEvent;
        use tokio::sync::broadcast::error::RecvError;
        let mut rx = crate::device_rpc::events().subscribe();
        let service = self.clone();
        // Revoked while the daemon was down, or by another process.
        service.drop_revoked();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(DeviceEvent::Mention(user, mention)) => {
                        service.push_mention(&mention, |d| d.user_id.as_deref() == Some(&user))
                    }
                    Ok(DeviceEvent::MentionDevice(device, mention)) => {
                        service.push_mention(&mention, |d| d.id == device)
                    }
                    Ok(DeviceEvent::Revoked(id)) => service.forget_device(&id),
                    Ok(_) => {}
                    Err(RecvError::Lagged(n)) => {
                        tracing::warn!(dropped = n, "device events lagged");
                        service.drop_revoked();
                    }
                    Err(RecvError::Closed) => return,
                }
            }
        });
    }

    fn forget_device(&self, id: &str) {
        for conn in self.conns.lock().unwrap().values_mut() {
            if conn.device.as_deref() == Some(id) {
                conn.token = None;
            }
        }
        self.store.lock().unwrap().revoke_devices(|d| d == id);
    }

    fn drop_revoked(&self) {
        let Some(identity) = self.identity() else {
            return;
        };
        self.store.lock().unwrap().revoke_devices(|d| {
            identity
                .device(d)
                .is_some_and(|device| device.revoked_at.is_some())
        });
    }

    fn identity(&self) -> Option<Arc<crate::identity::IdentityStore>> {
        let identity = crate::identity::IdentityStore::shared(&self.home)?;
        if let Err(error) = identity.sync_file(&self.home) {
            tracing::warn!(%error, "identity sync failed");
        }
        Some(identity)
    }

    /// A mention or assignment, to the named person's paired devices (or the one named) that have no app connected (those
    /// show it themselves). Tokens of other people, or of no known device, never get it: it quotes
    /// the message. The sender already held it back for quiet hours and the person's settings.
    fn push_mention(
        self: &Arc<Self>,
        mention: &Value,
        named: impl Fn(&crate::identity::model::DeviceRecord) -> bool,
    ) {
        let Some(identity) = self.identity() else {
            return;
        };
        let away: Vec<String> = identity
            .devices()
            .into_iter()
            .filter(|d| named(d))
            .filter(|d| !crate::device_rpc::is_connected(&d.id))
            .map(|d| d.id)
            .collect();
        let tokens = self
            .store
            .lock()
            .unwrap()
            .active_of(|d| away.iter().any(|a| a == d), now_ms());
        if tokens.is_empty() {
            return;
        }
        let field = |k: &str| mention.get(k).and_then(Value::as_str).unwrap_or("");
        let from = identity
            .user(field("fromUserId"))
            .map(|u| u.display_name)
            .or_else(|| {
                identity
                    .device(field("fromDeviceId"))
                    .map(|d| d.device_name)
            })
            .unwrap_or_else(|| "Someone".into());
        let title = if field("kind") == "assign" {
            format!("{from} assigned you a task")
        } else {
            format!("{from} mentioned you")
        };
        let mut data = json!({ "serverId": self.server_id, "kind": field("kind") });
        let agent = field("sessionId");
        if !agent.is_empty() {
            data["agentId"] = json!(agent);
            let hub = self.hub.lock().unwrap().as_ref().and_then(|h| h.upgrade());
            if let Some(workspace) = hub.and_then(|h| h.agent_workspace_id(agent)) {
                data["workspaceId"] = json!(workspace);
            }
        }
        self.deliver(
            tokens,
            json!({ "title": title, "body": field("excerpt"), "data": data }),
        );
    }

    fn send_to(&self, conn: u64, frame: impl FnOnce(bool) -> Value) {
        if let Some(c) = self.conns.lock().unwrap().get(&conn) {
            (c.sink)(frame((c.selective)()).to_string());
        }
    }

    /// Native agents: notices and pushes for the hub's attention events, for the process's life.
    pub fn watch_agents(self: &Arc<Self>, hub: &Arc<crate::agents::Hub>) {
        *self.hub.lock().unwrap() = Some(Arc::downgrade(hub));
        let mut rx = hub.attention();
        let service = self.clone();
        tokio::spawn(async move {
            while let Some(event) = crate::agents::next_user_attention(&mut rx).await {
                service.agent_attention(event);
            }
        });
    }

    /// Native terminals: `terminal_attention_required` notices and pushes, for the process's life.
    pub fn watch_terminals(self: &Arc<Self>, registry: &Arc<crate::terminals::Registry>) {
        *self.terminals.lock().unwrap() = Some(Arc::downgrade(registry));
        let mut rx = registry.attention();
        let service = self.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => service.terminal_attention(&event),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(dropped = n, "terminal attention events lagged");
                    }
                    Err(_) => return,
                }
            }
        });
    }

    /// `broadcastTerminalAttention`.
    fn terminal_attention(self: &Arc<Self>, event: &crate::terminals::TerminalAttention) {
        let (conns, recipient) = self.attention(
            terminal_push_payload(&self.server_id, event),
            &FocusTarget::Terminal {
                id: event.terminal_id.clone(),
            },
            true,
        );
        for conn in conns {
            let should_notify = Some(conn) == recipient;
            self.send_to(conn, |_| {
                terminal_attention_message(&self.server_id, event, should_notify)
            });
        }
    }

    fn agent_attention(self: &Arc<Self>, event: crate::agents::Attention) {
        // Node notifies only for agents in a workspace.
        let Some(workspace_id) = event.workspace_id.as_deref() else {
            return;
        };
        let notification = super::notification::build_payload(
            event.reason,
            &self.server_id,
            workspace_id,
            &event.agent_id,
            event.last_message.as_deref(),
            event.permission.as_ref(),
        );
        let notification = self.attach_spoken_alert(notification, &event, workspace_id);
        let target = FocusTarget::Agent {
            id: event.agent_id.clone(),
        };
        let (conns, recipient) = self.attention(
            notification.clone(),
            &target,
            is_push_eligible(event.reason),
        );
        let timestamp = crate::now_iso8601();
        for conn in conns {
            let should_notify = Some(conn) == recipient;
            self.send_to(conn, |selective| {
                let message = if selective {
                    json!({
                        "type": "agent_attention_required",
                        "payload": {
                            "agentId": event.agent_id,
                            "reason": event.reason,
                            "timestamp": timestamp,
                            "shouldNotify": should_notify,
                            "notification": notification,
                        },
                    })
                } else {
                    json!({
                        "type": "agent_stream",
                        "payload": {
                            "agentId": event.agent_id,
                            "event": {
                                "type": "attention_required",
                                "provider": event.provider,
                                "reason": event.reason,
                                "timestamp": timestamp,
                                "shouldNotify": should_notify,
                                "notification": notification,
                            },
                            "timestamp": timestamp,
                        },
                    })
                };
                json!({ "type": "session", "message": message })
            });
        }
    }

    /// `attachSpokenAlert`: with spoken alerts on, the text to speak and where its audio will be;
    /// synthesis runs in the background (`voice::alerts`).
    fn attach_spoken_alert(
        &self,
        notification: Value,
        event: &crate::agents::Attention,
        workspace_id: &str,
    ) -> Value {
        if !crate::voice::conn::enabled() {
            return notification;
        }
        let alerts = crate::voice::alerts::Alerts::shared();
        if !alerts.available() {
            return notification;
        }
        let workspace = crate::store::registry::load_workspaces(
            &crate::store::Layout::new(&self.home).workspaces_file(),
        )
        .into_iter()
        .find(|w| w.workspace_id == workspace_id)
        .map(|w| w.title.unwrap_or(w.display_name));
        let text = super::notification::spoken_text(
            event.reason,
            event.title.as_deref(),
            workspace.as_deref(),
            event.last_message.as_deref(),
            event.permission.as_ref(),
        );
        let id = uuid::Uuid::new_v4().to_string();
        if !alerts.prepare(&id, &text) {
            return notification;
        }
        super::notification::with_spoken(notification, &id, &text)
    }

    /// Node's queued attention (agents and terminals Node still runs) and plain pushes.
    pub fn node_delivery(self: &Arc<Self>, delivery: &Value) {
        let payload = delivery.get("payload").cloned().unwrap_or(Value::Null);
        let Some(attention) = delivery.get("attention") else {
            self.push(payload);
            return;
        };
        let target = attention
            .get("focusTarget")
            .and_then(|t| serde_json::from_value::<FocusTarget>(t.clone()).ok());
        let eligible = attention
            .get("pushEligible")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(target) = target {
            self.attention(payload, &target, eligible);
        }
    }
}

fn terminal_push_payload(server_id: &str, event: &crate::terminals::TerminalAttention) -> Value {
    let mut data = json!({
        "serverId": server_id,
        "terminalId": event.terminal_id,
        "cwd": event.cwd,
    });
    if !event.workspace_id.is_empty() {
        data["workspaceId"] = json!(event.workspace_id);
    }
    json!({ "title": event.reason.title(), "body": event.name, "data": data })
}

fn terminal_attention_message(
    server_id: &str,
    event: &crate::terminals::TerminalAttention,
    should_notify: bool,
) -> Value {
    let mut payload = json!({
        "serverId": server_id,
        "terminalId": event.terminal_id,
        "cwd": event.cwd,
        "reason": event.reason.as_str(),
        "title": event.reason.title(),
        "body": event.name,
        "shouldNotify": should_notify,
    });
    if !event.workspace_id.is_empty() {
        payload["workspaceId"] = json!(event.workspace_id);
    }
    json!({
        "type": "session",
        "message": { "type": "terminal_attention_required", "payload": payload },
    })
}

impl ConnPush {
    /// Session messages this service owns. `device` is the paired device the connection answers to.
    pub fn intercept(&self, message: &Value, device: Option<&str>) -> Intercept {
        let kind = message.get("type").and_then(Value::as_str).unwrap_or("");
        let service = &self.service;
        match kind {
            "client_heartbeat" => {
                let str_field = |k: &str| {
                    message
                        .get(k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                };
                let presence = ClientPresenceState {
                    app_visible: message
                        .get("appVisible")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    last_activity_at_ms: message
                        .get("lastActivityAt")
                        .and_then(Value::as_str)
                        .and_then(parse_iso_ms),
                    focused_agent_id: str_field("focusedAgentId"),
                    focused_terminal_id: str_field("focusedTerminalId"),
                };
                if let (true, Some(id)) = (presence.app_visible, &presence.focused_terminal_id) {
                    let registry = service
                        .terminals
                        .lock()
                        .unwrap()
                        .as_ref()
                        .and_then(|w| w.upgrade());
                    if let Some(registry) = registry {
                        registry.clear_attention(id);
                    }
                }
                let token = {
                    let mut conns = service.conns.lock().unwrap();
                    let Some(conn) = conns.get_mut(&self.id) else {
                        return Intercept::Forward;
                    };
                    conn.presence = Some(presence);
                    conn.token.clone()
                };
                if let Some(token) = token {
                    service
                        .store
                        .lock()
                        .unwrap()
                        .renew(&token, device, now_ms());
                }
                Intercept::Forward
            }
            "register_push_token" => {
                if let Some(token) = message.get("token").and_then(Value::as_str) {
                    if let Some(conn) = service.conns.lock().unwrap().get_mut(&self.id) {
                        conn.token = Some(token.to_string());
                        conn.device = device.map(str::to_owned);
                    }
                    service.store.lock().unwrap().renew(token, device, now_ms());
                    tracing::info!("Registered push token");
                }
                Intercept::Claimed(None)
            }
            "push.unregister.request" => {
                let token = message.get("token").and_then(Value::as_str).unwrap_or("");
                service.store.lock().unwrap().revoke(token);
                if let Some(conn) = service.conns.lock().unwrap().get_mut(&self.id) {
                    if conn.token.as_deref().map(str::trim) == Some(token.trim()) {
                        conn.token = None;
                    }
                }
                let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
                Intercept::Claimed(Some(json!({ "type": "session", "message": {
                    "type": "push.unregister.response",
                    "payload": { "requestId": request_id },
                }})))
            }
            _ => Intercept::Forward,
        }
    }
}

impl Drop for ConnPush {
    fn drop(&mut self) {
        self.service.conns.lock().unwrap().remove(&self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-pushsvc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn registers_unregisters_and_tracks_presence() {
        let dir = home();
        let service = PushService::new(&dir, "srv".into());
        let conn = service.connect(Box::new(|_| true), Box::new(|| true));
        assert!(matches!(
            conn.intercept(
                &json!({ "type": "register_push_token", "token": "T" }),
                None
            ),
            Intercept::Claimed(None)
        ));
        assert_eq!(service.store.lock().unwrap().active(now_ms()), vec!["T"]);
        assert!(!service.client_active("a"), "connected, but nobody at it");
        let at = super::super::time::format_iso_ms(now_ms());
        assert!(matches!(
            conn.intercept(
                &json!({ "type": "client_heartbeat", "deviceType": "web",
                "focusedAgentId": "a", "lastActivityAt": at, "appVisible": true }),
                None
            ),
            Intercept::Forward
        ));
        assert!(service.client_active("a") && service.client_active("b"));
        // Present and focused: no push, no in-app notice.
        let (conns, recipient) =
            service.attention(json!({}), &FocusTarget::Agent { id: "a".into() }, true);
        assert_eq!((conns.len(), recipient), (1, None));
        let Intercept::Claimed(Some(reply)) = conn.intercept(
            &json!({ "type": "push.unregister.request", "token": "T", "requestId": "r" }),
            None,
        ) else {
            panic!("unregister is claimed")
        };
        assert_eq!(reply["message"]["payload"]["requestId"], "r");
        assert!(service.store.lock().unwrap().active(now_ms()).is_empty());
        drop(conn);
        assert!(service.presence().is_empty());
    }

    /// SVC-28: a mention reaches the phones of the person it names while their app is closed, and
    /// nobody else's; a revoked device's token is gone. Expo is a local stand-in.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_mention_is_pushed_only_to_the_devices_of_its_user() {
        let (tx, mut sent) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let expo = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
            let _ = tx.send(body);
            async { axum::Json(json!({ "data": [] })) }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, expo).await.unwrap() });

        let dir = home();
        let id = |name: &str| format!("crd_push_{name}_{}", uuid::Uuid::new_v4().simple());
        let (phone, tablet, laptop, other) = (id("p"), id("t"), id("l"), id("o"));
        let credentials: Vec<Value> = [&phone, &tablet, &laptop, &other]
            .iter()
            .map(|d| {
                json!({ "id": d, "sha256": d, "createdAt": "t", "name": "Phone",
                "role": "operator", "pairedVia": "code" })
            })
            .collect();
        let file = json!({ "version": 2, "claimedAt": "t", "principals": [
            { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [],
              "credentials": credentials }
        ]});
        std::fs::write(dir.join("principals.json"), file.to_string()).unwrap();
        let identity = crate::identity::IdentityStore::shared(&dir).unwrap();
        identity.sync_file(&dir).unwrap();
        let ada = identity.create_user("Ada").unwrap();
        let bob = identity.create_user("Bob").unwrap();
        for device in [&phone, &tablet, &laptop] {
            identity.assign(device, Some(&ada.id));
        }
        identity.assign(&other, Some(&bob.id));

        let mut service = PushService::new(&dir, "srv".into());
        Arc::get_mut(&mut service).unwrap().expo_url = url;
        let register = |token: &str, device: Option<&str>| {
            let conn = service.connect(Box::new(|_| true), Box::new(|| true));
            conn.intercept(
                &json!({ "type": "register_push_token", "token": token }),
                device,
            );
        };
        register("T-phone", Some(&phone));
        register("T-tablet", Some(&tablet));
        register("T-laptop", Some(&laptop));
        register("T-bob", Some(&other));
        register("T-unknown", None);
        // The laptop's app is connected and shows the mention itself.
        let _open = crate::device_rpc::connect(&laptop);
        service.watch_devices();

        let mention = |user: &str| {
            let m = json!({ "kind": "assign", "sessionId": "agt_1", "excerpt": "please retest",
                "fromUserId": bob.id });
            let _ = crate::device_rpc::events()
                .send(crate::device_rpc::DeviceEvent::Mention(user.to_string(), m));
        };
        let wait = std::time::Duration::from_secs(10);
        mention(&ada.id);
        let got = tokio::time::timeout(wait, sent.recv())
            .await
            .unwrap()
            .unwrap();
        let to: Vec<&str> = got
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["to"].as_str().unwrap())
            .collect();
        assert_eq!(to, ["T-phone", "T-tablet"]);
        assert_eq!(got[0]["title"], "Bob assigned you a task");
        assert_eq!(got[0]["body"], "please retest");
        assert_eq!(got[0]["data"]["agentId"], "agt_1");

        // Nobody has this user id: no fallback. Then the phone is revoked, and only the tablet
        // is left for the next one.
        mention("usr_nobody");
        let _ = crate::device_rpc::events()
            .send(crate::device_rpc::DeviceEvent::Revoked(phone.clone()));
        mention(&ada.id);
        let got = tokio::time::timeout(wait, sent.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got.as_array().unwrap().len(), 1, "{got}");
        assert_eq!(got[0]["to"], "T-tablet");
        let left = service.store.lock().unwrap().active(now_ms());
        assert_eq!(left, ["T-bob", "T-laptop", "T-tablet", "T-unknown"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
