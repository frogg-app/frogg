//! Provider sign-in account names per host, for the session list's subtitle (#217). Agents carry
//! `providerAccountId` (COMPAT perAgentProviderAccounts); the names come from
//! `provider.account.list.request`, read once per host while it is online.

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

/// What a session's account is called when its host does not list it.
pub const UNKNOWN_ACCOUNT: &str = "Unknown account";

/// One host's accounts: `(provider, id) -> name`, plus each provider's active account id.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostAccounts {
    pub names: HashMap<(String, String), String>,
    pub active: HashMap<String, String>,
}

impl HostAccounts {
    /// The account an agent runs under: its pinned id, else the provider's active account.
    /// `None` when the provider has no named sign-ins (one implicit account) or the id is gone.
    pub fn name_for(&self, provider: &str, pinned: Option<&Value>) -> Option<String> {
        let id = match pinned {
            Some(Value::String(id)) => id.clone(),
            // `null` = the primary config dir, which has no user-given name.
            Some(Value::Null) => return None,
            _ => self.active.get(provider)?.clone(),
        };
        self.names
            .get(&(provider.to_owned(), id))
            .filter(|n| !n.eq_ignore_ascii_case("default") && !n.starts_with("__"))
            .cloned()
    }

    /// Whether an agent is pinned to an account this host does not list.
    pub fn is_unknown(&self, provider: &str, pinned: Option<&Value>) -> bool {
        pinned.and_then(Value::as_str).is_some_and(|id| {
            !self.names.is_empty()
                && !self
                    .names
                    .contains_key(&(provider.to_owned(), id.to_owned()))
        })
    }

    pub fn from_list(v: &Value) -> Self {
        let mut out = Self::default();
        for a in v["accounts"].as_array().into_iter().flatten() {
            let (Some(p), Some(id)) = (a["provider"].as_str(), a["id"].as_str()) else {
                continue;
            };
            let name = a["name"].as_str().unwrap_or(id).to_owned();
            out.names.insert((p.to_owned(), id.to_owned()), name);
            if a["isActive"].as_bool() == Some(true) {
                out.active.insert(p.to_owned(), id.to_owned());
            }
        }
        out
    }
}

thread_local! {
    // Arc: not owned by whichever row first asked, so it outlives list rebuilds.
    static STORE: ArcRwSignal<HashMap<String, HostAccounts>> = ArcRwSignal::new(HashMap::new());
    static ASKED: std::cell::RefCell<HashSet<String>> = Default::default();
}

fn store() -> ArcRwSignal<HashMap<String, HostAccounts>> {
    STORE.with(Clone::clone)
}

/// A host's accounts (reactive); asks the host once when first wanted.
pub fn of(host_id: &str) -> Option<HostAccounts> {
    let s = store();
    if let Some(h) = s.with(|m| m.get(host_id).cloned()) {
        return Some(h);
    }
    let first = ASKED.with(|a| a.borrow_mut().insert(host_id.to_owned()));
    if first {
        if let Some(c) = crate::state::get().conn.client_of(host_id) {
            if c.has_feature("providerAccounts") {
                let id = host_id.to_owned();
                spawn_local(async move {
                    match c.list_provider_accounts(None).await {
                        Ok(v) => {
                            let v = serde_json::to_value(v).unwrap_or_default();
                            s.update(|m| {
                                m.insert(id, HostAccounts::from_list(&v));
                            });
                        }
                        // Let a later render try again.
                        Err(_) => ASKED.with(|a| {
                            a.borrow_mut().remove(&id);
                        }),
                    }
                });
            }
        } else {
            ASKED.with(|a| a.borrow_mut().remove(host_id));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_follow_pin_then_active() {
        let h = HostAccounts::from_list(&json!({"accounts": [
            {"provider": "claude", "id": "a1", "name": "paz", "isActive": true},
            {"provider": "claude", "id": "a2", "name": "Steve"},
            {"provider": "codex", "id": "c1", "name": "default", "isActive": true},
        ]}));
        assert_eq!(h.name_for("claude", None).as_deref(), Some("paz"));
        assert_eq!(
            h.name_for("claude", Some(&json!("a2"))).as_deref(),
            Some("Steve")
        );
        assert_eq!(h.name_for("claude", Some(&Value::Null)), None);
        assert_eq!(h.name_for("codex", None), None);
        assert_eq!(h.name_for("gemini", None), None);
        assert!(h.is_unknown("claude", Some(&json!("hidden"))));
        assert!(!h.is_unknown("claude", Some(&json!("a2"))));
        assert!(!h.is_unknown("claude", None));
        assert!(!HostAccounts::default().is_unknown("claude", Some(&json!("hidden"))));
    }
}
