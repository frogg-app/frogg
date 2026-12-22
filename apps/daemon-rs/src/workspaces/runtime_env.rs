//! The worktree runtime env a terminal opened inside a Frogg worktree gets
//! (`resolveWorktreeRuntimeEnv` in `utils/worktree.ts`, which Node registers per
//! worktree root with `terminalManager.registerCwdEnv` once setup ran). Read from
//! disk, so the Rust terminal registry needs no hand-off: the runtime port is the
//! one setup recorded in `<gitdir>/frogg/worktree.json`.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// `(key, value)` pairs for a terminal in `cwd`; empty unless `cwd` is inside a
/// Frogg worktree whose setup recorded a runtime port.
pub fn for_cwd(cwd: &str) -> Vec<(String, String)> {
    let Some((root, git_dir)) = worktree_root(Path::new(cwd)) else {
        return Vec::new();
    };
    let Some(port) = runtime_port(&git_dir) else {
        return Vec::new();
    };
    let mut env = vec![
        (
            "FROGG_WORKTREE_PATH".to_string(),
            root.to_string_lossy().into_owned(),
        ),
        ("FROGG_WORKTREE_PORT".to_string(), port.to_string()),
    ];
    if let Some(source) = source_checkout(&git_dir) {
        let source = source.to_string_lossy().into_owned();
        env.push(("FROGG_SOURCE_CHECKOUT_PATH".to_string(), source.clone()));
        env.push(("FROGG_ROOT_PATH".to_string(), source));
    }
    if let Some(branch) = branch(&git_dir) {
        env.push(("FROGG_BRANCH_NAME".to_string(), branch));
    }
    env
}

/// The nearest ancestor whose `.git` is a file (`gitdir: <path>`): a linked worktree.
fn worktree_root(cwd: &Path) -> Option<(PathBuf, PathBuf)> {
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return None;
        }
        if dot_git.is_file() {
            let text = std::fs::read_to_string(&dot_git).ok()?;
            let target = text.trim().strip_prefix("gitdir:")?.trim();
            let git_dir = if Path::new(target).is_absolute() {
                PathBuf::from(target)
            } else {
                dir.join(target)
            };
            return Some((dir.to_path_buf(), git_dir));
        }
    }
    None
}

fn runtime_port(git_dir: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(git_dir.join("frogg").join("worktree.json")).ok()?;
    let metadata: Value = serde_json::from_str(&text).ok()?;
    if metadata.get("version").and_then(Value::as_u64) != Some(2) {
        return None;
    }
    metadata
        .pointer("/runtime/worktreePort")
        .and_then(Value::as_u64)
        .filter(|port| *port > 0)
}

/// `<repo>/.git/worktrees/<name>` -> `<repo>`, through `commondir`.
fn source_checkout(git_dir: &Path) -> Option<PathBuf> {
    let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    let common = git_dir.join(common.trim());
    let common = crate::realpath::canonicalize(&common).unwrap_or(common);
    common.parent().map(Path::to_path_buf)
}

fn branch(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::{sh, temp_repo};

    #[test]
    fn reads_the_port_setup_recorded_for_the_worktree() {
        let repo = temp_repo();
        let wt = repo.parent().unwrap().join("wt");
        sh(
            &repo,
            &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()],
        );
        let sub = wt.join("pkg");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(for_cwd(sub.to_str().unwrap()).is_empty());

        let git_dir = worktree_root(&sub).unwrap().1;
        std::fs::create_dir_all(git_dir.join("frogg")).unwrap();
        std::fs::write(
            git_dir.join("frogg/worktree.json"),
            r#"{"version":2,"baseRefName":"main","runtime":{"worktreePort":4321}}"#,
        )
        .unwrap();
        let env: std::collections::HashMap<_, _> =
            for_cwd(sub.to_str().unwrap()).into_iter().collect();
        assert_eq!(env["FROGG_WORKTREE_PORT"], "4321");
        assert_eq!(env["FROGG_WORKTREE_PATH"], wt.to_str().unwrap());
        assert_eq!(env["FROGG_BRANCH_NAME"], "feat");
        assert_eq!(
            crate::realpath::canonicalize(&env["FROGG_SOURCE_CHECKOUT_PATH"]).unwrap(),
            crate::realpath::canonicalize(&repo).unwrap()
        );
        // The main checkout is not a worktree.
        assert!(for_cwd(repo.to_str().unwrap()).is_empty());
        std::fs::remove_dir_all(repo.parent().unwrap()).unwrap();
    }
}
