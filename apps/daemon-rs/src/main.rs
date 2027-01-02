//! Frogg daemon, Rust front half.
//!
//! Terminates HTTP + WebSocket, answers the message types it implements natively,
//! and forwards the rest to the Node daemon (see `proxy`). The point is to migrate
//! the protocol surface incrementally while staying a drop-in replacement.

#[path = "../../../packages/branding/native/runtime.rs"]
pub mod branding;

mod agent_hooks;
mod agents;
mod auth;
mod auth_rate_limit;
mod authz;
mod authz_table;
#[cfg(target_os = "linux")]
mod autogroup;
mod browser;
mod cli;
mod command;
mod companion;
mod config;
mod config_patch_check;
mod conn_socket;
mod connector;
mod daemon_auto_update;
mod daemon_config;
mod daemon_config_store;
mod envelope;
mod fanout;
mod files;
mod frames;
mod listen;
mod log_env;
mod service_installer;
mod stall;
mod standalone;
mod startup_env;
use frogg_protocol as generated;
mod bug_report;
mod daemon_controls;
mod daemon_update;
mod dev_daemon;
mod device_access;
mod device_name;
mod device_rpc;
mod device_store;
mod downloads;
mod generated_tests;
mod guest_daemon;
mod guests;
mod hostnames;
mod hostsvc;
mod http_native;
mod http_proxy;
mod http_routes;
mod hubexec;
mod identity;
#[cfg(target_os = "linux")]
mod launch;
mod live;
mod local_time;
mod local_token;
mod mcp;
mod memory_trim;
mod netclass;
mod oom_score;
mod pager;
mod pair_page;
mod pairing_qr;
mod parent;
mod pidlock;
mod plugins;
mod proxy;
mod pty;
mod push;
mod realpath;
mod relay;
mod resources;
mod scripts;
mod sdnotify;
mod search;
mod session;
mod session_presence;
mod skills;
mod store;
mod suggestions;
mod supervisor;
mod term_filter;
mod term_reflow;
mod term_state;
mod terminals;
mod voice;
mod web_login;
mod web_ui;
mod web_ui_server;
#[cfg(windows)]
mod winproc;
mod workspaces;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use tokio::sync::{mpsc, oneshot, watch};

const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

struct AppState {
    server_id: String,
    /// Where the Node daemon is. Fixed when `FROGG_RS_UPSTREAM` names one; `None` while a
    /// supervised worker is starting or restarting.
    upstream: watch::Receiver<Option<String>>,
    /// Whether a Node daemon is expected at all. Without one (standalone), only the native
    /// message types are served; with one, client frames wait for it.
    expects_upstream: bool,
    auth: daemon_config::AuthStore,
    /// Failed-authentication throttle keyed by client address (auth-rate-limit.ts).
    auth_limiter: auth_rate_limit::AuthFailureLimiter,
    /// Accepted beside the configured ones ([`AppState::allowed_origins`]).
    fixed_origins: Vec<String>,
    allow_pairing_hostname: bool,
    hostname: String,
    /// `$FROGG_HOME`, for config the front re-reads per request (the pairing base URL).
    home: Option<std::path::PathBuf>,
    listen: String,
    web_ui_dist: Option<std::path::PathBuf>,
    /// Every native terminal in the daemon; None when native terminals are off.
    terminal_registry: Option<Arc<terminals::Registry>>,
    native_workspaces: bool,
    /// Native file explorer (`files.rs`), set when `FROGG_RS_NATIVE_STORE` is on.
    files: Option<Arc<files::FilesCtx>>,
    /// Set when this front supervises the worker: proxied requests carry it and
    /// how the client authenticated, and the worker skips its own check.
    channel_secret: Option<String>,
    /// Live worker state over the session channel (`live.rs`); set when supervised.
    live: Option<Arc<live::LiveCtx>>,
    /// The device-access stores, for a front with no worker (`device_store.rs`).
    devices: Option<Arc<device_store::Devices>>,
    /// The agent MCP endpoint's own token and settings when no worker runs (`mcp/local.rs`).
    local_mcp: Option<Arc<mcp::LocalMcp>>,
    http_proxy: http_proxy::HttpProxy,
    validate_protocol: bool,
    /// Native agent lifecycle (`agents/`), set when `FROGG_RS_NATIVE_AGENTS` is on.
    agents: Option<Arc<agents::Hub>>,
    /// Native push (`push/`), set when `FROGG_RS_NATIVE_PUSH` is on.
    push: Option<Arc<push::native::PushService>>,
    /// Native plugins (`plugins/service.rs`, with the JS host for what needs Node), set when
    /// `FROGG_RS_NATIVE_PLUGINS` is on.
    plugins: Option<Arc<plugins::service::PluginService>>,
    /// Guest mode (`guest_daemon/`): one guest, no owner, page and daemon on one port.
    guest: Option<Arc<guest_daemon::Guest>>,
}

impl AppState {
    fn allowed_origins(&self) -> Vec<String> {
        let mut origins = self.fixed_origins.clone();
        origins.extend(self.auth.access().allowed_origins.iter().cloned());
        origins
    }

    /// The caller after trusted proxies (`clientAddress`/`clientLocality` in
    /// access-policy.ts): X-Forwarded-For is walked only through `trustedProxies`.
    fn client(&self, peer: SocketAddr, headers: &HeaderMap) -> netclass::ClientAddr {
        let forwarded: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect();
        netclass::resolve_client(
            &peer.ip().to_string(),
            &forwarded,
            &self.auth.current().trusted_proxies,
        )
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    launch::run_if_asked(std::env::args_os());
    voice::model_check::run_if_asked(std::env::args_os());
    memory_trim::cap_arenas();
    startup_env::prepare();
    if parent::wanted() {
        std::process::exit(parent::run()?);
    }
    run()
}

#[tokio::main]
async fn run() -> anyhow::Result<()> {
    let boot = Instant::now();
    // Before any thread or child can see NOTIFY_SOCKET.
    let notifier = sdnotify::Notifier::from_env();
    let mut cli = cli::Cli::parse(std::env::args().skip(1))?;
    let home = if cli.pair_page {
        None
    } else {
        daemon_config::resolve_home()
    };
    if let Some(home) = home.as_deref() {
        store::atomic::secure_home(home);
        // `startupPersisted`, for `daemon.config.reload`'s restart-required paths.
        daemon_config_store::snapshot_startup(home);
        resources::init(home);
    }
    // A supervised run without the worker (`standalone.rs`): `--no-worker`, or the env.
    if let Some(spec) = cli.supervise.as_mut() {
        spec.no_worker = standalone::resolve_no_worker(
            spec.no_worker,
            branding::env_value("RS_NO_WORKER"),
            branding::env_value("RS_LEGACY_WORKER"),
            standalone::legacy_worker_configured(home.as_deref()),
            standalone::NO_WORKER_DEFAULT,
        );
    }
    let guest = guest_daemon::Guest::from_env(
        branding::GUEST_ACCESS_ENABLED,
        std::env::var_os(guest_daemon::CONFIG_ENV),
        home.as_deref(),
    )
    .map_err(anyhow::Error::msg)?;
    if let Some(guest) = &guest {
        // The restrictions are this process's: a Node worker has none of them.
        if cli.supervise.as_ref().is_some_and(|s| !s.no_worker)
            || std::env::var_os("FROGG_RS_UPSTREAM").is_some()
        {
            anyhow::bail!("Guest mode runs without the Node worker");
        }
        guest
            .sign_out_if_changed(home.as_deref().expect("checked by from_env"))
            .map_err(anyhow::Error::msg)?;
        guest_daemon::turn_project_commands_off();
    }
    let no_worker = cli.supervise.as_ref().is_some_and(|s| s.no_worker) || guest.is_some();
    if no_worker {
        // Before anything reads them: with nothing to forward to, every area is native.
        standalone::apply_native_defaults();
    }
    let log_cfg = log_env::persisted(home.as_deref());
    let env_lookup = |k: &str| std::env::var(k).ok();
    let log_file = home.as_deref().filter(|_| no_worker);
    let sink = log_env::sink(&env_lookup, &log_cfg, log_file.is_some());
    // RUST_LOG still wins for fine-grained filters; otherwise Node's LOG_* env and config.
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| sink.level.into())
    };
    match (log_file, sink.json) {
        // Nothing else writes daemon.log without a worker: the front's own lines go there.
        (Some(home), true) => tracing_subscriber::fmt()
            .json()
            .with_writer(standalone::LogWriter(open_log(home)))
            .with_env_filter(filter())
            .init(),
        (Some(home), false) => tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(standalone::LogWriter(open_log(home)))
            .with_env_filter(filter())
            .init(),
        (None, true) => tracing_subscriber::fmt()
            .json()
            .with_writer(std::io::stderr)
            .with_env_filter(filter())
            .init(),
        (None, false) => tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_env_filter(filter())
            .init(),
    }
    startup_env::log_ignored();
    if cli.pair_page {
        // The stateless pairing-page service: no home, no config, no worker.
        return pair_page::run_standalone().await;
    }
    let persisted = daemon_config::load(home.as_deref())
        // stderr alone is easy to miss when the log goes to daemon.log.
        .inspect_err(|error| tracing::error!("{error}. The daemon does not start"))
        .map_err(anyhow::Error::msg)?;
    let config = config::Config::from_env(persisted.listen.as_deref())?;
    if let Some(home) = home.as_deref() {
        store::startup_check(home);
    }

    if let Some(args) = cli.supervise.as_ref() {
        agents::sidecar::set_supervised(args.node.clone(), &args.worker);
        voice::sidecar::set_supervised(args.node.clone(), &args.worker);
        plugins::host::set_supervised(args.node.clone(), &args.worker);
    }
    let mut lifecycle_rx = None;
    let retry_bind = cli.supervise.is_some();
    let supervised = match cli.supervise {
        Some(spec) if spec.no_worker => {
            let lock = prepare_standalone(&spec, home.as_deref(), &config)?;
            let (lock, rx) = standalone::activate(lock);
            spawn_lock_heartbeat(lock);
            lifecycle_rx = Some(rx);
            None
        }
        Some(spec) => Some(prepare_supervision(spec, home.as_deref(), &config)?),
        None => None,
    };

    // Before any work starts: a daemon that cannot listen must not resume chats or stop the
    // processes of another one. Clients that connect now wait until it serves.
    let retry_delay = std::time::Duration::from_secs(1);
    let listener = config.listen.bind(retry_bind, retry_delay).await?;

    // A fixed upstream keeps its sender alive for the life of the process.
    let (fixed_upstream, mut upstream) = watch::channel(config.upstream.clone());
    let mut expects_upstream = config.upstream.is_some();
    if let Some(prep) = supervised.as_ref() {
        upstream = prep.upstream.clone();
        expects_upstream = true;
    }

    // The session channel: the supervisor's own secret, or, for a fixed upstream (the
    // parity harness), one shared through FROGG_RS_CHANNEL_SECRET with that worker.
    let channel = match supervised.as_ref() {
        Some(s) => Some((s.channel_secret.clone(), s.upstream.clone())),
        None => std::env::var("FROGG_RS_CHANNEL_SECRET")
            .ok()
            .filter(|secret| secret.len() >= 32 && config.upstream.is_some())
            .map(|secret| (secret, upstream.clone())),
    };
    std::env::remove_var("FROGG_RS_CHANNEL_SECRET");

    // Re-read so a token the supervisor just created is honoured.
    let persisted = daemon_config::load(home.as_deref()).map_err(anyhow::Error::msg)?;
    let auth_required = persisted.auth.password_hash.is_some() || persisted.auth.is_claimed();
    let state = Arc::new(AppState {
        server_id: persisted.server_id.clone(),
        upstream,
        expects_upstream,
        auth: match guest {
            Some(_) => daemon_config::AuthStore::new(home.clone(), persisted.auth).for_guest(),
            None => daemon_config::AuthStore::new(home.clone(), persisted.auth),
        },
        fixed_origins: auth::fixed_allowed_origins(branding::SCHEME, &config.listen),
        allow_pairing_hostname: persisted.allow_pairing_hostname,
        hostname: hostname(),
        home: home.clone(),
        listen: config.listen.to_string(),
        http_proxy: http_proxy::HttpProxy::new(),
        auth_limiter: auth_rate_limit::AuthFailureLimiter::default(),
        web_ui_dist: config.web_ui_dist.clone(),
        terminal_registry: config
            .native_terminals
            .then_some(())
            .filter(|_| guest.is_none())
            .map(|_| terminals::Registry::new(home.clone())),
        native_workspaces: config.native_workspaces,
        files: home
            .as_deref()
            .filter(|_| store::native_store_enabled())
            .map(|home| Arc::new(files::FilesCtx::load(home))),
        validate_protocol: config.validate_protocol,
        agents: home
            .as_deref()
            .filter(|_| agents::enabled())
            .map(|home| match &guest {
                Some(guest) => agents::Hub::load_for_guest(home, guest.grants.clone()),
                None => agents::Hub::load(home),
            }),
        push: home
            .as_deref()
            .filter(|_| push::enabled())
            .map(|home| push::native::PushService::new(home, persisted.server_id.clone())),
        plugins: home
            .as_deref()
            .filter(|_| plugins::enabled() && guest.is_none())
            .map(|home| {
                let host = plugins::host::launch().map(|l| plugins::host::PluginHost::new(l, home));
                plugins::service::PluginService::new(home, host)
            }),
        guest,
        channel_secret: channel.as_ref().map(|(secret, _)| secret.clone()),
        devices: home.as_deref().filter(|_| !expects_upstream).map(|home| {
            Arc::new(device_store::Devices::new(
                home,
                &persisted.server_id,
                &hostname(),
                &config.listen.to_string(),
            ))
        }),
        local_mcp: (channel.is_none() && !expects_upstream && mcp::enabled())
            .then(|| Arc::new(mcp::LocalMcp::load(home.as_deref()))),
        live: channel.as_ref().map(|(secret, upstream)| {
            Arc::new(live::LiveCtx {
                secret: secret.clone(),
                upstream: upstream.clone(),
                proxy: http_proxy::HttpProxy::new(),
            })
        }),
    });

    // The hub answers the account RPCs, so it also keeps the account commands current.
    if let (Some(_), Some(home)) = (state.agents.as_ref(), home.as_deref()) {
        let user_home = agents::user_home();
        agents::provider_rpc::sync_account_aliases(home, std::path::Path::new(&user_home));
    }

    // The hub owns agent records, so Node's startup workspaceId backfill runs here.
    if let (Some(hub), Some(home)) = (state.agents.as_ref(), home.as_deref()) {
        let file = store::Layout::new(home).workspaces_file();
        hub.backfill_workspace_ids(&store::registry::load_workspaces(&file));
    }
    // Native agents reach Node over the session channel for what it still owns
    // (workspace provisioning, the MCP injection settings).
    if let (Some(hub), Some(live)) = (state.agents.as_ref(), state.live.as_ref()) {
        hub.set_node(live.clone());
    }
    // Hub relationships and executions follow the agents they create.
    let hub_installed = state.agents.is_some() && home.is_some() && state.guest.is_none();
    hostsvc::hello::set_daemon(hostsvc::hello::Daemon {
        server_id: state.server_id.clone(),
        hostname: state.hostname.clone(),
        version: DAEMON_VERSION.to_string(),
        native: hostsvc::hello::Native {
            workspaces: state.native_workspaces,
            files: state.files.is_some(),
            agents: state.agents.is_some(),
            terminals: state.terminal_registry.is_some(),
            plugins: state.plugins.is_some(),
            connector: hub_installed,
            hub: hub_installed,
            devices: state.devices.is_some(),
            dev_daemon: home.is_some(),
            service: home.is_some(),
            web_ui: home.is_some()
                && !state.expects_upstream
                && config.upstream.is_none()
                && state.guest.is_none(),
            user_profiles: state.devices.is_some()
                && home
                    .as_deref()
                    .and_then(identity::IdentityStore::shared)
                    .is_some(),
        },
    });
    // Off for a guest: the Hub and the connector let others in, the relay and the Companion go out
    // by themselves. A sandbox has no sandboxes either.
    let for_owner = state.guest.is_none();
    if let Some(home) = home
        .as_deref()
        .filter(|_| for_owner && !state.expects_upstream)
    {
        guests::init(branding::GUEST_ACCESS_ENABLED, home);
    }
    if let (Some(hub), Some(home), true) = (state.agents.as_ref(), home.as_deref(), for_owner) {
        hubexec::install(
            home,
            &state.server_id,
            &state.hostname,
            hub.clone(),
            state.live.clone(),
        );
    }

    // Profiles phase 2: re-stamp history when an identifier verifies, and apply plugin
    // attestations dropped into the inbox even while no client asks.
    if let Some(hub) = state.agents.clone() {
        identity::attest::install_restamp(Box::new(move |principal, user, name| {
            hub.restamp_sender(principal, user, name)
        }));
    }
    if let Some(home) = home.clone().filter(|_| state.devices.is_some()) {
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(3));
            loop {
                tick.tick().await;
                if !identity::attest::inbox_dir(&home).is_dir() {
                    continue;
                }
                let home = home.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(store) = identity::IdentityStore::shared(&home) {
                        for user in identity::attest::drain_inbox(&home, &store) {
                            let _ =
                                device_rpc::events().send(device_rpc::DeviceEvent::Profile(user));
                        }
                    }
                })
                .await;
            }
        });
    }

    // Native workspaces: this front is the single writer of the workspace registry files.
    // Node's registry queues its changes for it over the session channel.
    if config.native_workspaces {
        if let Some(home) = home.as_ref() {
            let node = channel
                .as_ref()
                .map(|(secret, upstream)| workspaces::registry::NodeLink {
                    secret: secret.clone(),
                    upstream: upstream.clone(),
                    proxy: http_proxy::HttpProxy::new(),
                });
            let registry = Arc::new(workspaces::registry::Registry::new(home, node));
            workspaces::registry::install(registry.clone());
            workspaces::registry::spawn(registry.clone());
            workspaces::git_limits::follow_config(home);
            workspaces::reconcile::spawn(registry.clone());
            // With native agents too, descriptors, fetch_workspaces and workspace_update are
            // this front's (workspaces/directory.rs).
            if let Some(hub) = state.agents.as_ref() {
                workspaces::directory::install(hub.clone(), registry.clone());
            }
            workspaces::archive_policy::spawn(registry);
            // Scripts run in this front's terminals; it owns their state and routes.
            if let Some(terminals) = state.terminal_registry.clone() {
                let node =
                    channel
                        .as_ref()
                        .map(|(secret, upstream)| workspaces::registry::NodeLink {
                            secret: secret.clone(),
                            upstream: upstream.clone(),
                            proxy: http_proxy::HttpProxy::new(),
                        });
                let scripts = Arc::new(scripts::service::Scripts::new(
                    terminals,
                    node,
                    config.listen.port(),
                ));
                scripts::service::install(scripts.clone());
                scripts::service::spawn(scripts.clone());
                // A Node daemon behind this front opens it itself.
                let env = |key: &str| std::env::var(key).ok();
                if let Some(listen) = scripts::service::separate_listen(home, &env)
                    .filter(|_| !state.expects_upstream)
                {
                    tokio::spawn(serve_services(listen, scripts));
                }
            }
            if let Some(terminals) = state.terminal_registry.as_ref() {
                workspaces::archive::install_terminals(terminals.clone());
                if let Some(home) = Some(home.clone()).filter(|_| !state.expects_upstream) {
                    agent_hooks::start(home);
                }
            }
        }
    }

    memory_trim::spawn();
    stall::spawn();

    // Native relay (FROGG_RS_NATIVE_RELAY): this front resolves relay config, owns the keypair,
    // sockets and E2EE, and runs with or without Node behind it.
    if relay::transport::enabled() && for_owner {
        if let Some(home) = home.as_ref() {
            relay::transport::spawn(Arc::new(relay::transport::RelayCtx {
                node: channel.clone(),
                proxy: http_proxy::HttpProxy::new(),
                home: home.clone(),
                server_id: state.server_id.clone(),
            }));
        }
    }

    // Native push (FROGG_RS_NATIVE_PUSH): tokens, presence, decision and delivery live here;
    // attention comes from the native hub or, for what Node runs, from Node's outbox.
    if let Some(service) = state.push.as_ref() {
        service.watch_devices();
        if let Some(hub) = state.agents.as_ref() {
            service.watch_agents(hub);
        }
        if let Some(terminals) = state.terminal_registry.as_ref() {
            service.watch_terminals(terminals);
        }
        if let Some((secret, upstream)) = channel.as_ref() {
            push::spawn(Arc::new(push::PushCtx {
                secret: secret.clone(),
                upstream: upstream.clone(),
                proxy: http_proxy::HttpProxy::new(),
                service: service.clone(),
            }));
        }
    }

    // Native host services (FROGG_RS_NATIVE_HOST): opt-in usage statistics.
    if let Some(home) = home.as_deref().filter(|_| hostsvc::enabled()) {
        Arc::new(hostsvc::usage_stats::Reporter::new(
            home,
            env!("CARGO_PKG_VERSION"),
            &format!("{}-daemon", branding::ID),
            branding::COLLECTOR_URL,
        ))
        .spawn();
    }

    // The Claude connector follows native agents: its tools act through the hub.
    if let (Some(hub), Some(home), true) = (state.agents.as_ref(), home.as_deref(), for_owner) {
        connector::install(home, &state.server_id, hub.clone());
    }

    // The Companion follows native agents: its tools act through the hub.
    if let (Some(hub), Some(home), true) = (state.agents.as_ref(), home.as_deref(), for_owner) {
        let weak = Arc::downgrade(&state);
        let hub_for_mcp = hub.clone();
        let companion = companion::install(
            home,
            hub.clone(),
            Arc::new(move |params| {
                let (weak, hub) = (weak.clone(), hub_for_mcp.clone());
                Box::pin(async move {
                    let state = weak.upgrade()?;
                    let node = state.connector_node();
                    let services = mcp::Services {
                        agents: Some(hub),
                        terminals: None,
                    };
                    mcp::call_tool_without_caller(
                        &services,
                        &node.proxy,
                        node.upstream.as_deref(),
                        node.secret.as_deref(),
                        &params,
                    )
                    .await
                })
            }),
        );
        // A slow CLI probe must not hold the listener: past the bound it finishes in the
        // background and reaches each connection's next server_info, as in Node.
        let boot = tokio::spawn(async move { companion.refresh_at_boot().await });
        if tokio::time::timeout(std::time::Duration::from_secs(3), boot)
            .await
            .is_err()
        {
            tracing::debug!("companion capability probe still running at listen");
        }
    }
    // No worker: this front measures Frogg-owned storage and broadcasts the growing-storage
    // alert (`storage-alerts.ts`). With one, Node does.
    if let Some(hub) = state.agents.as_ref() {
        workspaces::storage::install_hub(hub.clone());
    }
    if home.is_some() && !state.expects_upstream {
        workspaces::owned_storage::start_alert_monitor(state.push.clone());
        hostsvc::usage::start(state.agents.clone());
        workspaces::branch_hygiene::start_sweep();
        workspaces::forgotten::start(state.push.clone());
        workspaces::owned_storage::start_stale_sweep();
        workspaces::owned_storage::start_debris_sweep();
        skills::retired::spawn_removal();
    }
    // Skills follow launches: native agents render them and apply the owner's choices.
    if let Some(home) = home.as_deref().filter(|_| agents::enabled()) {
        skills::install(home);
    }
    // Provider processes a crashed or killed previous daemon left behind, then this one's.
    if let Some(home) = home.as_deref() {
        let killed = agents::procs::init(home);
        if !killed.is_empty() {
            tracing::warn!(
                count = killed.len(),
                "killed provider processes left by a previous daemon"
            );
        }
    }
    if let Some(hub) = state.agents.as_ref() {
        hub.spawn_idle_sweep();
        hub.spawn_text_backfill();
        hub.spawn_process_lifecycle();
        // Turns a planned stop cut off continue now (`interruptedTurn`).
        if agents::lifecycle::resume_enabled() {
            // In the background: loading a chat's history can take as long as its provider.
            let hub = hub.clone();
            tokio::spawn(async move {
                hub.resume_interrupted(agents::lifecycle::now_ms()).await;
            });
        }
    }

    // Native plugins (FROGG_RS_NATIVE_PLUGINS): installed plugins activate at boot.
    if let Some(host) = state.plugins.as_ref() {
        let conn = agents::ConnRef::default();
        conn.lock().unwrap().identity.plugins = true;
        host.set_services(plugins::bridge::Services {
            agents: state.agents.clone(),
            live: state.live.clone(),
            conn,
            home: home.clone(),
            push: state.push.clone(),
        });
        host.start();
    }

    if let Some(guest) = state.guest.clone() {
        tokio::spawn(async move { guest.add_project().await });
    }

    let app = build_router(state.clone());

    // With no worker, this front answers the hello: like Node's bootstrap, it resolves the
    // Companion's capability (the CLI sign-in probe) before it listens, so the first
    // server_info already carries it rather than being re-sent moments later.
    if let (false, Some(rt)) = (state.expects_upstream, companion::runtime()) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rt.refresh()).await;
    }

    // None on a socket or pipe: whatever needs an address to give out goes without.
    let bound = listener.address()?;
    relay::transport::set_front_addr(match bound {
        Some(bound) => bound,
        None => listen::serve_own_dials(app.clone()).await?,
    });
    // `createTerminalActivityUrl`: hooks in our terminals report here.
    if let (Some(registry), Some(bound)) = (state.terminal_registry.as_ref(), bound) {
        let ip = bound.ip();
        let host = if ip.is_unspecified() || ip.is_loopback() {
            if ip.is_ipv6() {
                "[::1]".to_string()
            } else {
                "127.0.0.1".to_string()
            }
        } else if ip.is_ipv6() {
            format!("[{ip}]")
        } else {
            ip.to_string()
        };
        registry.set_activity_url(Some(format!(
            "http://{host}:{}/api/terminal-activity",
            bound.port()
        )));
    }
    // With no worker the front owns the MCP token, so native agents get it from here.
    if let Some(local) = state.local_mcp.as_ref() {
        if let Some(bound) = bound {
            local.bind(bound);
        }
        if let Some(hub) = state.agents.as_ref() {
            hub.set_local_mcp(local.clone());
        }
    }
    // The web client's own server (`web_ui_server.rs`) when no worker would run Node's.
    if let (Some(home), false, None, true) = (
        home.as_deref(),
        state.expects_upstream,
        &config.upstream,
        for_owner,
    ) {
        let gate_state = state.clone();
        let gate: web_ui_server::Gate = std::sync::Arc::new(move |peer, headers| {
            let state = gate_state.clone();
            Box::pin(async move { claim_gate(&state, peer, &headers).await })
        });
        let mut options = web_ui_server::options_from(
            home,
            bound.map_or(0, |b| b.port()),
            state.hostname.clone(),
            Some(gate),
        );
        let auth_state = state.clone();
        options.is_https = Some(std::sync::Arc::new(move |peer, headers| {
            request_scheme(&auth_state.auth.current(), peer, headers) == "https"
        }));
        if state.live.is_none() && state.devices.is_some() {
            options.login = Some(web_login_hooks(state.clone()));
        }
        let server = std::sync::Arc::new(web_ui_server::WebUiServer::new(options));
        web_ui_server::install(server.clone());
        tokio::spawn(async move { server.start_on_launch().await });

        // Local speech models the voice settings need, downloaded in the background.
        if voice::conn::enabled() {
            voice::models::spawn_watch(&voice::service::shared());
        }

        // Provider CLIs the owner wants kept current (`providerUpdates.autoUpdate`).
        let user_home = std::path::PathBuf::from(agents::user_home());
        agents::provider_rpc::spawn_auto_update(home.to_path_buf(), user_home);

        // Scheduled self-update (`daemon.autoUpdate`), off unless the owner turned it on.
        let agents = state.agents.clone();
        daemon_auto_update::AutoUpdater::new(
            daemon_update::Service::global(home, &state.listen),
            home,
            Box::new(move || agents.as_ref().is_some_and(|hub| hub.any_running())),
        )
        .spawn();
    }
    tracing::info!(
        elapsed_ms = boot.elapsed().as_millis() as u64,
        listen = %bound.map_or_else(|| config.listen.to_string(), |b| b.to_string()),
        upstream = config.upstream.as_deref().unwrap_or(if expects_upstream { "<supervised>" } else { "<none>" }),
        auth_required,
        native_terminals = config.native_terminals,
        native_workspaces = config.native_workspaces,
        validate_protocol = config.validate_protocol,
        web_ui = state.web_ui_dist.as_ref().map(|d| d.display().to_string()).unwrap_or_default(),
        home = home.as_ref().map(|h| h.display().to_string()).unwrap_or_default(),
        "Server listening"
    );

    // Opt-in for harnesses that spawn the front: leave when the parent is gone.
    #[cfg(unix)]
    if std::env::var("FROGG_RS_EXIT_WITH_PARENT").is_ok_and(|v| v == "1") {
        let parent = unsafe { libc::getppid() };
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                tick.tick().await;
                if unsafe { libc::getppid() } != parent {
                    std::process::exit(0);
                }
            }
        });
    }

    // Clients can connect from here on; the worker starts behind the listener.
    let (done_tx, done_rx) = oneshot::channel::<i32>();
    let stop = match supervised {
        Some(prep) => Some(prep.start(done_tx)),
        None => {
            drop(done_tx);
            None
        }
    };
    // systemd `Type=notify`: up once the listener is bound; then the watchdog heartbeat.
    notifier.ready_and_watch();

    let interrupt_hub = state.agents.clone();
    let shutdown = async move {
        #[cfg(unix)]
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        #[cfg(unix)]
        let terminate = sigterm.recv();
        // Windows: console close and logoff/shutdown are the terminate equivalents. A
        // TerminateProcess (Node's `process.kill`) is not catchable; the worker then sees its
        // channel close and exits on its own.
        #[cfg(windows)]
        let mut ctrl_close = tokio::signal::windows::ctrl_close().expect("ctrl_close handler");
        #[cfg(windows)]
        let mut ctrl_shutdown =
            tokio::signal::windows::ctrl_shutdown().expect("ctrl_shutdown handler");
        #[cfg(windows)]
        let terminate = async {
            tokio::select! {
                _ = ctrl_close.recv() => {}
                _ = ctrl_shutdown.recv() => {}
            }
        };
        let lifecycle = async {
            match lifecycle_rx.as_mut() {
                Some(rx) => rx.recv().await,
                None => std::future::pending().await,
            }
        };
        let reason = tokio::select! {
            _ = tokio::signal::ctrl_c() => "supervisor_received_SIGINT",
            _ = terminate => "supervisor_received_SIGTERM",
            // Force-stopping the process above a daemon started by hand stops the daemon.
            _ = parent::orphaned() => "parent_gone",
            // No worker: `restart_server`/`shutdown_server` stop this process (`standalone.rs`).
            Some(kind) = lifecycle => match kind {
                standalone::Lifecycle::Restart => "client_restart_rpc",
                standalone::Lifecycle::Shutdown => "client_shutdown_rpc",
            },
            // Only a supervised run sends; standalone drops the sender and this disables.
            Ok(code) = done_rx => {
                if let Some(hub) = &interrupt_hub {
                    hub.mark_interrupted_turns();
                }
                return code;
            }
        };
        // A planned stop (service stop, update, CLI): turns in flight continue after the
        // restart. A crash or SIGKILL marks nothing; its children die with it.
        if let Some(hub) = &interrupt_hub {
            hub.mark_interrupted_turns();
        }
        match stop {
            // Supervised: stop the worker first, then exit with the supervisor.
            Some((handle, done)) => {
                handle.request(reason);
                done.await.unwrap_or(0)
            }
            None => 0,
        }
    };
    let plugin_host = state.plugins.clone();
    let (code_tx, code_rx) = oneshot::channel::<i32>();
    let stopped = async move {
        let code = shutdown.await;
        // Plugins deactivate (their own cleanup hooks) before the front leaves.
        if let Some(host) = plugin_host {
            host.stop().await;
        }
        guests::shutdown().await;
        let _ = code_tx.send(code);
        // Open client sockets would hold a graceful shutdown open; their upstream is gone,
        // so they get a moment to see the close and then the process leaves.
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            exit(code);
        });
    };
    listen::serve(listener, app, stopped).await?;
    drop(fixed_upstream);
    exit(code_rx.await.unwrap_or(0));
}

