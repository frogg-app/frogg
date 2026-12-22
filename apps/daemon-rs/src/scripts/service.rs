//! The native script owner (`FROGG_RS_NATIVE_WORKSPACES` with native terminals): starts
//! and stops workspace scripts in the Rust terminal registry, allocates service ports,
//! keeps the proxy route table and service health, and projects the scripts payload
//! (`spawnWorkspaceScript`, `workspace-scripts-service.ts`, `script-status-projection.ts`,
//! `script-health-monitor.ts`, `script-route-branch-handler.ts`).
//!
//! Node keeps no script state of its own. Every change is pushed to it at
//! `/internal/front/script-status` (it caches the payload for the workspace descriptors it
//! still builds and broadcasts `script_status_update`), and Node-side callers (its agent
//! MCP tools, branch-change detection) queue operations that [`spawn`] long-polls at
//! `/internal/front/scripts-ops` (`front-workspace-scripts.ts`).

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::config::{self, FroggScripts, ScriptConfig};
use super::health::{self, HealthTracker, Target};
use super::ports::{self, PortAllocation, PortPlans, ServiceDecl};
use super::routes::{self, HostClass, RouteEntry, RouteRegistry, ServiceIdentity};
use super::runtime::{Lifecycle, RuntimeEntry, RuntimeStore, ScriptType};
use crate::http_proxy::FRONT_SECRET_HEADER;
use crate::terminals::{Change, Create, Registry};
use crate::workspaces::registry::NodeLink;

/// `WORKTREE_BOOTSTRAP_TERMINAL_READY_TIMEOUT_MS`.
const READY_TIMEOUT: Duration = Duration::from_millis(1_500);
/// `ScriptHealthMonitor` defaults.
const HEALTH_POLL: Duration = Duration::from_secs(3);
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// Default `daemon.workspaceServices.bindHost` (brand `workspaceServicesBindHost`).
const DEFAULT_BIND_HOST: &str = "127.0.0.1";

/// What the projection and the service env need from the daemon's config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub daemon_port: Option<u16>,
    pub public_base_url: Option<String>,
    pub bind_host: Option<String>,
    pub service_ports: Option<PortAllocation>,
}

impl Settings {
    fn from_node(body: &Value) -> Self {
        let text = |key: &str| {
            body.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let service_ports =
            body.get("servicePorts")
                .filter(|v| v.is_object())
                .map(|v| PortAllocation {
                    port_script: v
                        .get("portScript")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    range: v.get("range").and_then(Value::as_str).map(str::to_string),
                });
        Self {
            daemon_port: body
                .get("daemonPort")
                .and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok()),
            public_base_url: text("publicBaseUrl"),
            bind_host: text("bindHost"),
            service_ports,
        }
    }
}

