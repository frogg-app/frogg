//! Native Feedback Loop plugin (`frogg.feedback-loop`).
//!
//! Data lives in `$FROGG_HOME/feedback-loop/` (`config.json`, `feedback-pass`, `site/`, `tools/`,
//! `state/`), byte-compatible with the Python tools and the public page. The service owns the
//! worker, activity poller, GitHub sync and optional public page, and broadcasts store changes to
//! subscribed connections. `FROGG_RS_FEEDBACK_LOOP=0` turns it off.

pub mod activity;
pub mod fork;
pub mod gh_sync;
pub mod node_link;
pub mod public_page;
pub mod rpc;
pub mod store;
pub mod watch;
pub mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Result};
use frogg_protocol::feedback_loop::{self as fl, StoreName};
use serde_json::{json, Value};
use tokio::sync::{broadcast, Notify};
use tokio::task::JoinHandle;

use self::node_link::{NodeApi, NodeLink};
use self::store::{read_json, write_atomic, Store};

/// Vendored tools and page: `(relative path, contents)`.
pub const ASSETS: &[(&str, &str)] = &[
    (
        "index.html",
        include_str!("../../assets/feedback-loop/index.html"),
    ),
    (
        "tokens.css",
        include_str!("../../assets/feedback-loop/tokens.css"),
    ),
    (
        "activity.mjs",
        include_str!("../../assets/feedback-loop/activity.mjs"),
    ),
    (
        "add-render.sh",
        include_str!("../../assets/feedback-loop/add-render.sh"),
    ),
    (
        "auth.mjs",
        include_str!("../../assets/feedback-loop/auth.mjs"),
    ),
    (
        "build-rundown.sh",
        include_str!("../../assets/feedback-loop/build-rundown.sh"),
    ),
    (
        "conventions.md",
        include_str!("../../assets/feedback-loop/conventions.md"),
    ),
    (
        "fb-reply.sh",
        include_str!("../../assets/feedback-loop/fb-reply.sh"),
    ),
    (
        "feedback-worker.mjs",
        include_str!("../../assets/feedback-loop/feedback-worker.mjs"),
    ),
    (
        "feedback.py",
        include_str!("../../assets/feedback-loop/feedback.py"),
    ),
    (
        "fork.mjs",
        include_str!("../../assets/feedback-loop/fork.mjs"),
    ),
    (
        "fork-session.mjs",
        include_str!("../../assets/feedback-loop/fork-session.mjs"),
    ),
    (
        "gh_sync.py",
        include_str!("../../assets/feedback-loop/gh_sync.py"),
    ),
    (
        "items.py",
        include_str!("../../assets/feedback-loop/items.py"),
    ),
    (
        "lead.py",
        include_str!("../../assets/feedback-loop/lead.py"),
    ),
    (
        "render/run.mjs",
        include_str!("../../assets/feedback-loop/render/run.mjs"),
    ),
    (
        "render/shoot.sh",
        include_str!("../../assets/feedback-loop/render/shoot.sh"),
    ),
    (
        "render/spec.mjs",
        include_str!("../../assets/feedback-loop/render/spec.mjs"),
    ),
    (
        "render/tauri-stub.js",
        include_str!("../../assets/feedback-loop/render/tauri-stub.js"),
    ),
    (
        "server.mjs",
        include_str!("../../assets/feedback-loop/server.mjs"),
    ),
    (
        "set-status.sh",
        include_str!("../../assets/feedback-loop/set-status.sh"),
    ),
];
/// Page files that go into `site/` rather than `tools/`.
const PAGE_FILES: &[&str] = &["index.html", "tokens.css"];

const MAX_FILE: u64 = 25 * 1024 * 1024;
const SAFE_IMG: &[(&str, &str)] = &[
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
    (".avif", "image/avif"),
];

pub fn enabled_by_env() -> bool {
    std::env::var("FROGG_RS_FEEDBACK_LOOP").map_or(true, |v| v != "0")
}

struct Upload {
    tmp: PathBuf,
    dest: PathBuf,
    name: String,
    received: u64,
}

