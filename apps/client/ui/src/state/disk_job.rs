//! A cleanup running in the background: Free up space (the cleanup sheet) and Clean up's Clean
//! selected both go through here, so either can be closed while the host works. Progress comes
//! from the `daemon.storage.cleanup_progress` pushes; older daemons send none and the bar waits
//! at 0 until the response. A toast reports the result.

use std::cell::Cell;

use leptos::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::checkout::{detached, err_text};
use super::disk::{RunResult, Target, CLEAN_TIMEOUT_MS};
use crate::shell::toast::{Toast, ToastKind};

pub const PROGRESS: &str = "daemon.storage.cleanup_progress";

/// What the progress bar shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Job {
    pub completed: usize,
    pub total: usize,
    pub bytes_freed: f64,
    pub removed: usize,
    pub skipped: usize,
    /// The item being removed now, as shown to the user.
    pub current: Option<String>,
}

impl Job {
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.completed as f64 / self.total as f64).clamp(0.0, 1.0)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Progress {
    cleanup_id: String,
    completed: usize,
    total: usize,
    bytes_freed: f64,
    removed_count: usize,
    skipped_count: usize,
    current: Option<Target>,
}

thread_local! {
    static STORE: Cell<Option<RwSignal<Option<Job>>>> = const { Cell::new(None) };
}

/// The running job, None when idle.
pub fn job() -> RwSignal<Option<Job>> {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let s = detached(|| RwSignal::new(None), |s| s.set(None));
    STORE.with(|c| c.set(Some(s)));
    s
}

pub fn running() -> bool {
    job().with(Option::is_some)
}

/// "node_modules in frogg/agent-x" style label for an item.
pub fn label(t: &Target) -> String {
    if t.kind == "docker_build_cache" {
        return "Docker build cache".into();
    }
    label_of(&t.path)
}

/// A worktree by its name, a build folder with the folder it is in: "agent-x/target".
pub fn label_of(path: &str) -> String {
    let name = super::disk::tail(path);
    if !matches!(name, "target" | "node_modules") {
        return name.to_owned();
    }
    let parent = path[..path.len() - name.len()].trim_end_matches(['/', '\\']);
    format!("{}/{name}", super::disk::tail(parent))
}

/// Starts a job of `total` items.
pub fn start(total: usize) {
    job().set(Some(Job {
        total,
        ..Job::default()
    }));
}

/// Moves the bar on by one finished item outside a run_cleanup call (a category clean).
pub fn step(freed: f64, ok: bool, next: Option<String>) {
    job().update(|j| {
        if let Some(j) = j {
            j.completed += 1;
            j.bytes_freed += freed;
            if ok {
                j.removed += 1;
            } else {
                j.skipped += 1;
            }
            j.current = next;
        }
    });
}

pub fn set_current(current: Option<String>) {
    job().update(|j| {
        if let Some(j) = j {
            j.current = current;
        }
    });
}

/// Removes `targets`, a part at a time: the daemon takes a limited number in one request, and has
/// to answer each in time. `error` is the first part's that failed; the rest are not tried then.
pub async fn run_targets(c: &frogg_client_core::DaemonClient, targets: &[Target]) -> RunResult {
    const PART: usize = 40;
    let mut all = RunResult::default();
    for part in targets.chunks(PART) {
        match run_part(c, part).await {
            Ok(r) => {
                all.removed.extend(r.removed);
                all.skipped.extend(r.skipped);
                all.bytes_freed += r.bytes_freed;
                all.error = r.error;
            }
            Err(e) => all.error = Some(e),
        }
        if all.error.is_some() {
            break;
        }
    }
    all
}

/// `daemon.storage.run_cleanup` with the job's bar following its progress pushes, on top of
/// what earlier steps of the same job already counted.
async fn run_part(
    c: &frogg_client_core::DaemonClient,
    targets: &[Target],
) -> Result<RunResult, String> {
    let base = job().get_untracked().unwrap_or_default();
    let rid = format!("storage-clean-{}", js_sys::Date::now() as u64);
    let id = rid.clone();
    let sub = c.subscribe(move |ev| {
        let frogg_client_core::Event::Session(f) = ev else {
            return;
        };
        if f.kind != PROGRESS {
            return;
        }
        let Some(p) = serde_json::from_str::<Value>(f.raw.get())
            .ok()
            .and_then(|v| serde_json::from_value::<Progress>(v["payload"].clone()).ok())
        else {
            return;
        };
        if p.cleanup_id != id {
            return;
        }
        job().try_update(|j| {
            if let Some(j) = j {
                j.completed = base.completed + p.completed;
                j.bytes_freed = base.bytes_freed + p.bytes_freed;
                j.removed = base.removed + p.removed_count;
                j.skipped = base.skipped + p.skipped_count;
                j.current = p.current.as_ref().map(label);
            }
        });
    });
    let res = c
        .storage_run_cleanup(
            Some(&rid),
            serde_json::to_value(targets).unwrap_or(Value::Null),
            Some(CLEAN_TIMEOUT_MS),
        )
        .await
        .map_err(err_text)
        .and_then(|v| serde_json::from_value::<RunResult>(v).map_err(err_text));
    c.unsubscribe(sub);
    if let Ok(r) = &res {
        // Settle the bar on the response, which older daemons send without progress.
        job().try_update(|j| {
            if let Some(j) = j {
                j.completed = base.completed + targets.len();
                j.bytes_freed = base.bytes_freed + r.bytes_freed;
                j.removed = base.removed + r.removed.len();
                j.skipped = base.skipped + r.skipped.len();
                j.current = None;
            }
        });
    }
    res
}

/// Preview mode: walks the bar through `items` (label, bytes), then runs `done`.
pub fn simulate(items: Vec<(String, f64)>, done: impl FnOnce() + 'static) {
    const STEP_MS: u64 = 700;
    let n = items.len();
    let mut freed = 0.0;
    for (i, (name, bytes)) in items.into_iter().enumerate() {
        let before = freed;
        freed += bytes;
        set_timeout(
            move || {
                job().update(|j| {
                    if let Some(j) = j {
                        j.completed = i;
                        j.removed = i;
                        j.bytes_freed = before;
                        j.current = Some(name);
                    }
                })
            },
            std::time::Duration::from_millis(i as u64 * STEP_MS + 50),
        );
    }
    set_timeout(
        done,
        std::time::Duration::from_millis(n as u64 * STEP_MS + 50),
    );
}

/// Ends the job and, when `toast`, reports it.
pub fn finish(freed: f64, removed: usize, skipped: usize, error: Option<String>, toast: bool) {
    job().try_set(None);
    if !toast {
        return;
    }
    let short = super::disk::short;
    let t = match error {
        Some(e) => Toast::new(ToastKind::Error, "Cleanup failed").detail(e),
        None => Toast::new(ToastKind::Ok, format!("Freed {}", short(freed))).detail(format!(
            "{removed} removed{}",
            if skipped == 0 {
                String::new()
            } else {
                format!(" · {skipped} skipped")
            }
        )),
    };
    crate::state::get().toasts.push(t);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_is_bounded() {
        let mut j = Job {
            total: 4,
            completed: 1,
            ..Job::default()
        };
        assert_eq!(j.fraction(), 0.25);
        j.completed = 9;
        assert_eq!(j.fraction(), 1.0);
        j.total = 0;
        assert_eq!(j.fraction(), 0.0);
    }
}
