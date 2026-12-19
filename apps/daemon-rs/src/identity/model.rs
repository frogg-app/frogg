//! Identity records (phase 1: users and devices).

use crate::auth::Role;

pub type UserId = String;
/// A device is its `principals.json` credential id (`crd_…`).
pub type DeviceId = String;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub id: UserId,
    pub display_name: String,
    pub profile_rev: u64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: DeviceId,
    /// `None` = unassigned; devices start so and may stay so.
    pub user_id: Option<UserId>,
    pub token_sha256: String,
    /// Ed25519, registered by the client on pairing or its first connect after upgrade.
    pub sign_pubkey: Option<[u8; 32]>,
    pub level: Role,
    pub device_name: String,
    pub paired_via: Option<String>,
    pub key_epoch: u32,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

/// One credential as `principals.json` has it, the input to [`super::IdentityStore::sync`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credential {
    pub id: DeviceId,
    pub sha256: String,
    pub level: Role,
    pub name: String,
    pub paired_via: Option<String>,
}