fn env_bool(value: Option<String>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// A service proxy setting from the env, then `daemon.serviceProxy`; None when it is switched off.
fn proxy_setting(
    persisted: &Value,
    env: &dyn Fn(&str) -> Option<String>,
    variable: &str,
    key: &str,
) -> Option<String> {
    let p = crate::branding::ENV_PREFIX;
    let stored = |key: &str| persisted.pointer(&format!("/daemon/serviceProxy/{key}"));
    let enabled = env_bool(env(&format!("{p}_SERVICE_PROXY_ENABLED")))
        .or_else(|| stored("enabled").and_then(Value::as_bool));
    if enabled == Some(false) {
        return None;
    }
    env(&format!("{p}_SERVICE_PROXY_{variable}"))
        .or_else(|| stored(key).and_then(Value::as_str).map(str::to_string))
}

/// Where the separate service listener is asked to listen (`resolveServiceProxyConfig`).
pub fn separate_listen(
    home: &std::path::Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let persisted = std::fs::read_to_string(home.join("config.json")).ok();
    let persisted = persisted.and_then(|t| serde_json::from_str(&t).ok());
    let listen = proxy_setting(&persisted.unwrap_or(Value::Null), env, "LISTEN", "listen")?;
    Some(listen.trim().to_string()).filter(|l| !l.is_empty())
}

/// Node's `resolveServiceProxyConfig` public base URL: `SERVICE_PROXY_PUBLIC_BASE_URL`, then
/// `daemon.serviceProxy.publicBaseUrl`; `SERVICE_PROXY_ENABLED=false` (or the persisted
/// `enabled: false`) suppresses it. An unparseable URL is dropped (Node refuses to start).
pub fn resolve_public_base_url(
    persisted: &Value,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let raw = proxy_setting(persisted, env, "PUBLIC_BASE_URL", "publicBaseUrl")?;
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let valid_scheme = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    if !valid_scheme || rest.split(['/', '?', '#']).next().unwrap_or("").is_empty() {
        return None;
    }
    Some(raw.trim_end_matches('/').to_string())
}

/// What Node's `/internal/front/scripts-config` answers, from `config.json` and the env.
fn local_scripts_config(
    home: Option<&std::path::Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Value {
    let persisted = home
        .and_then(|h| std::fs::read_to_string(h.join("config.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null);
    json!({
        "publicBaseUrl": resolve_public_base_url(&persisted, env),
        "bindHost": persisted.pointer("/daemon/workspaceServices/bindHost").cloned().unwrap_or(Value::Null),
        "servicePorts": persisted.pointer("/worktrees/servicePorts").cloned().unwrap_or(Value::Null),
    })
}

/// A workspace as the scripts see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub workspace_id: String,
    pub cwd: String,
    pub project_slug: String,
    pub branch: Option<String>,
}

#[derive(Default)]
struct State {
    routes: RouteRegistry,
    runtime: RuntimeStore,
    health: HealthTracker,
}

pub struct Scripts {
    terminals: Arc<Registry>,
    node: Option<NodeLink>,
    /// The front's own port, when Node cannot be asked for the advertised one.
    fallback_port: Option<u16>,
    settings: tokio::sync::OnceCell<Settings>,
    state: Mutex<State>,
    ports: PortPlans,
}

static GLOBAL: OnceLock<Arc<Scripts>> = OnceLock::new();

/// Installs the process script owner (main, when native workspaces and terminals are on).
pub fn install(scripts: Arc<Scripts>) {
    let _ = GLOBAL.set(scripts);
}

/// The process script owner, when scripts are native.
pub fn global() -> Option<Arc<Scripts>> {
    GLOBAL.get().cloned()
}

impl Scripts {
    pub fn new(
        terminals: Arc<Registry>,
        node: Option<NodeLink>,
        fallback_port: Option<u16>,
    ) -> Self {
        Self {
            terminals,
            node,
            fallback_port,
            settings: tokio::sync::OnceCell::new(),
            state: Mutex::new(State::default()),
            ports: PortPlans::default(),
        }
    }

    #[cfg(test)]
    pub fn with_settings(self, settings: Settings) -> Self {
        let _ = self.settings.set(settings);
        self.lock().routes =
            RouteRegistry::new(self.settings.get().unwrap().public_base_url.as_deref());
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The daemon's advertised port, public base URL, bind host and global service ports,
    /// from Node once (`/internal/front/scripts-config`); the front's own port without it.
    pub async fn settings(&self) -> Settings {
        if let Some(settings) = self.settings.get() {
            return settings.clone();
        }
        let fetched = match self.node.as_ref() {
            Some(node) => {
                let url = node.upstream.borrow().clone();
                match url {
                    Some(url) => {
                        node.proxy
                            .get_json(
                                &url,
                                "/internal/front/scripts-config",
                                (FRONT_SECRET_HEADER, &node.secret),
                            )
                            .await
                    }
                    None => None,
                }
            }
            // No Node to ask: resolve what `/internal/front/scripts-config` would answer.
            None => Some(local_scripts_config(
                crate::daemon_config::resolve_home().as_deref(),
                &|key| std::env::var(key).ok(),
            )),
        };
        let Some(body) = fetched else {
            // Node is not reachable yet: answer with what we know and ask again next time.
            return Settings {
                daemon_port: self.fallback_port,
                ..Settings::default()
            };
        };
        let mut settings = Settings::from_node(&body);
        settings.daemon_port = settings.daemon_port.or(self.fallback_port);
        if self.settings.set(settings.clone()).is_ok() {
            let mut state = self.lock();
            if state.routes.routes().next().is_none() {
                state.routes = RouteRegistry::new(settings.public_base_url.as_deref());
            }
        }
        settings
    }

    /// The workspace's cwd, project service slug and current branch.
    pub async fn place(&self, workspace_id: &str) -> Result<Place, String> {
        let not_found = || format!("Workspace not found: {workspace_id}");
        let registry = crate::workspaces::registry::global().ok_or_else(not_found)?;
        let workspace = registry
            .workspaces()
            .into_iter()
            .find(|w| w.workspace_id == workspace_id)
            .ok_or_else(not_found)?;
        let project = registry
            .projects()
            .into_iter()
            .find(|p| p.project_id == workspace.project_id);
        let project_slug = match &project {
            Some(p) => project_service_slug(&p.project_id, &p.root_path),
            None => project_slug(&workspace.cwd),
        };
        let branch = current_branch(&workspace.cwd)
            .await
            .or(workspace.branch.clone());
        Ok(Place {
            workspace_id: workspace.workspace_id,
            cwd: workspace.cwd,
            project_slug,
            branch,
        })
    }

    /// `buildWorkspaceScriptPayloads` for a workspace.
    pub async fn payloads_for(&self, workspace_id: &str) -> Result<Vec<Value>, String> {
        let place = self.place(workspace_id).await?;
        let settings = self.settings().await;
        let cfg = config::read_for_projection(Path::new(&place.cwd));
        Ok(self.payloads(&place, &settings, &cfg))
    }

    fn payloads(&self, place: &Place, settings: &Settings, cfg: &FroggScripts) -> Vec<Value> {
        let state = self.lock();
        build_payloads(&state, place, settings, cfg)
    }

    /// Recomputes the workspace's payload and hands it to Node, which caches it for its
    /// workspace descriptors and broadcasts `script_status_update`.
    pub async fn publish(&self, workspace_id: &str) {
        let Ok(scripts) = self.payloads_for(workspace_id).await else {
            return;
        };
        crate::workspaces::directory::set_scripts(workspace_id, json!(scripts));
        let Some(node) = self.node.as_ref() else {
            // No worker to broadcast it: this front does.
            crate::fanout::send(
                json!({ "type": "session", "message": {
                    "type": "script_status_update",
                    "payload": { "workspaceId": workspace_id, "scripts": scripts },
                } })
                .to_string(),
            );
            return;
        };
        let Some(url) = node.upstream.borrow().clone() else {
            return;
        };
        let _ = node
            .proxy
            .post_json(
                &url,
                "/internal/front/script-status",
                (FRONT_SECRET_HEADER, &node.secret),
                &json!({ "workspaceId": workspace_id, "scripts": scripts }),
            )
            .await;
    }

    /// `spawnWorkspaceScript`: starts `script_name` in a terminal clients can attach to.
    /// Returns the terminal id.
    pub async fn launch(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
    ) -> Result<String, String> {
        let place = self.place(workspace_id).await?;
        let settings = self.settings().await;
        let cfg = config::read(Path::new(&place.cwd))?;
        let config = cfg
            .get(script_name)
            .cloned()
            .ok_or_else(|| format!("Script '{script_name}' is not configured in frogg.json"))?;
        let kind = if config.service {
            ScriptType::Service
        } else {
            ScriptType::Script
        };
        let existing = {
            let state = self.lock();
            if state.runtime.is_running(workspace_id, script_name) {
                return Err(format!("Script '{script_name}' is already running"));
            }
            state.runtime.get(workspace_id, script_name)
        };

        let mut env = Vec::new();
        let mut hostname = None;
        if config.service {
            let service = self
                .register_service(
                    &place,
                    &settings,
                    &cfg,
                    &config,
                    script_name,
                    existing.as_ref(),
                )
                .await?;
            hostname = Some(service.0);
            env = service.1;
        }
        let rollback = |this: &Self| {
            let mut state = this.lock();
            if let Some(host) = &hostname {
                state.routes.remove(host);
            }
            state.runtime.remove(workspace_id, script_name);
        };

        let reusable = existing
            .as_ref()
            .filter(|_| !config.service)
            .map(|e| e.terminal_id.clone())
            .filter(|id| self.terminals.contains(id));
        // Subscribe before the terminal exists, so its exit cannot be missed.
        let changes = self.terminals.changes();
        let terminal_id = match &reusable {
            Some(id) => id.clone(),
            None => {
                let launch = crate::terminals::resolve_launch_for_host(None, &[], None);
                match self.terminals.create_with_env(
                    Create {
                        cwd: &place.cwd,
                        workspace_id,
                        name: Some(script_name),
                        launch: &launch,
                        explicit_command: false,
                        rows: 24,
                        cols: 80,
                    },
                    &env,
                ) {
                    Ok(info) => info.id,
                    Err(err) => {
                        rollback(self);
                        return Err(err.to_string());
                    }
                }
            }
        };
        let Some(session) = self.terminals.session(&terminal_id) else {
            rollback(self);
            return Err(format!(
                "Terminal for script '{script_name}' is no longer available"
            ));
        };
        self.lock().runtime.set(RuntimeEntry {
            workspace_id: workspace_id.to_string(),
            script_name: script_name.to_string(),
            kind,
            lifecycle: Lifecycle::Running,
            terminal_id: terminal_id.clone(),
            exit_code: None,
        });
        self.watch(
            workspace_id,
            script_name,
            &terminal_id,
            config.service,
            changes,
            &session,
        );

        if reusable.is_none() {
            wait_for_output(&session).await;
        }
        let input = if config.service {
            format!("{}\r", config.command)
        } else {
            let launch = crate::terminals::resolve_launch_for_host(None, &[], None);
            let reports = self.terminals.reports_commands(&launch.command);
            typed(&config.command, Shell::of(&launch.command, reports))
        };
        if let Err(err) = session.write_input(input.as_bytes()) {
            self.terminals.kill(&terminal_id);
            rollback(self);
            return Err(err.to_string());
        }
        tracing::info!(script = script_name, ?hostname, terminal = %terminal_id, "started workspace script");
        Ok(terminal_id)
    }

    /// `setupServiceScriptRoute`: the port plan, this service's port and env, and its route.
    async fn register_service(
        &self,
        place: &Place,
        settings: &Settings,
        cfg: &FroggScripts,
        config: &ScriptConfig,
        script_name: &str,
        existing: Option<&RuntimeEntry>,
    ) -> Result<(String, Vec<(String, String)>), String> {
        let decls: Vec<ServiceDecl> = cfg
            .scripts
            .iter()
            .filter(|(_, c)| c.service)
            .map(|(name, c)| ServiceDecl {
                script_name: name.clone(),
                port: c.port,
            })
            .collect();
        let names: Vec<&str> = decls.iter().map(|d| d.script_name.as_str()).collect();
        assert_no_env_collisions(&names)?;
        let allocation = cfg.service_ports.clone().or(settings.service_ports.clone());
        let cwd = Path::new(&place.cwd).to_path_buf();
        let workspace_id = place.workspace_id.clone();
        let branch = place.branch.clone();
        let allocate = |name: String, reserved: HashSet<u16>| {
            let (allocation, cwd, workspace_id, branch) = (
                allocation.clone(),
                cwd.clone(),
                workspace_id.clone(),
                branch.clone(),
            );
            async move {
                ports::allocate(&ports::AllocateRequest {
                    allocation: allocation.as_ref(),
                    cwd: &cwd,
                    script_name: &name,
                    workspace_id: &workspace_id,
                    branch_name: branch.as_deref(),
                    reserved: &reserved,
                })
                .await
            }
        };
        let plan = self
            .ports
            .ensure(&place.workspace_id, &decls, &allocate)
            .await
            .map_err(|e| e.to_string())?;
        let port = if existing.is_some_and(|e| e.lifecycle == Lifecycle::Stopped) {
            self.ports
                .refresh(
                    &place.workspace_id,
                    &ServiceDecl {
                        script_name: script_name.to_string(),
                        port: config.port,
                    },
                    &allocate,
                )
                .await
                .map_err(|e| e.to_string())?
        } else {
            *plan.get(script_name).ok_or_else(|| {
                format!("Service '{script_name}' is missing from the workspace port plan")
            })?
        };
        let mut peers: Vec<(String, u16)> = plan
            .iter()
            .map(|(name, p)| (name.clone(), if name == script_name { port } else { *p }))
            .collect();
        peers.sort();
        let mut env = service_env(place, settings, script_name, port, &peers)?;
        if config.from_package_json {
            // A plain package.json dev script knows PORT, not FROGG_PORT.
            env.push(("PORT".to_string(), port.to_string()));
        }
        let id = ServiceIdentity {
            project_slug: place.project_slug.clone(),
            branch_name: place.branch.clone(),
            script_name: script_name.to_string(),
        };
        let entry = self
            .lock()
            .routes
            .register_service(
                &id,
                &place.workspace_id,
                port,
                settings.public_base_url.as_deref(),
            )
            .map_err(|collision| collision.to_string())?;
        Ok((entry.hostname, env))
    }

    /// Marks the script stopped when its terminal exits (any script) or its command
    /// finishes (plain scripts, OSC 633;D), as the TS lifecycle listeners do.
    fn watch(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
        terminal_id: &str,
        service: bool,
        mut changes: tokio::sync::broadcast::Receiver<Change>,
        session: &Arc<crate::pty::PtySession>,
    ) {
        let this = Arc::downgrade(self);
        let (workspace_id, script_name, terminal_id) = (
            workspace_id.to_string(),
            script_name.to_string(),
            terminal_id.to_string(),
        );
        let (started, output) = session.subscribe_at();
        let mut output = (!service).then_some(output);
        let session = session.clone();
        tokio::spawn(async move {
            let mut tail: Vec<u8> = Vec::new();
            // Bytes read since some were missed.
            let mut since_lag = usize::MAX;
            loop {
                let finished = tokio::select! {
                    change = changes.recv() => match change {
                        Ok(Change::Exited { id }) if id == terminal_id => {
                            Some((session.exit_status().map(|c| c as i32), true))
                        }
                        Ok(_) => None,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let gone = this.upgrade().is_some_and(|s| !s.terminals.contains(&terminal_id));
                            gone.then(|| (session.exit_status().map(|c| c as i32), true))
                        }
                        Err(_) => return,
                    },
                    chunk = async {
                        match output.as_mut() {
                            Some(rx) => rx.recv().await,
                            None => std::future::pending().await,
                        }
                    } => match chunk {
                        // The mark may be in what was missed, which the screen has read: ask it,
                        // and go on from the same place.
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            tail.clear();
                            let (at, rx) = session.subscribe_at();
                            output = Some(rx);
                            since_lag = 0;
                            finished_on_screen(&session, started, at).await.map(|code| (code, false))
                        }
                        Ok((seq, bytes)) => {
                            tail.extend_from_slice(&bytes);
                            let mut found = command_finished(&tail);
                            // The mark may also have been cut in two there.
                            if found.is_none() && since_lag < 64 {
                                found = finished_on_screen(&session, started, seq).await;
                            }
                            since_lag = since_lag.saturating_add(bytes.len());
                            let keep = tail.len().saturating_sub(64);
                            tail.drain(..keep);
                            found.map(|code| (code, false))
                        }
                        Err(_) => {
                            output = None;
                            None
                        }
                    },
                };
                let Some((exit_code, terminal_exited)) = finished else {
                    continue;
                };
                let Some(this) = this.upgrade() else {
                    return;
                };
                if this.mark_stopped(
                    &workspace_id,
                    &script_name,
                    &terminal_id,
                    exit_code,
                    terminal_exited,
                ) {
                    this.publish(&workspace_id).await;
                }
                return;
            }
        });
    }

    /// `stopRuntimeIfCurrent`. False when the script already moved on.
    fn mark_stopped(
        &self,
        workspace_id: &str,
        script_name: &str,
        terminal_id: &str,
        exit_code: Option<i32>,
        remove_route: bool,
    ) -> bool {
        let mut state = self.lock();
        let Some(current) = state.runtime.get(workspace_id, script_name) else {
            return false;
        };
        if current.terminal_id != terminal_id || current.lifecycle != Lifecycle::Running {
            return false;
        }
        if remove_route && current.kind == ScriptType::Service {
            state.routes.remove_service(workspace_id, script_name);
        }
        state.runtime.set(RuntimeEntry {
            lifecycle: Lifecycle::Stopped,
            exit_code,
            ..current
        });
        true
    }

    /// `workspace.script.start`: launch, then the script's payload.
    pub async fn start(
        self: &Arc<Self>,
        workspace_id: &str,
        script_name: &str,
    ) -> Result<Value, String> {
        self.launch(workspace_id, script_name).await?;
        let script = self.script_payload(workspace_id, script_name).await?;
        self.publish(workspace_id).await;
        Ok(script)
    }

    /// `workspace.script.stop`: kills the script's terminal.
    pub async fn stop(&self, workspace_id: &str, script_name: &str) -> Result<Value, String> {
        self.place(workspace_id).await?;
        let runtime = self
            .lock()
            .runtime
            .get(workspace_id, script_name)
            .filter(|r| r.lifecycle == Lifecycle::Running)
            .ok_or_else(|| format!("Script '{script_name}' is not running"))?;
        let session = self
            .terminals
            .session(&runtime.terminal_id)
            .ok_or_else(|| format!("Terminal for script '{script_name}' is no longer available"))?;
        self.terminals.kill(&runtime.terminal_id);
        let deadline = Instant::now() + Duration::from_secs(2);
        while session.exit_status().is_none() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let exit_code = session.exit_status().map(|c| c as i32);
        self.mark_stopped(
            workspace_id,
            script_name,
            &runtime.terminal_id,
            exit_code,
            true,
        );
        let script = self.script_payload(workspace_id, script_name).await?;
        self.publish(workspace_id).await;
        Ok(script)
    }

    /// Stops every running script of a workspace (archive, worktree teardown).
    pub async fn stop_workspace(&self, workspace_id: &str) {
        let running: Vec<RuntimeEntry> = self
            .lock()
            .runtime
            .list_for_workspace(workspace_id)
            .into_iter()
            .filter(|r| r.lifecycle == Lifecycle::Running)
            .collect();
        for entry in running {
            self.terminals.kill(&entry.terminal_id);
            self.mark_stopped(
                workspace_id,
                &entry.script_name,
                &entry.terminal_id,
                None,
                true,
            );
        }
        {
            let mut state = self.lock();
            state.routes.remove_workspace(workspace_id);
            state.runtime.remove_for_workspace(workspace_id);
        }
        self.ports.release(workspace_id).await;
    }

    async fn script_payload(&self, workspace_id: &str, script_name: &str) -> Result<Value, String> {
        self.payloads_for(workspace_id)
            .await?
            .into_iter()
            .find(|p| p["scriptName"] == script_name)
            .ok_or_else(|| format!("Script '{script_name}' did not produce a status record"))
    }

    /// `replaceWorkspaceBranchRoutes`: a renamed branch moves the workspace's routes.
    pub async fn branch_changed(&self, workspace_id: &str, new_branch: Option<&str>) {
        let changed = {
            let mut state = self.lock();
            replace_branch_routes(&mut state.routes, workspace_id, new_branch)
        };
        if changed {
            tracing::info!(
                workspace_id,
                ?new_branch,
                "updated service proxy routes for branch rename"
            );
            self.publish(workspace_id).await;
        }
    }

    /// Moves a workspace's routes to the branch its folder is on now.
    pub async fn follow_branch(&self, workspace_id: &str, cwd: &str) {
        let routed = |r: &RouteEntry| r.workspace_id == workspace_id;
        if !self.lock().routes.routes().any(routed) {
            return;
        }
        let branch = current_branch(cwd).await;
        // No branch must be a detached HEAD, not a read that failed.
        if branch.is_none() && !crate::workspaces::git::is_detached(cwd).await {
            return;
        }
        self.branch_changed(workspace_id, branch.as_deref()).await;
    }

    /// `classifyHost` for the front's request router.
    pub fn classify(&self, host: Option<&str>) -> HostClass {
        self.lock().routes.classify(host)
    }

    /// One `ScriptHealthMonitor` poll: probe due routes, publish workspaces whose health changed.
    async fn poll_health(&self) {
        let targets: Vec<Target> = self
            .lock()
            .routes
            .routes()
            .map(|r| Target {
                hostname: r.hostname.clone(),
                workspace_id: r.workspace_id.clone(),
                port: r.port,
            })
            .collect();
        let due = self.lock().health.due(&targets, Instant::now());
        let mut results = Vec::new();
        for target in due {
            let healthy = health::probe(target.port, HEALTH_PROBE_TIMEOUT).await;
            results.push((target.hostname, healthy));
        }
        let changed = self.lock().health.apply(&targets, &results);
        for workspace_id in changed {
            self.publish(&workspace_id).await;
        }
    }

    /// One Node-queued operation (`front-workspace-scripts.ts`).
    pub async fn run_op(self: &Arc<Self>, op: &Value) -> Result<Value, String> {
        let text = |key: &str| {
            op.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let (workspace_id, script_name) = (text("workspaceId"), text("scriptName"));
        match op.get("op").and_then(Value::as_str) {
            Some("list") => Ok(json!({ "scripts": self.payloads_for(&workspace_id).await? })),
            Some("start") => {
                let script = self.start(&workspace_id, &script_name).await?;
                let terminal_id = script["terminalId"].clone();
                Ok(json!({ "script": script, "terminalId": terminal_id }))
            }
            Some("stop") => Ok(json!({ "script": self.stop(&workspace_id, &script_name).await? })),
            Some("branch") => {
                let branch = op.get("newBranch").and_then(Value::as_str);
                self.branch_changed(&workspace_id, branch).await;
                Ok(json!({}))
            }
            Some("stop-workspace") => {
                self.stop_workspace(&workspace_id).await;
                Ok(json!({}))
            }
            _ => Err("Unknown workspace script operation".into()),
        }
    }
}

/// Starts the health poller and, behind Node, the operation queue poller.
pub fn spawn(scripts: Arc<Scripts>) {
    let health = Arc::downgrade(&scripts);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEALTH_POLL).await;
            let Some(scripts) = health.upgrade() else {
                return;
            };
            scripts.poll_health().await;
        }
    });
    if scripts.node.is_none() {
        return;
    }
    tokio::spawn(async move {
        let mut after: i64 = 0;
        let mut worker: Option<String> = None;
        loop {
            let Some(node) = scripts.node.as_ref() else {
                return;
            };
            let Some(url) = node.upstream.borrow().clone() else {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            };
            if worker.as_deref() != Some(url.as_str()) {
                after = 0;
                worker = Some(url.clone());
            }
            let header = (FRONT_SECRET_HEADER, node.secret.as_str());
            let path = format!("/internal/front/scripts-ops?after={after}&wait=5000");
            let Some(body) = node.proxy.get_json(&url, &path, header).await else {
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            };
            for op in body
                .get("ops")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let Some(seq) = op.get("seq").and_then(Value::as_i64) else {
                    continue;
                };
                after = after.max(seq);
                let scripts = scripts.clone();
                let url = url.clone();
                tokio::spawn(async move {
                    let outcome = scripts.run_op(&op).await;
                    let Some(node) = scripts.node.as_ref() else {
                        return;
                    };
                    let body = match outcome {
                        Ok(result) => json!({ "seq": seq, "result": result, "error": null }),
                        Err(error) => json!({ "seq": seq, "result": null, "error": error }),
                    };
                    let _ = node
                        .proxy
                        .post_json(
                            &url,
                            "/internal/front/scripts-ops-ack",
                            (FRONT_SECRET_HEADER, &node.secret),
                            &body,
                        )
                        .await;
                });
            }
        }
    });
}

