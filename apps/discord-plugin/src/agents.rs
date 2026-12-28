//! Triage agents on the daemon: booting them in the shared workspace, steering them, and archiving
//! idle ones and stray workspaces.

use frogg_protocol::inbound;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::ledger::has;
use crate::triage::agent_name;

pub const TRIAGE_ROLE: &str = "discord-triage";
/// What the daemon stamps on agents made over its plugin API. These are made over the WebSocket, so
/// they carry it themselves: clients then list them in the plugin's Sessions tab.
const CREATED_BY_LABEL: &str = "frogg.createdBy";
const CREATED_BY: &str = "plugin:frogg.discord";

pub fn is_triage(a: &Value) -> bool {
    a["labels"]["role"] == TRIAGE_ROLE
        || a["title"]
            .as_str()
            .is_some_and(|t| t.starts_with("Discord triage"))
}

impl Ctx {
    /// Brings the agents' checkout up to `origin/<branch>` (detached) when `repoRefresh` is on,
    /// so new agents read the current agent brief and wrapper. Failures are logged, never fatal.
    pub(crate) async fn refresh_repo(&self) {
        let Some(branch) = &self.settings.repo_refresh else {
            return;
        };
        let repo = &self.settings.repo;
        let target = format!("origin/{branch}");
        for args in [
            vec!["-C", repo, "fetch", "-q", "origin", branch],
            vec!["-C", repo, "checkout", "-q", "--detach", &target],
        ] {
            let out = tokio::process::Command::new("git")
                .args(&args)
                .stdin(std::process::Stdio::null())
                .output()
                .await;
            match out {
                Ok(o) if o.status.success() => {}
                Ok(o) => {
                    eprintln!(
                        "repo refresh: git {}: {}",
                        args[2],
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                    return;
                }
                Err(e) => {
                    eprintln!("repo refresh: git: {e}");
                    return;
                }
            }
        }
    }

    /// Boots a triage agent in the shared workspace, titled with the bot's name.
    pub async fn spawn(
        &self,
        prompt: &str,
        topic: Option<&str>,
        images: &[Value],
        on_behalf_of: Option<Value>,
    ) -> Result<Value, String> {
        let d = self.daemon().await?;
        let bot = self.bot_name().await;
        let mention = regex::Regex::new(r"<@!?\d+>").unwrap();
        let first = topic.unwrap_or("").split('\n').next().unwrap_or("");
        let short = crate::cards::cut(mention.replace_all(first, "").trim(), 40);
        let a = &self.settings.agent;
        let mut labels = serde_json::Map::new();
        labels.insert("role".into(), json!(TRIAGE_ROLE));
        labels.insert(CREATED_BY_LABEL.into(), json!(CREATED_BY));
        let ws = self.store.load()?.workspace_id;
        let images: Option<Vec<inbound::CreateAgentRequestImagesItem>> =
            (!images.is_empty()).then(|| {
                images
                    .iter()
                    .map(|i| inbound::CreateAgentRequestImagesItem {
                        data: i["data"].as_str().unwrap_or_default().to_owned(),
                        mime_type: i["mimeType"].as_str().unwrap_or_default().to_owned(),
                    })
                    .collect()
            });
        let make = |workspace: Option<String>| inbound::CreateAgentRequest {
            config: inbound::CreateAgentRequestConfig {
                provider: a.provider.clone(),
                cwd: self.settings.repo.clone(),
                mode_id: Some(a.mode_id.clone()),
                model: Some(a.model.clone()),
                thinking_option_id: Some(a.thinking_option_id.clone()),
                provider_account_id: self.settings.provider_account_id().map(Some),
                feature_values: None,
                title: Some(json!(if short.is_empty() {
                    bot.clone()
                } else {
                    agent_name(&bot, &short)
                })),
                provider_options: None,
                tool_policy: None,
                system_prompt: None,
                mcp_servers: None,
            },
            env: self
                .settings
                .channel_id
                .as_ref()
                .map(|c| json!({ crate::config::LANE_ENV: c })),
            workspace_id: workspace,
            caller_agent_id: None,
            on_behalf_of: on_behalf_of
                .as_ref()
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            worktree_name: None,
            initial_prompt: Some(prompt.to_owned()),
            client_message_id: None,
            output_schema: None,
            images: images.clone(),
            attachments: None,
            git: None,
            worktree: None,
            auto_archive: None,
            labels: Some(Value::Object(labels.clone())),
            request_id: String::new(),
        };
        // Every triage agent shares one workspace; if it is gone, make a fresh one.
        let agent = match &ws {
            Some(w) => match d.create_agent(&make(Some(w.clone()))).await {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("workspace {w}: {e}; making a new one");
                    d.create_agent(&make(None)).await?
                }
            },
            None => d.create_agent(&make(None)).await?,
        };
        if let Some(w) = agent["workspaceId"].as_str() {
            if Some(w) != ws.as_deref() {
                let w = w.to_owned();
                let w2 = w.clone();
                self.store.mutate(move |s| s.workspace_id = Some(w2))?;
                let _ = d.set_workspace_title(&w, &bot).await;
            }
        }
        Ok(agent)
    }

