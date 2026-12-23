//! Per-user usage, quotas, default accounts, account restrictions and handoff
//! (user-profiles plan, phase 4).
//!
//! - Usage: the last person to send a message owns the turns that follow it. A
//!   session that has had input from more than one person books into the *shared*
//!   bucket of that owner, so bar graphs can draw it apart. Unassigned devices own
//!   usage under `device:<id>` and show under the device name.
//! - Quotas: an owner sets a monthly USD cap per user, over all of that user's devices. Once
//!   a user's month (own plus shared) reaches it, their next prompt is refused. A device with
//!   no user has no quota. Tokens a provider reported no price for are shown beside the
//!   quota and do not count towards it. On a shared session the
//!   quota of whoever sends the next prompt decides.
//! - Default account: per user and provider, filled into new sessions that name none.
//! - Restricted accounts: an owner may limit a provider account to listed users
//!   (white-label deployments). Unlisted accounts stay open to everyone; owners and
//!   unattributed callers (the host CLI) are never blocked.
//! - Handoff: `handoff.send` pushes "continue this session" to another live device of
//!   the same user.
//!
//! All of it is optional: with no users, quotas or restrictions nothing changes.

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};

use super::store::now_ms;
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, is_connected, Ctx, DeviceEvent};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS usage_ledger (
    owner         TEXT NOT NULL,
    shared        INTEGER NOT NULL,
    provider      TEXT NOT NULL,
    account       TEXT NOT NULL,
    month         TEXT NOT NULL,
    input_tokens  INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd      REAL NOT NULL DEFAULT 0,
    turns         INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (owner, shared, provider, account, month)
);
CREATE TABLE IF NOT EXISTS user_policy (
    user_id          TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    quota_usd        REAL,
    default_accounts TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS account_access (
    account_id TEXT NOT NULL,
    user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, user_id)
);
";

/// Tokens of turns that came without a price (schema version 5).
pub const ADD_UNPRICED: &str =
    "ALTER TABLE usage_ledger ADD COLUMN unpriced_tokens INTEGER NOT NULL DEFAULT 0";

/// The internal key the agent hub stamps on prompts: who owns the usage that follows.
pub const OWNER_KEY: &str = "_usageOwner";

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "usage.by_user.request"
            | "user.policy.list.request"
            | "user.policy.set.request"
            | "account.access.list.request"
            | "account.access.set.request"
            | "handoff.send.request"
    )
}

/// `YYYY-MM` (UTC) for `at_ms`.
pub fn month_of(at_ms: i64) -> String {
    let days = at_ms.div_euclid(86_400_000);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}")
}