#[derive(Default)]
struct Tasks {
    handles: Vec<JoinHandle<()>>,
    stop: Vec<Arc<Notify>>,
    worker: Option<Arc<worker::Worker<NodeLink>>>,
    public: Option<public_page::PublicPage>,
}

pub struct FeedbackLoop<N: NodeApi = NodeLink> {
    pub root: PathBuf,
    pub site: PathBuf,
    pub tools: PathBuf,
    pub state: PathBuf,
    pub store: Store,
    pub node: Arc<N>,
    pub tx: broadcast::Sender<fl::Change>,
    pub kick: Arc<Notify>,
    pub server_id: String,
    pub upstream_host: String,
    revs: Mutex<HashMap<StoreName, (u64, u64)>>,
    config: Mutex<fl::Config>,
    uploads: Mutex<HashMap<String, Upload>>,
    tasks: Mutex<Tasks>,
}

fn hash(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

impl<N: NodeApi> FeedbackLoop<N> {
    /// Sets up `root` (dirs, config, seeded stores, vendored tools) without starting tasks.
    pub fn open(
        root: PathBuf,
        node: Arc<N>,
        server_id: String,
        upstream_host: String,
    ) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&root)?;
        let config: fl::Config = read_json(&root.join("config.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let site = config
            .site_dir
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| root.join("site"));
        let tools = root.join("tools");
        let state = root.join("state");
        for d in [
            &site,
            &tools,
            &state,
            &site.join("uploads"),
            &site.join("img"),
        ] {
            std::fs::create_dir_all(d)?;
        }
        for (f, v) in [
            ("items.json", json!({"items": []})),
            ("feedback.json", json!({"feedback": []})),
            ("archive.json", json!({"items": []})),
        ] {
            if !site.join(f).exists() {
                write_atomic(&site.join(f), &v)?;
            }
        }
        let (tx, _) = broadcast::channel(256);
        let svc = Arc::new(Self {
            store: Store::new(&site),
            root,
            site,
            tools,
            state,
            node,
            tx,
            kick: Arc::new(Notify::new()),
            server_id,
            upstream_host,
            revs: Mutex::new(HashMap::new()),
            config: Mutex::new(config),
            uploads: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Tasks::default()),
        });
        svc.vendor()?;
        for s in [
            StoreName::Items,
            StoreName::Feedback,
            StoreName::Activity,
            StoreName::Archive,
            StoreName::People,
        ] {
            svc.publish(s);
        }
        Ok(svc)
    }

    pub fn config(&self) -> fl::Config {
        self.config.lock().unwrap().clone()
    }

    fn agent_cfg(&self) -> fl::AgentConfig {
        self.config().agent.unwrap_or_default()
    }

    pub fn repo_cwd(&self) -> PathBuf {
        self.config()
            .repo_cwd
            .map(PathBuf::from)
            .unwrap_or_else(|| self.root.clone())
    }

    /// Writes the vendored tools with install-time placeholders filled, and the page into `site/`.
    pub fn vendor(&self) -> Result<()> {
        let c = self.config();
        let home = std::env::var("HOME").unwrap_or_default();
        let agent = self.agent_cfg();
        let subs: Vec<(String, String)> = vec![
            ("@VFL_ROOT@/site".into(), self.site.display().to_string()),
            ("@VFL_ROOT@".into(), self.root.display().to_string()),
            (
                "@VFL_GH_REPO@".into(),
                c.gh_repo.clone().unwrap_or_default(),
            ),
            ("@VFL_HOST@".into(), self.upstream_host.clone()),
            ("@VFL_CWD@".into(), self.repo_cwd().display().to_string()),
            (
                "@VFL_BRANCH@".into(),
                c.base_branch.clone().unwrap_or_else(|| "main".into()),
            ),
            (
                "@VFL_ACCOUNT_ID@".into(),
                agent.provider_account_id.clone().unwrap_or_default(),
            ),
            (
                "@VFL_CONFIG_DIR@".into(),
                self.config_dir().display().to_string(),
            ),
            (
                "@VFL_APP_NAME@".into(),
                c.app_name.clone().unwrap_or_default(),
            ),
            ("@VFL_PORT@".into(), public_page::port_of(&c).to_string()),
            ("@VFL_DISCORD_THREAD@".into(), String::new()),
            ("@VFL_DISCORD_REPO@".into(), String::new()),
            ("@HOME@".into(), home),
        ];
        for (rel, body) in ASSETS {
            let mut text = body.to_string();
            for (k, v) in &subs {
                text = text.replace(k.as_str(), v);
            }
            let dest = if PAGE_FILES.contains(rel) {
                self.site.join(rel)
            } else {
                self.tools.join(rel)
            };
            if std::fs::read_to_string(&dest).ok().as_deref() == Some(text.as_str()) {
                continue;
            }
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d)?;
            }
            let tmp = dest.with_extension("vendor.tmp");
            std::fs::write(&tmp, text)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if rel.ends_with(".sh") || rel.ends_with(".py") {
                    0o755
                } else {
                    0o644
                };
                std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
            }
            std::fs::rename(&tmp, &dest)?;
        }
        Ok(())
    }

    pub fn config_dir(&self) -> PathBuf {
        self.agent_cfg()
            .extra
            .get("configDir")
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".claude")
            })
    }

    fn file_of(&self, s: StoreName) -> Option<PathBuf> {
        Some(match s {
            StoreName::Items => self.site.join("items.json"),
            StoreName::Feedback => self.site.join("feedback.json"),
            StoreName::Activity => self.site.join("activity.json"),
            StoreName::Archive => self.site.join("archive.json"),
            StoreName::People => self.site.join("people.json"),
            StoreName::Config | StoreName::Worker => return None,
        })
    }

    fn data_of(&self, s: StoreName) -> Value {
        match s {
            StoreName::Config => serde_json::to_value(self.public_config()).unwrap_or_default(),
            StoreName::Worker => serde_json::to_value(self.worker_status()).unwrap_or_default(),
            s => self
                .file_of(s)
                .and_then(|p| read_json(&p))
                .unwrap_or_else(|| match s {
                    StoreName::Feedback => json!({"feedback": []}),
                    StoreName::Activity => json!({}),
                    StoreName::People => json!({"people": []}),
                    _ => json!({"items": []}),
                }),
        }
    }

    /// Broadcasts a store when its contents changed since the last publish.
    pub fn publish(&self, s: StoreName) {
        let data = self.data_of(s);
        let h = hash(data.to_string().as_bytes());
        let rev = {
            let mut revs = self.revs.lock().unwrap();
            let e = revs.entry(s).or_insert((0, 0));
            if e.0 > 0 && e.1 == h {
                return;
            }
            e.0 += 1;
            e.1 = h;
            e.0
        };
        let _ = self.tx.send(fl::Change {
            store: s,
            rev,
            data,
        });
    }

    pub fn publish_all(&self) {
        for s in [StoreName::Items, StoreName::Feedback, StoreName::Archive] {
            self.publish(s);
        }
    }

    pub fn revs(&self) -> fl::Revs {
        let r = self.revs.lock().unwrap();
        let g = |s| r.get(&s).map_or(0, |x: &(u64, u64)| x.0);
        fl::Revs {
            items: g(StoreName::Items),
            feedback: g(StoreName::Feedback),
            activity: g(StoreName::Activity),
            archive: g(StoreName::Archive),
            people: g(StoreName::People),
        }
    }

    pub fn snapshot(&self) -> fl::Snapshot {
        let typed = |s: StoreName| self.data_of(s);
        fl::Snapshot {
            items: serde_json::from_value(typed(StoreName::Items)).unwrap_or_default(),
            feedback: serde_json::from_value(typed(StoreName::Feedback)).unwrap_or_default(),
            activity: serde_json::from_value(typed(StoreName::Activity)).unwrap_or_default(),
            archive: serde_json::from_value(typed(StoreName::Archive)).unwrap_or_default(),
            people: fl::PeopleDoc {
                people: self.people(),
                ..Default::default()
            },
            config: self.public_config(),
            revs: self.revs(),
            worker: Some(self.worker_status()),
        }
    }

    fn pass_file(&self) -> PathBuf {
        self.root.join("feedback-pass")
    }

    pub fn public_config(&self) -> fl::PublicConfig {
        let mut config = self.config();
        let items = self.store.items();
        if config.app_name.is_none() {
            config.app_name = items["appName"].as_str().map(str::to_string);
        }
        if config.subtitle.is_none() {
            config.subtitle = items["subtitle"].as_str().map(str::to_string);
        }
        fl::PublicConfig {
            config,
            has_passphrase: std::fs::read_to_string(self.pass_file())
                .is_ok_and(|s| !s.trim().is_empty()),
            server_id: (!self.server_id.is_empty()).then(|| self.server_id.clone()),
            resolved_site_dir: Some(self.site.display().to_string()),
        }
    }

    pub fn set_config(
        self: &Arc<Self>,
        config: fl::Config,
        passphrase: Option<String>,
    ) -> Result<()>
    where
        N: 'static,
    {
        write_atomic(
            &self.root.join("config.json"),
            &serde_json::to_value(&config)?,
        )?;
        *self.config.lock().unwrap() = config;
        if let Some(p) = passphrase {
            if p.trim().is_empty() {
                let _ = std::fs::remove_file(self.pass_file());
            } else {
                write_secret(&self.pass_file(), p.trim())?;
            }
        }
        self.vendor()?;
        self.publish(StoreName::Config);
        self.restart_tasks();
        Ok(())
    }

    pub fn people(&self) -> Vec<fl::Person> {
        read_json(&self.site.join("people.json"))
            .and_then(|v| serde_json::from_value::<fl::PeopleDoc>(v).ok())
            .map(|d| d.people)
            .unwrap_or_default()
    }

    pub fn worker_status(&self) -> fl::WorkerStatus {
        let c = self.config();
        let mode = if c.enabled != Some(true) {
            "disabled".to_string()
        } else {
            c.worker.clone().unwrap_or_else(|| "native".into())
        };
        let t = self.tasks.lock().unwrap();
        let base = read_json(&self.state.join("base.json"));
        let fb = self.store.threads();
        let active = fb
            .iter()
            .filter(|f| matches!(f["state"].as_str(), Some("in-progress" | "queued" | "new")))
            .filter_map(|f| f["id"].as_str().map(str::to_string))
            .collect();
        fl::WorkerStatus {
            mode,
            running: t.worker.is_some(),
            heartbeat_at: std::fs::read_to_string(self.state.join("worker-heartbeat"))
                .ok()
                .map(|s| s.trim().to_string()),
            base_agent_id: base
                .as_ref()
                .and_then(|b| b["agentId"].as_str().map(str::to_string)),
            base_warm_at: base
                .as_ref()
                .and_then(|b| b["warmAt"].as_u64())
                .map(|ms| store::iso_seconds(ms / 1000)),
            last_error: t
                .worker
                .as_ref()
                .and_then(|w| w.last_error.lock().unwrap().clone()),
            active_threads: active,
            extra: Default::default(),
        }
    }

    /// `checkAtts`: only files that exist under `site/uploads/`, rebuilt server-side.
    pub fn check_atts(&self, list: &[fl::Attachment]) -> Vec<Value> {
        let uploads = self.site.join("uploads");
        let mut out = Vec::new();
        for a in list.iter().take(10) {
            let url = a.url.clone().unwrap_or_default();
            let ok = url
                .strip_prefix("uploads/")
                .and_then(|r| r.split_once('/'))
                .is_some_and(|(scope, name)| {
                    !scope.is_empty()
                        && scope
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                        && !name.is_empty()
                        && !name.contains('/')
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "_.- ".contains(c))
                        && name != "."
                        && name != ".."
                });
            if !ok {
                continue;
            }
            let abs = self.site.join(&url);
            if !abs.starts_with(&uploads) {
                continue;
            }
            let Ok(md) = std::fs::metadata(&abs) else {
                continue;
            };
            if !md.is_file() {
                continue;
            }
            let name = if a.name.is_empty() {
                abs.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            } else {
                a.name.clone()
            };
            out.push(json!({"name": name.chars().take(160).collect::<String>(), "url": url, "path": abs.display().to_string(),
                "type": mime_of(&abs), "size": md.len()}));
        }
        out
    }

    /// Chunked upload into `site/uploads/<scope>/<rand>-<name>`.
    pub fn upload_chunk(&self, req: &fl::UploadRequest, bytes: &[u8]) -> Result<Value> {
        let mut ups = self.uploads.lock().unwrap();
        if req.offset == 0 && !ups.contains_key(&req.upload_id) {
            if ups.len() > 64 {
                bail!("Too many uploads in flight.");
            }
            let scope = sane_scope(req.scope.as_deref().unwrap_or("misc"));
            let dir = self.site.join("uploads").join(&scope);
            std::fs::create_dir_all(&dir)?;
            let rand = &uuid::Uuid::new_v4().simple().to_string()[..12];
            let dest = dir.join(format!("{rand}-{}", sane_name(&req.name)));
            let tmp = PathBuf::from(format!("{}.part", dest.display()));
            std::fs::write(&tmp, b"")?;
            ups.insert(
                req.upload_id.clone(),
                Upload {
                    tmp,
                    dest,
                    name: req.name.chars().take(160).collect(),
                    received: 0,
                },
            );
        }
        let up = ups
            .get_mut(&req.upload_id)
            .ok_or_else(|| anyhow!("no such upload"))?;
        if req.offset != up.received {
            bail!("offset {} != received {}", req.offset, up.received);
        }
        if up.received + bytes.len() as u64 > MAX_FILE {
            let up = ups.remove(&req.upload_id).unwrap();
            let _ = std::fs::remove_file(&up.tmp);
            bail!("Files are capped at 25 MB.");
        }
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&up.tmp)?;
            f.write_all(bytes)?;
        }
        up.received += bytes.len() as u64;
        let received = up.received;
        if !req.is_final {
            return Ok(json!({"received": received}));
        }
        let up = ups.remove(&req.upload_id).unwrap();
        if up.received == 0 {
            let _ = std::fs::remove_file(&up.tmp);
            bail!("Empty file.");
        }
        std::fs::rename(&up.tmp, &up.dest)?;
        let url = up
            .dest
            .strip_prefix(&self.site)
            .unwrap_or(&up.dest)
            .display()
            .to_string();
        let att = json!({"name": up.name, "url": url, "path": up.dest.display().to_string(), "type": mime_of(&up.dest), "size": received});
        Ok(json!({"received": received, "attachment": att}))
    }

    /// Board → In progress: `lead.py start` (starts a per-item agent unless one is open).
    pub async fn lead_start(&self, item: &str, by: &str) -> Result<()> {
        let out = tokio::process::Command::new("python3")
            .arg(self.tools.join("lead.py"))
            .arg("start")
            .arg(item)
            .arg(by)
            .env("VFL_SITE", &self.site)
            .env_remove("FB_ACTOR")
            .kill_on_drop(true)
            .output()
            .await?;
        if !out.status.success() {
            bail!(
                "{}",
                String::from_utf8_lossy(&out.stderr)
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>()
            );
        }
        self.kick.notify_one();
        Ok(())
    }

    /// People with a GitHub login sync to the issue's assignees first.
    pub async fn gh_assign(
        &self,
        item: &Value,
        cur: &[String],
        want: &[String],
        ppl: &[fl::Person],
    ) -> Result<()> {
        let c = self.config();
        let Some(num) = item["github"]["number"].as_u64() else {
            return Ok(());
        };
        let repo = c.gh_repo.clone().unwrap_or_default();
        if repo.is_empty() || c.gh_sync == Some(false) {
            return Ok(());
        }
        let login = |n: &str| {
            ppl.iter()
                .find(|p| p.name == n)
                .and_then(|p| p.github.clone())
                .unwrap_or_default()
        };
        let add: Vec<String> = want
            .iter()
            .filter(|n| !cur.contains(n))
            .map(|n| login(n))
            .filter(|l| !l.is_empty())
            .collect();
        let rem: Vec<String> = cur
            .iter()
            .filter(|n| !want.contains(n))
            .map(|n| {
                let l = login(n);
                if l.is_empty()
                    && n.len() <= 39
                    && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    n.clone()
                } else {
                    l
                }
            })
            .filter(|l| !l.is_empty())
            .collect();
        if add.is_empty() && rem.is_empty() {
            return Ok(());
        }
        let mut cmd = tokio::process::Command::new("gh");
        cmd.args(["issue", "edit", &num.to_string(), "--repo", &repo]);
        if !add.is_empty() {
            cmd.args(["--add-assignee", &add.join(",")]);
        }
        if !rem.is_empty() {
            cmd.args(["--remove-assignee", &rem.join(",")]);
        }
        let out = cmd.kill_on_drop(true).output().await?;
        if !out.status.success() {
            bail!("GitHub refused the assignee change.");
        }
        Ok(())
    }
}

