//! The copy of the project a sandbox works on: the committed work of the branch that is checked
//! out, and nothing else from the repository's folder.

use std::path::Path;
use std::time::Duration;

use tokio::process::Command;

const LIMIT: Duration = Duration::from_secs(600);

/// Git with none of the owner's settings: no credential helpers, filters or hooks.
fn git() -> Command {
    let mut git = crate::command::tool("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    git.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .args(["-c", "core.hooksPath=/dev/null"])
        .args([
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=always",
        ])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    git
}

async fn run(command: &mut Command, what: &str) -> Result<String, String> {
    let output = tokio::time::timeout(LIMIT, command.output())
        .await
        .map_err(|_| format!("{what} took too long"))?
        .map_err(|e| format!("{what} failed: {e}"))?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let last = text.lines().last().unwrap_or("").trim();
        return Err(format!("{what} failed: {last}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Clones `project` to `to`, which must not exist yet. `author` signs commits made inside.
pub async fn clone(project: &Path, to: &Path, author: &str) -> Result<(), String> {
    run(
        git()
            .arg("-C")
            .arg(project)
            .args(["rev-parse", "--verify", "HEAD^{commit}"]),
        "Reading the project's last commit",
    )
    .await
    .map_err(|_| "The project is not a git repository with a commit".to_string())?;
    // --no-local packs only what the branch reaches. A plain local clone copies the whole object
    // folder: other branches, stashes and commits that were amended away.
    run(
        git()
            .args(["clone", "--quiet", "--no-local", "--no-hardlinks"])
            .args(["--single-branch", "--no-tags", "--template="])
            .arg("--")
            .arg(project)
            .arg(to),
        "Copying the project",
    )
    .await?;
    let inside = |args: &[&str]| {
        let mut command = git();
        command.arg("-C").arg(to).args(args);
        command
    };
    run(
        &mut inside(&["remote", "remove", "origin"]),
        "Removing the remote",
    )
    .await?;
    run(
        &mut inside(&["config", "user.name", author]),
        "Setting the author",
    )
    .await?;
    let email = format!("{author}@guest.invalid");
    run(
        &mut inside(&["config", "user.email", &email]),
        "Setting the author",
    )
    .await?;
    // The first log line names the folder on the host.
    let dot = to.join(".git");
    let _ = std::fs::remove_dir_all(dot.join("logs"));
    let _ = std::fs::remove_dir_all(dot.join("hooks"));
    check(&dot)
}

/// Nothing that leads back to the host may be left.
fn check(dot: &Path) -> Result<(), String> {
    let config = std::fs::read_to_string(dot.join("config")).map_err(|e| e.to_string())?;
    let config = config.to_ascii_lowercase();
    let left = [
        "[remote",
        "[credential",
        "[include",
        "[url",
        "[filter",
        "hookspath",
    ]
    .iter()
    .any(|k| config.contains(k));
    if left
        || !dot.is_dir()
        || dot.join("objects/info/alternates").exists()
        || dot.join("hooks").exists()
        || dot.join("logs").exists()
    {
        return Err("The copy of the project still points at the host".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) -> String {
        let out = std::process::Command::new("sh")
            .args(["-ec", script])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[tokio::test]
    async fn only_the_committed_work_of_the_branch_is_copied() {
        let dir = std::env::temp_dir().join(format!("frogg-clone-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&repo, "git init -q -b work .; git config user.name o; git config user.email o@example.com
            echo AMENDED-SECRET > a; git add a; git commit -qm one
            echo fine > a; git add a; git commit -q --amend -m one
            git checkout -q -b other; echo OTHER-SECRET > b; git add b; git commit -qm b; git checkout -q work
            git remote add up https://user:REMOTE-SECRET@example.com/x.git
            git config credential.helper store
            printf 'exit 1' > .git/hooks/post-checkout; chmod +x .git/hooks/post-checkout
            echo UNTRACKED-SECRET > .env; echo changed > a");
        let to = dir.join("clone");
        clone(&repo, &to, "sam").await.unwrap();
        assert_eq!(std::fs::read_to_string(to.join("a")).unwrap(), "fine\n");
        assert!(!to.join(".env").exists() && !to.join("b").exists());
        let all = sh(&to, "git cat-file --batch-all-objects --batch; git remote -v; cat .git/config; cat .git/packed-refs || true");
        assert!(!all.contains("SECRET"), "{all}");
        assert!(!all.contains(repo.to_str().unwrap()), "{all}");
        assert_eq!(sh(&to, "git log --format=%s"), "one\n");
        // No shared files: a change inside cannot reach the project's history.
        let linked = sh(&to, "find .git/objects -type f -links +1");
        assert_eq!(linked, "");
        assert!(clone(&dir, &dir.join("x"), "sam").await.is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
