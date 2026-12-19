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

pub mod attest;
pub mod identifiers;
pub mod mailer;
pub mod model;
pub mod profile_rpc;
pub mod rpc;
pub mod store;

pub use store::IdentityStore;
