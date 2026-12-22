//! The git layer shared by the native workspace handlers: a port of
//! `utils/run-git-command.ts` (error text included) and the read helpers in
//! `utils/checkout-git.ts` that the checkout RPCs build on.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::git_guard;

pub const MUTATION_TIMEOUT: Duration = Duration::from_millis(120_000);
pub const READ_TIMEOUT: Duration = Duration::from_millis(30_000);

#[derive(Debug, Clone, Copy)]
pub struct Opts<'a> {
    pub timeout: Duration,
    /// `READ_ONLY_GIT_ENV`: `GIT_OPTIONAL_LOCKS=0`.
    pub read_only: bool,
    /// The user asked for this, so the repository's own config applies in full (`git_guard`).
    pub by_user: bool,
    pub accept: &'a [i32],
}

pub const READ: Opts<'static> = Opts {
    timeout: READ_TIMEOUT,
    read_only: true,
    by_user: false,
    accept: &[0],
};
pub const WRITE: Opts<'static> = Opts {
    timeout: MUTATION_TIMEOUT,
    read_only: false,
    by_user: true,
    accept: &[0],
};
/// Exit 1 means "no" for show-ref/rev-parse --verify/check-ref-format.
pub const PROBE: Opts<'static> = Opts {
    timeout: READ_TIMEOUT,
    read_only: true,
    by_user: false,
    accept: &[0, 1],
};

#[derive(Debug)]
pub struct Output {
    pub stdout: String,
    pub code: i32,
}

/// A failed git command. `Display` matches `runGitCommand`'s thrown message.
#[derive(Debug)]
pub struct GitFailure {
    pub message: String,
    pub stdout: String,
    pub stderr: String,
}
impl std::fmt::Display for GitFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for GitFailure {}

/// A `toCheckoutError` code other than UNKNOWN.
#[derive(Debug)]
pub struct Coded {
    pub code: &'static str,
    pub message: String,
}
impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Coded {}

pub fn not_git_repo(cwd: &str) -> anyhow::Error {
    Coded {
        code: "NOT_GIT_REPO",
        message: format!("Not a git repository: {cwd}"),
    }
    .into()
}

/// Port of `toCheckoutError`.
pub fn checkout_error(err: &anyhow::Error) -> Value {
    match err.downcast_ref::<Coded>() {
        Some(c) => json!({ "code": c.code, "message": c.message }),
        None => json!({ "code": "UNKNOWN", "message": err.to_string() }),
    }
}

/// Whether git never got to answer: it was too slow, or was killed.
pub fn unanswered(error: &anyhow::Error) -> bool {
    let text = error.to_string();
    text.starts_with("Git command timed out") || text.contains("(exit code: null,")
}

pub async fn run(cwd: &str, args: &[&str], opts: Opts<'_>) -> anyhow::Result<Output> {
    run_env(cwd, args, opts, &[]).await
}

