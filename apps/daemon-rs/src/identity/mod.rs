//! People, not just devices (user-profiles plan, phase 1).
//!
//! `$FROGG_HOME/identity/identity.db` (SQLite) keeps users and, per paired device, the
//! user it belongs to, its Ed25519 signing key and its key epoch. `principals.json`
//! stays the source of credentials and levels (the Node worker still reads it while the
//! migration runs); the store mirrors it and adds what the file has no room for.
//!
//! Everything here is optional: a device with no user and no key works exactly as before.
//!
//! - [`model`]: the records.
//! - [`store`]: the database, the `principals.json` import and the queries.
//! - [`rpc`]: `device.list` / `device.revoke` / `device.revoke_all` / `device.set_level`.
//! - [`identifiers`], [`profile_rpc`]: phase 2 profiles, identifiers and one-time codes.
//! - [`mailer`]: Settings › Email (SMTP) for the codes.
//! - [`attest`]: plugin attestations (the Discord listener) and the history re-stamp.
//! - [`levels`]: phase 3 signed level grants (`device.request_raise` / `device.raise`).
//! - [`join`]: a second device in a person's profile, and a restored one's own credential.
//! - [`mentions`]: phase 3 `users.directory`, `mention.*`, `notify.prefs.*`.
//! - [`audit`]: the hash-chained audit trail and `audit.list`.
//! - [`usage`]: phase 4 per-user usage, quotas, default and restricted accounts, handoff.

pub mod attest;
pub mod audit;
pub mod identifiers;
pub mod join;
pub mod levels;
pub mod mailer;
pub mod mentions;
pub mod model;
pub mod profile_rpc;
pub mod rpc;
pub mod store;
pub mod usage;

pub use store::IdentityStore;

/// `audit.list` (owner only): newest first, paged by `beforeSeq`, with a chain check.
pub fn audit_rpc(
    ctx: &crate::device_rpc::Ctx,
    store: &IdentityStore,
    message: &serde_json::Value,
) -> Option<serde_json::Value> {
    use serde_json::{json, Value};
    if message.get("type")?.as_str()? != "audit.list.request" {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    let mut payload =
        if crate::auth::Role::parse(&ctx.caller_role()) != Some(crate::auth::Role::Owner) {
            json!({ "error": "Only an owner device can read the audit trail" })
        } else {
            let limit = message
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let before = message.get("beforeSeq").and_then(Value::as_i64);
            let events: Vec<Value> = store
                .audit_list(limit, before)
                .iter()
                .map(|e| audit::to_wire(store, e))
                .collect();
            json!({ "events": events, "chainOk": store.audit_chain_ok(), "error": Value::Null })
        };
    payload["requestId"] = request_id;
    Some(json!({ "type": "audit.list.response", "payload": payload }))
}