/// Serves the workspace services on `daemon.serviceProxy.listen`. The daemon runs without it when
/// the address is taken, says so, and keeps trying.
async fn serve_services(listen: String, scripts: Arc<scripts::service::Scripts>) {
    let served = async {
        let delay = std::time::Duration::from_secs(1);
        let listener = listen::Target::parse(&listen)?.bind(true, delay).await?;
        tracing::info!(%listen, "service proxy listening");
        let app = scripts::proxy::separate_app(scripts);
        anyhow::Ok(listen::serve(listener, app, std::future::pending()).await?)
    };
    if let Err(error) = served.await {
        tracing::error!(%listen, %error, "services are not published on daemon.serviceProxy.listen");
    }
}

/// Leaves the daemon; a standalone run releases its PID lock (and re-executes on restart).
fn exit(code: i32) -> ! {
    if standalone::active() {
        standalone::finish(code);
    }
    std::process::exit(code);
}

fn open_log(home: &std::path::Path) -> supervisor::LogFile {
    let env = |k: &str| std::env::var(k).ok();
    let (size, count) = log_env::rotate(&env, &log_env::persisted(Some(home)));
    supervisor::LogFile::open(
        log_path(home),
        size.and_then(|v| supervisor::parse_size(&v))
            .unwrap_or(10 << 20),
        count.unwrap_or(3),
    )
}

/// The supervised run's duties without the worker: the PID lock and the local token before
/// the listener opens. Worker arguments have no worker to reach; they are reported, not lost.
fn prepare_standalone(
    spec: &cli::SuperviseArgs,
    home: Option<&std::path::Path>,
    config: &config::Config,
) -> anyhow::Result<pidlock::PidLock> {
    let home = home.ok_or_else(|| anyhow::anyhow!("cannot resolve the daemon home"))?;
    std::fs::create_dir_all(home)?;
    let lock = match pidlock::PidLock::acquire(home, &config.listen.to_string()) {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    local_token::ensure(home)?;
    if !spec.worker_args.is_empty() {
        tracing::warn!(args = ?spec.worker_args, "no worker: these daemon arguments are ignored");
    }
    tracing::info!("starting without the Node worker; every native area is on");
    Ok(lock)
}

fn spawn_lock_heartbeat(lock: std::sync::Arc<pidlock::PidLock>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(pidlock::HEARTBEAT_INTERVAL);
        tick.tick().await;
        loop {
            tick.tick().await;
            if let Err(err) = lock.heartbeat() {
                tracing::error!("PID lock heartbeat failed: {err}");
                standalone::request(standalone::Lifecycle::Shutdown);
                return;
            }
        }
    });
}

struct Supervision {
    /// The per-daemon secret the worker trusts this front's session context by.
    channel_secret: String,
    supervisor: supervisor::Supervisor,
    upstream: supervisor::UpstreamUrl,
    stop: supervisor::StopHandle,
    lock: pidlock::PidLock,
}

