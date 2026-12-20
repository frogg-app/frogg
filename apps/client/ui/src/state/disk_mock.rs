//! Canned storage data for `?mock=storage` (screenshots and offline work on the Storage tool):
//! a host near full, a simulated scan that streams blocks like the daemon, and a cleanup that
//! honours the contract's safety rules.

use std::time::Duration;

use leptos::prelude::*;

use super::disk::Storage;
use super::disk::*;

const G: f64 = 1024.0 * 1024.0 * 1024.0;
const DAY: f64 = 86_400_000.0;

pub fn status() -> Status {
    Status {
        hostname: "frogg-dev".into(),
        disk: Some(disk()),
        low_space: true,
        low_space_threshold_bytes: 50.2 * G,
        error: None,
    }
}

fn disk() -> Disk {
    Disk {
        path: "/".into(),
        total_bytes: 502.0 * G,
        free_bytes: 3.3 * G,
        used_bytes: 498.7 * G,
    }
}

const ROOT: &str = "/home/frogg/projects/frogg-app/frogg";

/// (name, idle days, uncommitted, merged, in use, owner, size G, cache G, creator)
const WT: [(&str, f64, i64, bool, bool, &str, f64, f64, &str); 12] = [
    (
        "i-want-us-to-start",
        7.0,
        0,
        false,
        true,
        "frogg",
        14.0,
        12.1,
        "Port the rail",
    ),
    (
        "client-backup-restore",
        1.0,
        0,
        false,
        false,
        "frogg",
        13.0,
        11.4,
        "Backup restore",
    ),
    (
        "sneaky-hedgehog",
        58.0,
        8,
        true,
        false,
        "frogg",
        5.8,
        5.1,
        "Relay v2",
    ),
    (
        "mellow-kangaroo",
        59.0,
        0,
        true,
        false,
        "frogg",
        3.0,
        2.6,
        "Diff render",
    ),
    (
        "ui-next-demo",
        53.0,
        0,
        false,
        false,
        "frogg",
        3.0,
        2.6,
        "Demo build",
    ),
    (
        "tauri-shell",
        12.0,
        0,
        true,
        false,
        "frogg",
        6.2,
        5.0,
        "Tauri shell",
    ),
    (
        "agent-a1953f0c",
        21.0,
        0,
        true,
        false,
        "external",
        4.4,
        3.9,
        "Fix android",
    ),
    (
        "agent-b77e21d4",
        2.0,
        3,
        false,
        true,
        "external",
        2.1,
        1.5,
        "Daemon OOM",
    ),
    (
        "pairing-qr",
        38.0,
        0,
        true,
        false,
        "frogg",
        2.4,
        2.0,
        "Pairing QR",
    ),
    (
        "installer-msi",
        72.0,
        0,
        true,
        false,
        "frogg",
        1.9,
        1.6,
        "MSI installer",
    ),
    (
        "theme-pass",
        27.0,
        1,
        false,
        false,
        "frogg",
        1.2,
        0.8,
        "Theme pass",
    ),
    (
        "ws-auth", 5.0, 0, false, false, "frogg", 0.9, 0.6, "WS auth",
    ),
];

fn wt_path(name: &str, owner: &str) -> String {
    if owner == "external" {
        format!("{ROOT}/.claude/worktrees/{name}")
    } else {
        format!("/home/frogg/.frogg/worktrees/frogg/{name}")
    }
}

