//! The life of each sandbox: made, started, watched, stopped and removed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::accounts::{self, Cli, Secret, Source, Upstream};
use super::container::{self, Spec};
use super::egress::Egress;
use super::gateway::{self, Gateway};
use super::models::{canonical, claude_alias, takes_effort, Api, Effort};
use super::policy::Rules;
use super::records::{private_dir, Grant, Login, Record, Records};
use super::spend::Ledger;
use super::tunnel::Tunnel;
use super::{clone, disk, sock};
use crate::agents::provider::ProviderSpec;

const MAX_SANDBOXES: usize = 8;
const PASSWORD_MIN: usize = 8;
const PASSWORD_MAX: usize = 256;
const START_LIMIT: Duration = Duration::from_secs(90);
/// What a sandbox may keep on the host's disk, its copy of the project included. Nothing without
/// root can stop a write, so this is looked at while it runs (`disk.rs`).
const DISK_LIMIT: u64 = 20 << 30;
const FILES_LIMIT: u64 = 1_000_000;
/// Visitors' connections to one page.
const PAGE_CONNECTIONS: usize = 64;
/// The gateway's address inside, where `socat` passes it to the socket.
const GATEWAY_INSIDE: &str = "http://127.0.0.1:8787";

static GLOBAL: OnceLock<Arc<Guests>> = OnceLock::new();

pub fn global() -> Option<Arc<Guests>> {
    GLOBAL.get().cloned()
}

pub fn init(enabled: bool, home: &Path) {
    let settings = Settings {
        enabled,
        home: home.to_path_buf(),
        user_home: PathBuf::from(crate::agents::user_home()),
        image: crate::branding::env_value("SANDBOX_IMAGE")
            .unwrap_or_else(|| format!("frogg-sandbox:{}", env!("CARGO_PKG_VERSION"))),
        cloudflared: "cloudflared".into(),
    };
    match Guests::open(settings) {
        Ok(guests) => {
            let guests = Arc::new(guests);
            let _ = GLOBAL.set(guests.clone());
            tokio::spawn(guests.resume());
        }
        Err(error) => tracing::error!(%error, "sandboxes are off"),
    }
}

pub struct Settings {
    pub enabled: bool,
    pub home: PathBuf,
    /// Where the owner's CLIs keep their sign-ins.
    pub user_home: PathBuf,
    pub image: String,
    pub cloudflared: String,
}

#[derive(Clone, Default)]
enum State {
    Starting,
    Running {
        url: String,
    },
    #[default]
    Stopped,
    Error(String),
}

/// One sandbox while the daemon runs. The lock is held through every change of it.
#[derive(Default)]
struct Slot {
    state: Mutex<State>,
    running: tokio::sync::Mutex<Option<Running>>,
    /// One for as long as the daemon runs: a request that outlives a restart of the sandbox is
    /// still counted where the next ones look.
    ledger: OnceLock<Arc<Ledger>>,
}