/// Who owns usage: the bound device's user, else the device itself.
pub fn owner_for(store: &IdentityStore, device_id: Option<&str>) -> Option<String> {
    let device = store.device(device_id?)?;
    Some(match device.user_id {
        Some(u) => u,
        None => format!("device:{}", device.id),
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Policy {
    pub quota_usd: Option<f64>,
    pub default_accounts: Map<String, Value>,
}

impl IdentityStore {
    pub fn record_usage(
        &self,
        owner: &str,
        shared: bool,
        provider: &str,
        account: &str,
        usage: &Value,
        at_ms: i64,
    ) {
        let n = |k: &str| usage.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        let input = (n("inputTokens") + n("cachedInputTokens")) as i64;
        let output = n("outputTokens") as i64;
        let cost = n("totalCostUsd");
        let priced = usage.get("totalCostUsd").is_some_and(Value::is_number);
        let unpriced = if priced { 0 } else { input + output };
        let _ = self.conn().execute(
            "INSERT INTO usage_ledger(owner, shared, provider, account, month,
                                      input_tokens, output_tokens, cost_usd, turns, unpriced_tokens)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9)
             ON CONFLICT(owner, shared, provider, account, month) DO UPDATE SET
                input_tokens = input_tokens + excluded.input_tokens,
                output_tokens = output_tokens + excluded.output_tokens,
                cost_usd = cost_usd + excluded.cost_usd,
                turns = turns + 1,
                unpriced_tokens = unpriced_tokens + excluded.unpriced_tokens",
            params![
                owner,
                shared as i64,
                provider,
                account,
                month_of(at_ms),
                input,
                output,
                cost,
                unpriced
            ],
        );
    }

    /// Rows for `month`: (owner, shared, provider, account, input, output, cost, turns).
    #[allow(clippy::type_complexity)]
    pub fn usage_rows(
        &self,
        month: &str,
    ) -> Vec<(String, bool, String, String, i64, i64, f64, i64)> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT owner, shared, provider, account, input_tokens, output_tokens, cost_usd, turns
             FROM usage_ledger WHERE month = ?1",
        ) else {
            return Vec::new();
        };
        stmt.query_map([month], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, i64>(1)? != 0,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
            ))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    /// A user's spend this month, own plus shared.
    pub fn month_spend(&self, owner: &str, at_ms: i64) -> f64 {
        self.conn()
            .query_row(
                "SELECT COALESCE(SUM(cost_usd), 0) FROM usage_ledger WHERE owner = ?1 AND month = ?2",
                params![owner, month_of(at_ms)],
                |r| r.get(0),
            )
            .unwrap_or(0.0)
    }

    /// A user's tokens this month that came without a price.
    pub fn month_unpriced(&self, owner: &str, month: &str) -> i64 {
        self.conn()
            .query_row(
                "SELECT COALESCE(SUM(unpriced_tokens), 0) FROM usage_ledger
                 WHERE owner = ?1 AND month = ?2",
                params![owner, month],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }

    pub fn policy(&self, user_id: &str) -> Policy {
        self.conn()
            .query_row(
                "SELECT quota_usd, default_accounts FROM user_policy WHERE user_id = ?1",
                [user_id],
                |r| {
                    Ok(Policy {
                        quota_usd: r.get(0)?,
                        default_accounts: serde_json::from_str(&r.get::<_, String>(1)?)
                            .unwrap_or_default(),
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn set_policy(&self, user_id: &str, p: &Policy) -> bool {
        self.conn()
            .execute(
                "INSERT INTO user_policy(user_id, quota_usd, default_accounts) VALUES (?1, ?2, ?3)
                 ON CONFLICT(user_id) DO UPDATE SET quota_usd = excluded.quota_usd,
                    default_accounts = excluded.default_accounts",
                params![
                    user_id,
                    p.quota_usd,
                    Value::Object(p.default_accounts.clone()).to_string()
                ],
            )
            .is_ok()
    }

    /// Account id → the users it is limited to (only restricted accounts appear).
    pub fn account_access(&self) -> Map<String, Value> {
        let conn = self.conn();
        let mut out = Map::new();
        let Ok(mut stmt) =
            conn.prepare("SELECT account_id, user_id FROM account_access ORDER BY account_id")
        else {
            return out;
        };
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
            .unwrap_or_default();
        for (account, user) in rows {
            if let Value::Array(a) = out.entry(account).or_insert_with(|| json!([])) {
                a.push(json!(user));
            }
        }
        out
    }

    pub fn set_account_access(&self, account_id: &str, users: &[String]) -> rusqlite::Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM account_access WHERE account_id = ?1",
            [account_id],
        )?;
        for u in users {
            tx.execute(
                "INSERT OR IGNORE INTO account_access(account_id, user_id) VALUES (?1, ?2)",
                params![account_id, u],
            )?;
        }
        tx.commit()
    }

    /// Whether `user_id` (None = unassigned) may use `account_id`.
    pub fn may_use_account(&self, account_id: &str, user_id: Option<&str>) -> bool {
        let conn = self.conn();
        let restricted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM account_access WHERE account_id = ?1",
                [account_id],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if restricted == 0 {
            return true;
        }
        let Some(user) = user_id else { return false };
        conn.query_row(
            "SELECT 1 FROM account_access WHERE account_id = ?1 AND user_id = ?2",
            params![account_id, user],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }
}

/// What the agent hub needs to know about the device sending a prompt.
pub struct Gate {
    pub owner: Option<String>,
    pub user_id: Option<String>,
    pub privileged: bool,
}

impl Gate {
    /// For the bound device; `None` device (local token / no auth) is privileged.
    pub fn of(store: &IdentityStore, device_id: Option<&str>, owner_role: bool) -> Gate {
        let device = device_id.and_then(|d| store.device(d));
        Gate {
            owner: owner_for(store, device_id),
            user_id: device.as_ref().and_then(|d| d.user_id.clone()),
            privileged: owner_role || device.is_none(),
        }
    }

    /// Fills the user's default account into a new session's config, then checks the
    /// account restriction and the quota. `Err` is the refusal shown to the sender.
    pub fn check(
        &self,
        store: &IdentityStore,
        provider: &str,
        config: Option<&mut Map<String, Value>>,
        account: Option<&str>,
    ) -> Result<(), String> {
        let mut account = account.map(str::to_owned);
        if let (Some(config), Some(user)) = (config, &self.user_id) {
            let named = config
                .get("providerAccountId")
                .and_then(Value::as_str)
                .filter(|a| !a.is_empty())
                .map(str::to_owned);
            match named {
                Some(a) => account = Some(a),
                None => {
                    if let Some(def) = store
                        .policy(user)
                        .default_accounts
                        .get(provider)
                        .and_then(Value::as_str)
                    {
                        config.insert("providerAccountId".into(), json!(def));
                        account = Some(def.to_owned());
                    }
                }
            }
        }
        if !self.privileged {
            if let Some(a) = &account {
                if !store.may_use_account(a, self.user_id.as_deref()) {
                    return Err("This provider account is not available to you".into());
                }
            }
        }
        if let Some(user) = &self.user_id {
            if let Some(quota) = store.policy(user).quota_usd {
                if store.month_spend(user, now_ms()) >= quota {
                    return Err(format!(
                        "Monthly quota of ${quota:.2} reached; ask an owner to raise it"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn caller_of(ctx: &Ctx, store: &IdentityStore) -> (Option<String>, Role, Option<String>) {
    let level = Role::parse(&ctx.caller_role()).unwrap_or(Role::Viewer);
    let id = ctx.caller.map(str::to_string);
    let user = id
        .as_deref()
        .and_then(|i| store.device(i))
        .and_then(|d| d.user_id);
    (id, level, user)
}

fn owner_name(store: &IdentityStore, owner: &str) -> (String, bool) {
    match owner.strip_prefix("device:") {
        Some(d) => (
            store
                .device(d)
                .map(|d| d.device_name)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "Unassigned device".into()),
            false,
        ),
        None => (
            store
                .user(owner)
                .map(|u| u.display_name)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "Former user".into()),
            true,
        ),
    }
}

fn by_user(store: &IdentityStore, month: &str, only: Option<&str>) -> Value {
    let mut owners: Vec<(String, Map<String, Value>)> = Vec::new();
    for (owner, shared, provider, account, input, output, cost, turns) in store.usage_rows(month) {
        if only.is_some_and(|o| o != owner) {
            continue;
        }
        let idx = match owners.iter().position(|(o, _)| *o == owner) {
            Some(i) => i,
            None => {
                let (name, is_user) = owner_name(store, &owner);
                let mut m = Map::new();
                m.insert("owner".into(), json!(owner));
                m.insert(
                    "userId".into(),
                    if is_user { json!(owner) } else { Value::Null },
                );
                m.insert("name".into(), json!(name));
                for k in ["ownUsd", "sharedUsd"] {
                    m.insert(k.into(), json!(0.0));
                }
                for k in ["ownTokens", "sharedTokens"] {
                    m.insert(k.into(), json!(0));
                }
                m.insert("accounts".into(), json!([]));
                let quota = is_user.then(|| store.policy(&owner).quota_usd).flatten();
                m.insert("quotaUsd".into(), json!(quota));
                let unpriced = store.month_unpriced(&owner, month);
                m.insert("unpricedTokens".into(), json!(unpriced));
                owners.push((owner.clone(), m));
                owners.len() - 1
            }
        };
        let m = &mut owners[idx].1;
        let (usd, tok) = if shared {
            ("sharedUsd", "sharedTokens")
        } else {
            ("ownUsd", "ownTokens")
        };
        let add_f = |m: &mut Map<String, Value>, k: &str, v: f64| {
            let cur = m.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            m.insert(k.into(), json!(cur + v));
        };
        add_f(m, usd, cost);
        let cur = m.get(tok).and_then(Value::as_i64).unwrap_or(0);
        m.insert(tok.into(), json!(cur + input + output));
        if let Some(Value::Array(a)) = m.get_mut("accounts") {
            a.push(
                json!({ "provider": provider, "accountId": account, "shared": shared,
                "inputTokens": input, "outputTokens": output, "costUsd": cost, "turns": turns }),
            );
        }
    }
    let mut list: Vec<Value> = owners.into_iter().map(|(_, m)| Value::Object(m)).collect();
    let total =
        |v: &Value| v["ownUsd"].as_f64().unwrap_or(0.0) + v["sharedUsd"].as_f64().unwrap_or(0.0);
    list.sort_by(|a, b| total(b).total_cmp(&total(a)));
    json!({ "month": month, "users": list })
}

/// Answers one phase-4 request, or `None` when it is not one.
pub fn handle(ctx: &Ctx, store: &IdentityStore, message: &Value) -> Option<Value> {
    let kind = message.get("type")?.as_str()?;
    if !claims(kind) {
        return None;
    }
    let request_id = message.get("requestId").cloned().unwrap_or(Value::Null);
    if let Err(error) = store.sync_file(ctx.home) {
        tracing::warn!(%error, "identity sync failed");
    }
    let (device_id, level, user_id) = caller_of(ctx, store);
    let owner = level == Role::Owner;
    let field = |k: &str| message.get(k).and_then(Value::as_str);
    let result: Result<Value, String> = (|| match kind {
        "usage.by_user.request" => {
            let month = field("month")
                .filter(|m| m.len() == 7)
                .map(str::to_owned)
                .unwrap_or_else(|| month_of(now_ms()));
            if owner {
                return Ok(by_user(store, &month, None));
            }
            let me = owner_for(store, device_id.as_deref());
            Ok(match me {
                Some(me) => by_user(store, &month, Some(&me)),
                None => json!({ "month": month, "users": [] }),
            })
        }
        "user.policy.list.request" => {
            let users: Vec<Value> = store
                .users()
                .into_iter()
                .filter(|u| owner || user_id.as_deref() == Some(u.id.as_str()))
                .map(|u| {
                    let p = store.policy(&u.id);
                    json!({ "userId": u.id, "displayName": u.display_name,
                        "quotaUsd": p.quota_usd, "defaultAccounts": p.default_accounts,
                        "spentUsd": store.month_spend(&u.id, now_ms()),
                        "unpricedTokens": store.month_unpriced(&u.id, &month_of(now_ms())) })
                })
                .collect();
            Ok(json!({ "policies": users }))
        }
        "user.policy.set.request" => {
            let target = field("userId").ok_or("userId is required")?;
            if store.user(target).is_none() {
                return Err("No such user".into());
            }
            let own = user_id.as_deref() == Some(target);
            if !owner && !own {
                return Err("Only an owner can change another user's settings".into());
            }
            let mut p = store.policy(target);
            if let Some(q) = message.get("quotaUsd") {
                if !owner {
                    return Err("Only an owner can set quotas".into());
                }
                p.quota_usd = match q {
                    Value::Null => None,
                    v => Some(
                        v.as_f64()
                            .filter(|q| q.is_finite() && *q >= 0.0)
                            .ok_or("Quota must be a non-negative amount")?,
                    ),
                };
            }
            if let Some(Value::Object(defs)) = message.get("defaultAccounts") {
                for (provider, account) in defs {
                    match account.as_str().filter(|a| !a.is_empty()) {
                        None => {
                            p.default_accounts.remove(provider);
                        }
                        Some(a) => {
                            if !owner && !store.may_use_account(a, Some(target)) {
                                return Err("This provider account is not available to you".into());
                            }
                            p.default_accounts.insert(provider.clone(), json!(a));
                        }
                    }
                }
            }
            store.set_policy(target, &p);
            store.append_audit(
                user_id.as_deref(),
                device_id.as_deref(),
                "user.policy",
                Some(target),
                json!({ "quotaUsd": p.quota_usd, "defaultAccounts": p.default_accounts }),
            );
            Ok(json!({ "userId": target, "quotaUsd": p.quota_usd,
                "defaultAccounts": p.default_accounts }))
        }
        "account.access.list.request" => {
            if !owner {
                return Err("Only an owner can see account restrictions".into());
            }
            Ok(json!({ "access": store.account_access() }))
        }
        "account.access.set.request" => {
            if !owner {
                return Err("Only an owner can restrict accounts".into());
            }
            let account = field("accountId")
                .filter(|a| !a.is_empty())
                .ok_or("accountId is required")?;
            let users: Vec<String> = message
                .get("userIds")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|u| store.user(u).is_some())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            store
                .set_account_access(account, &users)
                .map_err(|e| e.to_string())?;
            store.append_audit(
                user_id.as_deref(),
                device_id.as_deref(),
                "account.access",
                Some(account),
                json!({ "userIds": users }),
            );
            Ok(json!({ "access": store.account_access() }))
        }
        "handoff.send.request" => {
            let target = field("deviceId").ok_or("deviceId is required")?;
            let agent = field("agentId")
                .filter(|a| !a.is_empty())
                .ok_or("agentId is required")?;
            let device = store
                .device(target)
                .filter(|d| d.revoked_at.is_none())
                .ok_or("No such device")?;
            let same_user = user_id.is_some() && device.user_id == user_id;
            if !same_user && !owner {
                return Err("You can only hand off to your own devices".into());
            }
            if device_id.as_deref() == Some(target) {
                return Err("That is this device".into());
            }
            if !is_connected(target) {
                return Err(format!("{} is offline", device.device_name));
            }
            let from = device_id
                .as_deref()
                .and_then(|d| store.device(d))
                .map(|d| d.device_name)
                .unwrap_or_else(|| "another device".into());
            let payload = json!({ "agentId": agent, "fromDeviceId": device_id,
                "fromDeviceName": from, "at": now_ms() });
            let _ = events().send(DeviceEvent::Handoff(target.to_string(), payload));
            Ok(json!({ "deviceId": target, "delivered": true }))
        }
        _ => Err("Unknown request".into()),
    })();
    let mut payload = match result {
        Ok(mut p) => {
            p["error"] = Value::Null;
            p
        }
        Err(error) => json!({ "error": error }),
    };
    payload["requestId"] = request_id;
    Some(json!({ "type": crate::device_rpc::response_kind(kind), "payload": payload }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> IdentityStore {
        IdentityStore::open_in_memory().unwrap()
    }

    #[test]
    fn months_are_utc_calendar_months() {
        assert_eq!(month_of(0), "1970-01");
        // 2026-12-19T00:00:00Z
        assert_eq!(month_of(1_797_638_400_000), "2026-12");
        // 2024-02-29T12:00:00Z
        assert_eq!(month_of(1_709_208_000_000), "2024-02");
    }

    #[test]
    fn ledger_sums_own_and_shared_per_owner() {
        let s = store();
        let u = s.create_user("Ada").unwrap();
        let now = now_ms();
        let use1 = json!({ "inputTokens": 10, "outputTokens": 5, "totalCostUsd": 1.5 });
        s.record_usage(&u.id, false, "claude", "work", &use1, now);
        s.record_usage(&u.id, false, "claude", "work", &use1, now);
        s.record_usage(&u.id, true, "claude", "work", &use1, now);
        let v = by_user(&s, &month_of(now), None);
        let ada = &v["users"][0];
        assert_eq!(ada["ownUsd"], json!(3.0));
        assert_eq!(ada["sharedUsd"], json!(1.5));
        assert_eq!(ada["ownTokens"], json!(30));
        assert_eq!(ada["name"], "Ada");
        assert!((s.month_spend(&u.id, now) - 4.5).abs() < 1e-9);
    }

    #[test]
    fn quota_default_account_and_restriction() {
        let s = store();
        let ada = s.create_user("Ada").unwrap();
        let bob = s.create_user("Bob").unwrap();
        s.set_policy(
            &ada.id,
            &Policy {
                quota_usd: Some(2.0),
                default_accounts: json!({ "claude": "team" }).as_object().unwrap().clone(),
            },
        );
        s.set_account_access("team", &[ada.id.clone()]).unwrap();
        let gate = |u: &str| Gate {
            owner: Some(u.into()),
            user_id: Some(u.into()),
            privileged: false,
        };
        let mut cfg = Map::new();
        gate(&ada.id)
            .check(&s, "claude", Some(&mut cfg), None)
            .unwrap();
        assert_eq!(cfg["providerAccountId"], "team");
        let mut cfg = json!({ "providerAccountId": "team" })
            .as_object()
            .unwrap()
            .clone();
        assert!(gate(&bob.id)
            .check(&s, "claude", Some(&mut cfg), None)
            .is_err());
        // Unrestricted accounts stay open.
        assert!(gate(&bob.id)
            .check(&s, "claude", None, Some("other"))
            .is_ok());
        s.record_usage(
            &ada.id,
            false,
            "claude",
            "team",
            &json!({ "totalCostUsd": 2.0 }),
            now_ms(),
        );
        let err = gate(&ada.id)
            .check(&s, "claude", None, Some("team"))
            .unwrap_err();
        assert!(err.contains("quota"), "{err}");
    }

    #[test]
    fn a_quota_counts_every_device_and_only_priced_tokens() {
        let s = IdentityStore::open_in_memory().unwrap();
        let device = |id: &str| super::super::model::Credential {
            id: id.into(),
            sha256: format!("{id}-sha"),
            level: Role::Developer,
            name: id.into(),
            paired_via: None,
        };
        s.sync(&[device("laptop"), device("phone")]).unwrap();
        let now = now_ms();
        let cost = json!({ "inputTokens": 100, "totalCostUsd": 3.0 });
        // Each before it belonged to anyone.
        for id in ["laptop", "phone"] {
            let owner = owner_for(&s, Some(id)).unwrap();
            s.record_usage(&owner, false, "claude", "default", &cost, now);
        }
        let ada = s.create_user("Ada").unwrap().id;
        let quota = Policy {
            quota_usd: Some(5.0),
            ..Default::default()
        };
        s.set_policy(&ada, &quota);
        let check = |id: &str| Gate::of(&s, Some(id), false).check(&s, "claude", None, None);
        s.join_user("laptop", &ada).unwrap();
        assert!(check("laptop").is_ok());
        s.join_user("phone", &ada).unwrap();
        assert!(check("laptop").is_err() && check("phone").is_err());

        let free = json!({ "inputTokens": 40, "outputTokens": 2 });
        s.record_usage(&ada, false, "local", "default", &free, now);
        assert_eq!(s.month_spend(&ada, now), 6.0);
        let row = &by_user(&s, &month_of(now), None)["users"][0];
        assert_eq!(row["unpricedTokens"], 42, "{row}");
    }
}