impl FeedbackLoop<NodeLink> {
    /// Starts worker, activity, GitHub sync, watcher and public page per config.
    pub fn start_tasks(self: &Arc<Self>) {
        let c = self.config();
        let mut t = self.tasks.lock().unwrap();
        let stop = Arc::new(Notify::new());
        t.stop.push(stop.clone());
        t.handles
            .push(tokio::spawn(watch::run(self.clone(), stop.clone())));
        // Agents cost tokens: nothing runs until the owner turns the plugin on.
        if c.enabled != Some(true) {
            return;
        }
        if c.worker.as_deref() != Some("off") {
            let agent = self.agent_cfg();
            let cfg = fork::ForkCfg {
                root: self.root.clone(),
                tools: self.tools.clone(),
                state: self.state.clone(),
                agent_cwd: self.root.join("agents"),
                repo_cwd: self.repo_cwd(),
                branch: c.base_branch.clone().unwrap_or_else(|| "main".into()),
                gh_repo: c.gh_repo.clone().unwrap_or_default(),
                model: agent.model.clone().unwrap_or_else(|| "opus".into()),
                mode_id: agent
                    .mode_id
                    .clone()
                    .unwrap_or_else(|| "bypassPermissions".into()),
                thinking: agent
                    .thinking_option_id
                    .clone()
                    .unwrap_or_else(|| "low".into()),
                provider: agent.provider.clone().unwrap_or_else(|| "claude".into()),
                account: agent.provider_account_id.clone(),
                config_dir: self.config_dir(),
                node_bin: std::env::var("FROGG_RS_NODE").unwrap_or_else(|_| "node".into()),
            };
            let w = Arc::new(worker::Worker {
                node: self.node.clone(),
                store: self.store.clone(),
                forker: Arc::new(fork::Forker::new(cfg)),
                prompts: worker::Prompts {
                    tools: self.tools.clone(),
                    site: self.site.clone(),
                    server_id: self.server_id.clone(),
                },
                state_file: self.state.join("worker.json"),
                heartbeat: self.state.join("worker-heartbeat"),
                last_activity: Default::default(),
                last_error: Default::default(),
            });
            t.worker = Some(w.clone());
            t.handles
                .push(tokio::spawn(w.run(self.kick.clone(), stop.clone())));
        }
        if c.activity != Some(false) {
            let a = Arc::new(activity::Activity {
                node: self.node.clone(),
                store: self.store.clone(),
                out: self.site.join("activity.json"),
            });
            t.handles.push(tokio::spawn(a.run(stop.clone())));
        }
        t.handles
            .push(tokio::spawn(gh_sync::run(self.clone(), stop.clone())));
        if c.public_page.as_ref().and_then(|p| p.enabled) == Some(true) {
            t.public = Some(public_page::PublicPage::start(self, &c));
        }
    }

