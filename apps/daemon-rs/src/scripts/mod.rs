//! Workspace scripts and services (phase 3 of the full port): the port
//! allocator and plan registry, service hostnames and the proxy route table,
//! the script runtime store, service health tracking, and the managed helper
//! process registry.
//!
//! Not wired to the RPC router yet. Script processes run in terminals that
//! clients attach to by id, scripts are started by Node-only paths (worktree
//! bootstrap, agent MCP tools, branch-change re-routing) and the workspace
//! descriptors Node serves embed script state. Taking the script RPCs alone
//! would split ownership, so Node stays the single owner until the terminal
//! registry and workspace descriptors move here too. See the plan's phase 3
//! status in `docs/plans/rust-daemon-full-port.md`.
#![allow(dead_code)]

pub mod health;
pub mod managed;
pub mod ports;
pub mod routes;
pub mod runtime;
