//! Marks a finished or failed session as seen (ui-next `daemon/attention.ts`). The daemon raises
//! `requiresAttention` when a turn ends and keeps it until a client clears it; that flag files a
//! session under "Ready to review" in the list, Inbox and rail counts.

use std::cell::RefCell;
use std::collections::HashSet;

use leptos::task::spawn_local;

use crate::state::agents::Agent;

thread_local! {
    /// Keys with a clear in flight: one request per raised flag, however often we re-render.
    static SENT: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// One key per raised flag, or None when there is nothing this app may clear.
pub fn attention_key(a: &Agent) -> Option<String> {
    if a.requires_attention != Some(true)
        || a.attention_reason.as_deref() == Some("permission")
        || !a.pending_permissions.is_empty()
    {
        return None;
    }
    let ts = a
        .raw
        .get("attentionTimestamp")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    Some(format!("{}|{ts}", a.id))
}

/// Clears this flag once while the request is in flight; a failure retries on the next trigger.
pub fn clear(a: &Agent) -> bool {
    let Some(key) = attention_key(a) else {
        return false;
    };
    if !SENT.with(|s| s.borrow_mut().insert(key.clone())) {
        return false;
    }
    let Some(c) = crate::state::get().conn.client() else {
        SENT.with(|s| s.borrow_mut().remove(&key));
        return false;
    };
    let ids = vec![a.id.clone()];
    spawn_local(async move {
        let _ = c.clear_agent_attention(&ids).await;
        SENT.with(|s| s.borrow_mut().remove(&key));
    });
    true
}

/// True while the app is on screen and focused (visible tab + focused window).
pub fn window_active() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .map(|d| !d.hidden() && d.has_focus().unwrap_or(true))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(v: serde_json::Value) -> Agent {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn keys_only_clearable_flags() {
        let a = agent(
            serde_json::json!({"id":"a","provider":"claude","cwd":"/","status":"idle",
            "requiresAttention":true,"attentionReason":"finished"}),
        );
        assert_eq!(attention_key(&a).as_deref(), Some("a|"));
        let p = agent(
            serde_json::json!({"id":"a","provider":"claude","cwd":"/","status":"idle",
            "requiresAttention":true,"attentionReason":"permission"}),
        );
        assert_eq!(attention_key(&p), None);
        let n = agent(serde_json::json!({"id":"a","provider":"claude","cwd":"/","status":"idle"}));
        assert_eq!(attention_key(&n), None);
    }
}
