//! Port of `workspace-registry-model.ts`, `project-key.ts` and the path helpers of
//! `utils/path.ts` that the registry RPCs use, plus `WorkspaceGitService.getCheckout`
//! (the lite checkout every placement decision reads).

use std::path::{Component, Path, PathBuf};

use crate::store::registry::{ProjectKind, WorkspaceKind, WorkspaceRecord};

use super::git::{self, Ctx};

/// `ProjectCheckoutLitePayload`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CheckoutLite {
    pub is_git: bool,
    pub current_branch: Option<String>,
    pub remote_url: Option<String>,
    pub worktree_root: Option<String>,
    pub is_frogg_owned_worktree: bool,
    pub main_repo_root: Option<String>,
}

/// `WorkspaceGitService.getCheckout` (`getCheckoutStatus` + `checkoutLiteFromGitSnapshot`).
/// Err when git could not tell, which says nothing about the folder: a caller must not take it
/// for a plain one.
pub async fn checkout_lite(cwd: &str, ctx: &Ctx) -> anyhow::Result<CheckoutLite> {
    let cwd = resolve(cwd);
    let status = super::checkout::status(&cwd, ctx).await?;
    if status["isGit"] != true {
        // `status` also says this when git was too slow or killed.
        let asked = git::run(&cwd, &["rev-parse", "--show-toplevel"], git::READ).await;
        return match asked {
            Ok(_) => anyhow::bail!("Git could not read {cwd}"),
            Err(error) if git::unanswered(&error) => Err(error),
            Err(_) => Ok(CheckoutLite::default()),
        };
    }
    let s = |k: &str| status[k].as_str().map(str::to_owned);
    Ok(CheckoutLite {
        is_git: true,
        current_branch: s("currentBranch"),
        remote_url: s("remoteUrl"),
        worktree_root: Some(s("repoRoot").unwrap_or_else(|| cwd.clone())),
        is_frogg_owned_worktree: status["isFroggOwnedWorktree"] == true
            && status["mainRepoRoot"].is_string(),
        main_repo_root: s("mainRepoRoot"),
    })
}

pub fn project_kind(checkout: &CheckoutLite) -> ProjectKind {
    if checkout.is_git {
        ProjectKind::Git
    } else {
        ProjectKind::NonGit
    }
}

fn workspace_kind(checkout: &CheckoutLite) -> WorkspaceKind {
    match (checkout.is_git, &checkout.main_repo_root) {
        (false, _) => WorkspaceKind::Directory,
        (true, Some(_)) => WorkspaceKind::Worktree,
        (true, None) => WorkspaceKind::LocalCheckout,
    }
}

fn normalize_branch(branch: Option<&str>) -> Option<String> {
    let b = branch?.trim();
    (!b.is_empty() && !b.eq_ignore_ascii_case("HEAD")).then(|| b.to_string())
}

/// The mutable placement fields (`MutableWorkspacePlacement`) plus `displayName`.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub kind: WorkspaceKind,
    pub display_name: String,
    pub branch: Option<String>,
    pub worktree_root: Option<String>,
    pub is_frogg_owned_worktree: bool,
    pub main_repo_root: Option<String>,
}

/// `initialWorkspacePlacement({ source: "checkout" })`.
pub fn initial_placement(cwd: &str, checkout: &CheckoutLite) -> Placement {
    let branch = normalize_branch(checkout.current_branch.as_deref());
    let display_name = branch.clone().unwrap_or_else(|| {
        cwd.replace('\\', "/")
            .split('/')
            .filter(|s| !s.is_empty())
            .next_back()
            .unwrap_or(cwd)
            .to_string()
    });
    Placement {
        kind: workspace_kind(checkout),
        display_name,
        branch,
        worktree_root: checkout
            .is_git
            .then(|| checkout.worktree_root.clone().unwrap_or_else(|| cwd.into())),
        is_frogg_owned_worktree: checkout.is_git && checkout.is_frogg_owned_worktree,
        main_repo_root: if checkout.is_git {
            checkout.main_repo_root.clone()
        } else {
            None
        },
    }
}

