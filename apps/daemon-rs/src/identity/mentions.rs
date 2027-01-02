//! `users.directory`, `mention.*` and `notify.prefs.*` (user-profiles plan, phase 3).
//!
//! The composer resolves `@name` to a user or device id (from `users.directory`) and, once the
//! message is sent, posts `mention.create`. The daemon records each mention in the
//! target's inbox and routes it by their preferences:
//! - in quiet hours nothing is pushed or pinged; it only lands in the inbox;
//! - otherwise `push` goes to the user's live devices (`mention.new`) and, through the push
//!   service, to their phones with no app connected (`push/native.rs`); and `discord`
//!   drops a tag request in `identity/mention-outbox/` for the Discord listener, only
//!   when the user has a *verified* Discord identifier.
//!
//! A device can be named on its own, with or without a profile: only it is pushed or pinged,
//! by its person's preferences if it has one. Nothing goes to an inbox or Discord then.
//!
//! Viewers may mention; assigning needs developer+. Senders are rate limited.

use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

use super::store::now_ms;
use super::IdentityStore;
use crate::auth::Role;
use crate::device_rpc::{events, is_connected, Ctx, DeviceEvent};

/// Mentions one sender may create per minute.
pub const MENTIONS_PER_MINUTE: i64 = 20;
const EXCERPT_MAX: usize = 280;
pub const KINDS: [&str; 2] = ["mention", "assign"];
pub const CHANNELS: [&str; 2] = ["push", "discord"];

pub fn claims(kind: &str) -> bool {
    matches!(
        kind,
        "users.directory.request"
            | "mention.create.request"
            | "mention.list.request"
            | "mention.ack.request"
            | "notify.prefs.get.request"
            | "notify.prefs.set.request"
    )
}

pub fn outbox_dir(home: &Path) -> PathBuf {
    home.join("identity").join("mention-outbox")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    /// Per event kind (`mention`, `assign`), the channels it goes to.
    pub channels: Value,
    pub quiet_from: Option<String>,
    pub quiet_to: Option<String>,
    pub tz: Option<String>,
    /// Minutes east of UTC, sent by the client with `tz`.
    pub tz_offset: i32,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            channels: json!({ "mention": ["push", "discord"], "assign": ["push", "discord"] }),
            quiet_from: None,
            quiet_to: None,
            tz: None,
            tz_offset: 0,
        }
    }
}

/// `HH:MM` → minutes after midnight.
fn hhmm(s: &str) -> Option<i64> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

impl Prefs {
    pub fn wants(&self, kind: &str, channel: &str) -> bool {
        self.channels
            .get(kind)
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|c| c == channel))
    }

    /// Whether `at_ms` falls in quiet hours (in the user's local time). A window may
    /// wrap midnight; equal ends mean no quiet hours.
    pub fn quiet_at(&self, at_ms: i64) -> bool {
        let (Some(from), Some(to)) = (
            self.quiet_from.as_deref().and_then(hhmm),
            self.quiet_to.as_deref().and_then(hhmm),
        ) else {
            return false;
        };
        let local = (at_ms / 60_000 + self.tz_offset as i64).rem_euclid(1440);
        match from.cmp(&to) {
            std::cmp::Ordering::Equal => false,
            std::cmp::Ordering::Less => local >= from && local < to,
            std::cmp::Ordering::Greater => local >= from || local < to,
        }
    }

    pub fn to_wire(&self, user_id: Option<&str>, now: i64) -> Value {
        json!({
            "userId": user_id, "channels": self.channels,
            "quietFrom": self.quiet_from, "quietTo": self.quiet_to,
            "tz": self.tz, "tzOffsetMinutes": self.tz_offset,
            "quietNow": self.quiet_at(now),
        })
    }
}

