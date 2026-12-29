//! Side chats: a throwaway fork of a session, for a question about its task while that goes on.
//! The client shows one in a floating window and deletes it when the window closes.
//!
//! A side chat is an `internal` agent (so nothing lists, resumes or announces it) that names its
//! session in the [`LABEL`] label. Its conversation is a real fork where the provider can make
//! one ([`Provider::fork`]); otherwise the chat so far goes along as text. The first prompt says
//! what the chat is for. Deleting it also deletes the provider's copy ([`Provider::forget`]).

use std::sync::Arc;

use serde_json::{json, Map, Value};

use super::{now, provider, session_frame, Agent, ConnRef, Hub, Provider};

/// The session a side chat was opened from.
pub const LABEL: &str = "frogg.side-chat-of";

const OPEN: &str = "<side-chat>";
const NOTE: &str = "<side-chat>
This is a side chat: a copy of the main session's conversation, opened while that session goes on
with its task. The user wants to ask about that work, or have something very short done.

- The main session owns the task. Do not carry on with it here, and do not wait for or manage the
  commands and sub-agents it started.
- Only change files, commit or run anything long if the user asks for it in this chat. The main
  session works in the same folder.
- The copy ends where this chat was opened, and the main session may be further by now. Read the
  files for how things are.
- Keep answers short. This chat is deleted when the user closes it.
</side-chat>";

/// One nobody closed (a client that never came back) goes after this long without a message.
const MAX_IDLE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The session a side chat belongs to; None for any other agent.
pub(super) fn parent_of(record: &Map<String, Value>) -> Option<&str> {
    record.get("labels")?.get(LABEL)?.as_str()
}

/// The first prompt of a side chat, with what the chat is and, without a fork, the conversation.
pub(super) fn first_prompt(prompt: &str, context: Option<&str>) -> String {
    let context = context.map(|c| format!("\n\n{c}")).unwrap_or_default();
    // A command has to come first to be one.
    if prompt.trim_start().starts_with('/') {
        return format!("{prompt}\n\n{NOTE}{context}");
    }
    format!("{NOTE}{context}\n\n{prompt}")
}

/// Leaves out the main session's part of a side chat's history: it starts at its own first prompt.
pub(super) fn own_history(items: &mut Vec<Value>) {
    let first = items.iter().rposition(|i| {
        i["type"] == "user_message" && i["text"].as_str().is_some_and(|t| t.contains(OPEN))
    });
    items.drain(..first.unwrap_or(items.len()));
}

impl Hub {
    /// `agent.side_chat.open.request`.
    pub(super) async fn open_side_chat(self: &Arc<Self>, message: &Value, conn: &ConnRef) -> Value {
        let key = message["agentId"].as_str().unwrap_or("");
        let (agent, project, error) = match self.start_side_chat(key).await {
            Ok(id) => {
                // Its updates only go to who looks at it.
                conn.lock().unwrap().viewed.insert(id.clone());
                let state = self.state.lock().unwrap();
                match state.agents.get(&id) {
                    Some(agent) => (
                        self.snapshot(agent),
                        Self::placement(agent, &self.registry()).unwrap_or(Value::Null),
                        Value::Null,
                    ),
                    None => (Value::Null, Value::Null, json!("The session was closed")),
                }
            }
            Err(error) => (Value::Null, Value::Null, json!(error)),
        };
        session_frame(
            json!({ "type": "agent.side_chat.open.response", "payload": {
                "requestId": message["requestId"], "agentId": key,
                "agent": agent, "project": project, "error": error,
            }}),
        )
    }

    async fn start_side_chat(self: &Arc<Self>, key: &str) -> Result<String, String> {
        let (parent, provider, input) = {
            let state = self.state.lock().unwrap();
            let id = Self::resolve(&state, key)?;
            let agent = &state.agents[&id];
            if parent_of(&agent.record).is_some() {
                return Err("This is a side chat already".into());
            }
            if agent.is_archived() {
                return Err("The session is archived".into());
            }
            let provider = self
                .provider_of(agent)
                .ok_or("The session's provider is not available")?;
            (id.clone(), provider, self.launch_input(agent, &id))
        };
        let forked = if input.resume_id().is_empty() {
            Err("nothing was said yet".to_string())
        } else {
            provider.fork(&input).await
        };
        let context = match &forked {
            Ok(_) => None,
            Err(reason) => {
                tracing::debug!(agent = %parent, %reason, "a side chat takes the chat as text");
                self.ensure_history(&parent).await;
                let request = json!({ "agentId": parent });
                let reply = self.fork_context(&request, "");
                let text = reply["payload"]["attachment"]["text"].as_str();
                text.map(str::to_owned)
            }
        };
        let id = uuid::Uuid::new_v4().to_string();
        let closed = {
            let mut state = self.state.lock().unwrap();
            let main = state.agents.get(&parent).filter(|a| !a.is_archived());
            match main.map(|main| side_agent(&id, &parent, main, &*provider, forked.as_ref().ok()))
            {
                Some(mut agent) => {
                    agent.side_context = context;
                    self.persist(&agent);
                    state.agents.insert(id.clone(), agent);
                    false
                }
                None => true,
            }
        };
        if closed {
            if let Ok(handle) = forked {
                let _ = provider.forget(handle).await;
            }
            return Err("The session was closed".into());
        }
        Ok(id)
    }