/// `reconcileWorkspacePlacement`: applies live placement facts, keeping the
/// durable name and base branch. True when anything changed.
pub fn reconcile_placement(
    workspace: &mut WorkspaceRecord,
    checkout: &CheckoutLite,
    updated_at: &str,
) -> bool {
    let observed = initial_placement(&workspace.cwd, checkout);
    let changed = workspace.kind != observed.kind
        || workspace.branch != observed.branch
        || workspace.worktree_root != observed.worktree_root
        || workspace.is_frogg_owned_worktree != observed.is_frogg_owned_worktree
        || workspace.main_repo_root != observed.main_repo_root;
    if changed {
        workspace.kind = observed.kind;
        workspace.branch = observed.branch;
        workspace.worktree_root = observed.worktree_root;
        workspace.is_frogg_owned_worktree = observed.is_frogg_owned_worktree;
        workspace.main_repo_root = observed.main_repo_root;
        workspace.updated_at = updated_at.to_string();
    }
    changed
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    let _ = getrandom::getrandom(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn generate_workspace_id() -> String {
    format!("wks_{}", random_hex(8))
}

pub fn generate_project_id() -> String {
    format!("prj_{}", random_hex(8))
}

const GITHUB_HOSTS: &[&str] = &["github.com", "ssh.github.com"];

/// `parseGitRemoteLocation`: (host, port, path).
pub fn parse_remote(url: &str) -> Option<(String, Option<String>, String)> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let norm_host = |h: &str| h.trim().trim_end_matches('.').to_ascii_lowercase();
    let norm_path = |p: &str| {
        let mut p = p.trim().trim_matches('/').to_string();
        if let Some(stripped) = p.strip_suffix(".git") {
            p = stripped.to_string();
        }
        (!p.is_empty()).then_some(p)
    };
    let valid_host = |h: &str| {
        !h.is_empty()
            && h.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '[' | ']' | ':')
            })
    };
    if !url.contains("://") {
        let (user, rest) = url.split_once('@')?;
        if user.is_empty() {
            return None;
        }
        let (host, path) = rest.split_once(':')?;
        let host = norm_host(host);
        let path = norm_path(path)?;
        return valid_host(&host).then_some((host, None, path));
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => "443",
        "http" => "80",
        "ssh" => "22",
        _ => return None,
    };
    let (authority, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next()?;
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || p.chars().all(|c| c.is_ascii_digit()) => (h, Some(p)),
        _ => (host_port, None),
    };
    let host = norm_host(host);
    let path = norm_path(&percent_decode(path)?)?;
    if !valid_host(&host) {
        return None;
    }
    let port = port
        .filter(|p| !p.is_empty() && *p != default_port)
        .map(str::to_owned);
    Some((host, port, path))
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `deriveProjectKey`.
pub fn project_key(root_path: &str, checkout: &CheckoutLite, server_id: Option<&str>) -> String {
    let selected = checkout
        .worktree_root
        .as_deref()
        .and_then(|wt| relative_inside(wt, root_path))
        .filter(|rel| !rel.is_empty());
    if let Some((host, port, path)) = checkout.remote_url.as_deref().and_then(parse_remote) {
        let host = match port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        };
        let path = if GITHUB_HOSTS.contains(&host.as_str()) {
            path.to_lowercase()
        } else {
            path
        };
        let key = format!("remote:{host}/{path}");
        return match selected {
            Some(sel) => format!("{key}#subdir:{}", sel.replace('\\', "/")),
            None => key,
        };
    }
    let local = match (&selected, &checkout.main_repo_root) {
        (Some(sel), Some(main)) => resolve(&Path::new(main).join(sel).display().to_string()),
        _ => resolve(root_path),
    };
    let local = identity(&local);
    match server_id {
        Some(id) => format!("host:{id}:{local}"),
        None => local,
    }
}

/// `path.resolve` for one argument: absolute and lexically normalised.
pub fn resolve(p: &str) -> String {
    let path = Path::new(p);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    crate::realpath::plain(out).display().to_string()
}

