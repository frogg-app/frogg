//! Session list (ui-next `SessionList.tsx` + `components/sessions/*`): scope switcher (all
//! projects across connected hosts, one project, chats, history), status summary, filter, rows
//! grouped by attention / project / label with pins, labels, inline approve, a context menu,
//! and the dialogs those open (rename, labels, archive, import, add project).

pub mod folder;
mod glide;
pub mod history;
pub mod inbox;
pub mod menus;
pub mod merged;
mod plugin_list;
pub mod project_home;
pub mod project_sheets;
pub mod projects_view;
pub mod sheets;
pub mod summary;

use crate::state::hosts::{HostAppearance, HostBadge};
use std::collections::{HashMap, HashSet};

pub use plugin_list::{PluginSessions, PluginSessionsPane};

use leptos::html;
use leptos::prelude::*;

use crate::components::{
    Brackets, Button, ButtonKind, Ico, Icon, ProviderMark, SkeletonRows, StatusGlyph, StatusIcon,
};
use crate::state::agents::wants_user;
use crate::state::plugin_sessions::Tally;
use crate::state::projects::{self, Directory};
use crate::state::sessions::{self as list, age_group, ago, parse_ms, ListPrefs, SessionExt};
use crate::state::{bucket_of, turn_bucket, waiting_on, Bucket, Conn, Session};
use crate::views::chat::subwork::model::{Item as SubItem, Status as SubStatus};
use menus::{At, DisplayMenu, ScopeMenu, SessionMenu, SubagentMenu};

/// One row: a session and, when it lives on a host other than the active one, that host's id.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub host: Option<String>,
    pub s: Session,
    /// Listed indented under its parent.
    pub nested: bool,
    /// A provider subagent of `s`, listed under it instead of `s` itself.
    pub sub: Option<SubItem>,
    /// The host the session lives on, resolved (the active host's id when `host` is `None`).
    /// Keys use it so a row keeps its key, its DOM and its place when its host becomes active.
    pub hid: String,
}

