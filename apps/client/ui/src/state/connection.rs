//! One live daemon connection per saved host (ui-next `daemon/store.ts` pool). One host is
//! active: `client()` returns its `DaemonClient`, and the rest of the app talks to that one.
//!
//! Every call into `frogg-client-core` (`DaemonClient::new`, `ws::connect`, requests) lives in
//! this file, so the core's API can grow (auth options, built-in reconnect, relay) with one edit.

use std::cell::RefCell;
use std::collections::HashMap;

use frogg_client_core::protocol::inbound;
#[cfg(target_arch = "wasm32")]
use frogg_client_core::{relay, ws};
use frogg_client_core::{
    ClientConfig, ClientOptions, ConnectOptions, ConnectionState, DaemonClient, ErrorInfo, Event,
    SessionFrame,
};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::agents::{Agents, Session};
use super::hosts::{Host, Hosts};
use super::storage;
use super::ui::Ui;

const CLIENT_ID_KEY: &str = "frogg.clientId";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conn {
    Connecting,
    Online,
    Offline,
}

impl Conn {
    pub fn id(self) -> &'static str {
        match self {
            Conn::Connecting => "connecting",
            Conn::Online => "online",
            Conn::Offline => "offline",
        }
    }
}

/// Live link state of one host.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub conn: Conn,
    /// Reconnect attempt number while connecting; 0 on the first try.
    pub attempt: u32,
    pub server_name: Option<String>,
    pub server_id: Option<String>,
    pub version: Option<String>,
    pub error: Option<String>,
    /// Retries stopped after the host failed to answer [`GIVE_UP_AFTER`] times in a row; only a
    /// user action (Retry, picking the host) dials again.
    pub paused: bool,
    /// Quick retries used since the last drop of a live connection; they don't count toward
    /// [`GIVE_UP_AFTER`].
    pub quick: u32,
    /// Reads as online, but the app was away: a ping is out to see whether the host still answers.
    pub checking: bool,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            conn: Conn::Connecting,
            attempt: 0,
            server_name: None,
            server_id: None,
            version: None,
            error: None,
            paused: false,
            quick: 0,
            checking: false,
        }
    }
}

struct Pooled {
    key: String,
    client: DaemonClient,
    listener: u64,
}

thread_local! {
    static POOL: RefCell<HashMap<String, Pooled>> = RefCell::new(HashMap::new());
    /// SSH host id -> the local tunnel endpoint the shell opened for it this run.
    static SSH_TUNNELS: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    /// Host id -> the latest session-list load; an older load's retries stop when it changes.
    static LOADS: RefCell<HashMap<String, u64>> = RefCell::new(HashMap::new());
}

/// Tries of the first session-list fetch on a connection before waiting for the next reconnect.
const LOAD_TRIES: u32 = 6;

/// Wait before retry `attempt` (1-based) of a failed session-list fetch: 1 s, doubling, 15 s cap.
fn load_retry_ms(attempt: u32) -> u32 {
    1_000u32
        .saturating_mul(1 << attempt.saturating_sub(1).min(4))
        .min(15_000)
}

#[derive(Clone, Copy)]
pub struct Connections {
    /// Link state per host id.
    pub links: RwSignal<HashMap<String, Link>>,
    hosts: Hosts,
    agents: Agents,
    ui: Ui,
}

/// A saved host that won't answer is retried more gently than core's default (1.5 s to 30 s),
/// so a gone host doesn't fill the console with failed handshakes.
const RECONNECT_BASE_MS: u64 = 4_000;
/// A host that drops a live connection (daemon restart) is first retried quickly: 0.5 s, then
/// every second for about 15 s (a daemon restart takes a few seconds, and doubling past 1 s left
/// the client up to 4 s behind a daemon that was already back), then the gentle backoff above.
const QUICK_RETRIES: u32 = 16;
const QUICK_RETRY_MAX_MS: u64 = 1_000;
const RECONNECT_MAX_MS: u64 = 300_000;
/// Consecutive failed dials (first try included) before retries stop until the user asks.
pub const GIVE_UP_AFTER: u32 = 5;

/// The daemon behind a page its web client served.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Served {
    endpoint: String,
    tls: bool,
    label: Option<String>,
}

/// The daemon's web UI server (`web_ui_server.rs`) runs on its own port and injects
/// `window.__FROGG_INITIAL_DAEMON_CONNECTION__ = { listen: "host:daemonPort", useTls, label }`
/// into the page.
fn served() -> Option<Served> {
    let window = web_sys::window()?;
    let hint = js_sys::Reflect::get(&window, &"__FROGG_INITIAL_DAEMON_CONNECTION__".into()).ok()?;
    if !hint.is_object() {
        return None;
    }
    let get = |key: &str| js_sys::Reflect::get(&hint, &key.into()).ok();
    let location = window.location();
    served_from(
        &get("listen")?.as_string()?,
        get("useTls").and_then(|v| v.as_bool()) == Some(true),
        get("label").and_then(|v| v.as_string()),
        location.protocol().is_ok_and(|p| p == "https:"),
        &location.host().unwrap_or_default(),
    )
}

