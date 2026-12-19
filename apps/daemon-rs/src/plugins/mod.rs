//! Phase 6 plugins. The JS plugin host (`plugins/runtime-v2.ts`) keeps running plugin code;
//! these are the Rust building blocks it and the front share: repo index signing
//! (`signing.rs`), strict tarball extraction (`tar.rs`), the per-plugin settings store
//! (`settings.rs`) and `$FROGG_HOME/plugins/state.json` (`state.rs`). The host child and its
//! stdio RPC live in `host.rs`.

#![allow(dead_code)]

pub mod bridge;
pub mod engine;
pub mod host;
pub mod settings;
pub mod signing;
pub mod state;
pub mod tar;

/// `FROGG_RS_NATIVE_PLUGINS`: the front spawns the plugin host and answers `plugins.*`.
pub fn enabled() -> bool {
    matches!(
        std::env::var("FROGG_RS_NATIVE_PLUGINS").as_deref(),
        Ok("1") | Ok("true")
    )
}