/// The shell a plain script is typed into.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shell {
    /// Reports how each command ended by itself: zsh with the shell integration.
    Reports,
    Posix,
    Fish,
    PowerShell,
    Cmd,
}

impl Shell {
    fn of(command: &str, reports: bool) -> Self {
        let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
        let name = name.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            _ if reports => Self::Reports,
            "fish" => Self::Fish,
            "pwsh" | "powershell" => Self::PowerShell,
            "cmd" => Self::Cmd,
            _ => Self::Posix,
        }
    }
}

/// What to type so that `command` runs and its exit status is reported the way Node's shell
/// integration does (OSC 633;D;<code>), so the script is marked stopped when it ends. The
/// command may end in `&` or a comment, and what follows it must not be there for it to read
/// as input, so the shell gets both at once with the command kept apart.
fn typed(command: &str, shell: Shell) -> String {
    match shell {
        Shell::Reports => format!("{command}\r"),
        Shell::Posix => format!(
            "eval '{}'; printf '\\033]633;D;%s\\007' \"$?\"\r",
            command.replace('\'', r"'\''")
        ),
        Shell::Fish => format!(
            "eval '{}'; printf '\\033]633;D;%s\\007' \"$status\"\r",
            command.replace('\\', r"\\").replace('\'', r"\'")
        ),
        Shell::PowerShell => format!(
            "$LASTEXITCODE = 0; Invoke-Expression '{}'; $frogg = if ($?) {{ $LASTEXITCODE }} \
             elseif ($LASTEXITCODE) {{ $LASTEXITCODE }} else {{ 1 }}; \
             [Console]::Write([char]27 + ']633;D;' + $frogg + [char]7)\r",
            command.replace('\'', "''")
        ),
        // A group reads on to its closing line. cmd.exe cannot write an escape itself.
        Shell::Cmd => format!(
            "ver>nul&({command}\r)&call powershell -NoProfile -Command \"& {{ \
             [Console]::Write([char]27 + ']633;D;' + $args[0] + [char]7) }}\" %^errorlevel%\r"
        ),
    }
}