impl Item {
    fn key(&self) -> String {
        let base = format!("{}:{}", self.hid, self.s.agent.id);
        match &self.sub {
            Some(x) => format!("{base}/{}", x.id),
            None => base,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Group {
    key: String,
    label: String,
    hint: Option<&'static str>,
    list: Vec<Item>,
    /// Grouped by project: the project's name, drawn as an avatar and a readable header.
    project: Option<String>,
    /// The project's host, named once in its header when the list spans several hosts.
    host: Option<String>,
    /// The active host's project id, for the header's own actions (+ menu, open its home).
    project_id: Option<String>,
    /// A project without rows: its sessions that plugins started and the list hides.
    hidden: usize,
}

/// "Separate by host": one collapsible section per host around the chosen grouping.
#[derive(Debug, Clone, PartialEq)]
struct Section {
    /// Host id (the active host's sessions are keyed by its id too).
    key: String,
    name: String,
    count: usize,
    groups: Vec<Group>,
}

/// Branch names that say nothing beyond "the default checkout".
const PLAIN_BRANCHES: [&str; 4] = ["main", "master", "trunk", "develop"];

/// The branch, only when it tells the reader something the title does not.
pub fn telling(branch: Option<&str>, title: &str) -> Option<String> {
    let b = branch?;
    if b.is_empty() || PLAIN_BRANCHES.contains(&b) || title.to_lowercase() == b.to_lowercase() {
        return None;
    }
    Some(b.to_owned())
}

/// HSL (h in degrees, s and l in 0..1) to `#rrggbb`, rounded as ui-next does.
fn hsl(h: f64, s: f64, l: f64) -> String {
    let a = s * l.min(1.0 - l);
    let f = |n: f64| {
        let k = (n + h / 30.0) % 12.0;
        let c = l - a * (k - 3.0).min(9.0 - k).min(1.0).max(-1.0);
        // JS Math.round: halves round up.
        (c * 255.0 + 0.5).floor() as u8
    };
    format!("#{:02x}{:02x}{:02x}", f(0.0), f(8.0), f(4.0))
}

/// A stable accent per project name (ui-next `hueOf`), hashed onto 24 hues so neighbours rarely
/// match. Hashes UTF-16 code units with JS int32 wrap-around so colours match ui-next exactly.
pub fn hue_of(name: &str, light: bool) -> String {
    let mut h: i32 = 0;
    for u in name.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u as i32);
    }
    let idx = (h as i64).abs() % 24;
    hsl(
        (idx * 15) as f64,
        if light { 0.55 } else { 0.6 },
        if light { 0.4 } else { 0.68 },
    )
}

/// Host accents defined in theme.css (`--host-1` ..).
const HOST_COLORS: u32 = 6;

/// A host's stable accent, as a CSS colour: its id hashed (FNV-1a) onto the theme's host palette.
/// The single source for host colour; a per-host override setting would be consulted here first.
pub fn host_color(id: &str) -> String {
    host_look(id)
        .css_color()
        .unwrap_or_else(|| hashed_host_color(id))
}

/// A saved host's sidebar look (defaults for unknown ids).
pub fn host_look(id: &str) -> HostAppearance {
    crate::state::get()
        .hosts
        .find_untracked(id)
        .map(|h| h.look())
        .unwrap_or_default()
}

/// The automatic host accent: the id hashed (FNV-1a) onto the theme's host palette.
pub fn hashed_host_color(id: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("var(--host-{})", h % HOST_COLORS + 1)
}

fn hue(name: &str) -> String {
    hue_of(name, crate::state::get().theme.scheme() == "light")
}

/// A workspace's diff is its own, not each session's: the keys of its first row per group.
fn first_of_workspace(groups: &[Group]) -> HashSet<String> {
    let mut rows = HashSet::new();
    for g in groups {
        let mut seen = HashSet::new();
        for x in &g.list {
            if let Some(ws) = x.s.workspace_id() {
                if !seen.insert(ws) {
                    continue;
                }
            }
            rows.insert(x.key());
        }
    }
    rows
}

/// Labels A-Z, then No label last; it says how to label when nothing is labelled yet.
fn order_label_groups(groups: &mut [Group]) {
    groups.sort_by(|a, b| {
        (a.key == "~none")
            .cmp(&(b.key == "~none"))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
    });
    let only = groups.len() == 1;
    if let Some(g) = groups.iter_mut().find(|g| g.key == "~none") {
        g.hint = Some(if only {
            "Nothing is labelled yet. Add labels from a session's menu"
        } else {
            "Sessions without a label"
        });
    }
}

/// Splits groups into one section per host, the active host first, then the rest by name.
/// `active_first`: the active host's section leads. All hosts mode passes false so opening a
/// session on another host (which makes it active) doesn't reorder the sections under the pointer.
fn split_by_host(
    groups: &[Group],
    active: &str,
    name_of: &dyn Fn(&str) -> String,
    active_first: bool,
) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for g in groups {
        let mut parts: Vec<(String, Vec<Item>)> = Vec::new();
        if g.list.is_empty() {
            parts.push((active.to_owned(), Vec::new()));
        }
        for x in &g.list {
            let id = x.host.clone().unwrap_or_else(|| active.to_owned());
            match parts.iter_mut().find(|(k, _)| *k == id) {
                Some((_, l)) => l.push(x.clone()),
                None => parts.push((id, vec![x.clone()])),
            }
        }
        for (id, list) in parts {
            let i = match out.iter().position(|s| s.key == id) {
                Some(i) => i,
                None => {
                    out.push(Section {
                        key: id.clone(),
                        name: name_of(&id),
                        count: 0,
                        groups: Vec::new(),
                    });
                    out.len() - 1
                }
            };
            out[i].count += list.len();
            out[i].groups.push(Group {
                key: format!("{id}|{}", g.key),
                list,
                ..g.clone()
            });
        }
    }
    out.sort_by(|a, b| {
        (active_first && b.key == active)
            .cmp(&(active_first && a.key == active))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// The group pinned sessions list in, whatever the grouping: first, above any host section.
const PINNED: &str = "~pinned";

const ORDER: [(Bucket, &str, &str); 5] = [
    (
        Bucket::Needs,
        "Needs you",
        "Waiting for your approval or answer",
    ),
    (Bucket::Failed, "Failed", "Stopped with an error"),
    (
        Bucket::Review,
        "Ready to review",
        "Finished a turn you have not opened yet",
    ),
    (
        Bucket::Working,
        "Working",
        "Running a turn, or waiting on a command",
    ),
    (Bucket::Idle, "Idle", "Waiting for your next message"),
];

#[derive(Debug, Clone, PartialEq, Default)]
struct Model {
    groups: Vec<Group>,
    /// Where each row lists in `groups`, by key ([`index_rows`]).
    at: HashMap<String, (usize, usize)>,
    counts: HashMap<Bucket, usize>,
    total: usize,
    /// Projects listed with no sessions.
    projects: usize,
    /// Separate by host, when the list spans more than one host.
    sections: Option<Vec<Section>>,
    /// Rows carry a host line (Show > Host, several hosts, not already named by a header).
    row_host: bool,
    /// Separate by host with Group = Attention: rows needing you, listed above the host sections
    /// (which then leave them out).
    attention: Vec<Item>,
    /// Pinned rows name their host: they list above the sections of several hosts.
    pinned_host: bool,
    /// Keys of the rows that draw their workspace's diff stat.
    diff_rows: HashSet<String>,
    /// What "Plugin sessions: Hide" leaves out of this list, by host and plugin.
    hidden: Vec<HiddenBy>,
}

/// One plugin's sessions on one host, left out of the list.
#[derive(Debug, Clone, PartialEq)]
struct HiddenBy {
    host: String,
    plugin: String,
    tally: Tally,
}

impl Model {
    fn row(&self, key: &str) -> Option<&Item> {
        let &(g, i) = self.at.get(key)?;
        self.groups.get(g)?.list.get(i)
    }
}

fn scope_name(scope: &str, d: &Directory) -> String {
    match scope {
        "all" => "All projects".into(),
        "chats" => "Chats".into(),
        "archived" => "History".into(),
        id => d.projects.with(|ps| {
            ps.iter()
                .find(|p| p.project_id == id)
                .map(|p| p.name())
                .unwrap_or_else(|| "Project".into())
        }),
    }
}

/// "N agents running" while any of a session's subagents still run; "N of M" once some have
/// settled. While every listed subagent is running the list may still be arriving (Claude
/// announces background subagents one by one), so a total would read "2 of 2" then "3 of 3".
fn agents_running(session: &str) -> Option<String> {
    agents_caption(&list::subwork::subagent_states(session))
}

fn agents_caption(states: &[String]) -> Option<String> {
    let n = states.iter().filter(|s| *s == "running").count();
    let total = states.len();
    (n > 0).then(|| match (n, total) {
        (1, 1) => "1 agent running".to_owned(),
        (n, t) if n == t => format!("{n} agents running"),
        (n, t) => format!("{n} of {t} agents running"),
    })
}

/// Where a row is ordered and grouped.
#[derive(Debug, Clone, PartialEq)]
struct OrderKey {
    bucket: Bucket,
    /// Its "recent activity" time (ISO): the one the row shows, held still during a turn.
    at: String,
    /// Its turn in line: rows in progress keep the order they started in.
    seq: u64,
}

#[derive(Default)]
struct OrderAnchors {
    rows: HashMap<String, OrderKey>,
    seq: u64,
}

thread_local! {
    static ORDER_ANCHORS: std::cell::RefCell<OrderAnchors> = Default::default();
}

/// Ticks every half minute: a session that only waits pushes nothing that would redraw its time.
fn waiting_clock() -> ArcRwSignal<u64> {
    thread_local! {
        static CLOCK: ArcRwSignal<u64> = {
            let clock = ArcRwSignal::new(0);
            let tick = clock.clone();
            let _ = set_interval_with_handle(
                move || tick.update(|n| *n += 1),
                std::time::Duration::from_secs(30),
            );
            clock
        };
    }
    CLOCK.with(Clone::clone)
}

/// How long ago a session was active, or how long it has been waiting on its commands.
fn age_text(a: &crate::state::Agent) -> String {
    match waiting_on(a) {
        Some(w) => {
            waiting_clock().track();
            let age = w.since.map(|at| ago(&at)).filter(|t| t != "now");
            age.map_or_else(|| "waiting".into(), |t| format!("waiting {t}"))
        }
        None => ago(&a.updated_at),
    }
}

/// Mid-turn: working, or paused on a question or permission.
fn in_progress(b: Bucket) -> bool {
    matches!(b, Bucket::Working | Bucket::Needs)
}

impl OrderAnchors {
    /// Moves a row's anchor along. Ordering on live values made rows jump: each tool call touches
    /// `updated_at`, and opening a session clears "ready to review" and may resume it. So:
    /// - rows in progress are equals: they keep the order they started in, and one that starts
    ///   later joins behind them;
    /// - a settled row sits at its last activity, the time it shows, whether or not the app saw
    ///   the turn (it may have run while disconnected, or been a clean cut);
    /// - a reviewed row stays in place under Ready to review while it is `open`, then drops to its
    ///   recency spot among the idle rows.
    ///
    /// `behind` is the time of the last row in progress a brand-new row must not jump ahead of.
    fn advance(
        &mut self,
        key: &str,
        live: Bucket,
        updated_at: &str,
        behind: Option<&str>,
        open: bool,
    ) -> OrderKey {
        let prev = self.rows.get(key).cloned();
        let mut next_seq = || {
            self.seq += 1;
            self.seq
        };
        let next = match prev {
            None => OrderKey {
                bucket: live,
                at: behind
                    .filter(|_| in_progress(live))
                    .map_or(updated_at, |b| b.min(updated_at))
                    .to_owned(),
                seq: next_seq(),
            },
            Some(p) if in_progress(live) => OrderKey {
                bucket: live,
                seq: if in_progress(p.bucket) {
                    p.seq
                } else {
                    next_seq()
                },
                at: p.at,
            },
            Some(p) if live == Bucket::Idle && open && p.bucket == Bucket::Review => p,
            Some(p) => OrderKey {
                bucket: live,
                at: updated_at.to_owned(),
                seq: p.seq,
            },
        };
        self.rows.insert(key.to_owned(), next.clone());
        next
    }
}

/// Every row's anchor. A session first seen on a host whose list was already up is new: it goes
/// behind its project's rows in progress. `open` is the key of the session on screen.
fn order_keys(pool: &[Item], open: Option<&str>) -> HashMap<String, OrderKey> {
    ORDER_ANCHORS.with(|m| {
        let mut m = m.borrow_mut();
        let known: HashSet<&str> = pool
            .iter()
            .filter(|x| m.rows.contains_key(&x.key()))
            .map(|x| x.hid.as_str())
            .collect();
        pool.iter()
            .map(|x| {
                let key = x.key();
                let behind = (!m.rows.contains_key(&key) && known.contains(x.hid.as_str()))
                    .then(|| {
                        let project = x.s.project_name();
                        pool.iter()
                            .filter(|y| y.hid == x.hid && y.s.project_name() == project)
                            .filter_map(|y| m.rows.get(&y.key()))
                            .filter(|k| in_progress(k.bucket))
                            .map(|k| k.at.clone())
                            .min()
                    })
                    .flatten();
                let a = &x.s.agent;
                let k = m.advance(
                    &key,
                    bucket_of(a),
                    &a.updated_at,
                    behind.as_deref(),
                    open == Some(key.as_str()),
                );
                (key, k)
            })
            .collect()
    })
}

/// Order within one sort tier. `tiered`: rows are ranked by state first, so two rows in progress
/// share a tier and keep the order they started in; everything else is most recent first.
fn order_cmp(a: &OrderKey, b: &OrderKey, tiered: bool) -> std::cmp::Ordering {
    if tiered && in_progress(a.bucket) && in_progress(b.bucket) {
        return a.seq.cmp(&b.seq);
    }
    b.at.cmp(&a.at).then(a.seq.cmp(&b.seq))
}

/// The default sort's rank (#217): unread (ready to review) first, then needs you, failed,
/// working, idle.
fn smart_rank(b: Bucket) -> u8 {
    match b {
        Bucket::Review => 0,
        Bucket::Needs => 1,
        Bucket::Failed => 2,
        Bucket::Working => 3,
        Bucket::Idle => 4,
    }
}

/// "Recent activity" tiers: unread, then in progress, then everything else.
fn recent_rank(b: Bucket) -> u8 {
    match b {
        Bucket::Review => 0,
        Bucket::Working | Bucket::Needs => 1,
        _ => 2,
    }
}

fn sort_items(list: &mut [Item], prefs: &ListPrefs, order: &HashMap<String, OrderKey>) {
    use std::cmp::Ordering;
    // Rank on the live state (what the row's icon shows), so a stale anchor never misplaces it;
    // only a reviewed row that is still open keeps its Ready to review spot.
    let live = |x: &Item, o: &OrderKey| {
        let b = bucket_of(&x.s.agent);
        if o.bucket == Bucket::Review && b == Bucket::Idle {
            Bucket::Review
        } else {
            b
        }
    };
    list.sort_by(|a, b| {
        let (ka, kb) = (a.key(), b.key());
        let (oa, ob) = (&order[&ka], &order[&kb]);
        let (ba, bb) = (live(a, oa), live(b, ob));
        let by_state = match prefs.sort.as_str() {
            "smart" => smart_rank(ba).cmp(&smart_rank(bb)),
            "state" => ba.rank().cmp(&bb.rank()),
            // Grouped by attention, the groups are the tiers.
            "recent" if prefs.group == "attention" => ba.rank().cmp(&bb.rank()),
            // Recent activity: unread first, then rows in progress (constantly "recent", kept in
            // the order they started, new ones at the end), then the rest by recency.
            "recent" => recent_rank(ba).cmp(&recent_rank(bb)),
            _ => Ordering::Equal,
        };
        let (oa, ob) = (
            &OrderKey {
                bucket: ba,
                ..oa.clone()
            },
            &OrderKey {
                bucket: bb,
                ..ob.clone()
            },
        );
        let tiered = matches!(prefs.sort.as_str(), "smart" | "state" | "recent");
        by_state
            .then_with(|| match prefs.sort.as_str() {
                "title" => {
                    let t = |x: &Item| x.s.agent.title.clone().unwrap_or_default().to_lowercase();
                    t(a).cmp(&t(b))
                }
                "created" => {
                    parse_ms(&b.s.agent.created_at).total_cmp(&parse_ms(&a.s.agent.created_at))
                }
                _ => order_cmp(oa, ob, tiered),
            })
            // Ties must not fall back to the pool's order, which follows live activity.
            .then_with(|| ka.cmp(&kb))
    });
}

/// Orders project groups by the list's sort: a project sits where its first session would. `rank`
/// is each row's place under that sort. Rows in progress rank by when they started, not by
/// their latest activity, so projects with running sessions keep still. Sorted by title, projects
/// go by name; those without sessions always do, after the rest.
fn order_project_groups(groups: &mut [Group], rank: &HashMap<String, usize>, sort: &str) {
    groups.sort_by_cached_key(|g| {
        let place = if sort == "title" {
            0
        } else {
            g.list
                .iter()
                .filter_map(|x| rank.get(&x.key()).copied())
                .min()
                .unwrap_or(usize::MAX)
        };
        (place, g.label.to_lowercase(), g.key.clone())
    });
}

type Rows = Vec<(usize, Item)>;

/// "3 plugin sessions hidden".
fn hidden_text(n: usize) -> String {
    use crate::i18n::{t, t_with};
    if n == 1 {
        t("sess.plugin_hidden_one").to_owned()
    } else {
        t_with("sess.plugin_hidden_n", &[("n", &n.to_string())])
    }
}

/// How plugin sessions show: the pref, except that searching finds hidden ones too, in a section
/// per plugin.
fn plugin_mode<'a>(pref: &'a str, needle: &str) -> &'a str {
    if pref == "hide" && !needle.is_empty() {
        "group"
    } else {
        pref
    }
}

/// Section header for a plugin's sessions: `frogg.discord` reads "Plugin · discord".
pub fn plugin_label(id: &str) -> String {
    let short = id
        .rsplit('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(id);
    format!("Plugin · {short}")
}

/// The rows to show. `plugin`: only the sessions that plugin started on the active host, whatever
/// the main list hides or filters; grouped, sorted and nested as the main list is.
fn model(needle: &str, plugin: Option<&str>) -> Model {
    let app = crate::state::get();
    let d = projects::get();
    let l = list::get();
    let mut scope = l.scope.get();
    let mut prefs = l.prefs.get();
    if plugin.is_some() {
        scope = "all".into();
        prefs.plugins = "inline".into();
        prefs.show_hidden = true;
        prefs.label = None;
        prefs.by_host = false;
        prefs.show.host = false;
    }
    // All hosts lists every host's sessions; "Separate by host" still decides whether they split
    // into host sections or merge under the chosen grouping and sort.
    let all_hosts = plugin.is_none() && crate::state::fleet::on();
    let hidden = l.hidden.get();
    let active = app.active_host();
    let chats = scope == "chats";
    // "All projects" spans every connected host; a project or chats scope is the active host's.
    let mut pool: Vec<Item> = app
        .sessions()
        .into_iter()
        .map(|s| Item {
            host: None,
            s,
            nested: false,
            sub: None,
            hid: active.clone().unwrap_or_default(),
        })
        .collect();
    if scope == "all" && plugin.is_none() {
        let ids: Vec<String> = app.agents.by_host.with(|m| m.keys().cloned().collect());
        for h in ids {
            if Some(&h) == active.as_ref() || app.conn.link(&h).conn != Conn::Online {
                continue;
            }
            for s in app.agents.list(Some(&h)) {
                pool.push(Item {
                    host: Some(h.clone()),
                    s,
                    nested: false,
                    sub: None,
                    hid: h.clone(),
                });
            }
        }
    }
    let labels_of = |s: &Session| {
        d.workspace(s.workspace_id().as_deref())
            .map(|w| w.labels)
            .unwrap_or_default()
    };
    let pins = d.pins.get();
    let pinned = |x: &Item| {
        pins.get(&x.hid)
            .zip(x.s.workspace_id())
            .is_some_and(|(p, id)| p.contains(&id))
    };
    // Family: a child (frogg.parent-agent-id) follows its root's scope and section.
    let index: HashMap<String, usize> =
        pool.iter().enumerate().map(|(i, x)| (x.key(), i)).collect();
    let root_of = |i: usize| -> usize {
        let mut cur = i;
        for _ in 0..8 {
            let x = &pool[cur];
            let Some(pid) = x.s.parent_id() else { break };
            let key = format!("{}:{pid}", x.hid);
            match index.get(&key) {
                // A parent cycle leads back to the start: treat the row as its own root.
                Some(&p) if p == i => return i,
                Some(&p) => cur = p,
                None => break,
            }
        }
        cur
    };
    let roots: Vec<usize> = (0..pool.len()).map(root_of).collect();
    let open = active
        .as_ref()
        .zip(app.ui.selected.get())
        .map(|(h, id)| format!("{h}:{id}"));
    let order = order_keys(&pool, open.as_deref());
    let in_scope_root = |r: usize| {
        let s = &pool[r].s;
        if plugin.is_some() {
            return s.plugin_owner().as_deref() == plugin;
        }
        if pool[r].host.is_some() {
            return !chats && scope == "all";
        }
        menus::is_chat(s, &d) == chats
            && (chats || scope == "all" || menus::project_id_of(s, &d).as_deref() == Some(&scope))
    };
    let hide = prefs.plugins == "hide";
    let mode = plugin_mode(&prefs.plugins, needle);
    let passes = |r: usize| {
        let s = &pool[r].s;
        (mode != "hide" || s.plugin_owner().is_none())
            && (prefs.show_hidden || !hidden.contains(&s.agent.id))
            && prefs
                .label
                .as_ref()
                .is_none_or(|l| labels_of(s).contains(l))
    };
    let matches = |s: &Session| {
        needle.is_empty()
            || format!(
                "{} {} {}",
                s.agent.title.clone().unwrap_or_default(),
                s.project_name(),
                s.branch().unwrap_or_default()
            )
            .to_lowercase()
            .contains(needle)
    };
    let mut counts = HashMap::new();
    let mut worst: HashMap<usize, usize> = HashMap::new();
    let mut shown: HashSet<usize> = HashSet::new();
    let mut total = 0;
    let mut hidden_by: Vec<HiddenBy> = Vec::new();
    for i in 0..pool.len() {
        let r = roots[i];
        if !in_scope_root(r) {
            continue;
        }
        let b = bucket_of(&pool[i].s.agent);
        if let Some(plugin) = pool[r].s.plugin_owner().filter(|_| hide) {
            let host = &pool[r].hid;
            let at = hidden_by
                .iter()
                .position(|x| x.plugin == plugin && x.host == *host)
                .unwrap_or_else(|| {
                    hidden_by.push(HiddenBy {
                        host: host.clone(),
                        plugin,
                        tally: Tally::default(),
                    });
                    hidden_by.len() - 1
                });
            hidden_by[at]
                .tally
                .add(r == i, wants_user(&pool[i].s.agent), b == Bucket::Working);
        } else {
            total += 1;
            *counts.entry(b).or_insert(0) += 1;
        }
        let w = worst.entry(r).or_insert(4);
        *w = (*w).min(order[&pool[i].key()].bucket.rank());
        if passes(r) && matches(&pool[i].s) {
            shown.insert(r);
        }
    }
    // The ones that need the owner first, then by name.
    hidden_by.sort_by(|a, b| {
        (b.tally.attention.min(1).cmp(&a.tally.attention.min(1)))
            .then_with(|| (&a.plugin, &a.host).cmp(&(&b.plugin, &b.host)))
    });
    let subagents = prefs.subagents.as_str();
    let mut kids: HashMap<usize, Vec<Item>> = HashMap::new();
    for i in 0..pool.len() {
        let r = roots[i];
        let b = bucket_of(&pool[i].s.agent);
        let live = matches!(b, Bucket::Working | Bucket::Needs);
        // What a plugin's tab counts as needing you has a row there, a failure also once read.
        let keep = subagents == "all"
            || (subagents == "active" && live)
            || (plugin.is_some() && matches!(b, Bucket::Needs | Bucket::Failed));
        if r != i && shown.contains(&r) && keep {
            let mut x = pool[i].clone();
            x.nested = true;
            kids.entry(r).or_default().push(x);
        }
    }
    // The pool follows live activity; child sessions list in the order they were spawned.
    for k in kids.values_mut() {
        k.sort_by(|a, b| {
            let (x, y) = (&a.s.agent, &b.s.agent);
            x.created_at
                .cmp(&y.created_at)
                .then_with(|| x.id.cmp(&y.id))
        });
    }
    let mut items: Vec<Item> = shown.iter().map(|&r| pool[r].clone()).collect();
    sort_items(&mut items, &prefs, &order);
    let project_rank: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(i, x)| (x.key(), i))
        .collect();
    let multi_host = items.iter().any(|x| x.host.is_some());
    let (pinned_rows, visible): (Rows, Rows) = items
        .into_iter()
        .map(|x| (index[&x.key()], x))
        .partition(|(_, x)| pinned(x));
    let host_name = |id: &str| {
        app.hosts
            .find(id)
            .map(|h| h.name)
            .unwrap_or_else(|| "host".into())
    };
    // Plugin-owned sessions (daemon-set `frogg.createdBy`) leave the main grouping for a
    // section per plugin at the end, unless the list shows them inline (#189).
    let group_plugins = !chats && mode == "group";
    let (visible, owned): (Rows, Rows) = visible.into_iter().partition(|(r, x)| {
        // Grouped by attention, a plugin session that needs you stays in "Needs you".
        let urgent = prefs.group == "attention"
            && worst.get(r).copied().unwrap_or(4)
                <= Bucket::Failed.rank().max(Bucket::Needs.rank());
        !group_plugins || urgent || x.s.plugin_owner().is_none()
    });
    let mut groups: Vec<Group> = Vec::new();
    let active_name = app.hosts.active().map(|h| h.name);
    let mut push = |key: String,
                    label: String,
                    hint: Option<&'static str>,
                    x: Item,
                    extra: Option<(String, Option<String>)>| {
        if let Some(g) = groups.iter_mut().find(|g| g.key == key) {
            g.list.push(x);
        } else {
            let (project, host) = extra.map(|(p, h)| (Some(p), h)).unwrap_or((None, None));
            let project_id = (project.is_some() && x.host.is_none())
                .then(|| menus::project_id_of(&x.s, &d))
                .flatten();
            groups.push(Group {
                key,
                label,
                hint,
                list: vec![x],
                project,
                host,
                project_id,
                hidden: 0,
            });
        }
    };
    if chats {
        for (_, x) in &visible {
            let g = age_group(&x.s.agent.updated_at);
            push(g.into(), g.into(), None, x.clone(), None);
        }
    } else if prefs.group == "project" {
        // With more than one host in the list, every project header names its host, the active
        // one's included. Host sections already name the host, so the header drops it there.
        for (_, x) in &visible {
            let name = x.s.project_name();
            let header_host = if prefs.by_host {
                None
            } else {
                match &x.host {
                    Some(h) => Some(host_name(h)),
                    None if multi_host => active_name.clone(),
                    None => None,
                }
            };
            let extra = Some((name.clone(), header_host));
            match &x.host {
                Some(_) => push(format!("{}:{name}", x.hid), name, None, x.clone(), extra),
                // Several hosts: key by host and name like other hosts' groups, so making a host
                // active (clicking one of its rows) keeps every group's key and DOM.
                None if multi_host || all_hosts => {
                    push(format!("{}:{name}", x.hid), name, None, x.clone(), extra)
                }
                None => push(
                    menus::project_id_of(&x.s, &d).unwrap_or_else(|| name.clone()),
                    name,
                    None,
                    x.clone(),
                    extra,
                ),
            }
        }
    } else if prefs.group == "labels" {
        for (_, x) in &visible {
            let ls = labels_of(&x.s);
            if ls.is_empty() {
                push("~none".into(), "No label".into(), None, x.clone(), None);
            }
            for l in ls {
                push(format!("l:{l}"), l.clone(), None, x.clone(), None);
            }
        }
        order_label_groups(&mut groups);
    } else {
        for (b, label, hint) in ORDER {
            for (r, x) in &visible {
                if worst.get(r).copied().unwrap_or(4) == b.rank() {
                    push(b.id().into(), label.into(), Some(hint), x.clone(), None);
                }
            }
        }
    }
    let mut plugin_groups: Vec<Group> = Vec::new();
    for (_, x) in &owned {
        let id = x.s.plugin_owner().unwrap_or_default();
        let key = format!("~plugin:{id}");
        match plugin_groups.iter_mut().find(|g| g.key == key) {
            Some(g) => g.list.push(x.clone()),
            None => plugin_groups.push(Group {
                key,
                label: plugin_label(&id),
                hint: Some("Created by a plugin"),
                list: vec![x.clone()],
                project: None,
                host: None,
                project_id: None,
                hidden: 0,
            }),
        }
    }
    plugin_groups.sort_by_key(|g| g.label.to_lowercase());
    // Projects are first-class: one with no sessions (yet) still lists, under its own header,
    // when the list spans all projects or is scoped to it. A filter hides them.
    let mut empty_projects = Vec::new();
    if !chats && needle.is_empty() && plugin.is_none() {
        let daemon = d.projects.get();
        let listed = projects::local::visible(active.as_deref(), &daemon);
        let of_project = |i: usize, id: &str| {
            let x = &pool[i];
            x.host.is_none() && menus::project_id_of(&x.s, &d).as_deref() == Some(id)
        };
        let by_plugin = |i: usize| hide && pool[roots[i]].s.plugin_owner().is_some();
        // A project whose sessions are all hidden plugin sessions still lists, and says so.
        let has = |id: &str| {
            groups.iter().any(|g| g.project_id.as_deref() == Some(id))
                || (0..pool.len()).any(|i| !by_plugin(i) && of_project(i, id))
        };
        for p in projects::sessionless(&listed, &scope, has) {
            empty_projects.push(Group {
                key: format!("~empty:{}", p.project_id),
                label: p.name(),
                hint: None,
                list: Vec::new(),
                project: Some(p.name()),
                host: None,
                project_id: Some(p.project_id.clone()),
                hidden: (0..pool.len())
                    .filter(|&i| roots[i] == i && by_plugin(i) && of_project(i, &p.project_id))
                    .count(),
            });
        }
    }
    if prefs.group == "project" {
        groups.extend(empty_projects);
        order_project_groups(&mut groups, &project_rank, &prefs.sort);
        groups.extend(plugin_groups);
    } else {
        groups.extend(plugin_groups);
        groups.extend(empty_projects);
    }
    if !pinned_rows.is_empty() {
        groups.insert(
            0,
            Group {
                key: PINNED.into(),
                label: "Pinned".into(),
                hint: None,
                list: pinned_rows.iter().map(|(_, x)| x.clone()).collect(),
                project: None,
                host: None,
                project_id: None,
                hidden: 0,
            },
        );
    }
    let by_key: HashMap<String, usize> = visible
        .iter()
        .chain(pinned_rows.iter())
        .chain(owned.iter())
        .map(|(r, x)| (x.key(), *r))
        .collect();
    for g in &mut groups {
        let list = std::mem::take(&mut g.list);
        for x in list {
            let r = by_key.get(&x.key()).copied();
            let subs = |x: &Item| -> Vec<Item> {
                if subagents == "none" || x.host.is_some() || chats {
                    return Vec::new();
                }
                list::subwork::subagents_of(&x.s.agent.id)
                    .into_iter()
                    .filter(|it| subagents == "all" || it.status == SubStatus::Running)
                    .map(|it| Item {
                        host: None,
                        s: x.s.clone(),
                        nested: true,
                        sub: Some(it),
                        hid: x.hid.clone(),
                    })
                    .collect()
            };
            let own = subs(&x);
            g.list.push(x);
            g.list.extend(own);
            if let Some(k) = r.and_then(|r| kids.get(&r)) {
                for c in k {
                    let own = subs(c);
                    g.list.push(c.clone());
                    g.list.extend(own);
                }
            }
        }
    }
    // Folding a project in a plugin's tab leaves the main list alone.
    if let Some(p) = plugin {
        for g in &mut groups {
            g.key = format!("~plugin:{p}|{}", g.key);
        }
    }
    let diff_rows = first_of_workspace(&groups);
    let active_id = active.clone().unwrap_or_default();
    let unpinned: Vec<Group> = groups.iter().filter(|g| g.key != PINNED).cloned().collect();
    let mut sections = (prefs.by_host && !chats)
        .then(|| split_by_host(&unpinned, &active_id, &host_name, !all_hosts))
        .filter(|s| !s.is_empty());
    let mut attention = Vec::new();
    if sections.as_ref().is_some_and(|s| s.len() > 1) && prefs.group == "attention" {
        let urgent = |g: &Group| g.key == Bucket::Needs.id() || g.key == Bucket::Failed.id();
        attention = unpinned
            .iter()
            .filter(|g| urgent(g))
            .flat_map(|g| g.list.iter().cloned())
            .collect();
        if !attention.is_empty() {
            let rest: Vec<Group> = unpinned.into_iter().filter(|g| !urgent(g)).collect();
            sections = Some(split_by_host(&rest, &active_id, &host_name, !all_hosts));
        }
    }
    let projects = groups.iter().filter(|g| g.list.is_empty()).count();
    let at = index_rows(&groups);
    Model {
        groups,
        at,
        counts,
        total,
        projects,
        sections,
        row_host: prefs.show.host && !chats,
        attention,
        pinned_host: prefs.by_host && multi_host && !chats,
        diff_rows,
        hidden: hidden_by,
    }
}

/// The filter-sessions shortcut ("/" by default) focuses this filter while it is mounted.
fn focus_on_shortcut(filter: NodeRef<html::Input>) {
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        use crate::state::keymap;
        if !keymap::matches_event(keymap::Action::FilterSessions, &ev) {
            return;
        }
        let typing = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlElement>(t).ok())
            .map(|e| {
                matches!(e.tag_name().as_str(), "INPUT" | "TEXTAREA") || e.is_content_editable()
            })
            .unwrap_or(false);
        if !typing {
            if let Some(el) = filter.get_untracked() {
                ev.prevent_default();
                let _ = el.focus();
            }
        }
    });
    on_cleanup(move || handle.remove());
}

