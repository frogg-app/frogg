//! Native gitlab adapter (stub; being ported).

use super::resolve::Resolved;
use crate::workspaces::git::Ctx;
use crate::workspaces::Outcome;
use serde_json::Value;

/// The `glab` binary: `FROGG_RS_GLAB_BIN` (tests), else `glab` from PATH.
pub fn glab_bin() -> String {
    std::env::var("FROGG_RS_GLAB_BIN").unwrap_or_else(|_| "glab".into())
}

/// Whether this adapter fully serves `message` (its shape is already checked).
pub fn supports(_message: &Value) -> bool {
    false
}

pub async fn handle(_message: &Value, _ctx: &Ctx, _forge: &Resolved) -> Option<Outcome> {
    None
}
