//! People an `@` can name (user-profiles phase 3): the host's `users.directory`, cached per
//! host, matched by name in the composer. Picking a person writes `@Display Name`; once the
//! message is sent, every picked person still named in it gets a `mention.create` (Enter
//! mentions, Tab assigns). Devices are named the same way, with or without a profile. A message
//! that starts with one is for them: the agent gets it with the next prompt ([`addressed`]).
//! Mentions of me are announced by `native::alerts::mention`.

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
    /// A device rather than a person; `id` is then its device id.
    pub device: bool,
    /// The device's owner, when it has a profile.
    pub owner: Option<String>,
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
            device: false,
            owner: None,
        })
    }

    pub fn of_device(v: &Value) -> Option<Self> {
        let (id, name) = (s(v, "deviceId"), s(v, "name"));
        if id.is_empty() || name.trim().is_empty() {
            return None;
        }
        Some(Self {
            id,
            name,
            initials: String::new(),
            verified: Vec::new(),
            level: String::new(),
            active: v.get("active") == Some(&Value::Bool(true)),
            quiet: v.get("quietNow") == Some(&Value::Bool(true)),
            device: true,
            owner: Some(s(v, "userName")).filter(|n| !n.is_empty()),
        })
    }

    /// The menu's second line: "active · Discord ✓" or "quiet hours".
    pub fn sub(&self) -> String {
        let mut parts = Vec::new();
        parts.extend(self.owner.clone());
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

/// Who the picks still named (`@Name`) in a text are, for one kind of pick.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub kind: Pick,
    pub users: Vec<String>,
    pub devices: Vec<String>,
}

/// The picks still named (`@Name`) in the text being sent, grouped by kind.
pub fn still_named(text: &str, picked: &[(Person, Pick)]) -> Vec<Named> {
    let text = text.to_lowercase();
    let mut out: Vec<Named> = Vec::new();
    for (p, kind) in picked {
        if !text.contains(&format!("@{}", p.name.to_lowercase())) {
            continue;
        }
        let at = out.iter().position(|n| n.kind == *kind).unwrap_or_else(|| {
            out.push(Named {
                kind: *kind,
                users: Vec::new(),
                devices: Vec::new(),
            });
            out.len() - 1
        });
        let ids = match p.device {
            true => &mut out[at].devices,
            false => &mut out[at].users,
        };
        if !ids.contains(&p.id) {
            ids.push(p.id.clone());
        }
    }
    out
}

/// Who a message is written to: everyone with the name it starts with (`@Steve PC look`), in
/// any case. The longest name wins, so `@Steve PC` is not Steve. Empty for any other text.
pub fn addressed(text: &str, all: &[Person]) -> Vec<Person> {
    let Some(rest) = text.trim_start().strip_prefix('@') else {
        return Vec::new();
    };
    let rest = rest.to_lowercase();
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let starts = |p: &&Person| {
        rest.strip_prefix(&p.name.to_lowercase()).is_some_and(|r| {
            let mut next = r.chars();
            let first = next.next();
            // "@Ada." ends a sentence; "@ada.rs", "@ada-x" and "@ada/x" are something else.
            let joined = matches!(first, Some('.' | '-' | '/' | '\\')) && word(next.next());
            !word(first) && !joined
        })
    };
    let named: Vec<&Person> = all.iter().filter(starts).collect();
    let longest = named.iter().map(|p| p.name.len()).max();
    named
        .into_iter()
        .filter(|p| Some(p.name.len()) == longest)
        .cloned()
        .collect()
}

/// Whether the host holds messages to people back from the agent.
pub fn holds(c: &DaemonClient) -> bool {
    c.has_feature("messageToPeople")
}

/// Everyone a message can be addressed to now: the directory, and who was picked for it.
pub fn reachable(picked: &[(Person, Pick)]) -> Vec<Person> {
    let mut all = untrack(people);
    for (p, _) in picked {
        if !all.iter().any(|a| a.id == p.id) {
            all.push(p.clone());
        }
    }
    all
}