/// `normalizePathForIdentity`: the realpath when it resolves, else the resolved path.
pub fn identity(p: &str) -> String {
    crate::realpath::canonicalize(p)
        .map(|c| c.display().to_string())
        .unwrap_or_else(|_| resolve(p))
}

fn variants(p: &str) -> Vec<String> {
    let mut out = vec![resolve(p)];
    let real = identity(p);
    if !out.contains(&real) {
        out.push(real);
    }
    out
}

/// `areEquivalentPaths` (lexical).
pub fn same_path(a: &str, b: &str) -> bool {
    resolve(a) == resolve(b)
}

/// `createRealpathAwarePathMatcher(a)(b)`.
pub fn same_path_real(a: &str, b: &str) -> bool {
    let vb = variants(b);
    variants(a).iter().any(|x| vb.contains(x))
}

/// `getRealpathAwareRelativePath(root, candidate)`: the suffix when `candidate`
/// is `root` or inside it ("" for equal).
pub fn relative_inside(root: &str, candidate: &str) -> Option<String> {
    for r in variants(root) {
        for c in variants(candidate) {
            if let Ok(rel) = Path::new(&c).strip_prefix(&r) {
                return Some(rel.display().to_string());
            }
        }
    }
    None
}

pub fn basename(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lite(remote: Option<&str>) -> CheckoutLite {
        CheckoutLite {
            is_git: true,
            remote_url: remote.map(str::to_owned),
            worktree_root: Some("/r".into()),
            ..Default::default()
        }
    }

    #[test]
    fn remotes_parse_like_the_protocol_package() {
        assert_eq!(
            parse_remote("git@github.com:Org/Repo.git"),
            Some(("github.com".into(), None, "Org/Repo".into()))
        );
        assert_eq!(
            parse_remote("https://git.example.com:60443/a/b.git"),
            Some(("git.example.com".into(), Some("60443".into()), "a/b".into()))
        );
        assert_eq!(
            parse_remote("ssh://git@host:22/x/y"),
            Some(("host".into(), None, "x/y".into()))
        );
        assert_eq!(parse_remote("file:///tmp/x"), None);
        assert_eq!(parse_remote(""), None);
    }

    #[test]
    fn project_keys_follow_derive_project_key() {
        assert_eq!(
            project_key("/r", &lite(Some("git@github.com:Org/Repo.git")), Some("s")),
            "remote:github.com/org/repo"
        );
        assert_eq!(
            project_key("/r", &lite(Some("https://gitlab.com/Org/Repo")), None),
            "remote:gitlab.com/Org/Repo"
        );
        let mut sub = lite(Some("https://gitlab.com/o/r"));
        sub.worktree_root = Some("/r".into());
        assert_eq!(
            project_key("/r/pkg", &sub, None),
            "remote:gitlab.com/o/r#subdir:pkg"
        );
        assert_eq!(
            project_key("/nope/x", &CheckoutLite::default(), Some("srv")),
            "host:srv:/nope/x"
        );
    }

    #[test]
    fn placement_names_by_branch_then_folder() {
        let mut checkout = lite(None);
        checkout.current_branch = Some("feat".into());
        let p = initial_placement("/r", &checkout);
        assert_eq!(p.display_name, "feat");
        assert_eq!(p.kind, WorkspaceKind::LocalCheckout);
        checkout.current_branch = Some("HEAD".into());
        assert_eq!(initial_placement("/a/b", &checkout).display_name, "b");
        let dir = initial_placement("/a/c", &CheckoutLite::default());
        assert_eq!(dir.kind, WorkspaceKind::Directory);
        assert_eq!(dir.worktree_root, None);
    }

    #[test]
    fn relative_inside_is_prefix_aware() {
        assert_eq!(relative_inside("/a/b", "/a/b/c"), Some("c".into()));
        assert_eq!(relative_inside("/a/b", "/a/b"), Some(String::new()));
        assert_eq!(relative_inside("/a/b", "/a/bc"), None);
    }
}
