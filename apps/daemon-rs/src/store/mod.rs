//! Read side of the `FROGG_HOME` layout the Node daemon persists (phase 2 of
//! docs/plans/rust-daemon-full-port.md).
//!
//! Node stays the only writer for agent and workspace state until the phase 4
//! owner switch. Everything here reads; the only write paths are the atomic file
//! helper (byte-compatible with `atomic-file.ts`) and migrations, and those
//! refuse to touch disk unless [`Owner::Rust`] is passed explicitly.

// Phase 2 lands the store ahead of the native RPCs that will consume it.
#![allow(dead_code)]

pub mod agents;
pub mod atomic;
pub mod guarded;
pub mod migrations;
pub mod registry;
pub mod timeline;
pub mod watch;

#[cfg(test)]
mod golden_tests;

use std::path::{Path, PathBuf};

/// Who may write agent and workspace state. Switched whole, never per agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Node,
    Rust,
}

/// `FROGG_RS_NATIVE_STORE=1` turns on the Rust store read paths.
pub fn native_store_enabled() -> bool {
    std::env::var("FROGG_RS_NATIVE_STORE")
        .map(|v| matches!(v.trim(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

/// Paths under `FROGG_HOME`, mirroring `config.ts` and `workspace-registry-bootstrap.ts`.
#[derive(Debug, Clone)]
pub struct Layout {
    home: PathBuf,
}

impl Layout {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }
    pub fn home(&self) -> &Path {
        &self.home
    }
    pub fn agents_dir(&self) -> PathBuf {
        self.home.join("agents")
    }
    pub fn projects_file(&self) -> PathBuf {
        self.home.join("projects").join("projects.json")
    }
    pub fn workspaces_file(&self) -> PathBuf {
        self.home.join("projects").join("workspaces.json")
    }
    pub fn config_file(&self) -> PathBuf {
        self.home.join("config.json")
    }
}

/// Everything the read paths need, loaded in one pass.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub agents: agents::AgentIndex,
    pub projects: Vec<registry::ProjectRecord>,
    pub workspaces: Vec<registry::WorkspaceRecord>,
}

impl Snapshot {
    pub fn load(layout: &Layout) -> Self {
        Self {
            agents: agents::AgentIndex::scan(&layout.agents_dir()),
            projects: registry::load_projects(&layout.projects_file()),
            workspaces: registry::load_workspaces(&layout.workspaces_file()),
        }
    }
}

/// Startup hook behind `FROGG_RS_NATIVE_STORE`: load the store and plan the
/// migrations without applying them (Node owns state in phase 2), so a dogfood
/// daemon logs any read or migration divergence before native RPCs depend on it.
pub fn startup_check(home: &Path) {
    if !native_store_enabled() {
        return;
    }
    let layout = Layout::new(home);
    let snapshot = Snapshot::load(&layout);
    tracing::info!(
        agents = snapshot.agents.records.len(),
        skipped = snapshot.agents.skipped.len(),
        projects = snapshot.projects.len(),
        workspaces = snapshot.workspaces.len(),
        "native store loaded"
    );
    let user_home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    match migrations::run(&layout, Owner::Node, &user_home) {
        Ok(report) => tracing::info!(planned = ?report.planned, "store migrations planned"),
        Err(error) => tracing::warn!(%error, "store migration planning failed"),
    }
}
