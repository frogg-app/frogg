//! People an `@` can name (user-profiles phase 3): the host's `users.directory`, cached per
//! host, matched by name in the composer. Picking a person writes `@Display Name`; once the
//! message is sent, every picked person still named in it gets a `mention.create` (Enter
//! mentions, Tab assigns). `mention.new` pushes for me show as a toast.

use std::cell::Cell;

use frogg_client_core::{DaemonClient, Event};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use crate::state::config::{ns, s};
use crate::state::connection::Conn;
use crate::state::AppState;

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub initials: String,
    pub verified: Vec<String>,
    pub level: String,
    pub active: bool,
    pub quiet: bool,
}

impl Person {
    pub fn of(v: &Value) -> Option<Self> {
        let id = s(v, "userId");
        let name = s(v, "displayName");
        if id.is_empty() || name.trim().is_empty() {
            return None;
        }
        Some(Self {
            id,
            name,
            initials: s(v, "initials"),
            verified: v
                .get("verifiedKinds")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|k| k.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            level: s(v, "level"),
            active: v.get("active") == Some(&Value::Bool(true)),
            quiet: v.get("quietNow") == Some(&Value::Bool(true)),
        })
    }

    /// The menu's second line: "active · Discord ✓" or "quiet hours".
    pub fn sub(&self) -> String {
        let mut parts = Vec::new();
        if self.quiet {
            parts.push("quiet hours".to_owned());
        } else if self.active {
            parts.push("active".to_owned());
        }
        for k in &self.verified {
            let mut c = k.chars();
            let label = c
                .next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default();
            parts.push(format!("{label} ✓"));
        }
        parts.join(" · ")
    }
}

/// How a picked person is named: a mention, or an assignment (Tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Mention,
    Assign,
}

impl Pick {
    pub fn wire(self) -> &'static str {
        match self {
            Pick::Mention => "mention",
            Pick::Assign => "assign",
        }
    }
}

#[derive(Clone, Copy)]
struct Store {
    people: RwSignal<Vec<Person>>,
    me: RwSignal<Option<String>>,
}

thread_local! {
    static STORE: Cell<Option<Store>> = const { Cell::new(None) };
}

fn store() -> Store {
    STORE.with(|c| {
        c.get().unwrap_or_else(|| {
            // A root of its own, kept forever: the first caller is an effect, which disposes
            // whatever it created when it re-runs.
            let owner = crate::state::app_root();
            let st = owner.with(|| Store {
                people: RwSignal::new(Vec::new()),
                me: RwSignal::new(None),
            });
            std::mem::forget(owner);
            c.set(Some(st));
            st
        })
    })
}

/// Everyone the composer may name, minus me (reactive).
pub fn people() -> Vec<Person> {
    let st = store();
    let me = st.me.get();
    st.people
        .get()
        .into_iter()
        .filter(|p| Some(&p.id) != me.as_ref())
        .collect()
}

/// Names starting with `q`, then names with a word starting with it, then containing it.
pub fn match_people(all: &[Person], q: &str, limit: usize) -> Vec<Person> {
    let q = q.to_lowercase();
    let mut scored: Vec<(u8, usize, &Person)> = all
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let n = p.name.to_lowercase();
            let score = if q.is_empty() || n.starts_with(&q) {
                0
            } else if n.split_whitespace().any(|w| w.starts_with(&q)) {
                1
            } else if n.contains(&q) {
                2
            } else {
                return None;
            };
            Some((score, i, p))
        })
        .collect();
    scored.sort_by_key(|(s, i, _)| (*s, *i));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, p)| p.clone())
        .collect()
}

/// The picks still named (`@Name`) in the text being sent, grouped by kind.
pub fn still_named(text: &str, picked: &[(Person, Pick)]) -> Vec<(Pick, Vec<String>)> {
    let mut out: Vec<(Pick, Vec<String>)> = Vec::new();
    for (p, kind) in picked {
        if !text.contains(&format!("@{}", p.name)) {
            continue;
        }
        match out.iter_mut().find(|(k, _)| k == kind) {
            Some((_, ids)) if !ids.contains(&p.id) => ids.push(p.id.clone()),
            Some(_) => {}
            None => out.push((*kind, vec![p.id.clone()])),
        }
    }
    out
}

fn fetch(c: DaemonClient) {
    let st = store();
    if !c.has_feature("userProfilesV3") {
        st.people.set(Vec::new());
        return;
    }
    spawn_local(async move {
        if let Ok(v) = ns(&c, "users.directory.request", json!({})).await {
            st.me.set(
                v.get("selfUserId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            );
            st.people.set(
                v.get("users")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Person::of).collect())
                    .unwrap_or_default(),
            );
        }
    });
}