#[component]
pub fn SessionList() -> impl IntoView {
    let app = crate::state::get();
    let d = projects::get();
    let l = list::get();
    list::subwork::watch();
    let q = RwSignal::new(String::new());
    let needle = Memo::new(move |_| q.get().trim().to_lowercase());
    // A phone keeps the list mounted under an open session, where nothing shows it: it stands
    // still there and catches up on the way back, instead of costing the chat its frames.
    let covered =
        Memo::new(move |_| app.viewport.phone() && crate::shell::layout::has_phone_detail(app));
    let m = Memo::new_owning(move |prev: Option<Model>| match prev {
        Some(prev) if covered.get() => (prev, false),
        prev => {
            let next = model(&needle.get(), None);
            let changed = prev.as_ref() != Some(&next);
            (next, changed)
        }
    });
    // Re-sorts glide (v9, #217): rows that moved slide from where they were.
    let scroll = NodeRef::<html::Div>::new();
    let spots = StoredValue::new_local(glide::Spots::default());
    Effect::new(move |_| {
        m.track();
        let animate = crate::state::look::animate(app.prefs);
        request_animation_frame(move || glide::play(scroll, spots, animate));
    });
    let scope_at = RwSignal::new(None::<At>);
    let display_at = RwSignal::new(None::<At>);
    let sub_at = RwSignal::new(None::<At>);
    let menu_at = RwSignal::new(None::<At>);
    let menu_agent = RwSignal::new(None::<String>);
    let filter = NodeRef::<html::Input>::new();
    focus_on_shortcut(filter);
    let scope = move || l.scope.get();
    let name = move || scope_name(&l.scope.get(), &d);
    let chats = move || l.scope.get() == "chats";
    let loading = move || {
        m.with(|m| m.total == 0)
            && app.sessions().is_empty()
            && app.conn.active_link().conn == Conn::Connecting
    };
    let body = Memo::new(move |_| {
        body_kind(
            &scope(),
            loading(),
            m.with(|m| m.total == 0 && m.projects == 0 && m.hidden.is_empty()),
        )
    });
    let on_menu = Callback::new(move |(id, at): (String, At)| {
        menu_agent.set(Some(id));
        menu_at.set(Some(at));
    });
    view! {
        <div class="panel slist">
            <div class="slist-head">
                <button
                    class="slist-scope"
                    aria-label="Switch scope"
                    on:click=move |ev| scope_at.set(Some(menus::below(&ev, false, 316.0)))
                >
                    {move || {
                        let ico = match scope().as_str() {
                            "chats" => Ico::MessageSquare,
                            "archived" => Ico::History,
                            "all" => Ico::Layers,
                            _ => Ico::GitBranch,
                        };
                        view! { <Icon ico=ico size=14.0 class="cyan2" /> }
                    }}
                    <span class="t-display slist-scope-t">{name}</span>
                    <Icon ico=Ico::ChevronDown size=14.0 class="faint" />
                </button>
                <span class="spacer"></span>
                <button
                    class="icon-btn"
                    class:on=move || l.prefs.with(|p| p.subagents != "none")
                    aria-label="Subagents"
                    title="Subagents"
                    on:click=move |ev| sub_at.set(Some(menus::below(&ev, true, 200.0)))
                >
                    <Icon ico=Ico::Bot size=15.0 />
                </button>
                <button
                    class="icon-btn"
                    aria-label="Display options"
                    on:click=move |ev| display_at.set(Some(menus::below(&ev, true, 330.0)))
                >
                    <Icon ico=Ico::Filter size=15.0 />
                </button>
                <button
                    class="icon-btn"
                    aria-label="New session"
                    on:click=move |_| app.ui.set_new_session(true, None)
                >
                    <Icon ico=Ico::Plus size=17.0 />
                </button>
            </div>
            {move || {
                // Only the body kind is tracked here: reading `m` directly would rebuild the whole
                // list (and replay its enter animations) on every agent tick.
                match body.get() {
                    Body::Archived => return view! { <history::HistoryList /> }.into_any(),
                    Body::Loading => return view! { <SkeletonRows rows=6 /> }.into_any(),
                    Body::Empty => {
                        return view! { <Empty name=name() chats=chats() all=scope() == "all" /> }.into_any()
                    }
                    Body::List => {}
                }
                // Separate-by-host rebuilds only when the layout changes, not on every agent tick:
                // rows read their live state from `m` themselves. Read `shape` with `with`, not
                // `track`: tracking an unread memo never subscribes, so the sections froze at their
                // first layout and an archived row stayed in the list (#219).
                let sectioned = Memo::new(move |_| m.with(|m| m.sections.is_some()));
                view! {
                    <Show when=move || !chats()>
                        <summary::StatusSummary counts=Signal::derive(move || m.with(|m| m.counts.clone())) />
                        // A memo so agent ticks that leave the count alone don't rebuild (and re-animate) the caption.
                        {
                            let running = Memo::new(move |_| {
                                let ids: Vec<String> = m.with(|m| m.groups.iter().flat_map(|g| g.list.iter()).filter(|x| x.host.is_none()).map(|x| x.s.agent.id.clone()).collect());
                                list::subwork::running_in(&ids)
                            });
                            view! {
                                <Show when=move || running.get() != 0>
                                    <div class="sub-caption m-enter">
                                        <span class="sub-chip-mark"></span>
                                        <span class="t-mono sub-caption-n">{move || running.get()}</span>
                                        <span class="sub-caption-t">{move || if running.get() == 1 { "sub-process running" } else { "sub-processes running" }}</span>
                                    </div>
                                </Show>
                            }
                        }
                    </Show>
                    <div class="slist-filter cut">
                        <input
                            node_ref=filter
                            class="slist-filter-in"
                            placeholder=move || if chats() { "Filter chats" } else { "Filter sessions" }
                            spellcheck="false"
                            prop:value=move || q.get()
                            on:input=move |ev| q.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Escape" {
                                    q.set(String::new());
                                }
                            }
                        />
                        {move || crate::state::keymap::hint(crate::state::keymap::Action::FilterSessions).map(|k| view! { <span class="t-mono kbd">{k}</span> })}
                    </div>
                    <div class="panel-scroll" node_ref=scroll>
                        {move || if sectioned.get() {
                            view! {
                                <For
                                    each=move || m.with(|m| m.groups.iter().find(|g| g.key == PINNED).cloned())
                                    key=group_key
                                    children=move |g| view! { <GroupView g=g sec=None m=m chat=chats() on_menu=on_menu /> }
                                />
                                <AttentionView m=m on_menu=on_menu />
                                // `data-n`: the Tech look hides the header of a lone host section.
                                <div class="host-secs" data-n=move || m.with(|m| m.sections.as_ref().map_or(0, Vec::len))>
                                    <For
                                        each=move || m.with(|m| m.sections.clone().unwrap_or_default())
                                        key=section_key
                                        children=move |sec| view! { <HostSectionView sec=sec m=m chat=chats() on_menu=on_menu /> }
                                    />
                                </div>
                            }
                            .into_any()
                        } else {
                            view! {
                                <For
                                    each=move || m.get().groups
                                    key=group_key
                                    children=move |g| view! { <GroupView g=g sec=None m=m chat=chats() on_menu=on_menu /> }
                                />
                            }
                            .into_any()
                        }}
                        <Show when=move || m.with(|m| m.groups.is_empty())>
                            <span class="slist-none">
                                {move || if needle.with(String::is_empty) && m.with(|m| !m.hidden.is_empty()) {
                                    crate::i18n::t("sess.only_plugins")
                                } else {
                                    "Nothing matches."
                                }}
                            </span>
                        </Show>
                        <Show when=move || !chats()>
                            <merged::MergedTerminals needle=q />
                        </Show>
                    </div>
                    // Searching shows the hidden ones too, so nothing is left to say then.
                    <Show when=move || needle.with(String::is_empty)>
                        <plugin_list::HiddenNote m=m />
                    </Show>
                }
                .into_any()
            }}
            <ScopeMenu at=scope_at />
            <DisplayMenu at=display_at />
            <SubagentMenu at=sub_at />
            <SessionMenu at=menu_at agent=menu_agent />
        </div>
    }
}

