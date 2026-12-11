//! Triage agents on the daemon: booting them in the shared workspace, steering them, and archiving
//! idle ones and stray workspaces.

use frogg_protocol::inbound;
use serde_json::{json, Value};

use crate::ctx::Ctx;
use crate::ledger::has;
use crate::triage::agent_name;

pub const TRIAGE_ROLE: &str = "discord-triage";

pub fn is_triage(a: &Value) -> bool {
    a["labels"]["role"] == TRIAGE_ROLE
        || a["title"]
            .as_str()
            .is_some_and(|t| t.starts_with("Discord triage"))
}

/// Agents with a live child (a worker or mockup agent they spawned, labelled
/// `frogg.parent-agent-id`). Archiving cascades to children, so these must not be reaped, and an
/// idle parent waiting on one has not stalled.
pub fn busy_parents(all: &[Value]) -> std::collections::HashSet<String> {
    all.iter()
        .filter(|a| {
            !has(&a["archivedAt"])
                && matches!(a["status"].as_str(), Some("running" | "initializing"))
        })
        .filter_map(|a| a["labels"]["frogg.parent-agent-id"].as_str())
        .map(str::to_owned)
        .collect()
}

impl Ctx {
    /// Sends relay prompts in order, one per author run.
    pub(crate) async fn steer_prompts(
        &self,
        agent_id: &str,
        list: &[crate::relay::Prompt],
    ) -> Result<(), String> {
        for p in list {
            self.steer_as(agent_id, &p.text, &p.images, p.on_behalf_of.as_ref())
                .await?;
        }
        Ok(())
    }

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

    /// Whether the daemon stamps relayed authors; false when it can't be reached.
    pub(crate) async fn relays(&self) -> bool {
        self.daemon().await.map(|d| d.relays()).unwrap_or(false)
    }

    /// Boots a triage agent in the shared "Discord triage" workspace.
    pub async fn spawn(
        &self,
        prompt: &str,
        topic: Option<&str>,
        images: &[Value],
        on_behalf_of: Option<&Value>,
    ) -> Result<Value, String> {
        let on_behalf_of: Option<inbound::CreateAgentRequestOnBehalfOf> =
            on_behalf_of.and_then(|v| serde_json::from_value(v.clone()).ok());
        let d = self.daemon().await?;
        let mention = regex::Regex::new(r"<@!?\d+>").unwrap();
        let first = topic.unwrap_or("").split('\n').next().unwrap_or("");
        let short = crate::cards::cut(mention.replace_all(first, "").trim(), 40);
        let a = &self.settings.agent;
        let mut labels = serde_json::Map::new();
        labels.insert("role".into(), json!(TRIAGE_ROLE));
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
                provider_account_id: self.settings.provider_account_id(),
                feature_values: None,
                title: Some(json!(if short.is_empty() {
                    "Discord triage".to_owned()
                } else {
                    agent_name(&short)
                })),
                provider_options: None,
                tool_policy: None,
                system_prompt: None,
                mcp_servers: None,
            },
            env: None,
            workspace_id: workspace,
            caller_agent_id: None,
            on_behalf_of: on_behalf_of.clone(),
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
                let _ = d.set_workspace_title(&w, "Discord triage").await;
            }
        }
        Ok(agent)
    }

    pub(crate) async fn steer(
        &self,
        agent_id: &str,
        text: &str,
        images: &[Value],
    ) -> Result<(), String> {
        self.steer_as(agent_id, text, images, None).await
    }

    /// `steer`, stamped with the relayed author when given.
    pub(crate) async fn steer_as(
        &self,
        agent_id: &str,
        text: &str,
        images: &[Value],
        on_behalf_of: Option<&Value>,
    ) -> Result<(), String> {
        let d = self.daemon().await?;
        match d.steer(agent_id, text, images, on_behalf_of).await {
            Ok(()) => Ok(()),
            Err(e) if !images.is_empty() => {
                eprintln!("steer {agent_id} with images: {e}; sending text only");
                d.steer(agent_id, text, &[], on_behalf_of).await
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
            let busy = busy_parents(&all);
            for a in all {
                let parent_busy = a["id"].as_str().is_some_and(|id| busy.contains(id));
                if is_triage(&a) && !has(&a["archivedAt"]) && a["status"] == "idle" && !parent_busy
                {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_parents_are_live_childrens_parents() {
        let all = vec![
            json!({ "id": "w1", "status": "running", "labels": { "frogg.parent-agent-id": "p1" }, "archivedAt": null }),
            json!({ "id": "w2", "status": "idle", "labels": { "frogg.parent-agent-id": "p2" }, "archivedAt": null }),
            json!({ "id": "w3", "status": "running", "labels": { "frogg.parent-agent-id": "p3" }, "archivedAt": "x" }),
        ];
        let b = busy_parents(&all);
        assert!(b.contains("p1"));
        assert!(!b.contains("p2") && !b.contains("p3"));
    }
}
