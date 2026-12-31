//! The disk side of workspace archive: `utils/worktree-archive-disk.ts` (snapshot
//! ref, build-output prune, real-change detection), `checkCheckoutSafeToRemove`,
//! and from `utils/worktree.ts` the ownership check, teardown commands and
//! `deleteFroggWorktree`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::git::{self, Ctx, Opts};
use super::placement::{identity, relative_inside};

const BUILD_OUTPUT_DIR_NAMES: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".expo",
    ".turbo",
    ".gradle",
    ".cache",
];
const MAX_WALK_DEPTH: usize = 6;

fn opts(secs: u64) -> Opts<'static> {
    Opts {
        timeout: Duration::from_secs(secs),
        read_only: false,
        // A snapshot must hold what the repository's own filters make of the files.
        by_user: true,
        accept: &[0],
    }
}

/// `archiveSnapshotRef`.
pub fn snapshot_ref(workspace_id: &str) -> String {
    let safe: String = workspace_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("refs/frogg/archive/{safe}")
}

fn is_build_output_path(path: &str) -> bool {
    path.trim_end_matches('/')
        .split('/')
        .any(|segment| BUILD_OUTPUT_DIR_NAMES.contains(&segment))
}

/// `hasRealChanges`: anything but untracked build output in `git status --porcelain`.
pub fn has_real_changes(porcelain: &str) -> bool {
    porcelain.lines().any(|raw| {
        if raw.trim().is_empty() {
            return false;
        }
        let code = raw.get(..2).unwrap_or("");
        let path = raw.get(3..).unwrap_or("");
        code != "??" || !is_build_output_path(path)
    })
}

/// `checkCheckoutSafeToRemove`: Err(reason) when removing would lose work.
pub async fn check_safe_to_remove(worktree: &str) -> Result<(), &'static str> {
    let status = git::run(
        worktree,
        &["status", "--porcelain", "--untracked-files=normal"],
        opts(60),
    )
    .await
    .map_err(|_| "unknown")?;
    if has_real_changes(&status.stdout) {
        return Err("uncommitted");
    }
    let unpushed = git::run(
        worktree,
        &["rev-list", "--count", "HEAD", "--not", "--remotes"],
        opts(60),
    )
    .await
    .map_err(|_| "unknown")?;
    match unpushed.stdout.trim().parse::<u64>() {
        Ok(0) => Ok(()),
        Ok(_) => Err("unpushed"),
        Err(_) => Err("unknown"),
    }
}

/// `snapshotWorktree`: commits uncommitted state (index plus untracked files) to
/// `refs/frogg/archive/<id>` without touching the tree or branch. With nothing uncommitted, a
/// snapshot from an earlier archive goes: a restore would bring its old contents back.
pub async fn snapshot_worktree(
    worktree: &str,
    workspace_id: &str,
) -> anyhow::Result<Option<String>> {
    let status = git::run(
        worktree,
        &["status", "--porcelain", "--untracked-files=normal"],
        opts(60),
    )
    .await?;
    if !has_real_changes(&status.stdout) {
        drop_snapshot(worktree, workspace_id).await;
        return Ok(None);
    }
    let index = std::env::temp_dir().join(format!(
        "frogg-archive-index-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let index_str = index.display().to_string();
    let env = [("GIT_INDEX_FILE", index_str.as_str())];
    let result = async {
        let head = git::run(worktree, &["rev-parse", "--verify", "HEAD"], opts(30))
            .await
            .ok()
            .map(|o| o.stdout.trim().to_string());
        if head.is_some() {
            git::run_env(worktree, &["read-tree", "HEAD"], opts(60), &env).await?;
        }
        git::run_env(worktree, &["add", "-A", "--", "."], opts(120), &env).await?;
        let tree = git::run_env(worktree, &["write-tree"], opts(60), &env)
            .await?
            .stdout
            .trim()
            .to_string();
        let message = format!("frogg archive snapshot {workspace_id}");
        let mut args = vec!["commit-tree", tree.as_str()];
        if let Some(head) = &head {
            args.extend(["-p", head.as_str()]);
        }
        args.extend(["-m", message.as_str()]);
        let commit = git::run(worktree, &args, opts(30))
            .await?
            .stdout
            .trim()
            .to_string();
        git::run(
            worktree,
            &["update-ref", &snapshot_ref(workspace_id), &commit],
            opts(30),
        )
        .await?;
        anyhow::Ok(Some(commit))
    }
    .await;
    let _ = std::fs::remove_file(&index);
    result
}

/// Removes a workspace's snapshot ref, if it has one.
pub async fn drop_snapshot(repo: &str, workspace_id: &str) {
    let r = snapshot_ref(workspace_id);
    if let Err(error) = git::run(repo, &["update-ref", "-d", &r], opts(30)).await {
        tracing::warn!(%error, workspace_id, "an old archive snapshot could not be removed");
    }
}

pub fn find_build_output_dirs(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        if depth > MAX_WALK_DEPTH {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() || kind.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                continue;
            }
            if BUILD_OUTPUT_DIR_NAMES.contains(&name.as_str()) {
                found.push(entry.path());
                continue;
            }
            walk(&entry.path(), depth + 1, found);
        }
    }
    let mut found = Vec::new();
    walk(root, 0, &mut found);
    found
}