/// What the session panel shows below its header. The panel rebuilds only when this changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Body {
    Archived,
    Loading,
    Empty,
    List,
}

fn body_kind(scope: &str, loading: bool, empty: bool) -> Body {
    if scope == "archived" {
        Body::Archived
    } else if loading {
        Body::Loading
    } else if empty {
        Body::Empty
    } else {
        Body::List
    }
}

/// A section's identity: its host. Rows, counts and groups update inside it in place, so a
/// session added, removed or ticking never rebuilds (and re-animates) the list around it.
fn section_key(s: &Section) -> String {
    s.key.clone()
}

/// A group's identity: its key. Its rows are a keyed list read live from the model.
fn group_key(g: &Group) -> String {
    g.key.clone()
}

/// The current version of a group: in a host section when `sec` is set, else top level.
/// Where each row first lists: `(group, position)` by row key.
fn index_rows(groups: &[Group]) -> HashMap<String, (usize, usize)> {
    let mut at = HashMap::new();
    for (g, group) in groups.iter().enumerate() {
        for (i, x) in group.list.iter().enumerate() {
            at.entry(x.key()).or_insert((g, i));
        }
    }
    at
}

fn live_group(m: &Model, sec: Option<&str>, key: &str) -> Option<Group> {
    let groups = match sec {
        Some(k) => &m.sections.as_ref()?.iter().find(|s| s.key == k)?.groups,
        None => &m.groups,
    };
    groups.iter().find(|g| g.key == key).cloned()
}