    pub fn stop_tasks(&self) {
        let mut t = self.tasks.lock().unwrap();
        for s in t.stop.drain(..) {
            s.notify_waiters();
        }
        for h in t.handles.drain(..) {
            h.abort();
        }
        t.worker = None;
        t.public = None;
    }
}

impl<N: NodeApi> FeedbackLoop<N> {
    /// Restarts background tasks (no-op for test doubles, which run none).
    pub fn restart_tasks(self: &Arc<Self>) {
        let any: &dyn std::any::Any = self;
        if let Some(me) = any.downcast_ref::<Arc<FeedbackLoop<NodeLink>>>() {
            me.stop_tasks();
            me.start_tasks();
        }
    }
}

fn mime_of(p: &Path) -> &'static str {
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    SAFE_IMG
        .iter()
        .find(|(e, _)| *e == ext)
        .map_or("application/octet-stream", |(_, m)| m)
}

pub fn sane_name(n: &str) -> String {
    let base = n.rsplit(['/', '\\']).next().unwrap_or("file");
    let mut out = String::new();
    let mut last_us = false;
    for c in base.chars() {
        let ok = c.is_alphanumeric() || c == '_' || c == '.' || c == '-';
        if c.is_whitespace() {
            out.push('_');
            last_us = false;
        } else if ok {
            out.push(c);
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let out = out.trim_start_matches('.').to_string();
    let n = out.chars().count();
    let out: String = out.chars().skip(n.saturating_sub(120)).collect();
    if out.is_empty() {
        "file".into()
    } else {
        out
    }
}

pub fn sane_scope(s: &str) -> String {
    let o: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(24)
        .collect();
    if o.is_empty() {
        "misc".into()
    } else {
        o
    }
}

fn write_secret(p: &Path, v: &str) -> Result<()> {
    let tmp = p.with_extension("tmp");
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        o.open(&tmp)?.write_all(v.as_bytes())?;
    }
    std::fs::rename(&tmp, p)?;
    Ok(())
}

/// Builds the service for the daemon: `$home/feedback-loop`, internal Node link, tasks started.
pub fn boot(
    home: Option<&Path>,
    upstream: tokio::sync::watch::Receiver<Option<String>>,
    server_id: &str,
) -> Option<Arc<FeedbackLoop>> {
    if !enabled_by_env() {
        return None;
    }
    let home = home?;
    let host = upstream
        .borrow()
        .clone()
        .and_then(|u| {
            u.split("://")
                .nth(1)
                .map(|r| r.split('/').next().unwrap_or("").to_string())
        })
        .unwrap_or_else(|| "localhost:6767".into());
    let node = NodeLink::new(upstream, Some(home.to_path_buf()));
    match FeedbackLoop::open(
        home.join("feedback-loop"),
        node,
        server_id.to_string(),
        host,
    ) {
        Ok(svc) => {
            svc.start_tasks();
            Some(svc)
        }
        Err(e) => {
            tracing::warn!("feedback loop disabled: {e}");
            None
        }
    }
}

/// Adds `features.feedbackLoop: true` to an upstream `server_info` frame. Returns the patched
/// text and the `callerPrincipalId`, or `None` when the frame is not server_info.
pub fn patch_server_info(text: &str) -> Option<(String, Option<String>)> {
    if !text.contains("\"server_info\"") {
        return None;
    }
    let mut v: Value = serde_json::from_str(text).ok()?;
    let p = v.get_mut("message")?.get_mut("payload")?;
    if p.get("status")?.as_str()? != "server_info" {
        return None;
    }
    let principal = p
        .get("callerPrincipalId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let o = p.as_object_mut()?;
    let f = o.entry("features").or_insert_with(|| json!({}));
    if let Some(f) = f.as_object_mut() {
        f.insert("feedbackLoop".into(), true.into());
    }
    Some((v.to_string(), principal))
}

#[cfg(test)]
mod tests;