pub fn report() -> Report {
    let now = js_sys::Date::now();
    let mut worktrees = Vec::new();
    let mut caches = Vec::new();
    for (i, (name, idle, dirty, merged, in_use, owner, gb, cache, title)) in WT.iter().enumerate() {
        let path = wt_path(name, owner);
        let blocked = if *in_use {
            Some("in_use")
        } else if *dirty > 0 {
            Some("uncommitted")
        } else if !merged {
            Some("unmerged")
        } else {
            None
        };
        worktrees.push(Worktree {
            path: path.clone(),
            repo_root: ROOT.into(),
            owner: owner.to_string(),
            agent_kind: if *owner == "external" {
                "claude_agent"
            } else {
                "frogg"
            }
            .into(),
            branch: Some(if *owner == "external" {
                format!("worktree-{name}")
            } else {
                format!("frogg/{name}")
            }),
            last_activity_at: now - idle * DAY,
            merged: *merged,
            merged_into: merged.then(|| "origin/frogg-next".into()),
            uncommitted_count: *dirty,
            locked: false,
            missing: false,
            in_use: *in_use,
            bytes: gb * G,
            build_cache_bytes: cache * G,
            created_by: Some(CreatedBy {
                kind: if *owner == "external" {
                    "claude_agent"
                } else {
                    "frogg_agent"
                }
                .into(),
                id: format!("agent-{i}"),
                title: Some(title.to_string()),
            }),
            cleanable: blocked.is_none(),
            clean_blocked_reason: blocked.map(Into::into),
        });
        caches.push(BuildCache {
            path: format!("{path}/target"),
            kind: "target".into(),
            bytes: cache * 0.7 * G,
            worktree_path: Some(path.clone()),
            project_root: Some(ROOT.into()),
            in_use: *in_use,
        });
        caches.push(BuildCache {
            path: format!("{path}/node_modules"),
            kind: "node_modules".into(),
            bytes: cache * 0.3 * G,
            worktree_path: Some(path),
            project_root: Some(ROOT.into()),
            in_use: *in_use,
        });
    }
    let wt_frogg: f64 = worktrees
        .iter()
        .filter(|w| w.owner == "frogg")
        .map(|w| w.bytes)
        .sum();
    let wt_ext: f64 = worktrees
        .iter()
        .filter(|w| w.owner != "frogg")
        .map(|w| w.bytes)
        .sum();
    let cache_sum: f64 = caches.iter().map(|c| c.bytes).sum();
    let sessions: Vec<SessionUse> = [
        ("Port the rail", "claude", 0.42, true),
        ("Relay v2", "codex", 0.31, false),
        ("Diff render", "claude", 0.18, false),
        ("Fix android", "claude", 0.12, false),
        ("Theme pass", "codex", 0.06, false),
    ]
    .iter()
    .enumerate()
    .map(|(i, (t, p, gb, live))| SessionUse {
        agent_id: format!("agent-{i}"),
        provider: p.to_string(),
        title: Some(t.to_string()),
        cwd: ROOT.into(),
        live: *live,
        archived: false,
        last_activity_at: Some(now - (i as f64 * 3.0) * DAY),
        record_bytes: gb * G,
        worktree_bytes: 0.0,
    })
    .collect();
    let session_sum: f64 = sessions.iter().map(|s| s.record_bytes).sum();
    let docker = Docker {
        images_bytes: 68.6 * G,
        containers_bytes: 12.4 * G,
        volumes_bytes: 8.1 * G,
        build_cache_bytes: 21.6 * G,
        reclaimable_bytes: 60.0 * G,
    };
    let projects = vec![
        Project {
            root_path: ROOT.into(),
            name: "frogg".into(),
            project_id: Some("p1".into()),
            checkout_bytes: 9.4 * G,
            worktree_bytes: wt_frogg + wt_ext,
            build_cache_bytes: cache_sum,
            worktree_count: WT.len() as u64,
        },
        Project {
            root_path: "/home/frogg/projects/website".into(),
            name: "website".into(),
            project_id: Some("p2".into()),
            checkout_bytes: 2.2 * G,
            worktree_bytes: 0.0,
            build_cache_bytes: 0.0,
            worktree_count: 0,
        },
    ];
    Report {
        computed_at: String::new(),
        hostname: "frogg-dev".into(),
        disk: Some(disk()),
        low_space: true,
        low_space_threshold_bytes: 50.2 * G,
        categories: vec![
            Category {
                id: "projects".into(),
                bytes: 11.6 * G,
            },
            Category {
                id: "worktrees".into(),
                bytes: wt_frogg,
            },
            Category {
                id: "agent_worktrees".into(),
                bytes: wt_ext,
            },
            Category {
                id: "build_caches".into(),
                bytes: cache_sum,
            },
            Category {
                id: "sessions".into(),
                bytes: session_sum,
            },
            Category {
                id: "docker".into(),
                bytes: docker.total(),
            },
            Category {
                id: "frogg_home".into(),
                bytes: 1.8 * G,
            },
        ],
        projects,
        worktrees,
        build_caches: caches,
        sessions,
        docker: Some(docker),
        frogg_home_bytes: 1.8 * G,
    }
}

/// Streams the report's blocks over a few seconds, like the daemon's progress frames.
pub fn run_scan(s: Storage, seq: u64) {
    let r = report();
    let nodes = nodes_from_report(&r);
    let total = nodes.len() as u64;
    let step = 5200 / nodes.len().max(1) as u64;
    let mut scanned = 0.0;
    for (i, n) in nodes.into_iter().enumerate() {
        scanned += n.bytes;
        let phase = match n.kind.as_str() {
            "project" => "projects",
            "worktree" => "worktrees",
            "build_cache" => "build_caches",
            "session" => "sessions",
            "docker" => "docker",
            _ => "done",
        };
        let p = Progress {
            scan_id: "mock".into(),
            phase: phase.into(),
            node: Some(n),
            worktree: None,
            scanned_bytes: scanned,
            completed: i as u64 + 1,
            total: Some(total),
        };
        set_timeout(
            move || {
                if live(seq) {
                    s.apply(p);
                }
            },
            Duration::from_millis(300 + i as u64 * step),
        );
    }
    set_timeout(
        move || {
            if live(seq) {
                s.finish(Ok(r));
            }
        },
        Duration::from_millis(300 + total * step + 400),
    );
}