#[component]
fn GroupView(
    g: Group,
    sec: Option<String>,
    m: Memo<Model>,
    chat: bool,
    on_menu: Callback<(String, At)>,
) -> impl IntoView {
    let l = list::get();
    let gkey = StoredValue::new(g.key.clone());
    let sec = StoredValue::new(sec);
    // Rows come and go inside the group; the group itself stays mounted.
    let rows = Memo::new(move |_| {
        m.with(|m| {
            sec.with_value(|s| live_group(m, s.as_deref(), &gkey.get_value()))
                .map(|g| g.list)
                .unwrap_or_default()
        })
    });
    let n = Signal::derive(move || rows.with(Vec::len));
    let open = Signal::derive(move || {
        l.prefs
            .with(|p| !p.collapsed_projects.contains(&gkey.get_value()))
    });
    let toggle = Callback::new(move |_: ()| {
        let k = gkey.get_value();
        l.prefs.update(|p| {
            if let Some(i) = p.collapsed_projects.iter().position(|x| *x == k) {
                p.collapsed_projects.remove(i);
            } else {
                p.collapsed_projects.push(k);
            }
        })
    });
    // Headers glide with their rows.
    let tag = format!("g:{}:{}", sec.get_value().unwrap_or_default(), g.key);
    let head = match g.project.clone() {
        Some(name) => view! { <ProjectHead tag=tag.clone() name=name host=g.host.clone() count=n project_id=g.project_id.clone() open=open toggle=toggle /> }.into_any(),
        None => view! {
            <div class="sgroup-head" data-k=tag.clone()>
                <span class="sgroup-text">
                    <span class="t-label">{g.label.clone()}</span>
                    {g.hint.map(|h| view! { <span class="sgroup-hint">{h}</span> })}
                </span>
                <span class="t-mono group-count">{n}</span>
            </div>
        }
        .into_any(),
    };
    let in_project = g.project.is_some();
    let pid = g.project_id.clone();
    let hidden = Memo::new(move |_| {
        m.with(|m| {
            sec.with_value(|s| live_group(m, s.as_deref(), &gkey.get_value()))
                .map_or(0, |g| g.hidden)
        })
    });
    let empty = move || {
        (n.get() == 0).then(|| {
        let (pid, tag) = (pid.clone(), tag.clone());
        view! {
            // Stays in Sessions: starts a session on the project rather than leaving for its home.
            <button class="srow-empty" data-k=format!("e:{tag}") on:click=move |_| if let Some(id) = pid.clone() {
                crate::state::get().ui.new_session_in(id);
            }>
                <span class="srow-empty-t">{move || match hidden.get() {
                    0 => crate::i18n::t("proj.no_sessions").to_owned(),
                    n => hidden_text(n),
                }}</span>
                <span class="srow-empty-h">{move || crate::i18n::t("proj.no_sessions_hint")}</span>
            </button>
        }
    })
    };
    view! {
        <div class="sgroup">
            {head}
            <div style:display=move || (!open.get()).then_some("none")>
            {empty}
            <For
                each=move || rows.get()
                key=|x| x.key()
                children=move |x| {
                    let key = x.key();
                    let k2 = key.clone();
                    let item = Memo::new(move |_| {
                        m.with(|m| m.row(&key).cloned())
                    });
                    let host = x.host.clone();
                    // Memos: a derived signal would redraw every row on every push to any of them.
                    let row_host = Signal::from(Memo::new(move |_| {
                        m.with(|m| m.row_host || (m.pinned_host && gkey.with_value(|k| k == PINNED)))
                    }));
                    let show_diff =
                        Signal::from(Memo::new(move |_| m.with(|m| m.diff_rows.contains(&k2))));
                    if let Some(sub) = x.sub.clone() {
                        let parent = x.s.agent.id.clone();
                        let live = Signal::derive(move || item.get().and_then(|x| x.sub).unwrap_or_else(|| sub.clone()));
                        return view! { <SubRow parent=parent sub=live /> }.into_any();
                    }
                    view! {
                        <Row item=item fallback=x chat=chat row_host=row_host host=host
                            in_project=in_project show_diff=show_diff on_menu=on_menu />
                    }.into_any()
                }
            />
            </div>
        </div>
    }
}

/// The project's first letter on a chamfered tile in its hue (header 22px, row tag 14px).
#[component]
fn ProjectAvatar(name: String, small: bool) -> impl IntoView {
    let h = hue(&name);
    let letter = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let style = format!(
        "--c:{}px;--cut-bg:color-mix(in srgb, {h} 16%, transparent);color:{h}",
        if small { 3 } else { 5 }
    );
    view! {
        <span class="proj-av cut t-display" class:sm=small style=style aria-hidden="true">{letter}</span>
    }
}

/// A project group's header: a chamfered letter avatar in the project's hue, then its name.
/// Clicking the header collapses/expands its sessions; + starts a session in it, ... opens its actions.
#[component]
fn ProjectHead(
    tag: String,
    name: String,
    host: Option<String>,
    #[prop(into)] count: Signal<usize>,
    project_id: Option<String>,
    open: Signal<bool>,
    toggle: Callback<()>,
) -> impl IntoView {
    let at = RwSignal::new(None::<At>);
    let pid = StoredValue::new(project_id.clone());
    let entries = Signal::derive(move || {
        pid.get_value()
            .and_then(|id| projects::project(&id))
            .map(|p| project_sheets::project_menu(&p, true))
            .unwrap_or_default()
    });
    let has_id = project_id.is_some();
    view! {
        <div class="proj-head" data-k=tag class:linked=has_id role="heading" attr:aria-level="3"
            aria-expanded=move || open.get().to_string() on:click=move |_| toggle.run(())
            on:contextmenu=move |ev: web_sys::MouseEvent| {
                // Right-click opens the project menu at the pointer (the browser menu otherwise).
                if has_id {
                    ev.prevent_default();
                    at.set(Some(menus::pointer(&ev)));
                }
            }>
            <span class="host-chev" class:open=move || open.get()><Icon ico=Ico::ChevronRight size=13.0 class="faint" /></span>
            <ProjectAvatar name=name.clone() small=false />
            <span class="t-display proj-name">{name}</span>
            {has_id.then(|| view! {
                <button
                    class="icon-btn proj-add proj-new"
                    aria-label=move || crate::i18n::t("proj.new_session")
                    title=move || crate::i18n::t("proj.new_session")
                    on:click=move |ev| {
                        ev.stop_propagation();
                        if let Some(p) = pid.get_value().and_then(|id| projects::project(&id)) {
                            project_home::run(project_home::Act::NewSession, &p);
                        }
                    }
                >
                    <Icon ico=Ico::Plus size=14.0 />
                </button>
                <button
                    class="icon-btn proj-add proj-more"
                    aria-label=move || crate::i18n::t("proj.actions")
                    title=move || crate::i18n::t("proj.actions")
                    aria-haspopup="menu"
                    on:click=move |ev| { ev.stop_propagation(); at.set(Some(menus::below(&ev, true, 240.0))) }
                >
                    <Icon ico=Ico::MoreHorizontal size=14.0 />
                </button>
                <menus::PopMenu at=at entries=entries width=240.0 />
            })}
            {host.map(|h| view! {
                <span class="proj-host">
                    <Icon ico=Ico::Server size=11.0 class="faint" />
                    <span class="t-mono proj-host-t">{h}</span>
                </span>
            })}
            <span class="t-mono group-count">{count}</span>
        </div>
    }
}

/// A row's project in flat groupings: the header's avatar, small, then the name in its hue.
#[component]
fn ProjectTag(name: String) -> impl IntoView {
    let h = hue(&name);
    view! {
        <span class="proj-tag">
            <ProjectAvatar name=name.clone() small=true />
            <span class="srow2-proj" style=format!("color:{h}")>{name}</span>
        </span>
    }
}

/// Separate by host + Attention: what needs you, from every host, above the host sections. Each
/// row leads with its host (in the host's accent, matching its section header) and the reason.
#[component]
fn AttentionView(m: Memo<Model>, on_menu: Callback<(String, At)>) -> impl IntoView {
    let list = Memo::new(move |_| m.with(|m| m.attention.clone()));
    let row_host = Signal::derive(|| false);
    view! {
        <Show when=move || list.with(|l| !l.is_empty())>
            <div class="sgroup attn-sec">
                <div class="sgroup-head" data-k="attn">
                    <span class="sgroup-text"><span class="t-label">"Needs attention"</span></span>
                    <span class="t-mono group-count">{move || list.with(Vec::len)}</span>
                </div>
                <For
                    each=move || list.get()
                    key=|x| x.key()
                    children=move |x| {
                        let key = x.key();
                        let k2 = key.clone();
                        let item = Memo::new(move |_| {
                            m.with(|m| m.attention.iter().find(|y| y.key() == key).cloned())
                        });
                        let host = x.host.clone();
                        let show_diff =
                            Signal::from(Memo::new(move |_| m.with(|m| m.diff_rows.contains(&k2))));
                        if let Some(sub) = x.sub.clone() {
                        let parent = x.s.agent.id.clone();
                        let live = Signal::derive(move || item.get().and_then(|x| x.sub).unwrap_or_else(|| sub.clone()));
                        return view! { <SubRow parent=parent sub=live /> }.into_any();
                    }
                        view! {
                            <Row item=item fallback=x chat=false row_host=row_host host=host
                                in_project=false show_diff=show_diff on_menu=on_menu lead=true />
                        }.into_any()
                    }
                />
            </div>
        </Show>
    }
}