    /// Ends a deleted side chat's process, then deletes its conversation from the provider's
    /// store: the process would write it again.
    pub(super) fn erase(&self, agent: &Agent) {
        let (Some(provider), Some(id)) =
            (self.provider_of(agent), agent.str("id").map(str::to_owned))
        else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let account = agent
            .record
            .get("config")
            .and_then(|c| c.get("providerAccountId"))
            .cloned();
        let mut handles: Vec<Value> = provider.persistence_handle(&id).into_iter().collect();
        if let Some(stored) = agent.record.get("persistence").filter(|p| p.is_object()) {
            if handles
                .iter()
                .all(|h| h["sessionId"] != stored["sessionId"])
            {
                handles.push(stored.clone());
            }
        }
        tokio::spawn(async move {
            if let Err(error) = provider.close(&id).await {
                tracing::debug!(agent = %id, %error, "provider close failed");
            }
            for handle in handles {
                let handle = provider::with_account(handle, account.as_ref());
                if let Err(error) = provider.forget(handle).await {
                    tracing::warn!(agent = %id, %error, "a side chat's conversation stays on disk");
                }
            }
        });
    }

    fn delete_side_chats(&self, gone: impl Fn(&str, &Agent) -> bool) {
        let ids: Vec<String> = {
            let state = self.state.lock().unwrap();
            let side = state.agents.iter();
            side.filter(|(_, a)| parent_of(&a.record).is_some_and(|parent| gone(parent, a)))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            if let Err(error) = self.delete(&id) {
                tracing::debug!(agent = %id, %error, "could not delete a side chat");
            }
        }
    }

    /// A session's side chats go when it is deleted or archived.
    pub(super) fn close_side_chats(&self, session: &str) {
        self.delete_side_chats(|parent, _| parent == session);
    }

    /// Deletes the side chats no client came back to.
    pub fn sweep_side_chats(&self, now_ms: i64) {
        self.delete_side_chats(|_, agent| {
            let last = agent.str("lastActivityAt");
            let last = last.and_then(super::idle::parse_iso_ms).unwrap_or(0);
            !agent.is_working() && now_ms - last > MAX_IDLE_MS
        });
    }
}

/// A side chat of `main`, set up as that is now. `forked` is its copy of the conversation.
fn side_agent(
    id: &str,
    parent: &str,
    main: &Agent,
    provider: &dyn Provider,
    forked: Option<&Value>,
) -> Agent {
    let at = now();
    let mut record = Map::new();
    for key in ["provider", "cwd", "workspaceId", "lastModeId", "config"] {
        if let Some(value) = main.record.get(key) {
            record.insert(key.into(), value.clone());
        }
    }
    record.insert("id".into(), json!(id));
    for key in ["createdAt", "updatedAt", "lastActivityAt"] {
        record.insert(key.into(), json!(at));
    }
    record.insert("lastUserMessageAt".into(), Value::Null);
    record.insert("title".into(), json!("Side chat"));
    record.insert("labels".into(), json!({ LABEL: parent }));
    record.insert("lastStatus".into(), json!("idle"));
    record.insert("internal".into(), json!(true));
    let unstarted = || match provider.assigns_session_id() {
        true => Value::Null,
        false => json!({ "provider": provider.id(), "sessionId": uuid::Uuid::new_v4().to_string(),
                         "metadata": { "cwd": main.str("cwd") } }),
    };
    record.insert(
        "persistence".into(),
        forked.cloned().unwrap_or_else(unstarted),
    );
    let mut agent = Agent::fresh(record);
    agent.env = main.env.clone();
    // The window opens empty: what was said before is the main session's.
    agent.hydrated = true;
    agent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_prompt_carries_the_note_and_history_starts_there() {
        let prompt = first_prompt("why?", None);
        assert!(prompt.starts_with(OPEN) && prompt.ends_with("\n\nwhy?"));
        assert!(first_prompt("/cost", Some("ctx")).starts_with("/cost\n\n<side-chat>"));
        assert!(first_prompt("why?", Some("ctx")).contains("</side-chat>\n\nctx\n\nwhy?"));

        let user = |text: &str| json!({ "type": "user_message", "text": text });
        let reply = json!({ "type": "assistant_message", "text": "because" });
        let mut items = vec![
            user("build it"),
            reply.clone(),
            user(&prompt),
            reply.clone(),
        ];
        own_history(&mut items);
        assert_eq!(items, [user(&prompt), reply.clone()]);
        // Never asked anything: the fork holds only the main session's part.
        let mut items = vec![user("build it"), reply];
        own_history(&mut items);
        assert!(items.is_empty());
    }
}