    pub(crate) async fn steer(
        &self,
        agent_id: &str,
        text: &str,
        images: &[Value],
        on_behalf_of: Option<&Value>,
    ) -> Result<(), String> {
        let d = self.daemon().await?;
        match d.steer(agent_id, text, images, on_behalf_of).await {
            Ok(()) => Ok(()),
            Err(e) if !images.is_empty() || on_behalf_of.is_some() => {
                eprintln!("steer {agent_id} with images/metadata: {e}; sending text only");
                d.steer(agent_id, text, &[], None).await
            }
            Err(e) => Err(e),
        }
    }

    /// The agent's status ("running", "idle", …; "archived" when archived), or `None` if gone.
    pub async fn agent_status(&self, id: &str) -> Option<String> {
        let d = self.daemon().await.ok()?;
        let a = d.fetch_agent(id).await.ok()??;
        if has(&a["archivedAt"]) {
            return Some("archived".into());
        }
        a["status"].as_str().map(str::to_owned)
    }

    /// Finished triage agents hold a provider process each. Archive them: a new message to an
    /// archived agent resumes it with its context.
    pub async fn reap_idle(&self) {
        let r: Result<(), String> = async {
            let d = self.daemon().await?;
            let all = d.fetch_agents().await?;
            let busy = crate::watchdog::busy_parents(&all);
            for a in all {
                if crate::watchdog::reapable(&a, &busy) {
                    if let Some(id) = a["id"].as_str() {
                        d.archive_agent(id).await?;
                    }
                }
            }
            self.reap_workspaces(&d).await
        }
        .await;
        if let Err(e) = r {
            eprintln!("reap: {e}");
        }
    }

    /// Older dispatch made a workspace per agent on the triage checkout. Archive every one but the
    /// shared workspace once nothing in it is running.
    async fn reap_workspaces(&self, d: &crate::daemon::Daemon) -> Result<(), String> {
        let Some(keep) = self.store.load()?.workspace_id else {
            return Ok(());
        };
        let cwd = &self.settings.repo;
        let busy: std::collections::HashSet<String> = d
            .fetch_agents()
            .await?
            .iter()
            .filter(|a| {
                !has(&a["archivedAt"])
                    && ((a["status"] != "idle" && a["status"] != "closed") || !is_triage(a))
            })
            .filter_map(|a| a["workspaceId"].as_str().map(str::to_owned))
            .collect();
        for w in d.fetch_workspaces().await? {
            let id = w["id"].as_str().unwrap_or_default();
            if w["workspaceDirectory"].as_str() != Some(cwd.as_str())
                || id == keep
                || has(&w["archivedAt"])
                || busy.contains(id)
            {
                continue;
            }
            if let Err(e) = d.archive_workspace(id).await {
                eprintln!("reap {id}: {e}");
            }
        }
        Ok(())
    }
}
