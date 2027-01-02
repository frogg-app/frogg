//! The web client's own HTTP server, on its own port beside the daemon's: a port of
//! `server/web-ui-server.ts` and `handleWebUiRequest` (daemon-session.ts).
//!
//! It serves the bundled web app and nothing else: the page connects to the daemon's port for
//! everything it does. Loopback by default; the owner picks an interface (or every interface)
//! from the app. Settings persist in `config.json` under `features.webUi`. With a password set,
//! nothing is served until the browser signs in (`web_login.rs`).

use std::future::Future;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::web_login;

pub const DEFAULT_HOST: &str = "127.0.0.1";
const ALL_INTERFACES: &str = "0.0.0.0";

pub fn claims(kind: &str) -> bool {
    kind.starts_with("daemon.web_ui.") && kind.ends_with(".request")
}

/// What runs ahead of the file: the first-run claim page, when the daemon is unclaimed.
pub type Gate = Arc<
    dyn Fn(SocketAddr, HeaderMap) -> Pin<Box<dyn Future<Output = Option<Response>> + Send>>
        + Send
        + Sync,
>;

/// Whether the browser asked over https, going by a trusted proxy that ends TLS here.
pub type IsHttps = Arc<dyn Fn(SocketAddr, &HeaderMap) -> bool + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub start_on_launch: bool,
    pub host: String,
    /// scrypt hash of the web client's own password; none: no sign-in page.
    pub password_hash: Option<String>,
}

pub struct Options {
    pub home: PathBuf,
    pub dist_dir: Option<PathBuf>,
    pub port: u16,
    pub daemon_port: u16,
    pub label: String,
    pub settings: Settings,
    /// Set by the daemon's environment or command line, so the app cannot change it.
    pub start_on_launch_pinned: bool,
    pub gate: Option<Gate>,
    pub is_https: Option<IsHttps>,
    /// Signs browsers in; without it a password cannot be set.
    pub login: Option<web_login::Hooks>,
    /// Overrides the host's interfaces (tests).
    pub interfaces: Option<Vec<(String, String)>>,
}

struct Running {
    host: String,
    shutdown: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

struct State {
    settings: Settings,
    running: Option<Running>,
    last_error: Option<String>,
}

pub struct WebUiServer {
    options: Options,
    state: tokio::sync::Mutex<State>,
    /// Bound host while running, for the synchronous origin check.
    bound: Mutex<Option<String>>,
    /// The password hash, shared with the running server so a change applies at once.
    password: Arc<Mutex<Option<String>>>,
}

/// `listWebUiInterfaces`: loopback, each non-internal IPv4 address, then every interface.
pub fn list_interfaces() -> Vec<(String, String)> {
    let mut found = vec![(DEFAULT_HOST.to_string(), "loopback".to_string())];
    found.extend(ipv4_interfaces());
    found.push((ALL_INTERFACES.to_string(), "all".to_string()));
    found
}

#[cfg(unix)]
fn ipv4_interfaces() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `head` with a list freed by freeifaddrs below.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return out;
    }
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: `cursor` walks the list getifaddrs returned.
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        if entry.ifa_addr.is_null() || entry.ifa_flags & libc::IFF_LOOPBACK as u32 != 0 {
            continue;
        }
        // SAFETY: ifa_addr is non-null; its family says how to read it.
        let addr = unsafe { &*entry.ifa_addr };
        if addr.sa_family as i32 != libc::AF_INET {
            continue;
        }
        // SAFETY: AF_INET addresses are sockaddr_in.
        let sin = unsafe { &*(entry.ifa_addr as *const libc::sockaddr_in) };
        let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
        // SAFETY: ifa_name is a NUL-terminated C string.
        let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }
            .to_string_lossy()
            .into_owned();
        out.push((ip.to_string(), name));
    }
    // SAFETY: frees the list from getifaddrs.
    unsafe { libc::freeifaddrs(head) };
    out
}
#[cfg(windows)]
fn ipv4_interfaces() -> Vec<(String, String)> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IF_TYPE_SOFTWARE_LOOPBACK, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut out = Vec::new();
    let mut size: u32 = 16 * 1024;
    // The list can grow between two calls; Microsoft suggests a few tries.
    for _ in 0..4 {
        // u64s, so the records in it are aligned.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `head` points at `size` writable bytes, and `size` says so.
        let status = unsafe {
            GetAdaptersAddresses(u32::from(AF_INET), flags, std::ptr::null(), head, &mut size)
        };
        if status == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if status != NO_ERROR {
            break;
        }
        let mut cursor = head.cast_const();
        // SAFETY: a list the call above filled, every pointer into `buffer`, which outlives it.
        while let Some(adapter) = unsafe { cursor.as_ref() } {
            cursor = adapter.Next;
            // `os.networkInterfaces()` lists the adapters that are up.
            if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK || adapter.OperStatus != IfOperStatusUp {
                continue;
            }
            // SAFETY: FriendlyName is a NUL-terminated wide string.
            let name = unsafe { wide_string(adapter.FriendlyName) };
            let mut unicast = adapter.FirstUnicastAddress.cast_const();
            // SAFETY: as above.
            while let Some(entry) = unsafe { unicast.as_ref() } {
                unicast = entry.Next;
                let sockaddr = entry.Address.lpSockaddr;
                // SAFETY: a non-null sockaddr; its family says how to read it.
                if sockaddr.is_null() || unsafe { (*sockaddr).sa_family } != AF_INET {
                    continue;
                }
                // SAFETY: AF_INET addresses are SOCKADDR_IN; every view of the union is a u32.
                let raw = unsafe { (*sockaddr.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr };
                let ip = std::net::Ipv4Addr::from(u32::from_be(raw));
                out.push((ip.to_string(), name.clone()));
            }
        }
        break;
    }
    out
}