impl IdentityStore {
    pub fn prefs(&self, user_id: &str) -> Prefs {
        self.conn()
            .query_row(
                "SELECT channels, quiet_from, quiet_to, tz, tz_offset FROM notify_prefs WHERE user_id = ?1",
                [user_id],
                |r| {
                    Ok(Prefs {
                        channels: serde_json::from_str(&r.get::<_, String>(0)?)
                            .unwrap_or_else(|_| Prefs::default().channels),
                        quiet_from: r.get(1)?,
                        quiet_to: r.get(2)?,
                        tz: r.get(3)?,
                        tz_offset: r.get(4)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    pub fn set_prefs(&self, user_id: &str, p: &Prefs) -> bool {
        self.conn()
            .execute(
                "INSERT INTO notify_prefs(user_id, channels, quiet_from, quiet_to, tz, tz_offset)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(user_id) DO UPDATE SET channels = excluded.channels,
                    quiet_from = excluded.quiet_from, quiet_to = excluded.quiet_to,
                    tz = excluded.tz, tz_offset = excluded.tz_offset",
                params![
                    user_id,
                    p.channels.to_string(),
                    p.quiet_from,
                    p.quiet_to,
                    p.tz,
                    p.tz_offset
                ],
            )
            .is_ok()
    }

    /// Every user, by name.
    pub fn users(&self) -> Vec<super::model::User> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, display_name, profile_rev, created_at FROM users ORDER BY display_name COLLATE NOCASE",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(super::model::User {
                id: r.get(0)?,
                display_name: r.get(1)?,
                profile_rev: r.get::<_, i64>(2)? as u64,
                created_at: r.get(3)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }

    fn mentions_from_since(&self, sender: &str, since: i64) -> i64 {
        let devices = {
            let mut named = self.device_mentions.lock().unwrap();
            named.retain(|(_, at)| *at >= since);
            named.iter().filter(|(s, _)| s == sender).count() as i64
        };
        let users: i64 = self
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM mentions WHERE (from_user = ?1 OR from_device = ?1) AND created_at >= ?2",
                params![sender, since],
                |r| r.get(0),
            )
            .unwrap_or(0);
        users + devices
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_mention(
        &self,
        user_id: &str,
        from_user: Option<&str>,
        from_device: Option<&str>,
        session_id: Option<&str>,
        kind: &str,
        excerpt: &str,
        held: bool,
    ) -> Option<Value> {
        let id = format!("mnt_{}", uuid::Uuid::new_v4().simple());
        let now = now_ms();
        let delivered = (!held).then_some(now);
        self.conn()
            .execute(
                "INSERT INTO mentions(id, user_id, from_user, from_device, session_id, kind, excerpt,
                    created_at, delivered_at, held)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![id, user_id, from_user, from_device, session_id, kind, excerpt, now, delivered, held],
            )
            .ok()?;
        self.mention(&id)
    }

    fn mention(&self, id: &str) -> Option<Value> {
        self.conn()
            .query_row("SELECT * FROM mentions WHERE id = ?1", [id], mention_row)
            .optional()
            .ok()
            .flatten()
    }

    pub fn mentions(&self, user_id: &str, unread_only: bool, limit: usize) -> Vec<Value> {
        let conn = self.conn();
        let sql = format!(
            "SELECT * FROM mentions WHERE user_id = ?1 {} ORDER BY created_at DESC LIMIT ?2",
            if unread_only {
                "AND acked_at IS NULL"
            } else {
                ""
            }
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return Vec::new();
        };
        stmt.query_map(params![user_id, limit as i64], mention_row)
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// Acks the given mentions (all of the user's when `ids` is empty).
    pub fn ack_mentions(&self, user_id: &str, ids: &[String]) -> usize {
        let conn = self.conn();
        let now = now_ms();
        if ids.is_empty() {
            return conn
                .execute(
                    "UPDATE mentions SET acked_at = ?2 WHERE user_id = ?1 AND acked_at IS NULL",
                    params![user_id, now],
                )
                .unwrap_or(0);
        }
        ids.iter()
            .map(|id| {
                conn.execute(
                    "UPDATE mentions SET acked_at = ?3 WHERE id = ?1 AND user_id = ?2 AND acked_at IS NULL",
                    params![id, user_id, now],
                )
                .unwrap_or(0)
            })
            .sum()
    }

    /// The user's verified Discord id, if any.
    pub fn verified_discord(&self, user_id: &str) -> Option<String> {
        self.identifiers(user_id)
            .into_iter()
            .find(|i| i.kind == "discord" && i.verified())
            .map(|i| i.value_norm)
    }
}

fn mention_row(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": r.get::<_, String>("id")?,
        "userId": r.get::<_, String>("user_id")?,
        "fromUserId": r.get::<_, Option<String>>("from_user")?,
        "fromDeviceId": r.get::<_, Option<String>>("from_device")?,
        "sessionId": r.get::<_, Option<String>>("session_id")?,
        "kind": r.get::<_, String>("kind")?,
        "excerpt": r.get::<_, String>("excerpt")?,
        "createdAt": r.get::<_, i64>("created_at")?,
        "deliveredAt": r.get::<_, Option<i64>>("delivered_at")?,
        "held": r.get::<_, bool>("held")?,
        "ackedAt": r.get::<_, Option<i64>>("acked_at")?,
    }))
}

fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

/// Name, initials, verified kinds, highest level, live/quiet state. No raw identifier
/// values, so viewers learn nothing they should not.
fn directory(store: &IdentityStore) -> Vec<Value> {
    let devices = store.devices();
    let now = now_ms();
    store
        .users()
        .into_iter()
        .filter_map(|u| {
            let own: Vec<_> = devices
                .iter()
                .filter(|d| d.user_id.as_deref() == Some(u.id.as_str()))
                .collect();
            let verified: Vec<String> = store
                .identifiers(&u.id)
                .into_iter()
                .filter(|i| i.verified())
                .map(|i| i.kind)
                .collect();
            // A user with no live device and nothing verified cannot be reached.
            if own.is_empty() && verified.is_empty() {
                return None;
            }
            let level = own.iter().map(|d| d.level).max().unwrap_or(Role::Viewer);
            let active = own.iter().any(|d| is_connected(&d.id));
            let last_seen = own.iter().filter_map(|d| d.last_seen_at).max();
            Some(json!({
                "userId": u.id, "displayName": u.display_name, "initials": initials(&u.display_name),
                "verifiedKinds": verified, "level": level.as_wire(), "devices": own.len(),
                "active": active, "lastSeenAt": last_seen,
                "quietNow": store.prefs(&u.id).quiet_at(now),
            }))
        })
        .collect()
}

/// The devices an `@` can name besides the caller's own: those with an app that has connected.
/// The host's own CLI and bridge registrations show nobody anything.
fn device_directory(store: &IdentityStore, caller: Option<&str>) -> Vec<Value> {
    let mut devices = store.devices();
    devices.retain(|d| {
        Some(d.id.as_str()) != caller
            && d.paired_via.as_deref() != Some("local")
            && !d.device_name.trim().is_empty()
            && (d.last_seen_at.is_some() || is_connected(&d.id))
    });
    devices.sort_by_key(|d| std::cmp::Reverse((is_connected(&d.id), d.last_seen_at)));
    let now = now_ms();
    devices
        .iter()
        .map(|d| {
            let user = d.user_id.as_deref();
            json!({
                "deviceId": d.id, "name": d.device_name.trim(), "userId": user,
                "userName": user.and_then(|u| store.user(u)).map(|u| u.display_name),
                "active": is_connected(&d.id), "lastSeenAt": d.last_seen_at,
                "quietNow": user.is_some_and(|u| store.prefs(u).quiet_at(now)),
            })
        })
        .collect()
}

/// Writes a Discord tag request for the listener.
fn queue_discord(home: &Path, discord_id: &str, mention: &Value, from_name: &str) {
    let dir = outbox_dir(home);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let verb = if mention["kind"] == "assign" {
        "assigned you a task"
    } else {
        "mentioned you"
    };
    let excerpt = mention["excerpt"].as_str().unwrap_or("");
    let body = json!({
        "discordId": discord_id,
        "text": if excerpt.is_empty() { format!("{from_name} {verb} in Frogg") }
                else { format!("{from_name} {verb} in Frogg: {excerpt}") },
        "mentionId": mention["id"], "sessionId": mention["sessionId"],
    });
    let id = mention["id"].as_str().unwrap_or("m");
    let tmp = dir.join(format!(".{id}.tmp"));
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{id}.json")));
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

/// Answers one phase-3 social request, or `None` when it is not one.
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
    let field = |k: &str| message.get(k).and_then(Value::as_str);
    let now = now_ms();
    let result: Result<Value, String> = (|| match kind {
        "users.directory.request" => Ok(json!({ "users": directory(store), "selfUserId": user_id,
                "devices": device_directory(store, device_id.as_deref()) })),
        "mention.create.request" => {
            let mention_kind = field("kind").unwrap_or("mention");
            if !KINDS.contains(&mention_kind) {
                return Err("Unknown mention kind".into());
            }
            if mention_kind == "assign" && level < Role::Developer {
                return Err("Viewer devices can mention but not assign".into());
            }
            let ids = |key: &str| -> Vec<String> {
                let list = message.get(key).and_then(Value::as_array);
                let ids = list.into_iter().flatten().filter_map(Value::as_str);
                ids.map(str::to_string).collect()
            };
            let (targets, devices) = (ids("userIds"), ids("deviceIds"));
            let count = targets.len() + devices.len();
            if count == 0 || count > 20 {
                return Err("Name between 1 and 20 users or devices".into());
            }
            let sender = user_id
                .clone()
                .or(device_id.clone())
                .unwrap_or_else(|| "local".into());
            if store.mentions_from_since(&sender, now - 60_000) + count as i64 > MENTIONS_PER_MINUTE
            {
                return Err("Too many mentions; wait a minute".into());
            }
            let excerpt: String = field("excerpt")
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_control())
                .take(EXCERPT_MAX)
                .collect();
            let session_id = field("sessionId");
            let from_name = user_id
                .as_deref()
                .and_then(|u| store.user(u))
                .map(|u| u.display_name)
                .or_else(|| {
                    device_id
                        .as_deref()
                        .and_then(|d| store.device(d))
                        .map(|d| d.device_name)
                })
                .unwrap_or_else(|| "Someone".into());
            let mut created = Vec::new();
            for target in targets {
                if store.user(&target).is_none() {
                    continue;
                }
                let prefs = store.prefs(&target);
                let held = prefs.quiet_at(now);
                let Some(m) = store.insert_mention(
                    &target,
                    user_id.as_deref(),
                    device_id.as_deref(),
                    session_id,
                    mention_kind,
                    &excerpt,
                    held,
                ) else {
                    continue;
                };
                if mention_kind == "assign" {
                    store.append_audit(
                        user_id.as_deref(),
                        device_id.as_deref(),
                        "session.assign",
                        session_id,
                        json!({ "assignee": target }),
                    );
                }
                if !held {
                    if prefs.wants(mention_kind, "push") {
                        let _ = events().send(DeviceEvent::Mention(target.clone(), m.clone()));
                    }
                    if prefs.wants(mention_kind, "discord") {
                        if let Some(discord) = store.verified_discord(&target) {
                            queue_discord(ctx.home, &discord, &m, &from_name);
                        }
                    }
                }
                created.push(m);
            }
            for target in devices {
                let Some(device) = store.device(&target).filter(|d| d.revoked_at.is_none()) else {
                    continue;
                };
                let prefs = device.user_id.as_deref().map(|u| store.prefs(u));
                let prefs = prefs.unwrap_or_default();
                let held = prefs.quiet_at(now) || !prefs.wants(mention_kind, "push");
                let m = json!({
                    "id": format!("mnt_{}", uuid::Uuid::new_v4().simple()),
                    "userId": device.user_id, "deviceId": target,
                    "fromUserId": user_id, "fromDeviceId": device_id,
                    "sessionId": session_id, "kind": mention_kind, "excerpt": excerpt,
                    "createdAt": now, "deliveredAt": (!held).then_some(now),
                    "held": held, "ackedAt": null,
                });
                let mut named = store.device_mentions.lock().unwrap();
                named.push((sender.clone(), now));
                drop(named);
                if !held {
                    let _ = events().send(DeviceEvent::MentionDevice(target, m.clone()));
                }
                created.push(m);
            }
            Ok(json!({ "mentions": created }))
        }
        "mention.list.request" => {
            let Some(user) = &user_id else {
                return Ok(json!({ "mentions": [] }));
            };
            let unread = message
                .get("unreadOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!({ "mentions": store.mentions(user, unread, 100) }))
        }
        "mention.ack.request" => {
            let user = user_id.as_deref().ok_or("No profile on this device")?;
            let ids: Vec<String> = message
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Ok(json!({ "acked": store.ack_mentions(user, &ids) }))
        }
        "notify.prefs.get.request" => Ok(match &user_id {
            Some(u) => store.prefs(u).to_wire(Some(u), now),
            None => Prefs::default().to_wire(None, now),
        }),
        "notify.prefs.set.request" => {
            let user = user_id.as_deref().ok_or(
                "Set a name in Settings › Profile first; notifications follow your profile",
            )?;
            let mut prefs = store.prefs(user);
            if let Some(channels) = message.get("channels").filter(|c| c.is_object()) {
                let mut clean = serde_json::Map::new();
                for k in KINDS {
                    let list: Vec<&str> = channels
                        .get(k)
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .filter(|c| CHANNELS.contains(c))
                                .collect()
                        })
                        .unwrap_or_default();
                    clean.insert(k.into(), json!(list));
                }
                prefs.channels = Value::Object(clean);
            }
            for (key, slot) in [
                ("quietFrom", &mut prefs.quiet_from),
                ("quietTo", &mut prefs.quiet_to),
            ] {
                if let Some(v) = message.get(key) {
                    *slot = match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        None => None,
                        Some(s) => {
                            let m = hhmm(s).ok_or("Quiet hours are HH:MM")?;
                            Some(format!("{:02}:{:02}", m / 60, m % 60))
                        }
                    };
                }
            }
            if let Some(tz) = field("tz") {
                prefs.tz = Some(tz.chars().take(64).collect()).filter(|s: &String| !s.is_empty());
            }
            if let Some(off) = message.get("tzOffsetMinutes").and_then(Value::as_i64) {
                if !(-14 * 60..=14 * 60).contains(&off) {
                    return Err("Bad timezone offset".into());
                }
                prefs.tz_offset = off as i32;
            }
            store.set_prefs(user, &prefs);
            Ok(prefs.to_wire(Some(user), now))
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
    use crate::auth::AuthConfig;
    use crate::device_store::Devices;

    fn home(creds: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-mentions-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let creds: Vec<Value> = creds
            .iter()
            .map(|(id, role)| json!({ "id": id, "sha256": format!("{id}aa"), "createdAt": "t", "name": id, "role": role, "pairedVia": "code" }))
            .collect();
        let file = json!({ "version": 2, "claimedAt": "t", "principals": [
            { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [], "credentials": creds }
        ]});
        std::fs::write(dir.join("principals.json"), file.to_string()).unwrap();
        dir
    }

    fn run(home: &Path, store: &IdentityStore, caller: &str, message: Value) -> Value {
        let devices = Devices::new(home, "srv_t", "host", "127.0.0.1:0");
        let auth = AuthConfig::default();
        let ctx = Ctx {
            devices: Some(&devices),
            home,
            auth: &auth,
            caller: Some(caller),
            role: crate::auth::Role::Owner,
        };
        handle(&ctx, store, &message).unwrap()["payload"].clone()
    }

    #[test]
    fn quiet_hours_wrap_midnight_and_follow_offset() {
        let p = Prefs {
            quiet_from: Some("22:00".into()),
            quiet_to: Some("08:00".into()),
            tz_offset: 60,
            ..Prefs::default()
        };
        let at = |h: i64, m: i64| (h * 60 + m) * 60_000; // UTC on day 0
        assert!(p.quiet_at(at(21, 30))); // 22:30 local
        assert!(p.quiet_at(at(6, 0))); // 07:00 local
        assert!(!p.quiet_at(at(7, 0))); // 08:00 local
        assert!(!p.quiet_at(at(12, 0)));
        assert!(!Prefs::default().quiet_at(at(3, 0)));
    }

    #[test]
    fn directory_hides_identifier_values_and_unreachable_users() {
        let home = home(&[("crd_a", "operator"), ("crd_b", "viewer")]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada Lovelace").unwrap();
        store.create_user("Nobody").unwrap();
        store.assign("crd_a", Some(&ada.id));
        let id = store
            .add_identifier(&ada.id, "email", "ada@example.dev", None, None)
            .unwrap();
        store
            .mark_verified(&id.id, "email_otp", None, None, None)
            .unwrap();
        let p = run(
            &home,
            &store,
            "crd_b",
            json!({ "type": "users.directory.request" }),
        );
        let users = p["users"].as_array().unwrap();
        assert_eq!(users.len(), 1, "{p}");
        assert_eq!(users[0]["initials"], "AL");
        assert_eq!(users[0]["verifiedKinds"], json!(["email"]));
        assert!(!p.to_string().contains("ada@example.dev"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn mentions_route_by_prefs_and_quiet_hours() {
        let home = home(&[
            ("crd_a", "operator"),
            ("crd_g", "operator"),
            ("crd_v", "viewer"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        let ada = store.create_user("Ada").unwrap();
        let grace = store.create_user("Grace").unwrap();
        store.assign("crd_a", Some(&ada.id));
        store.assign("crd_g", Some(&grace.id));
        let d = store
            .add_identifier(&grace.id, "discord", "109312345678904412", None, None)
            .unwrap();
        store
            .mark_verified(&d.id, "frogg.discord", None, None, None)
            .unwrap();

        let p = run(
            &home,
            &store,
            "crd_v",
            json!({ "type": "mention.create.request",
            "kind": "assign", "userIds": [grace.id] }),
        );
        assert_eq!(p["error"], "Viewer devices can mention but not assign");

        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "mention.create.request",
            "userIds": [grace.id], "sessionId": "agt_1", "excerpt": "please retest" }),
        );
        assert_eq!(p["mentions"][0]["held"], false, "{p}");
        let outbox: Vec<_> = std::fs::read_dir(outbox_dir(&home)).unwrap().collect();
        assert_eq!(outbox.len(), 1);

        // Quiet all day: held, no Discord ping.
        let p = run(
            &home,
            &store,
            "crd_g",
            json!({ "type": "notify.prefs.set.request",
            "quietFrom": "00:00", "quietTo": "23:59", "tzOffsetMinutes": 0 }),
        );
        assert_eq!(p["quietFrom"], "00:00", "{p}");
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "mention.create.request",
            "kind": "assign", "userIds": [grace.id], "sessionId": "agt_1" }),
        );
        let held = p["mentions"][0]["held"].as_bool().unwrap();
        let outbox = std::fs::read_dir(outbox_dir(&home)).unwrap().count();
        assert_eq!(outbox, if held { 1 } else { 2 });

        let p = run(
            &home,
            &store,
            "crd_g",
            json!({ "type": "mention.list.request", "unreadOnly": true }),
        );
        assert_eq!(p["mentions"].as_array().unwrap().len(), 2);
        let p = run(
            &home,
            &store,
            "crd_g",
            json!({ "type": "mention.ack.request" }),
        );
        assert_eq!(p["acked"], 2);
        assert!(store
            .audit_list(10, None)
            .iter()
            .any(|e| e.action == "session.assign"));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn devices_without_a_profile_can_be_named() {
        let home = home(&[
            ("crd_a", "owner"),
            ("crd_phone", "owner"),
            ("crd_never", "owner"),
        ]);
        let store = IdentityStore::open(&home).unwrap();
        store.sync_file(&home).unwrap();
        store.touch("crd_a");
        store.touch("crd_phone");
        let mut rx = events().subscribe();
        let directory = json!({ "type": "users.directory.request" });
        let p = run(&home, &store, "crd_a", directory);
        // Not the caller's own, nor one that never connected.
        let devices = p["devices"].as_array().unwrap();
        assert_eq!(devices.len(), 1, "{p}");
        assert_eq!(devices[0]["deviceId"], "crd_phone");

        let create = json!({ "type": "mention.create.request",
            "deviceIds": ["crd_phone", "crd_gone"], "sessionId": "agt_1", "excerpt": "look" });
        let p = run(&home, &store, "crd_a", create.clone());
        assert_eq!(p["mentions"].as_array().unwrap().len(), 1, "{p}");
        assert_eq!(p["mentions"][0]["held"], false);
        let sent = loop {
            match rx.try_recv().unwrap() {
                DeviceEvent::MentionDevice(to, m) if m["id"] == p["mentions"][0]["id"] => break to,
                _ => {}
            }
        };
        assert_eq!(sent, "crd_phone");
        // They count towards the sender's limit.
        let mut last = Value::Null;
        for _ in 0..MENTIONS_PER_MINUTE {
            last = run(&home, &store, "crd_a", create.clone());
        }
        assert_eq!(last["error"], "Too many mentions; wait a minute");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn prefs_need_a_profile_and_are_validated() {
        let home = home(&[("crd_a", "operator")]);
        let store = IdentityStore::open(&home).unwrap();
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "notify.prefs.get.request" }),
        );
        assert_eq!(p["userId"], Value::Null);
        assert_eq!(p["channels"]["mention"], json!(["push", "discord"]));
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "notify.prefs.set.request", "quietFrom": "22:00" }),
        );
        assert!(p["error"].is_string());
        let ada = store.create_user("Ada").unwrap();
        store.assign("crd_a", Some(&ada.id));
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "notify.prefs.set.request", "quietFrom": "25:00" }),
        );
        assert_eq!(p["error"], "Quiet hours are HH:MM");
        let p = run(
            &home,
            &store,
            "crd_a",
            json!({ "type": "notify.prefs.set.request",
            "channels": { "mention": ["push", "sms"] }, "quietFrom": "7:5", "quietTo": "" }),
        );
        assert_eq!(p["channels"]["mention"], json!(["push"]));
        assert_eq!(p["channels"]["assign"], json!([]));
        assert_eq!(p["quietFrom"], "07:05");
        assert_eq!(p["quietTo"], Value::Null);
        std::fs::remove_dir_all(&home).ok();
    }
}