/// A page on https can only open wss. When the daemon could not tell (a proxy it does not
/// trust ended TLS), its own port speaks none, so the way back is the page's own address.
fn served_from(
    listen: &str,
    tls: bool,
    label: Option<String>,
    page_https: bool,
    page_host: &str,
) -> Option<Served> {
    let label = label.filter(|l| !l.trim().is_empty());
    let endpoint = if page_https && !tls && !page_host.is_empty() {
        if page_host
            .rsplit(':')
            .next()
            .is_some_and(|p| p.parse::<u16>().is_ok())
        {
            page_host.to_owned()
        } else {
            format!("{page_host}:443")
        }
    } else {
        listen.trim().to_owned()
    };
    (!endpoint.is_empty()).then_some(Served {
        endpoint,
        tls: tls || page_https,
        label,
    })
}

/// Whether the active host is the one whose web client served this page.
pub fn served_by_active_host() -> bool {
    let active = crate::state::get().hosts.active_id.get_untracked();
    let host = active.and_then(|id| crate::state::get().hosts.find_untracked(&id));
    served()
        .zip(host)
        .is_some_and(|(served, host)| served.endpoint == host.endpoint)
}

/// Where the sign-in page (`web_login.html`) leaves the credential it was given.
const WEB_LOGIN_KEY: &str = "frogg.web-login";

/// Reads that credential, once.
fn take_web_login() -> Option<Value> {
    let store = web_sys::window()?.session_storage().ok()??;
    let text = store.get_item(WEB_LOGIN_KEY).ok()??;
    let _ = store.remove_item(WEB_LOGIN_KEY);
    serde_json::from_str(&text).ok()
}

/// Signs in as the sign-in page does, and loads the page again to connect with the credential.
/// `Err` has the refusal's status; none when the daemon can't be reached.
pub async fn web_sign_in(username: &str, password: &str) -> Result<(), Option<u16>> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let window = web_sys::window().ok_or(None)?;
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    let body = serde_json::json!({ "username": username, "password": password });
    init.set_body(&body.to_string().into());
    let request = web_sys::Request::new_with_str_and_init("/login", &init).map_err(|_| None)?;
    let _ = request.headers().set("Content-Type", "application/json");
    let reply = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| None)?;
    let reply: web_sys::Response = reply.dyn_into().map_err(|_| None)?;
    if reply.status() != 201 {
        return Err(Some(reply.status()));
    }
    let text = JsFuture::from(reply.text().map_err(|_| None)?)
        .await
        .ok()
        .and_then(|t| t.as_string())
        .ok_or(None)?;
    if let Ok(Some(store)) = window.session_storage() {
        let _ = store.set_item(WEB_LOGIN_KEY, &text);
    }
    window.location().reload().map_err(|_| None)
}

/// Whether the page comes from a sandbox: `guest` in its connection hint, else by what only a
/// sandbox does. It has a sign-in, which a browser holding its cookie is sent past, and no
/// pairing page.
async fn page_is_sandbox() -> bool {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let Some(window) = web_sys::window() else {
        return false;
    };
    let hint = js_sys::Reflect::get(&window, &"__FROGG_INITIAL_DAEMON_CONNECTION__".into());
    let said = hint.and_then(|h| js_sys::Reflect::get(&h, &"guest".into()));
    if let Some(said) = said.ok().and_then(|v| v.as_bool()) {
        return said;
    }
    let get = |path: &'static str| {
        let sent = window.fetch_with_str(path);
        async move {
            let reply = JsFuture::from(sent).await.ok()?;
            reply.dyn_into::<web_sys::Response>().ok()
        }
    };
    match get("/login").await {
        Some(r) if r.redirected() => get("/pair").await.is_some_and(|r| r.status() == 404),
        _ => false,
    }
}

/// The host a sign-in on its web client leads to.
fn signed_in_host(served: &Served, login: &Value) -> Option<Host> {
    let text = |key: &str| {
        login
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    };
    let name = served.label.clone();
    let name = name.unwrap_or_else(|| host_name_of(&served.endpoint));
    let mut host = Host::new(name, served.endpoint.clone());
    host.tls = Some(served.tls);
    host.password = Some(text("credential")?.to_owned());
    host.server_id = text("serverId").map(str::to_owned);
    host.fingerprint = text("fingerprint").map(str::to_owned);
    host.role = text("role").map(str::to_owned);
    Some(host)
}

fn host_name_of(endpoint: &str) -> String {
    endpoint
        .rsplit_once(':')
        .map_or(endpoint, |(host, _)| host)
        .to_owned()
}

fn page_origin() -> Option<String> {
    let location = web_sys::window()?.location();
    let protocol = location.protocol().ok()?;
    if protocol != "http:" && protocol != "https:" {
        return None;
    }
    let host = location.host().ok()?;
    (!host.starts_with("localhost:1420") && !host.starts_with("tauri.localhost")).then_some(host)
}