/// # Safety
/// `text` is null or a NUL-terminated wide string.
#[cfg(windows)]
unsafe fn wide_string(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *text.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
}

#[cfg(not(any(unix, windows)))]
fn ipv4_interfaces() -> Vec<(String, String)> {
    Vec::new()
}

/// Hostname of a `Host` header or origin authority, without port or IPv6 brackets.
fn hostname_of(authority: &str) -> String {
    let trimmed = authority.trim().to_lowercase();
    if let Some(rest) = trimmed.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match trimmed.rfind(':') {
        Some(i) => trimmed[..i].to_string(),
        None => trimmed,
    }
}

fn is_loopback_name(hostname: &str) -> bool {
    hostname == "localhost" || hostname == "::1" || hostname.starts_with("127.")
}

fn listen_error(err: &std::io::Error, host: &str, port: u16) -> String {
    match err.kind() {
        std::io::ErrorKind::AddrInUse => format!("Port {port} on {host} is already in use."),
        std::io::ErrorKind::AddrNotAvailable => {
            format!("{host} is not an address of this machine.")
        }
        _ => err.to_string(),
    }
}

/// `serializeInlineScriptJson`.
fn inline_json(value: &Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003C")
        .replace('>', "\\u003E")
        .replace('&', "\\u0026")
}