/// Sends `mention.create` for each group; failures only log (the message itself went).
pub fn notify(agent_id: String, text: String, picked: Vec<(Person, Pick)>) {
    let groups = still_named(&text, &picked);
    if groups.is_empty() {
        return;
    }
    let Ok(c) = crate::state::config::need() else {
        return;
    };
    let excerpt: String = text.chars().take(280).collect();
    spawn_local(async move {
        for (kind, ids) in groups {
            let r = ns(
                &c,
                "mention.create.request",
                json!({ "kind": kind.wire(), "userIds": ids, "sessionId": agent_id, "excerpt": excerpt }),
            )
            .await;
            if let Err(e) = r {
                crate::views::chat::toast_err("Mention not delivered", e);
            }
        }
    });
}

/// Loads the directory on connect, on `profile.changed`, and shows `mention.new` as a toast.
/// Call once from the app root.
pub fn install(app: AppState) {
    let sub = StoredValue::new_local(None::<(DaemonClient, u64)>);
    Effect::new(move |_| {
        if let Some((c, id)) = sub.try_update_value(Option::take).flatten() {
            c.unsubscribe(id);
        }
        let _ = app.hosts.active_id.get();
        store().people.set(Vec::new());
        if app.conn.active_link().conn != Conn::Online {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        fetch(c.clone());
        let cc = c.clone();
        let id = c.subscribe(move |e| {
            let Event::Session(f) = e else { return };
            match f.kind.as_str() {
                "profile.changed" | "device.changed" => fetch(cc.clone()),
                "mention.new" => {
                    let payload = serde_json::from_str::<Value>(f.raw.get())
                        .ok()
                        .and_then(|m| m.get("payload").cloned())
                        .unwrap_or_default();
                    let verb = if s(&payload, "kind") == "assign" {
                        "You were assigned a task"
                    } else {
                        "You were mentioned"
                    };
                    use crate::shell::toast::{Toast, ToastKind};
                    let mut t = Toast::new(ToastKind::Info, verb);
                    let excerpt = s(&payload, "excerpt");
                    if !excerpt.is_empty() {
                        t = t.detail(excerpt);
                    }
                    crate::state::get().toasts.push(t);
                }
                // Phase 4: "continue on <this device>" from another of my devices.
                "handoff" => {
                    let payload = serde_json::from_str::<Value>(f.raw.get())
                        .ok()
                        .and_then(|m| m.get("payload").cloned())
                        .unwrap_or_default();
                    let agent = s(&payload, "agentId");
                    if agent.is_empty() {
                        return;
                    }
                    use crate::shell::toast::{Toast, ToastKind};
                    let from = s(&payload, "fromDeviceName");
                    let t = Toast::new(ToastKind::Info, "Continue here?")
                        .detail(format!("Handed off from {from}"))
                        .action("Open", move || {
                            crate::state::get().ui.open_chat(agent.clone());
                        });
                    crate::state::get().toasts.push(t);
                }
                _ => {}
            }
        });
        sub.set_value(Some((c.clone(), id)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: &str, name: &str) -> Person {
        Person::of(&json!({ "userId": id, "displayName": name, "verifiedKinds": ["discord"] }))
            .unwrap()
    }

    /// The app root's effect builds the store first; its re-run must not dispose the signals.
    #[test]
    fn store_outlives_its_first_caller() {
        let _root = Owner::new();
        let effect = Owner::new();
        effect.with(|| {
            store();
        });
        effect.cleanup();
        assert!(store().me.try_get_untracked().is_some() && people().is_empty());
    }

    #[test]
    fn matches_by_name_rank() {
        let all = vec![
            p("1", "Guido van R."),
            p("2", "Grace Hopper"),
            p("3", "Ada Lovelace"),
        ];
        let m = match_people(&all, "gr", 8);
        assert_eq!(
            m.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            vec!["2"]
        );
        let m = match_people(&all, "lo", 8);
        assert_eq!(m[0].id, "3");
        assert_eq!(match_people(&all, "", 2).len(), 2);
        assert_eq!(all[1].sub(), "Discord ✓");
    }

    #[test]
    fn only_people_still_named_are_notified() {
        let picked = vec![
            (p("1", "Grace Hopper"), Pick::Assign),
            (p("2", "Ada"), Pick::Mention),
            (p("2", "Ada"), Pick::Mention),
        ];
        let g = still_named("thanks @Ada", &picked);
        assert_eq!(g, vec![(Pick::Mention, vec!["2".to_owned()])]);
        let g = still_named("@Grace Hopper retest; cc @Ada", &picked);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0], (Pick::Assign, vec!["1".to_owned()]));
    }
}
