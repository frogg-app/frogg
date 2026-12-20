//! What every command runs with: settings, the state store, the Discord and daemon clients, the
//! caller's agent id, and where output goes (stdout, or a buffer in tests).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::cards::LinkButton;
use crate::config::Settings;
use crate::daemon::Daemon;
use crate::discord::Discord;
use crate::state::Store;

#[derive(Clone, Default)]
pub enum Out {
    #[default]
    Stdout,
    Capture(Arc<Mutex<Vec<String>>>),
}

/// How `react … writing` keeps "FroggBot is typing…" up: a detached child process (the CLI), or
/// nothing but the record (tests).
#[derive(Clone, Debug, PartialEq)]
pub enum Typing {
    Spawn(PathBuf),
    Record,
}

pub struct Ctx {
    pub settings: Settings,
    pub store: Store,
    /// `FROGG_AGENT_ID`: the calling agent. Pull, ack, typing and `triage` scope to it.
    pub me: Option<String>,
    pub discord: Discord,
    pub out: Out,
    pub typing: Typing,
    /// Stdin for `-` bodies; `None` reads the real stdin.
    pub stdin: Mutex<Option<String>>,
    daemon: tokio::sync::Mutex<Option<Daemon>>,
    bot: tokio::sync::OnceCell<String>,
}

/// Sessions are linked through frogg.app/open, which forwards to the app's deep link: Discord only
/// hyperlinks http(s).
pub const OPEN_BASE: &str = "https://frogg.app/open";

impl Ctx {
    pub fn new(settings: Settings, store: Store, me: Option<String>) -> Self {
        let discord = Discord::new(
            crate::discord::client(),
            settings.api_base.clone(),
            settings.token.clone(),
        );
        Ctx {
            settings,
            store,
            me: me.filter(|m| !m.trim().is_empty()),
            discord,
            out: Out::Stdout,
            typing: Typing::Spawn(
                std::env::current_exe().unwrap_or_else(|_| "frogg-discord".into()),
            ),
            stdin: Mutex::new(None),
            daemon: tokio::sync::Mutex::new(None),
            bot: tokio::sync::OnceCell::new(),
        }
    }

    /// The bot's Discord username (`/users/@me`), read once: agents speak as it and their
    /// sessions and workspace carry it. "Discord" if Discord can't be reached; not cached then.
    pub async fn bot_name(&self) -> String {
        if let Some(b) = self.bot.get() {
            return b.clone();
        }
        match self.discord.get("/users/@me").await {
            Ok(u) => match u["username"].as_str().filter(|s| !s.is_empty()) {
                Some(n) => self
                    .bot
                    .get_or_init(|| async { n.to_owned() })
                    .await
                    .clone(),
                None => "Discord".into(),
            },
            Err(_) => "Discord".into(),
        }
    }

    pub fn println(&self, s: impl Into<String>) {
        let s = s.into();
        match &self.out {
            Out::Stdout => println!("{s}"),
            Out::Capture(buf) => buf.lock().unwrap().push(s),
        }
    }

    pub fn read_stdin(&self) -> Result<String, String> {
        if let Some(s) = self.stdin.lock().unwrap().take() {
            return Ok(s);
        }
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| e.to_string())?;
        Ok(s)
    }

    pub fn channel(&self) -> Result<String, String> {
        self.settings.channel().map(str::to_owned)
    }

    /// One daemon connection per process, reopened if it dropped.
    pub async fn daemon(&self) -> Result<Daemon, String> {
        let mut d = self.daemon.lock().await;
        if let Some(c) = d.as_ref().filter(|c| !c.is_closed()) {
            return Ok(c.clone());
        }
        let c = Daemon::connect(
            &self.settings.daemon_url,
            self.settings.daemon_credential.as_deref(),
            &self.settings.device_name,
        )
        .await?;
        *d = Some(c.clone());
        Ok(c)
    }

    pub fn me_key(&self) -> String {
        self.me.clone().unwrap_or_else(|| "cli".into())
    }

    fn typing_file(&self) -> PathBuf {
        self.store
            .dir
            .join(format!("typing-{}.json", self.me_key()))
    }

    /// "FroggBot is typing…" lasts ~10s per call, so a detached child re-sends it until the reply
    /// posts or the next react stops it. One at a time per agent.
    pub fn typing_start(&self, channel: &str) {
        self.typing_stop();
        let pid = match &self.typing {
            Typing::Record => 0,
            Typing::Spawn(exe) => match spawn_detached(exe, &["typing", channel]) {
                Ok(pid) => pid,
                Err(e) => {
                    eprintln!("typing: {e}");
                    return;
                }
            },
        };
        let _ = std::fs::create_dir_all(&self.store.dir);
        let _ = std::fs::write(
            self.typing_file(),
            json!({ "pid": pid, "channelId": channel }).to_string(),
        );
    }

    pub fn typing_stop(&self) {
        let f = self.typing_file();
        let Ok(raw) = std::fs::read_to_string(&f) else {
            return;
        };
        if let Some(pid) = serde_json::from_str::<Value>(&raw)
            .ok()
            .and_then(|v| v["pid"].as_u64())
            .filter(|p| *p > 0)
        {
            kill(pid as u32);
        }
        let _ = std::fs::remove_file(&f);
    }

    pub fn server_id(&self) -> Result<String, String> {
        self.settings.server_id.clone().ok_or_else(|| {
            format!(
                "no server id: set FROGG_SERVER_ID or create {}",
                self.settings.frogg_home.join("server-id").display()
            )
        })
    }

    pub fn session_link(&self, agent_id: Option<&str>) -> Result<String, String> {
        let id = agent_id
            .or(self.me.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("link: pass an agent id (FROGG_AGENT_ID is not set)")?;
        let server = self.server_id()?;
        Ok(format!(
            "{OPEN_BASE}/h/{}/agent/{}",
            crate::discord::enc(server.trim()),
            crate::discord::enc(id)
        ))
    }

    /// Deep-link buttons for a card: the session that wrote it ("Open in Frogg"), then each
    /// `--session [Label=]<agentId>`. No server id: no buttons.
    pub fn session_buttons(&self, extra: &[String]) -> Vec<LinkButton> {
        let mut out = Vec::new();
        let mut add = |label: &str, id: &str| {
            if let Ok(url) = self.session_link(Some(id)) {
                out.push(LinkButton {
                    label: crate::cards::cut(label, 80),
                    url,
                });
            }
        };
        if let Some(me) = &self.me {
            add("Open in Frogg", me);
        }
        for s in extra {
            let (label, id) = match s.find('=') {
                Some(i) if i > 0 => (s[..i].to_owned(), s[i + 1..].to_owned()),
                _ => (
                    format!("Open session {}", crate::cards::cut(s, 8)),
                    s.clone(),
                ),
            };
            if Some(&id) != self.me.as_ref() {
                add(&label, &id);
            }
        }
        out
    }
}

fn spawn_detached(exe: &std::path::Path, args: &[&str]) -> std::io::Result<u32> {
    use std::process::{Command, Stdio};
    let mut c = Command::new(exe);
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own session, so it outlives the agent's shell and the service stopping.
        unsafe {
            c.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        c.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    Ok(c.spawn()?.id())
}

fn kill(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}