/// `withDefaultPort`.
fn with_default_port(host: &str, use_tls: bool) -> String {
    if host.is_empty() {
        return String::new();
    }
    let has_port = if host.starts_with('[') {
        host.rsplit_once("]:")
            .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    } else {
        host.rsplit_once(':')
            .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    if has_port {
        host.to_string()
    } else {
        format!("{host}:{}", if use_tls { 443 } else { 80 })
    }
}

/// `injectConnectionHint`: points the page at the daemon's port.
/// `guest` says the page is a sandbox's (`guest_daemon/`).
fn inject_hint(html: &str, host: &str, use_tls: bool, label: &str, guest: bool) -> String {
    let listen = with_default_port(host, use_tls);
    let mut hint = json!({ "listen": listen, "useTls": use_tls, "label": label });
    if guest {
        hint["guest"] = json!(true);
    }
    let script = format!(
        "<script>window.__FROGG_INITIAL_DAEMON_CONNECTION__={}</script>",
        inline_json(&hint)
    );
    let lower = html.to_ascii_lowercase();
    match lower.find("</head>") {
        Some(i) => format!("{}{script}{}", &html[..i], &html[i..]),
        None => format!("{script}{html}"),
    }
}

/// What every request needs from the server.
struct Site {
    dist: PathBuf,
    label: String,
    port: u16,
    daemon_port: u16,
    gate: Option<Gate>,
    is_https: Option<IsHttps>,
    login: Option<web_login::Hooks>,
    password: Arc<Mutex<Option<String>>>,
    /// The daemon answers on this same port: the page goes back to exactly where it came from.
    one_port: bool,
}

/// The web client on the daemon's own port, behind the sign-in (guest mode).
pub async fn serve_on_daemon_port(
    dist: Option<PathBuf>,
    label: &str,
    port: u16,
    (hooks, hash): (web_login::Hooks, String),
    peer: SocketAddr,
    request: axum::extract::Request,
) -> Response {
    let site = Site {
        dist: dist.unwrap_or_default(),
        label: label.into(),
        port,
        daemon_port: port,
        gate: None,
        // Whoever forwards says it, believed without trusting them for anything else: a visitor
        // who made it up would only misdirect their own page.
        is_https: Some(Arc::new(|_, headers| {
            let proto = headers.get("x-forwarded-proto");
            let proto = proto.and_then(|v| v.to_str().ok());
            let first = proto.and_then(|v| v.split(',').next());
            first.is_some_and(|p| p.trim().eq_ignore_ascii_case("https"))
        })),
        login: Some(hooks),
        password: Arc::new(Mutex::new(Some(hash))),
        one_port: true,
    };
    serve(Arc::new(site), peer, request).await
}

async fn serve(site: Arc<Site>, peer: SocketAddr, request: axum::extract::Request) -> Response {
    let mut headers = request.headers().clone();
    // The page talks to the daemon, not to this server: point its connection hint (and the
    // claim page's pairing link) at the daemon's port on the same host name. That port speaks
    // no TLS, so a page behind an https proxy goes back to the address it came from.
    let use_tls = site
        .is_https
        .as_ref()
        .is_some_and(|is_https| is_https(peer, &headers));
    let password = site.password.lock().unwrap().clone();
    if let Some((hooks, hash)) = site.login.as_ref().zip(password) {
        let at_login = request.uri().path() == "/login";
        if at_login && request.method() == axum::http::Method::POST {
            let body = request.into_body();
            return web_login::sign_in(hooks, peer, headers, body, hash, site.port, use_tls).await;
        }
        if !web_login::signed_in(&headers, site.port, &hash, hooks) {
            return web_login::locked(&headers, &site.label, hooks.username);
        }
        if at_login {
            return axum::response::Redirect::to("/").into_response();
        }
    }
    if site.one_port {
        // `Host` already names it.
    } else if use_tls {
        let forwarded = headers
            .get("x-forwarded-host")
            .and_then(|v| v.to_str().ok());
        let first = forwarded.and_then(|v| v.split(',').next()).map(str::trim);
        if let Some(Ok(value)) = first.filter(|h| !h.is_empty()).map(str::parse) {
            headers.insert("host", value);
        }
    } else if let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) {
        let name = hostname_of(host);
        let rewritten = if name.contains(':') {
            format!("[{name}]:{}", site.daemon_port)
        } else {
            format!("{name}:{}", site.daemon_port)
        };
        if let Ok(value) = rewritten.parse() {
            headers.insert("host", value);
        }
    }
    let method = request.method();
    if method != axum::http::Method::GET && method != axum::http::Method::HEAD {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(gate) = &site.gate {
        if let Some(page) = gate(peer, headers.clone()).await {
            return page;
        }
    }
    let accept = headers.get("accept-encoding").and_then(|v| v.to_str().ok());
    let Some(resolved) = crate::web_ui::resolve(&site.dist, request.uri().path(), accept) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut builder = Response::builder()
        .header("Content-Type", resolved.content_type)
        .header("Cache-Control", resolved.cache_control);
    let body: Vec<u8> = if resolved.is_index_html && resolved.content_encoding.is_none() {
        let Ok(html) = tokio::fs::read_to_string(&resolved.file).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        inject_hint(&html, host, use_tls, &site.label, site.one_port).into_bytes()
    } else {
        let Ok(bytes) = tokio::fs::read(&resolved.file).await else {
            return StatusCode::NOT_FOUND.into_response();
        };
        bytes
    };
    if let Some(encoding) = resolved.content_encoding {
        builder = builder
            .header("Content-Encoding", encoding)
            .header("Vary", "Accept-Encoding");
    }
    if resolved.is_index_html {
        builder = builder
            .header("Pragma", "no-cache")
            .header("Expires", "0")
            .header("Content-Security-Policy", crate::web_ui::INDEX_CSP);
    }
    builder
        .body(body.into())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

impl WebUiServer {
    pub fn new(options: Options) -> Self {
        let settings = options.settings.clone();
        let password = Arc::new(Mutex::new(settings.password_hash.clone()));
        Self {
            password,
            options,
            state: tokio::sync::Mutex::new(State {
                settings,
                running: None,
                last_error: None,
            }),
            bound: Mutex::new(None),
        }
    }

    fn available(&self) -> bool {
        self.options
            .dist_dir
            .as_ref()
            .is_some_and(|d| d.join("index.html").is_file())
    }

    fn interfaces(&self) -> Vec<(String, String)> {
        self.options
            .interfaces
            .clone()
            .unwrap_or_else(list_interfaces)
    }

    fn status_of(&self, state: &State) -> Value {
        json!({
            "available": self.available(),
            "running": state.running.is_some(),
            "host": state.running.as_ref().map(|r| r.host.clone()).unwrap_or(state.settings.host.clone()),
            "port": self.options.port,
            "startOnLaunch": state.settings.start_on_launch,
            "startOnLaunchPinned": self.options.start_on_launch_pinned,
            "interfaces": self.interfaces().into_iter()
                .map(|(address, name)| json!({ "address": address, "name": name }))
                .collect::<Vec<_>>(),
            "passwordSet": state.settings.password_hash.is_some(),
            "lastError": state.last_error,
        })
    }

    pub async fn status(&self) -> Value {
        let state = self.state.lock().await;
        self.status_of(&state)
    }

    /// Starts on launch when configured to. Failures are logged and reported in the status.
    pub async fn start_on_launch(&self) {
        if !self.state.lock().await.settings.start_on_launch {
            return;
        }
        if let Some(error) = self.start().await {
            tracing::warn!(error, "Web client did not start");
        }
    }

    /// Returns an error message, or None once it is listening.
    pub async fn start(&self) -> Option<String> {
        let mut state = self.state.lock().await;
        self.start_locked(&mut state).await
    }

    async fn start_locked(&self, state: &mut State) -> Option<String> {
        if state.running.is_some() {
            return None;
        }
        let Some(dist) = self.options.dist_dir.clone().filter(|_| self.available()) else {
            state.last_error = Some("This daemon has no web client build.".into());
            return state.last_error.clone();
        };
        let host = state.settings.host.clone();
        let port = self.options.port;
        let addr = format!(
            "{}:{port}",
            if host.contains(':') {
                format!("[{host}]")
            } else {
                host.clone()
            }
        );
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                let error = listen_error(&e, &host, port);
                state.last_error = Some(error.clone());
                return Some(error);
            }
        };
        state.last_error = None;
        let site = Arc::new(Site {
            dist,
            label: self.options.label.clone(),
            port,
            daemon_port: self.options.daemon_port,
            gate: self.options.gate.clone(),
            is_https: self.options.is_https.clone(),
            login: self.options.login.clone(),
            password: self.password.clone(),
            one_port: false,
        });
        let app = axum::Router::new().fallback(
            move |axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>,
                  request: axum::extract::Request| {
                serve(site.clone(), peer, request)
            },
        );
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = rx.await;
            })
            .await;
        });
        *self.bound.lock().unwrap() = Some(host.clone());
        state.running = Some(Running {
            host: host.clone(),
            shutdown: tx,
            task,
        });
        tracing::info!(host, port, "Web client listening");
        None
    }

    pub async fn stop(&self) {
        let mut state = self.state.lock().await;
        self.stop_locked(&mut state).await;
    }

    async fn stop_locked(&self, state: &mut State) {
        let Some(running) = state.running.take() else {
            return;
        };
        *self.bound.lock().unwrap() = None;
        let _ = running.shutdown.send(());
        // Open connections (keep-alive) would hold a graceful shutdown; drop them.
        let abort = running.task.abort_handle();
        if tokio::time::timeout(std::time::Duration::from_millis(500), running.task)
            .await
            .is_err()
        {
            abort.abort();
        }
        tracing::info!("Web client stopped");
    }

    /// Saves the settings; a running server moves to a new interface at once.
    pub async fn update(
        &self,
        start_on_launch: Option<bool>,
        host: Option<&str>,
        password: Option<Option<&str>>,
    ) -> Option<String> {
        if start_on_launch.is_some() && self.options.start_on_launch_pinned {
            return Some(
                "Starting the web client with the daemon is set by the daemon's environment or command line."
                    .into(),
            );
        }
        if let Some(host) = host {
            if !self.interfaces().iter().any(|(a, _)| a == host) {
                return Some(format!("{host} is not an interface of this machine."));
            }
        }
        if let Some(Some(password)) = password {
            if self.options.login.is_none() {
                return Some("This daemon cannot ask for a web client password.".into());
            }
            let length = password.chars().count();
            if !(web_login::PASSWORD_MIN..=web_login::PASSWORD_MAX).contains(&length) {
                return Some(format!(
                    "The password must be {} to {} characters",
                    web_login::PASSWORD_MIN,
                    web_login::PASSWORD_MAX
                ));
            }
        }
        let new_hash = match password {
            Some(Some(password)) => {
                let password = password.to_string();
                // The KDF is slow on purpose.
                match tokio::task::spawn_blocking(move || {
                    crate::device_rpc::hash_password(&password)
                })
                .await
                {
                    Ok(hash) => Some(Some(hash)),
                    Err(_) => return Some("Could not set the password.".into()),
                }
            }
            Some(None) => Some(None),
            None => None,
        };
        let mut state = self.state.lock().await;
        let previous = state.settings.host.clone();
        let settings = Settings {
            start_on_launch: start_on_launch.unwrap_or(state.settings.start_on_launch),
            host: host
                .map(str::to_string)
                .unwrap_or(state.settings.host.clone()),
            password_hash: new_hash.unwrap_or(state.settings.password_hash.clone()),
        };
        if let Err(error) = self.save(&settings) {
            tracing::warn!(%error, "could not save web client settings");
            return Some(error);
        }
        *self.password.lock().unwrap() = settings.password_hash.clone();
        state.settings = settings;
        if state.running.is_some() && state.settings.host != previous {
            self.stop_locked(&mut state).await;
            return self.start_locked(&mut state).await;
        }
        None
    }

    fn save(&self, settings: &Settings) -> Result<(), String> {
        let home = &self.options.home;
        let mut persisted = crate::daemon_config::config_for_write(home)?;
        if !persisted["features"].is_object() {
            persisted["features"] = json!({});
        }
        if !persisted["features"]["webUi"].is_object() {
            persisted["features"]["webUi"] = json!({});
        }
        let web = &mut persisted["features"]["webUi"];
        if !self.options.start_on_launch_pinned {
            web["enabled"] = json!(settings.start_on_launch);
        }
        web["host"] = json!(settings.host);
        match &settings.password_hash {
            Some(hash) => web["passwordHash"] = json!(hash),
            None => {
                web.as_object_mut().map(|web| web.remove("passwordHash"));
            }
        }
        crate::daemon_config::save_config(home, &persisted)
    }

    /// Whether `origin` is a page this web server served: its port, on the host name the
    /// request reached the daemon by (or loopback, from this machine).
    pub fn is_web_client_origin(&self, origin: Option<&str>, request_host: Option<&str>) -> bool {
        if self.bound.lock().unwrap().is_none() {
            return false;
        }
        let Some(origin) = origin else { return false };
        let Some(rest) = origin
            .strip_prefix("http://")
            .or_else(|| origin.strip_prefix("https://"))
        else {
            return false;
        };
        let authority = rest.split('/').next().unwrap_or("");
        let port = if authority.starts_with('[') {
            authority.rsplit_once("]:").map(|(_, p)| p)
        } else {
            authority.rsplit_once(':').map(|(_, p)| p)
        };
        if port.and_then(|p| p.parse::<u16>().ok()) != Some(self.options.port) {
            return false;
        }
        let origin_name = hostname_of(authority);
        let Some(request_host) = request_host.filter(|h| !h.is_empty()) else {
            return is_loopback_name(&origin_name);
        };
        let request_name = hostname_of(request_host);
        origin_name == request_name
            || (is_loopback_name(&origin_name) && is_loopback_name(&request_name))
    }
}