/// Takes the PID lock and the local token before the listener opens, as the Node supervisor
/// does before it forks, so a second daemon fails fast and loopback clients can authenticate
/// from the first connection.
fn prepare_supervision(
    spec: cli::SuperviseArgs,
    home: Option<&std::path::Path>,
    config: &config::Config,
) -> anyhow::Result<Supervision> {
    let home = home.ok_or_else(|| anyhow::anyhow!("cannot resolve the daemon home"))?;
    std::fs::create_dir_all(home)?;
    let listen = config.listen.to_string();
    let lock = match pidlock::PidLock::acquire(home, &listen) {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    local_token::ensure(home)?;
    let log = open_log(home);
    let channel_secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let (supervisor, upstream, stop) = supervisor::Supervisor::new(
        supervisor::WorkerSpec {
            channel_secret: channel_secret.clone(),
            node: spec.node,
            node_args: spec.node_args,
            entry: spec.worker,
            args: spec.worker_args,
            public_listen: listen,
        },
        log,
    );
    Ok(Supervision {
        channel_secret,
        supervisor,
        upstream,
        stop,
        lock,
    })
}

impl Supervision {
    /// Starts the worker and the lock heartbeat. `done` receives the exit code once the
    /// supervisor has stopped and the lock is released.
    fn start(self, done: oneshot::Sender<i32>) -> (supervisor::StopHandle, oneshot::Receiver<i32>) {
        let lock = Arc::new(self.lock);
        let (finished_tx, finished_rx) = oneshot::channel::<i32>();
        let heartbeat_lock = lock.clone();
        let heartbeat_stop = self.stop.clone();
        let heartbeat = tokio::spawn(async move {
            let mut tick = tokio::time::interval(pidlock::HEARTBEAT_INTERVAL);
            tick.tick().await;
            loop {
                tick.tick().await;
                if let Err(err) = heartbeat_lock.heartbeat() {
                    eprintln!("PID lock heartbeat failed: {err}");
                    heartbeat_stop.request("pid_lock_ownership_lost");
                    return;
                }
            }
        });
        let supervisor = self.supervisor;
        tokio::spawn(async move {
            let exit = supervisor.run().await;
            heartbeat.abort();
            lock.release();
            let code = match exit {
                supervisor::Exit::Requested => 0,
                supervisor::Exit::WorkerExited(code) => code,
            };
            let _ = finished_tx.send(code);
            let _ = done.send(code);
        });
        (self.stop, finished_rx)
    }
}

fn log_path(home: &std::path::Path) -> std::path::PathBuf {
    let env = |k: &str| std::env::var(k).ok();
    log_env::file_path(&env, &log_env::persisted(Some(home)), home)
}

/// Serves the bundled browser UI. Returns 404 when no dist directory is
/// configured, which is the Node behaviour when the web UI is disabled.
/// Serves `/public/*` from `public` under the working directory, as Node's `staticDir` does.
async fn serve_public(request: axum::extract::Request) -> Response {
    serve_static_under(std::path::Path::new("public"), "/public", request).await
}

async fn serve_static_under(
    dir: &std::path::Path,
    prefix: &str,
    request: axum::extract::Request,
) -> Response {
    use tower::ServiceExt;
    let (mut parts, body) = request.into_parts();
    let rest = parts
        .uri
        .path()
        .strip_prefix(prefix)
        .unwrap_or("/")
        .to_string();
    let rest = if rest.is_empty() {
        "/".to_string()
    } else {
        rest
    };
    let Ok(uri) = rest.parse::<axum::http::Uri>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    parts.uri = uri;
    match tower_http::services::ServeDir::new(dir)
        .oneshot(axum::extract::Request::from_parts(parts, body))
        .await
    {
        Ok(response) => response.map(axum::body::Body::new),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn web_ui_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let client = state.client(peer, &headers);

    // Daemon-owned paths must never fall through to the SPA: answering 200 with
    // index.html turns a missing route into a silently corrupt response (a file
    // download that yields HTML). Proxy them, or fail loudly.
    if http_proxy::is_daemon_path(uri.path()) {
        // The Node daemon sees this proxy as a loopback caller, so the bearer
        // gate and route roles `createRequireBearerMiddleware` applies must be
        // applied here, in front of it.
        if let Some(response) =
            gate_daemon_route(&state, &client, request.method(), uri.path(), &headers)
        {
            return response;
        }
        // Only routes the gate above authorized carry the front's word;
        // bearer-free routes authenticate themselves in Node.
        let front = state
            .channel_secret
            .as_deref()
            .filter(|_| {
                uri.path().starts_with("/api/")
                    && !http_routes::bypasses_bearer(request.method().as_str(), uri.path())
            })
            .zip(auth::extract_http_bearer_token(header(
                &headers,
                "authorization",
            )))
            .map(|(secret, token)| (secret, state.auth.current().via(client.locality(), &token)));
        let upstream = state.upstream.borrow().clone();
        return match upstream {
            Some(url) => {
                state
                    .http_proxy
                    .forward(&url, request, &client, front)
                    .await
            }
            // A supervised worker that is (re)starting: tell the client to retry.
            None if state.expects_upstream => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            // Node's `app.use("/public", express.static("public"))`, behind the same gate.
            None if uri.path().starts_with("/public/") => serve_public(request).await,
            None => StatusCode::NOT_FOUND.into_response(),
        };
    }

    if request.method() != axum::http::Method::GET && request.method() != axum::http::Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(dist) = state.web_ui_dist.as_deref() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(page) = claim_gate(&state, peer, &headers).await {
        return page;
    }
    let accept_encoding = header(&headers, "accept-encoding");
    let Some(resolved) = web_ui::resolve(dist, uri.path(), accept_encoding) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(body) = tokio::fs::read(&resolved.file).await else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let mut response = Response::builder()
        .header("Content-Type", resolved.content_type)
        .header("Cache-Control", resolved.cache_control);
    if let Some(encoding) = resolved.content_encoding {
        response = response.header("Content-Encoding", encoding);
        // Content-Encoding varies by request, so caches must not share entries.
        response = response.header("Vary", "Accept-Encoding");
    }
    if resolved.is_index_html {
        response = response
            .header("Pragma", "no-cache")
            .header("Expires", "0")
            .header("Content-Security-Policy", web_ui::INDEX_CSP);
    }
    response
        .body(body.into())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// Guest mode, inside the host check: only the routes a guest daemon has, and for every other path
/// the web client behind its sign-in, so page and daemon share one port. Inert otherwise.
async fn guest_gate(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(guest) = state.guest.clone() else {
        return next.run(request).await;
    };
    let path = request.uri().path();
    if guest_daemon::serves(path) {
        // For the agents in here, with their own tokens; never through the tunnel.
        if path == "/mcp/agents" && !from_this_machine(peer, request.headers()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        return next.run(request).await;
    }
    if http_proxy::is_daemon_path(path) || path == "/pair" || path.starts_with("/code/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    let dist = state.web_ui_dist.clone().or_else(|| {
        let home = state.home.as_deref()?;
        web_ui_server::options_from(home, 0, String::new(), None).dist_dir
    });
    let port = listen::Target::parse(&state.listen)
        .ok()
        .and_then(|t| t.port());
    let sign_in = (
        guest_login_hooks(state.clone(), guest.clone(), port.unwrap_or(0)),
        guest.password_hash.clone(),
    );
    web_ui_server::serve_on_daemon_port(
        dist,
        &state.hostname,
        port.unwrap_or(0),
        sign_in,
        peer,
        request,
    )
    .await
}

fn guest_login_hooks(
    state: Arc<AppState>,
    guest: Arc<guest_daemon::Guest>,
    port: u16,
) -> web_login::Hooks {
    let known = state.clone();
    web_login::Hooks {
        username: true,
        sign_in: Arc::new(move |peer, headers, bytes, hash| {
            let (state, guest) = (state.clone(), guest.clone());
            Box::pin(async move {
                let Some(devices) = state.devices.as_ref() else {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                };
                let body = device_access::parse_body(header(&headers, "content-type"), &bytes);
                let address = netclass::throttle_key(&state.client(peer, &headers).ip);
                let browser = web_login::remembered(&headers, port, &hash);
                let body = body.unwrap_or_default();
                guest
                    .sign_in(devices, &address, browser.as_deref(), &body)
                    .await
            })
        }),
        device_known: Arc::new(move |id| {
            let devices = known.devices.as_ref();
            devices.is_some_and(|devices| devices.credential(id).is_some())
        }),
    }
}

/// `createClaimGate`: while nobody can authenticate yet (no password, no paired
/// device) the web UI serves the claim page to every visitor, loopback included,
/// since the app cannot connect until its device is registered. None: serve the app.
async fn claim_gate(state: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Option<Response> {
    let auth_config = state.auth.current();
    if http_native::daemon_claimed(&auth_config)
        || (state.live.is_none() && state.devices.is_none())
    {
        return None;
    }
    let use_tls = request_scheme(&auth_config, peer, headers) == "https";
    let store = device_store(state, &auth_config);
    let (outcome, offer) =
        device_access::issue_offer(store, header(headers, "host"), use_tls).await?;
    if outcome != "ok" {
        return None;
    }
    let url = offer.get("url")?.as_str()?;
    let endpoints: Vec<String> = offer
        .get("endpoints")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| e.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let qr = pairing_qr::svg(url);
    let html = pair_page::render_claim_gate(&pair_page::ClaimGate {
        hostname: &state.hostname,
        server_id: &state.server_id,
        version: DAEMON_VERSION,
        pairing_url: url,
        qr_svg: qr.as_deref(),
        expires_at: offer
            .get("expiresAt")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
        endpoints: &endpoints,
    });
    Some(pair_page::html_response(200, html))
}

/// Mirrors `createRequireBearerMiddleware` + `requiredRoleForHttpRoute` for the
/// routes proxied to Node. Returns a rejection, or None to let the request on.
fn gate_daemon_route(
    state: &AppState,
    client: &netclass::ClientAddr,
    method: &axum::http::Method,
    path: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    if !path.starts_with("/api/") || http_routes::bypasses_bearer(method.as_str(), path) {
        return None;
    }
    let token = auth::extract_http_bearer_token(header(headers, "authorization"));
    match state.auth.current().authorize_throttled(
        &state.auth_limiter,
        &client.ip,
        client.locality(),
        token.as_deref(),
    ) {
        auth::Decision::Ok(role) if role >= http_routes::required_role(path) => None,
        auth::Decision::Ok(_) => {
            Some((StatusCode::FORBIDDEN, Json(json!({ "error": "Forbidden" }))).into_response())
        }
        auth::Decision::RateLimited => {
            let retry = state
                .auth_limiter
                .retry_after_seconds(&netclass::throttle_key(&client.ip));
            Some(
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("retry-after", retry.max(1).to_string())],
                    Json(json!({ "error": "Too many failed attempts" })),
                )
                    .into_response(),
            )
        }
        decision => {
            tracing::warn!(?decision, client = %client.ip, path, "rejected proxied daemon route");
            let body = if decision == auth::Decision::Unclaimed {
                json!({ "error": "Unauthorized", "setup": "unclaimed" })
            } else {
                json!({ "error": "Unauthorized" })
            };
            Some((StatusCode::UNAUTHORIZED, Json(body)).into_response())
        }
    }
}

async fn health() -> impl IntoResponse {
    Json(json!({ "status": "ok", "timestamp": now_iso8601() }))
}

/// Discovery CORS: any origin may read identity, and Chromium's Private Network
/// Access preflight is answered, exactly as `identity-route.ts` does. LAN
/// scanners fetch this cross-origin before pairing, so it must not depend on
/// the CORS allowlist.
fn discovery_headers(response: Response) -> Response {
    let mut response = response;
    let headers = response.headers_mut();
    headers.insert("Access-Control-Allow-Origin", "*".parse().unwrap());
    headers.insert(
        "Access-Control-Allow-Methods",
        "GET, OPTIONS".parse().unwrap(),
    );
    headers.insert(
        "Access-Control-Allow-Private-Network",
        "true".parse().unwrap(),
    );
    headers.insert("Cache-Control", "no-store".parse().unwrap());
    response
}

async fn identity_preflight() -> Response {
    let mut response = discovery_headers(StatusCode::NO_CONTENT.into_response());
    response
        .headers_mut()
        .insert("Access-Control-Max-Age", "600".parse().unwrap());
    response
}

async fn identity(State(state): State<Arc<AppState>>) -> Response {
    let auth = state.auth.current();
    let body = http_native::identity_body(
        http_native::IdentityInput {
            brand: json!(crate::branding::identity()),
            server_id: &state.server_id,
            hostname: &state.hostname,
            version: DAEMON_VERSION,
            listen: &state.listen,
            connected_clients: http_native::connected_clients(),
        },
        &auth,
    );
    discovery_headers(Json(body).into_response())
}

/// `GET /api/setup/status`: native behind `FROGG_RS_NATIVE_STORE`. The public
/// shape comes from the front's own auth state. An owner caller also gets the
/// security posture, which the worker computes; the front checks the caller is
/// an owner and reads the rest over its session channel.
async fn setup_status(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    // A front without a worker answers too, whatever the flag: there is no Node to ask.
    let workerless = !state.expects_upstream && state.upstream.borrow().is_none();
    if !store::native_store_enabled() && !workerless {
        return web_ui_handler(state, peer, request).await;
    }
    let authorization = header(request.headers(), "authorization").map(str::to_owned);
    let client = state.client(peer.0, request.headers());
    let auth_config = state.auth.current();
    let mut body = http_native::setup_status_body(&auth_config);
    if let Some(authorization) = authorization {
        let token = auth::extract_http_bearer_token(Some(&authorization));
        // `hasLocalCredential`: a real credential carrying the owner role.
        let owner = token.as_deref().is_some_and(|token| {
            auth_config.authorize_throttled(
                &state.auth_limiter,
                &client.ip,
                client.locality(),
                Some(token),
            ) == auth::Decision::Ok(auth::Role::Owner)
        });
        if owner {
            let Some(live) = state.live.as_ref() else {
                if workerless {
                    // No worker: the front computes the posture itself.
                    let extra = hostsvc::security::setup_status_extra(
                        &auth_config,
                        &state.listen,
                        state.home.as_deref(),
                    );
                    if let (Some(out), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
                        out.extend(extra.clone());
                    }
                    let mut response = Json(body).into_response();
                    response
                        .headers_mut()
                        .insert("Cache-Control", "no-store".parse().unwrap());
                    return response;
                }
                // No channel to the worker: it answers the owner shape itself.
                return web_ui_handler(state, peer, request).await;
            };
            let Some(security) = live.query("security").await else {
                return web_ui_handler(state, peer, request).await;
            };
            if let (Some(out), Some(extra)) = (body.as_object_mut(), security.as_object()) {
                for key in ["passwordEnabled", "trustLan", "posture"] {
                    if let Some(value) = extra.get(key) {
                        out.insert(key.into(), value.clone());
                    }
                }
            }
        }
    }
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert("Cache-Control", "no-store".parse().unwrap());
    response
}

/// The claim and pairing-request routes over the session channel
/// (`device_access.rs`). Without a channel, or when the worker does not answer
/// the store step, the request goes to the worker as before. Browser callers get
/// Node's CORS answer through `native_cors`.
fn device_access_native(state: &AppState, _request: &axum::extract::Request) -> bool {
    state.live.is_some() || state.devices.is_some()
}

/// Where a device-access store step runs: the worker, else the front's own stores.
fn device_store<'a>(state: &'a AppState, auth: &'a auth::AuthConfig) -> device_access::Store<'a> {
    match (state.live.as_deref(), state.devices.as_deref()) {
        (Some(live), _) => device_access::Store::Worker(live),
        (None, Some(devices)) => device_access::Store::Native(devices, auth),
        (None, None) => unreachable!("checked by device_access_native"),
    }
}

/// Node's CORS middleware for the routes the front answers itself: a browser
/// origin the worker allows (`/internal/front/cors`) gets the same four headers.
/// A reply the worker produced already carries them when they apply.
async fn native_cors(
    State(state): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = request.uri().path();
    // Not HTTP answers a page reads, and the socket checks `Origin` itself.
    if path == "/ws" {
        return next.run(request).await;
    }
    let origin = header(request.headers(), "origin").map(str::to_owned);
    let host = header(request.headers(), "host").map(str::to_owned);
    // Node answers every preflight with a bare 204. Discovery and the connector have their own.
    let own_preflight = path == "/api/identity"
        || path.starts_with("/connector/")
        || path.starts_with("/.well-known/");
    let mut response = if request.method() == axum::http::Method::OPTIONS && !own_preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(request).await
    };
    let Some(origin) = origin else {
        return response;
    };
    if response
        .headers()
        .contains_key("access-control-allow-origin")
    {
        return response;
    }
    let allowed = match state.live.as_ref() {
        Some(live) => live.cors_allowed(&origin, host.as_deref()).await == Some(true),
        // No worker: `isCorsOriginAllowed` over the configured and fixed origins.
        None => {
            state.devices.is_some()
                && state
                    .allowed_origins()
                    .iter()
                    .any(|a| a == "*" || *a == origin)
                || web_ui_server::global()
                    .is_some_and(|w| w.is_web_client_origin(Some(&origin), host.as_deref()))
        }
    };
    if allowed {
        if let Ok(value) = origin.parse() {
            let headers = response.headers_mut();
            headers.insert("Access-Control-Allow-Origin", value);
            headers.insert(
                "Access-Control-Allow-Methods",
                "GET, POST, DELETE, OPTIONS".parse().unwrap(),
            );
            headers.insert(
                "Access-Control-Allow-Headers",
                "Content-Type, Authorization".parse().unwrap(),
            );
            headers.insert("Access-Control-Allow-Credentials", "true".parse().unwrap());
        }
    }
    response
}

/// Re-sends a request whose body the front already read to the worker.
async fn forward_read_request(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    parts: axum::http::request::Parts,
    bytes: axum::body::Bytes,
) -> Response {
    let request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
    web_ui_handler(state, peer, request).await
}

async fn setup_claim(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if !device_access_native(&state, &request) {
        return web_ui_handler(state, peer, request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let content_type = header(&parts.headers, "content-type").map(str::to_owned);
    let parsed = device_access::parse_body(content_type.as_deref(), &bytes);
    // `isLocalClaimant`: a loopback client presenting the local token.
    let token = auth::extract_http_bearer_token(header(&parts.headers, "authorization"));
    let auth_config = state.auth.current();
    let client = state.client(peer.0, &parts.headers);
    let local_claimant = client.locality() == netclass::Locality::Loopback
        && token
            .as_deref()
            .zip(auth_config.local_token.as_deref())
            .is_some_and(|(t, l)| {
                bool::from(subtle::ConstantTimeEq::ct_eq(t.as_bytes(), l.as_bytes()))
            });
    let key = netclass::throttle_key(&client.ip);
    let store = device_store(&state, &auth_config);
    match device_access::claim(store, &state.auth_limiter, &key, local_claimant, parsed).await {
        Some(response) => response,
        None => forward_read_request(state, peer, parts, bytes).await,
    }
}

/// `POST /api/identity/proof` (`device-access-routes.ts`). The worker answers it
/// when there is one; without a worker the front signs with its own daemon key.
async fn identity_proof(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    let Some(devices) = state.devices.clone().filter(|_| state.live.is_none()) else {
        return web_ui_handler(state, peer, request).await;
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let content_type = header(&parts.headers, "content-type").map(str::to_owned);
    let Ok(parsed) = device_access::parse_body(content_type.as_deref(), &bytes) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match devices.identity_proof(&parsed) {
        Ok(body) => (
            [(axum::http::header::CACHE_CONTROL, "no-store")],
            Json(body),
        )
            .into_response(),
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))).into_response(),
    }
}

async fn setup_request(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if !device_access_native(&state, &request) {
        return web_ui_handler(state, peer, request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let content_type = header(&parts.headers, "content-type").map(str::to_owned);
    let parsed = device_access::parse_body(content_type.as_deref(), &bytes);
    let client = state.client(peer.0, &parts.headers);
    let key = netclass::throttle_key(&client.ip);
    let auth_config = state.auth.current();
    let store = device_store(&state, &auth_config);
    match device_access::request(store, &state.auth_limiter, &key, &client.ip, parsed).await {
        Some(response) => response,
        None => forward_read_request(state, peer, parts, bytes).await,
    }
}

async fn auth_login(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if !device_access_native(&state, &request) {
        return web_ui_handler(state, peer, request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let content_type = header(&parts.headers, "content-type").map(str::to_owned);
    let parsed = device_access::parse_body(content_type.as_deref(), &bytes);
    let client = state.client(peer.0, &parts.headers);
    let key = netclass::throttle_key(&client.ip);
    let auth_config = state.auth.current();
    let hash = auth_config.password_hash.clone();
    let store = device_store(&state, &auth_config);
    match device_access::login(store, &state.auth_limiter, &key, hash, parsed).await {
        Some(response) => response,
        None => forward_read_request(state, peer, parts, bytes).await,
    }
}

/// Signs a browser in with the web client's password (`web_login.rs`), registering it as a
/// device the way `/api/auth/login` does with the daemon's.
fn web_login_hooks(state: Arc<AppState>) -> web_login::Hooks {
    let known = state.clone();
    web_login::Hooks {
        sign_in: Arc::new(move |peer, headers, bytes, hash| {
            let state = state.clone();
            Box::pin(async move {
                let content_type = header(&headers, "content-type");
                let parsed = device_access::parse_body(content_type, &bytes);
                let key = netclass::throttle_key(&state.client(peer, &headers).ip);
                let auth_config = state.auth.current();
                let store = device_store(&state, &auth_config);
                device_access::login(store, &state.auth_limiter, &key, Some(hash), parsed)
                    .await
                    .unwrap_or_else(|| StatusCode::SERVICE_UNAVAILABLE.into_response())
            })
        }),
        device_known: Arc::new(move |id| {
            known
                .devices
                .as_ref()
                .is_some_and(|devices| devices.credential(id).is_some())
        }),
        username: false,
    }
}

/// express `req.protocol`: X-Forwarded-Proto only from a trusted proxy peer.
fn request_scheme(auth: &auth::AuthConfig, peer: SocketAddr, headers: &HeaderMap) -> &'static str {
    let forwarded = header(headers, "x-forwarded-proto").and_then(|v| v.split(',').next());
    let https = forwarded.is_some_and(|p| p.trim().eq_ignore_ascii_case("https"));
    if https && auth.trusted_proxies.trusts(&peer.ip().to_string()) {
        "https"
    } else {
        "http"
    }
}

/// `POST /api/setup/offer`. Once claimed (a device or a password), minting an offer
/// needs an owner credential (`hasRealCredential(..., "owner")`); before that it is
/// how the first device pairs.
async fn setup_offer(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if !device_access_native(&state, &request) {
        return web_ui_handler(state, peer, request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, device_access::BODY_LIMIT).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let client = state.client(peer.0, &parts.headers);
    let auth_config = state.auth.current();
    // A password claims the daemon too: an offer mints an owner device, so on a daemon whose
    // only protection is the password it would hand that out to anyone.
    if http_native::daemon_claimed(&auth_config) {
        let token = auth::extract_http_bearer_token(header(&parts.headers, "authorization"));
        let owner = token.as_deref().is_some_and(|token| {
            auth_config.authorize_throttled(
                &state.auth_limiter,
                &client.ip,
                client.locality(),
                Some(token),
            ) == auth::Decision::Ok(auth::Role::Owner)
        });
        if !owner {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "error": "Unauthorized" })),
            )
                .into_response();
        }
    }
    let content_type = header(&parts.headers, "content-type").map(str::to_owned);
    let parsed = device_access::parse_body(content_type.as_deref(), &bytes);
    let qr = device_access::parse_offer_qr(&parsed);
    let use_tls = request_scheme(&auth_config, peer.0, &parts.headers) == "https";
    let host = header(&parts.headers, "host").map(str::to_owned);
    let claimed = http_native::daemon_claimed(&auth_config);
    let store = device_store(&state, &auth_config);
    match device_access::offer(store, host.as_deref(), use_tls, claimed, qr).await {
        Some(response) => response,
        None => forward_read_request(state, peer, parts, bytes).await,
    }
}

async fn setup_request_poll(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    axum::extract::Path(poll_id): axum::extract::Path<String>,
    request: axum::extract::Request,
) -> Response {
    if !device_access_native(&state, &request) {
        return web_ui_handler(state, peer, request).await;
    }
    let auth_config = state.auth.current();
    let store = device_store(&state, &auth_config);
    match device_access::poll(store, &poll_id).await {
        Some(response) => response,
        None => web_ui_handler(state, peer, request).await,
    }
}

/// Whether a request comes from this machine itself: a loopback peer (which is also what a Unix
/// socket or named pipe reports), and not one a proxy here passes on for someone else.
fn from_this_machine(peer: SocketAddr, headers: &HeaderMap) -> bool {
    netclass::is_loopback_ip(&peer.ip().to_string())
        && ![
            "x-forwarded-for",
            "forwarded",
            "x-real-ip",
            "cf-connecting-ip",
        ]
        .iter()
        .any(|name| headers.contains_key(*name))
}

/// `createTerminalActivityRouteHandler`: an agent hook inside one of our terminals
/// reports working/idle/needs-input. Loopback and token gated, no daemon auth;
/// ids we don't own go on to Node.
async fn terminal_activity(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if !from_this_machine(peer, request.headers()) {
        return (StatusCode::FORBIDDEN, Json(json!({"error": "Forbidden"}))).into_response();
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid terminal activity report"})),
        )
            .into_response();
    };
    let report: Option<(String, String, terminals::ActivityState)> =
        serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| {
                let field = |k: &str| {
                    v.get(k)
                        .and_then(serde_json::Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                };
                Some((
                    field("terminalId")?,
                    field("token")?,
                    terminals::ActivityState::from_report(&field("state")?)?,
                ))
            });
    let registry = state.terminal_registry.as_ref();
    let ours = matches!((&report, registry), (Some((id, _, _)), Some(r)) if r.contains(id));
    if !ours && state.expects_upstream {
        let request = axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
        return web_ui_handler(State(state), ConnectInfo(peer), request).await;
    }
    let Some((id, token, activity)) = report else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid terminal activity report"})),
        )
            .into_response();
    };
    match registry.and_then(|r| r.report_activity(&id, &token, activity)) {
        Some(true) => StatusCode::NO_CONTENT.into_response(),
        _ => (StatusCode::FORBIDDEN, Json(json!({"error": "Forbidden"}))).into_response(),
    }
}

/// `GET /api/files/download`: native with the store flag (Rust issued the
/// token), otherwise proxied to Node, which issued it.
async fn files_download(
    state: State<Arc<AppState>>,
    peer: ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    let Some(ctx) = state.files.clone() else {
        return web_ui_handler(state, peer, request).await;
    };
    let token = request.uri().query().and_then(|q| {
        q.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (k == "token").then(|| percent_decode(v))
        })
    });
    let outcome = tokio::task::spawn_blocking(move || downloads::redeem(token.as_deref(), &ctx))
        .await
        .unwrap_or(downloads::Download::Error(404, "File not found"));
    match outcome {
        downloads::Download::Error(code, error) => (
            StatusCode::from_u16(code).unwrap_or(StatusCode::NOT_FOUND),
            Json(json!({ "error": error })),
        )
            .into_response(),
        downloads::Download::File {
            file,
            mime_type,
            file_name,
            size,
        } => {
            let rx = downloads::stream_body(file);
            let body = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|chunk| (chunk, rx))
            });
            let mut response = Response::new(axum::body::Body::from_stream(body));
            let headers = response.headers_mut();
            if let Ok(v) = mime_type.parse() {
                headers.insert("Content-Type", v);
            }
            if let Ok(v) = format!("attachment; filename=\"{file_name}\"").parse() {
                headers.insert("Content-Disposition", v);
            }
            headers.insert("Content-Length", size.into());
            response
        }
    }
}

/// Query-string decoding as Express does it (`+` is a space).
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'+', _) => out.push(b' '),
            (b'%', Some(b)) => {
                out.push(b);
                i += 2;
            }
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(crate) fn hostname() -> String {
    if let Some(name) = http_native::hostname_override() {
        return name;
    }
    system_hostname()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".to_string())
}

/// `os.hostname()`.
#[cfg(unix)]
fn system_hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer outlives the call, and one byte is kept back for the final zero.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) };
    let end = buf.iter().position(|b| *b == 0)?;
    (rc == 0).then(|| String::from_utf8_lossy(&buf[..end]).into_owned())
}

/// `os.hostname()`.
#[cfg(windows)]
fn system_hostname() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNamePhysicalDnsHostname, GetComputerNameExW,
    };
    let mut buf = [0u16; 256];
    let mut len = buf.len() as u32;
    // SAFETY: `len` is the buffer's size in characters; it becomes the name's length.
    let ok =
        unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut len) };
    (ok != 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// `/api/status`: the worker's route behind the same gate as every proxied route.
/// Only a front without a worker answers it itself.
async fn status(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    if state.expects_upstream || state.upstream.borrow().is_some() {
        return web_ui_handler(State(state), ConnectInfo(peer), request).await;
    }
    let client = state.client(peer, request.headers());
    if let Some(rejection) = gate_daemon_route(
        &state,
        &client,
        request.method(),
        request.uri().path(),
        request.headers(),
    ) {
        return rejection;
    }
    Json(status_body(&state)).into_response()
}

/// The `/api/status` body, as Node's `bootstrap.ts` sends it.
fn status_body(state: &AppState) -> serde_json::Value {
    json!({
        "status": "server_info",
        "serverId": state.server_id,
        "hostname": state.hostname,
        "version": DAEMON_VERSION,
        "listen": state.listen,
    })
}

/// `/api/notifications/:id/audio` (`notifications/audio-route.ts`): with native voice, alerts
/// this front raised or that sit in the cache are served here; the rest is the worker's.
async fn notification_audio(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    axum::extract::Path(id): axum::extract::Path<String>,
    request: axum::extract::Request,
) -> Response {
    let id = id.trim().to_owned();
    let alerts = voice::alerts::Alerts::shared;
    let ours = voice::conn::enabled()
        && (!state.expects_upstream
            || alerts().owns(&id)
            || state
                .home
                .as_deref()
                .is_some_and(|h| voice::alerts::cached(h, &id).is_some()));
    if !ours {
        return web_ui_handler(State(state), ConnectInfo(peer), request).await;
    }
    let client = state.client(peer, request.headers());
    if let Some(rejection) = gate_daemon_route(
        &state,
        &client,
        request.method(),
        request.uri().path(),
        request.headers(),
    ) {
        return rejection;
    }
    if id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Missing notification id" })),
        )
            .into_response();
    }
    match alerts().entry(&id).await {
        Some((bytes, mime)) => (
            [
                (axum::http::header::CONTENT_TYPE, mime.to_owned()),
                (
                    axum::http::header::CACHE_CONTROL,
                    "private, max-age=3600".to_owned(),
                ),
            ],
            bytes,
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "No audio for this notification" })),
        )
            .into_response(),
    }
}