/// `parseCommandFinishedOsc` over raw output: the exit code of the last `ESC ] 633;D[;n] BEL`.
fn command_finished(bytes: &[u8]) -> Option<Option<i32>> {
    const START: &[u8] = b"\x1b]633;D";
    let at = bytes.windows(START.len()).rposition(|w| w == START)?;
    let rest = &bytes[at + START.len()..];
    let end = rest.iter().position(|b| *b == 0x07)?;
    match rest[..end].strip_prefix(b";") {
        None if end == 0 => Some(None),
        Some(code) if !code.is_empty() => exit_code(code),
        _ => None,
    }
}

/// [`command_finished`] for what the terminal printed after chunk `started`, up to `at` or later.
async fn finished_on_screen(
    session: &crate::pty::PtySession,
    started: u64,
    at: u64,
) -> Option<Option<i32>> {
    let mark = |s: &mut crate::pty::Screen| {
        let (seq, code) = s.finished.as_ref()?;
        (*seq > started).then(|| exit_code(code))?
    };
    session.screen_at(at, mark).await.0
}

/// The exit code a finished mark carries, if any. None: this is no such mark.
fn exit_code(text: &[u8]) -> Option<Option<i32>> {
    if text.is_empty() {
        return Some(None);
    }
    std::str::from_utf8(text).ok()?.parse().ok().map(Some)
}

