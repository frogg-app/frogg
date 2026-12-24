//! `worktree-setup-status.ts`: worktrees whose setup commands have not finished. Agents start
//! while setup runs, so they are told about it at launch; otherwise they see missing
//! dependencies, install them, and the two installs corrupt each other. The status is a file in
//! the worktree's git dir because a sandboxed agent can read it without reaching the daemon.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;

use super::{git, setup};

struct Running {
    commands: Vec<String>,
    file: PathBuf,
}

static RUNNING: Mutex<BTreeMap<String, Running>> = Mutex::new(BTreeMap::new());

fn write(file: &Path, status: &str) -> std::io::Result<()> {
    let line = format!("{}\n", json!({ "status": status }));
    crate::store::atomic::write_file_atomic(file, line.as_bytes())
}

/// Call before any agent can launch in the worktree. Does nothing without setup commands.
pub fn begin(job: &setup::Job) {
    let commands = setup::setup_commands(&job.workspace_cwd).unwrap_or_default();
    if commands.is_empty() {
        return;
    }
    let metadata = git::worktree_metadata_path(Path::new(&job.worktree_path));
    let file = metadata.with_file_name("setup-status.json");
    if let Err(error) = write(&file, "running") {
        tracing::warn!(%error, worktree = job.worktree_path, "failed to record worktree setup status");
        return;
    }
    let mut running = RUNNING.lock().unwrap();
    running.insert(job.worktree_path.clone(), Running { commands, file });
}

/// Whether the setup is waiting for others to finish (`setup_queue`): its status stays
/// "running", but no process of it is alive yet.
pub fn queued(worktree_path: &str, queued: bool) {
    let running = RUNNING.lock().unwrap();
    let Some(entry) = running.get(worktree_path).filter(|e| e.file.exists()) else {
        return;
    };
    let mut status = json!({ "status": "running" });
    if queued {
        status["queued"] = json!(true);
    }
    let _ = crate::store::atomic::write_file_atomic(&entry.file, format!("{status}\n").as_bytes());
}

/// `status` is "completed" or "failed".
pub fn finish(worktree_path: &str, status: &str) {
    let entry = RUNNING.lock().unwrap().remove(worktree_path);
    // A worktree that was removed meanwhile must not get its git dir back.
    let Some(entry) = entry.filter(|e| e.file.exists()) else {
        return;
    };
    if write(&entry.file, status).is_err() {
        // Never leave a stale "running" behind for an agent to wait on.
        let _ = std::fs::remove_file(&entry.file);
    }
}

/// What an agent launching in `cwd` must know, or None when no setup is running there.
pub fn prompt_for(cwd: &str) -> Option<String> {
    let mut running = RUNNING.lock().unwrap();
    if running.is_empty() {
        return None;
    }
    running.retain(|_, entry| entry.file.exists());
    let cwd = crate::realpath::canonicalize(cwd).ok()?;
    let entry = running.iter().find_map(|(root, entry)| {
        let root = crate::realpath::canonicalize(root).ok()?;
        cwd.starts_with(root).then_some(entry)
    })?;
    let mut lines = vec!["This worktree was just created and its setup commands were still running in the background when you started:".to_string()];
    lines.extend(entry.commands.iter().map(|command| {
        let command: Vec<&str> = command.lines().map(str::trim).collect();
        format!("- `{}`", command.join("; "))
    }));
    lines.push("Until setup finishes, dependencies and build output may be missing or incomplete. That is expected: do not install dependencies, run the setup commands yourself, or build, test or start the project, because two installs in one folder corrupt each other. Reading and editing source files is fine.".into());
    lines.push(format!("Setup status is in `{}`. Before your first command that needs dependencies, wait in one shell command until its status is no longer \"running\" (or the file is gone). On \"completed\", carry on. On \"failed\", setup has stopped and you may run the remaining setup commands yourself. If the file also says \"queued\", setup is waiting for other worktrees' setups and has not started: keep waiting. If it is still \"running\" and not queued after 15 minutes, check whether the setup processes are alive before doing anything else.", entry.file.display()));
    Some(lines.join("\n"))
}
