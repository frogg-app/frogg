//! Voice callers: agents in native voice mode, as Node's `voiceCallerContexts` and
//! `voiceSpeakHandlers` (websocket-server.ts). A voice caller's MCP tool session lists
//! `speak` and keeps child cwds on the caller's own (`allowCustomCwd: false`).
//!
//! The agent's `speak` reaches voice mode two ways: the MCP call itself, and the
//! `tool_call` frame the turn watcher sees. Whichever arrives first plays the text; the
//! other waits for that playback instead of playing it again.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::watch;

pub type SpeakFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// How long one side's speak waits to be matched by the other.
const MATCH_WINDOW: Duration = Duration::from_secs(300);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Mcp,
    Frame,
}

struct Pending {
    text: String,
    at: Instant,
    seen_by: Source,
    done: watch::Receiver<bool>,
}

struct Caller {
    /// Distinguishes a re-registration so a stale unregister leaves the new one.
    token: u64,
    speak: SpeakFn,
    pending: Vec<Pending>,
}

fn registry() -> &'static Mutex<HashMap<String, Caller>> {
    static REG: OnceLock<Mutex<HashMap<String, Caller>>> = OnceLock::new();
    REG.get_or_init(Mutex::default)
}

/// `registerVoiceSpeakHandler` + `registerVoiceCallerContext`. Returns the token
/// [`unregister`] takes.
pub fn register(agent_id: &str, speak: SpeakFn) -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    registry().lock().unwrap().insert(
        agent_id.to_owned(),
        Caller {
            token,
            speak,
            pending: Vec::new(),
        },
    );
    token
}

pub fn unregister(agent_id: &str, token: u64) {
    let mut reg = registry().lock().unwrap();
    if reg.get(agent_id).is_some_and(|c| c.token == token) {
        reg.remove(agent_id);
    }
}

/// `listVoiceCallerIds`.
pub fn ids() -> Vec<String> {
    let mut ids: Vec<String> = registry().lock().unwrap().keys().cloned().collect();
    ids.sort();
    ids
}

pub fn is_caller(agent_id: &str) -> bool {
    registry().lock().unwrap().contains_key(agent_id)
}

/// The voice context's `allowCustomCwd: false`: a requested cwd falls back to the
/// caller's own.
pub fn locks_cwd(caller: Option<&str>) -> bool {
    caller.is_some_and(is_caller)
}

/// Speaks `text` for `agent_id` and resolves once it has played (or was already played
/// by the other source). None: the agent is not a voice caller.
pub fn speak(
    agent_id: &str,
    text: &str,
    source: Source,
) -> Option<Pin<Box<dyn Future<Output = ()> + Send>>> {
    let mut reg = registry().lock().unwrap();
    let caller = reg.get_mut(agent_id)?;
    let now = Instant::now();
    caller
        .pending
        .retain(|p| now.duration_since(p.at) < MATCH_WINDOW);
    if let Some(i) = caller
        .pending
        .iter()
        .position(|p| p.text == text && p.seen_by != source)
    {
        let mut done = caller.pending.remove(i).done;
        return Some(Box::pin(async move {
            let _ = done.wait_for(|d| *d).await;
        }));
    }
    let (tx, rx) = watch::channel(false);
    caller.pending.push(Pending {
        text: text.to_owned(),
        at: now,
        seen_by: source,
        done: rx,
    });
    let play = (caller.speak)(text.to_owned());
    Some(Box::pin(async move {
        play.await;
        let _ = tx.send(true);
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn counter() -> (Arc<AtomicUsize>, SpeakFn) {
        let n = Arc::new(AtomicUsize::new(0));
        let m = n.clone();
        let f: SpeakFn = Arc::new(move |_| {
            m.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        });
        (n, f)
    }

    #[tokio::test]
    async fn plays_once_across_mcp_and_frame() {
        let id = uuid::Uuid::new_v4().to_string();
        let (n, f) = counter();
        let token = register(&id, f);
        assert!(is_caller(&id) && locks_cwd(Some(&id)) && ids().contains(&id));
        speak(&id, "hi", Source::Frame).unwrap().await;
        speak(&id, "hi", Source::Mcp).unwrap().await;
        assert_eq!(n.load(Ordering::SeqCst), 1);
        // Same text again from the same side plays again.
        speak(&id, "hi", Source::Mcp).unwrap().await;
        speak(&id, "hi", Source::Mcp).unwrap().await;
        assert_eq!(n.load(Ordering::SeqCst), 3);
        unregister(&id, token + 1_000_000);
        assert!(is_caller(&id));
        unregister(&id, token);
        assert!(!is_caller(&id) && !locks_cwd(Some(&id)) && !locks_cwd(None));
        assert!(speak(&id, "hi", Source::Mcp).is_none());
    }
}
