//! Archiving a chat also archives its conversation in the provider's own store, where the
//! provider's app lists it (`syncNativeArchiveState`): Codex and OpenCode.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{provider, Agent, Hub, Provider, Value};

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

/// The agent's provider and the handle of its conversation, once it has one.
fn conversation(hub: &Hub, agent: &Agent) -> Option<(Arc<dyn Provider>, Value)> {
    let handle = Hub::history_handle(agent)?;
    let session = handle["sessionId"].as_str().unwrap_or("");
    if provider::resume_id(Some(&handle), session).is_empty() {
        return None;
    }
    Some((hub.provider_of(agent)?, handle))
}

impl Hub {
    /// Closes the session of an agent being archived, then archives its conversation. The
    /// agent is archived either way.
    pub(super) fn archive_native(&self, agent: &Agent) {
        let Some((provider, handle)) = conversation(self, agent) else {
            return self.release(agent);
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let native = agent.native.clone();
        native.wanted.store(true, Ordering::SeqCst);
        let id = agent.str("id").unwrap_or("").to_string();
        tokio::spawn(async move {
            let _order = native.order.lock().await;
            if let Err(error) = provider.close(&id).await {
                tracing::debug!(agent = %id, %error, "provider close failed");
            }
            let _running = RUNNING.acquire().await;
            if !native.wanted.load(Ordering::SeqCst) {
                return;
            }
            if let Some(archived) = provider.archive_native(handle, true) {
                if let Err(error) = archived.await {
                    tracing::warn!(agent = %id, %error, "the conversation stays unarchived in the provider");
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
        let (native, found) = {
            let state = self.state.lock().unwrap();
            let Some(agent) = state.agents.get(id) else {
                return Ok(());
            };
            (agent.native.clone(), conversation(self, agent))
        };
        let _order = native.order.lock().await;
        if !native.restore.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let Some(restored) = found.and_then(|(p, handle)| p.archive_native(handle, false)) else {
            return Ok(());
        };
        restored.await.map_err(|error| {
            native.restore.store(true, Ordering::SeqCst);
            format!("The conversation could not be unarchived: {error}")
        })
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
