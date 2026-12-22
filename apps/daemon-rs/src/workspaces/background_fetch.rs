//! The daemon's own `git fetch` (`workspace-git-fetch.ts` and `runRepoFetch`), so behind counts
//! follow the remote: each repository with an active workspace and an `origin` is fetched as
//! soon as it is seen and then every three minutes. A failed fetch just waits for the next one,
//! as in Node. Nobody asked for it, so it never prompts for credentials and `git_guard` keeps
//! the repository's config from running commands.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::git_guard;

/// `BACKGROUND_GIT_FETCH_INTERVAL_MS`.
const INTERVAL: Duration = Duration::from_secs(180);
const TIMEOUT: Duration = Duration::from_secs(120);
/// Repositories fetched at once; a daemon with many starts them all together.
const PARALLEL: usize = 4;

/// The git settings and environment that make every credential prompt fail at once: git's own,
/// askpass programs, Git Credential Manager's window and SSH's. SSH also asks on the daemon's
/// terminal, which `detach` takes away.
const NO_PROMPTS: &[(&str, &str)] = &[
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ASKPASS", ""),
    ("GCM_INTERACTIVE", "never"),
    ("SSH_ASKPASS_REQUIRE", "never"),
];

#[cfg(unix)]
fn detach(cmd: &mut tokio::process::Command) {
    // SAFETY: setsid is async-signal-safe and touches nothing of ours.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}
#[cfg(not(unix))]
fn detach(_: &mut tokio::process::Command) {}

/// One fetch of `origin` in `cwd`.
async fn fetch(cwd: &str) -> anyhow::Result<()> {
    let args = ["fetch", "origin", "--prune", "--no-recurse-submodules"];
    let mut cmd = git_guard::command_async(cwd.as_ref(), &args, false).await?;
    cmd.envs(NO_PROMPTS.iter().copied())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    // Forks anyway, and may repack a big repository.
    crate::oom_score::raise(cmd.as_std_mut());
    detach(&mut cmd);
    let out = tokio::time::timeout(TIMEOUT, cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("timed out"))??;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("{}", stderr.trim().lines().next().unwrap_or("failed"));
    }
    Ok(())
}

#[derive(Default)]
struct Repo {
    started: Option<Instant>,
    running: bool,
}

/// When each repository, by its common git dir, was last fetched.
pub struct Fetches {
    repos: Arc<Mutex<HashMap<PathBuf, Repo>>>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl Default for Fetches {
    fn default() -> Self {
        Self {
            repos: Arc::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(PARALLEL)),
        }
    }
}

impl Fetches {
    /// The checkout to fetch in for each repository that is due, with all of its checkouts.
    /// Repositories no longer among `cwds` are forgotten.
    fn due(&self, cwds: Vec<String>, now: Instant) -> Vec<(PathBuf, Vec<String>)> {
        let mut by_repo: HashMap<PathBuf, Vec<String>> = HashMap::new();
        for cwd in cwds {
            if let Some(repo) = git_guard::common_dir(cwd.as_ref()) {
                by_repo.entry(repo).or_default().push(cwd);
            }
        }
        let mut repos = self.repos.lock().unwrap_or_else(|e| e.into_inner());
        repos.retain(|repo, r| r.running || by_repo.contains_key(repo));
        by_repo.retain(|repo, _| {
            let r = repos.entry(repo.clone()).or_default();
            let waited = r.started.map(|at| now.saturating_duration_since(at));
            let due = !r.running && waited.is_none_or(|w| w >= INTERVAL);
            if due {
                r.started = Some(now);
                r.running = true;
            }
            due
        });
        by_repo.into_iter().collect()
    }