#[component]
fn HostSectionView(
    sec: Section,
    m: Memo<Model>,
    chat: bool,
    on_menu: Callback<(String, At)>,
) -> impl IntoView {
    let l = list::get();
    let key = StoredValue::new(sec.key.clone());
    let open = move || {
        l.prefs
            .with(|p| !p.collapsed_hosts.contains(&key.get_value()))
    };
    let toggle = move |_| {
        let k = key.get_value();
        l.prefs.update(|p| {
            if let Some(i) = p.collapsed_hosts.iter().position(|x| *x == k) {
                p.collapsed_hosts.remove(i);
            } else {
                p.collapsed_hosts.push(k);
            }
        })
    };
    let live = Memo::new(move |_| {
        m.with(|m| {
            m.sections
                .as_ref()
                .and_then(|s| s.iter().find(|s| s.key == key.get_value()))
                .map(|s| (s.count, s.groups.clone()))
                .unwrap_or_default()
        })
    });
    let count = move || live.with(|l| l.0);
    let name = sec.name.clone();
    let plain = host_look(&sec.key).badge == HostBadge::Hidden;
    let hc = (!plain).then(|| format!("--hc:{}", host_color(&sec.key)));
    view! {
        <div class="host-sec">
            <button
                class="host-head"
                data-k=format!("h:{}", sec.key)
                style=hc
                aria-expanded=move || open().to_string()
                aria-label=move || format!("{name}, {} sessions", live.with(|l| l.0))
                on:click=toggle
            >
                <span class="host-chev" class:open=open><Icon ico=Ico::ChevronRight size=13.0 class="faint" /></span>
                {(!plain).then(|| view! { <span class="host-ico"><Icon ico=Ico::Server size=12.0 /></span> })}
                <span class="host-name">{sec.name.clone()}</span>
                <span class="t-mono group-count">{count}</span>
            </button>
            <Show when=open>
                <div class="host-body m-enter">
                    <For
                        each=move || live.with(|l| l.1.clone())
                        key=group_key
                        children=move |g| view! { <GroupView g=g sec=Some(key.get_value()) m=m chat=chat on_menu=on_menu /> }
                    />
                </div>
            </Show>
        </div>
    }
}

#[component]
fn Empty(name: String, chats: bool, all: bool) -> impl IntoView {
    let app = crate::state::get();
    let l = list::get();
    let title = if chats {
        "No chats yet".to_owned()
    } else if all {
        "No sessions yet".to_owned()
    } else {
        format!("No sessions in {name} yet")
    };
    view! {
        <div class="slist-empty m-enter">
            <div class="empty-mark-box">
                <span class="empty-ring"></span>
                <span class="empty-mark"></span>
            </div>
            <span class="t-display slist-empty-t">{title}</span>
            <span class="slist-empty-b">
                {if chats {
                    "Ask a quick question without a project."
                } else {
                    "Start one on a new worktree, or import an existing conversation."
                }}
            </span>
            <Button
                label="New session"
                kind=ButtonKind::Primary
                on_press=Callback::new(move |_| app.ui.set_new_session(true, None))
            />
            {(!chats).then(|| view! {
                <button class="slist-empty-link" on:click=move |_| l.open(list::Sheet::Import)>"Import…"</button>
            })}
        </div>
    }
}

/// Set around the rows of a plugin's own list: its sessions open beside that list.
#[derive(Clone)]
struct ListOf(String);

/// Makes the session's host active (when it is another), then opens the session, in the Plugins
/// tool when the row is in `plugin`'s own list.
fn open_on_its_host(host: Option<String>, id: String, plugin: Option<String>) {
    let app = crate::state::get();
    // Only switch when the row's host isn't already active: `activate` on the active host
    // reconnects it and drops its sessions, so the opened session vanishes and the main pane
    // falls back to "Start something" (#220). A row can still carry its host after that host
    // became active (stale prop, or a click landing mid-rebuild).
    if let Some(h) =
        host.filter(|h| app.hosts.active_id.get_untracked().as_deref() != Some(h.as_str()))
    {
        app.conn.activate(&h);
    }
    app.ui.show_sessions(plugin);
    app.ui.select(Some(id));
    app.ui.reopened.update(|n| *n += 1);
}