/// `?daemon=host:port`, when given (desktop shell, dev).
fn query_endpoint() -> Option<String> {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
        .and_then(|p| p.get("daemon"))
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
        .map(|q| {
            q.trim_start_matches("ws://")
                .trim_start_matches("wss://")
                .trim_end_matches("/ws")
                .to_owned()
        })
}

/// The daemon address the page already knows: `?daemon=`, else the active direct host's
/// endpoint. Prefills forms that need a host address (pair by code).
pub fn known_endpoint() -> Option<String> {
    query_endpoint().or_else(|| {
        crate::state::get()
            .hosts
            .active_id
            .get_untracked()
            .and_then(|id| crate::state::get().hosts.find_untracked(&id))
            .filter(|h| !h.is_relay())
            .map(|h| h.endpoint)
    })
}

/// True when `GET /api/health` on the page's origin answers JSON, i.e. a daemon served the page.
#[cfg(target_arch = "wasm32")]
async fn origin_is_daemon() -> bool {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let Some(window) = web_sys::window() else {
        return false;
    };
    let Ok(response) = JsFuture::from(window.fetch_with_str("/api/health")).await else {
        return false;
    };
    let Ok(response) = response.dyn_into::<web_sys::Response>() else {
        return false;
    };
    if !response.ok() {
        return false;
    }
    let Ok(text) = response.text() else {
        return false;
    };
    let text = JsFuture::from(text)
        .await
        .ok()
        .and_then(|t| t.as_string())
        .unwrap_or_default();
    serde_json::from_str::<Value>(&text).is_ok_and(|v| v.is_object())
}

#[cfg(not(target_arch = "wasm32"))]
async fn origin_is_daemon() -> bool {
    false
}

/// What `Connections::start` dials at startup.
#[derive(Debug, PartialEq, Eq)]
enum StartPlan {
    /// Nothing known: dial nothing.
    Idle,
    /// The saved active host (or first saved host).
    Saved,
    /// An explicitly named endpoint (`?daemon=`, set by the desktop shell or a dev URL).
    Dial(String),
    /// The page's origin, dialled only if `/api/health` shows a daemon served the page.
    ProbeOrigin(String),
}

fn start_plan(saved: bool, named: Option<String>, origin: Option<String>) -> StartPlan {
    if saved {
        StartPlan::Saved
    } else if let Some(n) = named {
        StartPlan::Dial(n)
    } else if let Some(o) = origin {
        StartPlan::ProbeOrigin(o)
    } else {
        StartPlan::Idle
    }
}

pub fn client_id() -> String {
    storage::get(CLIENT_ID_KEY).unwrap_or_else(|| {
        let id = format!(
            "rs-{:012x}",
            (js_sys::Math::random() * 2f64.powi(48)) as u64
        );
        storage::set(CLIENT_ID_KEY, &id);
        id
    })
}

fn new_client() -> DaemonClient {
    DaemonClient::with_options(
        client_config(),
        ClientOptions {
            reconnect_base_delay_ms: RECONNECT_BASE_MS,
            reconnect_max_delay_ms: RECONNECT_MAX_MS,
            reconnect_fast_retries: QUICK_RETRIES,
            reconnect_fast_base_delay_ms: 500,
            reconnect_fast_max_delay_ms: QUICK_RETRY_MAX_MS,
            ..ClientOptions::default()
        },
    )
}

/// Picking a host redials it only when it is offline; a connecting or online host is left be.
pub fn retry_on_pick(link: &Link) -> bool {
    link.conn == Conn::Offline
}

fn client_config() -> ClientConfig {
    ClientConfig {
        client_id: client_id(),
        client_type: inbound::HelloClientType::Browser,
        app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        device_name: Some(crate::native::device_label()),
        platform: Some(crate::native::platform().wire().to_owned()),
        sign_public_key: signing_key().map(|k| k.public_key_b64()),
    }
}

