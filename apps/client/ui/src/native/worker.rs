//! Frogg Worker on this PC (src-tauri/src/worker_install.rs). The shell takes only the pairing link:
//! it asks the person itself and knows by itself what to install.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;

use super::{invoke, listen, platform, Platform};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkerInstall {
    /// "unavailable" | "idle" | "confirming" | "downloading" | "installing" | "done" | "error"
    pub status: String,
    pub percent: f64,
    /// "link" | "missing" | "download" | "untrusted" | "running" | "failed"
    pub code: Option<String>,
    /// More about the failure. When done, the code to approve, if the worker has no window here.
    pub detail: Option<String>,
    pub version: String,
    /// The latest version is known, so a worker that isn't `outdated` is up to date.
    pub checked: bool,
    /// There is a worker on this PC to start; one runs; its version; `version` is newer.
    pub installed: bool,
    pub running: bool,
    pub have: Option<String>,
    pub outdated: bool,
    /// The key of the host it is paired with, the last part of that host's pairing link.
    pub paired: Option<String>,
}

impl WorkerInstall {
    pub fn busy(&self) -> bool {
        matches!(
            self.status.as_str(),
            "confirming" | "downloading" | "installing"
        )
    }
}

#[derive(Clone, Copy)]
pub struct Worker {
    pub state: RwSignal<WorkerInstall>,
    /// The link the last install was for: another host's panel must not show its outcome.
    pub link: RwSignal<Option<String>>,
}

thread_local! {
    static WORKER: Cell<Option<Worker>> = const { Cell::new(None) };
}

/// The shell's install state, live, or None where the app can't install the worker.
pub fn worker() -> Option<Worker> {
    if !matches!(platform(), Platform::Windows | Platform::Linux) {
        return None;
    }
    if let Some(w) = WORKER.get() {
        return Some(w);
    }
    // A root owner of its own: the panel that asks first unmounts.
    let owner = crate::state::app_root();
    let w = owner.with(|| Worker {
        state: RwSignal::new(WorkerInstall::default()),
        link: RwSignal::new(None),
    });
    std::mem::forget(owner);
    WORKER.set(Some(w));
    listen("frogg://worker-install", move |payload| {
        if let Ok(s) = serde_json::from_value(payload) {
            w.state.set(s);
        }
    });
    Some(w)
}

impl Worker {
    /// Asks the shell again: the worker updates, pairs and quits without this app.
    pub fn refresh(self) {
        spawn_local(async move {
            if let Ok(s) = invoke::<WorkerInstall>("worker_install_state", ()).await {
                // An install may have begun meanwhile; its events are newer.
                if !self.state.with_untracked(WorkerInstall::busy) {
                    self.state.set(s);
                }
            }
        });
    }

    /// Installs, starts and pairs the worker, once the person agrees in the shell's own dialog.
    pub fn install(self, link: String) {
        self.link.set(Some(link.clone()));
        spawn_local(async move {
            let args = serde_json::json!({ "link": link });
            if let Err(e) = invoke::<()>("worker_install", args).await {
                self.state.update(|s| {
                    s.status = "error".into();
                    s.code = Some("failed".into());
                    s.detail = Some(e);
                });
            }
        });
    }
}