impl Slot {
    fn set(&self, state: State) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
    }
    fn get(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// What stops with a sandbox. Dropping it ends the servers and the tunnel.
struct Running {
    _servers: JoinSet<()>,
    tunnel: Option<Tunnel>,
    /// Tells this start from a later one.
    start: uuid::Uuid,
}

pub struct Guests {
    settings: Settings,
    records: Arc<Records>,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    creating: tokio::sync::Mutex<()>,
}

type Res<T> = Result<T, String>;

impl Guests {
    pub fn open(settings: Settings) -> Res<Self> {
        let records = Arc::new(Records::open(&settings.home)?);
        Ok(Self {
            settings,
            records,
            slots: Mutex::default(),
            creating: Default::default(),
        })
    }

    fn slot(&self, id: &str) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.entry(id.to_string()).or_default().clone()
    }

    /// Clears what an earlier daemon left running, then starts what should run. A sandbox from
    /// before has no gateway any more, so it is made again.
    async fn resume(self: Arc<Self>) {
        for record in self.records.all() {
            Tunnel::end_leftover(&self.records.dir(&record.id));
            if let Err(error) = container::remove(&name(&record.id)).await {
                tracing::warn!(id = %record.id, %error, "could not clear a sandbox");
            }
            if self.settings.enabled && record.wanted {
                self.start_in_background(record.id);
            }
        }
    }

    pub async fn shutdown(&self) {
        let slots: Vec<_> = {
            let slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            slots
                .iter()
                .map(|(id, s)| (id.clone(), s.clone()))
                .collect()
        };
        let stops = slots.iter().map(|(id, slot)| async move {
            // One that is only starting is cleared by the next daemon.
            if let Ok(mut running) = slot.running.try_lock() {
                if running.take().is_some() {
                    let _ = container::remove(&name(id)).await;
                }
            }
        });
        let all = futures_util::future::join_all(stops);
        let _ = tokio::time::timeout(Duration::from_secs(10), all).await;
    }

    pub async fn handle(self: Arc<Self>, message: &Value, device: Option<&str>) -> Res<Value> {
        if !self.settings.enabled {
            return Err("Guest access is not part of this app".into());
        }
        let id = || {
            let id = message["id"].as_str().or(message["guestId"].as_str());
            id.filter(|id| self.records.get(id).is_some())
                .map(str::to_string)
                .ok_or_else(|| "This sandbox does not exist".to_string())
        };
        let id = match message["type"].as_str().unwrap_or("") {
            "guests.list.request" => {
                let all: Vec<Value> = self.records.all().iter().map(|r| self.wire(r)).collect();
                return Ok(json!({ "guests": all }));
            }
            "guests.create.request" => self.create(message, device).await?,
            "guests.start.request" => {
                let id = id()?;
                self.records.update(&id, |r| r.wanted = true)?;
                if !matches!(
                    self.slot(&id).get(),
                    State::Starting | State::Running { .. }
                ) {
                    self.start_in_background(id.clone());
                }
                id
            }
            "guests.stop.request" => {
                let id = id()?;
                self.records.update(&id, |r| r.wanted = false)?;
                self.stop(&id).await?;
                id
            }
            "guests.set_password.request" => {
                let id = id()?;
                let hash = password_hash(&message["password"])?;
                self.records.update(&id, |r| r.password_hash = hash)?;
                self.audit(device, "guest.set_password", &id);
                // The new hash is read at the next start, which also signs every device out. That is
                // done by files inside the sandbox, so it does not hold against someone who
                // changed those: only another sandbox does.
                if self.records.get(&id).is_some_and(|r| r.wanted) {
                    self.slot(&id).set(State::Starting);
                    self.start_in_background(id.clone());
                }
                id
            }
            "guests.remove.request" => {
                let id = id()?;
                self.remove(&id, device).await?;
                return Ok(json!({ "id": id }));
            }
            _ => return Err("Unknown request".into()),
        };
        let record = self.records.get(&id).ok_or("This sandbox does not exist")?;
        Ok(json!({ "guest": self.wire(&record) }))
    }

    fn wire(&self, record: &Record) -> Value {
        let mut out = record.to_wire();
        out["state"] = json!(match self.slot(&record.id).get() {
            State::Starting => "starting",
            State::Stopped => "stopped",
            State::Running { url } => {
                out["url"] = json!(url);
                "running"
            }
            State::Error(error) => {
                out["error"] = json!(error);
                "error"
            }
        });
        out
    }

    fn audit(&self, device: Option<&str>, action: &str, id: &str) {
        let Some(store) = crate::identity::IdentityStore::shared(&self.settings.home) else {
            return;
        };
        let record = self.records.get(id);
        let user = device.and_then(|d| store.device(d)).and_then(|d| d.user_id);
        let detail = record.as_ref().map(|r| {
            let grants: Vec<Value> = r
                .grants
                .iter()
                .map(|g| json!({ "provider": g.provider, "account": g.account }))
                .collect();
            json!({ "username": r.username, "project": r.project_name, "grants": grants,
                "tunnel": r.tunnel })
        });
        store.append_audit(
            user.as_deref(),
            device,
            action,
            Some(id),
            detail.unwrap_or(Value::Null),
        );
    }

    // ----- create -----

    async fn create(self: &Arc<Self>, message: &Value, device: Option<&str>) -> Res<String> {
        // One at a time, so two requests cannot both take the last place or the same name.
        let _one = self.creating.lock().await;
        let username = username(&message["username"])?;
        let taken = |r: &Record| r.username.eq_ignore_ascii_case(&username);
        let all = self.records.all();
        if all.iter().any(taken) {
            return Err(format!("There is already a sandbox for \"{username}\""));
        }
        if all.len() >= MAX_SANDBOXES {
            return Err(format!("This host already has {MAX_SANDBOXES} sandboxes"));
        }
        let hash = password_hash(&message["password"])?;
        let limit = match &message["spendLimitUsd"] {
            Value::Null => None,
            v => Some(
                v.as_f64()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .ok_or("The spending limit must be more than zero")?,
            ),
        };
        let tunnel = message["tunnel"] == true;
        let project = self.project(message["projectPath"].as_str().unwrap_or(""))?;
        let (grants, files) = self.grants(&message["grants"], limit)?;
        let clis = self.clis(&grants)?;
        user_ids()?;
        disk::room(&self.settings.home)?;
        container::ready(&self.settings.image, &clis).await?;

        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let dir = self.records.dir(&id);
        private_dir(self.records.root())?;
        let made = async {
            private_dir(&dir)?;
            clone::clone(&project.path, &dir.join("project"), &username).await?;
            copy_sign_ins(&files, &dir.join("state"))?;
            self.records.add(Record {
                id: id.clone(),
                username,
                password_hash: hash,
                project_inside: format!("/workspace/{}", folder(&project.name)),
                project_name: project.name.clone(),
                grants,
                spend_limit_usd: limit,
                spent_usd: 0.0,
                held_usd: 0.0,
                tunnel,
                created_at: crate::now_iso8601(),
                wanted: true,
                port: None,
            })
        };
        if let Err(error) = made.await {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
        self.audit(device, "guest.create", &id);
        self.slot(&id).set(State::Starting);
        self.start_in_background(id.clone());
        Ok(id)
    }

    /// The registered project at `path`: a request cannot copy any other folder.
    fn project(&self, path: &str) -> Res<Project> {
        let wanted = std::fs::canonicalize(path).ok();
        crate::store::registry::load_projects(
            &crate::store::Layout::new(&self.settings.home).projects_file(),
        )
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .find(|p| wanted.is_some() && std::fs::canonicalize(&p.root_path).ok() == wanted)
        .map(|p| Project {
            path: PathBuf::from(p.root_path),
            name: p.custom_name.unwrap_or(p.display_name),
        })
        .ok_or_else(|| "This folder is not one of this host's projects".into())
    }

    fn grants(
        &self,
        value: &Value,
        limit: Option<f64>,
    ) -> Res<(Vec<Grant>, Vec<accounts::CredentialFile>)> {
        let mut grants: Vec<Grant> = Vec::new();
        let mut files = Vec::new();
        for grant in value.as_array().into_iter().flatten() {
            let text = |k: &str| grant[k].as_str().unwrap_or("").trim().to_string();
            let provider = text("provider");
            if grants.iter().any(|g| g.provider == provider) {
                return Err(format!("\"{provider}\" is chosen twice"));
            }
            let spec = self.provider(&provider)?;
            let models: Vec<String> = grant["models"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str())
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty())
                .collect();
            if models.is_empty() {
                return Err(format!("Choose at least one model for \"{provider}\""));
            }
            let max_effort = Some(text("maxEffort")).filter(|e| !e.is_empty());
            let level = max_effort.as_deref().map(Effort::limit);
            if level == Some(None) {
                return Err("The highest effort is not a level this host knows".into());
            }
            // Every model of it runs at a level, "low" the lowest.
            if spec.extends == "acp" && !level.flatten().is_some_and(|l| l >= Effort::Low) {
                return Err(format!(
                    "Choose a highest effort for \"{provider}\", low or more"
                ));
            }
            let account = text("account");
            let source = self.resolve(&spec, &account)?;
            let login = match &source {
                Source::Guest => Login::Guest,
                Source::SignIn(found) => {
                    files.extend(found.iter().cloned());
                    Login::Copied
                }
                Source::Gateway(upstream) => {
                    for model in &models {
                        let model = api_model(&spec, model);
                        if max_effort.is_none() && takes_effort(upstream.api, &model) == Some(true)
                        {
                            return Err(format!("Choose the highest effort for \"{model}\""));
                        }
                    }
                    if limit.is_some() {
                        priced(&spec, &models, upstream)?;
                    }
                    Login::Gateway
                }
            };
            grants.push(Grant {
                provider,
                account,
                models,
                max_effort,
                login,
            });
        }
        if grants.is_empty() {
            return Err("Choose at least one provider".into());
        }
        Ok((grants, files))
    }

    fn provider(&self, id: &str) -> Res<ProviderSpec> {
        crate::agents::providers::specs(&self.settings.home)
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("The provider \"{id}\" is not set up on this host"))
    }

    fn resolve(&self, spec: &ProviderSpec, account: &str) -> Res<Source> {
        accounts::resolve(&self.settings.home, &self.settings.user_home, spec, account)
    }

    fn clis(&self, grants: &[Grant]) -> Res<Vec<&'static str>> {
        grants
            .iter()
            .map(|g| Ok(Cli::of(&self.provider(&g.provider)?)?.name()))
            .collect()
    }

    // ----- start, stop, remove -----

    fn start_in_background(self: &Arc<Self>, id: String) {
        let me = self.clone();
        tokio::spawn(async move { me.start(&id).await });
    }

    /// Starts a sandbox, or starts it again.
    async fn start(self: &Arc<Self>, id: &str) {
        let slot = self.slot(id);
        let mut running = slot.running.lock().await;
        let Some(record) = self.records.get(id).filter(|r| r.wanted) else {
            return;
        };
        slot.set(State::Starting);
        *running = None;
        match self.run(&record).await {
            Ok((now, url)) => {
                self.watch(id.to_string(), now.start);
                *running = Some(now);
                slot.set(State::Running { url });
            }
            Err(error) => {
                tracing::warn!(%id, %error, "a sandbox did not start");
                let _ = container::remove(&name(id)).await;
                slot.set(State::Error(error));
            }
        }
    }

    async fn stop(&self, id: &str) -> Res<()> {
        let slot = self.slot(id);
        let mut running = slot.running.lock().await;
        *running = None;
        container::remove(&name(id)).await?;
        slot.set(State::Stopped);
        Ok(())
    }

    /// Deletes everything: the project's copy, the chats and the copied sign-ins.
    async fn remove(&self, id: &str, device: Option<&str>) -> Res<()> {
        self.records.update(id, |r| r.wanted = false)?;
        self.stop(id).await?;
        let dir = self.records.dir(id);
        delete(&dir).await?;
        self.audit(device, "guest.remove", id);
        self.records.remove(id)?;
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.remove(id);
        Ok(())
    }

    async fn run(&self, record: &Record) -> Res<(Running, String)> {
        let dir = self.records.dir(&record.id);
        disk::room(&dir)?;
        let folder = |name: &str| -> Res<PathBuf> {
            let path = dir.join(name);
            private_dir(&path)?;
            Ok(path)
        };
        let (config, out, page) = (folder("config")?, folder("out")?, folder("page")?);
        let state = folder("state")?;
        let _ = std::fs::remove_file(page.join("page.sock"));

        let token = Secret::new(random_token());
        let mut grants = HashMap::new();
        let mut hosts = Vec::new();
        let mut written = Vec::new();
        for grant in &record.grants {
            let spec = self.provider(&grant.provider)?;
            let cli = Cli::of(&spec)?;
            let mut entry = json!({ "provider": grant.provider, "models": grant.models });
            if let Some(max) = &grant.max_effort {
                entry["maxEffort"] = json!(max);
            }
            if spec.id != spec.extends && spec.id != "antigravity" {
                entry["extends"] = json!(spec.extends);
                entry["label"] = json!(spec.label.clone().unwrap_or_else(|| spec.id.clone()));
                if cli == Cli::Antigravity {
                    entry["command"] = json!(["agy", "acp"]);
                }
            }
            match grant.login {
                Login::Guest => entry["login"] = json!("guest"),
                Login::Copied => entry["login"] = json!("copied"),
                Login::Gateway => {
                    let Source::Gateway(upstream) = self.resolve(&spec, &grant.account)? else {
                        return Err(format!(
                            "The account for \"{}\" is not an API key any more",
                            grant.provider
                        ));
                    };
                    if matches!(cli, Cli::Claude | Cli::Antigravity) {
                        entry["models"] = json!(gateway_names(&spec, grant));
                    }
                    entry["gatewayUrl"] = json!(format!("{GATEWAY_INSIDE}/p/{}", grant.provider));
                    entry["gatewayToken"] = json!(token.expose());
                    entry["api"] = json!(match upstream.api {
                        Api::Anthropic => "anthropic-messages",
                        Api::Responses => "openai-responses",
                        Api::Chat => "openai-chat",
                        Api::Gemini => "gemini",
                    });
                    // Again: the account, or this version's prices, can have changed.
                    if record.spend_limit_usd.is_some() {
                        priced(&spec, &grant.models, &upstream)?;
                    }
                    let mut rules = rules(&spec, grant, &upstream)?;
                    rules.limited = record.spend_limit_usd.is_some();
                    grants.insert(grant.provider.clone(), gateway::Grant { rules, upstream });
                }
            }
            if grant.login != Login::Gateway {
                hosts.extend_from_slice(cli.sign_in_hosts());
            }
            written.push(entry);
        }
        let file = json!({ "username": record.username, "passwordHash": record.password_hash,
            "projectPath": record.project_inside, "grants": written });
        crate::store::atomic::write_private_atomic(
            &config.join("guest.json"),
            file.to_string().as_bytes(),
        )
        .map_err(|e| format!("The sandbox's settings could not be written: {e}"))?;

        let mut servers = JoinSet::new();
        let socket = |name: &str| {
            sock::listen(&out.join(name)).map_err(|e| format!("The sandbox's way out failed: {e}"))
        };
        let egress = Arc::new(Egress::new(hosts));
        servers.spawn(egress.serve(socket("egress.sock")?));
        if !grants.is_empty() {
            let slot = self.slot(&record.id);
            let ledger = slot.ledger.get_or_init(|| Arc::new(self.ledger(record)));
            let gateway = Arc::new(Gateway::new(grants, token, ledger.clone()));
            servers.spawn(gateway.serve(socket("gateway.sock")?));
        }

        let spec = Spec {
            name: name(&record.id),
            id: record.id.clone(),
            image: self.settings.image.clone(),
            user: user_ids()?,
            project: dir.join("project"),
            project_inside: record.project_inside.clone(),
            state,
            config,
            out,
            page: page.clone(),
            tunnel: record.tunnel,
        };
        spec.start().await?;
        let page = page.join("page.sock");
        self.wait_for_page(&spec.name, &page).await?;

        let listener = self.page_listener(record).await?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        servers.spawn(serve_page(listener, page));
        let tunnel = match record.tunnel {
            true => Some(Tunnel::open(&self.settings.cloudflared, port, &dir).await?),
            false => None,
        };
        let url = match &tunnel {
            Some(tunnel) => tunnel.url.clone(),
            None => page_url(&record.id, port),
        };
        let running = Running {
            _servers: servers,
            tunnel,
            start: uuid::Uuid::new_v4(),
        };
        Ok((running, url))
    }

    /// Only this machine reaches it: with a tunnel cloudflared is the way in, and without one a plain
    /// address on the network would send the password in the clear.
    async fn page_listener(&self, record: &Record) -> Res<TcpListener> {
        let host = std::net::Ipv4Addr::LOCALHOST;
        // A tunnel left by a daemon that crashed must lead nowhere, so its port is never reused.
        if let Some(port) = record.port.filter(|_| !record.tunnel) {
            if let Ok(listener) = TcpListener::bind((host, port)).await {
                return Ok(listener);
            }
        }
        let listener = TcpListener::bind((host, 0))
            .await
            .map_err(|e| format!("The sandbox's page has no port: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        self.records.update(&record.id, |r| r.port = Some(port))?;
        Ok(listener)
    }

    fn ledger(&self, record: &Record) -> Ledger {
        let (records, id) = (self.records.clone(), record.id.clone());
        let changed = move |spent, held| {
            let saved = records.update(&id, |r| (r.spent_usd, r.held_usd) = (spent, held));
            if let Err(error) = saved {
                tracing::error!(%error, "what a sandbox spent could not be saved");
            }
        };
        Ledger::new(record.spend_limit_usd, record.spent_usd, Box::new(changed))
    }

    async fn wait_for_page(&self, name: &str, page: &Path) -> Res<()> {
        let deadline = tokio::time::Instant::now() + START_LIMIT;
        loop {
            if healthy(page).await {
                return Ok(());
            }
            if let Some(why) = container::stopped(name).await {
                return Err(why);
            }
            if tokio::time::Instant::now() > deadline {
                return Err("The sandbox did not answer in time".into());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    /// Notices a sandbox that stopped by itself, lost its tunnel or fills the disk.
    fn watch(self: &Arc<Self>, id: String, start: uuid::Uuid) {
        let me = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut container_due = Instant::now();
            let mut walk_due = Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(me) = me.upgrade() else { return };
                let slot = me.slot(&id);
                let dir = me.records.dir(&id);
                let mut why = disk::room(&dir).err();
                if why.is_none() && Instant::now() >= container_due {
                    why = container::stopped(&name(&id)).await;
                    container_due = Instant::now() + Duration::from_secs(10);
                }
                if why.is_none() && Instant::now() >= walk_due {
                    let began = Instant::now();
                    let walk = move || disk::within(&dir, DISK_LIMIT, FILES_LIMIT);
                    let walk = tokio::task::spawn_blocking(walk).await;
                    why = walk.unwrap_or(Ok(())).err();
                    // A large folder takes a while to go through: no more than a tenth of the time.
                    let pause = (began.elapsed() * 10).max(Duration::from_secs(15));
                    walk_due = Instant::now() + pause;
                }
                let mut running = slot.running.lock().await;
                let Some(now) = running.as_mut().filter(|r| r.start == start) else {
                    return;
                };
                if why.is_none() && now.tunnel.as_mut().is_some_and(Tunnel::ended) {
                    why = Some("The tunnel closed".into());
                }
                if let Some(why) = why {
                    *running = None;
                    let _ = container::remove(&name(&id)).await;
                    slot.set(State::Error(why));
                    return;
                }
            }
        });
    }
}

struct Project {
    path: PathBuf,
    name: String,
}

fn name(id: &str) -> String {
    format!("frogg-sandbox-{id}")
}

fn username(value: &Value) -> Res<String> {
    let name = value.as_str().unwrap_or("").trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let starts = name.starts_with(|c: char| c.is_ascii_alphanumeric());
    if !starts || name.len() > 32 || !name.chars().all(plain) {
        return Err("A username is 1 to 32 letters, digits, dots, dashes or underscores".into());
    }
    Ok(name.to_string())
}

fn password_hash(value: &Value) -> Res<String> {
    let password = value.as_str().unwrap_or("");
    let length = password.chars().count();
    if !(PASSWORD_MIN..=PASSWORD_MAX).contains(&length) {
        return Err(format!(
            "The password must have at least {PASSWORD_MIN} characters"
        ));
    }
    Ok(tokio::task::block_in_place(|| {
        crate::device_rpc::hash_password(password)
    }))
}

/// A folder name for the project inside.
fn folder(name: &str) -> String {
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            c
        } else {
            '-'
        }
    };
    let name: String = name.chars().map(plain).take(60).collect();
    let name = name.trim_matches(['.', '-']);
    if name.is_empty() { "project" } else { name }.to_string()
}