/// This install's device signing key (`core/identity.rs`), sent in every hello so each
/// daemon registers it without a pairing step.
pub fn signing_key() -> Option<frogg_client_core::identity::SigningKey> {
    #[cfg(target_arch = "wasm32")]
    {
        frogg_client_core::identity::SigningKey::load_or_create(
            &frogg_client_core::storage::LocalStorage,
        )
        .ok()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Opens the transport for `host`: a direct socket, or the relay with E2EE. The core owns the
/// lifecycle from here (reconnect with backoff, heartbeat, server-id pinning).
fn dial(client: &DaemonClient, host: &Host) -> Result<(), String> {
    let options = ConnectOptions {
        password: host.password.clone().filter(|p| !p.is_empty()),
        token: None,
    };
    if let Some(relay_info) = &host.relay {
        let server_id = host
            .server_id
            .clone()
            .ok_or_else(|| "relay host has no server id".to_owned())?;
        #[cfg(target_arch = "wasm32")]
        return relay::connect(
            client,
            &relay::RelayTarget {
                endpoint: host.endpoint.clone(),
                use_tls: host.tls.unwrap_or(true),
                server_id,
                daemon_public_key_b64: relay_info.daemon_public_key_b64.clone(),
            },
            options,
        );
        #[cfg(not(target_arch = "wasm32"))]
        return {
            let _ = (client, relay_info, server_id, options);
            Err("no WebSocket off wasm32".into())
        };
    }
    client.set_expected_server_id(host.server_id.clone());
    #[cfg(target_arch = "wasm32")]
    return ws::connect(client, &host.url(), options);
    // Native builds (unit tests) have no browser socket.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = options;
        Err("no WebSocket off wasm32".into())
    }
}

impl Connections {
    pub fn init(hosts: Hosts, agents: Agents, ui: Ui) -> Self {
        let this = Self {
            links: RwSignal::new(HashMap::new()),
            hosts,
            agents,
            ui,
        };
        // Keep one connection per saved host; drop those of forgotten hosts.
        Effect::new(move |_| {
            let list = hosts.hosts.get();
            this.sync(&list);
        });
        this
    }

    /// Connects the saved active host, the explicitly named `?daemon=` host, or the page's origin
    /// when a daemon served it. Nothing else is dialled: a plain web page on 127.0.0.1 must not
    /// probe this machine's daemon (#149); the user pairs or adds a host instead.
    pub fn start(&self) {
        let served = served();
        if let Some(served) = &served {
            self.adopt_served(served);
        }
        let saved = self.hosts.hosts.with_untracked(|h| !h.is_empty());
        match start_plan(saved, query_endpoint(), page_origin()) {
            StartPlan::Idle => {}
            StartPlan::Saved => {
                if let Some(host) = self.hosts.active_or_first() {
                    self.activate(&host.id);
                }
            }
            StartPlan::Dial(endpoint) => {
                let host = self.hosts.active_or_default(&endpoint);
                self.activate(&host.id);
            }
            StartPlan::ProbeOrigin(origin) => {
                // Only save the page's origin as a host when a daemon actually served the bundle.
                let this = *self;
                spawn_local(async move {
                    if origin_is_daemon().await {
                        let host = this.hosts.active_or_default(&origin);
                        this.activate(&host.id);
                    }
                });
            }
        }
    }

    /// Points this browser at the daemon whose web client served the page: signed in with what
    /// the sign-in page left, else by address (the host's page then asks to pair).
    fn adopt_served(&self, served: &Served) {
        if let Some(host) = take_web_login().and_then(|login| signed_in_host(served, &login)) {
            let host = self.hosts.upsert(host);
            super::guest::ask(&host.id);
            self.hosts.active_id.set(Some(host.id));
            return;
        }
        let known = self.hosts.hosts.with_untracked(|hosts| {
            hosts
                .iter()
                .find(|h| !h.is_relay() && h.endpoint == served.endpoint)
                .cloned()
        });
        // Without a credential it will be refused: whether as a sandbox is found out first.
        let ask = |host: &Host| {
            if host.password.is_none() {
                super::guest::ask(&host.id);
            }
        };
        if let Some(host) = &known {
            ask(host);
        }
        match known {
            // Saved before the page said so, or by hand: a page on https cannot use plain ws.
            Some(host) if served.tls && host.tls != Some(true) => {
                self.hosts.update(&host.id, |h| h.tls = Some(true));
            }
            Some(_) => {}
            None if self.hosts.hosts.with_untracked(|h| h.is_empty()) => {
                let name = served.label.clone();
                let name = name.unwrap_or_else(|| host_name_of(&served.endpoint));
                let mut host = Host::new(name, served.endpoint.clone());
                host.tls = Some(served.tls);
                let host = self.hosts.add(host);
                ask(&host);
                self.hosts.active_id.set(Some(host.id));
            }
            None => {}
        }
    }

    fn is_served(&self, host_id: &str) -> bool {
        served()
            .zip(self.hosts.find_untracked(host_id))
            .is_some_and(|(served, host)| served.endpoint == host.endpoint)
    }

    /// The active host's client, when it has one.
    pub fn client(&self) -> Option<DaemonClient> {
        let id = self.hosts.active_id.get_untracked()?;
        self.client_of(&id)
    }

    pub fn client_of(&self, host_id: &str) -> Option<DaemonClient> {
        POOL.with(|p| p.borrow().get(host_id).map(|x| x.client.clone()))
    }

    /// Link state of a host (reactive).
    #[track_caller]
    pub fn link(&self, host_id: &str) -> Link {
        self.links
            .with(|l| l.get(host_id).cloned())
            .unwrap_or_else(|| Link {
                conn: Conn::Offline,
                ..Link::default()
            })
    }

    /// Link state of the active host (reactive).
    #[track_caller]
    pub fn active_link(&self) -> Link {
        match self.hosts.active_id.get() {
            Some(id) => self.link(&id),
            None => Link {
                conn: Conn::Offline,
                ..Link::default()
            },
        }
    }

    /// [`Self::active_link`] for component setup and handlers (no tracking context).
    pub fn active_link_untracked(&self) -> Link {
        match self.hosts.active_id.get_untracked() {
            Some(id) => self
                .links
                .with_untracked(|l| l.get(&id).cloned())
                .unwrap_or_else(|| Link {
                    conn: Conn::Offline,
                    ..Link::default()
                }),
            None => Link {
                conn: Conn::Offline,
                ..Link::default()
            },
        }
    }

    /// Makes a saved host the active one; asking for the active (or an offline) host redials it.
    pub fn activate(&self, host_id: &str) {
        let Some(host) = self.hosts.find_untracked(host_id) else {
            return;
        };
        let previous = self.hosts.active_id.get_untracked();
        let same = previous.as_deref() == Some(host_id);
        if !same {
            self.ui.reset_for_host_switch();
        }
        self.hosts.active_id.set(Some(host_id.to_owned()));
        let offline = self.link_untracked(host_id).conn == Conn::Offline;
        let changed = POOL.with(|p| {
            p.borrow()
                .get(host_id)
                .map(|x| x.key != host.route_key())
                .unwrap_or(true)
        });
        if same || offline || changed {
            self.close(host_id);
            self.open(&host);
        }
    }

    /// Opens a connection to a saved host without making it active (a deep link checking it
    /// first); a host already pooled keeps its connection.
    pub fn ensure_dialed(&self, host_id: &str) {
        if self.client_of(host_id).is_some() {
            return;
        }
        if let Some(host) = self.hosts.find_untracked(host_id) {
            self.open(&host);
        }
    }

    /// One immediate dial of an offline host, for a user picking it (New Agent's host select)
    /// rather than opening Hosts. Adds no loop: a host that stopped retrying stays stopped when
    /// this dial fails too, and one still backing off keeps the core's schedule. Returns whether
    /// a dial went out.
    pub fn retry_once(&self, host_id: &str) -> bool {
        if !retry_on_pick(&self.link_untracked(host_id)) {
            return false;
        }
        let Some(client) = self.client_of(host_id) else {
            return false;
        };
        client.connect();
        true
    }

    pub fn link_untracked(&self, host_id: &str) -> Link {
        self.links
            .with_untracked(|l| l.get(host_id).cloned())
            .unwrap_or_default()
    }

    fn set_link(&self, host_id: &str, f: impl FnOnce(&mut Link)) {
        self.links
            .update(|l| f(l.entry(host_id.to_owned()).or_default()));
    }

    fn sync(&self, hosts: &[Host]) {
        let open: Vec<String> = POOL.with(|p| p.borrow().keys().cloned().collect());
        for id in open {
            match hosts.iter().find(|h| h.id == id) {
                None => {
                    self.close(&id);
                    if SSH_TUNNELS.with(|t| t.borrow_mut().remove(&id)).is_some() {
                        spawn_local(async move { crate::native::ssh::tunnel_close(&id).await });
                    }
                }
                Some(h) => {
                    let stale = POOL.with(|p| {
                        p.borrow()
                            .get(&id)
                            .map(|x| x.key != h.route_key())
                            .unwrap_or(false)
                    });
                    // A pinned serverId alone doesn't need a new socket.
                    if stale && !self.only_pin_changed(&id, h) {
                        self.close(&id);
                        self.open(h);
                    }
                }
            }
        }
        for h in hosts {
            if POOL.with(|p| !p.borrow().contains_key(&h.id)) {
                self.open(h);
            }
        }
    }

    fn only_pin_changed(&self, id: &str, h: &Host) -> bool {
        let mut unpinned = h.clone();
        unpinned.server_id = None;
        let key = POOL.with(|p| p.borrow().get(id).map(|x| x.key.clone()));
        if key.as_deref() == Some(unpinned.route_key().as_str()) {
            POOL.with(|p| {
                if let Some(x) = p.borrow_mut().get_mut(id) {
                    x.key = h.route_key();
                }
            });
            true
        } else {
            false
        }
    }

    fn close(&self, host_id: &str) {
        let gone = POOL.with(|p| p.borrow_mut().remove(host_id));
        if let Some(x) = gone {
            x.client.unsubscribe(x.listener);
            x.client.close();
        }
        self.links.update(|l| {
            l.remove(host_id);
        });
        self.agents.drop_host(host_id);
    }

    fn open(&self, host: &Host) {
        // A theme preview's host is made up.
        if super::preview::on() {
            return;
        }
        let client = new_client();
        let host_id = host.id.clone();
        let this = *self;
        let listener = {
            let host_id = host_id.clone();
            client.subscribe(move |event| this.on_event(&host_id, event))
        };
        POOL.with(|p| {
            p.borrow_mut().insert(
                host_id.clone(),
                Pooled {
                    key: host.route_key(),
                    client: client.clone(),
                    listener,
                },
            )
        });
        self.set_link(&host_id, |l| *l = Link::default());
        self.redial(&host_id);
    }

    /// Hands the host to the core's transport; the core reconnects from then on (the only
    /// reconnect loop).
    fn redial(&self, host_id: &str) {
        let Some(host) = self.hosts.find_untracked(host_id) else {
            return;
        };
        let Some(client) = self.client_of(host_id) else {
            return;
        };
        if host.ssh.is_some() && !self.ssh_ready(&host) {
            return;
        }
        if let Err(e) = dial(&client, &host) {
            self.set_link(host_id, |l| {
                l.conn = Conn::Offline;
                l.error = Some(e);
            });
        }
    }

    /// SSH hosts (#126) dial the local tunnel the shell opens for them. True when this run's
    /// tunnel is the saved endpoint; otherwise opens it, saves its endpoint (the route change
    /// reconnects) and returns false.
    fn ssh_ready(&self, host: &Host) -> bool {
        let Some(target) = host.ssh.clone() else {
            return true;
        };
        let id = host.id.clone();
        if SSH_TUNNELS.with(|t| t.borrow().get(&id) == Some(&host.endpoint)) {
            return true;
        }
        self.set_link(&id, |l| {
            l.conn = Conn::Connecting;
            l.error = None;
        });
        let this = *self;
        spawn_local(async move {
            match crate::native::ssh::tunnel_open(&id, &target).await {
                Ok(endpoint) => {
                    SSH_TUNNELS.with(|t| t.borrow_mut().insert(id.clone(), endpoint.clone()));
                    let saved = this.hosts.find_untracked(&id).map(|h| h.endpoint);
                    if saved.as_deref() == Some(endpoint.as_str()) {
                        this.redial(&id);
                    } else {
                        this.hosts.update(&id, |h| h.endpoint = endpoint);
                    }
                }
                Err(e) => this.set_link(&id, |l| {
                    l.conn = Conn::Offline;
                    l.error = Some(format!("SSH tunnel: {e}"));
                }),
            }
        });
        false
    }

    fn pooled(&self) -> Vec<(String, DaemonClient)> {
        POOL.with(|p| {
            p.borrow()
                .iter()
                .map(|(id, x)| (id.clone(), x.client.clone()))
                .collect()
        })
    }

    /// Background grace ran out (`state::background`): closes every host's socket. Not a failure:
    /// the links read as plainly offline, and [`Self::resume_all`] dials them again.
    pub fn suspend_all(&self) {
        for (id, client) in self.pooled() {
            client.disconnect();
            self.set_link(&id, |l| {
                l.conn = Conn::Offline;
                l.attempt = 0;
                l.quick = 0;
                l.paused = false;
                l.error = None;
            });
        }
    }

    /// Back in the foreground: dials every host that isn't online now, skipping any backoff or
    /// give-up. With `probe`, also pings the online ones and redials those that don't answer
    /// (a socket the OS froze can still read as connected).
    pub fn resume_all(&self, probe: bool) {
        for (id, client) in self.pooled() {
            if client.state() != ConnectionState::Connected {
                self.redial_now(&id, &client);
            } else if probe {
                let this = *self;
                self.set_link(&id, |l| l.checking = true);
                spawn_local(async move {
                    let probe_ms = Some(super::background::PROBE_TIMEOUT_MS);
                    let dead = client.measure_latency(probe_ms).await.is_err();
                    if !this.client_of(&id).is_some_and(|c| c.same_as(&client)) {
                        return;
                    }
                    this.set_link(&id, |l| l.checking = false);
                    if dead {
                        this.redial_now(&id, &client);
                    }
                });
            }
        }
    }

    /// Dials a host that isn't online now, for a user asking to. Unlike [`Self::activate`] it
    /// keeps the host's sessions on screen.
    pub fn retry_now(&self, host_id: &str) {
        if let Some(client) = self.client_of(host_id) {
            if client.state() != ConnectionState::Connected {
                self.redial_now(host_id, &client);
            }
        }
    }

    fn redial_now(&self, host_id: &str, client: &DaemonClient) {
        client.disconnect();
        // Reset after the disconnect's own state event, so the dial isn't counted as a retry.
        self.set_link(host_id, |l| {
            l.conn = Conn::Connecting;
            l.attempt = 0;
            l.quick = 0;
            l.paused = false;
            l.error = None;
        });
        self.redial(host_id);
    }

    fn on_event(&self, host_id: &str, event: &Event) {
        match event {
            Event::State(ConnectionState::Connecting) => self.set_link(host_id, |l| {
                // A dial after a drop is a retry.
                if l.conn == Conn::Offline {
                    l.attempt += 1;
                }
                l.conn = Conn::Connecting;
                l.paused = false;
            }),
            // Connected means server_info arrived.
            Event::State(ConnectionState::Connected) => self.on_connected(host_id),
            Event::State(ConnectionState::Disconnected) => {
                let error = self
                    .client_of(host_id)
                    .and_then(|c| match c.last_error_info() {
                        Some(ErrorInfo::PairingRequired { reason, .. }) => {
                            Some(format!("pairing required: {reason}"))
                        }
                        Some(ErrorInfo::ServerIdentityMismatch { .. }) => {
                            Some("a different daemon answered".into())
                        }
                        None => c.last_error(),
                    });
                // Synchronous with the core's reconnect decision: turning reconnect off here makes
                // this drop the last dial until the user asks again.
                // A quick retry follows a drop of a live connection; it isn't a dead-host strike.
                let quick = self
                    .client_of(host_id)
                    .is_some_and(|c| c.fast_retry_pending());
                let link = self.link_untracked(host_id);
                let give_up =
                    !quick && link.attempt.saturating_sub(link.quick) + 1 >= GIVE_UP_AFTER;
                if give_up {
                    if let Some(c) = self.client_of(host_id) {
                        c.set_reconnect_enabled(false);
                    }
                }
                // Refused where the page came from: a sandbox asks for its login, never to pair.
                let refused = error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("pairing required"));
                if refused && self.is_served(host_id) {
                    let id = host_id.to_owned();
                    spawn_local(async move {
                        if super::guest::known(&id) || page_is_sandbox().await {
                            super::guest::signed_out(&id);
                        }
                        super::guest::answered(&id);
                    });
                } else {
                    super::guest::answered(host_id);
                }
                self.set_link(host_id, |l| {
                    l.conn = Conn::Offline;
                    l.error = error;
                    l.paused = give_up;
                    if quick {
                        l.quick += 1;
                    }
                });
            }
            Event::State(ConnectionState::Idle) => {}
            Event::Session(frame) => self.on_frame(host_id, frame),
        }
    }

    fn on_frame(&self, host_id: &str, frame: &SessionFrame) {
        match frame.kind.as_str() {
            "agent_update" | "agent_deleted" => {
                if let Ok(p) = frame.payload::<Value>() {
                    self.agents.apply_push(host_id, &frame.kind, &p);
                }
            }
            // From any host, not only the one on screen.
            "mention.new" => {
                if let Ok(p) = frame.payload::<Value>() {
                    crate::native::alerts::mention(host_id, &p);
                }
            }
            // The daemon pushes the providers snapshot whenever a provider settles (after a
            // restart they all start out probing); keep the active host's copy current.
            "providers_snapshot_update"
                if self.hosts.active_id.get_untracked().as_deref() == Some(host_id) =>
            {
                if let Ok(p) = frame.payload::<Value>() {
                    super::config::get().apply_snapshot_push(p);
                }
            }
            _ => {}
        }
    }

    fn on_connected(&self, host_id: &str) {
        let info = self.client_of(host_id).and_then(|c| c.server_info());
        let name = info
            .as_ref()
            .and_then(|i| i.hostname_str())
            .map(str::to_owned);
        super::guest::note(host_id, info.as_ref().map(|i| &i.raw));
        let server_id = info.as_ref().map(|i| i.server_id.clone());
        let version = info
            .as_ref()
            .and_then(|i| i.version_str())
            .map(str::to_owned);
        self.set_link(host_id, |l| {
            l.conn = Conn::Online;
            l.attempt = 0;
            l.quick = 0;
            l.error = None;
            l.server_name = name.clone();
            l.server_id = server_id.clone();
            l.version = version;
        });
        self.hosts.mark_online(host_id);
        self.load_sessions(host_id);
        let Some(saved) = self.hosts.find_untracked(host_id) else {
            return;
        };
        // A host saved by address alone learns which daemon it is, and takes its name.
        if saved.server_id.is_none() && server_id.is_some() {
            self.hosts.update(host_id, |h| h.server_id = server_id);
        }
        if saved.restored == Some(true) {
            self.own_credential(&saved);
        }
        if let Some(name) = name {
            let placeholder = saved.name == saved.endpoint.split(':').next().unwrap_or_default()
                || saved.server_id.as_deref() == Some(saved.name.as_str());
            if placeholder && saved.name != name {
                self.hosts.rename(host_id, &name);
            }
        }
    }

    /// Exchanges a credential that came with another device's backup for one of this device's own
    /// (`device.separate`), so the host tells the two apart. The new one reconnects. Tried again
    /// on the next connection when it fails, and once an older daemon is updated.
    fn own_credential(&self, saved: &Host) {
        let Some(client) = self
            .client_of(&saved.id)
            .filter(|c| c.has_feature("userProfilesV5"))
        else {
            return;
        };
        let Some(key) = signing_key() else { return };
        let (hosts, id, copied) = (self.hosts, saved.id.clone(), saved.password.clone());
        leptos::task::spawn_local(async move {
            let fields = serde_json::json!({
                "signPublicKey": key.public_key_b64(),
                "deviceName": crate::native::device_label(),
            });
            let Ok(answer) = super::config::ns(&client, "device.separate.request", fields).await
            else {
                return;
            };
            let own = answer["credential"].as_str().map(str::to_owned);
            hosts.update(&id, |h| {
                // Paired again meanwhile: that credential is its own already.
                if h.password == copied {
                    h.password = own.or(copied);
                }
                h.restored = None;
            });
        });
    }

    /// Loads the host's session list after a (re)connect. A failed fetch is retried while the
    /// same connection stays up: after a reload the first fetch can fail or time out behind a
    /// resumed session's backlog, and giving up left the list empty until the next reconnect.
    fn load_sessions(&self, host_id: &str) {
        let Some(client) = self.client_of(host_id) else {
            return;
        };
        let generation = LOADS.with(|l| {
            let mut l = l.borrow_mut();
            let g = l.entry(host_id.to_owned()).or_insert(0);
            *g += 1;
            *g
        });
        let this = *self;
        let host_id = host_id.to_owned();
        spawn_local(async move {
            let request = inbound::FetchAgentsRequest {
                request_id: String::new(),
                scope: None,
                filter: None,
                sort: None,
                page: Some(inbound::FetchAgentsRequestPage {
                    limit: 200,
                    cursor: None,
                }),
                subscribe: Some(inbound::FetchAgentsRequestSubscribe {
                    subscription_id: None,
                }),
                sync: None,
            };
            // Still this load's connection: not replaced, not reloaded since, and up.
            let current = || {
                LOADS.with(|l| l.borrow().get(&host_id).copied()) == Some(generation)
                    && this.client_of(&host_id).is_some_and(|c| {
                        c.same_as(&client) && c.state() == ConnectionState::Connected
                    })
            };
            let mut attempt = 0;
            let page = loop {
                attempt += 1;
                match client.fetch_agents_with(&request).await {
                    Ok(page) => break page,
                    Err(e) => {
                        leptos::logging::warn!(
                            "sessions on {host_id}: fetch {attempt}/{LOAD_TRIES} failed: {e}"
                        );
                        if attempt >= LOAD_TRIES || !current() {
                            return;
                        }
                        crate::plugins::sandbox::sleep(load_retry_ms(attempt) as i32).await;
                        if !current() {
                            return;
                        }
                    }
                }
            };
            let Ok(payload) = serde_json::to_value(&page) else {
                return;
            };
            // Ignore an answer from a connection that was replaced (or reloaded) meanwhile.
            if !current() {
                return;
            }
            let mut sessions = HashMap::new();
            for e in payload
                .get("entries")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let Some(s) = e
                    .get("agent")
                    .and_then(|a| Session::from_entry(a, e.get("project")))
                else {
                    continue;
                };
                if s.agent.archived_at.is_none() {
                    sessions.insert(s.agent.id.clone(), s);
                }
            }
            this.agents.replace_host(&host_id, sessions);
        });
    }
}

