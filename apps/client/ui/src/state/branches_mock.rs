//! Canned branch report for `?mock=branches` (screenshots and offline work on the Branches
//! view). Shaped like a `project.branches.get_report.response` payload.

use serde_json::{json, Value};

pub const CWD: &str = "/home/dev/projects/frogg";

pub fn report() -> Value {
    let item =
        |id: &str, kind: &str, name: &str, cat: &str, reason: &str, at: &str, clean: bool| {
            let path = id.strip_prefix("worktree:").map(str::to_owned);
            json!({
                "id": id, "kind": kind, "name": name, "path": path, "category": cat,
                "reason": reason, "lastCommitAt": at, "cleanable": clean,
            })
        };
    let items = vec![
        item(
            "local:fix/login-redirect",
            "local",
            "fix/login-redirect",
            "merged",
            "merged into main (PR #412)",
            "2026-12-02T10:00:00Z",
            true,
        ),
        item(
            "local:feat/usage-meter",
            "local",
            "feat/usage-meter",
            "merged",
            "merged into main",
            "2026-11-28T16:20:00Z",
            true,
        ),
        item(
            "local:chore/bump-deps",
            "local",
            "chore/bump-deps",
            "merged",
            "merged into main (PR #398)",
            "2026-11-20T09:12:00Z",
            true,
        ),
        item(
            "remote:origin/feat/usage-meter",
            "remote",
            "origin/feat/usage-meter",
            "merged",
            "merged into main",
            "2026-11-28T16:20:00Z",
            true,
        ),
        item(
            "local:spike/tauri-tray",
            "local",
            "spike/tauri-tray",
            "gone",
            "upstream origin/spike/tauri-tray deleted",
            "2026-10-30T12:00:00Z",
            true,
        ),
        item(
            "local:wip/old-parser",
            "local",
            "wip/old-parser",
            "stale",
            "no commits for 94 days",
            "2026-09-13T08:00:00Z",
            true,
        ),
        item(
            "worktree:/home/dev/.frogg/worktrees/frogg/fix-login",
            "worktree",
            "fix/login-redirect",
            "merged",
            "branch merged, clean tree",
            "2026-12-02T10:00:00Z",
            true,
        ),
        item(
            "worktree:/home/dev/.frogg/worktrees/frogg/tray",
            "worktree",
            "spike/tauri-tray",
            "gone",
            "upstream gone, clean tree",
            "2026-10-30T12:00:00Z",
            true,
        ),
        item(
            "local:feat/branch-hygiene",
            "local",
            "feat/branch-hygiene",
            "active",
            "commits 2 hours ago",
            "2026-12-16T08:00:00Z",
            false,
        ),
        item(
            "local:fix/toast-stack",
            "local",
            "fix/toast-stack",
            "active",
            "open PR #431",
            "2026-12-14T18:30:00Z",
            false,
        ),
        item(
            "local:main",
            "local",
            "main",
            "protected",
            "base branch",
            "2026-12-16T09:00:00Z",
            false,
        ),
        item(
            "local:frogg-next",
            "local",
            "frogg-next",
            "protected",
            "current branch",
            "2026-12-16T09:30:00Z",
            false,
        ),
    ];
    json!({
        "requestId": "mock",
        "cwd": CWD,
        "error": null,
        "report": {
            "cwd": CWD,
            "repoRoot": CWD,
            "generatedAt": "2026-12-16T10:00:00Z",
            "remote": "origin",
            "bases": ["main", "frogg-next"],
            "ghAvailable": true,
            "items": items,
            "counts": { "merged": 4, "gone": 1, "stale": 1, "active": 2, "protected": 2, "worktrees": 2 },
            "cleanable": 8,
        },
        "settings": { "autoCleanLocal": true, "threshold": 10, "intervalMinutes": 60 },
    })
}
