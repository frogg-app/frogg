//! Archiving a chat also archives its conversation in the provider's own store, where the
//! provider's app lists it (`syncNativeArchiveState`): Codex and OpenCode.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::workspace::{cut_links, link_session};
use super::{provider, Agent, Hub, Provider, State, Value};

/// How many archives run at once: each may start a process of the provider.
static RUNNING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Where an agent's conversation stands in the provider's store.
#[derive(Default)]
pub(super) struct NativeArchive {
    /// The agent is archived, so an archive that still waits may go ahead.
    wanted: AtomicBool,
    /// The agent was unarchived and its conversation was not yet.
    restore: AtomicBool,
    order: tokio::sync::Mutex<()>,
}

/// A conversation: its provider and its handle.
type Conversation = (Arc<dyn Provider>, Value);

/// The agent's provider and the handle of its conversation, once it has one.
fn conversation(hub: &Hub, agent: &Agent) -> Option<Conversation> {
    let handle = Hub::history_handle(agent)?;
    let session = handle["sessionId"].as_str().unwrap_or("");
    if provider::resume_id(Some(&handle), session).is_empty() {
        return None;
    }
    Some((hub.provider_of(agent)?, handle))
}

impl Hub {
    /// The conversations the agent's clean cuts ended, latest first. One that another chat
    /// holds now is left to that chat.
    pub(super) fn earlier_conversations(&self, state: &State, agent: &Agent) -> Vec<Conversation> {
        let own = agent.record.get("persistence");
        let own = own.and_then(|p| p.get("sessionId")?.as_str());
        let mut seen: HashSet<String> = own.map(str::to_owned).into_iter().collect();
        let links = cut_links(&agent.record).iter().rev();
        // Nothing was said in a session whose summary was carried over.
        let links = links.filter(|link| link["reusedSummary"] != true);
        links
            .filter_map(|link| {
                let (name, session, handle) = link_session(&agent.record, link)?;
                let started = !provider::resume_id(Some(&handle), &session).is_empty();
                let free = started
                    && seen.insert(session.clone())
                    && Self::holder_in(state, &name, &session).is_none();
                Some((self.provider(&name).filter(|_| free)?, handle))
            })
            .collect()
    }

    /// Closes the session of an agent being archived, then archives its conversation and the
    /// `earlier` ones it continues. The agent is archived either way.
    pub(super) fn archive_native(&self, agent: &Agent, earlier: Vec<Conversation>) {
        let current = conversation(self, agent);
        if current.is_none() && earlier.is_empty() {
            return self.release(agent);
        }
        let live = self.provider_of(agent);
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let native = agent.native.clone();
        native.wanted.store(true, Ordering::SeqCst);
        let id = agent.str("id").unwrap_or("").to_string();
        tokio::spawn(async move {
            let _order = native.order.lock().await;
            if let Some(live) = live {
                if let Err(error) = live.close(&id).await {
                    tracing::debug!(agent = %id, %error, "provider close failed");
                }
            }
            let _running = RUNNING.acquire().await;
            for (provider, handle) in current.into_iter().chain(earlier) {
                if !native.wanted.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(archived) = provider.archive_native(handle, true) {
                    if let Err(error) = archived.await {
                        tracing::warn!(agent = %id, %error, "the conversation stays unarchived in the provider");
                    }
                }
            }
        });
    }

    /// Notes that an agent is unarchived. [`Hub::restore_native`] does the rest, at the latest
    /// before its next turn.
    pub(super) fn unarchive_native(agent: &Agent) {
        agent.native.wanted.store(false, Ordering::SeqCst);
        agent.native.restore.store(true, Ordering::SeqCst);
    }

    /// Unarchives the conversation of an agent that was unarchived, if that is still to do.
    pub(super) async fn restore_native(&self, id: &str) -> Result<(), String> {
        let (native, found, earlier) = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return Ok(());
            };
            let earlier = self.earlier_conversations(&state, agent);
            (agent.native.clone(), conversation(self, agent), earlier)
        };
        let _order = native.order.lock().await;
        if !native.restore.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        if let Some(restored) = found.and_then(|(p, handle)| p.archive_native(handle, false)) {
            restored.await.map_err(|error| {
                native.restore.store(true, Ordering::SeqCst);
                format!("The conversation could not be unarchived: {error}")
            })?;
        }
        // The chat goes on without the ones before it.
        for (provider, handle) in earlier {
            if let Some(Err(error)) = match provider.archive_native(handle, false) {
                Some(restored) => Some(restored.await),
                None => None,
            } {
                tracing::warn!(agent = %id, %error, "an earlier conversation stays archived in the provider");
            }
        }
        Ok(())
    }

    /// Unarchives an agent's conversation ahead of the agent itself. On an error the agent
    /// stays archived.
    pub(super) async fn restore_archived(&self, id: &str) -> Result<(), String> {
        {
            let state = self.state.lock().unwrap();
            match state.agents.get(id) {
                Some(agent) if agent.is_archived() => Self::unarchive_native(agent),
                _ => return Ok(()),
            }
        }
        let restored = self.restore_native(id).await;
        if restored.is_err() {
            if let Some(agent) = self.state.lock().unwrap().agents.get(id) {
                agent.native.restore.store(false, Ordering::SeqCst);
                agent.native.wanted.store(true, Ordering::SeqCst);
            }
        }
        restored
    }
}