#[cfg(test)]
mod start_tests {
    use super::{served_from, start_plan, StartPlan};

    #[test]
    fn a_page_on_https_connects_over_tls() {
        let at = |tls, https, page: &str| {
            let s = served_from("box.example:9999", tls, None, https, page).unwrap();
            (s.endpoint, s.tls)
        };
        assert_eq!(
            at(false, false, "box.example:9998"),
            ("box.example:9999".into(), false)
        );
        assert_eq!(
            at(true, true, "box.example"),
            ("box.example:9999".into(), true)
        );
        // The daemon did not trust the proxy: back through the page's own address.
        assert_eq!(
            at(false, true, "box.example"),
            ("box.example:443".into(), true)
        );
        assert_eq!(
            at(false, true, "box.example:8443"),
            ("box.example:8443".into(), true)
        );
        assert_eq!(served_from(" ", false, None, false, ""), None);
    }

    #[test]
    fn nothing_known_dials_nothing() {
        // A page served on 127.0.0.1 by a plain file server must not probe 127.0.0.1:9969 (#149).
        assert_eq!(start_plan(false, None, None), StartPlan::Idle);
    }

    #[test]
    fn saved_hosts_win() {
        assert_eq!(
            start_plan(true, Some("a:1".into()), Some("b:2".into())),
            StartPlan::Saved
        );
    }