/// The picks, with whoever the text starts by naming when the name was typed out instead. A
/// pick of that name settles which of several it is.
pub fn with_addressed(
    text: &str,
    mut picked: Vec<(Person, Pick)>,
    all: &[Person],
) -> Vec<(Person, Pick)> {
    let to = addressed(text, all);
    if !to.iter().any(|t| picked.iter().any(|(p, _)| p.id == t.id)) {
        picked.extend(to.into_iter().map(|p| (p, Pick::Mention)));
    }
    picked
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
            let list = |k: &str| v.get(k).and_then(Value::as_array).into_iter().flatten();
            let users = list("users").filter_map(Person::of);
            let devices = list("devices").filter_map(Person::of_device);
            st.people.set(users.chain(devices).collect());
        }
    });
}

/// Reads the directory again, as an `@` is typed: a device paired since is not announced, nor is
/// one that connects or leaves.
pub fn refresh() {
    if let Some(c) = crate::state::get().conn.client() {
        fetch(c);
    }
}

/// Sends `mention.create` for each group, on the host the message went to. Call it once the
/// message was accepted: a failure here only shows a toast.
pub fn notify(c: DaemonClient, agent_id: String, text: String, picked: Vec<(Person, Pick)>) {
    let groups = still_named(&text, &picked);
    if groups.is_empty() {
        return;
    }
    let excerpt: String = text.chars().take(280).collect();
    spawn_local(async move {
        for g in groups {
            let r = ns(
                &c,
                "mention.create.request",
                json!({ "kind": g.kind.wire(), "userIds": g.users, "deviceIds": g.devices,
                    "sessionId": agent_id, "excerpt": excerpt }),
            )
            .await;
            if let Err(e) = r {
                crate::views::chat::toast_err("Mention not delivered", e);
            }
        }
    });
}

/// Loads the directory on connect and on `profile.changed`. Call once from the app root.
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
        assert_eq!(g.len(), 1);
        assert_eq!(
            (g[0].kind, &g[0].users),
            (Pick::Mention, &vec!["2".to_owned()])
        );
        let g = still_named("@Grace Hopper retest; cc @Ada", &picked);
        assert_eq!(g.len(), 2);
        assert_eq!(
            (g[0].kind, &g[0].users),
            (Pick::Assign, &vec!["1".to_owned()])
        );
    }

    #[test]
    fn a_message_is_for_whoever_it_starts_with() {
        let d = |id: &str, name: &str| {
            Person::of_device(&json!({ "deviceId": id, "name": name })).unwrap()
        };
        let all = vec![
            p("1", "Steve"),
            d("2", "Steve PC"),
            d("3", "Pixel"),
            d("4", "Pixel"),
        ];
        let ids =
            |t: &str| -> Vec<String> { addressed(t, &all).into_iter().map(|p| p.id).collect() };
        assert_eq!(ids("@Steve PC look at this"), ["2"]);
        assert_eq!(ids(" @steve, look"), ["1"]);
        assert_eq!(ids("@Steve."), ["1"]);
        assert_eq!(ids("@pixel"), ["3", "4"]);
        for other in [
            "ask @Steve",
            "@Steven hi",
            "@steve/src/x.rs",
            "@steve.rs",
            "/x @Steve",
            "@",
        ] {
            assert!(ids(other).is_empty(), "{other}");
        }
        // The one picked, not its namesake; typed out, both.
        let named = with_addressed("@Pixel hi", vec![(all[3].clone(), Pick::Mention)], &all);
        assert_eq!(still_named("@Pixel hi", &named)[0].devices, ["4"]);
        let named = with_addressed("@pixel hi", Vec::new(), &all);
        assert_eq!(still_named("@pixel hi", &named)[0].devices, ["3", "4"]);
    }
}
