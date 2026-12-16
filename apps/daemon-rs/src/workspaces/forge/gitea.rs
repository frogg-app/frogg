//! Native gitea adapter (stub; being ported).

use super::resolve::Resolved;
use crate::workspaces::git::Ctx;
use crate::workspaces::Outcome;
use serde_json::Value;

/// The `tea` binary: `FROGG_RS_TEA_BIN` (tests), else `tea` from PATH.
pub fn tea_bin() -> String {
    std::env::var("FROGG_RS_TEA_BIN").unwrap_or_else(|_| "tea".into())
}

/// Whether this adapter fully serves `message` (its shape is already checked).
pub fn supports(_message: &Value) -> bool {
    false
}

pub async fn handle(_message: &Value, _ctx: &Ctx, _forge: &Resolved) -> Option<Outcome> {
    None
}