/// Whom the container runs as: the daemon's own user, who owns the files. Never root.
fn user_ids() -> Res<(u32, u32)> {
    // SAFETY: these calls cannot fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    if uid == 0 || gid == 0 {
        return Err("A daemon that runs as root cannot have sandboxes. Run it as a user.".into());
    }
    Ok((uid, gid))
}

fn random_token() -> String {
    use base64::Engine;
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).expect("OS randomness");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The API's name for a model a provider lists.
fn api_model(spec: &ProviderSpec, model: &str) -> String {
    let model = match spec.extends.as_str() {
        "claude" => claude_alias(model),
        // `vendor/model`
        "opencode" | "pi" => model.split_once('/').map_or(model, |(_, m)| m),
        // `gemini-4-neon-high`
        "acp" => ["-xhigh", "-high", "-medium", "-low"]
            .iter()
            .find_map(|level| model.strip_suffix(level))
            .unwrap_or(model),
        _ => model,
    };
    match model {
        "gemini-3.1-pro" => "gemini-3.1-pro-preview".into(),
        model => canonical(model),
    }
}

/// Models named as the gateway knows them, for a CLI that has names of its own. Antigravity's
/// plain names start at level "high", so with less than "medium" allowed each name carries "low";
/// its requests then use the plain name.
fn gateway_names(spec: &ProviderSpec, grant: &Grant) -> Vec<String> {
    let max = grant.max_effort.as_deref().and_then(Effort::limit);
    let low = spec.extends == "acp" && max.is_some_and(|max| max < Effort::Medium);
    let mut names: Vec<String> = Vec::new();
    for model in &grant.models {
        let name = api_model(spec, model) + if low { "-low" } else { "" };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

fn rules(spec: &ProviderSpec, grant: &Grant, upstream: &Upstream) -> Res<Rules> {
    let max = match grant.max_effort.as_deref() {
        Some(max) => Some(Effort::limit(max).ok_or("The highest effort is not known")?),
        None => None,
    };
    Ok(Rules {
        api: upstream.api,
        models: grant.models.iter().map(|m| api_model(spec, m)).collect(),
        // Anthropic has nothing below "low".
        max_effort: match upstream.api {
            Api::Anthropic => max.map(|max| max.max(Effort::Low)),
            _ => max,
        },
        official: upstream.official(),
        local: upstream.kind == accounts::AuthKind::Local,
        limited: false,
    })
}

/// Copies sign-ins into the sandbox's home, before anything has run in it.
fn copy_sign_ins(files: &[accounts::CredentialFile], state: &Path) -> Res<()> {
    private_dir(state)?;
    for file in files {
        // Never the path or the reason: both can describe the sign-in.
        let failed = || "The account's sign-in could not be copied".to_string();
        let mut bytes = std::fs::read(&file.from).map_err(|_| failed())?;
        if file.to.ends_with(".claude/.credentials.json") {
            // The same file holds the tokens of the owner's MCP servers.
            let all: Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
            bytes = json!({ "claudeAiOauth": all["claudeAiOauth"] })
                .to_string()
                .into_bytes();
        }
        if file.to.ends_with(".codex/auth.json") {
            // Codex keeps an API key beside the sign-in. That one is for the gateway only.
            let mut all: Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
            all["OPENAI_API_KEY"] = Value::Null;
            bytes = all.to_string().into_bytes();
        }
        let to = state.join(&file.to);
        if let Some(parent) = to.parent() {
            private_dir(parent)?;
        }
        crate::store::atomic::write_private_atomic(&to, &bytes).map_err(|_| failed())?;
    }
    Ok(())
}

/// Refuses a model whose price is not known: no limit could hold.
fn priced(spec: &ProviderSpec, models: &[String], upstream: &Upstream) -> Res<()> {
    let known = |m: &String| gateway::price_of(upstream, &api_model(spec, m)).is_some();
    match models.iter().find(|m| !upstream.no_cost && !known(m)) {
        Some(model) => Err(format!(
            "The price of \"{model}\" on this account is not known, so a spending limit cannot hold. Remove the limit or the model."
        )),
        None => Ok(()),
    }
}

/// A name of its own per sandbox, though all lead to this machine: browsers keep cookies by name
/// and not by port, so on `localhost` every other app here would get this one's.
fn page_url(id: &str, port: u16) -> String {
    format!("http://{id}.localhost:{port}")
}

async fn serve_page(listener: TcpListener, page: PathBuf) {
    let slots = sock::Slots::new(PAGE_CONNECTIONS);
    loop {
        let Ok((mut visitor, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Some(slot) = slots.take().await else {
            continue;
        };
        let page = page.clone();
        tokio::spawn(async move {
            let _slot = slot;
            // One that says nothing holds no place inside, and none here for long.
            let mut byte = [0u8; 1];
            let first = visitor.peek(&mut byte);
            let spoke = tokio::time::timeout(Duration::from_secs(20), first).await;
            if !matches!(spoke, Ok(Ok(1))) {
                return;
            }
            if let Ok(mut inside) = sock::connect_untrusted(&page).await {
                let _ = visitor.set_nodelay(true);
                let _ = tokio::io::copy_bidirectional(&mut visitor, &mut inside).await;
            }
        });
    }
}

/// Whether the daemon inside answers.
async fn healthy(page: &Path) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let mut stream = sock::connect_untrusted(page).await.ok()?;
        let request = b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
        stream.write_all(request).await.ok()?;
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).await.ok()?;
        head.ends_with(b" 200").then_some(())
    };
    let answer = tokio::time::timeout(Duration::from_secs(3), ask).await;
    matches!(answer, Ok(Some(())))
}

/// Deletes a sandbox's files, the copied sign-ins before all else.
async fn delete(dir: &Path) -> Res<()> {
    for place in [".claude", ".codex", ".gemini"] {
        let _ = std::fs::remove_dir_all(dir.join("state").join(place));
    }
    // `rm` manages what the sandbox can leave to get in the way: folders nested past any path
    // length, and folders without permissions, which are given back first.
    for (program, args) in [
        ("chmod", ["-R", "u+rwX", "--"].as_slice()),
        ("rm", ["-rf", "--"].as_slice()),
    ] {
        let mut command = crate::command::tool(program);
        command.args(args).arg(dir);
        command.stdin(std::process::Stdio::null());
        command.stdout(std::process::Stdio::null());
        command.stderr(std::process::Stdio::null());
        let _ = command.status().await;
    }
    match dir.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err("The sandbox's files could not all be deleted".into()),
    }
}

#[cfg(test)]
#[path = "manager_tests.rs"]
mod tests;
