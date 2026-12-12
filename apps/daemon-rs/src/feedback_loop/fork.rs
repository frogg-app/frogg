//! Base session lifecycle and native forks (port of `fork.mjs`).
//!
//! The base has two turns: the rundown, then "Reply only 'Ready.'". A fork copies its transcript
//! under a new session id (`tools/fork-session.mjs`, SDK `forkSession`, no model call), is
//! registered with `resume_agent`, labelled, then sent the item prompt. When forking fails the
//! agent is created cold with rundown + prompt as its first turn.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Result};
use frogg_protocol::feedback_loop as fl;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::node_link::{AgentState, NodeApi};
use super::store::{read_json, write_atomic};

pub const READY: &str = "We're about to send you a specific item to work on. Reply only 'Ready.'";
const KEEPALIVE_MS: u64 = 4 * 60_000;

#[derive(Debug, Clone)]
pub struct ForkCfg {
    pub root: PathBuf,
    pub tools: PathBuf,
    pub state: PathBuf,
    /// Agents run here so they list as their own project; falls back to `repo_cwd`.
    pub agent_cwd: PathBuf,
    pub repo_cwd: PathBuf,
    pub branch: String,
    pub gh_repo: String,
    pub model: String,
    pub mode_id: String,
    pub thinking: String,
    pub provider: String,
    pub account: Option<String>,
    /// Account config dir holding `projects/<cwd>/<session>.jsonl`.
    pub config_dir: PathBuf,
    pub node_bin: String,
}

impl ForkCfg {
    fn base_json(&self) -> PathBuf {
        self.state.join("base.json")
    }
    fn rundown(&self) -> PathBuf {
        self.state.join("rundown.md")
    }
    fn session_config(&self, cwd: &Path, title: &str) -> Value {
        let mut c = json!({"provider": self.provider, "cwd": cwd.display().to_string(), "model": self.model,
            "modeId": self.mode_id, "thinkingOptionId": self.thinking, "title": title});
        if let Some(a) = &self.account {
            c["providerAccountId"] = a.clone().into();
        }
        c
    }
    pub fn transcript(&self, cwd: &Path, sid: &str) -> PathBuf {
        let key: String = cwd
            .display()
            .to_string()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        self.config_dir
            .join("projects")
            .join(key)
            .join(format!("{sid}.jsonl"))
    }
}

/// Labels for an agent this plugin creates.
pub fn labels(item: Option<&str>, thread: Option<&str>, helper: bool) -> Value {
    let mut l = json!({"source": "feedback-loop", fl::CREATED_BY_LABEL: fl::CREATED_BY_VALUE});
    if let Some(i) = item {
        l[fl::ITEM_LABEL] = i.into();
    }
    if let Some(t) = thread {
        l[fl::THREAD_LABEL] = t.into();
    }
    if helper {
        l["role"] = "helper".into();
    }
    l
}