/// `pruneBuildOutput`: removes git-ignored build output; tracked folders stay.
pub async fn prune_build_output(worktree: &str) -> Vec<PathBuf> {
    let root = Path::new(worktree);
    if !root.is_dir() {
        return Vec::new();
    }
    let candidates = find_build_output_dirs(root);
    if candidates.is_empty() {
        return Vec::new();
    }
    let relative: Vec<String> = candidates
        .iter()
        .map(|d| d.strip_prefix(root).unwrap_or(d).display().to_string())
        .collect();
    let mut args = vec!["check-ignore", "--"];
    args.extend(relative.iter().map(String::as_str));
    let Ok(out) = git::run(
        worktree,
        &args,
        Opts {
            timeout: Duration::from_secs(30),
            read_only: true,
            by_user: false,
            accept: &[0, 1],
        },
    )
    .await
    else {
        return Vec::new();
    };
    let ignored: Vec<&str> = out.stdout.lines().map(str::trim).collect();
    let mut removed = Vec::new();
    for (dir, rel) in candidates.into_iter().zip(&relative) {
        if ignored.contains(&rel.as_str()) && std::fs::remove_dir_all(&dir).is_ok() {
            removed.push(dir);
        }
    }
    removed
}

/// `isFroggOwnedWorktreeCwd`.
#[derive(Debug, Clone, PartialEq)]
pub struct Ownership {
    pub allowed: bool,
    pub repo_root: Option<String>,
    /// `<worktrees-root>/<hash>`, when allowed; None in the old layout, which has no such folder.
    pub worktrees_root: Option<String>,
    pub worktree_path: String,
}

/// `isFlatRegisteredWorktree`: `path` is `<worktrees-root>/<slug>`, where early versions put
/// worktrees, and git lists it as a linked worktree of the repository at `repo`. The place alone
/// proves nothing: a project's folder of worktrees, or a clone someone put there, looks the same.
async fn flat_worktree(repo: &str, path: &str, ctx: &Ctx) -> bool {
    let real = identity(path);
    let base = identity(&ctx.worktrees_root.display().to_string());
    if Path::new(&real).parent() != Some(Path::new(&base)) {
        return false;
    }
    let Ok(out) = git::run(repo, &["worktree", "list", "--porcelain"], opts(20)).await else {
        return false;
    };
    // The first entry is the repository itself.
    git::parse_worktree_list(&out.stdout)
        .iter()
        .skip(1)
        .any(|w| identity(&w.path) == real)
}

