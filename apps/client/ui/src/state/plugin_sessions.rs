//! Sessions that plugins started (`frogg.createdBy` = `plugin:<id>`): which they are, how many
//! need the owner, and what "Plugin sessions: Hide" leaves out of the lists and counts. A session
//! started by a plugin's session belongs to that plugin too, as it lists under its parent.
//!
//! The label is for display only: anything that can start a session can set it.

use std::cell::Cell;
use std::collections::HashMap;

use leptos::prelude::*;

use super::agents::wants_user;
use super::sessions::{self, SessionExt};
use super::{bucket_of, Bucket, Session};

/// Lets a plugin start agents (`ctx.agents.create`). `process.spawn` only registers providers and
/// `agent.write` only talks to sessions that exist.
pub const START_AGENTS: &str = "agent.manage";

/// A session's plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct Owner {
    pub plugin: String,
    /// The plugin started it itself, rather than one of its sessions.
    pub root: bool,
}

type Owners = HashMap<String, Owner>;

/// One plugin's sessions on one host.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tally {
    /// Those the plugin started, without the ones nested under them.
    pub sessions: usize,
    /// Waiting for an answer, or failed and not opened since; nested ones included.
    pub attention: usize,
    /// Running now; nested ones included.
    pub working: usize,
}

impl Tally {
    pub fn add(&mut self, root: bool, waits: bool, works: bool) {
        self.sessions += usize::from(root);
        self.attention += usize::from(waits);
        self.working += usize::from(works);
    }
}

/// The root of a session's family as the list nests it: archived parents don't list.
fn root_of<'a>(all: &'a HashMap<String, Session>, s: &'a Session) -> &'a Session {
    let mut cur = s;
    for _ in 0..8 {
        let parent = cur
            .parent_id()
            .and_then(|id| all.get(&id))
            .filter(|p| p.agent.archived_at.is_none());
        match parent {
            Some(p) if p.agent.id == s.agent.id => return s,
            Some(p) => cur = p,
            None => break,
        }
    }
    cur
}

/// Every plugin-owned session of a host, by session id.
fn owners_of(all: &HashMap<String, Session>) -> Owners {
    all.values()
        .filter(|s| s.agent.archived_at.is_none())
        .filter_map(|s| {
            let root = root_of(all, s);
            let owner = Owner {
                plugin: root.plugin_owner()?,
                root: root.agent.id == s.agent.id,
            };
            Some((s.agent.id.clone(), owner))
        })
        .collect()
}

thread_local! {
    static OWNERS: Cell<Option<Memo<HashMap<String, Owners>>>> = const { Cell::new(None) };
}

/// Plugin-owned sessions by host id, kept for the life of the app.
fn owners() -> Memo<HashMap<String, Owners>> {
    if let Some(o) = OWNERS.with(Cell::get) {
        return o;
    }
    let by_host = super::get().agents.by_host;
    let root = super::app_root();
    let o = root.with(|| {
        Memo::new(move |_| {
            by_host.with(|m| m.iter().map(|(h, s)| (h.clone(), owners_of(s))).collect())
        })
    });
    std::mem::forget(root);
    OWNERS.with(|c| c.set(Some(o)));
    o
}

/// Whether plugin sessions are left out of the main list (reactive).
pub fn hiding() -> bool {
    sessions::get().prefs.with(|p| p.plugins == "hide")
}

/// The plugin a session belongs to (reactive).
pub fn owner(host: &str, id: &str) -> Option<String> {
    owners().with(|o| Some(o.get(host)?.get(id)?.plugin.clone()))
}

/// Whether the main list leaves this session out because a plugin started it (reactive).
pub fn is_hidden(host: &str, id: &str) -> bool {
    hiding() && owners().with(|o| o.get(host).is_some_and(|o| o.contains_key(id)))
}

/// A host's sessions as the main list counts them, newest first (reactive).
pub fn listed(host: Option<&str>) -> Vec<Session> {
    let mut all = super::get().agents.list(host);
    if let (Some(h), true) = (host, hiding()) {
        owners().with(|o| {
            if let Some(o) = o.get(h) {
                all.retain(|s| !o.contains_key(&s.agent.id));
            }
        });
    }
    all
}