/// `/mcp/agents`: native under `FROGG_RS_NATIVE_MCP` (`mcp/`), else Node's, like any other
/// path the front does not serve.
async fn agent_mcp(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    let native = state.local_mcp.is_some() || (mcp::enabled() && state.channel_secret.is_some());
    if !native {
        return web_ui_handler(State(state), ConnectInfo(peer), request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = axum::body::to_bytes(body, 64 << 20).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let auth = state.auth.current();
    // The login throttle counts the client, not the proxy in front of it.
    let client = state.client(peer, &parts.headers);
    let upstream = state.upstream.borrow().clone();
    let native = mcp::handle(
        mcp::McpCtx {
            auth: &auth,
            limiter: &state.auth_limiter,
            client_ip: &client.ip,
            upstream,
            secret: state.channel_secret.as_deref(),
            proxy: &state.http_proxy,
            services: mcp::Services {
                agents: state.agents.clone(),
                terminals: state.terminal_registry.clone(),
            },
            local: state.local_mcp.as_deref(),
        },
        &parts.method,
        &parts.headers,
        &body,
    )
    .await;
    match native {
        Some(response) => response,
        None => {
            let request = axum::extract::Request::from_parts(parts, axum::body::Body::from(body));
            web_ui_handler(State(state), ConnectInfo(peer), request).await
        }
    }
}

impl AppState {
    /// Node, for connector tool calls that are not native yet.
    fn connector_node(&self) -> connector::NodeLink {
        connector::NodeLink {
            proxy: self.http_proxy.clone(),
            upstream: self.upstream.borrow().clone(),
            secret: self.channel_secret.clone(),
        }
    }
}

/// The local connector route (`serveLocalConnector` in bootstrap.ts): `/connector/*` and
/// the `/.well-known/<kind>/connector` discovery paths. Anything else, or the connector
/// while Node owns it, goes where it went before.
async fn connector_local(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
) -> Response {
    let method = request.method().as_str().to_string();
    let target = connector::global()
        .and_then(|c| connector::local_path(&method, request.uri().path()).map(|p| (c, p)));
    let Some((service, path)) = target else {
        return web_ui_handler(State(state), ConnectInfo(peer), request).await;
    };
    let (parts, body) = request.into_parts();
    // express.raw({ limit: "1mb" }).
    let Ok(body) = axum::body::to_bytes(body, 1 << 20).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let header = |name: &str| parts.headers.get(name).and_then(|v| v.to_str().ok());
    // `req.protocol`: the worker trusts only loopback proxies, so does this.
    let proto = match header("x-forwarded-proto") {
        Some("https") if peer.ip().is_loopback() => "https",
        _ => "http",
    };
    let base = format!(
        "{proto}://{}{}",
        header("host").unwrap_or("localhost"),
        connector::LOCAL_PREFIX
    );
    let node = state.connector_node();
    let request = connector::http::Request {
        method: &method,
        path: &path,
        query: parts.uri.query().unwrap_or(""),
        headers: &parts.headers,
        body: &body,
    };
    service.serve(&node, request, &base).await.into_axum()
}

/// Relay `http_request` frames Node's own relay transport receives while the connector is
/// native (`forwardRelayFrameToFront`). Only the worker, holding the channel secret, may call.
async fn connector_relay_from_node(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let presented = headers
        .get(http_proxy::FRONT_SECRET_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let authorised = state.channel_secret.as_deref().is_some_and(|secret| {
        use subtle::ConstantTimeEq;
        secret.len() == presented.len() && bool::from(secret.as_bytes().ct_eq(presented.as_bytes()))
    });
    let (Some(service), true) = (connector::global(), authorised) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(frame) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    Json(
        service
            .serve_relay_frame(&state.connector_node(), &frame)
            .await,
    )
    .into_response()
}

/// `GET /code/:code` (`pairing-code-route.ts`).
async fn pairing_code_page(
    State(state): State<Arc<AppState>>,
    axum::extract::Path(code): axum::extract::Path<String>,
) -> Response {
    serve_pairing_code(&state, Some(code)).await
}

/// `GET /pair?code=…`, the older form of the same page.
async fn pairing_query_page(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    serve_pairing_code(&state, query.get("code").cloned()).await
}

async fn serve_pairing_code(state: &AppState, code: Option<String>) -> Response {
    let code = code
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let resolved = if code.is_empty() {
        None
    } else {
        let pending = pair_page::resolve(&code, &state.server_id, pair_page::now_ms());
        // The claim-offer store is the worker's, or this front's own without one.
        let live = match (&pending, state.live.as_ref(), state.devices.as_ref()) {
            (pair_page::Pending::OwnToken { token, .. }, Some(live), _) => {
                device_access::offer_live(device_access::Store::Worker(live), token).await
            }
            (pair_page::Pending::OwnToken { token, .. }, None, Some(devices)) => {
                devices.offer_live(token)
            }
            _ => false,
        };
        pair_page::finish(pending, live)
    };
    let base = pair_page::daemon_pairing_base_url(state.home.as_deref());
    let (status, html) = pair_page::render(&code, resolved, &base);
    pair_page::html_response(status, html)
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        // Unauthenticated by design, matching the Node daemon: health for probes,
        // identity for LAN scanners and the pairing flow.
        .route("/api/health", get(health))
        .route("/api/identity", get(identity).options(identity_preflight))
        .route("/api/status", get(status))
        .merge(
            Router::new()
                .route(
                    "/api/setup/status",
                    get(setup_status).fallback(web_ui_handler),
                )
                .route(
                    "/api/setup/claim",
                    axum::routing::post(setup_claim).fallback(web_ui_handler),
                )
                .route(
                    "/api/identity/proof",
                    axum::routing::post(identity_proof).fallback(web_ui_handler),
                )
                .route(
                    "/api/setup/request",
                    axum::routing::post(setup_request).fallback(web_ui_handler),
                )
                .route(
                    "/api/setup/request/:poll_id",
                    get(setup_request_poll).fallback(web_ui_handler),
                )
                .route(
                    "/api/setup/offer",
                    axum::routing::post(setup_offer).fallback(web_ui_handler),
                )
                .route(
                    "/api/auth/login",
                    axum::routing::post(auth_login).fallback(web_ui_handler),
                ),
        )
        // The pairing landing page (pair_page.rs), so the pairing hostname can be
        // reverse-proxied to this daemon. Public: the code is the secret.
        .route("/code/:code", get(pairing_code_page))
        .route("/pair", get(pairing_query_page))
        .route("/api/files/download", get(files_download))
        .route(
            "/api/terminal-activity",
            axum::routing::post(terminal_activity),
        )
        .route("/api/notifications/:id/audio", get(notification_audio))
        .route("/ws", get(ws_upgrade))
        .route("/mcp/agents", axum::routing::any(agent_mcp))
        // The Claude connector (connector/), with native agents; Node's otherwise.
        .route("/connector/*rest", axum::routing::any(connector_local))
        .route("/.well-known/*rest", axum::routing::any(connector_local))
        .route(
            "/internal/front/connector-relay",
            axum::routing::post(connector_relay_from_node),
        )
        // Everything else is the SPA. Registered last so it never shadows /api.
        // Any method: daemon paths are proxied whatever their verb, and the
        // SPA half answers 405 to anything but GET itself.
        .fallback(web_ui_handler)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guest_gate,
        ))
        // CORS on every route, inside the host check, as Node mounts it.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            native_cors,
        ))
        // Host allowlist in front of every route, including /ws and the health
        // and identity routes that are otherwise unauthenticated. Mirrors where
        // the Node daemon mounts it.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            enforce_host_allowlist,
        ))
        .with_state(state)
}

/// Rejects any request whose `Host` is not allow-listed, which is what stops
/// DNS rebinding: a page on an attacker's domain that resolves to 127.0.0.1 or
/// a LAN address still sends that domain in `Host`.
async fn enforce_host_allowlist(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let host = request
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    // `Host` is checked on every request: `Origin` alone cannot stop DNS rebinding, because
    // the same-origin fallback compares `Origin` to `Host` and an attacker's page supplies both.
    let allowed = hostnames::is_hostname_allowed(
        host.as_deref(),
        &state.auth.access().hostnames,
        state.allow_pairing_hostname,
    )
    // A tunnel's name is not known beforehand. A rebound one gains nothing: being local admits
    // nobody here, and every request brings its own credential.
        || state.guest.is_some();
    // Native scripts own the service routes: a service host is proxied (or refused) here.
    if let Some(scripts) = scripts::service::global() {
        let class = scripts.classify(host.as_deref());
        if class != scripts::routes::HostClass::Daemon {
            return serve_service_host(&state, peer, request, class).await;
        }
    }
    // Workspace services are `<label>.localhost` (and any public base host) on this port,
    // routed by Host inside Node. Those, and hosts the front would refuse, are Node's to
    // decide when it is up: it applies the same allowlist and owns the service routes.
    if !allowed
        || host
            .as_deref()
            .is_some_and(hostnames::is_localhost_subdomain)
    {
        let upstream = state.upstream.borrow().clone();
        if let (Some(url), Some(_)) = (upstream, host.as_deref()) {
            let client = state.client(peer, request.headers());
            return state.http_proxy.forward_host(&url, request, &client).await;
        }
    }
    if !allowed {
        tracing::warn!(?host, %peer, "rejected request with a disallowed Host header");
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Invalid Host header" })),
        )
            .into_response();
    }
    next.run(request).await
}

/// `createScriptProxyMiddleware`: loopback callers and daemon credentials (any role) reach a
/// workspace service; everyone else gets 401 before learning whether the host is live.
async fn serve_service_host(
    state: &AppState,
    peer: SocketAddr,
    request: axum::extract::Request,
    class: scripts::routes::HostClass,
) -> Response {
    let client = state.client(peer, request.headers());
    let locality = client.locality();
    let mut device = None;
    if locality != netclass::Locality::Loopback {
        let token = auth::extract_http_bearer_token(header(request.headers(), "authorization"));
        let decision = state.auth.current().authorize_throttled(
            &state.auth_limiter,
            &client.ip,
            locality,
            token.as_deref(),
        );
        if !matches!(decision, auth::Decision::Ok(_)) {
            tracing::warn!(%peer, "Rejected service proxy request without valid daemon credentials");
            return scripts::proxy::unauthorized();
        }
        device = state
            .devices
            .as_ref()
            .zip(token.as_deref())
            .and_then(|(devices, token)| devices.find_by_token(token))
            .map(|d| d.id);
    }
    match class {
        scripts::routes::HostClass::Registered { port, .. } => {
            let scheme = request_scheme(&state.auth.current(), peer, request.headers());
            scripts::proxy::forward(request, port, &client.ip, scheme, device).await
        }
        _ => scripts::proxy::not_found(),
    }
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let origin = header(&headers, "origin");
    let host = header(&headers, "host");

    if !auth::origin_allowed(origin, host, &state.allowed_origins())
        && !web_ui_server::global().is_some_and(|w| w.is_web_client_origin(origin, host))
    {
        tracing::warn!(?origin, %peer, "rejected connection from origin");
        return (StatusCode::FORBIDDEN, "Origin not allowed").into_response();
    }

    // A Hub session this front dialled into itself (`hubexec::link`), with the grant its
    // one-time ticket stands for.
    if let Some(ticket) =
        header(&headers, proxy::HUB_TICKET_HEADER).filter(|_| state.guest.is_none())
    {
        let Some(grant) = hubexec::link::redeem(ticket) else {
            return (StatusCode::FORBIDDEN, "Unknown ticket").into_response();
        };
        let client = Client {
            role: Some(auth::Role::Owner),
            via: None,
            bearer: None,
            addr: netclass::ClientAddr {
                ip: "192.0.2.1".into(),
                forwarded: true,
                peer_trusted: false,
            },
            browser: false,
            relayed: false,
            hub: Some(grant),
        };
        return ws
            .max_message_size(conn_socket::MAX_MESSAGE)
            .max_frame_size(conn_socket::MAX_MESSAGE)
            .on_upgrade(move |socket| handle_socket(socket, state, client));
    }

    let protocol_header = header(&headers, "sec-websocket-protocol").map(str::to_owned);
    let token = auth::extract_ws_bearer_token(protocol_header.as_deref());
    let mut addr = state.client(peer, &headers);
    // A relay session this front decrypted and dialled into itself (Node away): a remote
    // client whose hello credential decides, refused here rather than passed to Node.
    let relay_session = headers.contains_key(proxy::RELAY_SESSION_HEADER);
    if relay_session {
        addr = netclass::ClientAddr {
            ip: "192.0.2.1".into(),
            forwarded: true,
            peer_trusted: false,
        };
    }
    // Refusals follow Node: the upgrade completes and the socket closes with 4401 and a
    // reason clients show ("Password required", "Pairing required"). Behind a Node daemon the
    // front does not refuse at all; the connection becomes passthrough-only (nothing served
    // natively) and Node decides, so a credential the front cannot check (a password set
    // since it read config.json) behaves exactly as it would without the front.
    let role = match state.auth.current().authorize_throttled(
        &state.auth_limiter,
        &addr.ip,
        addr.locality(),
        token.as_deref(),
    ) {
        auth::Decision::Ok(role) => Some(role),
        // A throttled client is refused here, so Node never runs the password check.
        decision
            if state.expects_upstream
                && !relay_session
                && decision != auth::Decision::RateLimited =>
        {
            tracing::debug!(?decision, %peer, "unauthorized here; Node decides");
            None
        }
        decision => {
            tracing::warn!(?decision, %peer, "rejected websocket upgrade");
            let reason = auth_close_reason(&decision);
            // Whoever this is, only a close frame is owed.
            let ws = select_protocol(ws, protocol_header.as_deref())
                .max_message_size(conn_socket::MAX_REFUSED)
                .max_frame_size(conn_socket::MAX_REFUSED);
            return ws.on_upgrade(move |mut socket| async move {
                let _ = socket
                    .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                        code: WS_CLOSE_DAEMON_AUTH_FAILED,
                        reason: reason.into(),
                    })))
                    .await;
            });
        }
    };

    let ws = select_protocol(ws, protocol_header.as_deref())
        .max_message_size(conn_socket::MAX_MESSAGE)
        .max_frame_size(conn_socket::MAX_MESSAGE);
    let via = role
        .and(token.as_deref())
        .map(|t| state.auth.current().via(addr.locality(), t));
    let client = Client {
        role,
        via,
        bearer: token,
        addr,
        browser: origin.is_some(),
        relayed: relay_session,
        hub: None,
    };
    ws.on_upgrade(move |socket| handle_socket(socket, state, client))
}

/// `WS_CLOSE_DAEMON_AUTH_FAILED` in websocket-server.ts.
const WS_CLOSE_DAEMON_AUTH_FAILED: u16 = 4401;
/// `dropDeviceSessions`' close reason.
const DEVICE_REVOKED: &str = "Device access revoked";

/// `describeAuthCloseReason`: stable strings the CLI and apps classify.
fn auth_close_reason(decision: &auth::Decision) -> &'static str {
    match decision {
        auth::Decision::Unclaimed => "Pairing required",
        auth::Decision::MissingToken => "Password required",
        auth::Decision::RateLimited => "Too many failed attempts",
        _ => "Incorrect password",
    }
}

/// Echo back the exact subprotocol the client offered, or the upgrade fails.
fn select_protocol(ws: WebSocketUpgrade, header: Option<&str>) -> WebSocketUpgrade {
    let selected = header.and_then(|h| {
        h.split(',')
            .map(str::trim)
            .find(|p| !p.is_empty())
            .map(str::to_owned)
    });
    match selected {
        Some(protocol) => ws.protocols([protocol]),
        None => ws,
    }
}

/// Who a connection is: the role it acts with, and what to forward upstream.
struct Client {
    /// `None`: the front could not authorize it and Node decides. Nothing is served
    /// natively on such a connection.
    role: Option<auth::Role>,
    /// How the bearer passed, when it did; sent to Node with the channel secret.
    via: Option<auth::Via>,
    bearer: Option<String>,
    /// The caller after trusted proxies; forwarded to Node as X-Forwarded-For.
    addr: netclass::ClientAddr,
    /// The client sent an `Origin` (a browser). Node only sees this front's own dial,
    /// which has none, so it is told; see `proxy::Upstream::connect`.
    browser: bool,
    /// Comes through the relay session this front dialled into itself.
    relayed: bool,
    /// A Hub's session: owner narrowed to this grant, which can change while connected.
    /// Agent events and what may leave are `hubexec::link`'s part.
    hub: Option<watch::Receiver<Vec<String>>>,
}

/// How long a client's frames wait for a supervised worker that is still starting before the
/// client is disconnected to retry. Node's own cold start is well inside this.
const UPSTREAM_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
/// Frames held for a starting worker, per client. A client that keeps sending past this
/// without any reply is disconnected rather than buffered without bound.
const MAX_PENDING_FRAMES: usize = 1024;

/// The client's path to the Node daemon.
enum Link {
    /// Dialling, or waiting for a supervised worker; frames queue in order.
    Pending(Vec<proxy::Frame>),
    Up(proxy::Upstream),
    /// No Node daemon (standalone, or the configured one was unreachable): native only.
    Absent,
}

/// `HELLO_TIMEOUT_MS`: how long a socket may stay open without a `hello`.
const HELLO_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 3 } else { 15 });
/// `WS_CLOSE_HELLO_TIMEOUT`.
const WS_CLOSE_HELLO_TIMEOUT: u16 = 4001;

/// RFC 6455's registered "try again later".
const WS_CLOSE_TRY_AGAIN: u16 = 1013;

async fn close_socket(socket: &mut conn_socket::Socket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// Closes a connection that missed broadcasts, for its client to reconnect and refetch. It may
/// have stopped reading, so the close frame is not waited for long.
async fn close_lagged(socket: &mut conn_socket::Socket, client: &Client, feed: &str) {
    tracing::warn!(client = %client.addr.ip, feed, "closing a connection that fell behind");
    let close = close_socket(socket, WS_CLOSE_TRY_AGAIN, "Client fell behind");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), close).await;
}

