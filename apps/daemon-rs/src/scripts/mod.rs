//! Workspace scripts and services (phase 3 of the full port): the port
//! allocator and plan registry, service hostnames and the proxy route table,
//! the script runtime store, service health tracking, the managed helper
//! process registry, and (`service`, `rpc`, `proxy`) the native owner that runs
//! scripts in the Rust terminal registry under `FROGG_RS_NATIVE_WORKSPACES`.
//! See the plan's phase 3 "Scripts status" in `docs/plans/rust-daemon-full-port.md`.

pub mod config;
pub mod health;
#[allow(dead_code)]
pub mod managed;
pub mod ports;
pub mod proxy;
pub mod routes;
pub mod rpc;
pub mod runtime;
pub mod service;