    #[test]
    fn named_host_is_dialled() {
        assert_eq!(
            start_plan(
                false,
                Some("127.0.0.1:6791".into()),
                Some("127.0.0.1:8080".into())
            ),
            StartPlan::Dial("127.0.0.1:6791".into())
        );
    }

    #[test]
    fn origin_is_only_probed() {
        assert_eq!(
            start_plan(false, None, Some("127.0.0.1:8080".into())),
            StartPlan::ProbeOrigin("127.0.0.1:8080".into())
        );
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    #[test]
    fn session_load_retries_back_off_to_a_cap() {
        let waits: Vec<u32> = (1..=LOAD_TRIES).map(load_retry_ms).collect();
        assert_eq!(waits, [1_000, 2_000, 4_000, 8_000, 15_000, 15_000]);
        assert_eq!(load_retry_ms(40), 15_000, "no overflow on a long run");
        // Every try fits well inside one reconnect grace (90 s on the daemon).
        assert!(waits[..LOAD_TRIES as usize - 1].iter().sum::<u32>() < 90_000);
    }

    #[test]
    fn picking_redials_only_an_offline_host() {
        let offline = Link {
            conn: Conn::Offline,
            ..Link::default()
        };
        assert!(retry_on_pick(&offline));
        assert!(retry_on_pick(&Link {
            paused: true,
            ..offline.clone()
        }));
        assert!(!retry_on_pick(&Link::default()), "already connecting");
        assert!(!retry_on_pick(&Link {
            conn: Conn::Online,
            ..Link::default()
        }));
    }
}