/// `waitForTerminalBootstrapReadiness`: the shell printed something, or the timeout.
async fn wait_for_output(session: &Arc<crate::pty::PtySession>) {
    if !session.visible_text().trim().is_empty() {
        return;
    }
    let mut output = session.subscribe_at().1;
    let _ = tokio::time::timeout(READY_TIMEOUT, output.recv()).await;
}

/// `normalizeServiceEnvName`.
pub fn env_name(script_name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in script_name.to_uppercase().chars() {
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            if gap && !out.is_empty() {
                out.push('_');
            }
            gap = false;
            out.push(c);
        } else {
            gap = true;
        }
    }
    out
}

/// `assertNoServiceEnvNameCollisions`.
fn assert_no_env_collisions(names: &[&str]) -> Result<(), String> {
    let mut by_env: Vec<(String, Vec<&str>)> = Vec::new();
    for name in names {
        let env = env_name(name);
        match by_env.iter_mut().find(|(e, _)| *e == env) {
            Some((_, list)) => list.push(name),
            None => by_env.push((env, vec![name])),
        }
    }
    let collisions: Vec<String> = by_env
        .into_iter()
        .filter(|(_, names)| names.len() > 1)
        .map(|(env, names)| format!("Service env name collision for {env}: {}", names.join(", ")))
        .collect();
    if collisions.is_empty() {
        Ok(())
    } else {
        Err(collisions.join("; "))
    }
}

/// `buildWorkspaceServiceEnv`.
fn service_env(
    place: &Place,
    settings: &Settings,
    script_name: &str,
    port: u16,
    peers: &[(String, u16)],
) -> Result<Vec<(String, String)>, String> {
    let names: Vec<&str> = peers.iter().map(|(n, _)| n.as_str()).collect();
    assert_no_env_collisions(&names)?;
    let url = |name: &str| {
        routes::project_urls(
            &ServiceIdentity {
                project_slug: place.project_slug.clone(),
                branch_name: place.branch.clone(),
                script_name: name.to_string(),
            },
            settings.daemon_port,
            settings.public_base_url.as_deref(),
        )
        .proxy_url
    };
    let mut env = vec![
        (
            "HOST".to_string(),
            settings
                .bind_host
                .clone()
                .unwrap_or_else(|| DEFAULT_BIND_HOST.to_string()),
        ),
        ("FROGG_PORT".to_string(), port.to_string()),
    ];
    if let Some(url) = url(script_name) {
        env.push(("FROGG_URL".to_string(), url));
    }
    for (name, peer_port) in peers {
        let key = env_name(name);
        env.push((format!("FROGG_SERVICE_{key}_PORT"), peer_port.to_string()));
        if let Some(url) = url(name) {
            env.push((format!("FROGG_SERVICE_{key}_URL"), url));
        }
    }
    Ok(env)
}

/// `replaceWorkspaceBranchRoutes` over the route table. True when a hostname changed.
fn replace_branch_routes(
    routes: &mut RouteRegistry,
    workspace_id: &str,
    branch: Option<&str>,
) -> bool {
    let current: Vec<RouteEntry> = routes
        .routes()
        .filter(|r| r.workspace_id == workspace_id)
        .cloned()
        .collect();
    let updated: Vec<RouteEntry> = current
        .iter()
        .map(|r| {
            let id = ServiceIdentity {
                project_slug: r.project_slug.clone(),
                branch_name: branch.map(str::to_string),
                script_name: r.script_name.clone(),
            };
            RouteEntry {
                hostname: routes::local_hostname(&id),
                public_hostname: r
                    .public_base_url
                    .as_deref()
                    .and_then(|b| routes::public_hostname(&id, b)),
                ..r.clone()
            }
        })
        .collect();
    if current == updated {
        return false;
    }
    for route in &current {
        routes.remove(&route.hostname);
    }
    for (index, route) in updated.into_iter().enumerate() {
        if let Err(collision) = routes.register(route) {
            tracing::warn!(%collision, "branch rename route collides; keeping the old route");
            let _ = routes.register(current[index].clone());
        }
    }
    true
}