/// `resolveWebUiConfig` over the environment and `config.json`.
pub fn options_from(home: &Path, daemon_port: u16, label: String, gate: Option<Gate>) -> Options {
    let persisted = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    let web = &persisted["features"]["webUi"];
    let env = |key: &str| {
        std::env::var(format!("{}_{key}", crate::branding::ENV_PREFIX))
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let parse_bool = |v: String| match v.to_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    };
    // Installers and service units set WEB_UI_ENABLED; it is only the default, so the owner's
    // choice from the app (config.json) holds across restarts.
    let start_on_launch = web["enabled"]
        .as_bool()
        .or_else(|| env("WEB_UI_ENABLED").and_then(parse_bool))
        .unwrap_or(false);
    let dist_dir = env("WEB_UI_DIST_DIR")
        .or_else(|| {
            web["distDir"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .map(|d| home.join(d))
        .or_else(|| {
            std::env::var("FROGG_RS_WEB_UI_DIST")
                .ok()
                .map(PathBuf::from)
        })
        // Node defaults to its bundled dist; installs ship it beside the Rust binary.
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| bundled_dist(&exe))
        });
    let host = env("WEB_UI_HOST")
        .or_else(|| {
            web["host"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| DEFAULT_HOST.to_string());
    let port = env("WEB_UI_PORT")
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .or_else(|| web["port"].as_u64().map(|p| p as u16).filter(|p| *p != 0))
        .unwrap_or(crate::branding::WEB_PORT as u16);
    Options {
        home: home.to_path_buf(),
        dist_dir,
        port,
        daemon_port,
        label,
        settings: Settings {
            start_on_launch,
            host,
            password_hash: web["passwordHash"]
                .as_str()
                .filter(|h| !h.is_empty())
                .map(str::to_string),
        },
        start_on_launch_pinned: false,
        gate,
        is_https: None,
        login: None,
        interfaces: None,
    }
}

/// The web client a release bundle ships: `bin/frogg-daemond` sits beside
/// `daemon/packages/server/dist/server/web-ui`. In a repo checkout the binary is under
/// `apps/daemon-rs/target/...`, and the dist under `packages/server/dist/server/web-ui`.
pub fn bundled_dist(exe: &Path) -> Option<PathBuf> {
    const REL: [&str; 2] = [
        "daemon/packages/server/dist/server/web-ui",
        "packages/server/dist/server/web-ui",
    ];
    exe.ancestors()
        .skip(1)
        .take(6)
        .flat_map(|dir| REL.iter().map(move |rel| dir.join(rel)))
        .find(|dir| dir.join("index.html").is_file())
}

static SERVER: std::sync::OnceLock<Arc<WebUiServer>> = std::sync::OnceLock::new();

pub fn install(server: Arc<WebUiServer>) {
    let _ = SERVER.set(server);
}

pub fn global() -> Option<&'static Arc<WebUiServer>> {
    SERVER.get()
}

/// Answers one `daemon.web_ui.*` request the way `handleWebUiRequest` does.
pub async fn handle(server: &WebUiServer, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    let error = match kind {
        "daemon.web_ui.update.request" => {
            server
                .update(
                    message.get("startOnLaunch").and_then(Value::as_bool),
                    message.get("host").and_then(Value::as_str),
                    // null removes the password; absent leaves it.
                    message.get("password").and_then(|p| match p {
                        Value::Null => Some(None),
                        Value::String(p) => Some(Some(p.as_str())),
                        _ => None,
                    }),
                )
                .await
        }
        "daemon.web_ui.start.request" => server.start().await,
        "daemon.web_ui.stop.request" => {
            server.stop().await;
            None
        }
        "daemon.web_ui.get_status.request" => None,
        _ => return None,
    };
    let mut payload = server.status().await;
    payload["requestId"] = json!(request_id);
    payload["error"] = json!(error);
    Some(json!({ "type": kind.replace(".request", ".response"), "payload": payload }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_bundled_dist_beside_the_binary() {
        let tmp = crate::dev_daemon::tests::tempdir();
        let web = tmp.path().join("daemon/packages/server/dist/server/web-ui");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<html>").unwrap();
        let exe = tmp.path().join("bin/frogg-daemond");
        assert_eq!(super::bundled_dist(&exe), Some(web));
        let other = crate::dev_daemon::tests::tempdir();
        assert_eq!(super::bundled_dist(&other.path().join("bin/x")), None);
    }

    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn server(home: &Path, dist: Option<PathBuf>, port: u16) -> WebUiServer {
        WebUiServer::new(Options {
            home: home.to_path_buf(),
            dist_dir: dist,
            port,
            daemon_port: 4321,
            label: "host-a".into(),
            settings: Settings {
                start_on_launch: false,
                host: DEFAULT_HOST.into(),
                password_hash: None,
            },
            start_on_launch_pinned: false,
            gate: None,
            is_https: None,
            login: None,
            interfaces: Some(vec![
                ("127.0.0.1".into(), "loopback".into()),
                ("0.0.0.0".into(), "all".into()),
            ]),
        })
    }

    async fn get(port: u16, path: &str) -> String {
        get_with(port, path, "").await
    }

    async fn get_with(port: u16, path: &str, headers: &str) -> String {
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\n{headers}Connection: close\r\n\r\n"
        );
        sock.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        sock.read_to_string(&mut out).await.unwrap();
        out
    }

    #[test]
    fn helpers_match_node() {
        assert_eq!(hostname_of("[::1]:80"), "::1");
        assert_eq!(hostname_of("Box.lan:9"), "box.lan");
        assert_eq!(with_default_port("box", false), "box:80");
        assert_eq!(with_default_port("[::1]:5", false), "[::1]:5");
        let html = inject_hint("<html><HEAD></HEAD></html>", "h:1", false, "<x>", false);
        assert!(
            html.contains("\\u003Cx\\u003E\"}</script></HEAD>"),
            "{html}"
        );
        assert!(list_interfaces().first().unwrap().1 == "loopback");
        assert_eq!(list_interfaces().last().unwrap().0, "0.0.0.0");
    }

    #[tokio::test]
    async fn starts_serves_moves_and_stops() {
        let tmp = crate::dev_daemon::tests::tempdir();
        let dist = tmp.path().join("dist");
        std::fs::create_dir_all(&dist).unwrap();
        std::fs::write(
            dist.join("index.html"),
            "<html><head></head><body>app</body></html>",
        )
        .unwrap();
        let port = free_port();
        let s = server(tmp.path(), Some(dist), port);

        let status = s.status().await;
        assert_eq!(status["available"], true);
        assert_eq!(status["running"], false);
        assert!(!s.is_web_client_origin(Some(&format!("http://localhost:{port}")), None));

        assert_eq!(s.start().await, None);
        let page = get(port, "/some/route").await;
        assert!(page.starts_with("HTTP/1.1 200"), "{page}");
        assert!(page.contains(r#""listen":"localhost:4321""#), "{page}");
        assert!(page.contains("label\":\"host-a"));
        assert!(
            page.to_ascii_lowercase()
                .contains("content-security-policy: frame-src 'self' data:\r\n"),
            "a plugin's frame could leave its sandbox: {page}"
        );

        assert!(s.is_web_client_origin(
            Some(&format!("http://localhost:{port}")),
            Some("127.0.0.1:4321")
        ));
        assert!(s.is_web_client_origin(Some(&format!("http://box:{port}")), Some("box:4321")));
        assert!(!s.is_web_client_origin(Some(&format!("http://evil:{port}")), Some("box:4321")));
        assert!(!s.is_web_client_origin(Some("http://localhost:1"), None));

        // A second server cannot take the same port.
        let other = server(tmp.path(), s.options.dist_dir.clone(), port);
        assert_eq!(
            other.start().await.as_deref(),
            Some(format!("Port {port} on 127.0.0.1 is already in use.").as_str())
        );
        assert!(other.status().await["lastError"].is_string());

        assert_eq!(s.update(Some(true), Some("0.0.0.0"), None).await, None);
        assert_eq!(s.status().await["host"], "0.0.0.0");
        assert!(get(port, "/").await.starts_with("HTTP/1.1 200"));
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(tmp.path().join("config.json")).unwrap())
                .unwrap();
        assert_eq!(
            saved["features"]["webUi"],
            json!({ "enabled": true, "host": "0.0.0.0" })
        );
        assert_eq!(
            s.update(None, Some("10.9.9.9"), None).await.as_deref(),
            Some("10.9.9.9 is not an interface of this machine.")
        );
        // A damaged file is left alone, and the setting stays what it was.
        let config = tmp.path().join("config.json");
        std::fs::write(&config, "{,}").unwrap();
        let refused = s
            .update(Some(false), Some("127.0.0.1"), None)
            .await
            .unwrap();
        assert!(refused.contains("Invalid JSON"), "{refused}");
        assert_eq!(s.status().await["host"], "0.0.0.0");
        assert_eq!(std::fs::read_to_string(&config).unwrap(), "{,}");

        let reply = handle(
            &s,
            &json!({ "type": "daemon.web_ui.stop.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(reply["type"], "daemon.web_ui.stop.response");
        assert_eq!(reply["payload"]["running"], false);
        assert_eq!(reply["payload"]["error"], Value::Null);
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn a_page_behind_an_https_proxy_connects_back_through_it() {
        let tmp = crate::dev_daemon::tests::tempdir();
        std::fs::write(tmp.path().join("index.html"), "<head></head>").unwrap();
        let port = free_port();
        let mut s = server(tmp.path(), Some(tmp.path().to_path_buf()), port);
        s.options.is_https = Some(Arc::new(|_, h| h.contains_key("x-forwarded-proto")));
        assert_eq!(s.start().await, None);
        let hint = |page: String| {
            let from = page.find("CONNECTION__=").unwrap() + "CONNECTION__=".len();
            let page = page[from..].split("</script>").next().unwrap().to_string();
            serde_json::from_str::<Value>(&page).unwrap()
        };
        let https = "X-Forwarded-Proto: https\r\nX-Forwarded-Host: box.example, inner\r\n";
        let page = hint(get_with(port, "/", https).await);
        assert_eq!(page["listen"], "box.example:443");
        assert_eq!(page["useTls"], true);
        let page = hint(get_with(port, "/", "X-Forwarded-Proto: https\r\n").await);
        assert_eq!(page["listen"], format!("localhost:{port}"));
        // Not from a proxy: the daemon's own port.
        let page = hint(get_with(port, "/", "X-Forwarded-Host: evil.example\r\n").await);
        assert_eq!(page["listen"], "localhost:4321");
        assert_eq!(page["useTls"], false);
        s.stop().await;
    }

    #[tokio::test]
    async fn a_password_locks_the_app_until_the_browser_signs_in() {
        let tmp = crate::dev_daemon::tests::tempdir();
        std::fs::write(tmp.path().join("index.html"), "<head></head>the app").unwrap();
        std::fs::write(tmp.path().join("app.js"), "code").unwrap();
        let port = free_port();
        let mut s = server(tmp.path(), Some(tmp.path().to_path_buf()), port);
        let known = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let device_known = known.clone();
        s.options.login = Some(web_login::Hooks {
            username: false,
            sign_in: Arc::new(|_, _, body, hash| {
                Box::pin(async move {
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    let password = body["password"].as_str().unwrap();
                    if !crate::auth::verify_password(password, &hash) {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    let made = json!({ "credentialId": "crd_1", "credential": "secret" });
                    (StatusCode::CREATED, axum::Json(made)).into_response()
                })
            }),
            device_known: Arc::new(move |id| {
                id == "crd_1" && device_known.load(std::sync::atomic::Ordering::Relaxed)
            }),
        });
        assert_eq!(s.start().await, None);
        let html = "Accept: text/html\r\n";
        assert!(get_with(port, "/", html).await.contains("the app"));

        let short = s.update(None, None, Some(Some("short"))).await.unwrap();
        assert!(short.contains("8 to"), "{short}");
        assert_eq!(
            s.update(None, None, Some(Some("correct horse"))).await,
            None
        );
        assert_eq!(s.status().await["passwordSet"], true);
        let saved = std::fs::read_to_string(tmp.path().join("config.json")).unwrap();
        assert!(saved.contains("scrypt$") && !saved.contains("correct horse"));

        // The running server locks at once: a page to sign in on, nothing of the app.
        let page = get_with(port, "/some/route", html).await;
        assert!(
            page.contains("Welcome back") && !page.contains("the app"),
            "{page}"
        );
        assert!(get(port, "/app.js").await.starts_with("HTTP/1.1 401"));

        let post = |password: &str| {
            let body = json!({ "password": password }).to_string();
            let request = format!(
                "POST /login HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            async move {
                let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
                    .await
                    .unwrap();
                sock.write_all(request.as_bytes()).await.unwrap();
                let mut out = String::new();
                sock.read_to_string(&mut out).await.unwrap();
                out
            }
        };
        let refused = post("wrong horse").await;
        assert!(refused.starts_with("HTTP/1.1 401") && !refused.contains("set-cookie"));
        let reply = post("correct horse").await;
        assert!(reply.starts_with("HTTP/1.1 201"), "{reply}");
        let cookie = reply
            .lines()
            .find_map(|l| l.strip_prefix("set-cookie: "))
            .unwrap();
        assert!(
            cookie.contains("HttpOnly") && !cookie.contains("secret"),
            "{cookie}"
        );
        let cookie = format!(
            "{html}Cookie: a=b; {}\r\n",
            cookie.split(';').next().unwrap()
        );
        assert!(get_with(port, "/", &cookie).await.contains("the app"));

        // Removing the device signs the browser out.
        known.store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(get_with(port, "/", &cookie).await.contains("Welcome back"));
        known.store(true, std::sync::atomic::Ordering::Relaxed);
        // So does a new password, even the same one again.
        assert_eq!(
            s.update(None, None, Some(Some("correct horse"))).await,
            None
        );
        assert!(get_with(port, "/", &cookie).await.contains("Welcome back"));

        let reply = handle(
            &s,
            &json!({ "type": "daemon.web_ui.update.request", "requestId": "r", "password": null }),
        )
        .await
        .unwrap();
        assert_eq!(reply["payload"]["passwordSet"], false);
        assert!(get_with(port, "/", html).await.contains("the app"));
        let saved = std::fs::read_to_string(tmp.path().join("config.json")).unwrap();
        assert!(!saved.contains("passwordHash"));
        s.stop().await;
    }

    #[tokio::test]
    async fn reports_a_missing_build_and_a_pinned_setting() {
        let tmp = crate::dev_daemon::tests::tempdir();
        let mut s = server(tmp.path(), None, free_port());
        assert_eq!(
            s.start().await.as_deref(),
            Some("This daemon has no web client build.")
        );
        s.options.start_on_launch_pinned = true;
        assert!(s
            .update(Some(true), None, None)
            .await
            .unwrap()
            .contains("environment or command line"));
        let reply = handle(
            &s,
            &json!({ "type": "daemon.web_ui.get_status.request", "requestId": "r" }),
        )
        .await
        .unwrap();
        assert_eq!(reply["payload"]["available"], false);
        assert_eq!(
            reply["payload"]["lastError"],
            "This daemon has no web client build."
        );
        assert_eq!(reply["payload"]["startOnLaunchPinned"], true);
    }

    #[test]
    fn reads_settings_from_config_json() {
        let tmp = crate::dev_daemon::tests::tempdir();
        std::fs::write(
            tmp.path().join("config.json"),
            r#"{"features":{"webUi":{"enabled":true,"host":"0.0.0.0","port":7777,"distDir":"web","passwordHash":"scrypt$x"}}}"#,
        )
        .unwrap();
        let o = options_from(tmp.path(), 1, "l".into(), None);
        assert_eq!(
            o.settings,
            Settings {
                start_on_launch: true,
                host: "0.0.0.0".into(),
                password_hash: Some("scrypt$x".into()),
            }
        );
        assert_eq!(o.port, 7777);
        assert_eq!(o.dist_dir, Some(tmp.path().join("web")));
    }
}