pub async fn ownership(cwd: &str, ctx: &Ctx) -> Ownership {
    let resolved = identity(cwd);
    let repo_root = git::git_common_dir(cwd).await.map(|common| {
        let real = identity(&common.display().to_string());
        let p = Path::new(&real);
        if p.file_name().is_some_and(|n| n == ".git") {
            p.parent().unwrap_or(p).display().to_string()
        } else {
            real
        }
    });
    let base = ctx.worktrees_root.display().to_string();
    let parts: Vec<String> = relative_inside(&base, &resolved)
        .map(|rel| {
            Path::new(&rel)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let real_base = identity(&base);
    let hash_root = Path::new(&real_base).join(parts.first().map_or("", String::as_str));
    // A folder of worktrees is no checkout itself: this one is a worktree in the old layout.
    if parts.len() < 2 || std::fs::symlink_metadata(hash_root.join(".git")).is_ok() {
        let path = hash_root.display().to_string();
        let allowed = match &repo_root {
            Some(repo) if !parts.is_empty() => flat_worktree(repo, &path, ctx).await,
            _ => false,
        };
        return Ownership {
            allowed,
            repo_root,
            worktrees_root: None,
            worktree_path: if allowed { path } else { resolved },
        };
    }
    Ownership {
        allowed: true,
        repo_root,
        worktree_path: hash_root.join(&parts[1]).display().to_string(),
        worktrees_root: Some(hash_root.display().to_string()),
    }
}

/// `worktree.teardown` from `frogg.json` in `dir`. Err when the file does not parse.
fn teardown_commands(dir: &str) -> anyhow::Result<Vec<String>> {
    let path = Path::new(dir).join("frogg.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(_) => return Ok(Vec::new()),
    };
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("Failed to parse frogg.json at {}: {e}", path.display()))?;
    Ok(crate::guest_daemon::project_commands(
        super::project_config::lifecycle(json.pointer("/worktree/teardown")),
    ))
}

/// A teardown command failed (`WorktreeTeardownError`).
#[derive(Debug)]
pub struct TeardownFailed(pub String);
impl std::fmt::Display for TeardownFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for TeardownFailed {}

/// `runWorktreeTeardownCommands`.
pub async fn run_teardown(
    worktree: &str,
    teardown_cwd: &str,
    repo_root: Option<&str>,
) -> anyhow::Result<()> {
    if relative_inside(worktree, teardown_cwd).is_none() {
        anyhow::bail!("Worktree teardown cwd is outside the worktree: {teardown_cwd}");
    }
    let commands = teardown_commands(teardown_cwd)?;
    if commands.is_empty() {
        return Ok(());
    }
    let repo_root = match repo_root {
        Some(r) => r.to_string(),
        None => git::git_common_dir(worktree)
            .await
            .map(|c| {
                let real = identity(&c.display().to_string());
                let p = Path::new(&real);
                if p.file_name().is_some_and(|n| n == ".git") {
                    p.parent().unwrap_or(p).display().to_string()
                } else {
                    real
                }
            })
            .unwrap_or_else(|| worktree.to_string()),
    };
    let branch = git::read_trimmed(worktree, &["branch", "--show-current"])
        .await
        .unwrap_or_else(|| super::placement::basename(worktree));
    let mut env: Vec<(String, String)> = vec![
        ("FROGG_SOURCE_CHECKOUT_PATH".into(), repo_root.clone()),
        ("FROGG_ROOT_PATH".into(), repo_root),
        ("FROGG_WORKTREE_PATH".into(), worktree.to_string()),
        ("FROGG_BRANCH_NAME".into(), branch),
    ];
    if let Some((_, port)) = super::runtime_env::for_cwd(worktree)
        .into_iter()
        .find(|(k, _)| k == "FROGG_WORKTREE_PORT")
    {
        env.push(("FROGG_WORKTREE_PORT".into(), port));
    }
    for command in commands {
        let mut cmd = crate::command::project_shell(&command);
        cmd.current_dir(teardown_cwd)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        for (k, v) in &env {
            cmd.env(k, v);
        }
        crate::command::without_daemon_env(&mut cmd);
        let out = cmd.output().await?;
        if !out.status.success() {
            return Err(TeardownFailed(
                format!(
                    "Worktree teardown command failed: {command}\n{}",
                    String::from_utf8_lossy(&out.stderr)
                )
                .trim()
                .to_string(),
            )
            .into());
        }
    }
    Ok(())
}

async fn remove_with_retries(path: &Path) -> std::io::Result<()> {
    let mut last = Ok(());
    for delay in [0u64, 100, 300, 700, 1500] {
        if !path.exists() {
            return Ok(());
        }
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        last = std::fs::remove_dir_all(path);
    }
    if path.exists() {
        last
    } else {
        Ok(())
    }
}

/// `deleteFroggWorktree` for a resolved, owned worktree: teardown, `git worktree
/// remove --force`, the directory, then `git worktree prune`.
pub async fn delete_worktree(
    repo_root: Option<&str>,
    worktree: &str,
    worktrees_root: Option<&str>,
    ctx: &Ctx,
    teardown_cwds: &[String],
) -> anyhow::Result<()> {
    let owned = ownership(worktree, ctx).await;
    let resolved = if owned.allowed {
        owned.worktree_path.clone()
    } else {
        identity(worktree)
    };
    let root = worktrees_root
        .map(str::to_owned)
        .or(owned.worktrees_root.clone());
    let inside = root
        .as_deref()
        .and_then(|r| relative_inside(r, &resolved))
        .is_some_and(|rel| !rel.is_empty());
    let flat = owned.allowed
        && owned.worktrees_root.is_none()
        && match repo_root {
            Some(repo) => flat_worktree(repo, &resolved, ctx).await,
            None => true,
        };
    if !inside && !flat {
        anyhow::bail!("Refusing to delete a worktree this app did not create");
    }
    if Path::new(&resolved).exists() {
        for cwd in teardown_cwds {
            run_teardown(&resolved, cwd, repo_root).await?;
        }
    }
    if let Some(repo) = repo_root {
        let _ = git::run(
            repo,
            &["worktree", "remove", &resolved, "--force"],
            opts(120),
        )
        .await;
    }
    remove_with_retries(Path::new(&resolved)).await?;
    if let Some(repo) = repo_root {
        let _ = git::run(repo, &["worktree", "prune"], opts(30)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, sh_out, temp_repo};

    #[test]
    fn real_changes_ignore_untracked_build_output() {
        assert!(!has_real_changes("?? node_modules/\n?? pkg/dist/x.js\n"));
        assert!(has_real_changes("?? src/new.ts\n"));
        assert!(has_real_changes(" M dist/tracked.js\n"));
        assert_eq!(snapshot_ref("wks/1"), "refs/frogg/archive/wks_1");
    }

    #[tokio::test]
    async fn snapshots_capture_untracked_work_without_moving_head() {
        let repo = temp_repo();
        let cwd = repo.display().to_string();
        assert_eq!(snapshot_worktree(&cwd, "w1").await.unwrap(), None);
        std::fs::write(repo.join("new.txt"), "work").unwrap();
        std::fs::write(repo.join("a.txt"), "changed").unwrap();
        let commit = snapshot_worktree(&cwd, "w1").await.unwrap().unwrap();
        assert_eq!(
            sh_out(&repo, &["rev-parse", "refs/frogg/archive/w1"]),
            commit
        );
        assert_eq!(sh_out(&repo, &["status", "--porcelain"]).lines().count(), 2);
        // A status that cannot be read is not a clean tree: the snapshot stays.
        let index = std::fs::read(repo.join(".git/index")).unwrap();
        std::fs::write(repo.join(".git/index"), "broken").unwrap();
        assert!(snapshot_worktree(&cwd, "w1").await.is_err());
        std::fs::write(repo.join(".git/index"), index).unwrap();
        sh(&repo, &["rev-parse", "--verify", "refs/frogg/archive/w1"]);
        let files = sh_out(&repo, &["ls-tree", "--name-only", &commit]);
        assert!(files.contains("new.txt"));
        assert_eq!(check_safe_to_remove(&cwd).await, Err("uncommitted"));
        sh(&repo, &["checkout", "--", "a.txt"]);
        std::fs::remove_file(repo.join("new.txt")).unwrap();
        // Archived again while clean: the earlier snapshot is out of date.
        assert_eq!(snapshot_worktree(&cwd, "w1").await.unwrap(), None);
        assert_eq!(sh_out(&repo, &["for-each-ref", "refs/frogg"]), "");
        // No remote: the commit is not on one.
        assert_eq!(check_safe_to_remove(&cwd).await, Err("unpushed"));
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn prune_removes_only_ignored_build_output() {
        let repo = temp_repo();
        std::fs::write(repo.join(".gitignore"), "node_modules/\n").unwrap();
        std::fs::create_dir_all(repo.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(repo.join("dist")).unwrap();
        std::fs::write(repo.join("dist/keep.js"), "").unwrap();
        let removed = prune_build_output(&repo.display().to_string()).await;
        assert_eq!(removed, [repo.join("node_modules")]);
        assert!(repo.join("dist/keep.js").exists());
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn ownership_needs_hash_and_slug_under_the_worktrees_root() {
        let home = crate::workspaces::testutil::temp_dir();
        let ctx = Ctx::for_home(home.clone());
        let wt = home.join("worktrees/abc12345/feat/sub");
        std::fs::create_dir_all(&wt).unwrap();
        let owned = ownership(&wt.display().to_string(), &ctx).await;
        assert!(owned.allowed);
        assert!(owned.worktree_path.ends_with("worktrees/abc12345/feat"));
        assert!(owned
            .worktrees_root
            .unwrap()
            .ends_with("worktrees/abc12345"));
        let shallow = ownership(&home.join("worktrees/abc12345").display().to_string(), &ctx).await;
        assert!(!shallow.allowed);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn only_a_registered_worktree_is_deleted_from_the_old_layout() {
        let home = crate::workspaces::testutil::temp_dir();
        let ctx = Ctx::for_home(home.clone());
        let base = home.join("worktrees");
        std::fs::create_dir_all(&base).unwrap();
        let (repo, other) = (temp_repo(), temp_repo());
        let text = |p: &Path| p.display().to_string();
        let flat = base.join("feat");
        sh(
            &repo,
            &["worktree", "add", "-q", "-b", "feat", &text(&flat)],
        );
        std::fs::create_dir_all(flat.join("sub")).unwrap();
        // Not worktrees, or not ones of this repository.
        let clone = base.join("clone");
        sh(&base, &["clone", "-q", &text(&repo), "clone"]);
        let hash = base.join("abc12345");
        std::fs::create_dir_all(hash.join("one")).unwrap();
        for (repo, path) in [
            (Some(&other), &flat),
            (Some(&repo), &clone),
            (Some(&clone), &clone),
            (None, &clone),
            (Some(&repo), &hash),
            (Some(&repo), &base),
        ] {
            let repo = repo.map(|r| text(r));
            let done = delete_worktree(repo.as_deref(), &text(path), None, &ctx, &[]).await;
            assert!(done.is_err(), "{repo:?} {path:?}");
            assert!(path.exists());
        }
        // Its folder no longer points at the repository: whose it is cannot be read.
        let link = std::fs::read(flat.join(".git")).unwrap();
        std::fs::write(flat.join(".git"), "gitdir: /nowhere").unwrap();
        let done = delete_worktree(Some(&text(&repo)), &text(&flat), None, &ctx, &[]).await;
        assert!(done.is_err() && flat.exists());
        std::fs::write(flat.join(".git"), link).unwrap();

        // A folder inside it stands for the worktree, never for one of its own.
        let owned = ownership(&text(&flat.join("sub")), &ctx).await;
        assert!(owned.allowed && owned.worktree_path.ends_with("worktrees/feat"));
        delete_worktree(Some(&text(&repo)), &text(&flat), None, &ctx, &[])
            .await
            .unwrap();
        assert!(!flat.exists() && hash.join("one").exists());
        for dir in [
            home.as_path(),
            repo.parent().unwrap(),
            other.parent().unwrap(),
        ] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