/// `slugify` (protocol branch-slug.ts).
pub fn slugify(input: &str) -> String {
    const MAX: usize = 50;
    let mut slug = String::new();
    for c in input.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.len() <= MAX {
        return slug;
    }
    let truncated = &slug[..MAX];
    match truncated.rfind('-') {
        Some(i) if i > MAX / 2 => truncated[..i].to_string(),
        _ => truncated.trim_end_matches('-').to_string(),
    }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// `deriveProjectSlug(cwd)` without a remote.
pub fn project_slug(cwd: &str) -> String {
    let slug = slugify(basename(cwd));
    if slug.is_empty() {
        "untitled".into()
    } else {
        slug
    }
}

/// `deriveProjectServiceSlug`.
pub fn project_service_slug(project_id: &str, root_path: &str) -> String {
    let digest = Sha256::digest(project_id.as_bytes());
    let hex: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!("{}-{hex}", project_slug(root_path))
}

async fn current_branch(cwd: &str) -> Option<String> {
    let args = ["symbolic-ref", "--quiet", "--short", "HEAD"];
    let out = crate::workspaces::git_guard::command_async(Path::new(cwd), &args, false)
        .await
        .ok()?
        .output()
        .await
        .ok()?;
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !branch.is_empty()).then_some(branch)
}