/// What a text frame on a connection that has not said `hello` yet leads to
/// (`handlePendingConnectionMessage`): only `hello` and the transport `ping` are served.
#[derive(Debug, PartialEq)]
enum BeforeHello {
    Serve,
    Ignore,
    Refuse(&'static str),
}

fn before_hello(text: &str) -> BeforeHello {
    match envelope::peek(text).as_ref().map(|p| p.kind.as_ref()) {
        Some("hello" | "ping") => BeforeHello::Serve,
        Some("recording_state") => BeforeHello::Ignore,
        Some("session") => BeforeHello::Refuse("Session message before hello"),
        _ => BeforeHello::Refuse("Invalid hello"),
    }
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, mut client: Client) {
    let limits = conn_socket::Limits::default();
    let mut socket = conn_socket::Socket::new(socket, limits, client.relayed);
    let mut silence = tokio::time::interval(limits.check);
    silence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Frames produced locally (native terminal output) rather than by upstream.
    let (local_tx, mut local_rx) = mpsc::channel::<terminals::Out>(256);
    let registry = state
        .terminal_registry
        .clone()
        .filter(|_| client.role.is_some());
    let mut terminal_changes = registry.as_ref().map(|r| r.changes());
    let mut terminals = registry.map(|r| terminals::Attachments::new(r, local_tx));
    let mut session = session::SessionState::new(client.role);
    session.workerless = !state.expects_upstream;
    if let Some(guest) = &state.guest {
        session.restrict_to_guest(guest.grants.clone());
    }
    let mut hub_grant = client.hub.take();
    let is_hub = hub_grant.is_some();
    if let Some(grant) = hub_grant.as_mut() {
        session.set_permissions(&grant.borrow_and_update());
    }
    let mut presence = http_native::Presence::default();
    // presence.report / presence.get with no worker (`session_presence.rs`); set at hello.
    let mut presence_conn: Option<session_presence::Conn> = None;
    let mut presence_rx: Option<tokio::sync::broadcast::Receiver<String>> = None;
    // The paired device this connection is bound to: marked connected while it lives,
    // closed on revocation and re-roled live (`device_rpc.rs`).
    let mut _device_guard: Option<device_rpc::Connected> = None;
    let mut device_events = device_rpc::events().subscribe();
    // The credential this connection answers to, from the upgrade on: a paired device's own,
    // else the one its `hello` registers. Looked up after subscribing, so a revocation or a
    // role change since the upgrade is either read here or arrives as an event.
    let mut bound: Option<String> = None;
    if let (Some(auth::Via::Device), Some(devices)) = (client.via, state.devices.as_ref()) {
        let device = client
            .bearer
            .as_deref()
            .and_then(|t| devices.find_by_token(t));
        let Some(device) = device else {
            close_socket(&mut socket, WS_CLOSE_DAEMON_AUTH_FAILED, DEVICE_REVOKED).await;
            return;
        };
        session.set_role(device_rpc::parse_role(&device.role).unwrap_or(auth::Role::Viewer));
        bound = Some(device.id);
    }
    // Nothing but a ping is served, and nothing is broadcast to it, until the client said
    // `hello`. A connection only Node could admit (no role) is Node's to police.
    let mut greeted = client.role.is_none();
    let hello_timeout = tokio::time::sleep(HELLO_TIMEOUT);
    tokio::pin!(hello_timeout);
    // Self-update progress for every connection, when this process owns the updater.
    let mut update_events = (!state.expects_upstream).then(|| daemon_update::events().subscribe());
    // Text replies from native handlers that run off the connection loop (git).
    let (native_tx, mut native_rx) = mpsc::channel::<NativeOut>(64);
    let native_tx = ((state.native_workspaces
        || state.files.is_some()
        || state.live.is_some()
        || state.agents.is_some()
        || state.push.is_some()
        || state.plugins.is_some()
        || voice::conn::enabled()
        || state.devices.is_some()
        || browser::enabled())
        && client.role.is_some())
    .then_some(native_tx);
    // This connection's id on the session channel (`FRONT_CONN_HEADER`).
    let conn_id = uuid::Uuid::new_v4().to_string();
    let workspace_tx = native_tx.as_ref().filter(|_| state.native_workspaces);
    // Unsolicited native frames (diff updates) join the same outbound queue.
    let workspace_session = workspace_tx.map(|tx| {
        let (push_tx, mut push_rx) = mpsc::channel::<serde_json::Value>(64);
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(frame) = push_rx.recv().await {
                let text = workspaces::written(frame);
                if tx.send(NativeOut::Client(text)).await.is_err() {
                    break;
                }
            }
        });
        workspaces::Session::new(push_tx)
            .with_generator(state.agents.clone())
            .with_conn(conn_id.clone())
    });
    let workspace_native = workspace_tx.zip(workspace_session.as_ref());
    // Native voice (FROGG_RS_NATIVE_VOICE): dictation, and voice mode with native agents.
    // Gated on the flag alone: it needs no worker (Node answers only what it is handed).
    let mut dictation = match &native_tx {
        Some(tx) if voice::conn::enabled() => {
            let (emit_tx, mut emit_rx) = mpsc::channel::<serde_json::Value>(64);
            let tx = tx.clone();
            tokio::spawn(async move {
                while let Some(message) = emit_rx.recv().await {
                    let frame = voice::conn::envelope(message).to_string();
                    if tx.send(NativeOut::Unasked(frame)).await.is_err() {
                        break;
                    }
                }
            });
            Some(voice::conn::ConnVoice::new(
                voice::service::shared(),
                state.agents.clone(),
                emit_tx,
                state.expects_upstream,
            ))
        }
        _ => None,
    };
    // Native daemon-config saves (no worker) reach every operator connection, like
    // Node's broadcast (`daemon_config_changed` is operator-only in roles.ts). The role is
    // checked as each one is sent: it can change at hello and while connected.
    if let Some(tx) = native_tx.as_ref() {
        let mut changes = daemon_config_store::changes().subscribe();
        let tx = tx.clone();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(config) => {
                        let frame = daemon_config_store::changed_frame(&config).to_string();
                        if tx.send(NativeOut::Unasked(frame)).await.is_err() {
                            break;
                        }
                    }
                    // Each one is the whole config, and the newest is kept.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
    }
    // Native plugins: the host's events reach every connection, like Node's broadcast.
    if let (Some(host), Some(tx)) = (state.plugins.as_ref(), native_tx.as_ref()) {
        let mut events = host.subscribe();
        let tx = tx.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(message) => {
                        let frame = json!({ "type": "session", "message": message }).to_string();
                        if tx.send(NativeOut::Unasked(frame)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let _ = tx.send(NativeOut::Client(fanout::LAGGED.into())).await;
                    }
                    Err(_) => break,
                }
            }
        });
    }
    // No worker: daemon-wide broadcasts reach every connection, as Node's do (`fanout.rs`).
    if let (false, Some(tx)) = (state.expects_upstream, native_tx.as_ref()) {
        let mut changes = fanout::subscribe();
        let tx = tx.clone();
        tokio::spawn(async move {
            loop {
                match changes.recv().await {
                    Ok(frame) => {
                        if tx.send(NativeOut::Unasked(frame)).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let _ = tx.send(NativeOut::Client(fanout::LAGGED.into())).await;
                    }
                    Err(_) => break,
                }
            }
        });
    }
    let plugins_native = native_tx.as_ref().zip(state.plugins.as_ref());
    // The Companion (native agents): this connection's conversation.
    let companion_session = companion::runtime()
        .zip(native_tx.as_ref())
        .map(|(rt, tx)| {
            let (emit_tx, mut emit_rx) = mpsc::channel::<String>(64);
            let tx = tx.clone();
            tokio::spawn(async move {
                while let Some(frame) = emit_rx.recv().await {
                    if tx.send(NativeOut::Unasked(frame)).await.is_err() {
                        break;
                    }
                }
            });
            companion::session::Session::new(rt, emit_tx)
        });
    let mut companion_rx = companion::runtime().map(|rt| rt.subscribe());
    // Native server_info host facts (FROGG_RS_NATIVE_SERVER_INFO).
    let host_facts = hostsvc::server_info::facts();
    let mut facts_rx = host_facts.as_ref().map(|f| f.subscribe());
    // Speech models that finish downloading (or fail) change what voice can do.
    let speech = (!state.expects_upstream && voice::conn::enabled()).then(voice::service::shared);
    let mut speech_rx = speech.as_ref().map(|s| s.models_changed());
    let mut last_server_info: Option<String> = None;
    // The server_info this connection last received, so an unchanged one is not re-sent.
    let mut sent_server_info: Option<String> = None;
    // The handshake this front answers itself when it has no worker (`hostsvc::hello`).
    let role_known = client.role.is_some() && !state.expects_upstream;
    // Who said `hello`, for the fresh server_info a role change sends.
    let mut caller: Option<(String, Option<device_store::DeviceRecord>)> = None;
    let files_native = native_tx.as_ref().zip(state.files.as_ref());
    // Uploads land natively when nothing upstream would receive them (`files::upload`).
    let mut uploads = state
        .files
        .as_ref()
        .filter(|_| !state.expects_upstream)
        .map(|ctx| files::upload::Uploads::new(ctx.home()));
    let live_native = native_tx
        .as_ref()
        .zip(state.live.as_ref())
        .filter(|_| client.via.is_some() && state.channel_secret.is_some())
        .map(|(tx, ctx)| (tx, ctx, conn_id.as_str()));
    // Native agents: this connection's subscriptions and the daemon-wide event feed.
    let agent_conn: agents::ConnRef = Arc::default();
    {
        let mut conn = agent_conn.lock().unwrap();
        conn.front = conn_id.clone();
        conn.identity.owner = session.role() == Some(auth::Role::Owner);
        conn.identity.home = state.home.clone();
        // `isTrustedBridge`: may relay prompts for someone outside Frogg.
        conn.identity.bridge = client.via == Some(auth::Via::LocalToken)
            && client.addr.locality() == netclass::Locality::Loopback
            && !client.browser;
    }
    let push_conn = state
        .push
        .as_ref()
        .zip(native_tx.as_ref())
        .map(|(service, tx)| {
            let (tx, conn) = (tx.clone(), agent_conn.clone());
            service.connect(
                Box::new(move |frame| tx.try_send(NativeOut::Client(frame)).is_ok()),
                Box::new(move || conn.lock().unwrap().selective),
            )
        });
    // Browser automation host registration (`browser`), from this connection's hello.
    let browser_conn = native_tx.as_ref().filter(|_| browser::enabled()).map(|tx| {
        let tx = tx.clone();
        browser::ConnBrowser::new(
            conn_id.clone(),
            Box::new(move |frame| tx.try_send(NativeOut::Client(frame)).is_ok()),
        )
    });
    let mut agent_events = state
        .agents
        .as_ref()
        .filter(|_| native_tx.is_some() && !is_hub)
        .map(|hub| hub.subscribe());
    let agents_native = native_tx
        .as_ref()
        .zip(state.agents.as_ref())
        .map(|(tx, hub)| (tx, hub, &agent_conn));

    // Dial in the background, so ping and other native types are answered while the Node
    // daemon is still starting behind us.
    let (connected_tx, mut connected_rx) = oneshot::channel::<anyhow::Result<proxy::Upstream>>();
    let mut link = if state.expects_upstream {
        let mut upstream = state.upstream.clone();
        let bearer = client.bearer.clone();
        let addr = client.addr.clone();
        let browser = client.browser;
        let front = state.channel_secret.clone().zip(client.via);
        let conn = conn_id.clone();
        tokio::spawn(async move {
            let result = async {
                let url = tokio::time::timeout(UPSTREAM_WAIT, upstream.wait_for(Option::is_some))
                    .await
                    .map_err(|_| anyhow::anyhow!("daemon worker did not become ready"))?
                    .map_err(|_| anyhow::anyhow!("daemon worker supervisor stopped"))?
                    .clone()
                    .unwrap_or_default();
                let front = front
                    .as_ref()
                    .map(|(secret, via)| (secret.as_str(), *via, conn.as_str()));
                proxy::Upstream::connect(&url, bearer.as_deref(), &addr, browser, front).await
            }
            .await;
            let _ = connected_tx.send(result);
        });
        Link::Pending(Vec::new())
    } else {
        drop(connected_tx);
        Link::Absent
    };

    // A client frame read while a device event was waiting; handled right after the event.
    let mut held: Option<Result<Message, axum::Error>> = None;
    loop {
        tokio::select! {
            _ = &mut hello_timeout, if !greeted => {
                tracing::warn!(client = %client.addr.ip, "closing a connection that sent no hello");
                close_socket(&mut socket, WS_CLOSE_HELLO_TIMEOUT, "Hello timeout").await;
                break;
            }
            // A peer that is gone without closing (sleep, lost network) is let go.
            _ = silence.tick(), if greeted => {
                if !socket.check().await {
                    break;
                }
            }
            Ok(()) = async { hub_grant.as_mut().unwrap().changed().await }, if hub_grant.is_some() => {
                if let Some(grant) = hub_grant.as_mut() {
                    session.set_permissions(&grant.borrow_and_update());
                }
                if let Some(browser) = browser_conn.as_ref() {
                    browser.sync(&session);
                }
            }
            Some(frame) = async { update_events.as_mut()?.recv().await.ok() }, if update_events.is_some() => {
                if !greeted {
                    continue;
                }
                let text = json!({ "type": "session", "message": frame }).to_string();
                if session.role() < Some(authz::outbound_role(&text)) {
                    continue;
                }
                if socket.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
            event = device_events.recv(), if bound.is_some() => {
                let bound = bound.clone().unwrap_or_default();
                let event = match event {
                    Ok(event) => event,
                    // Events were dropped: a revocation may be among them, so ask the store.
                    Err(_) if state.devices.as_ref().is_some_and(|d| d.credential(&bound).is_none()) => {
                        device_rpc::DeviceEvent::Revoked(bound.clone())
                    }
                    // Else a role, a mention or a handoff: signing in again picks those up.
                    Err(_) => {
                        close_lagged(&mut socket, &client, "device events").await;
                        break;
                    }
                };
                match event {
                    device_rpc::DeviceEvent::Revoked(id) if id == bound => {
                        tracing::info!(credential_id = %id, "closing a revoked device's connection");
                        close_socket(&mut socket, WS_CLOSE_DAEMON_AUTH_FAILED, DEVICE_REVOKED).await;
                        break;
                    }
                    device_rpc::DeviceEvent::Role(id, role) if id == bound => {
                        session.set_role(role);
                        let role = session.role().unwrap_or(role);
                        agent_conn.lock().unwrap().identity.owner = role == auth::Role::Owner;
                        // What it already had open follows too (`applyCredentialRole`).
                        if let Some(browser) = browser_conn.as_ref() {
                            browser.sync(&session);
                        }
                        if role < auth::Role::Developer {
                            // Dropping the store discards the files it was still receiving.
                            if let Some(ctx) = state.files.as_ref().filter(|_| uploads.is_some()) {
                                uploads = Some(files::upload::Uploads::new(ctx.home()));
                            }
                            if let Some((tx, ctx)) = files_native {
                                files::watch::restrict_to_workspaces(tx, ctx);
                            }
                        }
                        if let Some((client_id, device)) = caller.as_mut() {
                            if let Some(d) = device.as_mut() {
                                d.role = role.as_legacy().to_string();
                            }
                            let frame = caller_server_info(&state, role, client_id, device.as_ref(), None);
                            let frame = companion::runtime()
                                .and_then(|rt| rt.patch_server_info(&frame))
                                .unwrap_or(frame);
                            last_server_info = Some(frame.clone());
                            let frame = host_facts.as_ref().and_then(|f| f.patch(&frame)).unwrap_or(frame);
                            sent_server_info = Some(frame.clone());
                            if socket.send(Message::Text(frame)).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ if !greeted => {}
                    // Every bound client refetches; the payload names whose profile it was.
                    device_rpc::DeviceEvent::Profile(user_id) => {
                        let frame = json!({ "type": "session", "message": {
                            "type": "profile.changed", "payload": { "userId": user_id } } });
                        if socket.send(Message::Text(frame.to_string())).await.is_err() {
                            break;
                        }
                    }
                    // Handoff goes only to the device it names.
                    device_rpc::DeviceEvent::Handoff(device_id, handoff) => {
                        if device_id == bound {
                            let frame = json!({ "type": "session", "message": {
                                "type": "handoff", "payload": handoff } });
                            if socket.send(Message::Text(frame.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                    device_rpc::DeviceEvent::Changed(device_id) => {
                        let frame = json!({ "type": "session", "message": {
                            "type": "device.changed", "payload": { "deviceId": device_id } } });
                        if socket.send(Message::Text(frame.to_string())).await.is_err() {
                            break;
                        }
                    }
                    device_rpc::DeviceEvent::MentionDevice(device_id, mention) => {
                        if device_id == bound {
                            let frame = json!({ "type": "session", "message": {
                                "type": "mention.new", "payload": mention } });
                            if socket.send(Message::Text(frame.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                    // Only the mentioned user's own devices hear about it.
                    device_rpc::DeviceEvent::Mention(user_id, mention) => {
                        let mine = state.home.as_deref()
                            .and_then(identity::IdentityStore::shared)
                            .and_then(|s| s.device(&bound))
                            .and_then(|d| d.user_id)
                            .is_some_and(|u| u == user_id);
                        if mine {
                            let frame = json!({ "type": "session", "message": {
                                "type": "mention.new", "payload": mention } });
                            if socket.send(Message::Text(frame.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
            connected = &mut connected_rx, if matches!(link, Link::Pending(_)) => {
                match connected {
                    Ok(Ok(upstream)) => {
                        let Link::Pending(queued) = std::mem::replace(&mut link, Link::Up(upstream)) else {
                            unreachable!()
                        };
                        let mut ok = true;
                        for frame in queued {
                            if !deliver(&mut link, frame).await {
                                ok = false;
                                break;
                            }
                        }
                        if !ok {
                            break;
                        }
                    }
                    // The configured daemon is unreachable. We still serve the message
                    // types we implement natively rather than dropping the client.
                    // A connection only Node could admit has nothing left to talk to.
                    Ok(Err(_)) | Err(_) if client.role.is_none() => break,
                    Ok(Err(err)) => {
                        tracing::warn!(error = %err, "no upstream; serving native message types only");
                        link = Link::Absent;
                    }
                    Err(_) => link = Link::Absent,
                }
            }
            Some(out) = native_rx.recv() => {
                // Before hello only daemon-wide broadcasts can be queued here.
                if !greeted {
                    continue;
                }
                let ok = match out {
                    NativeOut::Client(text) if text == fanout::LAGGED => {
                        close_lagged(&mut socket, &client, "broadcasts").await;
                        false
                    }
                    NativeOut::Client(text) => socket.send(Message::Text(text)).await.is_ok(),
                    NativeOut::Unasked(text) => {
                        session.role() < Some(authz::outbound_role(&text))
                            || socket.send(Message::Text(text)).await.is_ok()
                    }
                    NativeOut::Binary(bytes) => socket.send(Message::Binary(bytes)).await.is_ok(),
                    // Internal nudge; dropped when there is no Node to tell.
                    NativeOut::Upstream(text) => forward(&text, &mut link).await,
                };
                if !ok {
                    break;
                }
            }
            // Frames from natively-owned terminals.
            Some(out) = local_rx.recv() => {
                // `queued` is released once the frame is written (`QueuedBytes`).
                let (message, written, queued) = match out {
                    terminals::Out::Frame(bytes) => (Message::Binary(bytes), None, None),
                    terminals::Out::Output(bytes, queued) => (Message::Binary(bytes), None, Some(queued)),
                    terminals::Out::Text(text) => (Message::Text(text), None, None),
                    terminals::Out::FrameThen(bytes, written) => (Message::Binary(bytes), Some(written), None),
                };
                let sent = socket.send(message).await;
                drop(queued);
                if let Some(written) = written {
                    let _ = written.send(());
                }
                if sent.is_err() {
                    break;
                }
            }
            key = async { presence_rx.as_mut().unwrap().recv().await }, if presence_rx.is_some() => {
                let Ok(key) = key else {
                    close_lagged(&mut socket, &client, "presence").await;
                    break;
                };
                if let Some(frame) = presence_conn.as_ref().and_then(|p| p.update(&key)) {
                    if socket.send(Message::Text(frame.to_string())).await.is_err() {
                        break;
                    }
                }
            }
            // Native agent updates and stream events this connection subscribed to.
            event = recv_feed(&mut agent_events), if agent_events.is_some() => {
                let event = match event {
                    Feed::Event(event) => event,
                    // Nothing was sent to it yet: the client fetches everything after hello.
                    Feed::Lagged if !greeted => continue,
                    Feed::Lagged => {
                        close_lagged(&mut socket, &client, "agent events").await;
                        break;
                    }
                    Feed::Closed => {
                        agent_events = None;
                        continue;
                    }
                };
                if !greeted || !agent_conn.lock().unwrap().accepts(&event) {
                    continue;
                }
                let mut ok = true;
                for frame in event.frames() {
                    if socket.send(Message::Text(frame.to_owned())).await.is_err() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            // Daemon-wide terminal changes: exits and list changes for this client.
            change = recv_feed(&mut terminal_changes), if terminal_changes.is_some() => {
                let change = match change {
                    Feed::Event(change) => change,
                    Feed::Lagged if !terminals.as_ref().is_some_and(|t| t.follows_changes()) => continue,
                    Feed::Lagged => {
                        close_lagged(&mut socket, &client, "terminal changes").await;
                        break;
                    }
                    Feed::Closed => {
                        terminal_changes = None;
                        continue;
                    }
                };
                let texts = terminals.as_mut().map(|t| t.on_change(&change)).unwrap_or_default();
                let mut ok = true;
                for text in texts {
                    if socket.send(Message::Text(text)).await.is_err() {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            // The Companion's readiness changed: re-send this connection's server_info.
            Ok(()) = async { companion_rx.as_mut().unwrap().recv().await }, if companion_rx.is_some() && last_server_info.is_some() => {
                let text = last_server_info.clone().unwrap_or_default();
                let text = companion::runtime().and_then(|rt| rt.patch_server_info(&text)).unwrap_or(text);
                let text = host_facts.as_ref().and_then(|f| f.patch(&text)).unwrap_or(text);
                // Only a change the client has not seen is re-sent.
                if sent_server_info.as_deref() != Some(text.as_str()) {
                    sent_server_info = Some(text.clone());
                    if socket.send(Message::Text(text)).await.is_err() {
                        break;
                    }
                }
            }
            // The speech models changed: likewise.
            Ok(()) = async { speech_rx.as_mut().unwrap().changed().await }, if speech_rx.is_some() && last_server_info.is_some() => {
                let text = last_server_info.take().unwrap_or_default();
                let text = speech.as_ref().and_then(|s| voice::mode::patch_server_info(s, &text)).unwrap_or(text);
                last_server_info = Some(text.clone());
                let text = companion::runtime().and_then(|rt| rt.patch_server_info(&text)).unwrap_or(text);
                let text = host_facts.as_ref().and_then(|f| f.patch(&text)).unwrap_or(text);
                if sent_server_info.as_deref() != Some(text.as_str()) {
                    sent_server_info = Some(text.clone());
                    if socket.send(Message::Text(text)).await.is_err() {
                        break;
                    }
                }
            }
            // A host fact changed (Tailscale): re-send this connection's server_info.
            Ok(()) = async { facts_rx.as_mut().unwrap().recv().await }, if facts_rx.is_some() && last_server_info.is_some() => {
                let patched = host_facts.as_ref().zip(last_server_info.as_deref()).and_then(|(f, t)| f.patch(t));
                let patched = patched.map(|t| companion::runtime().and_then(|rt| rt.patch_server_info(&t)).unwrap_or(t));
                if let Some(patched) = patched.filter(|p| sent_server_info.as_deref() != Some(p.as_str())) {
                    sent_server_info = Some(patched.clone());
                    if socket.send(Message::Text(patched)).await.is_err() {
                        break;
                    }
                }
            }
            // Replies from the Node daemon, relayed verbatim. When the upstream
            // closes, drop the client too so it reconnects rather than talking
            // into a void.
            received = recv_upstream(&mut link), if matches!(link, Link::Up(_)) => {
                let frame = match received {
                    // Node answering one of our internal requests: not the client's.
                    proxy::Received::Frame(proxy::Frame::Text(text))
                        if state.native_workspaces && workspaces::is_internal_reply(&text) => continue,
                    // The front sequences project updates (`project_sync`).
                    proxy::Received::Frame(proxy::Frame::Text(text)) => proxy::Frame::Text(
                        workspace_session.as_ref().and_then(|s| s.outbound(&text)).unwrap_or(text),
                    ),
                    proxy::Received::Frame(frame) => frame,
                    proxy::Received::Closed(close) => {
                        // Pass Node's close code and reason on: an auth refusal (4401) or a
                        // restart must reach the client as Node sent it.
                        if let Some((code, reason)) = close {
                            let _ = socket
                                .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                                    code,
                                    reason: reason.into(),
                                })))
                                .await;
                        } else {
                            tracing::warn!("upstream daemon closed; disconnecting client so it reconnects");
                        }
                        break;
                    }
                };
                let message = match frame {
                    // Node's terminal lists get ours merged in.
                    proxy::Frame::Text(text) => match terminals.as_mut().and_then(|t| t.merge_from_node(&text)) {
                        Some(merged) => Message::Text(merged),
                        // server_info gets the host facts this front owns stamped on.
                        None => {
                            // The Companion's capability is this front's when it runs it.
                            let text = companion::runtime()
                                .and_then(|rt| rt.patch_server_info(&text))
                                .unwrap_or(text);
                            match host_facts.as_ref().and_then(|f| f.patch(&text)) {
                                Some(patched) => {
                                    last_server_info = Some(text);
                                    sent_server_info = Some(patched.clone());
                                    Message::Text(patched)
                                }
                                None => {
                                    if text.contains("\"server_info\"") && companion_rx.is_some() {
                                        last_server_info = Some(text.clone());
                                        sent_server_info = Some(text.clone());
                                    }
                                    Message::Text(text)
                                }
                            }
                        }
                    },
                    proxy::Frame::Binary(bytes) => Message::Binary(bytes),
                };
                if socket.send(message).await.is_err() {
                    break;
                }
            }
            incoming = async {
                match held.take() {
                    Some(frame) => Some(frame),
                    None => socket.recv().await,
                }
            }, if bound.is_none() || device_events.is_empty() => {
                // A revocation or a new role applies before anything the client sent after it.
                // The condition above is only checked on entry: when an event and a frame both
                // wake this loop either may be picked, so the frame waits for the event.
                if bound.is_some() && !device_events.is_empty() {
                    held = incoming;
                    if held.is_none() {
                        break;
                    }
                    continue;
                }
                let Some(Ok(msg)) = incoming else { break };
                let keep = match msg {
                    Message::Text(text) => {
                        if state.validate_protocol {
                            validate_against_schema(&text);
                        }
                        if !greeted {
                            match before_hello(&text) {
                                BeforeHello::Serve => {}
                                BeforeHello::Ignore => continue,
                                BeforeHello::Refuse(reason) => {
                                    tracing::warn!(client = %client.addr.ip, "refused a message before hello");
                                    close_socket(&mut socket, hostsvc::hello::CLOSE_INVALID_HELLO, reason).await;
                                    break;
                                }
                            }
                            // Node answers the handshake on a connection it serves.
                            greeted = !role_known && envelope::peek(&text).is_some_and(|p| p.kind == "hello");
                        }
                        // One admission check ahead of every native handler below. An envelope it cannot
                        // read goes to none of them: some read the text more leniently.
                        let Some(peeked) = envelope::peek(&text) else {
                            if !refuse_frame(&text, &mut socket, &mut link, &session).await {
                                break;
                            }
                            continue;
                        };
                        if let Some(raw) = peeked.message.filter(|_| peeked.kind == "session") {
                            if let session::Admission::Denied(reply) = session.admit(raw.get()) {
                                if let Some(reply) = reply {
                                    if socket.send(Message::Text(reply.to_string())).await.is_err() {
                                        break;
                                    }
                                }
                                continue;
                            }
                        }
                        if browser_conn.as_ref().is_some_and(|b| b.claim(&text, &session)) {
                            continue;
                        }
                        if let Some(reply) = push_conn
                            .as_ref()
                            .and_then(|p| claim_push(p, &text, !state.expects_upstream, bound.as_deref())) {
                            if let Some(reply) = reply {
                                if socket.send(Message::Text(reply.to_string())).await.is_err() {
                                    break;
                                }
                            }
                            continue;
                        }
                        if let (Some(store), Link::Absent) = (uploads.as_mut(), &link) {
                            if text.contains("file.upload.request") {
                                if let Some(reply) = claim_upload(store, &text, &session).await {
                                    if let Some(reply) = reply {
                                        if socket.send(Message::Text(reply.to_string())).await.is_err() {
                                            break;
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                        let native_hello = role_known
                            && matches!(link, Link::Absent)
                            && envelope::peek(&text).is_some_and(|p| p.kind == "hello");
                        if native_hello && greeted {
                            close_socket(&mut socket, hostsvc::hello::CLOSE_INVALID_HELLO, "Unexpected hello").await;
                            break;
                        }
                        if native_hello {
                            match hostsvc::hello::check(&text) {
                                Ok(client_id) => {
                                    let device = bind_device(&state, &client, &client_id, &text);
                                    // No device, no session: it could be neither revoked nor re-roled.
                                    // But the host itself gets in while the device list is damaged and
                                    // cannot take a new entry: that is where it is repaired.
                                    let host_repair = client.via == Some(auth::Via::LocalToken)
                                        && state.devices.as_ref().is_some_and(|d| d.writable().is_err());
                                    if device.is_none() && state.devices.is_some() && !host_repair && !is_hub {
                                        let (code, reason) = match client.via {
                                            Some(auth::Via::Device) => (WS_CLOSE_DAEMON_AUTH_FAILED, DEVICE_REVOKED),
                                            _ => (1011, "This device could not be registered"),
                                        };
                                        close_socket(&mut socket, code, reason).await;
                                        break;
                                    }
                                    session.device_id = device.as_ref().map(|d| d.id.clone());
                                    // The device's stored role, not the secret's: an owner may have
                                    // lowered a device that signs in with the password or local token.
                                    if let Some(d) = &device {
                                        session.set_role(device_rpc::parse_role(&d.role).unwrap_or(auth::Role::Viewer));
                                    }
                                    let role = session.role().unwrap_or(auth::Role::Viewer);
                                    if let Some(d) = &device {
                                        let mut conn = agent_conn.lock().unwrap();
                                        conn.identity.owner = role == auth::Role::Owner;
                                        conn.identity.device_name = Some(d.name.clone());
                                        conn.identity.principal =
                                            Some((d.principal_id.clone(), d.principal_label.clone()));
                                        conn.identity.device_id = Some(d.id.clone());
                                    }
                                    greeted = true;
                                    bound = device.as_ref().map(|d| d.id.clone());
                                    _device_guard = device.as_ref().map(|d| device_rpc::connect(&d.id).stamping(state.home.as_deref()));
                                    let hello: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
                                    presence_conn = Some(session_presence::Conn::new(
                                        session_presence::Identity {
                                            participant_id: uuid::Uuid::new_v4().to_string(),
                                            device_id: device.as_ref().map(|d| d.id.clone()),
                                            // Never the raw client id: it is a session-resume key.
                                            device_name: device.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| {
                                                hello["deviceName"].as_str().unwrap_or_default().to_string()
                                            }),
                                            client_type: hello["clientType"].as_str().map(str::to_string),
                                            client_key: Some(hostsvc::hello::client_key(&client_id)),
                                        },
                                        device.is_some(),
                                        session_presence::ConnMeta {
                                            role: device.as_ref().map(|_| role.as_wire().to_string()),
                                            app_version: hello["appVersion"].as_str().map(str::to_string),
                                        },
                                    ));
                                    presence_rx = Some(session_presence::global().subscribe());
                                    let grant = hub_grant.as_ref().map(|g| g.borrow().clone());
                                    let frame = caller_server_info(&state, role, &client_id, device.as_ref(), grant.as_deref());
                                    handle_text(&text, &mut socket, &mut link, terminals.as_mut(), workspace_native, files_native, live_native, agents_native, dictation.as_mut(), plugins_native, companion_session.as_ref(), &mut session, &state).await;
                                    presence.observe(session.client().map(|c| c.client_id.as_str()));
                                    if let Some(browser) = browser_conn.as_ref() {
                                        browser.sync(&session);
                                    }
                                    let frame = companion::runtime()
                                        .and_then(|rt| rt.patch_server_info(&frame))
                                        .unwrap_or(frame);
                                    last_server_info = Some(frame.clone());
                                    let frame = host_facts.as_ref().and_then(|f| f.patch(&frame)).unwrap_or(frame);
                                    sent_server_info = Some(frame.clone());
                                    caller = Some((client_id, device));
                                    if socket.send(Message::Text(frame)).await.is_err() {
                                        break;
                                    }
                                }
                                Err(refusal) => {
                                    let _ = socket
                                        .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                                            code: refusal.code,
                                            reason: refusal.reason.into(),
                                        })))
                                        .await;
                                    break;
                                }
                            }
                            continue;
                        }
                        // close_items_request with no worker: archive native agents, kill native terminals.
                        if matches!(link, Link::Absent) && text.contains("close_items_request") {
                            if let Some(raw) = envelope::peek(&text).and_then(|e| e.message).map(|r| r.get().to_string()) {
                                if session.admit(&raw) == session::Admission::Allowed {
                                    if let Some(reply) = serde_json::from_str(&raw).ok().and_then(|m| {
                                        close_items(&m, state.agents.as_deref(), state.terminal_registry.as_deref())
                                    }) {
                                        if socket.send(Message::Text(reply.to_string())).await.is_err() {
                                            break;
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                        if let (Some(p), Some(raw)) = (presence_conn.as_mut(), envelope::peek(&text).and_then(|e| e.message)) {
                            let raw = raw.get();
                            if (raw.contains("presence.") || raw.contains("send_agent_message_request") || raw.contains("terminal_input"))
                                && session.admit(raw) == session::Admission::Allowed
                            {
                                if let Some(reply) = serde_json::from_str(raw).ok().and_then(|m| p.handle(&m)) {
                                    if socket.send(Message::Text(reply.to_string())).await.is_err() {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }
                        let keep = handle_text(&text, &mut socket, &mut link, terminals.as_mut(), workspace_native, files_native, live_native, agents_native, dictation.as_mut(), plugins_native, companion_session.as_ref(), &mut session, &state).await;
                        presence.observe(session.client().map(|c| c.client_id.as_str()));
                        if let Some(browser) = browser_conn.as_ref() {
                            browser.sync(&session);
                        }
                        keep
                    }
                    Message::Binary(_) if !greeted => {
                        tracing::warn!(client = %client.addr.ip, "refused a binary frame before hello");
                        close_socket(&mut socket, hostsvc::hello::CLOSE_INVALID_HELLO, "Session message before hello").await;
                        break;
                    }
                    Message::Binary(bytes) => {
                        if let Some((op, id, body)) = uploads
                            .as_ref()
                            .and_then(|_| files::upload::decode(&bytes))
                            .filter(|(_, id, _)| uploads.as_ref().is_some_and(|u| u.owns(id)))
                        {
                            let store = uploads.as_mut().expect("checked above");
                            match store.frame(op, &id, body).await {
                                Some(reply) => socket.send(Message::Text(reply.to_string())).await.is_ok(),
                                None => true,
                            }
                        } else {
                            handle_binary(bytes, &mut link, terminals.as_mut(), session.role()).await
                        }
                    }
                    Message::Close(_) => false,
                    _ => true,
                };
                if !keep {
                    break;
                }
            }
        }
    }
}

/// Shadow-parses real traffic with the generated protocol types and logs any
/// mismatch. Observational only: the message is handled exactly as before, so
/// this can run against live traffic to prove the generated types before
/// anything depends on them.
fn validate_against_schema(text: &str) {
    match serde_json::from_str::<generated::inbound::WsInboundMessage>(text) {
        Ok(parsed) => {
            // A silent shape difference is the failure mode that matters, so
            // check the round trip rather than just that parsing succeeded.
            let (Ok(original), Ok(round_tripped)) = (
                serde_json::from_str::<serde_json::Value>(text),
                serde_json::to_value(&parsed),
            ) else {
                return;
            };
            if original != round_tripped {
                let inner_type = original
                    .get("message")
                    .and_then(|m| m.get("type"))
                    .and_then(|t| t.as_str());
                tracing::warn!(
                    message_type = original.get("type").and_then(|t| t.as_str()),
                    inner_type,
                    "protocol round trip changed the message"
                );
            }
        }
        Err(error) => {
            let message_type = serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned));
            tracing::warn!(?message_type, %error, "generated types rejected a real message");
        }
    }
}

/// Push registration RPCs the native push service owns (`push/native.rs`); `Some` when claimed.
/// With no worker the heartbeat ends here too: presence is all it feeds (native terminals keep
/// no attention state for it to clear), and Node answers it with nothing.
fn claim_push(
    conn: &push::native::ConnPush,
    text: &str,
    workerless: bool,
    device: Option<&str>,
) -> Option<Option<serde_json::Value>> {
    if !(text.contains("push") || text.contains("client_heartbeat")) {
        return None;
    }
    let frame: serde_json::Value = serde_json::from_str(text).ok()?;
    if frame.get("type").and_then(|t| t.as_str()) != Some("session") {
        return None;
    }
    let message = frame.get("message")?;
    match conn.intercept(message, device) {
        push::native::Intercept::Forward
            if workerless
                && message.get("type").and_then(|t| t.as_str()) == Some("client_heartbeat") =>
        {
            Some(None)
        }
        push::native::Intercept::Forward => None,
        push::native::Intercept::Claimed(reply) => Some(reply),
    }
}

/// The `server_info` for a connection this front greets itself, as its role sees it.
fn caller_server_info(
    state: &AppState,
    role: auth::Role,
    client_id: &str,
    device: Option<&device_store::DeviceRecord>,
    grant: Option<&[String]>,
) -> String {
    let security = (role == auth::Role::Owner && grant.is_none()).then(|| {
        hostsvc::security::posture(&state.auth.current(), &state.listen, state.home.as_deref())
    });
    let mut info = hostsvc::hello::server_info(&hostsvc::hello::Facts {
        server_id: &state.server_id,
        hostname: &state.hostname,
        version: DAEMON_VERSION,
        role,
        client_id,
        native: hostsvc::hello::daemon()
            .map(|d| d.native)
            .unwrap_or_default(),
        device: device.map(|d| hostsvc::hello::CallerDevice {
            id: &d.id,
            name: &d.name,
            role: &d.role,
            principal_id: &d.principal_id,
        }),
        security,
        permissions: grant,
        voice: Some(crate::voice::mode::capability(
            &crate::voice::service::shared(),
        )),
        spoken_notifications: hostsvc::hello::spoken_notifications(),
    });
    if let Some(guest) = &state.guest {
        let payload = &mut info["message"]["payload"];
        payload["guest"] = guest.info();
        if !payload["device"].is_null() {
            payload["device"]["role"] = json!(role.as_legacy());
        }
        if let Some(features) = payload["features"].as_object_mut() {
            guest_daemon::trim_features(features);
        }
    }
    info.to_string()
}

/// Returns false when the connection should close.
/// The paired device a connection is bound to, for a front with no worker
/// (`bindAdmissionToDevice`): a device credential is its own device; a password or
/// local-token connection is registered by its hello clientId on first sight.
fn bind_device(
    state: &AppState,
    client: &Client,
    client_id: &str,
    hello: &str,
) -> Option<device_store::DeviceRecord> {
    let devices = state.devices.as_ref()?;
    let hello: serde_json::Value = serde_json::from_str(hello).unwrap_or_default();
    let via = match client.via? {
        auth::Via::Device => {
            let device = devices.find_by_token(client.bearer.as_deref()?);
            if let (Some(d), Some(home)) = (&device, state.home.as_deref()) {
                note_device_key(home, &d.id, &hello);
            }
            return device.map(|d| take_better_name(state, devices, d, &hello));
        }
        auth::Via::Password => "password",
        auth::Via::LocalToken => "local",
    };
    let name = hello
        .get("deviceName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .or_else(|| hello.get("clientType").and_then(|v| v.as_str()))
        .unwrap_or("Unnamed device");
    let device = devices.register_client_device(client_id, name, via);
    if let (Some(d), Some(home)) = (&device, state.home.as_deref()) {
        note_device_key(home, &d.id, &hello);
    }
    device.map(|d| take_better_name(state, devices, d, &hello))
}

/// A device still under an automatic name ("Frogg Next on Android") takes the one its hello
/// gives when that says more. A name somebody chose stays.
fn take_better_name(
    state: &AppState,
    devices: &device_store::Devices,
    mut device: device_store::DeviceRecord,
    hello: &serde_json::Value,
) -> device_store::DeviceRecord {
    let offered: String = hello
        .get("deviceName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    if state.guest.is_none()
        && device_name::improves(&device.name, &offered)
        && devices.rename(&device.id, &offered).is_some()
    {
        if let Some(store) = state
            .home
            .as_deref()
            .and_then(identity::IdentityStore::shared)
        {
            store.set_device_name(&device.id, &offered);
        }
        device.name = offered;
    }
    device
}

/// The hello's optional `signPublicKey`: registered silently the first time a device
/// shows one, so upgraded clients need no new step. Also stamps last seen.
fn note_device_key(home: &std::path::Path, device_id: &str, hello: &serde_json::Value) {
    if let Some(store) = identity::IdentityStore::shared(home) {
        store.touch(device_id);
    }
    if let Some(key) = hello.get("signPublicKey").and_then(|v| v.as_str()) {
        identity::rpc::register_key_b64(home, device_id, key);
    }
}

/// Session RPCs a front with no worker answers from its own stores: the mutable
/// daemon config, the relay pairing offer and the security posture.
fn workerless_rpc(app: &AppState, raw: &str) -> Option<serde_json::Value> {
    if daemon_controls::may_claim(raw) {
        let message: serde_json::Value = serde_json::from_str(raw).ok()?;
        if let Some(reply) = daemon_controls::handle(&message) {
            return Some(json!({ "type": "session", "message": reply }));
        }
    }
    if !(raw.contains("daemon_config_request")
        || raw.contains("daemon.get_pairing_offer")
        || raw.contains("daemon.get_status")
        || raw.contains("security"))
    {
        return None;
    }
    let message: serde_json::Value = serde_json::from_str(raw).ok()?;
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?;
    let reply = match kind {
        "daemon.get_status.request" => {
            let relay = app
                .home
                .as_deref()
                .map(|h| daemon_config_store::get(h)["relay"].clone());
            let relay = relay.filter(|r| r.is_object()).map(|r| {
                let endpoint = r["endpoint"].as_str().unwrap_or("").to_string();
                let use_tls = r["useTls"].as_bool().unwrap_or(true);
                let (public, public_tls) = app
                    .home
                    .as_deref()
                    .and_then(relay::config::current_public_relay)
                    .unwrap_or((endpoint.clone(), use_tls));
                json!({ "enabled": r["enabled"].as_bool().unwrap_or(false), "endpoint": endpoint,
                    "publicEndpoint": public, "useTls": use_tls, "publicUseTls": public_tls })
            });
            json!({ "type": "daemon.get_status.response", "payload": {
                "requestId": request_id,
                "serverId": app.server_id,
                "version": DAEMON_VERSION,
                "pid": parent::daemon_pid(),
                "nodePath": std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default(),
                "startedAt": null,
                "listen": app.listen,
                "relay": relay,
                "providers": app.agents.as_ref().map(|hub| hub.provider_availability()).unwrap_or_default(),
            } })
        }
        "daemon.get_pairing_offer.request" => {
            let mut offer = app.devices.as_ref()?.relay_pairing_offer();
            offer["requestId"] = json!(request_id);
            json!({ "type": "daemon.get_pairing_offer.response", "payload": offer })
        }
        "daemon.get_security_posture.request"
        | "daemon.set_security_finding_acknowledged.request" => {
            let home = app.home.as_deref()?;
            let result = if kind == "daemon.get_security_posture.request" {
                Ok(())
            } else {
                hostsvc::security::set_acknowledged(
                    home,
                    message
                        .get("findingId")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    message
                        .get("acknowledged")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )
            };
            let response = kind.replace(".request", ".response");
            let payload = match result {
                Ok(()) => json!({
                    "requestId": request_id,
                    "posture": hostsvc::security::posture(&app.auth.current(), &app.listen, Some(home)),
                    "error": null,
                }),
                Err(error) => json!({ "requestId": request_id, "posture": null, "error": error }),
            };
            json!({ "type": response, "payload": payload })
        }
        _ => return None,
    };
    Some(json!({ "type": "session", "message": reply }))
}

async fn handle_text(
    text: &str,
    socket: &mut conn_socket::Socket,
    upstream: &mut Link,
    terminals: Option<&mut terminals::Attachments>,
    native: Option<(&mpsc::Sender<NativeOut>, &workspaces::Session)>,
    files_native: Option<(&mpsc::Sender<NativeOut>, &Arc<files::FilesCtx>)>,
    live_native: Option<(&mpsc::Sender<NativeOut>, &Arc<live::LiveCtx>, &str)>,
    agents_native: Option<(
        &mpsc::Sender<NativeOut>,
        &Arc<agents::Hub>,
        &agents::ConnRef,
    )>,
    dictation: Option<&mut voice::conn::ConnVoice>,
    plugins_native: Option<(
        &mpsc::Sender<NativeOut>,
        &Arc<plugins::service::PluginService>,
    )>,
    companion: Option<&companion::session::Session>,
    session: &mut session::SessionState,
    app: &AppState,
) -> bool {
    let role = session.role();
    let Some(peeked) = envelope::peek(text) else {
        // Unknown envelope shapes are forwarded rather than rejected: the Node
        // daemon stays the authority on the protocol while we are partial.
        tracing::debug!("unparsed envelope");
        return refuse_frame(text, socket, upstream, session).await;
    };

    match peeked.kind.as_ref() {
        // Natively handled: a pong needs no Node daemon round trip.
        // WSPongMessageSchema is `{ type: "pong" }` and nothing else.
        "ping" if role.is_some() => {
            let pong = json!({ "type": "pong" });
            socket.send(Message::Text(pong.to_string())).await.is_ok()
        }
        "hello" => {
            session.observe_hello(text);
            if let Some((_, _, conn)) = agents_native {
                conn.lock().unwrap().observe_hello(text);
            }
            // No worker: the connection loop answers the handshake natively.
            if matches!(upstream, Link::Absent) && role.is_some() {
                return true;
            }
            forward(text, upstream).await
        }
        "session" => {
            // The per-RPC table: refused requests never reach Node.
            if let Some(raw) = peeked.message {
                if let session::Admission::Denied(reply) = session.admit(raw.get()) {
                    return match reply {
                        Some(reply) => socket.send(Message::Text(reply.to_string())).await.is_ok(),
                        None => true,
                    };
                }
                // Audit trail: launch / approve / merge, whoever handles them.
                if let Some(home) = app.home.as_deref() {
                    let device = session.device_id.clone();
                    tokio::task::block_in_place(|| {
                        identity::audit::observe_session(home, device.as_deref(), raw.get())
                    });
                }
            }
            // Guest mode: a sign-in to a provider (`guest_daemon/provider_login.rs`).
            if let Some(raw) = peeked
                .message
                .filter(|m| m.get().contains("guest.provider_login."))
            {
                let message: serde_json::Value =
                    serde_json::from_str(raw.get()).unwrap_or_default();
                let kind = message["type"].as_str().unwrap_or("");
                if guest_daemon::provider_login::claims(kind) {
                    let (Some(guest), Some((tx, hub, _))) = (app.guest.clone(), agents_native)
                    else {
                        let refused = standalone::unsupported(raw.get()).unwrap_or_default();
                        return socket
                            .send(Message::Text(refused.to_string()))
                            .await
                            .is_ok();
                    };
                    let (tx, hub) = (tx.clone(), hub.clone());
                    tokio::spawn(async move {
                        let reply = guest.provider_login(&message).await;
                        if reply["payload"]["state"] == "done" {
                            hub.republish_snapshots();
                        }
                        let frame = json!({ "type": "session", "message": reply });
                        let _ = tx.send(NativeOut::Client(frame.to_string())).await;
                    });
                    return true;
                }
            }
            // No worker: daemon config get/set against config.json (daemon-config-store.ts).
            if let (Link::Absent, Some(raw)) = (&*upstream, peeked.message) {
                if raw.get().contains("_daemon_config_request")
                    || raw.get().contains("daemon.config.reload.request")
                {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let reply = daemon_config::resolve_home()
                            .and_then(|home| daemon_config_store::handle(&home, &message));
                        if let Some(reply) = reply {
                            // Before the reply: the client may use the new provider at once.
                            if let Some(hub) = app.agents.as_ref() {
                                hub.apply_provider_config();
                            }
                            let frame = json!({ "type": "session", "message": reply });
                            return socket.send(Message::Text(frame.to_string())).await.is_ok();
                        }
                    }
                }
            }
            // No worker: answer the session `ping` (session.ts) here.
            if let (Link::Absent, Some(raw)) = (&*upstream, peeked.message) {
                if raw.get().contains("\"ping\"") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if message.get("type").and_then(|t| t.as_str()) == Some("ping") {
                            let now = companion::now_ms();
                            let mut payload = serde_json::Map::new();
                            for key in ["requestId", "clientSentAt"] {
                                if let Some(v) = message.get(key) {
                                    payload.insert(key.into(), v.clone());
                                }
                            }
                            payload.insert("serverReceivedAt".into(), json!(now));
                            payload.insert("serverSentAt".into(), json!(now));
                            let pong = json!({ "type": "session", "message": { "type": "pong", "payload": payload } });
                            return socket.send(Message::Text(pong.to_string())).await.is_ok();
                        }
                    }
                }
            }
            // No worker: restart/shutdown act on this process (`standalone.rs`).
            if let (Link::Absent, Some(raw)) = (&*upstream, peeked.message) {
                if raw.get().contains("_server_request") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let client_id = session
                            .client()
                            .map(|c| c.client_id.clone())
                            .unwrap_or_default();
                        if let Some(reply) = standalone::lifecycle_rpc(&message, &client_id) {
                            return socket.send(Message::Text(reply.to_string())).await.is_ok();
                        }
                    }
                }
            }
            // No worker: device management and pairing (`device_rpc.rs`).
            if let (Link::Absent, Some(raw), Some(home)) =
                (&*upstream, peeked.message, app.home.as_deref())
            {
                if raw.get().contains("\"device.")
                    || raw.get().contains("\"users.directory")
                    || raw.get().contains("\"mention.")
                    || raw.get().contains("\"notify.prefs.")
                    || raw.get().contains("\"audit.")
                    || raw.get().contains("\"usage.by_user")
                    || raw.get().contains("\"user.policy.")
                    || raw.get().contains("\"account.access.")
                    || raw.get().contains("\"handoff.")
                    || raw.get().contains("\"profile.")
                    || raw.get().contains("\"identifier.")
                    || raw.get().contains("\"email.config.")
                {
                    if let (Ok(message), Some(store)) = (
                        serde_json::from_str::<serde_json::Value>(raw.get()),
                        identity::IdentityStore::shared(home),
                    ) {
                        let auth = app.auth.current();
                        let ctx = device_rpc::Ctx {
                            devices: app.devices.as_deref(),
                            home,
                            auth: &auth,
                            caller: session.device_id.as_deref(),
                            role: role.unwrap_or(auth::Role::Viewer),
                        };
                        if let Some(mut reply) = tokio::task::block_in_place(|| {
                            identity::rpc::handle(&ctx, &store, &message)
                                .or_else(|| identity::profile_rpc::handle(&ctx, &store, &message))
                                .or_else(|| identity::levels::handle(&ctx, &store, &message))
                                .or_else(|| identity::join::handle(&ctx, &store, &message))
                                .or_else(|| identity::mentions::handle(&ctx, &store, &message))
                                .or_else(|| identity::audit_rpc(&ctx, &store, &message))
                                .or_else(|| identity::usage::handle(&ctx, &store, &message))
                        }) {
                            if app.guest.is_some() {
                                guest_daemon::own_device(&mut reply);
                            }
                            let frame = json!({ "type": "session", "message": reply });
                            return socket.send(Message::Text(frame.to_string())).await.is_ok();
                        }
                    }
                }
                if raw.get().contains("\"auth.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let auth = app.auth.current();
                        let ctx = device_rpc::Ctx {
                            devices: app.devices.as_deref(),
                            home,
                            auth: &auth,
                            caller: session.device_id.as_deref(),
                            role: role.unwrap_or(auth::Role::Viewer),
                        };
                        // A password hash costs a KDF run; keep it off the other tasks.
                        if let Some(reply) =
                            tokio::task::block_in_place(|| device_rpc::handle(&ctx, &message))
                        {
                            let frame = json!({ "type": "session", "message": reply });
                            return socket.send(Message::Text(frame.to_string())).await.is_ok();
                        }
                    }
                }
                // Sandboxes (guests/). Copying a project takes a while, so the answer comes from a
                // task when there is a queue for it.
                if raw.get().contains("\"guests.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if guests::claims(kind) {
                            let device = session.device_id.clone();
                            let auth = app.auth.current();
                            let owner = device_rpc::Ctx {
                                devices: app.devices.as_deref(),
                                home,
                                auth: &auth,
                                caller: device.as_deref(),
                                role: role.unwrap_or(auth::Role::Viewer),
                            }
                            .caller_role()
                                == "owner";
                            let answer = async move {
                                let reply =
                                    guests::handle(&message, device.as_deref(), owner).await;
                                json!({ "type": "session", "message": reply }).to_string()
                            };
                            let tx = files_native
                                .map(|(tx, _)| tx)
                                .or(agents_native.map(|(tx, ..)| tx))
                                .or(live_native.map(|(tx, ..)| tx));
                            if let Some(tx) = tx {
                                let tx = tx.clone();
                                tokio::spawn(async move {
                                    let _ = tx.send(NativeOut::Client(answer.await)).await;
                                });
                                return true;
                            }
                            return socket.send(Message::Text(answer.await)).await.is_ok();
                        }
                    }
                }
                // daemon.bug_report.submit (bug_report.rs): the team "Report bug" button.
                if raw.get().contains("daemon.bug_report.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if bug_report::claims(kind) {
                            let reporter =
                                session.device_id.clone().unwrap_or_else(|| "owner".into());
                            // A slow tracker must not stall this socket: answer from a task
                            // through the session's outbound queue when there is one.
                            let tx = files_native
                                .map(|(tx, _)| tx)
                                .or(agents_native.map(|(tx, ..)| tx))
                                .or(live_native.map(|(tx, ..)| tx));
                            if let Some(tx) = tx {
                                let tx = tx.clone();
                                tokio::spawn(async move {
                                    let reply = bug_report::handle(&message, &reporter).await;
                                    let frame = json!({ "type": "session", "message": reply });
                                    let _ = tx.send(NativeOut::Client(frame.to_string())).await;
                                });
                                return true;
                            }
                            let reply = bug_report::handle(&message, &reporter).await;
                            let frame = json!({ "type": "session", "message": reply });
                            return socket.send(Message::Text(frame.to_string())).await.is_ok();
                        }
                    }
                }
            }
            // No worker: in-app daemon update, through the installed CLI (`daemon_update.rs`).
            if let (Link::Absent, Some(raw), Some(home)) =
                (&*upstream, peeked.message, app.home.as_deref())
            {
                if raw.get().contains("daemon.update") {
                    let tx = files_native
                        .map(|(tx, _)| tx)
                        .or(agents_native.map(|(tx, ..)| tx))
                        .or(live_native.map(|(tx, ..)| tx));
                    if let (Some(tx), Ok(message)) =
                        (tx, serde_json::from_str::<serde_json::Value>(raw.get()))
                    {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if daemon_update::claims(kind) {
                            let service = daemon_update::Service::global(home, &app.listen);
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                let live = tx.clone();
                                let emit = move |reply: serde_json::Value| {
                                    let frame = json!({ "type": "session", "message": reply });
                                    let _ = live.try_send(NativeOut::Client(frame.to_string()));
                                };
                                for reply in daemon_update::handle_with(&service, &message, emit)
                                    .await
                                    .unwrap_or_default()
                                {
                                    let frame = json!({ "type": "session", "message": reply });
                                    let _ = tx.send(NativeOut::Client(frame.to_string())).await;
                                }
                            });
                            return true;
                        }
                    }
                }
            }
            // No worker: the daemon RPCs a worker would answer from its own stores.
            if let (Link::Absent, Some(raw), Some(home)) =
                (&*upstream, peeked.message, app.home.as_deref())
            {
                // daemon.web_ui.* (web_ui_server.rs): the web client's own server.
                if let (true, Some(server)) = (
                    raw.get().contains("daemon.web_ui."),
                    web_ui_server::global(),
                ) {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if web_ui_server::claims(kind) {
                            if let Some(reply) = web_ui_server::handle(server, &message).await {
                                let frame = json!({ "type": "session", "message": reply });
                                return socket.send(Message::Text(frame.to_string())).await.is_ok();
                            }
                        }
                    }
                }
                // daemon.service.* (service_installer.rs): background-service status and install.
                if raw.get().contains("daemon.service.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if service_installer::claims(kind) {
                            let installer = std::sync::Arc::new(
                                service_installer::ServiceInstaller::for_host(home),
                            );
                            if let Some(reply) = service_installer::handle(installer, &message) {
                                let frame = json!({ "type": "session", "message": reply });
                                return socket.send(Message::Text(frame.to_string())).await.is_ok();
                            }
                        }
                    }
                }
                // daemon.dev_daemon.* (dev_daemon.rs): the dev-build launcher manager.
                if raw.get().contains("daemon.dev_daemon.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if dev_daemon::claims(kind) {
                            if let Some(reply) =
                                dev_daemon::handle(dev_daemon::global(), home, &message).await
                            {
                                let frame = json!({ "type": "session", "message": reply });
                                return socket.send(Message::Text(frame.to_string())).await.is_ok();
                            }
                        }
                    }
                }
            }
            if let (Link::Absent, Some(raw)) = (&*upstream, peeked.message) {
                if let Some(reply) = workerless_rpc(app, raw.get()) {
                    return socket.send(Message::Text(reply.to_string())).await.is_ok();
                }
            }
            if let (Some(dictation), Some(raw)) = (dictation, peeked.message) {
                if voice::conn::ConnVoice::may_claim(raw.get()) {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if dictation.claim(&message) {
                            return true;
                        }
                    }
                }
            }
            // Storage and host resources (`hostResources`, `storageScan`, `storageListDir`): served
            // here with no worker, or when native workspaces own the git work. Otherwise Node does.
            if let Some(raw) = peeked.message {
                let text = raw.get();
                if (matches!(&*upstream, Link::Absent) || native.is_some())
                    && (text.contains("\"daemon.storage.")
                        || text.contains("\"daemon.host.get_metrics"))
                {
                    let tx = native
                        .map(|(tx, _)| tx)
                        .or(files_native.map(|(tx, _)| tx))
                        .or(agents_native.map(|(tx, ..)| tx))
                        .or(live_native.map(|(tx, ..)| tx));
                    if let (Some(tx), Ok(message)) =
                        (tx, serde_json::from_str::<serde_json::Value>(text))
                    {
                        if workspaces::storage::claims_any(&message) {
                            let can_manage = session.allows(authz::Permission::DaemonManage);
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                // Progress frames, then the response, in order on one queue.
                                let (push, mut rx) = mpsc::channel::<serde_json::Value>(64);
                                let forward = tokio::spawn(async move {
                                    while let Some(frame) = rx.recv().await {
                                        if tx
                                            .send(NativeOut::Client(frame.to_string()))
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                });
                                workspaces::storage::handle(&message, &push, can_manage).await;
                                drop(push);
                                let _ = forward.await;
                            });
                            return true;
                        }
                    }
                }
            }
            // Host usage and system fixes (hostsvc/usage): a sample or a password dialog on the
            // host takes a while, so never on this loop.
            if let (Link::Absent, Some(raw)) = (&*upstream, peeked.message) {
                if hostsvc::usage::may_claim(raw.get()) {
                    let tx = native
                        .map(|(tx, _)| tx)
                        .or(files_native.map(|(tx, _)| tx))
                        .or(agents_native.map(|(tx, ..)| tx));
                    if let (Some(tx), Ok(message)) =
                        (tx, serde_json::from_str::<serde_json::Value>(raw.get()))
                    {
                        if hostsvc::usage::claims(&message) {
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                if let Some(reply) = hostsvc::usage::handle(&message).await {
                                    let frame = json!({ "type": "session", "message": reply });
                                    let _ = tx.send(NativeOut::Client(frame.to_string())).await;
                                }
                            });
                            return true;
                        }
                    }
                }
            }
            // Ported workspace RPCs run as tasks so git never stalls this connection.
            if let (Some((native, ws)), Some(raw)) = (native, peeked.message) {
                if let Some(reply) = spawn_native_workspace(raw.get(), native, ws) {
                    return reply;
                }
            }
            if let (Some((tx, ctx)), Some(raw)) = (files_native, peeked.message) {
                if let Some(reply) = spawn_native_files(raw.get(), tx, ctx, role) {
                    return reply;
                }
                if let Some(reply) = spawn_native_suggestions(raw.get(), tx, ctx, role) {
                    return reply;
                }
                if let Some(reply) = spawn_native_download_token(raw.get(), tx, ctx, role) {
                    return reply;
                }
            }
            // Claude connector RPCs, when native agents own the connector.
            if let (Some(service), Some(raw)) = (connector::global(), peeked.message) {
                if raw.get().contains("daemon.connector.") {
                    if let Some(reply) = serde_json::from_str::<serde_json::Value>(raw.get())
                        .ok()
                        .and_then(|m| service.handle_session(&m))
                    {
                        let frame = json!({ "type": "session", "message": reply });
                        return socket.send(Message::Text(frame.to_string())).await.is_ok();
                    }
                }
            }
            // The Companion, when native agents run it.
            if let (Some(companion), Some(raw)) = (companion, peeked.message) {
                if raw.get().contains("\"companion.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if companion::claims(&message) {
                            companion.handle(&message);
                            return true;
                        }
                    }
                }
            }
            // Skills RPCs, when native agents own launches (and so the catalog).
            if let (Some(catalog), Some(raw)) = (skills::global(), peeked.message) {
                if raw.get().contains("daemon.skills.") {
                    if let Some(reply) = serde_json::from_str::<serde_json::Value>(raw.get())
                        .ok()
                        .and_then(|m| catalog.handle(&m))
                    {
                        let frame = json!({ "type": "session", "message": reply });
                        return socket.send(Message::Text(frame.to_string())).await.is_ok();
                    }
                }
            }
            // Native plugins: every plugins.* request goes to the plugin host, off this loop
            // (installs download and unpack).
            if let (Some((tx, host)), Some(raw)) = (plugins_native, peeked.message) {
                if raw.get().contains("\"plugins.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        let kind = message.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if plugins::host::claims(kind) {
                            let (tx, host) = (tx.clone(), host.clone());
                            let client_id = session
                                .client()
                                .map(|c| c.client_id.clone())
                                .unwrap_or_default();
                            tokio::spawn(async move {
                                for reply in host.session(&client_id, &message).await {
                                    let frame = json!({ "type": "session", "message": reply });
                                    if tx.send(NativeOut::Client(frame.to_string())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                            });
                            return true;
                        }
                    }
                }
            }
            // Archived chats, with native agents: Node may own workspaces and write the archive's
            // `transcript.json`, but it cannot read the hub's timelines, so its sessions come out
            // empty. Answer here and fill them from the hub (`archived_chats::handle_with`).
            if let (Some((_, hub, _)), Some(raw), None) = (
                agents_native,
                peeked.message,
                workspaces::registry::global(),
            ) {
                if raw.get().contains("archive_workspace_request") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if let (Some("archive_workspace_request"), Some(id)) =
                            (message["type"].as_str(), message["workspaceId"].as_str())
                        {
                            // Before Node archives: its bundle can't see the hub's agents.
                            workspaces::archived_chats::write_from_agents(
                                hub.home(),
                                id,
                                hub.workspace_archive_agents(id).await,
                            );
                        }
                    }
                }
            }
            if let (Some((tx, hub, _)), Some(raw)) = (agents_native, peeked.message) {
                if raw.get().contains("archive.chats.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if workspaces::archived_chats::claims(&message) {
                            let (tx, hub) = (tx.clone(), hub.clone());
                            tokio::spawn(async move {
                                let home = hub.home().to_path_buf();
                                let failed = standalone::failed(&message);
                                workspaces::archived_chats::join_earlier(
                                    &message,
                                    &home,
                                    Some(&hub),
                                )
                                .await;
                                let runtime = tokio::runtime::Handle::current();
                                let reply = tokio::task::spawn_blocking(move || {
                                    workspaces::archived_chats::handle_with(
                                        &message,
                                        &home,
                                        &|id: &str| {
                                            runtime.block_on(hub.workspace_archive_agents(id))
                                        },
                                    )
                                })
                                .await;
                                if let Some(reply) = reply.map(|o| o.reply).ok().or(failed) {
                                    let _ = tx.send(NativeOut::Client(reply.to_string())).await;
                                }
                            });
                            return true;
                        }
                    }
                }
            }
            // Hub relationship management, with native agents (`hubexec`).
            if let (Some((tx, _, _)), Some(raw)) = (agents_native, peeked.message) {
                if raw.get().contains("hub.management.daemon.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if hubexec::claims(&message) {
                            let tx = tx.clone();
                            tokio::spawn(async move {
                                let reply =
                                    hubexec::handle_management(hubexec::global(), &message).await;
                                let frame = json!({ "type": "session", "message": reply });
                                let _ = tx.send(NativeOut::Client(frame.to_string())).await;
                            });
                            return true;
                        }
                    }
                }
            }
            // Native agents with Node-owned workspaces: archiving a worktree archives the hub's
            // agents in it too (Node's `archiveWorkspaceContents` cannot see them), and the
            // response's `removedAgents` names them.
            if let (Some((_, hub, _)), Some((tx, ctx, conn)), Some(raw)) =
                (agents_native, live_native, peeked.message)
            {
                if raw.get().contains("frogg_worktree_archive_request")
                    && workspaces::registry::global().is_none()
                {
                    if let Some((message, root)) =
                        serde_json::from_str::<serde_json::Value>(raw.get())
                            .ok()
                            .filter(|m| m["type"] == "frogg_worktree_archive_request")
                            .and_then(|m| {
                                let root = m.get("worktreePath")?.as_str()?.to_string();
                                Some((m, root))
                            })
                    {
                        let (tx, ctx, conn, hub, text) = (
                            tx.clone(),
                            ctx.clone(),
                            conn.to_string(),
                            hub.clone(),
                            text.to_string(),
                        );
                        tokio::spawn(async move {
                            let ids = hub.archive_agents_under(&root);
                            let Some(replies) = live::session_request(&message, &ctx, &conn).await
                            else {
                                let _ = tx.send(NativeOut::Upstream(text)).await;
                                return;
                            };
                            for mut reply in replies {
                                if reply["message"]["type"] == "frogg_worktree_archive_response" {
                                    if let Some(removed) = reply["message"]["payload"]
                                        .get_mut("removedAgents")
                                        .and_then(serde_json::Value::as_array_mut)
                                    {
                                        for id in &ids {
                                            if !removed.iter().any(|r| r == id) {
                                                removed.push(json!(id));
                                            }
                                        }
                                    }
                                }
                                if tx.send(NativeOut::Client(reply.to_string())).await.is_err() {
                                    break;
                                }
                            }
                        });
                        return true;
                    }
                }
            }
            // Project to-dos, on the agents' to-do store (no worker: nothing else owns them).
            if let (Some((tx, hub, _)), Some(raw), Link::Absent) =
                (agents_native, peeked.message, &*upstream)
            {
                if raw.get().contains("project.todo.") {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if mcp::todo_session::claims(&message) {
                            tokio::spawn(mcp::todo_session::handle(
                                hub.clone(),
                                message,
                                tx.clone(),
                                NativeOut::Client,
                            ));
                            return true;
                        }
                    }
                }
            }
            // With native agents on, Rust is the only owner: claimed agent RPCs never reach Node.
            if let (Some((tx, hub, conn)), Some(raw)) = (agents_native, peeked.message) {
                if agents::may_claim(raw.get()) {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        if agents::claims(&message) {
                            // The role can change while connected.
                            conn.lock().unwrap().shell = session.may_use_terminals();
                            // Applied here, in arrival order; only waits finish later.
                            match hub.dispatch(&message, conn) {
                                agents::Dispatch::Now(frames) => {
                                    for frame in frames {
                                        let text = Message::Text(frame.to_string());
                                        if socket.send(text).await.is_err() {
                                            return false;
                                        }
                                    }
                                }
                                agents::Dispatch::Later(future) => {
                                    let tx = tx.clone();
                                    tokio::spawn(async move {
                                        for frame in future.await {
                                            let text = NativeOut::Client(frame.to_string());
                                            if tx.send(text).await.is_err() {
                                                break;
                                            }
                                        }
                                    });
                                }
                            }
                            return true;
                        }
                    }
                }
            }
            if let (Some((tx, ctx, conn)), Some(raw)) = (live_native, peeked.message) {
                let body = raw.get();
                if body.contains("get_daemon_config_request") || live::may_claim_session(body) {
                    if let Ok(message) = serde_json::from_str::<serde_json::Value>(body) {
                        let session_request = live::claims_session(&message);
                        if live::claims(&message) || session_request {
                            let (tx, ctx, text, conn) =
                                (tx.clone(), ctx.clone(), text.to_string(), conn.to_string());
                            tokio::spawn(async move {
                                let replies = if session_request {
                                    live::session_request(&message, &ctx, &conn).await
                                } else {
                                    live::handle(&message, &ctx).await.map(|r| vec![r])
                                };
                                match replies {
                                    Some(replies) => {
                                        for reply in replies {
                                            if tx
                                                .send(NativeOut::Client(reply.to_string()))
                                                .await
                                                .is_err()
                                            {
                                                break;
                                            }
                                        }
                                    }
                                    // Worker unreachable or session unknown: Node answers, as before.
                                    None => {
                                        let _ = tx.send(NativeOut::Upstream(text)).await;
                                    }
                                }
                            });
                            return true;
                        }
                    }
                }
            }
            // Only parsed further when a native handler might claim it.
            if let (Some(terminals), Some(raw)) = (terminals, peeked.message) {
                if raw.get().contains("terminal") {
                    if let Ok(mut message) = serde_json::from_str::<serde_json::Value>(raw.get()) {
                        // Subscribing with a size resizes the terminal, which a viewer may not.
                        if !matches!(role, Some(r) if r >= auth::Role::Developer) {
                            if let Some(restore) = message.get_mut("restore") {
                                if let Some(restore) = restore.as_object_mut() {
                                    restore.remove("size");
                                }
                            }
                        }
                        let node = !matches!(upstream, Link::Absent);
                        terminals.wrap_flags = session.client().is_some_and(|client| {
                            client.capabilities.terminal_reflowable_snapshot == Some(true)
                        });
                        match terminals.request(&message, node) {
                            terminals::Action::Reply(reply) => {
                                return socket.send(Message::Text(reply.to_string())).await.is_ok();
                            }
                            terminals::Action::Done => return true,
                            terminals::Action::Forward => {}
                        }
                    }
                }
            }
            // A standalone daemon (no worker): a request nothing above answered fails fast.
            let Some(raw) = peeked.message else {
                return refuse_frame(text, socket, upstream, session).await;
            };
            if matches!(upstream, Link::Absent) && session.workerless {
                if let Some(reply) = standalone::unsupported(raw.get()) {
                    tracing::debug!(target: "frogg::workerless", "unsupported request");
                    return socket.send(Message::Text(reply.to_string())).await.is_ok();
                }
            }
            forward(text, upstream).await
        }
        "ping" | "recording_state" => forward(text, upstream).await,
        _ => refuse_frame(text, socket, upstream, session).await,
    }
}