#[component]
fn Row(
    item: Memo<Option<Item>>,
    fallback: Item,
    chat: bool,
    /// Rows carry a host line (several hosts list and no header names them).
    row_host: Signal<bool>,
    host: Option<String>,
    /// Under a project header, which already names the project.
    in_project: bool,
    /// Draw the workspace diff stat (only its first row in a group does).
    show_diff: Signal<bool>,
    on_menu: Callback<(String, At)>,
    /// Lead with a host line (host icon and name in its accent, then why it needs you).
    #[prop(optional)]
    lead: bool,
) -> impl IntoView {
    let app = crate::state::get();
    let d = projects::get();
    let l = list::get();
    let fallback = StoredValue::new(fallback);
    let it = move || item.get().unwrap_or_else(|| fallback.get_value());
    // The icon is only touched when the state changes, not on every update of a working agent.
    let bucket = Memo::new(move |_| bucket_of(&it().s.agent));
    // Read live: the row keeps its key (and DOM) when its host becomes the active one, so the
    // host it was built with goes stale.
    let _ = host;
    let host = move || it().host;
    let elsewhere = move || host().is_some();
    let id = StoredValue::new(fallback.with_value(|f| f.s.agent.id.clone()));
    let selected = Signal::derive(move || {
        !elsewhere() && app.ui.selected.get().as_deref() == Some(id.get_value().as_str())
    });
    let ws = move || d.workspace(it().s.workspace_id().as_deref());
    let hidden = move || l.hidden.with(|h| h.contains(&id.get_value()));
    let list_of = StoredValue::new(use_context::<ListOf>().map(|p| p.0));
    let open = move || open_on_its_host(host(), id.get_value(), list_of.get_value());
    let menu_at = move |at: At| {
        // The menu acts on the active host's stores, so a row from another host makes its host
        // active first (as a click would), then gets its menu like any other row.
        // Read the id first: switching host rebuilds the list and disposes this row.
        let id = id.get_value();
        if elsewhere() {
            open();
        }
        on_menu.run((id, at));
    };
    // Long press (touch) opens the menu.
    let press_timer = StoredValue::new(None::<TimeoutHandle>);
    let long_fired = StoredValue::new(false);
    let host_label = move || {
        if !row_host.get() {
            return None;
        }
        match host() {
            Some(h) => app.hosts.find(&h).map(|x| x.name),
            None => app.hosts.active().map(|x| x.name),
        }
    };
    view! {
        <div
            class="srow2"
            data-k=fallback.with_value(Item::key)
            data-st=move || crate::components::status_icon::state_of(bucket.get())
            class:unread=move || turn_bucket(&it().s.agent) == Bucket::Review
            class:on=move || selected.get()
            class:hidden-row=hidden
            class:nested=move || it().nested
            role="button"
            tabindex="0"
            on:click=move |_| {
                if long_fired.get_value() {
                    long_fired.set_value(false);
                    return;
                }
                open();
            }
            on:keydown=move |ev| if ev.key() == "Enter" { open() }
            on:contextmenu=move |ev| {
                ev.prevent_default();
                menu_at(menus::pointer(&ev));
            }
            on:touchstart=move |ev: web_sys::TouchEvent| {
                let t = ev.touches().get(0);
                let at = t.map(|t| At { x: t.client_x() as f64, y: t.client_y() as f64 });
                long_fired.set_value(false);
                let h = set_timeout_with_handle(
                    move || {
                        if let Some(at) = at {
                            long_fired.set_value(true);
                            menu_at(at);
                        }
                    },
                    std::time::Duration::from_millis(350),
                )
                .ok();
                press_timer.set_value(h);
            }
            on:touchend=move |_| { if let Some(h) = press_timer.get_value() { h.clear(); } }
            on:touchmove=move |_| { if let Some(h) = press_timer.get_value() { h.clear(); } }
        >
            <Brackets on=selected />
            {lead.then(|| {
                let hid = host().or_else(|| app.active_host()).unwrap_or_default();
                let name = host()
                    .and_then(|h| app.hosts.find(&h))
                    .or_else(|| app.hosts.active())
                    .map(|h| h.name)
                    .unwrap_or_else(|| "host".into());
                let reason = move || {
                    let x = it();
                    if bucket_of(&x.s.agent) == Bucket::Failed {
                        return ("error", true);
                    }
                    let kind = x
                        .s
                        .first_permission()
                        .and_then(|p| p.get("kind").and_then(|v| v.as_str()).map(str::to_owned));
                    (match kind.as_deref() {
                        Some("question") => "question",
                        Some("plan") => "plan ready",
                        Some(_) => "permission",
                        None => "waiting",
                    }, false)
                };
                let badge = host_look(&hid).badge;
                view! {
                    <div class="arow-line1" style=format!("--hc:{}", host_color(&hid)) title=name.clone()>
                        {(badge != HostBadge::Hidden).then(|| view! {
                            <span class="host-ico arow-host"><Icon ico=Ico::Server size=10.0 /></span>
                            {(badge == HostBadge::Name).then(|| view! { <span class="t-mono arow-host">{name.clone()}</span> })}
                            <span class="arow-dot">"·"</span>
                        })}
                        <span class="arow-reason" class:err=move || reason().1>{move || reason().0}</span>
                    </div>
                }
            })}
            // Clean (#217): one status icon, the title, then provider mark · account · age. The
            // Tech look hides these and draws the rows below; Clean hides those (session-list.css).
            <StatusIcon bucket=bucket />
            <div class="sl-mid">
                <span class="sl-t" title=move || it().s.agent.title_or_untitled()>
                    {move || crate::state::processes::is_unloaded(&it().s.agent.raw).then(|| view! {
                        <span class="proc-unloaded" title="Unloaded. Its next prompt resumes it." aria-label="Unloaded"></span>
                    })}
                    {move || {
                        let x = it();
                        match x.s.branch() {
                            Some(b) if l.prefs.with(|p| p.title == "branch") => b,
                            _ => x.s.agent.title_or_untitled(),
                        }
                    }}
                </span>
                {move || {
                    let x = it();
                    if x.nested {
                        return None;
                    }
                    let a = &x.s.agent;
                    let hid = host().or_else(|| app.active_host()).unwrap_or_default();
                    let account = crate::state::accounts::of(&hid)
                        .and_then(|h| h.name_for(&a.provider, a.raw.get("providerAccountId")));
                    let age = age_text(a);
                    // The display menu's SHOW toggles, as the Tech rows honour them.
                    let p = l.prefs.get();
                    let provider = p
                        .show
                        .provider
                        .then(|| crate::views::chat::provider_label(&a.provider));
                    let project = (p.show.project && !in_project).then(|| x.s.project_name());
                    let branch = telling(x.s.branch().as_deref(), &a.title_or_untitled())
                        .filter(|_| p.show.branch && p.title != "branch");
                    let labels = if p.show.labels { ws().map(|w| w.labels).unwrap_or_default() } else { Vec::new() };
                    Some(view! {
                        <span class="sl-sub">
                            <ProviderMark provider=a.provider.clone() />
                            {provider.map(|n| view! { <span class="sl-prov">{n}</span> })}
                            {account.map(|n| view! { <span class="sl-acct">{n}</span> })}
                            <span class="sl-ago">{age}</span>
                            {project.map(|n| view! { <ProjectTag name=n /> })}
                            {branch.map(|b| view! {
                                <span class="sl-branch-slot"><span class="t-mono sl-branch">{b}</span></span>
                            })}
                            {host_label().map(|h| view! { <span class="t-mono sl-host">{h}</span> })}
                            {labels.into_iter().map(|name| {
                                let c = d.label_color(&name);
                                view! { <sheets::LabelChip name=name color=c /> }
                            }).collect_view()}
                            {agents_running(&a.id).map(|t| view! { <span class="sl-agents">{t}</span> })}
                        </span>
                    })
                }}
            </div>
            <div class="srow2-top">
                <span class="srow2-glyph">
                    {move || if chat {
                        view! { <Icon ico=Ico::MessageSquare size=12.0 class="muted" /> }.into_any()
                    } else {
                        view! { <StatusGlyph bucket=bucket.get() /> }.into_any()
                    }}
                </span>
                <span class="srow2-title" title=move || it().s.agent.title_or_untitled()>
                    {move || crate::state::processes::is_unloaded(&it().s.agent.raw).then(|| view! {
                        <span class="proc-unloaded" title="Unloaded. Its next prompt resumes it." aria-label="Unloaded"></span>
                    })}
                    {move || {
                        let x = it();
                        let branch = x.s.branch();
                        if l.prefs.with(|p| p.title == "branch") && branch.is_some() {
                            branch.unwrap_or_default()
                        } else {
                            x.s.agent.title_or_untitled()
                        }
                    }}
                </span>
                {move || ws().and_then(|w| w.pinned_at).map(|_| view! { <Icon ico=Ico::Pin size=11.0 class="faint" /> })}
                {move || {
                    // Running sub-work (ui-next SubWorkChip): the active host's sessions only.
                    let n = if elsewhere() { 0 } else { list::subwork::running(&id.get_value()) };
                    (n > 0).then(|| view! {
                        <span class="t-mono sub-chip" title="Sub-work running">
                            <span class="sub-chip-mark"></span>
                            {n}
                        </span>
                    })
                }}
                <span class="t-mono srow2-time">{move || age_text(&it().s.agent)}</span>
            </div>
            <div class="srow2-meta">
                {move || {
                    let x = it();
                    let p = l.prefs.get();
                    let a = &x.s.agent;
                    let mut out: Vec<AnyView> = Vec::new();
                    if x.nested {
                        out.push(view! { <span class="t-mono srow2-branch">"subagent"</span> }.into_any());
                    }
                    if chat {
                        let m = a.model.clone().unwrap_or_else(|| a.provider.clone());
                        out.push(view! { <span class="srow2-proj">{format!("{m} · read-only sandbox")}</span> }.into_any());
                    } else {
                        if p.show.project && !in_project {
                            out.push(view! { <ProjectTag name=x.s.project_name() /> }.into_any());
                        }
                        let title = a.title_or_untitled();
                        if let Some(b) = telling(x.s.branch().as_deref(), &title).filter(|_| p.show.branch && p.title != "branch") {
                            out.push(view! { <span class="t-mono srow2-branch">{b}</span> }.into_any());
                        }
                        if p.show.provider {
                            out.push(view! { <span class="t-mono srow2-branch">{a.provider.clone()}</span> }.into_any());
                        }
                    }
                    if let Some(ds) = ws().and_then(|w| w.diff_stat).filter(|d| show_diff.get() && p.show.diff && (d.additions > 0 || d.deletions > 0)) {
                        out.push(view! {
                            <span class="t-mono srow2-diff">
                                <span class="add">{format!("+{}", ds.additions)}</span>" "
                                <span class="del">{format!("−{}", ds.deletions)}</span>
                            </span>
                        }.into_any());
                    }
                    if p.show.labels {
                        for name in ws().map(|w| w.labels).unwrap_or_default() {
                            let c = d.label_color(&name);
                            out.push(view! { <sheets::LabelChip name=name color=c /> }.into_any());
                        }
                    }
                    out
                }}
            </div>
            {move || host_label().map(|h| view! {
                <div class="srow2-hostline">
                    <Icon ico=Ico::Server size=10.0 class="faint" />
                    <span class="t-mono srow2-host">{h}</span>
                </div>
            })}
            {move || {
                let x = it();
                (bucket_of(&x.s.agent) == Bucket::Failed)
                    .then(|| x.s.last_error())
                    .flatten()
                    .map(|e| view! { <span class="t-mono srow2-error">{e}</span> })
            }}
            {move || {
                let x = it();
                let perm = x.s.first_permission()?;
                let kind = perm.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_owned();
                let plan = kind == "plan";
                let question = kind == "question";
                let asked = question
                    .then(|| {
                        perm.pointer("/input/questions/0/question")
                            .and_then(|v| v.as_str())
                            .map(str::to_owned)
                    })
                    .flatten();
                let what = crate::state::explain::request(&perm).headline();
                let perm_id = perm.get("id").and_then(|v| v.as_str()).unwrap_or("").to_owned();
                let agent_id = x.s.agent.id.clone();
                let act = move |ev: leptos::ev::MouseEvent| {
                    ev.stop_propagation();
                    if plan || question || elsewhere() {
                        open();
                    } else if let Err(e) = projects::answer_permission(&agent_id, &perm_id, true) {
                        menus::toast_err(e);
                    }
                };
                let label = if plan { "Review" } else if question { "Answer" } else { "Approve" };
                Some(view! {
                    <div class="srow2-perm">
                        <span class="srow2-perm-cmd">
                            {if plan {
                                view! { <span class="t-mono perm-plan">"Plan ready"</span> }.into_any()
                            } else if let Some(q) = asked {
                                view! { <span class="perm-ask">{q}</span> }.into_any()
                            } else {
                                view! { <span class="perm-text" title=what.clone()>{what.clone()}</span> }.into_any()
                            }}
                        </span>
                        <button class="approve cut" on:click=act>
                            <span class="approve-t">{label}</span>
                            {(!question).then(|| view! { <span class="t-mono approve-k">"A"</span> })}
                        </button>
                    </div>
                })
            }}
        </div>
    }
}