/// `localeCompare(.., { numeric: true, sensitivity: "base" })`, close enough for script names.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut n = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        n.push(c);
                        it.next();
                    }
                    n.trim_start_matches('0').to_string()
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let ord = m.len().cmp(&n.len()).then_with(|| m.cmp(&n));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                let (ca, da) = (c.is_alphanumeric(), d.is_alphanumeric());
                // Punctuation sorts before letters and digits, as ICU does.
                let ord = match (ca, da) {
                    (false, true) => std::cmp::Ordering::Less,
                    (true, false) => std::cmp::Ordering::Greater,
                    _ => c.cmp(&d),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// `buildWorkspaceScriptPayloads`.
fn build_payloads(
    state: &State,
    place: &Place,
    settings: &Settings,
    cfg: &FroggScripts,
) -> Vec<Value> {
    let runtime = state.runtime.list_for_workspace(&place.workspace_id);
    let entry_of = |name: &str| runtime.iter().find(|e| e.script_name == name);
    let identity = |name: &str| ServiceIdentity {
        project_slug: place.project_slug.clone(),
        branch_name: place.branch.clone(),
        script_name: name.to_string(),
    };
    let lifecycle = |e: Option<&RuntimeEntry>| match e.map(|e| e.lifecycle) {
        Some(Lifecycle::Running) => "running",
        _ => "stopped",
    };
    // `projectWorkspaceServiceState`: the registered route, else the projected names.
    let service_state = |name: &str| -> (String, Option<u16>, routes::UrlProjection) {
        match state.routes.for_service(&place.workspace_id, name) {
            Some(route) => (
                route.hostname.clone(),
                Some(route.port),
                registered_urls(route, settings),
            ),
            None => {
                let id = identity(name);
                (
                    routes::local_hostname(&id),
                    None,
                    routes::project_urls(
                        &id,
                        settings.daemon_port,
                        settings.public_base_url.as_deref(),
                    ),
                )
            }
        }
    };
    let health_of = |hostname: &str| state.health.health(hostname).and_then(|h| h.wire());
    let mut out: Vec<(String, Value)> = Vec::new();
    for (name, config) in &cfg.scripts {
        let entry = entry_of(name);
        let common = |mut v: Value| {
            v["lifecycle"] = json!(lifecycle(entry));
            v["exitCode"] = json!(entry.and_then(|e| e.exit_code));
            v["terminalId"] = json!(entry.map(|e| e.terminal_id.clone()));
            v
        };
        if !config.service {
            out.push((
                name.clone(),
                common(json!({
                    "scriptName": name, "type": "script", "hostname": name,
                    "port": null, "proxyUrl": null, "lifecycle": null, "health": null,
                })),
            ));
            continue;
        }
        let (hostname, port, urls) = service_state(name);
        let health = health_of(&hostname);
        out.push((
            name.clone(),
            common(json!({
                "scriptName": name, "type": "service", "hostname": hostname,
                "port": port.or(config.port),
                "localProxyUrl": urls.local_proxy_url, "publicProxyUrl": urls.public_proxy_url,
                "proxyUrl": urls.proxy_url, "lifecycle": null, "health": health,
            })),
        ));
    }
    for entry in &runtime {
        if cfg.get(&entry.script_name).is_some() || entry.lifecycle != Lifecycle::Running {
            continue;
        }
        let name = &entry.script_name;
        let payload = if entry.kind == ScriptType::Service {
            let (hostname, port, urls) = service_state(name);
            let health = port.and_then(|_| health_of(&hostname));
            json!({
                "scriptName": name, "type": "service", "hostname": hostname, "port": port,
                "localProxyUrl": urls.local_proxy_url, "publicProxyUrl": urls.public_proxy_url,
                "proxyUrl": urls.proxy_url, "lifecycle": "running", "health": health,
                "exitCode": entry.exit_code, "terminalId": entry.terminal_id,
            })
        } else {
            json!({
                "scriptName": name, "type": "script", "hostname": name, "port": null,
                "proxyUrl": null, "lifecycle": "running", "health": null,
                "exitCode": entry.exit_code, "terminalId": entry.terminal_id,
            })
        };
        out.push((name.clone(), payload));
    }
    out.sort_by(|(a, _), (b, _)| natural_cmp(a, b));
    out.into_iter().map(|(_, v)| v).collect()
}

/// `projectRegisteredServiceProxyUrls`.
fn registered_urls(route: &RouteEntry, settings: &Settings) -> routes::UrlProjection {
    let local = settings
        .daemon_port
        .map(|p| format!("http://{}:{p}", route.hostname));
    let public = match (&route.public_hostname, &route.public_base_url) {
        (Some(host), Some(base)) => routes::public_url(host, base),
        _ => None,
    };
    routes::UrlProjection {
        proxy_url: public.clone().or_else(|| local.clone()),
        local_proxy_url: local,
        public_proxy_url: public,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn standalone_scripts_config_reads_service_proxy_env_like_node() {
        use super::{local_scripts_config, resolve_public_base_url};
        let none = |_: &str| None;
        let persisted = serde_json::json!({"daemon": {"serviceProxy": {"publicBaseUrl": "https://cfg.example/"}}});
        assert_eq!(
            resolve_public_base_url(&persisted, &none).as_deref(),
            Some("https://cfg.example")
        );
        let env = |k: &str| {
            (k == "FROGG_SERVICE_PROXY_PUBLIC_BASE_URL").then(|| "https://env.example/".to_string())
        };
        assert_eq!(
            resolve_public_base_url(&persisted, &env).as_deref(),
            Some("https://env.example")
        );
        let off = |k: &str| (k == "FROGG_SERVICE_PROXY_ENABLED").then(|| "false".to_string());
        assert_eq!(resolve_public_base_url(&persisted, &off), None);
        let bad =
            |k: &str| (k == "FROGG_SERVICE_PROXY_PUBLIC_BASE_URL").then(|| "not a url".to_string());
        assert_eq!(
            resolve_public_base_url(&serde_json::Value::Null, &bad),
            None
        );
        let body = local_scripts_config(None, &env);
        assert_eq!(body["publicBaseUrl"], "https://env.example");
    }

    use super::*;

    fn place() -> Place {
        Place {
            workspace_id: "w1".into(),
            cwd: "/repo".into(),
            project_slug: "app-1234abcd".into(),
            branch: Some("feature/x".into()),
        }
    }

    fn settings() -> Settings {
        Settings {
            daemon_port: Some(6767),
            ..Settings::default()
        }
    }

    fn cfg(json: &str) -> FroggScripts {
        let dir = std::env::temp_dir().join(format!("frogg-svc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("frogg.json"), json).unwrap();
        config::read(&dir).unwrap()
    }

    #[test]
    fn env_names_and_collisions() {
        assert_eq!(env_name("web-app"), "WEB_APP");
        assert_eq!(env_name("--api.v2--"), "API_V2");
        assert!(assert_no_env_collisions(&["web-app", "web_app"])
            .unwrap_err()
            .contains("Service env name collision for WEB_APP: web-app, web_app"));
    }

    #[test]
    fn slugs_match_ts() {
        assert_eq!(slugify("My Repo!!"), "my-repo");
        assert_eq!(project_slug("/x/"), "x");
        assert_eq!(project_slug("/"), "untitled");
        // createHash("sha256").update("p1").digest("hex").slice(0, 8)
        let hex: String = Sha256::digest(b"p1")
            .iter()
            .take(4)
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(project_service_slug("p1", "/src/App"), format!("app-{hex}"));
    }

    #[test]
    fn finished_marker_round_trips() {
        assert_eq!(command_finished(b"out\x1b]633;D;3\x07$ "), Some(Some(3)));
        assert_eq!(command_finished(b"\x1b]633;D\x07"), Some(None));
        assert_eq!(command_finished(b"\x1b]633;D;x\x07"), None);
        assert_eq!(command_finished(b"\x1b]633;D;1"), None);
    }

    #[test]
    fn scripts_are_typed_for_their_shell() {
        assert_eq!(Shell::of("/bin/zsh", true), Shell::Reports);
        assert_eq!(Shell::of("/bin/zsh", false), Shell::Posix);
        assert_eq!(Shell::of("/usr/bin/fish", false), Shell::Fish);
        assert_eq!(Shell::of(r"C:\Windows\System32\cmd.exe", false), Shell::Cmd);
        assert_eq!(Shell::of(r"C:\pwsh.EXE", false), Shell::PowerShell);
        assert_eq!(typed("a &", Shell::Reports), "a &\r");
        assert!(typed("a 'b' &", Shell::Posix).starts_with(r"eval 'a '\''b'\'' &'; printf"));
        assert!(typed(r"a '\n'", Shell::Fish).starts_with(r"eval 'a \'\\n\''; printf"));
        assert!(typed("a 'b' # c", Shell::PowerShell).contains("Invoke-Expression 'a ''b'' # c';"));
        assert!(typed("a &", Shell::Cmd).starts_with("ver>nul&(a &\r)&call powershell"));
    }

    #[test]
    fn projects_stopped_and_running_scripts() {
        let cfg = cfg(
            r#"{"scripts":{"web":{"type":"service","command":"x","port":4100},"lint":{"command":"y"}}}"#,
        );
        let mut state = State::default();
        let p = place();
        let stopped = build_payloads(&state, &p, &settings(), &cfg);
        assert_eq!(stopped.len(), 2);
        assert_eq!(stopped[0]["scriptName"], "lint");
        assert_eq!(stopped[0]["type"], "script");
        assert_eq!(stopped[0]["lifecycle"], "stopped");
        assert_eq!(
            stopped[1]["hostname"],
            "web--feature-x--app-1234abcd.localhost"
        );
        assert_eq!(stopped[1]["port"], 4100);
        assert_eq!(
            stopped[1]["proxyUrl"],
            "http://web--feature-x--app-1234abcd.localhost:6767"
        );
        assert_eq!(stopped[1]["health"], Value::Null);

        let id = ServiceIdentity {
            project_slug: p.project_slug.clone(),
            branch_name: p.branch.clone(),
            script_name: "web".into(),
        };
        state
            .routes
            .register_service(&id, "w1", 5005, None)
            .unwrap();
        state.runtime.set(RuntimeEntry {
            workspace_id: "w1".into(),
            script_name: "web".into(),
            kind: ScriptType::Service,
            lifecycle: Lifecycle::Running,
            terminal_id: "t1".into(),
            exit_code: None,
        });
        state.runtime.set(RuntimeEntry {
            workspace_id: "w1".into(),
            script_name: "gone".into(),
            kind: ScriptType::Script,
            lifecycle: Lifecycle::Running,
            terminal_id: "t2".into(),
            exit_code: None,
        });
        let running = build_payloads(&state, &p, &settings(), &cfg);
        let names: Vec<_> = running
            .iter()
            .map(|v| v["scriptName"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["gone", "lint", "web"]);
        assert_eq!(running[2]["port"], 5005);
        assert_eq!(running[2]["lifecycle"], "running");
        assert_eq!(running[2]["terminalId"], "t1");
    }

    #[test]
    fn branch_rename_moves_routes() {
        let mut routes = RouteRegistry::new(None);
        let id = ServiceIdentity {
            project_slug: "app".into(),
            branch_name: Some("a".into()),
            script_name: "web".into(),
        };
        routes.register_service(&id, "w1", 5000, None).unwrap();
        assert!(!replace_branch_routes(&mut routes, "w1", Some("a")));
        assert!(replace_branch_routes(&mut routes, "w1", Some("b")));
        assert_eq!(
            routes.classify(Some("web--b--app.localhost:1")),
            HostClass::Registered {
                hostname: "web--b--app.localhost".into(),
                port: 5000
            }
        );
        assert_eq!(
            routes.classify(Some("web--a--app.localhost")),
            HostClass::KnownServiceMiss
        );
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["b10", "B2", "a", "_x"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["_x", "a", "B2", "b10"]);
    }

    /// Regression (TRM-11): the separate listener serves workspace services and nothing else.
    #[tokio::test]
    async fn the_separate_listener_serves_only_services() {
        let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = service.local_addr().unwrap().port();
        let said = |headers: axum::http::HeaderMap| async move {
            headers["x-forwarded-proto"].to_str().unwrap().to_string()
        };
        let app = axum::Router::new().fallback(said);
        tokio::spawn(async move { axum::serve(service, app).await.unwrap() });
        let cfg = cfg(&format!(
            r#"{{"scripts":{{"web":{{"type":"service","command":"x","port":{port}}}}}}}"#
        ));
        let web = cfg.get("web").unwrap().clone();
        let scripts =
            Arc::new(Scripts::new(Registry::new(None), None, None).with_settings(settings()));
        let (host, _) = scripts
            .register_service(&place(), &settings(), &cfg, &web, "web", None)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = crate::scripts::proxy::separate_app(scripts)
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let get = |host: String, path: &'static str| async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut s = tokio::net::TcpStream::connect(address).await.unwrap();
            let request = format!(
                "GET {path} HTTP/1.1\r\nHost: {host}\r\nX-Forwarded-Proto: https\r\n\
                 Connection: close\r\n\r\n"
            );
            s.write_all(request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            s.read_to_string(&mut reply).await.unwrap();
            reply
        };
        let reply = get(host.clone(), "/x").await;
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        assert!(reply.contains("https"), "{reply}");
        for other in ["localhost", "127.0.0.1", "gone--app.localhost"] {
            for path in ["/", "/ws", "/api/health", "/api/status"] {
                let reply = get(other.into(), path).await;
                assert!(reply.starts_with("HTTP/1.1 404"), "{other}{path}: {reply}");
            }
        }
    }

    #[test]
    fn the_separate_listener_follows_the_settings() {
        let home = std::env::temp_dir().join(format!("frogg-listen-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let none = |_: &str| None;
        assert_eq!(separate_listen(&home, &none), None);
        let config = r#"{"daemon":{"serviceProxy":{"listen":"127.0.0.1:8090"}}}"#;
        std::fs::write(home.join("config.json"), config).unwrap();
        assert_eq!(
            separate_listen(&home, &none).as_deref(),
            Some("127.0.0.1:8090")
        );
        let env = |k: &str| (k == "FROGG_SERVICE_PROXY_LISTEN").then(|| "8091".to_string());
        assert_eq!(separate_listen(&home, &env).as_deref(), Some("8091"));
        let off = |k: &str| (k == "FROGG_SERVICE_PROXY_ENABLED").then(|| "false".to_string());
        assert_eq!(separate_listen(&home, &off), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Regression (TRM-12): an archived workspace gives its ports back.
    #[tokio::test]
    async fn archiving_a_workspace_releases_its_service_ports() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let cfg = cfg(&format!(
            r#"{{"worktree":{{"servicePorts":{{"range":"{port}-{port}"}}}},"scripts":{{"web":{{"type":"service","command":"x"}}}}}}"#
        ));
        let web = cfg.get("web").unwrap().clone();
        let scripts = Scripts::new(Registry::new(None), None, Some(6767)).with_settings(settings());
        let cwd = std::env::temp_dir().to_string_lossy().to_string();
        let register = |id: &str| {
            let place = Place {
                workspace_id: id.into(),
                cwd: cwd.clone(),
                project_slug: id.into(),
                branch: None,
            };
            let (scripts, cfg, web) = (&scripts, &cfg, &web);
            async move {
                scripts
                    .register_service(&place, &settings(), cfg, web, "web", None)
                    .await
            }
        };
        register("a").await.unwrap();
        assert!(register("b").await.is_err());
        let terminals = scripts.terminals.clone();
        crate::workspaces::archive::end_processes(Some(&scripts), Some(&terminals), "a").await;
        register("b").await.unwrap();
        assert_eq!(
            scripts.classify(Some("web--a.localhost")),
            HostClass::KnownServiceMiss
        );
    }

    #[tokio::test]
    async fn launches_and_stops_scripts_in_native_terminals() {
        let dir = std::env::temp_dir().join(format!("frogg-launch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("frogg.json"),
            r#"{"scripts":{"once":{"command":"echo hi"},"web":{"type":"service","command":"sleep 30"}}}"#,
        )
        .unwrap();
        let cwd = dir.to_string_lossy().to_string();
        let scripts =
            Arc::new(Scripts::new(Registry::new(None), None, Some(6767)).with_settings(settings()));
        let p = Place {
            workspace_id: "w1".into(),
            cwd: cwd.clone(),
            project_slug: "app".into(),
            branch: None,
        };
        // Drive launch's internals directly (place() needs the registry file).
        let cfg = config::read(&dir).unwrap();
        let web = cfg.get("web").unwrap().clone();
        let (hostname, env) = scripts
            .register_service(&p, &settings(), &cfg, &web, "web", None)
            .await
            .unwrap();
        assert_eq!(hostname, "web--app.localhost");
        assert!(env.iter().any(|(k, _)| k == "FROGG_SERVICE_WEB_PORT"));
        assert!(matches!(
            scripts.classify(Some("web--app.localhost:6767")),
            HostClass::Registered { .. }
        ));

        // Regression (TRM-13): the address follows the branch, but not a failed read.
        let routed =
            |host: &str| matches!(scripts.classify(Some(host)), HostClass::Registered { .. });
        scripts.follow_branch("w1", &cwd).await;
        assert!(routed("web--app.localhost"));
        let git = |args: &[&str]| crate::workspaces::testutil::sh(&dir, args);
        git(&["init", "-q", "-b", "feature/x"]);
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "x"]);
        scripts.follow_branch("w1", &cwd).await;
        assert!(routed("web--feature-x--app.localhost"));
        assert!(!routed("web--app.localhost"));
        git(&["branch", "-m", "y"]);
        scripts.follow_branch("w1", &cwd).await;
        assert!(routed("web--y--app.localhost"));
        git(&["checkout", "-q", "--detach"]);
        scripts.follow_branch("w1", &cwd).await;
        assert!(routed("web--app.localhost"));

        let launch = crate::terminals::resolve_launch_for_host(Some("/bin/sh"), &[], None);
        let info = scripts
            .terminals
            .create_with_env(
                Create {
                    cwd: &cwd,
                    workspace_id: "w1",
                    name: Some("once"),
                    launch: &launch,
                    explicit_command: false,
                    rows: 24,
                    cols: 80,
                },
                &[],
            )
            .unwrap();
        let session = scripts.terminals.session(&info.id).unwrap();
        const FLOOD: &str = "seq 400000; (exit 5)";
        // Regression (TRM-14): a trailing `&` or comment still reports the end.
        for (command, code) in [
            ("exit_with() { return $1; }; exit_with 4", 4),
            ("sleep 0.1 &", 0),
            ("echo 'hi' # note", 0),
            ("false # it's", 1),
            // Regression (TRM-15): so does one that prints more than the watcher keeps up with.
            (FLOOD, 5),
        ] {
            scripts.lock().runtime.set(RuntimeEntry {
                workspace_id: "w1".into(),
                script_name: "once".into(),
                kind: ScriptType::Script,
                lifecycle: Lifecycle::Running,
                terminal_id: info.id.clone(),
                exit_code: None,
            });
            let changes = scripts.terminals.changes();
            scripts.watch("w1", "once", &info.id, false, changes, &session);
            let input = typed(command, Shell::of("/bin/sh", false));
            session.write_input(input.as_bytes()).unwrap();
            if command == FLOOD {
                // The watcher runs on this thread, so it misses all of this.
                let (_, mut seen) = session.subscribe_at();
                let missed = Instant::now() + Duration::from_secs(20);
                while seen.len() <= crate::pty::OUTPUT_BACKLOG && Instant::now() < missed {
                    std::thread::sleep(Duration::from_millis(20));
                }
                use tokio::sync::broadcast::error::TryRecvError;
                assert!(matches!(seen.try_recv(), Err(TryRecvError::Lagged(_))));
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let entry = scripts.lock().runtime.get("w1", "once").unwrap();
                if entry.lifecycle == Lifecycle::Stopped {
                    assert_eq!(entry.exit_code, Some(code), "{command}");
                    break;
                }
                assert!(Instant::now() < deadline, "never finished: {command}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        // The shell stays for a rerun.
        assert!(scripts.terminals.contains(&info.id));
        scripts.terminals.kill(&info.id);
    }
}