/// A frame that is no envelope this daemon knows: Node's to answer when there is one.
async fn refuse_frame(
    text: &str,
    socket: &mut conn_socket::Socket,
    upstream: &mut Link,
    session: &session::SessionState,
) -> bool {
    if !matches!(upstream, Link::Absent) || !session.workerless {
        return forward(text, upstream).await;
    }
    let reply = standalone::invalid_frame(text);
    socket.send(Message::Text(reply.to_string())).await.is_ok()
}

/// The next item of a broadcast this connection follows.
enum Feed<T> {
    Event(T),
    /// Items were dropped before this connection read them.
    Lagged,
    Closed,
}

async fn recv_feed<T: Clone>(rx: &mut Option<tokio::sync::broadcast::Receiver<T>>) -> Feed<T> {
    let Some(rx) = rx.as_mut() else {
        return Feed::Closed;
    };
    match rx.recv().await {
        Ok(item) => Feed::Event(item),
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Feed::Lagged,
        Err(_) => Feed::Closed,
    }
}

/// `handleCloseItemsRequest`: agents that fail to archive are left out, as Node logs and
/// skips them; terminals report success whenever this front runs terminals.
fn close_items(
    message: &serde_json::Value,
    hub: Option<&agents::Hub>,
    terminals: Option<&terminals::Registry>,
) -> Option<serde_json::Value> {
    if message.get("type")?.as_str()? != "close_items_request" {
        return None;
    }
    let request_id = message.get("requestId")?.as_str()?;
    let ids = |k: &str| -> Vec<String> {
        message
            .get(k)
            .and_then(serde_json::Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    let agents: Vec<serde_json::Value> = ids("agentIds")
        .iter()
        .filter_map(|id| match hub.map(|h| h.archive_for_close(id)) {
            Some(Ok((agent_id, at))) => Some(json!({ "agentId": agent_id, "archivedAt": at })),
            Some(Err(error)) => {
                tracing::warn!(agent_id = %id, %error, "Failed to archive agent during close_items batch");
                None
            }
            None => None,
        })
        .collect();
    let terminals: Vec<serde_json::Value> = ids("terminalIds")
        .iter()
        .map(|id| {
            if let Some(registry) = terminals {
                registry.kill(id);
            }
            json!({ "terminalId": id, "success": terminals.is_some() })
        })
        .collect();
    Some(
        json!({ "type": "session", "message": { "type": "close_items_response", "payload": {
            "agents": agents, "terminals": terminals, "requestId": request_id,
        }}}),
    )
}

/// Output of a native handler task.
enum NativeOut {
    /// A reply for the client.
    Client(String),
    /// A frame the client did not ask for. Written only while the connection's role may see it
    /// ([`authz::outbound_role`]), as the role can change after it was queued.
    Unasked(String),
    /// A binary frame for the client (file transfers).
    Binary(Vec<u8>),
    /// An internal request for Node (its reply is dropped).
    Upstream(String),
}

/// Claims a ported workspace RPC and answers it on `native` from a task.
/// None when the message is not ours (or malformed), so it goes upstream.
fn spawn_native_workspace(
    raw: &str,
    native: &mpsc::Sender<NativeOut>,
    ws: &workspaces::Session,
) -> Option<bool> {
    let message: serde_json::Value = serde_json::from_str(raw).ok()?;
    if workspaces::labels::claims(&message) {
        tokio::spawn(workspaces::labels::handle(
            message,
            native.clone(),
            NativeOut::Client,
        ));
        return Some(true);
    }
    if workspaces::project_config::claims(&message) {
        let native = native.clone();
        tokio::spawn(async move {
            let Some(registry) = workspaces::registry::global() else {
                return;
            };
            let reply = tokio::task::spawn_blocking(move || {
                workspaces::project_config::handle(&message, &registry)
            })
            .await;
            if let Ok(reply) = reply {
                let _ = native.send(NativeOut::Client(reply.to_string())).await;
            }
        });
        return Some(true);
    }
    ws.observe(&message);
    if !ws.claims(&message) {
        return None;
    }
    let native = native.clone();
    let ws = ws.handle_ctx(&message);
    tokio::spawn(async move {
        // In a task of its own: a handler that fails must not leave the client waiting.
        let request = message.clone();
        let handled = tokio::spawn(async move { workspaces::handle(&request, ws).await }).await;
        let outcome = match handled {
            Ok(Some(outcome)) => outcome,
            Ok(None) => return,
            Err(_) => {
                if let Some(reply) = standalone::failed(&message) {
                    let _ = native.send(NativeOut::Client(reply.to_string())).await;
                }
                return;
            }
        };
        // Node publishes a registry mutation before it replies; so does this.
        if outcome.publish {
            if let Some(registry) = workspaces::registry::global() {
                registry.notify_node().await;
            }
            if let Some(id) = message
                .get("workspaceId")
                .and_then(serde_json::Value::as_str)
            {
                workspaces::directory::flush([id.to_string()]).await;
            }
        }
        let _ = native
            .send(NativeOut::Client(workspaces::written(outcome.reply)))
            .await;
        for frame in outcome.after {
            let _ = native.send(NativeOut::Client(frame.to_string())).await;
        }
        for cwd in outcome.refresh {
            workspaces::git_runtime::refresh(&cwd);
            let _ = native
                .send(NativeOut::Upstream(workspaces::refresh_frame(&cwd)))
                .await;
        }
    });
    Some(true)
}

/// Claims a `file_explorer_request` for the native store and answers it from a task.
fn spawn_native_files(
    raw: &str,
    native: &mpsc::Sender<NativeOut>,
    ctx: &Arc<files::FilesCtx>,
    role: Option<auth::Role>,
) -> Option<bool> {
    let message: serde_json::Value = serde_json::from_str(raw).ok()?;
    if files::watch::claims(&message) {
        let role = role.unwrap_or(auth::Role::Viewer);
        tokio::spawn(files::watch::handle(
            message,
            role,
            ctx.clone(),
            native.clone(),
            NativeOut::Client,
        ));
        return Some(true);
    }
    if !files::claims(&message) {
        return None;
    }
    let (native, ctx) = (native.clone(), ctx.clone());
    let role = role.unwrap_or(auth::Role::Viewer);
    tokio::spawn(async move {
        let (tx, mut rx) = mpsc::channel::<files::Emit>(8);
        let forward = async {
            while let Some(emit) = rx.recv().await {
                let out = match emit {
                    files::Emit::Text(reply) => NativeOut::Client(reply.to_string()),
                    files::Emit::Binary(frame) => NativeOut::Binary(frame),
                };
                if native.send(out).await.is_err() {
                    break;
                }
            }
        };
        tokio::join!(files::handle_streaming(&message, role, &ctx, tx), forward);
    });
    Some(true)
}

/// A `file.upload.request` on a workerless connection: None when it is not one (or malformed),
/// Some(reply) when claimed; the reply is a refusal or access error, if any.
async fn claim_upload(
    store: &mut files::upload::Uploads,
    text: &str,
    session: &session::SessionState,
) -> Option<Option<serde_json::Value>> {
    let peeked = envelope::peek(text)?;
    let raw = peeked.message.filter(|_| peeked.kind == "session")?;
    let message: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
    if !files::upload::claims(&message) {
        return None;
    }
    if let session::Admission::Denied(reply) = session.admit(raw.get()) {
        return Some(reply);
    }
    Some(store.begin(&message).await)
}

/// Claims a `file_download_token_request`: Rust owns the token store when the
/// native store is on, and redeems the token on `/api/files/download` too.
fn spawn_native_download_token(
    raw: &str,
    native: &mpsc::Sender<NativeOut>,
    ctx: &Arc<files::FilesCtx>,
    role: Option<auth::Role>,
) -> Option<bool> {
    let message: serde_json::Value = serde_json::from_str(raw).ok()?;
    if !downloads::claims(&message) {
        return None;
    }
    let (native, ctx) = (native.clone(), ctx.clone());
    let role = role.unwrap_or(auth::Role::Viewer);
    tokio::spawn(async move {
        let reply =
            tokio::task::spawn_blocking(move || downloads::handle(&message, role, &ctx)).await;
        if let Ok(reply) = reply {
            let _ = native.send(NativeOut::Client(reply.to_string())).await;
        }
    });
    Some(true)
}

/// Claims a `directory_suggestions_request` for the native store. The tree walk
/// is blocking filesystem work, so it runs on the blocking pool.
fn spawn_native_suggestions(
    raw: &str,
    native: &mpsc::Sender<NativeOut>,
    ctx: &Arc<files::FilesCtx>,
    role: Option<auth::Role>,
) -> Option<bool> {
    let message: serde_json::Value = serde_json::from_str(raw).ok()?;
    if !suggestions::claims(&message) {
        return None;
    }
    let (native, ctx) = (native.clone(), ctx.clone());
    let role = role.unwrap_or(auth::Role::Viewer);
    tokio::spawn(async move {
        let reply =
            tokio::task::spawn_blocking(move || suggestions::handle(&message, role, &ctx)).await;
        if let Ok(reply) = reply {
            let _ = native.send(NativeOut::Client(reply.to_string())).await;
        }
    });
    Some(true)
}

/// Terminal I/O and file transfers. Decoded only far enough to log the route;
/// the payload is relayed intact.
async fn handle_binary(
    bytes: Vec<u8>,
    upstream: &mut Link,
    terminals: Option<&mut terminals::Attachments>,
    role: Option<auth::Role>,
) -> bool {
    match frames::decode(&bytes) {
        Some(frames::Frame::Terminal {
            opcode,
            slot,
            payload,
        }) => {
            // Natively-owned slots are served here; everything else falls
            // through to the Node daemon, which still owns the registry.
            if let Some(terminals) = terminals {
                // A viewer reads terminal output but never types into it.
                let writes = matches!(
                    opcode,
                    frames::TerminalOpcode::Input | frames::TerminalOpcode::Resize
                );
                if writes
                    && !matches!(role, Some(r) if r >= auth::Role::Developer)
                    && terminals.owns_slot(slot)
                {
                    tracing::debug!(slot, "dropping terminal input from a viewer");
                    return true;
                }
                let payload = payload.to_vec();
                if terminals.frame(opcode, slot, &payload) {
                    return true;
                }
            }
            tracing::trace!(?opcode, slot, "forwarding terminal frame upstream");
        }
        Some(frame) => tracing::trace!(?frame, "forwarding binary frame upstream"),
        None => {
            tracing::debug!(len = bytes.len(), "dropping undecodable binary frame");
            return true;
        }
    }
    deliver(upstream, proxy::Frame::Binary(bytes)).await
}

async fn recv_upstream(link: &mut Link) -> proxy::Received {
    match link {
        Link::Up(upstream) => upstream.recv().await,
        _ => std::future::pending().await,
    }
}

async fn forward(text: &str, upstream: &mut Link) -> bool {
    deliver(upstream, proxy::Frame::Text(text.to_string())).await
}

/// Returns false when the client connection should close. Losing the upstream
/// mid-connection closes the client too: the alternative is silently swallowing
/// its messages, which looks like a hung UI rather than a dropped connection.
async fn deliver(link: &mut Link, frame: proxy::Frame) -> bool {
    match link {
        Link::Absent => {
            if let proxy::Frame::Text(text) = &frame {
                let ty = serde_json::from_str::<serde_json::Value>(text)
                    .ok()
                    .and_then(|v| {
                        v.pointer("/message/type")
                            .or_else(|| v.get("type"))
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                    });
                // The front's own nudge to Node after a native git mutation: with no worker the
                // native git runtime (`git_runtime::refresh`) has already refreshed that cwd.
                if ty.as_deref() == Some("checkout_refresh_request") {
                    return true;
                }
                tracing::debug!(target: "frogg::workerless", message_type = ?ty, "no worker for message");
            }
            true
        }
        Link::Pending(queued) => {
            if queued.len() >= MAX_PENDING_FRAMES {
                tracing::warn!(
                    "client sent too much while the daemon worker started; disconnecting"
                );
                return false;
            }
            queued.push(frame);
            true
        }
        Link::Up(upstream) => match upstream.send(frame).await {
            proxy::SendOutcome::Delivered => true,
            proxy::SendOutcome::Disconnected => {
                tracing::warn!("upstream daemon closed; disconnecting client so it reconnects");
                false
            }
        },
    }
}

pub(crate) fn now_iso8601() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    // Avoids a chrono dependency; the Node daemon only needs a valid ISO-8601 string.
    let secs = now.as_secs();
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let (hh, mm, ss) = (secs % 86_400 / 3600, secs % 3600 / 60, secs % 60);
    format!(
        "{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{:03}Z",
        now.subsec_millis()
    )
}

/// Howard Hinnant's days-from-civil, inverted.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod connection_tests;
#[cfg(test)]
mod guest_tests;

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn public_assets_are_served_from_the_static_dir() {
        let tmp = crate::dev_daemon::tests::tempdir();
        std::fs::write(tmp.path().join("logo.txt"), "hi").unwrap();
        let get = |p: &str| {
            axum::extract::Request::builder()
                .uri(p)
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let ok = super::serve_static_under(tmp.path(), "/public", get("/public/logo.txt")).await;
        assert_eq!(ok.status(), axum::http::StatusCode::OK);
        let body = http_body_util::BodyExt::collect(ok.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(&body[..], b"hi");
        let missing = super::serve_static_under(tmp.path(), "/public", get("/public/nope")).await;
        assert_eq!(missing.status(), axum::http::StatusCode::NOT_FOUND);
        let escape =
            super::serve_static_under(tmp.path(), "/public", get("/public/../Cargo.toml")).await;
        assert_eq!(escape.status(), axum::http::StatusCode::NOT_FOUND);
    }

    use super::*;
    use tower::ServiceExt;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_system_call_gives_the_kernels_host_name() {
        let kernel = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
        assert_eq!(system_hostname().unwrap(), kernel.trim());
    }

    #[test]
    fn only_a_trusted_proxy_says_a_request_came_over_https() {
        let auth = auth::AuthConfig::default();
        let scheme = |peer: &str, proto: Option<&str>| {
            let mut headers = HeaderMap::new();
            if let Some(proto) = proto {
                headers.insert("x-forwarded-proto", proto.parse().unwrap());
            }
            request_scheme(&auth, peer.parse().unwrap(), &headers)
        };
        assert_eq!(scheme("127.0.0.1:1", Some("https")), "https");
        assert_eq!(scheme("127.0.0.1:1", Some("HTTPS, http")), "https");
        assert_eq!(scheme("127.0.0.1:1", Some("http, https")), "http");
        assert_eq!(scheme("127.0.0.1:1", Some("javascript")), "http");
        assert_eq!(scheme("127.0.0.1:1", None), "http");
        assert_eq!(scheme("203.0.113.9:1", Some("https")), "http");
    }

    #[test]
    fn api_status_body_matches_node() {
        let state = test_state(hostnames::Hostnames::default());
        assert_eq!(
            status_body(&state),
            json!({
                "status": "server_info",
                "serverId": "test",
                "hostname": state.hostname,
                "version": DAEMON_VERSION,
                "listen": "127.0.0.1:0",
            })
        );
    }

    pub(super) fn test_state(hostnames: hostnames::Hostnames) -> Arc<AppState> {
        Arc::new(AppState {
            server_id: "test".into(),
            upstream: watch::channel(None).1,
            expects_upstream: false,
            auth: daemon_config::AuthStore::fixed(
                auth::AuthConfig {
                    trusted_proxies: Default::default(),
                    trust_lan: true,
                    ..Default::default()
                },
                daemon_config::Access {
                    hostnames,
                    ..Default::default()
                },
            ),
            fixed_origins: Vec::new(),
            allow_pairing_hostname: true,
            hostname: "test-host".into(),
            home: None,
            listen: "127.0.0.1:0".into(),
            web_ui_dist: None,
            terminal_registry: None,
            channel_secret: None,
            live: None,
            local_mcp: None,
            native_workspaces: false,
            files: None,
            http_proxy: http_proxy::HttpProxy::new(),
            auth_limiter: auth_rate_limit::AuthFailureLimiter::default(),
            validate_protocol: false,
            agents: None,
            push: None,
            devices: None,
            plugins: None,
            guest: None,
        })
    }

    async fn status_for(host: Option<&str>, hostnames: hostnames::Hostnames) -> StatusCode {
        let mut builder = axum::http::Request::builder().uri("/api/health");
        if let Some(host) = host {
            builder = builder.header("host", host);
        }
        let request = builder.body(axum::body::Body::empty()).unwrap();
        build_router(test_state(hostnames))
            .into_make_service_with_connect_info::<SocketAddr>()
            .oneshot(SocketAddr::from(([127, 0, 0, 1], 40000)))
            .await
            .unwrap()
            .oneshot(request)
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn terminal_activity_is_only_taken_from_this_machine() {
        let post = |peer: &str, forwarded: bool| {
            let mut request = axum::http::Request::post("/api/terminal-activity")
                .header("host", "127.0.0.1:9999");
            if forwarded {
                request = request.header("x-forwarded-for", "203.0.113.9");
            }
            let request = request.body(axum::body::Body::empty()).unwrap();
            let peer: SocketAddr = peer.parse().unwrap();
            async move {
                build_router(test_state(hostnames::Hostnames::default()))
                    .into_make_service_with_connect_info::<SocketAddr>()
                    .oneshot(peer)
                    .await
                    .unwrap()
                    .oneshot(request)
                    .await
                    .unwrap()
                    .status()
            }
        };
        // Let through, and only then found to be no report.
        for local in ["127.0.0.1:4000", "[::1]:4000", "[::ffff:127.0.0.1]:4000"] {
            assert_eq!(post(local, false).await, StatusCode::BAD_REQUEST, "{local}");
        }
        assert_eq!(
            post("192.168.1.20:4000", false).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(post("127.0.0.1:4000", true).await, StatusCode::FORBIDDEN);
    }

    async fn get_page(uri: &str) -> (StatusCode, HeaderMap, String) {
        let request = axum::http::Request::builder()
            .uri(uri)
            .header("host", "127.0.0.1:9999")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = build_router(test_state(hostnames::Hostnames::default()))
            .into_make_service_with_connect_info::<SocketAddr>()
            .oneshot(SocketAddr::from(([127, 0, 0, 1], 40000)))
            .await
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, headers, String::from_utf8(body.to_vec()).unwrap())
    }

    /// `/code/:code` and `/pair?code=` are served by the front itself, with no worker:
    /// another daemon's offer gets the hand-off page; this daemon's own offer is not
    /// live (the worker holds the store), so it renders expired like an unknown code.
    #[tokio::test]
    async fn serves_the_pairing_page_without_a_worker() {
        use base64::Engine;
        let code = |server: &str| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                json!({"v":3,"serverId":server,"hostname":"h","daemonPublicKeyB64":"k",
                    "direct":{"endpoints":["a:1"]},"claim":{"token":"t","expiresAt":"2099-01-01T00:00:00.000Z"}})
                .to_string(),
            )
        };
        for uri in [
            format!("/code/{}", code("other")),
            format!("/pair?code={}", code("other")),
        ] {
            let (status, headers, body) = get_page(&uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(headers["cache-control"], "no-store");
            assert_eq!(headers["content-type"], "text/html; charset=utf-8");
            assert!(body.contains("Pair with") && !body.contains("id=\"pair-here\""));
        }
        for uri in [
            format!("/code/{}", code("test")),
            "/code/x".into(),
            "/pair".into(),
        ] {
            let (status, _, body) = get_page(&uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(body, pair_page::render_expired());
        }
    }

    /// `/api/setup/status` from a front without a worker: the public shape, not a 404.
    #[tokio::test]
    async fn a_workerless_front_answers_setup_status() {
        let (status, _, body) = get_page("/api/setup/status").await;
        assert_eq!(status, StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["claimed"], false);
        assert_eq!(body["pairingRequired"], true);
    }

    /// A workspace service host reaches Node (which owns the route table) with its
    /// Host intact, so Node's service proxy can route it to the dev server.
    #[tokio::test]
    async fn forwards_service_hosts_upstream_with_the_host_kept() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = upstream.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut conn, _) = upstream.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = conn.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let host = head
                .lines()
                .find_map(|l| l.strip_prefix("host: "))
                .unwrap_or("")
                .trim()
                .to_string();
            let body = format!("upstream saw {host}");
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            conn.write_all(reply.as_bytes()).await.unwrap();
        });

        let mut state = Arc::try_unwrap(test_state(hostnames::Hostnames::default()))
            .unwrap_or_else(|_| unreachable!());
        state.upstream = watch::channel(Some(format!("ws://{addr}/ws"))).1;
        let request = axum::http::Request::builder()
            .uri("/some/app/path")
            .header("host", "web--frogg.localhost:6767")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = build_router(Arc::new(state))
            .into_make_service_with_connect_info::<SocketAddr>()
            .oneshot(SocketAddr::from(([127, 0, 0, 1], 40000)))
            .await
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        assert_eq!(&body[..], b"upstream saw web--frogg.localhost:6767");
    }

    /// The rebinding case: an attacker's page resolves evil.com to 127.0.0.1,
    /// so it reaches the daemon, but the browser still sends `Host: evil.com`.
    #[tokio::test]
    async fn rejects_a_rebound_host_on_an_otherwise_unauthenticated_route() {
        assert_eq!(
            status_for(Some("evil.com:9999"), hostnames::Hostnames::default()).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn allows_the_hosts_a_real_client_sends() {
        for host in ["localhost:9999", "127.0.0.1:9999", "192.168.1.10:9999"] {
            assert_eq!(
                status_for(Some(host), hostnames::Hostnames::default()).await,
                StatusCode::OK,
                "{host}"
            );
        }
    }

    #[tokio::test]
    async fn allows_a_configured_host_and_still_rejects_the_rest() {
        let hostnames = hostnames::Hostnames::List(vec![".example.com".into()]);
        assert_eq!(
            status_for(Some("frogg.example.com"), hostnames.clone()).await,
            StatusCode::OK
        );
        assert_eq!(
            status_for(Some("evil.com"), hostnames).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn rejects_a_request_with_no_host_header_at_all() {
        assert_eq!(
            status_for(None, hostnames::Hostnames::default()).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn an_any_allowlist_opts_back_into_the_old_behaviour() {
        assert_eq!(
            status_for(Some("evil.com"), hostnames::Hostnames::Any).await,
            StatusCode::OK
        );
    }

    /// A stand-in Node daemon that answers every request with the Host it was sent.
    async fn get_json(
        app: Router,
        uri: &str,
        auth: Option<&str>,
    ) -> (StatusCode, Option<String>, serde_json::Value) {
        let mut builder = axum::http::Request::builder()
            .uri(uri)
            .header("host", "localhost");
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let mut request = builder.body(axum::body::Body::empty()).unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5555))));
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let cache = response
            .headers()
            .get("cache-control")
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            cache,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    #[tokio::test]
    async fn identity_serves_the_ts_shape() {
        let (status, cache, body) = get_json(
            build_router(test_state(hostnames::Hostnames::default())),
            "/api/identity",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body["product"], "frogg");
        assert_eq!(body["pairingRequired"], true);
        assert_eq!(body["credentialRequired"], true);
        assert!(body["connectedClients"].is_u64());
    }

    #[tokio::test]
    async fn setup_status_is_native_behind_the_flag() {
        let app = || build_router(test_state(hostnames::Hostnames::default()));
        // Flag off: proxied to the worker (a supervised one still starting: 503).
        std::env::remove_var("FROGG_RS_NATIVE_STORE");
        let mut supervised = test_state(hostnames::Hostnames::default());
        Arc::get_mut(&mut supervised).unwrap().expects_upstream = true;
        assert_eq!(
            get_json(build_router(supervised), "/api/setup/status", None)
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        std::env::set_var("FROGG_RS_NATIVE_STORE", "1");
        let (status, cache, body) = get_json(app(), "/api/setup/status", None).await;
        // A bearer that is not an owner credential gets the public shape, natively,
        // as setup-routes.ts gives it (never a 401: the gate page polls this).
        let not_owner = get_json(app(), "/api/setup/status", Some("Bearer x")).await;
        std::env::remove_var("FROGG_RS_NATIVE_STORE");
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache.as_deref(), Some("no-store"));
        assert_eq!(body, json!({"claimed": false, "pairingRequired": true}));
        assert_eq!(not_owner.0, StatusCode::OK);
        assert_eq!(
            not_owner.2,
            json!({"claimed": false, "pairingRequired": true})
        );
    }

    async fn host_echo_upstream() -> (String, watch::Sender<Option<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().fallback(|headers: HeaderMap| async move {
            header(&headers, "host").unwrap_or("").to_string()
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("ws://{addr}/ws");
        let (tx, _) = watch::channel(Some(url.clone()));
        (url, tx)
    }

    async fn via_front(
        host: &str,
        upstream: Option<watch::Receiver<Option<String>>>,
    ) -> (StatusCode, String) {
        let mut state = test_state(hostnames::Hostnames::default());
        if let Some(upstream) = upstream {
            let state = Arc::get_mut(&mut state).unwrap();
            state.upstream = upstream;
            state.expects_upstream = true;
        }
        let request = axum::http::Request::builder()
            .uri("/anything")
            .header("host", host)
            .body(axum::body::Body::empty())
            .unwrap();
        let response = build_router(state)
            .into_make_service_with_connect_info::<SocketAddr>()
            .oneshot(SocketAddr::from(([127, 0, 0, 1], 40000)))
            .await
            .unwrap()
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let body = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn service_hosts_and_unknown_hosts_go_to_node_with_their_host() {
        let (_url, tx) = host_echo_upstream().await;
        for host in ["web--app.localhost:9999", "evil.com"] {
            let (status, body) = via_front(host, Some(tx.subscribe())).await;
            assert_eq!(status, StatusCode::OK, "{host}");
            assert_eq!(body, host, "Node must see the original Host");
        }
    }

    #[tokio::test]
    async fn without_a_node_daemon_unknown_hosts_are_still_refused() {
        let (status, _) = via_front("evil.com", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[test]
    fn close_items_answers_without_hub_or_terminals() {
        let m = json!({ "type": "close_items_request", "requestId": "r",
            "agentIds": ["a"], "terminalIds": ["t"] });
        let v = close_items(&m, None, None).unwrap();
        assert_eq!(v["message"]["type"], "close_items_response");
        assert_eq!(v["message"]["payload"]["agents"], json!([]));
        assert_eq!(
            v["message"]["payload"]["terminals"],
            json!([{ "terminalId": "t", "success": false }])
        );
        assert!(close_items(&json!({ "type": "other", "requestId": "r" }), None, None).is_none());
    }

    #[test]
    fn refusals_close_with_nodes_reasons() {
        assert_eq!(
            auth_close_reason(&auth::Decision::Unclaimed),
            "Pairing required"
        );
        assert_eq!(
            auth_close_reason(&auth::Decision::MissingToken),
            "Password required"
        );
        assert_eq!(
            auth_close_reason(&auth::Decision::InvalidToken),
            "Incorrect password"
        );
    }

    #[test]
    fn converts_epoch_days_to_civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(19_783), (2024, 3, 1)); // leap year boundary
    }
}