/// One plugin's sessions on the active host (reactive).
pub fn tally(plugin: &str) -> Tally {
    let app = super::get();
    let mut t = Tally::default();
    let Some(host) = app.active_host() else {
        return t;
    };
    owners().with(|o| {
        let Some(o) = o.get(&host) else { return };
        app.agents.by_host.with(|m| {
            let Some(all) = m.get(&host) else { return };
            for (id, owner) in o.iter().filter(|(_, o)| o.plugin == plugin) {
                if let Some(s) = all.get(id) {
                    let works = bucket_of(&s.agent) == Bucket::Working;
                    t.add(owner.root, wants_user(&s.agent), works);
                }
            }
        });
    });
    t
}

/// Whether any plugin's session is working on the active host, hidden from the list or not
/// (reactive).
pub fn any_working() -> bool {
    let app = super::get();
    let Some(host) = app.active_host() else {
        return false;
    };
    owners().with(|o| {
        let Some(o) = o.get(&host) else { return false };
        app.agents.by_host.with(|m| {
            m.get(&host).is_some_and(|all| {
                o.keys()
                    .filter_map(|id| all.get(id))
                    .any(|s| bucket_of(&s.agent) == Bucket::Working)
            })
        })
    })
}

/// Opens a plugin's Sessions tab on the host its sessions run on.
pub fn open(host: &str, plugin: &str) {
    let app = super::get();
    if app.hosts.active_id.get_untracked().as_deref() != Some(host) {
        app.conn.activate(host);
    }
    return_to(plugin);
    app.ui.set_tool(super::Tool::Plugins);
}

/// Leaves the Plugins tool on a plugin's Sessions tab, for when it next shows its own page.
pub fn return_to(plugin: &str) {
    let on_device = crate::plugins::runtime::store()
        .with_untracked(|s| s.record(plugin).is_some_and(|r| r.scope() == "client"));
    let target = if on_device { "client" } else { "host" };
    crate::views::panels::plugins_hub::set_open(target, plugin, "sessions");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn host(rows: &[(&str, Option<&str>, Option<&str>)]) -> HashMap<String, Session> {
        rows.iter()
            .map(|(id, plugin, parent)| {
                let mut labels = serde_json::Map::new();
                if let Some(p) = plugin {
                    labels.insert(sessions::CREATED_BY_LABEL.into(), json!(p));
                }
                if let Some(p) = parent {
                    labels.insert(sessions::PARENT_AGENT_ID_LABEL.into(), json!(p));
                }
                let a = json!({"id": id, "provider": "claude", "cwd": "/x", "status": "idle",
                    "labels": labels});
                (id.to_string(), Session::from_entry(&a, None).unwrap())
            })
            .collect()
    }

    #[test]
    fn a_family_belongs_to_the_plugin_that_started_its_root() {
        let mut all = host(&[
            ("mine", None, None),
            ("bot", Some("plugin:fx.bot"), None),
            ("bot-child", None, Some("bot")),
            ("bot-grandchild", None, Some("bot-child")),
            // Started by a plugin, but under a session of the owner's.
            ("nested", Some("plugin:fx.bot"), Some("mine")),
            ("other", Some("user:ada"), None),
        ]);
        let o = owners_of(&all);
        let mut ids: Vec<_> = o.keys().map(String::as_str).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["bot", "bot-child", "bot-grandchild"]);
        assert!(o["bot"].root && !o["bot-child"].root);
        // Its parent archived, a child lists by itself and is nobody's.
        all.get_mut("bot").unwrap().agent.archived_at = Some("2026-01-01T00:00:00Z".into());
        assert!(owners_of(&all).is_empty());
    }

    #[test]
    fn a_parent_cycle_ends() {
        let all = host(&[("a", Some("plugin:x"), Some("b")), ("b", None, Some("a"))]);
        let o = owners_of(&all);
        assert!(o["a"].root);
        assert!(!o.contains_key("b"));
    }

    #[test]
    fn the_tally_counts_roots_and_everything_that_waits_or_works() {
        let mut t = Tally::default();
        t.add(true, false, true);
        t.add(true, true, false);
        t.add(false, true, false);
        t.add(false, false, true);
        assert_eq!((t.sessions, t.attention, t.working), (2, 2, 2));
    }
}