    /// Starts the fetches that are due among `cwds`, checkouts with an `origin`. `fetched` gets
    /// a repository's checkouts once new refs may be there.
    pub fn start(&self, cwds: Vec<String>, fetched: impl Fn(&[String]) + Clone + Send + 'static) {
        for (repo, cwds) in self.due(cwds, Instant::now()) {
            let (repos, slots, fetched) = (self.repos.clone(), self.slots.clone(), fetched.clone());
            tokio::spawn(async move {
                let _slot = slots.acquire().await;
                match fetch(&cwds[0]).await {
                    Ok(()) => fetched(&cwds),
                    Err(error) => {
                        tracing::debug!(repo = %repo.display(), %error, "background fetch failed")
                    }
                }
                let mut repos = repos.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(r) = repos.get_mut(&repo) {
                    r.running = false;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn a_repository_is_fetched_once_per_interval_for_all_its_checkouts() {
        let repo = temp_repo();
        let linked = repo.parent().unwrap().join("linked");
        sh(&repo, &["worktree", "add", "-q", &linked.to_string_lossy()]);
        let other = temp_repo();
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let all = || vec![s(&repo), s(&linked), s(&other), "/nowhere".into()];
        let fetches = Fetches::default();
        let t0 = Instant::now();
        let mut first: Vec<_> = fetches.due(all(), t0).into_iter().map(|d| d.1).collect();
        first.sort_by_key(Vec::len);
        assert_eq!(first, [vec![s(&other)], vec![s(&repo), s(&linked)]]);
        // Still running, however long it takes; then not before the interval.
        assert!(fetches.due(all(), t0 + INTERVAL * 2).is_empty());
        for r in fetches.repos.lock().unwrap().values_mut() {
            r.running = false;
        }
        assert!(fetches.due(all(), t0 + INTERVAL / 2).is_empty());
        assert_eq!(fetches.due(all(), t0 + INTERVAL).len(), 2);
        // A repository whose workspaces were closed starts over.
        for r in fetches.repos.lock().unwrap().values_mut() {
            r.running = false;
        }
        fetches.due(Vec::new(), t0 + INTERVAL);
        assert_eq!(fetches.due(vec![s(&other)], t0 + INTERVAL).len(), 1);
    }

    #[tokio::test]
    async fn a_push_from_elsewhere_moves_the_behind_count() {
        let repo = temp_repo();
        let root = repo.parent().unwrap();
        let s = |p: &std::path::Path| p.to_string_lossy().into_owned();
        let origin = root.join("origin.git");
        sh(root, &["clone", "-q", "--bare", &s(&repo), &s(&origin)]);
        let (mine, theirs) = (root.join("mine"), root.join("theirs"));
        for clone in [&mine, &theirs] {
            sh(root, &["clone", "-q", &s(&origin), &s(clone)]);
            configure(clone);
        }
        std::fs::write(theirs.join("a.txt"), "two").unwrap();
        sh(&theirs, &["commit", "-qam", "two"]);
        sh(&theirs, &["push", "-q"]);
        let behind = || sh_out(&mine, &["rev-list", "--count", "HEAD..origin/main"]);
        assert_eq!(behind(), "0");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let fetches = Fetches::default();
        fetches.start(vec![s(&mine)], move |cwds| tx.send(cwds.to_vec()).unwrap());
        assert_eq!(rx.recv().await.unwrap(), [s(&mine)]);
        assert_eq!(behind(), "1");
    }

    /// A server that wants a password: the fetch fails instead of asking anyone.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_remote_that_wants_credentials_fails_without_a_prompt() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/r.git", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let head = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"r\"\r\n";
                let rest = "Content-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = s.write_all(format!("{head}{rest}").as_bytes()).await;
            }
        });
        let repo = temp_repo();
        sh(&repo, &["remote", "add", "origin", &url]);
        sh(&repo, &["config", "credential.helper", ""]);
        // The repository's own askpass would leave a mark.
        let mark = repo.parent().unwrap().join("asked");
        let ask = format!("sh -c 'touch {}; echo x'", mark.display());
        sh(&repo, &["config", "core.askPass", &ask]);
        let error = fetch(&repo.to_string_lossy())
            .await
            .unwrap_err()
            .to_string();
        assert!(!mark.exists());
        assert!(!error.contains("timed out"), "{error}");
    }
}