pub async fn run_env(
    cwd: &str,
    args: &[&str],
    opts: Opts<'_>,
    env: &[(&str, &str)],
) -> anyhow::Result<Output> {
    let command = std::iter::once("git")
        .chain(args.iter().copied())
        .collect::<Vec<_>>()
        .join(" ");
    let mut cmd = git_guard::command_async(Path::new(cwd), args, opts.by_user).await?;
    cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
    if opts.read_only {
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let output = match tokio::time::timeout(opts.timeout, cmd.output()).await {
        Err(_) => anyhow::bail!(
            "Git command timed out after {}ms: {command}",
            opts.timeout.as_millis()
        ),
        Ok(result) => result?,
    };
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !opts.accept.contains(&code) {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let preview = if stderr.trim().is_empty() {
            "(no stderr)"
        } else {
            stderr.trim()
        };
        let code_text = output
            .status
            .code()
            .map_or("null".into(), |c| c.to_string());
        let signal = signal_name(&output.status);
        return Err(GitFailure {
            message: format!(
                "Git command failed: {command} (exit code: {code_text}, signal: {signal})\n{preview}"
            ),
            stdout,
            stderr,
        }
        .into());
    }
    Ok(Output { stdout, code })
}

#[cfg(unix)]
fn signal_name(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map_or("none".into(), |s| format!("SIG{s}"))
}
#[cfg(not(unix))]
fn signal_name(_: &std::process::ExitStatus) -> String {
    "none".into()
}

/// stdout trimmed, None when empty or the command failed.
pub async fn read_trimmed(cwd: &str, args: &[&str]) -> Option<String> {
    let out = run(cwd, args, READ).await.ok()?;
    let value = out.stdout.trim();
    (!value.is_empty()).then(|| value.to_string())
}

pub async fn require_git_repo(cwd: &str) -> anyhow::Result<()> {
    run(cwd, &["rev-parse", "--git-dir"], READ)
        .await
        .map(drop)
        .map_err(|_| not_git_repo(cwd))
}

pub async fn config_value(cwd: &str, key: &str) -> Option<String> {
    read_trimmed(cwd, &["config", "--get", key]).await
}

pub async fn origin_url(cwd: &str) -> Option<String> {
    config_value(cwd, "remote.origin.url").await
}

pub async fn worktree_root(cwd: &str) -> Option<String> {
    read_trimmed(cwd, &["rev-parse", "--show-toplevel"]).await
}

pub async fn absolute_git_dir(cwd: &str) -> Option<String> {
    read_trimmed(cwd, &["rev-parse", "--absolute-git-dir"]).await
}

pub async fn git_common_dir(cwd: &str) -> Option<PathBuf> {
    let raw = read_trimmed(cwd, &["rev-parse", "--git-common-dir"]).await?;
    Some(Path::new(cwd).join(raw))
}

/// Port of `getCurrentBranch`, including the rebase head-name fallback.
pub async fn current_branch(cwd: &str) -> Option<String> {
    let branch = read_trimmed(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
    if branch != "HEAD" {
        return Some(branch);
    }
    for path in ["rebase-merge/head-name", "rebase-apply/head-name"] {
        let Some(rel) = read_trimmed(cwd, &["rev-parse", "--git-path", path]).await else {
            continue;
        };
        let Ok(name) = std::fs::read_to_string(Path::new(cwd).join(rel)) else {
            continue;
        };
        let name = name.trim();
        let name = name.strip_prefix("refs/heads/").unwrap_or(name);
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

/// Whether HEAD is on no branch; false when git could not tell.
pub async fn is_detached(cwd: &str) -> bool {
    let head = read_trimmed(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
    head.as_deref() == Some("HEAD")
}

pub async fn ref_exists(cwd: &str, full_ref: &str) -> bool {
    matches!(run(cwd, &["show-ref", "--verify", "--quiet", full_ref], PROBE).await, Ok(o) if o.code == 0)
}

pub async fn is_dirty(cwd: &str) -> anyhow::Result<bool> {
    Ok(!run(cwd, &["status", "--porcelain"], READ)
        .await?
        .stdout
        .trim()
        .is_empty())
}

/// Port of `branchNameFromRef` (display only).
pub fn branch_name_from_ref(r: &str) -> String {
    let t = r.trim();
    if let Some(rest) = t.strip_prefix("refs/heads/") {
        return rest.into();
    }
    if let Some(rest) = t.strip_prefix("refs/remotes/") {
        return rest.split_once('/').map_or(rest, |(_, b)| b).into();
    }
    t.strip_prefix("origin/").unwrap_or(t).into()
}

pub fn is_qualified_branch_ref(r: &str) -> bool {
    r.starts_with("refs/heads/") || r.starts_with("refs/remotes/")
}

/// `SAFE_GIT_REF_PATTERN` plus the `..`/`@{` checks in `assertSafeGitRef`.
pub fn assert_safe_ref(r: &str, label: &str) -> anyhow::Result<()> {
    let charset = !r.is_empty()
        && r.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if !charset || r.contains("..") || r.contains("@{") {
        anyhow::bail!("Invalid {label}: {r}");
    }
    Ok(())
}

/// Port of `resolveRepositoryDefaultBranch`.
pub async fn default_branch(repo_root: &str) -> anyhow::Result<Option<String>> {
    if let Some(r) = read_trimmed(
        repo_root,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        let remote_short = r.strip_prefix("refs/remotes/").unwrap_or(&r).to_string();
        let local = remote_short
            .strip_prefix("origin/")
            .unwrap_or(&remote_short)
            .to_string();
        let verified = run(
            repo_root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{local}"),
            ],
            READ,
        )
        .await;
        return Ok(Some(if verified.is_ok() {
            local
        } else {
            remote_short
        }));
    }
    let out = run(repo_root, &["branch", "--format=%(refname:short)"], READ).await?;
    let has = |name: &str| out.stdout.lines().any(|l| l.trim() == name);
    Ok(if has("main") {
        Some("main".into())
    } else if has("master") {
        Some("master".into())
    } else {
        None
    })
}

/// Port of `resolveBestComparisonBaseRef`.
pub async fn best_comparison_base_ref(cwd: &str, base_ref: &str) -> anyhow::Result<String> {
    if is_qualified_branch_ref(base_ref) {
        if ref_exists(cwd, base_ref).await {
            return Ok(base_ref.into());
        }
        anyhow::bail!("Base ref not found: {base_ref}");
    }
    let local = branch_name_from_ref(base_ref);
    let (local_ref, origin_ref) = (
        format!("refs/heads/{local}"),
        format!("refs/remotes/origin/{local}"),
    );
    let (has_local, has_origin) =
        tokio::join!(ref_exists(cwd, &local_ref), ref_exists(cwd, &origin_ref));
    if has_origin {
        return Ok(format!("origin/{local}"));
    }
    if has_local {
        return Ok(local);
    }
    let name = if base_ref.starts_with("origin/") || base_ref.starts_with("refs/remotes/origin/") {
        format!("origin/{local}")
    } else {
        local
    };
    anyhow::bail!("Base branch not found locally or on origin: {name}")
}

/// Port of `resolveMostAheadBaseRef`.
pub async fn most_ahead_base_ref(cwd: &str, base_ref: &str) -> anyhow::Result<String> {
    if is_qualified_branch_ref(base_ref) {
        if ref_exists(cwd, base_ref).await {
            return Ok(base_ref.into());
        }
        anyhow::bail!("Base ref not found: {base_ref}");
    }
    let name = branch_name_from_ref(base_ref);
    let (local_ref, origin_ref) = (
        format!("refs/heads/{name}"),
        format!("refs/remotes/origin/{name}"),
    );
    let (has_local, has_origin) =
        tokio::join!(ref_exists(cwd, &local_ref), ref_exists(cwd, &origin_ref));
    match (has_local, has_origin) {
        (true, false) => return Ok(name),
        (false, true) => return Ok(format!("origin/{name}")),
        (false, false) => anyhow::bail!("Base branch not found locally or on origin: {name}"),
        (true, true) => {}
    }
    let out = run(
        cwd,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{name}...origin/{name}"),
        ],
        READ,
    )
    .await?;
    let mut parts = out.stdout.split_whitespace().map(|p| p.parse::<u64>());
    match (parts.next(), parts.next()) {
        (Some(Ok(local_only)), Some(Ok(origin_only))) if origin_only > local_only => {
            Ok(format!("origin/{name}"))
        }
        _ => Ok(name),
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch_ref: Option<String>,
    pub bare: bool,
}

/// Port of `parseWorktreeList` (checkout-git.ts variant).
pub fn parse_worktree_list(output: &str) -> Vec<WorktreeEntry> {
    let mut entries = Vec::new();
    let mut current: Option<WorktreeEntry> = None;
    for line in output.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(current.take());
            current = Some(WorktreeEntry {
                path: path.trim().into(),
                ..Default::default()
            });
        } else if let Some(cur) = current.as_mut() {
            if let Some(b) = line.strip_prefix("branch ") {
                cur.branch_ref = Some(b.trim().into());
            } else if line == "bare" {
                cur.bare = true;
            }
        }
    }
    entries.extend(current);
    entries
}

pub async fn worktree_path_for_branch(cwd: &str, branch: &str) -> Option<String> {
    let out = run(cwd, &["worktree", "list", "--porcelain"], READ)
        .await
        .ok()?;
    let want = if branch.starts_with("refs/heads/") {
        branch.to_string()
    } else {
        format!("refs/heads/{branch}")
    };
    parse_worktree_list(&out.stdout)
        .into_iter()
        .find(|e| e.branch_ref.as_deref() == Some(want.as_str()))
        .map(|e| e.path)
}

pub fn expand_tilde(path: &str) -> String {
    let home = || std::env::var("HOME").unwrap_or_default();
    if let Some(rest) = path.strip_prefix("~/") {
        return format!("{}/{rest}", home());
    }
    if path == "~" {
        return home();
    }
    path.into()
}

/// The daemon home and worktrees root, as `server/config.ts` resolves them.
#[derive(Debug, Clone)]
pub struct Ctx {
    #[allow(dead_code)]
    pub home: PathBuf,
    pub worktrees_root: PathBuf,
}

impl Ctx {
    pub fn load() -> Self {
        let home = crate::daemon_config::resolve_home()
            .unwrap_or_else(|| PathBuf::from(expand_tilde("~/.frogg")));
        Self::for_home(home)
    }

    pub fn for_home(home: PathBuf) -> Self {
        let configured = std::fs::read_to_string(home.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|c| {
                c.pointer("/worktrees/root")?
                    .as_str()
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty());
        let worktrees_root = match configured {
            Some(root) => {
                let expanded = PathBuf::from(expand_tilde(&root));
                if expanded.is_absolute() {
                    expanded
                } else {
                    home.join(expanded)
                }
            }
            None => home.join("worktrees"),
        };
        Self {
            home,
            worktrees_root,
        }
    }

    /// Port of `isFroggOwnedWorktreeCwd`: the worktree root when `cwd` lives under
    /// `<worktrees-root>/<hash>/<slug>`.
    pub fn frogg_worktree_root_for(&self, cwd: &str) -> Option<PathBuf> {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let base = real(&self.worktrees_root);
        let resolved = real(Path::new(cwd));
        let rel = resolved.strip_prefix(&base).ok()?;
        let mut parts = rel.components();
        let (hash, slug) = (parts.next()?, parts.next()?);
        Some(base.join(hash).join(slug))
    }
}

/// `<gitdir>/frogg/worktree.json` for a worktree root (`getFroggWorktreeMetadataPath`).
pub fn worktree_metadata_path(worktree_root: &Path) -> PathBuf {
    let git_path = worktree_root.join(".git");
    if let Ok(text) = std::fs::read_to_string(&git_path) {
        if let Some(raw) = text.lines().find_map(|l| l.trim().strip_prefix("gitdir:")) {
            let raw = Path::new(raw.trim());
            let dir = if raw.is_absolute() {
                raw.to_path_buf()
            } else {
                worktree_root.join(raw)
            };
            return dir.join("frogg").join("worktree.json");
        }
    }
    git_path.join("frogg").join("worktree.json")
}

pub fn read_worktree_metadata(worktree_root: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(worktree_metadata_path(worktree_root)).ok()?;
    serde_json::from_str(&text).ok()
}

/// `storedBaseRefFromMetadata`.
pub fn stored_base_ref(metadata: Option<&Value>) -> Option<String> {
    let m = metadata?;
    m.get("baseRef")
        .and_then(Value::as_str)
        .or_else(|| m.get("baseRefName").and_then(Value::as_str))
        .map(str::to_string)
}

/// Base ref facts for a cwd: (stored, resolved). Port of `resolveBaseRefForCwd`.
pub async fn base_ref_for_cwd(cwd: &str, ctx: &Ctx) -> (Option<String>, Option<String>) {
    let stored = if cwd.contains("/worktrees/") || cwd.contains("\\worktrees\\") {
        match ctx.frogg_worktree_root_for(cwd) {
            Some(_) => {
                let root = worktree_root(cwd).await.unwrap_or_else(|| cwd.into());
                stored_base_ref(read_worktree_metadata(Path::new(&root)).as_ref())
            }
            None => None,
        }
    } else {
        None
    };
    let resolved = match &stored {
        Some(s) => Some(s.clone()),
        None => default_branch(cwd).await.ok().flatten(),
    };
    (stored, resolved)
}

/// Port of `resolveOperationBaseRef`.
pub fn operation_base_ref(
    stored: Option<String>,
    resolved: Option<String>,
    requested: Option<&str>,
) -> anyhow::Result<Option<String>> {
    if let (Some(s), Some(r)) = (&stored, requested) {
        if s != r && branch_name_from_ref(s) != r {
            anyhow::bail!("Base ref mismatch: stored {s}, requested {r}");
        }
    }
    Ok(stored
        .or_else(|| requested.map(str::to_string))
        .or(resolved))
}