pub fn sha16(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct Forker {
    pub cfg: ForkCfg,
    cwd: Mutex<Option<PathBuf>>,
    /// Serialises base create/keepalive and forks.
    lock: Mutex<()>,
}

pub struct Forked {
    pub agent_id: String,
    pub session_id: String,
    pub cold: bool,
}

impl Forker {
    pub fn new(cfg: ForkCfg) -> Self {
        Self {
            cfg,
            cwd: Mutex::new(None),
            lock: Mutex::new(()),
        }
    }

    async fn cwd<N: NodeApi>(&self, n: &N) -> PathBuf {
        let mut g = self.cwd.lock().await;
        if let Some(c) = g.as_ref() {
            return c.clone();
        }
        let _ = std::fs::create_dir_all(&self.cfg.agent_cwd);
        let c = match n
            .open_project(&self.cfg.agent_cwd.display().to_string())
            .await
        {
            Ok(_) => self.cfg.agent_cwd.clone(),
            Err(e) => {
                tracing::warn!(
                    "feedback-loop project unavailable ({e}); using {}",
                    self.cfg.repo_cwd.display()
                );
                // Not cached: the Node daemon may simply not be up yet.
                return self.cfg.repo_cwd.clone();
            }
        };
        *g = Some(c.clone());
        c
    }

    /// Rebuilds `state/rundown.md` with the vendored `build-rundown.sh`; keeps the old one on
    /// failure and writes a minimal one when there is none.
    pub async fn build_rundown(&self) -> Result<()> {
        let c = &self.cfg;
        let out = tokio::process::Command::new("bash")
            .arg(c.tools.join("build-rundown.sh"))
            .env("VFL_ROOT", &c.root)
            .env("VFL_STATE_DIR", &c.state)
            .env("VFL_CWD", &c.repo_cwd)
            .env("VFL_BRANCH", &c.branch)
            .env("VFL_GH_REPO", &c.gh_repo)
            .kill_on_drop(true)
            .output()
            .await;
        let ok = matches!(&out, Ok(o) if o.status.success());
        if !ok && !c.rundown().exists() {
            let conv = std::fs::read_to_string(c.tools.join("conventions.md")).unwrap_or_default();
            std::fs::create_dir_all(&c.state)?;
            std::fs::write(c.rundown(), format!("# Project rundown (read once; a specific feedback item follows later)\n\n## Conventions for this review loop\n{conv}"))?;
        }
        if !ok {
            return Err(anyhow!(
                "build-rundown failed: {}",
                out.map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
                    .unwrap_or_else(|e| e.to_string())
            ));
        }
        Ok(())
    }

    async fn wait_idle<N: NodeApi>(&self, n: &N, id: &str, timeout: Duration) -> Result<()> {
        let end = tokio::time::Instant::now() + timeout;
        tokio::time::sleep(Duration::from_millis(if cfg!(test) { 0 } else { 3000 })).await;
        loop {
            match n.agent_state(id).await {
                AgentState::Idle => return Ok(()),
                AgentState::Closed | AgentState::Missing => {
                    return Err(anyhow!("agent {id} went away"))
                }
                _ => {}
            }
            if tokio::time::Instant::now() > end {
                return Err(anyhow!("timeout waiting for {id}"));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn session_of<N: NodeApi>(&self, n: &N, id: &str) -> Result<String> {
        for _ in 0..30 {
            if let Ok(Some(a)) = n.fetch_agent(id).await {
                let p = &a["persistence"];
                if let Some(s) = p["nativeHandle"].as_str().or(p["sessionId"].as_str()) {
                    return Ok(s.to_string());
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        Err(anyhow!("no native session id for {id}"))
    }

    async fn create_base<N: NodeApi>(&self, n: &N, rundown: &str, cwd: &Path) -> Result<Value> {
        let a = n
            .create_agent(
                self.cfg.session_config(cwd, "VFL base (do not use)"),
                labels(None, None, true),
                Some(rundown.into()),
            )
            .await?;
        let id = a["id"]
            .as_str()
            .ok_or_else(|| anyhow!("base: no id"))?
            .to_string();
        let _ = n.archive_agent(&id).await;
        self.wait_idle(n, &id, Duration::from_secs(15 * 60)).await?;
        n.send_message(&id, READY).await?;
        self.wait_idle(n, &id, Duration::from_secs(15 * 60)).await?;
        let sid = self.session_of(n, &id).await?;
        let b = json!({"agentId": id, "sessionId": sid, "cwd": cwd.display().to_string(), "rundownHash": sha16(rundown),
            "createdAt": super::store::now(), "warmAt": now_ms(), "keepalives": 0});
        write_atomic(&self.cfg.base_json(), &b)?;
        Ok(b)
    }

    /// `fork.mjs base [--keepalive]`.
    pub async fn ensure_base<N: NodeApi>(&self, n: &N, keepalive: bool) -> Result<Value> {
        let _g = self.lock.lock().await;
        self.ensure_base_locked(n, keepalive).await
    }

    async fn ensure_base_locked<N: NodeApi>(&self, n: &N, keepalive: bool) -> Result<Value> {
        if !self.cfg.rundown().exists() {
            let _ = self.build_rundown().await;
        }
        let rundown = std::fs::read_to_string(self.cfg.rundown())?;
        let cwd = self.cwd(n).await;
        let b = read_json(&self.cfg.base_json());
        let stale = match &b {
            None => true,
            Some(b) => {
                b["rundownHash"].as_str() != Some(sha16(&rundown).as_str())
                    || b["cwd"].as_str() != Some(cwd.display().to_string().as_str())
                    || !self
                        .cfg
                        .transcript(&cwd, b["sessionId"].as_str().unwrap_or("-"))
                        .exists()
            }
        };
        if stale {
            if let Some(id) = b.as_ref().and_then(|b| b["agentId"].as_str()) {
                let _ = n.archive_agent(id).await;
            }
            return self.create_base(n, &rundown, &cwd).await;
        }
        let mut b = b.unwrap();
        if keepalive && now_ms().saturating_sub(b["warmAt"].as_u64().unwrap_or(0)) > KEEPALIVE_MS {
            let f = self
                .fork_register(
                    n,
                    &b,
                    &cwd,
                    "VFL keepalive",
                    "Keepalive ping. Reply only 'Ok.'",
                    labels(None, None, true),
                )
                .await?;
            let _ = self
                .wait_idle(n, &f.agent_id, Duration::from_secs(300))
                .await;
            let _ = n.archive_agent(&f.agent_id).await;
            b["warmAt"] = now_ms().into();
            b["keepalives"] = (b["keepalives"].as_u64().unwrap_or(0) + 1).into();
            write_atomic(&self.cfg.base_json(), &b)?;
        }
        Ok(b)
    }

    async fn native_fork(&self, sid: &str, cwd: &Path) -> Result<String> {
        let out = tokio::process::Command::new(&self.cfg.node_bin)
            .arg(self.cfg.tools.join("fork-session.mjs"))
            .arg(sid)
            .arg(cwd)
            .env("CLAUDE_CONFIG_DIR", &self.cfg.config_dir)
            .kill_on_drop(true)
            .output()
            .await?;
        if !out.status.success() {
            return Err(anyhow!(
                "fork-session: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let v: Value = serde_json::from_slice(&out.stdout)?;
        v["sessionId"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| anyhow!("fork-session: no sessionId"))
    }

    async fn fork_register<N: NodeApi>(
        &self,
        n: &N,
        b: &Value,
        cwd: &Path,
        title: &str,
        prompt: &str,
        labels: Value,
    ) -> Result<Forked> {
        let sid = self
            .native_fork(b["sessionId"].as_str().unwrap_or_default(), cwd)
            .await?;
        let mut over = self.cfg.session_config(cwd, title);
        over.as_object_mut().unwrap().remove("provider");
        let a = n.resume_agent(&sid, over).await?;
        let id = a["id"]
            .as_str()
            .ok_or_else(|| anyhow!("resume: no id"))?
            .to_string();
        if let Err(e) = n.update_agent(&id, None, labels).await {
            tracing::warn!("label {id}: {e}");
        }
        n.send_message(&id, &prompt.replace("{{AGENT_ID}}", &id))
            .await?;
        Ok(Forked {
            agent_id: id,
            session_id: sid,
            cold: false,
        })
    }

    /// `fork.mjs fork <title> <prompt>`, with a cold-create fallback.
    pub async fn fork_worker<N: NodeApi>(
        &self,
        n: &N,
        title: &str,
        prompt: &str,
        labels: Value,
    ) -> Result<Forked> {
        let _g = self.lock.lock().await;
        let cwd = self.cwd(n).await;
        let forked = match self.ensure_base_locked(n, false).await {
            Ok(mut b) => match self
                .fork_register(n, &b, &cwd, title, prompt, labels.clone())
                .await
            {
                Ok(f) => {
                    b["warmAt"] = now_ms().into();
                    let _ = write_atomic(&self.cfg.base_json(), &b);
                    Some(f)
                }
                Err(e) => {
                    tracing::warn!("native fork failed, creating cold: {e}");
                    None
                }
            },
            Err(e) => {
                tracing::warn!("base unavailable, creating cold: {e}");
                None
            }
        };
        if let Some(f) = forked {
            return Ok(f);
        }
        let rundown = std::fs::read_to_string(self.cfg.rundown()).unwrap_or_default();
        let a = n
            .create_agent(self.cfg.session_config(&cwd, title), labels, None)
            .await?;
        let id = a["id"]
            .as_str()
            .ok_or_else(|| anyhow!("create: no id"))?
            .to_string();
        let first = format!(
            "{rundown}\n\n---\n\n{}",
            prompt.replace("{{AGENT_ID}}", &id)
        );
        n.send_message(&id, &first).await?;
        let sid = a["persistence"]["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        Ok(Forked {
            agent_id: id,
            session_id: sid,
            cold: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::node_link::fake::FakeNode;
    use super::*;

    fn cfg(dir: &Path) -> ForkCfg {
        ForkCfg {
            root: dir.into(),
            tools: dir.join("tools"),
            state: dir.join("state"),
            agent_cwd: dir.join("feedback-loop"),
            repo_cwd: dir.into(),
            branch: "main".into(),
            gh_repo: "o/r".into(),
            model: "opus".into(),
            mode_id: "bypassPermissions".into(),
            thinking: "low".into(),
            provider: "claude".into(),
            account: None,
            config_dir: dir.join("claude"),
            node_bin: "/nonexistent-node".into(),
        }
    }

    #[tokio::test]
    async fn cold_fallback_labels_agent() {
        let d = tempdir();
        let n = FakeNode::default();
        let f = Forker::new(cfg(&d));
        std::fs::create_dir_all(d.join("state")).unwrap();
        std::fs::write(d.join("state/rundown.md"), "RUNDOWN").unwrap();
        let out = f
            .fork_worker(
                &n,
                "t",
                "hi {{AGENT_ID}}",
                labels(Some("5"), Some("fa"), false),
            )
            .await;
        let out = out.unwrap();
        assert!(out.cold, "node missing → cold create");
        let calls = n.calls.lock().unwrap();
        let create = calls
            .iter()
            .rev()
            .find(|c| c.0 == "create_agent_request")
            .unwrap();
        assert_eq!(
            create.1["labels"][fl::CREATED_BY_LABEL],
            fl::CREATED_BY_VALUE
        );
        assert_eq!(create.1["labels"][fl::ITEM_LABEL], "5");
        let send = calls
            .iter()
            .rev()
            .find(|c| c.0 == "send_agent_message_request")
            .unwrap();
        assert!(send.1["text"].as_str().unwrap().starts_with("RUNDOWN"));
        assert!(send.1["text"].as_str().unwrap().contains(&out.agent_id));
    }

    pub fn tempdir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("fl-test-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }
}
