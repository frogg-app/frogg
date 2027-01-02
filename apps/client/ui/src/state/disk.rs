//! Host storage (the Storage tool): disk status, the streamed scan, the report, and cleanup
//! preview/run. Wire contract: `daemon.storage.{get_status,scan,preview_cleanup,run_cleanup}`
//! plus the `daemon.storage.scan_progress` push, gated on `server_info.features.storageScan`.
//! The generated protocol crate does not model these yet, so the frames decode into the local
//! serde structs below. (`state::storage` is the unrelated localStorage helper.)

use std::cell::Cell;
use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::checkout::{detached, err_text};

/// The server_info feature that gates the whole tool.
pub const FEATURE: &str = "storageScan";
/// Drill-down (`list_dir`) and `path` cleanup targets.
pub const FEATURE_LIST_DIR: &str = "storageListDir";
pub const PROGRESS: &str = "daemon.storage.scan_progress";
const SCAN_TIMEOUT_MS: u64 = 15 * 60_000;
pub const CLEAN_TIMEOUT_MS: u64 = 10 * 60_000;
/// Opening the tool scans again once the last scan is older than this.
const FRESH_MS: f64 = 60.0 * 60_000.0;

// ---- wire types ---------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Disk {
    pub path: String,
    pub total_bytes: f64,
    pub free_bytes: f64,
    pub used_bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Status {
    pub hostname: String,
    pub disk: Option<Disk>,
    pub low_space: bool,
    pub low_space_threshold_bytes: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node {
    pub id: String,
    pub parent_id: Option<String>,
    /// project | worktree | build_cache | session | docker | frogg_home
    pub kind: String,
    pub label: String,
    pub path: Option<String>,
    pub bytes: f64,
    /// Drilled-in folders (`dir`): newest mtime under it, from `list_dir`.
    pub modified_at: Option<f64>,
    /// Drilled-in folders: git ignores it, so it can be removed as a `path` target.
    pub ignored: bool,
}

/// One child from `daemon.storage.list_dir`.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub bytes: f64,
    pub modified_at: f64,
    pub is_dir: bool,
    pub ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct DirListing {
    pub(super) entries: Vec<DirEntry>,
    pub(super) error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Progress {
    pub scan_id: String,
    pub phase: String,
    pub node: Option<Node>,
    /// `git` phase (newer daemons): one worktree's git/age/merge state, after all sizes.
    pub worktree: Option<Worktree>,
    pub scanned_bytes: f64,
    pub completed: u64,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Category {
    pub id: String,
    pub bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    pub root_path: String,
    pub name: String,
    pub project_id: Option<String>,
    pub checkout_bytes: f64,
    pub worktree_bytes: f64,
    pub build_cache_bytes: f64,
    pub worktree_count: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreatedBy {
    pub kind: String,
    pub id: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Worktree {
    pub path: String,
    pub repo_root: String,
    pub owner: String,
    pub agent_kind: String,
    pub branch: Option<String>,
    pub last_activity_at: f64,
    pub merged: bool,
    pub merged_into: Option<String>,
    pub uncommitted_count: i64,
    pub locked: bool,
    pub missing: bool,
    pub in_use: bool,
    pub bytes: f64,
    pub build_cache_bytes: f64,
    pub created_by: Option<CreatedBy>,
    pub cleanable: bool,
    pub clean_blocked_reason: Option<String>,
    /// Kept only because it isn't merged; its branch keeps the commits. Older daemons never say so.
    pub branch_kept: bool,
}

impl Worktree {
    pub fn target(&self) -> Target {
        Target {
            kind: "worktree".into(),
            path: self.path.clone(),
            allow_unmerged: self.branch_kept,
            ..Target::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BuildCache {
    pub path: String,
    pub kind: String,
    pub bytes: f64,
    pub worktree_path: Option<String>,
    pub project_root: Option<String>,
    pub in_use: bool,
    /// In use only because it is open in Frogg; nothing runs there. Older daemons never say so.
    pub idle: bool,
}

impl BuildCache {
    pub fn target(&self) -> Target {
        Target {
            kind: "build_cache".into(),
            path: self.path.clone(),
            allow_open: self.in_use && self.idle,
            ..Target::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionUse {
    pub agent_id: String,
    pub provider: String,
    pub title: Option<String>,
    pub cwd: String,
    pub live: bool,
    pub archived: bool,
    pub last_activity_at: Option<f64>,
    pub record_bytes: f64,
    pub worktree_bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Docker {
    pub images_bytes: f64,
    pub containers_bytes: f64,
    pub volumes_bytes: f64,
    pub build_cache_bytes: f64,
    pub build_cache_prunable_bytes: Option<f64>,
    pub reclaimable_bytes: f64,
}

impl Docker {
    /// What pruning the build cache frees.
    pub fn prunable(&self) -> f64 {
        self.build_cache_prunable_bytes
            .unwrap_or(self.build_cache_bytes)
    }

    pub fn total(&self) -> f64 {
        self.images_bytes + self.containers_bytes + self.volumes_bytes + self.build_cache_bytes
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Report {
    pub computed_at: String,
    pub hostname: String,
    pub disk: Option<Disk>,
    pub low_space: bool,
    pub low_space_threshold_bytes: f64,
    pub categories: Vec<Category>,
    pub projects: Vec<Project>,
    pub worktrees: Vec<Worktree>,
    pub build_caches: Vec<BuildCache>,
    pub sessions: Vec<SessionUse>,
    pub docker: Option<Docker>,
    pub frogg_home_bytes: f64,
    /// Frogg's own areas by category.
    pub owned: Vec<OwnedArea>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OwnedArea {
    pub id: String,
    pub path: Option<String>,
    pub exists: bool,
    pub bytes: f64,
    pub cleanable: bool,
    pub reclaimable_bytes: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Target {
    /// worktree | build_cache | docker_build_cache | path
    pub kind: String,
    pub path: String,
    /// A build folder whose worktree is open, as long as nothing runs there.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_open: bool,
    /// A worktree whose branch isn't merged.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_unmerged: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PreviewItem {
    pub kind: String,
    pub path: String,
    pub bytes: f64,
    pub safe: bool,
    pub reason: Option<String>,
    /// What was asked for, if anything was.
    #[serde(skip)]
    pub asked: Option<Target>,
}

impl PreviewItem {
    pub fn target(&self) -> Target {
        self.asked.clone().unwrap_or_else(|| Target {
            kind: self.kind.clone(),
            path: self.path.clone(),
            ..Target::default()
        })
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preview {
    pub items: Vec<PreviewItem>,
    pub total_bytes: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Removed {
    pub kind: String,
    pub path: String,
    pub bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Skipped {
    pub kind: String,
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunResult {
    pub removed: Vec<Removed>,
    pub skipped: Vec<Skipped>,
    pub bytes_freed: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ScanResponse {
    report: Option<Report>,
    error: Option<String>,
}

// ---- derived figures ----------------------------------------------------------------------------

/// The category ids in display order with their labels and colours.
pub const CATEGORIES: [(&str, &str, &str); 7] = [
    ("docker", "Docker", "var(--violet)"),
    ("worktrees", "Frogg worktrees", "var(--cyan)"),
    ("agent_worktrees", "Other worktrees", "var(--cyan-dim)"),
    ("projects", "Projects", "var(--deep)"),
    ("build_caches", "Build caches", "var(--mint)"),
    ("sessions", "Sessions", "var(--amber)"),
    ("frogg_home", "Frogg home", "var(--host-6)"),
];

/// A colour per node kind for the map.
pub fn kind_colour(kind: &str) -> &'static str {
    match kind {
        "project" => "var(--deep)",
        "worktree" => "var(--cyan)",
        "agent_worktree" => "var(--cyan-dim)",
        "build_cache" => "var(--mint)",
        "session" => "var(--amber)",
        "docker" => "var(--violet)",
        "frogg_home" => "var(--host-6)",
        "dir" => "var(--deep)",
        "dir_ignored" => "var(--mint)",
        "file" => "var(--faint)",
        _ => "var(--faint)",
    }
}

/// Whether Frogg made the worktree at `path`: as the last report says, or for a new one, whether
/// it is in a Frogg home's `worktrees` folder.
fn frogg_owned(path: &str, known: &[Worktree]) -> bool {
    if let Some(w) = known.iter().find(|w| w.path == path) {
        return w.owner == "frogg";
    }
    let path = path.replace('\\', "/");
    path.split_once("/.frogg")
        .and_then(|(_, rest)| rest.split_once('/'))
        .is_some_and(|(_, rest)| rest.starts_with("worktrees/"))
}

/// Per-category bytes from the live node set while a scan runs (the report replaces it).
/// Build caches sit inside worktrees and projects, so this counts them both ways, like the
/// daemon's categories. `known` is the last report's worktrees: blocks carry no owner.
pub fn live_categories(nodes: &[Node], known: &[Worktree]) -> HashMap<&'static str, f64> {
    let mut out: HashMap<&'static str, f64> = HashMap::new();
    for n in nodes {
        let k = match n.kind.as_str() {
            "project" => "projects",
            "worktree" if frogg_owned(n.path.as_deref().unwrap_or(&n.id), known) => "worktrees",
            "worktree" => "agent_worktrees",
            "build_cache" => "build_caches",
            "session" => "sessions",
            "docker" => "docker",
            "frogg_home" => "frogg_home",
            _ => continue,
        };
        *out.entry(k).or_default() += n.bytes;
    }
    out
}

pub fn report_categories(r: &Report) -> HashMap<&'static str, f64> {
    CATEGORIES
        .iter()
        .map(|(id, _, _)| {
            let b = r
                .categories
                .iter()
                .find(|c| c.id == *id)
                .map(|c| c.bytes)
                .unwrap_or(0.0);
            (*id, b)
        })
        .collect()
}

/// The three overview cards: Frogg-managed, reclaimable now, not Frogg.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Cards {
    pub managed: f64,
    /// What the Clean up tab adds up to; None until a first report says what can go.
    pub reclaimable: Option<f64>,
    pub outside: f64,
}

pub fn cards(r: &Report, now: f64) -> Cards {
    let cat = report_categories(r);
    let known = cat["projects"]
        + cat["worktrees"]
        + cat["agent_worktrees"]
        + cat["sessions"]
        + cat["docker"]
        + cat["frogg_home"];
    let used = r.disk.as_ref().map(|d| d.used_bytes).unwrap_or(known);
    Cards {
        managed: cat["worktrees"] + cat["sessions"] + cat["frogg_home"],
        reclaimable: Some(super::disk_clean::reclaimable(r, now)),
        outside: r.docker.as_ref().map(Docker::total).unwrap_or(0.0) + (used - known).max(0.0),
    }
}

/// Live cards from the node stream. Blocks do not say what can go, so reclaimable stays at the
/// last report's, which is also what the Clean up tab lists meanwhile.
pub fn live_cards(nodes: &[Node], disk: Option<&Disk>, last: Option<&Report>, now: f64) -> Cards {
    let cat = live_categories(nodes, last.map_or(&[], |r| &r.worktrees));
    let g = |k: &str| cat.get(k).copied().unwrap_or(0.0);
    let known = g("projects")
        + g("worktrees")
        + g("agent_worktrees")
        + g("sessions")
        + g("docker")
        + g("frogg_home");
    let used = disk.map(|d| d.used_bytes).unwrap_or(known);
    Cards {
        managed: g("worktrees") + g("sessions") + g("frogg_home"),
        reclaimable: last.map(|r| super::disk_clean::reclaimable(r, now)),
        outside: g("docker") + (used - known).max(0.0),
    }
}

// ---- treemap ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Ordered split treemap: keeps `values` in the order given, recursively splitting the list where
/// the two halves' weights are closest and cutting the box across its longer side, so blocks stay
/// near 1:1 without a big-to-small spiral. One rect per input index; zero values get an empty rect.
pub fn squarify(values: &[f64], r: Rect) -> Vec<Rect> {
    let mut out = vec![
        Rect {
            x: r.x,
            y: r.y,
            w: 0.0,
            h: 0.0
        };
        values.len()
    ];
    let order: Vec<usize> = (0..values.len()).filter(|i| values[*i] > 0.0).collect();
    if order.is_empty() || r.w <= 0.0 || r.h <= 0.0 {
        return out;
    }
    fn split(values: &[f64], idx: &[usize], r: Rect, out: &mut [Rect]) {
        if idx.len() == 1 {
            out[idx[0]] = r;
            return;
        }
        let total: f64 = idx.iter().map(|i| values[*i]).sum();
        let mut acc = 0.0;
        let mut cut = 1;
        let mut best = f64::INFINITY;
        for (n, i) in idx[..idx.len() - 1].iter().enumerate() {
            acc += values[*i];
            let d = (total / 2.0 - acc).abs();
            if d < best {
                best = d;
                cut = n + 1;
            }
        }
        let left: f64 = idx[..cut].iter().map(|i| values[*i]).sum();
        let f = if total > 0.0 { left / total } else { 0.5 };
        let (a, b) = if r.w >= r.h {
            let w = r.w * f;
            (
                Rect { w, ..r },
                Rect {
                    x: r.x + w,
                    w: r.w - w,
                    ..r
                },
            )
        } else {
            let h = r.h * f;
            (
                Rect { h, ..r },
                Rect {
                    y: r.y + h,
                    h: r.h - h,
                    ..r
                },
            )
        };
        split(values, &idx[..cut], a, out);
        split(values, &idx[cut..], b, out);
    }
    split(values, &order, r, &mut out);
    out
}

/// A block in the laid-out map.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub key: String,
    pub label: String,
    pub path: Option<String>,
    pub kind: String,
    pub bytes: f64,
    pub rect: Rect,
    pub depth: usize,
    pub frame: bool,
}

/// The map's tree: virtual group frames over the streamed nodes.
#[derive(Debug, Clone)]
struct TNode {
    key: String,
    label: String,
    path: Option<String>,
    kind: String,
    own: f64,
    kids: Vec<usize>,
    /// Kids nested inside this node's own bytes (build caches), not added to it.
    inner: bool,
}

/// Header strip on frames, in px.
pub const FRAME_HEAD: f64 = 17.0;
const PAD: f64 = 2.0;

/// Lays the node set into a `w`×`h` map, groups first (Projects, Sessions, Docker, Frogg home),
/// each project framing its worktrees and caches with the rest of its checkout as one leaf.
/// `zoom` is a block key to show alone.
pub fn layout(nodes: &[Node], w: f64, h: f64, zoom: Option<&str>) -> Vec<Block> {
    let mut t: Vec<TNode> = Vec::new();
    let mut idx: HashMap<&str, usize> = HashMap::new();
    let group = |t: &mut Vec<TNode>, key: &str, label: &str, kind: &str| {
        t.push(TNode {
            key: key.into(),
            label: label.into(),
            path: None,
            kind: kind.into(),
            own: 0.0,
            kids: vec![],
            inner: false,
        });
        t.len() - 1
    };
    let root = group(&mut t, "root", "All", "root");
    let groups = [
        ("g:projects", "Projects", "project"),
        ("g:sessions", "Sessions", "session"),
        ("g:docker", "Docker", "docker"),
        ("g:frogg_home", "Frogg home", "frogg_home"),
    ];
    let gi: Vec<usize> = groups
        .iter()
        .map(|(k, l, kind)| group(&mut t, k, l, kind))
        .collect();
    t[root].kids = gi.clone();
    for n in nodes {
        let kind = if n.kind == "dir" && n.ignored {
            "dir_ignored".to_string()
        } else if n.kind == "worktree"
            && (n.id.contains("/.claude/worktrees/") || n.id.contains("codex"))
        {
            "agent_worktree".to_string()
        } else {
            n.kind.clone()
        };
        idx.insert(n.id.as_str(), t.len());
        t.push(TNode {
            key: n.id.clone(),
            label: n.label.clone(),
            path: n.path.clone(),
            kind,
            own: n.bytes.max(0.0),
            kids: vec![],
            inner: false,
        });
    }
    for n in nodes {
        let me = idx[n.id.as_str()];
        let parent = n
            .parent_id
            .as_deref()
            .and_then(|p| idx.get(p).copied())
            .unwrap_or(match n.kind.as_str() {
                "session" => gi[1],
                "docker" => gi[2],
                "frogg_home" => gi[3],
                _ => gi[0],
            });
        if matches!(n.kind.as_str(), "build_cache" | "dir" | "file") && parent >= gi.len() + 1 {
            t[me].inner = true;
        }
        t[parent].kids.push(me);
    }
    // A drilled node shows its folder listing, which already contains its caches.
    let drilled: Vec<usize> = (gi.len() + 1..t.len())
        .filter(|i| {
            t[*i]
                .kids
                .iter()
                .any(|k| matches!(t[*k].kind.as_str(), "dir" | "dir_ignored" | "file"))
        })
        .collect();
    for i in drilled {
        let kids = std::mem::take(&mut t[i].kids);
        t[i].kids = kids
            .into_iter()
            .filter(|k| t[*k].kind != "build_cache")
            .collect();
    }
    // Leaves for the part of a node's own bytes its inner caches don't cover.
    let real = t.len();
    for i in gi.len() + 1..real {
        let inner: f64 = t[i]
            .kids
            .iter()
            .filter(|k| t[**k].inner)
            .map(|k| t[*k].own)
            .sum();
        if t[i].kids.is_empty() {
            continue;
        }
        let rest = (t[i].own - inner).max(0.0);
        if rest > 0.0 {
            let label = match t[i].kind.as_str() {
                "project" => "checkout",
                "dir" | "dir_ignored" => "files",
                _ => "source",
            };
            let kind = t[i].kind.clone();
            t.push(TNode {
                key: format!("{}#rest", t[i].key),
                label: label.into(),
                path: t[i].path.clone(),
                kind,
                own: rest,
                kids: vec![],
                inner: true,
            });
            let k = t.len() - 1;
            t[i].kids.push(k);
        }
    }
    fn value(t: &[TNode], i: usize) -> f64 {
        let n = &t[i];
        if n.kids.is_empty() {
            return n.own;
        }
        let inner: f64 = n
            .kids
            .iter()
            .filter(|k| t[**k].inner)
            .map(|k| value(t, *k))
            .sum();
        let outer: f64 = n
            .kids
            .iter()
            .filter(|k| !t[**k].inner)
            .map(|k| value(t, *k))
            .sum();
        n.own.max(inner) + outer
    }
    let start = zoom
        .and_then(|z| t.iter().position(|n| n.key == z))
        .unwrap_or(root);
    let mut out = Vec::new();
    fn place(t: &[TNode], i: usize, r: Rect, d: usize, out: &mut Vec<Block>) {
        if r.w < 2.0 || r.h < 2.0 {
            return;
        }
        let mut kids: Vec<usize> = t[i]
            .kids
            .iter()
            .copied()
            .filter(|k| value(t, *k) > 0.0)
            .collect();
        // Name order: sizes stay mixed across the map instead of spiralling big-to-small.
        kids.sort_by_cached_key(|k| t[*k].label.to_lowercase());
        let frame = !kids.is_empty() && r.w > 46.0 && r.h > 40.0 && d < 5;
        if d > 0 {
            out.push(Block {
                key: t[i].key.clone(),
                label: t[i].label.clone(),
                path: t[i].path.clone(),
                kind: t[i].kind.clone(),
                bytes: value(t, i),
                rect: r,
                depth: d,
                frame,
            });
        }
        if frame {
            let hd = if d > 0 { FRAME_HEAD } else { 0.0 };
            let inside = Rect {
                x: r.x + PAD,
                y: r.y + hd + PAD,
                w: (r.w - 2.0 * PAD).max(0.0),
                h: (r.h - hd - 2.0 * PAD).max(0.0),
            };
            let vals: Vec<f64> = kids.iter().map(|k| value(t, *k)).collect();
            for (k, kr) in kids.iter().zip(squarify(&vals, inside)) {
                place(t, *k, kr, d + 1, out);
            }
        }
    }
    place(
        &t,
        start,
        Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        },
        0,
        &mut out,
    );
    out
}

/// Breadcrumbs for a zoomed block: (key, label) from the top.
pub fn crumbs(nodes: &[Node], zoom: &str) -> Vec<(String, String)> {
    let by: HashMap<&str, &Node> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut out = Vec::new();
    let mut cur = by.get(zoom).copied();
    if cur.is_none() {
        if let Some(rest) = zoom.strip_prefix("g:") {
            return vec![(zoom.to_owned(), group_label(rest).to_owned())];
        }
    }
    while let Some(n) = cur {
        out.push((n.id.clone(), n.label.clone()));
        cur = n.parent_id.as_deref().and_then(|p| by.get(p).copied());
    }
    out.reverse();
    out
}

fn group_label(id: &str) -> &'static str {
    match id {
        "projects" => "Projects",
        "sessions" => "Sessions",
        "docker" => "Docker",
        _ => "Frogg home",
    }
}

/// Inserts or replaces one streamed worktree state by path.
pub fn fold_worktree(v: &mut Vec<Worktree>, w: Worktree) {
    match v.iter_mut().find(|x| x.path == w.path) {
        Some(x) => *x = w,
        None => v.push(w),
    }
}

/// Nodes rebuilt from a final report, for cached scans that streamed no blocks.
pub fn nodes_from_report(r: &Report) -> Vec<Node> {
    let mut out = Vec::new();
    for p in &r.projects {
        out.push(Node {
            id: format!("project:{}", p.root_path),
            parent_id: None,
            kind: "project".into(),
            label: p.name.clone(),
            path: Some(p.root_path.clone()),
            bytes: p.checkout_bytes,
            ..Default::default()
        });
    }
    let project_of = |root: &str| {
        r.projects
            .iter()
            .any(|p| p.root_path == root)
            .then(|| format!("project:{root}"))
    };
    for w in &r.worktrees {
        out.push(Node {
            id: format!("worktree:{}", w.path),
            parent_id: project_of(&w.repo_root),
            kind: "worktree".into(),
            label: tail(&w.path).into(),
            path: Some(w.path.clone()),
            bytes: w.bytes,
            ..Default::default()
        });
    }
    for c in &r.build_caches {
        let parent = c
            .worktree_path
            .as_ref()
            .map(|w| format!("worktree:{w}"))
            .or_else(|| c.project_root.as_deref().and_then(project_of));
        out.push(Node {
            id: format!("cache:{}", c.path),
            parent_id: parent,
            kind: "build_cache".into(),
            label: c.kind.clone(),
            path: Some(c.path.clone()),
            bytes: c.bytes,
            ..Default::default()
        });
    }
    for s in &r.sessions {
        out.push(Node {
            id: format!("session:{}", s.agent_id),
            parent_id: None,
            kind: "session".into(),
            label: s.title.clone().unwrap_or_else(|| s.agent_id.clone()),
            path: Some(s.cwd.clone()),
            bytes: s.record_bytes,
            ..Default::default()
        });
    }
    if let Some(d) = &r.docker {
        for (id, label, b) in [
            ("images", "images", d.images_bytes),
            ("containers", "containers", d.containers_bytes),
            ("volumes", "volumes", d.volumes_bytes),
            ("build_cache", "build cache", d.build_cache_bytes),
        ] {
            out.push(Node {
                id: format!("docker:{id}"),
                parent_id: None,
                kind: "docker".into(),
                label: label.into(),
                path: None,
                bytes: b,
                ..Default::default()
            });
        }
    }
    if r.frogg_home_bytes > 0.0 {
        out.push(Node {
            id: "frogg_home".into(),
            parent_id: None,
            kind: "frogg_home".into(),
            label: "~/.frogg".into(),
            path: None,
            bytes: r.frogg_home_bytes,
            ..Default::default()
        });
    }
    out
}

/// The last path segment.
/// Directories in a listing big enough to expand one level further: each at least a fifth of
/// the listing's total, the largest few only.
pub fn big_dirs(entries: &[DirEntry]) -> Vec<String> {
    const SHARE: f64 = 0.2;
    const MAX: usize = 3;
    let total: f64 = entries.iter().map(|e| e.bytes).sum();
    if total <= 0.0 {
        return vec![];
    }
    let mut big: Vec<&DirEntry> = entries
        .iter()
        .filter(|e| e.is_dir && e.bytes / total >= SHARE)
        .collect();
    big.sort_by(|a, b| b.bytes.total_cmp(&a.bytes));
    big.into_iter()
        .take(MAX)
        .map(|e| format!("dir:{}", e.path))
        .collect()
}

pub fn tail(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
}

/// Upserts a streamed node (ids are stable, so a re-measure replaces it in place).
pub fn fold(nodes: &mut Vec<Node>, n: Node) {
    match nodes.iter_mut().find(|m| m.id == n.id) {
        Some(m) => *m = n,
        None => nodes.push(n),
    }
}

/// Bytes as the mockup shows them: "3.3G", "68M", "502G".
pub fn short(b: f64) -> String {
    let units = ["B", "K", "M", "G", "T"];
    let mut v = b.max(0.0);
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if v < 10.0 && i > 0 {
        format!("{v:.1}{}", units[i])
    } else {
        format!("{}{}", v.round(), units[i])
    }
}

/// Takes removed items out of a report. A worktree's build folders go with it.
pub fn forget(r: &mut Report, gone: &[Removed]) {
    let inside = super::disk_clean::inside;
    for g in gone {
        match g.kind.as_str() {
            "docker_build_cache" => {
                if let Some(d) = &mut r.docker {
                    d.build_cache_bytes = (d.build_cache_bytes - d.prunable()).max(0.0);
                    d.build_cache_prunable_bytes = Some(0.0);
                }
            }
            "category" => {
                for a in r.owned.iter_mut().filter(|a| a.id == g.path) {
                    a.bytes = (a.bytes - g.bytes).max(0.0);
                    a.reclaimable_bytes = Some(0.0);
                }
            }
            _ => {
                r.worktrees.retain(|w| !inside(&w.path, &g.path));
                for w in r.worktrees.iter_mut().filter(|w| inside(&g.path, &w.path)) {
                    w.bytes = (w.bytes - g.bytes).max(0.0);
                    if g.kind == "build_cache" {
                        w.build_cache_bytes = (w.build_cache_bytes - g.bytes).max(0.0);
                    }
                }
                r.build_caches.retain(|c| !inside(&c.path, &g.path));
            }
        }
    }
}

/// How long a kept-because-open worktree has gone unused, in ms, once that is over a day: the
/// later of its git activity and its sessions'.
pub fn idle_ms(w: &Worktree, sessions: &[SessionUse], now: f64) -> Option<f64> {
    let inside = |cwd: &str| {
        cwd.strip_prefix(w.path.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
    };
    let last = sessions
        .iter()
        .filter(|s| inside(&s.cwd))
        .filter_map(|s| s.last_activity_at)
        .fold(w.last_activity_at, f64::max);
    (w.in_use && last > 0.0 && now - last > 86_400_000.0).then_some(now - last)
}

/// Reason codes as words.
pub fn reason_text(r: &str) -> &'static str {
    match r {
        "uncommitted" => "uncommitted changes",
        "in_use" => "in use",
        "locked" => "locked",
        "unmerged" => "not merged",
        "unknown_state" => "state unknown",
        "not_found" => "not found",
        "not_a_cache" => "not a build cache",
        "holds_worktree" => "another worktree is inside it",
        "tracked" => "tracked by git",
        "failed" => "couldn't be removed",
        _ => "kept",
    }
}

// ---- store --------------------------------------------------------------------------------------

/// The cleanup sheet's step.
#[derive(Debug, Clone, PartialEq)]
pub enum Clean {
    Closed,
    Loading,
    Preview(Preview),
    Running,
    Done(RunResult),
    Failed(String),
}

#[derive(Clone, Copy)]
pub struct Storage {
    pub status: RwSignal<Option<Status>>,
    pub report: RwSignal<Option<Report>>,
    /// Blocks measured so far (live during a scan, then the final set).
    pub nodes: RwSignal<Vec<Node>>,
    pub scanning: RwSignal<bool>,
    pub phase: RwSignal<String>,
    pub scanned: RwSignal<f64>,
    pub completed: RwSignal<u64>,
    pub total: RwSignal<Option<u64>>,
    /// Id of the node just measured, for the ticker and the scanning shimmer.
    pub current: RwSignal<Option<String>>,
    pub error: RwSignal<Option<String>>,
    pub clean: RwSignal<Clean>,
    /// Worktree/cache targets ticked in the tables.
    pub picked: RwSignal<Vec<Target>>,
    /// Node being listed by `drill`.
    pub drilling: RwSignal<Option<String>>,
    /// When the shown report was produced (ms), fresh or from the local cache.
    pub scanned_at: RwSignal<Option<f64>>,
    /// Worktree git states streamed so far in the scan's `git` phase (the report replaces them).
    pub git_states: RwSignal<Vec<Worktree>>,
    pub mock: bool,
}

thread_local! {
    static STORE: Cell<Option<Storage>> = const { Cell::new(None) };
    static SCAN_SEQ: Cell<u64> = const { Cell::new(0) };
}

fn reset(s: Storage) {
    SCAN_SEQ.with(|q| q.set(q.get() + 1));
    s.status.set(None);
    s.report.set(None);
    s.nodes.set(vec![]);
    s.scanning.set(false);
    s.phase.set(String::new());
    s.scanned.set(0.0);
    s.completed.set(0);
    s.total.set(None);
    s.current.set(None);
    s.error.set(None);
    s.clean.set(Clean::Closed);
    s.picked.set(vec![]);
    s.scanned_at.set(None);
    s.git_states.set(vec![]);
}

/// The last report per host survives reloads, so reopening Storage shows it at once instead of
/// walking the disk again; Rescan replaces it.
fn cache_key() -> Option<String> {
    let host = super::get().hosts.active_id.get_untracked()?;
    Some(format!("frogg-next:storage-report:{host}"))
}

fn save_cached(key: Option<&str>, report: &Value) {
    if report.is_null() || store().mock {
        return;
    }
    if let Some(key) = key {
        super::storage::set_json(
            key,
            &serde_json::json!({ "at": js_sys::Date::now(), "report": report }),
        );
    }
}

/// `?mock=storage` in the page URL: the tool runs on canned data with a simulated scan.
pub fn mock_mode() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.contains("mock=storage"))
}

pub fn store() -> Storage {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let mock = mock_mode();
    let s = detached(
        move || Storage {
            status: RwSignal::new(None),
            report: RwSignal::new(None),
            nodes: RwSignal::new(vec![]),
            scanning: RwSignal::new(false),
            phase: RwSignal::new(String::new()),
            scanned: RwSignal::new(0.0),
            completed: RwSignal::new(0),
            total: RwSignal::new(None),
            current: RwSignal::new(None),
            error: RwSignal::new(None),
            clean: RwSignal::new(Clean::Closed),
            picked: RwSignal::new(vec![]),
            drilling: RwSignal::new(None),
            scanned_at: RwSignal::new(None),
            git_states: RwSignal::new(vec![]),
            mock,
        },
        reset,
    );
    STORE.with(|c| c.set(Some(s)));
    s
}

/// Whether the active host offers the tool (reactive).
pub fn available() -> bool {
    mock_mode() || super::config::feature(FEATURE) == Some(true)
}

fn payload(f: &frogg_client_core::SessionFrame) -> Value {
    serde_json::from_str::<Value>(f.raw.get())
        .ok()
        .map(|v| v["payload"].clone())
        .unwrap_or(Value::Null)
}

fn decode<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, String> {
    serde_json::from_value(v).map_err(err_text)
}

impl Storage {
    pub fn load_status(self) {
        if self.mock {
            self.status.set(Some(super::disk_mock::status()));
            return;
        }
        let Ok(c) = super::config::need() else { return };
        spawn_local(async move {
            let res = c
                .storage_status()
                .await
                .map_err(err_text)
                .and_then(decode::<Status>);
            match res {
                Ok(st) if st.error.is_none() => {
                    self.status.try_set(Some(st));
                }
                Ok(st) => {
                    self.error.try_set(st.error);
                }
                Err(e) => {
                    self.error.try_set(Some(e));
                }
            }
        });
    }

    /// Starts a scan; progress frames fold into `nodes` as they arrive.
    pub fn scan(self, refresh: bool) {
        if self.scanning.get_untracked() {
            return;
        }
        let seq = SCAN_SEQ.with(|q| {
            q.set(q.get() + 1);
            q.get()
        });
        self.scanning.set(true);
        self.error.set(None);
        self.nodes.set(vec![]);
        self.scanned.set(0.0);
        self.completed.set(0);
        self.total.set(None);
        self.git_states.set(vec![]);
        self.phase.set("discovering".into());
        if self.mock {
            super::disk_mock::run_scan(self, seq);
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.scanning.set(false);
                self.error.set(Some(e));
                return;
            }
        };
        let request_id = format!("storage-scan-{}", js_sys::Date::now() as u64);
        let rid = request_id.clone();
        // The host scanned, even if another is active by the time the report arrives.
        let key = cache_key();
        let sub = c.subscribe(move |ev| {
            let frogg_client_core::Event::Session(f) = ev else {
                return;
            };
            if f.kind != PROGRESS {
                return;
            }
            let Ok(p) = decode::<Progress>(payload(f)) else {
                return;
            };
            if p.scan_id != rid || SCAN_SEQ.with(|q| q.get()) != seq {
                return;
            }
            self.apply(p);
        });
        spawn_local(async move {
            let mut res = c
                .storage_scan(&request_id, refresh, Some(SCAN_TIMEOUT_MS))
                .await
                .map_err(err_text);
            if let Some(report) = res.as_mut().ok().and_then(|v| v["report"].as_object_mut()) {
                if !report.contains_key("owned") {
                    let owned = super::disk_clean::list_owned(&c).await;
                    report.insert(
                        "owned".into(),
                        owned.unwrap_or_else(|_| Value::Array(vec![])),
                    );
                }
            }
            let res = res
                .inspect(|v| save_cached(key.as_deref(), &v["report"]))
                .and_then(decode::<ScanResponse>);
            c.unsubscribe(sub);
            if SCAN_SEQ.with(|q| q.get()) != seq {
                return;
            }
            self.finish(res.and_then(|r| match (r.report, r.error) {
                (_, Some(e)) => Err(e),
                (Some(r), None) => Ok(r),
                (None, None) => Err("The host returned no report.".into()),
            }));
        });
    }

    pub(super) fn apply(self, p: Progress) {
        self.phase.set(p.phase);
        self.scanned.set(p.scanned_bytes);
        self.completed.set(p.completed);
        self.total.set(p.total);
        if let Some(n) = p.node {
            self.current.set(Some(n.id.clone()));
            self.nodes.update(|v| fold(v, n));
        }
        if let Some(w) = p.worktree {
            self.git_states.update(|v| fold_worktree(v, w));
        }
    }

    /// On opening the tool: the last report at once, and a new scan when it is old or missing.
    pub fn open(self) {
        self.load_status();
        if self.mock || self.scanning.get_untracked() {
            return;
        }
        if self.report.with_untracked(Option::is_none) {
            self.load_cached();
        }
        let at = self.scanned_at.get_untracked();
        if at.is_none_or(|at| js_sys::Date::now() - at > FRESH_MS) {
            self.scan(false);
        }
    }

    /// Shows the last report saved for the active host, if any. True when one was loaded.
    pub fn load_cached(self) -> bool {
        let Some(key) = cache_key() else { return false };
        let Some(c) = super::storage::get_json::<Value>(&key) else {
            return false;
        };
        let Ok(r) = decode::<Report>(c["report"].clone()) else {
            return false;
        };
        self.nodes.set(vec![]);
        self.finish(Ok(r));
        true
    }

    pub(super) fn finish(self, res: Result<Report, String>) {
        self.scanning.try_set(false);
        self.current.try_set(None);
        match res {
            Ok(r) => {
                // The host's own time: the report may be one it made for another device.
                let at = js_sys::Date::parse(&r.computed_at);
                let now = js_sys::Date::now();
                let at = if at.is_finite() { at.min(now) } else { now };
                self.scanned_at.try_set(Some(at));
                if self.nodes.with_untracked(|n| n.is_empty()) {
                    self.nodes.try_set(nodes_from_report(&r));
                }
                self.status.try_set(Some(Status {
                    hostname: r.hostname.clone(),
                    disk: r.disk.clone(),
                    low_space: r.low_space,
                    low_space_threshold_bytes: r.low_space_threshold_bytes,
                    error: None,
                }));
                self.phase.try_set("done".into());
                self.report.try_set(Some(r));
            }
            Err(e) => {
                self.error.try_set(Some(e));
            }
        }
    }

    /// Dry run.
    pub fn preview(self, targets: Vec<Target>) {
        self.clean.set(Clean::Loading);
        if self.mock {
            let p = super::disk_mock::preview(self.report.get_untracked().as_ref(), targets);
            self.clean.set(Clean::Preview(p));
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                self.clean.set(Clean::Failed(e));
                return;
            }
        };
        spawn_local(async move {
            let sent = serde_json::to_value(&targets).unwrap_or(Value::Null);
            let mut res = c
                .storage_preview_cleanup(Some(sent), Some(CLEAN_TIMEOUT_MS))
                .await
                .map_err(err_text)
                .and_then(decode::<Preview>);
            for i in res.iter_mut().flat_map(|p| &mut p.items) {
                let same = |t: &&Target| t.kind == i.kind && t.path == i.path;
                i.asked = targets.iter().find(same).cloned();
            }
            if self.clean.get_untracked() != Clean::Loading {
                return;
            }
            self.clean.try_set(match res {
                Ok(p) => match p.error.clone() {
                    Some(e) => Clean::Failed(e),
                    None => Clean::Preview(p),
                },
                Err(e) => Clean::Failed(e),
            });
        });
    }

    /// Starts the cleanup of `targets` as a background job, then rescans with fresh sizes. The
    /// sheet shows its progress and can be closed; the result lands in the sheet if it is still
    /// open, otherwise in a toast.
    pub fn run(self, targets: Vec<Target>) {
        if targets.is_empty() || super::disk_job::running() {
            return;
        }
        self.clean.set(Clean::Running);
        super::disk_job::start(targets.len());
        if self.mock {
            let r = super::disk_mock::run(self, &targets);
            let steps = targets
                .iter()
                .map(|t| {
                    let b = r
                        .removed
                        .iter()
                        .find(|x| x.path == t.path)
                        .map_or(0.0, |x| x.bytes);
                    (super::disk_job::label(t), b)
                })
                .collect();
            super::disk_job::simulate(steps, move || self.ran(Ok(r)));
            return;
        }
        let c = match super::config::need() {
            Ok(c) => c,
            Err(e) => {
                super::disk_job::finish(0.0, 0, 0, None, false);
                self.clean.set(Clean::Failed(e));
                return;
            }
        };
        spawn_local(async move {
            let r = super::disk_job::run_targets(&c, &targets).await;
            // Part of a long list may be gone before one part fails.
            self.ran(match r.error.clone() {
                Some(e) if r.removed.is_empty() => Err(e),
                _ => Ok(r),
            });
        });
    }

    fn ran(self, res: Result<RunResult, String>) {
        // A toast only when the sheet was closed while the job ran.
        let toast = self.clean.get_untracked() != Clean::Running;
        match &res {
            Ok(r) => super::disk_job::finish(
                r.bytes_freed,
                r.removed.len(),
                r.skipped.len(),
                None,
                toast,
            ),
            Err(e) => super::disk_job::finish(0.0, 0, 0, Some(e.clone()), toast),
        }
        if !toast {
            self.clean.try_set(match &res {
                Ok(r) => Clean::Done(r.clone()),
                Err(e) => Clean::Failed(e.clone()),
            });
        }
        if let Ok(r) = res {
            self.picked.try_set(vec![]);
            self.after_clean(&r.removed);
        }
    }

    /// Takes what was removed out of the shown report at once, then scans again.
    pub(super) fn after_clean(self, gone: &[Removed]) {
        self.report.try_update(|r| {
            if let Some(r) = r {
                forget(r, gone);
            }
        });
        if !self.mock {
            self.load_status();
            self.scan(true);
        }
    }

    /// Lists one level under a node's path and folds the children in as `dir`/`file` nodes,
    /// so the map can zoom into them. Re-drilling replaces the previous listing.
    pub fn drill(self, node_id: String, then: Callback<String>) {
        let Some(path) = self.nodes.with_untracked(|n| {
            n.iter()
                .find(|x| x.id == node_id)
                .and_then(|x| x.path.clone())
        }) else {
            return;
        };
        let c = if mock_mode() {
            None
        } else {
            super::config::need().ok()
        };
        if c.is_none() && !mock_mode() {
            return;
        }
        self.drilling.set(Some(node_id.clone()));
        spawn_local(async move {
            let res = match c {
                Some(c) => c
                    .storage_list_dir(&path, Some(CLEAN_TIMEOUT_MS))
                    .await
                    .map_err(err_text)
                    .and_then(decode::<DirListing>),
                None => Ok(super::disk_mock::list_dir(&path)),
            };
            self.drilling.try_set(None);
            match res {
                Ok(l) if l.error.is_none() => {
                    let big = big_dirs(&l.entries);
                    self.fold_listing(&node_id, l.entries);
                    for child in big {
                        self.expand_quiet(child);
                    }
                    then.run(node_id);
                }
                Ok(l) => {
                    self.error.try_set(l.error);
                }
                Err(e) => {
                    self.error.try_set(Some(e));
                }
            }
        });
    }

    /// Replaces a node's `dir`/`file` children with a fresh listing.
    fn fold_listing(self, node_id: &str, entries: Vec<DirEntry>) {
        self.nodes.try_update(|ns| {
            ns.retain(|x| {
                x.parent_id.as_deref() != Some(node_id)
                    || !matches!(x.kind.as_str(), "dir" | "file")
            });
            for e in entries {
                ns.push(Node {
                    id: format!("dir:{}", e.path),
                    parent_id: Some(node_id.to_string()),
                    kind: if e.is_dir { "dir" } else { "file" }.into(),
                    label: e.name,
                    path: Some(e.path),
                    bytes: e.bytes,
                    modified_at: Some(e.modified_at),
                    ignored: e.ignored,
                });
            }
        });
    }

    /// Lists one big child a level deeper in the background (no zoom, no spinner), so a large
    /// block shows its own structure instead of an opaque tile. Errors are dropped.
    fn expand_quiet(self, node_id: String) {
        let Some(path) = self.nodes.with_untracked(|n| {
            n.iter()
                .find(|x| x.id == node_id)
                .and_then(|x| x.path.clone())
        }) else {
            return;
        };
        let c = if mock_mode() {
            None
        } else {
            super::config::need().ok()
        };
        if c.is_none() && !mock_mode() {
            return;
        }
        spawn_local(async move {
            let res = match c {
                Some(c) => c
                    .storage_list_dir(&path, Some(CLEAN_TIMEOUT_MS))
                    .await
                    .map_err(err_text)
                    .and_then(decode::<DirListing>),
                None => Ok(super::disk_mock::list_dir(&path)),
            };
            if let Ok(l) = res {
                if l.error.is_none() {
                    self.fold_listing(&node_id, l.entries);
                }
            }
        });
    }

    pub fn toggle_pick(self, t: Target) {
        self.picked
            .update(|v| match v.iter().position(|x| *x == t) {
                Some(i) => {
                    v.remove(i);
                }
                None => v.push(t),
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_worktree_is_idle_after_a_day_without_use() {
        const HOUR: f64 = 3_600_000.0;
        let now = 1000.0 * HOUR;
        let mut w = Worktree {
            path: "/w/a".into(),
            in_use: true,
            last_activity_at: now - 50.0 * HOUR,
            ..Default::default()
        };
        let session = |cwd: &str, ago: f64| SessionUse {
            cwd: cwd.into(),
            last_activity_at: Some(now - ago * HOUR),
            ..Default::default()
        };
        assert_eq!(idle_ms(&w, &[], now), Some(50.0 * HOUR));
        // A neighbour with the same prefix is not inside it.
        assert_eq!(
            idle_ms(&w, &[session("/w/ab", 1.0)], now),
            Some(50.0 * HOUR)
        );
        assert_eq!(
            idle_ms(&w, &[session("/w/a/src", 30.0)], now),
            Some(30.0 * HOUR)
        );
        assert_eq!(idle_ms(&w, &[session("/w/a", 1.0)], now), None);
        w.in_use = false;
        assert_eq!(idle_ms(&w, &[], now), None);
    }

    fn node(id: &str, parent: Option<&str>, kind: &str, bytes: f64) -> Node {
        Node {
            id: id.into(),
            parent_id: parent.map(Into::into),
            kind: kind.into(),
            label: tail(id).into(),
            path: None,
            bytes,
            ..Default::default()
        }
    }

    #[test]
    fn squarify_keeps_blocks_squarish() {
        let vals = [2.8, 17.0, 0.6, 9.9, 4.8, 2.8, 8.1, 1.4, 5.5, 3.6, 16.0, 2.0];
        let rs = squarify(
            &vals,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1200.0,
                h: 900.0,
            },
        );
        let total: f64 = vals.iter().sum();
        // Blocks of any real size stay near square; slivers next to giants are unavoidable in order.
        for (v, r) in vals.iter().zip(rs) {
            let a = r.w.max(r.h) / r.w.min(r.h);
            if *v / total >= 0.05 {
                assert!(a < 2.5, "aspect {a}");
            }
        }
    }

    #[test]
    fn squarify_fills_the_box() {
        let r = Rect {
            x: 0.0,
            y: 0.0,
            w: 600.0,
            h: 400.0,
        };
        let vals = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0, 0.0];
        let rs = squarify(&vals, r);
        let area: f64 = rs.iter().map(|r| r.w * r.h).sum();
        assert!((area - 240_000.0).abs() < 1.0);
        for (v, q) in vals.iter().zip(&rs) {
            assert!((q.w * q.h - v / 24.0 * 240_000.0).abs() < 1.0);
            assert!(q.x >= -0.01 && q.y >= -0.01 && q.x + q.w <= 600.01 && q.y + q.h <= 400.01);
        }
    }

    #[test]
    fn layout_nests_worktrees_and_caches() {
        let nodes = vec![
            node("project:/r", None, "project", 100.0),
            node("worktree:/r/wt", Some("project:/r"), "worktree", 50.0),
            node(
                "cache:/r/wt/target",
                Some("worktree:/r/wt"),
                "build_cache",
                30.0,
            ),
            node("docker:images", None, "docker", 80.0),
        ];
        let b = layout(&nodes, 800.0, 500.0, None);
        let get = |k: &str| b.iter().find(|x| x.key == k).unwrap();
        assert_eq!(get("project:/r").bytes, 150.0);
        assert_eq!(get("worktree:/r/wt").bytes, 50.0);
        assert!(get("worktree:/r/wt").frame);
        assert_eq!(get("worktree:/r/wt#rest").bytes, 20.0);
        assert_eq!(get("g:docker").bytes, 80.0);
        let z = layout(&nodes, 800.0, 500.0, Some("worktree:/r/wt"));
        assert!(z.iter().all(|x| x.key != "docker:images"));
    }

    #[test]
    fn cards_do_not_double_count_caches() {
        let r = Report {
            worktrees: vec![Worktree {
                path: "/w".into(),
                bytes: 10.0,
                cleanable: true,
                ..Default::default()
            }],
            build_caches: vec![
                BuildCache {
                    path: "/w/target".into(),
                    bytes: 5.0,
                    worktree_path: Some("/w".into()),
                    ..Default::default()
                },
                BuildCache {
                    path: "/x/node_modules".into(),
                    bytes: 3.0,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(cards(&r, 0.0).reclaimable, Some(13.0));
        // A scan under way keeps that number instead of adding up every build folder it meets.
        let nodes = [node("cache:/y/target", None, "build_cache", 99.0)];
        assert_eq!(
            live_cards(&nodes, None, Some(&r), 0.0).reclaimable,
            Some(13.0)
        );
        assert_eq!(live_cards(&nodes, None, None, 0.0).reclaimable, None);
    }

    #[test]
    fn live_worktrees_count_for_their_owner() {
        let known = [Worktree {
            path: "/custom/a".into(),
            owner: "frogg".into(),
            ..Default::default()
        }];
        for (path, owned) in [
            ("/custom/a", true),
            ("/custom/b", false),
            ("/home/u/.frogg/worktrees/x/slug", true),
            ("C:\\Users\\u\\.frogg\\worktrees\\x\\slug", true),
            ("/home/u/.frogg/discord-triage/wt", false),
            ("/p/app/.claude/worktrees/agent", false),
        ] {
            assert_eq!(frogg_owned(path, &known), owned, "{path}");
        }
    }

    #[test]
    fn fold_replaces_by_id() {
        let mut v = vec![node("a", None, "project", 1.0)];
        fold(&mut v, node("a", None, "project", 2.0));
        fold(&mut v, node("b", None, "project", 3.0));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].bytes, 2.0);
    }

    #[test]
    fn big_dirs_picks_large_dirs_only() {
        let e = |p: &str, d: bool, b: f64| DirEntry {
            path: p.into(),
            is_dir: d,
            bytes: b,
            ..Default::default()
        };
        let l = [
            e("/a", true, 60.0),
            e("/b", false, 30.0),
            e("/c", true, 5.0),
            e("/d", true, 25.0),
        ];
        assert_eq!(
            big_dirs(&l),
            vec!["dir:/a".to_string(), "dir:/d".to_string()]
        );
        assert!(big_dirs(&[]).is_empty());
    }

    #[test]
    fn short_sizes() {
        assert_eq!(short(3.3 * 1024f64.powi(3)), "3.3G");
        assert_eq!(short(502.0 * 1024f64.powi(3)), "502G");
    }

    #[test]
    fn fold_worktree_replaces_by_path() {
        let w = |p: &str, n: i64| Worktree {
            path: p.into(),
            uncommitted_count: n,
            ..Default::default()
        };
        let mut v = vec![];
        fold_worktree(&mut v, w("/a", 1));
        fold_worktree(&mut v, w("/b", 0));
        fold_worktree(&mut v, w("/a", 3));
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].uncommitted_count, 3);
    }

    #[test]
    fn progress_decodes_streamed_worktree() {
        let p: Progress = serde_json::from_str(
            r#"{"scanId":"s","phase":"git","node":null,"worktree":{"path":"/a","merged":true},"scannedBytes":1,"completed":2,"total":3}"#,
        )
        .unwrap();
        assert!(p.worktree.unwrap().merged);
    }
}