/// The progress frames a scan of the mock report streams: each worktree's caches and size, then
/// its git verdict.
pub fn analyse_frames() -> Vec<Progress> {
    let r = report();
    let nodes = nodes_from_report(&r);
    let total = (nodes.len() + r.worktrees.len()) as u64;
    let mut out: Vec<Progress> = Vec::new();
    let mut scanned = 0.0;
    let mut push = |phase: &str, node: Option<Node>, worktree: Option<Worktree>| {
        scanned += node.as_ref().map_or(0.0, |n| n.bytes);
        out.push(Progress {
            scan_id: "mock".into(),
            phase: phase.into(),
            node,
            worktree,
            scanned_bytes: scanned,
            completed: out.len() as u64 + 1,
            total: Some(total),
        });
    };
    for n in nodes {
        let state = (n.kind == "worktree")
            .then(|| {
                r.worktrees
                    .iter()
                    .find(|w| Some(&w.path) == n.path.as_ref())
            })
            .flatten()
            .cloned();
        let phase = match n.kind.as_str() {
            "build_cache" => "build_caches",
            "session" => "sessions",
            "docker" => "docker",
            "project" => "projects",
            _ => "worktrees",
        };
        push(phase, Some(n), None);
        if state.is_some() {
            push("git", None, state);
        }
    }
    out
}

fn live(seq: u64) -> bool {
    store().scanning.get_untracked() && seq > 0
}

pub fn preview(r: Option<&Report>, targets: Option<Vec<Target>>) -> Preview {
    let fallback;
    let r = match r {
        Some(r) => r,
        None => {
            fallback = report();
            &fallback
        }
    };
    let mut items = Vec::new();
    for w in &r.worktrees {
        items.push(PreviewItem {
            kind: "worktree".into(),
            path: w.path.clone(),
            bytes: w.bytes,
            safe: w.cleanable,
            reason: w.clean_blocked_reason.clone(),
        });
    }
    for c in &r.build_caches {
        let inside_clean = r
            .worktrees
            .iter()
            .any(|w| w.cleanable && c.worktree_path.as_deref() == Some(w.path.as_str()));
        if inside_clean {
            continue;
        }
        items.push(PreviewItem {
            kind: "build_cache".into(),
            path: c.path.clone(),
            bytes: c.bytes,
            safe: !c.in_use,
            reason: c.in_use.then(|| "in_use".into()),
        });
    }
    if let Some(d) = &r.docker {
        items.push(PreviewItem {
            kind: "docker_build_cache".into(),
            path: "docker".into(),
            bytes: d.build_cache_bytes,
            safe: true,
            reason: None,
        });
    }
    match targets {
        Some(t) => items.retain(|i| t.contains(&i.target())),
        None => items.retain(|i| i.safe),
    }
    let total_bytes = items.iter().filter(|i| i.safe).map(|i| i.bytes).sum();
    Preview {
        items,
        total_bytes,
        error: None,
    }
}

pub fn run(s: Storage, targets: &[Target]) -> RunResult {
    let p = preview(s.report.get_untracked().as_ref(), Some(targets.to_vec()));
    let removed: Vec<Removed> = p
        .items
        .iter()
        .filter(|i| i.safe)
        .map(|i| Removed {
            kind: i.kind.clone(),
            path: i.path.clone(),
            bytes: i.bytes,
        })
        .collect();
    let skipped = p
        .items
        .iter()
        .filter(|i| !i.safe)
        .map(|i| Skipped {
            kind: i.kind.clone(),
            path: i.path.clone(),
            reason: i.reason.clone().unwrap_or_default(),
        })
        .collect();
    RunResult {
        bytes_freed: removed.iter().map(|r| r.bytes).sum(),
        removed,
        skipped,
        error: None,
    }
}

/// `daemon.storage.list` for the Clean up tab.
pub fn owned_list() -> serde_json::Value {
    let c = |id: &str, bytes: f64, cleanable: bool, reclaim: f64| {
        serde_json::json!({
            "id": id, "exists": true, "bytes": bytes, "entryCount": 1, "truncated": false,
            "cleanable": cleanable, "reclaimableBytes": if cleanable { Some(reclaim) } else { None },
        })
    };
    serde_json::json!({ "categories": [
        c("logs", 1.4 * G, true, 1.1 * G),
        c("tts_cache", 0.31 * G, true, 0.31 * G),
        c("temp", 2.6 * G, true, 2.2 * G),
        c("worktrees", 96.0 * G, true, 40.0 * G),
        c("agents", 3.9 * G, false, 0.0),
        c("daemon_versions", 1.7 * G, false, 0.0),
        c("models", 0.9 * G, false, 0.0),
        c("uploads", 0.2 * G, false, 0.0),
        c("provider_accounts", 0.6 * G, false, 0.0),
    ]})
}

/// One level under `path` for a drill-in Scan: a fixed spread of folders and files.
pub(super) fn list_dir(path: &str) -> DirListing {
    let now = js_sys::Date::now();
    let kids = [
        ("src", 1.9, true),
        ("node_modules", 6.4, true),
        ("target", 11.2, true),
        ("docs", 0.4, true),
        ("assets", 0.9, true),
        ("Cargo.lock", 0.02, false),
        ("build.log", 0.3, false),
    ];
    DirListing {
        entries: kids
            .iter()
            .enumerate()
            .map(|(i, (n, g, d))| DirEntry {
                name: (*n).into(),
                path: format!("{path}/{n}"),
                bytes: g * G,
                modified_at: now - (i as f64 + 1.0) * DAY,
                is_dir: *d,
                ignored: false,
            })
            .collect(),
        error: None,
    }
}