/// A provider subagent under its session: opens its live timeline in the parent's chat pane.
#[component]
fn SubRow(parent: String, sub: Signal<SubItem>) -> impl IntoView {
    let app = crate::state::get();
    let parent = StoredValue::new(parent);
    let list_of = StoredValue::new(use_context::<ListOf>().map(|p| p.0));
    // Highlighted while its detail is open in the parent's chat pane.
    let selected = Signal::derive(move || {
        app.ui.selected.get().as_deref() == Some(parent.get_value().as_str())
            && crate::views::chat::subwork::open_detail().get().as_deref()
                == Some(sub.with(|s| s.id.clone()).as_str())
    });
    let open = move || {
        let p = parent.get_value();
        let id = sub.with_untracked(|s| s.id.clone());
        app.ui.show_sessions(list_of.get_value());
        app.ui.select(Some(p.clone()));
        app.ui.open_sub.set(Some((p, id)));
    };
    view! {
        <div
            class="srow2 nested srow2-sub"
            class:on=move || selected.get()
            aria-current=move || selected.get().then_some("true")
            data-k=format!("{}/{}", parent.get_value(), sub.with_untracked(|s| s.id.clone()))
            role="button"
            tabindex="0"
            on:click=move |_| open()
            on:keydown=move |ev| if ev.key() == "Enter" { open() }
        >
            <Brackets on=selected />
            // Clean look: status icon, title, then its latest activity (Tech hides these).
            <StatusIcon bucket=Signal::derive(move || sub.with(|s| s.status.bucket())) />
            <div class="sl-mid">
                <span class="sl-t">{move || sub.with(|s| s.label.clone())}</span>
                {move || sub.with(|s| s.activity.clone().or_else(|| s.detail.clone())).map(|a| view! {
                    <span class="sl-sub">{a}</span>
                })}
            </div>
            <div class="srow2-top">
                <span class="srow2-glyph">
                    {move || view! { <StatusGlyph bucket=sub.with(|s| s.status.bucket()) /> }}
                </span>
                <span class="srow2-title">{move || sub.with(|s| s.label.clone())}</span>
                <span class="t-mono srow2-time">
                    {move || sub.with(|s| crate::views::chat::subwork::model::time_text(s, js_sys::Date::now()))}
                </span>
            </div>
            <div class="srow2-meta">
                <span class="t-mono srow2-branch">{move || sub.with(|s| s.kind_label.clone()).unwrap_or_else(|| "subagent".into())}</span>
                {move || sub.with(|s| s.activity.clone().or_else(|| s.detail.clone())).map(|a| view! {
                    <span class="srow2-proj srow2-sub-act">{a}</span>
                })}
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_matches_ui_next() {
        // Values from ui-next's `hueOf` (dark, then light scheme).
        let cases = [
            ("frogg", "#7cdec6", "#2e9e82"),
            ("website", "#c67cde", "#822e9e"),
            (
                "a-very-long-project-name-that-overflows",
                "#dec67c",
                "#9e822e",
            ),
            ("Ünïcødé 🐸", "#dede7c", "#9e9e2e"),
            ("", "#de7c7c", "#9e2e2e"),
        ];
        for (name, dark, light) in cases {
            assert_eq!(hue_of(name, false), dark, "{name} dark");
            assert_eq!(hue_of(name, true), light, "{name} light");
        }
    }

    #[test]
    fn telling_drops_plain_and_title_branches() {
        assert_eq!(telling(Some("main"), "Fix it"), None);
        assert_eq!(telling(Some("develop"), "Fix it"), None);
        assert_eq!(telling(Some("Fix-It"), "fix-it"), None);
        assert_eq!(telling(None, "x"), None);
        assert_eq!(telling(Some("feat/a"), "x").as_deref(), Some("feat/a"));
    }

    fn g(key: &str, label: &str) -> Group {
        Group {
            key: key.into(),
            label: label.into(),
            hint: None,
            list: Vec::new(),
            project: None,
            host: None,
            project_id: None,
            hidden: 0,
        }
    }

    fn item(id: &str) -> Item {
        let a =
            serde_json::json!({"id": id, "provider": "claude", "cwd": "/x", "status": "running"});
        Item {
            host: None,
            s: Session::from_entry(&a, None).unwrap(),
            nested: false,
            sub: None,
            hid: "h".into(),
        }
    }

    #[test]
    fn a_row_is_found_where_it_first_lists() {
        let (mut one, mut two) = (g("one", "One"), g("two", "Two"));
        one.list = vec![item("a")];
        // Grouped by label, a session can list twice.
        two.list = vec![item("a"), item("b")];
        let groups = vec![one, two];
        let m = Model {
            at: index_rows(&groups),
            groups,
            ..Default::default()
        };
        assert_eq!(m.at["h:a"], (0, 0));
        assert_eq!(m.row("h:b").unwrap().s.agent.id, "b");
        assert!(m.row("h:gone").is_none());
    }

    /// `key` order under a state-first (`tiered`) or recent-first sort.
    fn ordered(m: &OrderAnchors, tiered: bool) -> Vec<String> {
        let mut v: Vec<_> = m.rows.iter().collect();
        v.sort_by(|a, b| order_cmp(a.1, b.1, tiered));
        v.into_iter().map(|(k, _)| k.clone()).collect()
    }

    #[test]
    fn a_row_that_starts_later_never_passes_one_in_progress() {
        use Bucket::*;
        let mut m = OrderAnchors::default();
        // "b" was active more recently, but "a" starts first.
        m.advance("a", Idle, "08:00", None, false);
        m.advance("b", Idle, "08:30", None, false);
        assert_eq!(ordered(&m, false), ["b", "a"]);
        m.advance("a", Working, "09:00", None, false);
        m.advance("b", Working, "09:01", None, false);
        assert_eq!(ordered(&m, true), ["a", "b"], "b joins behind a");
        assert_eq!(
            ordered(&m, false),
            ["b", "a"],
            "recent: starting moves nothing"
        );
        // Tool calls and a permission prompt don't reorder them.
        m.advance("b", Working, "09:05", None, false);
        m.advance("a", Needs, "09:06", None, false);
        m.advance("a", Working, "09:07", None, false);
        assert_eq!(ordered(&m, true), ["a", "b"]);
        assert_eq!(ordered(&m, false), ["b", "a"]);
        // Finishing takes a row to the top of recent.
        m.advance("a", Idle, "09:10", None, false);
        assert_eq!(ordered(&m, false), ["a", "b"]);
    }

    /// Project labels in list order for `rows` of (session, project, status, last active, created).
    fn project_order(m: &mut OrderAnchors, sort: &str, rows: &[[&str; 5]]) -> Vec<String> {
        let mut order = HashMap::new();
        let mut items = Vec::new();
        let mut groups: Vec<Group> = vec![g("empty", "aaa-empty")];
        for [id, project, status, at, created] in rows {
            let a = serde_json::json!({"id": id, "provider": "claude", "cwd": "/x", "title": id,
                "status": status, "updatedAt": at, "createdAt": created});
            let x = Item {
                s: Session::from_entry(&a, None).unwrap(),
                ..item(id)
            };
            let bucket = bucket_of(&x.s.agent);
            let k = m.advance(&x.key(), bucket, at, None, false);
            order.insert(x.key(), k);
            match groups.iter_mut().find(|g| g.label == *project) {
                Some(g) => g.list.push(x.clone()),
                None => {
                    let mut n = g(project, project);
                    n.list.push(x.clone());
                    groups.push(n);
                }
            }
            items.push(x);
        }
        let prefs = ListPrefs {
            sort: sort.into(),
            group: "project".into(),
            ..Default::default()
        };
        sort_items(&mut items, &prefs, &order);
        let rank = items
            .iter()
            .enumerate()
            .map(|(i, x)| (x.key(), i))
            .collect();
        order_project_groups(&mut groups, &rank, sort);
        groups.into_iter().map(|g| g.label).collect()
    }

    #[test]
    fn projects_follow_the_chosen_sort() {
        let rows = [
            [
                "1",
                "alpha",
                "idle",
                "2026-01-01T08:00:00Z",
                "2026-01-01T07:00:00Z",
            ],
            [
                "2",
                "beta",
                "idle",
                "2026-01-01T10:00:00Z",
                "2026-01-01T05:00:00Z",
            ],
            [
                "3",
                "gamma",
                "idle",
                "2026-01-01T09:00:00Z",
                "2026-01-01T06:00:00Z",
            ],
            // A project counts by its best session, not its oldest.
            [
                "4",
                "alpha",
                "idle",
                "2026-01-01T07:30:00Z",
                "2026-01-01T04:00:00Z",
            ],
        ];
        let order = |sort: &str| project_order(&mut OrderAnchors::default(), sort, &rows);
        assert_eq!(order("recent"), ["beta", "gamma", "alpha", "aaa-empty"]);
        assert_eq!(order("smart"), ["beta", "gamma", "alpha", "aaa-empty"]);
        assert_eq!(order("title"), ["aaa-empty", "alpha", "beta", "gamma"]);
    }

    #[test]
    fn projects_with_running_sessions_keep_their_places() {
        let c = "2026-01-01T05:00:00Z";
        for sort in ["recent", "smart", "state"] {
            let mut m = OrderAnchors::default();
            let mut at = |b: &str, g: &str| {
                project_order(
                    &mut m,
                    sort,
                    &[
                        ["1", "alpha", "idle", "2026-01-01T08:00:00Z", c],
                        ["2", "beta", "running", b, c],
                        ["3", "gamma", "running", g, c],
                    ],
                )
            };
            let want = ["beta", "gamma", "alpha", "aaa-empty"];
            assert_eq!(at("2026-01-01T09:00:00Z", "2026-01-01T09:01:00Z"), want);
            // Each reports activity in turn: neither overtakes the other.
            assert_eq!(at("2026-01-01T09:02:00Z", "2026-01-01T09:05:00Z"), want);
            assert_eq!(at("2026-01-01T09:09:00Z", "2026-01-01T09:06:00Z"), want);
        }
    }

    #[test]
    fn idle_rows_sort_by_the_time_they_show() {
        let mut m = OrderAnchors::default();
        m.advance("a", Bucket::Idle, "08:00", None, false);
        m.advance("b", Bucket::Idle, "08:30", None, false);
        // Activity whose turn the app never saw, on the open row or not.
        m.advance("a", Bucket::Idle, "09:00", None, true);
        assert_eq!(ordered(&m, true), ["a", "b"]);
        m.advance("b", Bucket::Idle, "09:30", None, false);
        assert_eq!(ordered(&m, true), ["b", "a"]);
        // A session first seen idle isn't held behind the rows in progress.
        m.advance("new", Bucket::Idle, "10:00", Some("07:00"), false);
        assert_eq!(ordered(&m, true), ["new", "b", "a"]);
    }

    #[test]
    fn a_new_session_goes_behind_the_rows_in_progress() {
        let mut m = OrderAnchors::default();
        m.advance("a", Bucket::Working, "08:00", None, false);
        m.advance("new", Bucket::Working, "09:00", Some("08:00"), false);
        assert_eq!(ordered(&m, true), ["a", "new"]);
        assert_eq!(ordered(&m, false), ["a", "new"]);
    }

    #[test]
    fn opening_a_session_does_not_move_it_until_you_leave() {
        use Bucket::*;
        let mut m = OrderAnchors::default();
        m.advance("a", Review, "08:00", None, false);
        // Reviewed on open: it holds its place while on screen.
        let seen = m.advance("a", Idle, "09:00", None, true);
        assert_eq!((seen.bucket, seen.at.as_str()), (Review, "08:00"));
        // Leaving it drops it among the idle rows, at the time it shows.
        let left = m.advance("a", Idle, "09:00", None, false);
        assert_eq!((left.bucket, left.at.as_str()), (Idle, "09:00"));
        // Reopening doesn't bring it back.
        let again = m.advance("a", Idle, "09:00", None, true);
        assert_eq!(again.bucket, Idle);
        // Still unread: leaving other rows alone never demotes it.
        m.advance("b", Review, "07:00", None, false);
        assert_eq!(m.advance("b", Review, "07:00", None, false).bucket, Review);
    }

    #[test]
    fn rows_update_in_place_without_rebuilding_the_sections() {
        // Sections and groups are keyed by identity only, so adding, removing or ticking a row
        // never rebuilds (and re-animates) the list; the group's rows are read live instead.
        let mut grp = g("h:frogg", "frogg");
        grp.list = vec![item("a1")];
        let sec = |groups: Vec<Group>| Section {
            key: "h".into(),
            name: "frogg-dev".into(),
            count: groups.iter().map(|g| g.list.len()).sum(),
            groups,
        };
        let mut added = grp.clone();
        added.list.insert(0, item("a2"));
        assert_eq!(
            section_key(&sec(vec![grp.clone()])),
            section_key(&sec(vec![added.clone()]))
        );
        assert_eq!(group_key(&grp), group_key(&added));
        let m = Model {
            sections: Some(vec![sec(vec![added])]),
            ..Default::default()
        };
        let live = live_group(&m, Some("h"), "h:frogg").expect("group");
        assert_eq!(live.list.len(), 2, "a new session shows up in its group");
    }

    #[test]
    fn body_kind_ignores_row_changes() {
        assert_eq!(body_kind("archived", true, true), Body::Archived);
        assert_eq!(body_kind("all", true, true), Body::Loading);
        assert_eq!(body_kind("all", false, true), Body::Empty);
        assert_eq!(body_kind("all", false, false), Body::List);
    }

    #[test]
    fn searching_finds_hidden_plugin_sessions() {
        assert_eq!(plugin_mode("hide", ""), "hide");
        assert_eq!(plugin_mode("hide", "x"), "group");
        assert_eq!(plugin_mode("inline", "x"), "inline");
    }

    #[test]
    fn plugin_label_uses_the_last_id_segment() {
        assert_eq!(plugin_label("frogg.discord"), "Plugin · discord");
        assert_eq!(plugin_label("fx"), "Plugin · fx");
        assert_eq!(plugin_label(""), "Plugin · ");
    }

    #[test]
    fn agents_caption_counts_running() {
        let v = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(agents_caption(&v(&["completed", "failed"])), None);
        assert_eq!(
            agents_caption(&v(&["running", "completed", "running"])).as_deref(),
            Some("2 of 3 agents running")
        );
        assert_eq!(
            agents_caption(&v(&["running", "running"])).as_deref(),
            Some("2 agents running")
        );
        assert_eq!(
            agents_caption(&v(&["running"])).as_deref(),
            Some("1 agent running")
        );
    }

    #[test]
    fn no_label_sorts_last_with_a_hint() {
        let mut gs = vec![g("~none", "No label"), g("l:b", "b"), g("l:a", "a")];
        order_label_groups(&mut gs);
        let keys: Vec<_> = gs.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["l:a", "l:b", "~none"]);
        assert_eq!(gs[2].hint, Some("Sessions without a label"));
        let mut only = vec![g("~none", "No label")];
        order_label_groups(&mut only);
        assert_eq!(
            only[0].hint,
            Some("Nothing is labelled yet. Add labels from a session's menu")
        );
    }
}
