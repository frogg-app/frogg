//! App-data backup (Settings › App › Backup): one versioned bundle of the saved hosts (with
//! their routes, daemon keys and credentials) and this device's settings, sealed under a
//! one-time code by `frogg_client_core::backup`. The device identity (client id and key pair)
//! is never part of it; the importing device keeps its own. A host taken from a bundle is marked
//! `restored`: on its first connection the daemon gives this device a credential of its own.
//!
//! Import merges by serverId (else by a direct address), dedupes and shows a preview first.

use frogg_client_core::backup as seal;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::hosts::{same_route, Host, HostRoute};
use super::prefs;
use crate::theme::ThemeChoice;

pub const FORMAT: &str = "frogg-backup";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub format: String,
    pub version: u32,
    #[serde(rename = "createdAt", default)]
    pub created_at: String,
    #[serde(default)]
    pub hosts: Vec<Host>,
    /// Settings that differ from the defaults.
    #[serde(default)]
    pub prefs: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeChoice>,
}

impl Bundle {
    pub fn new(
        created_at: String,
        hosts: Vec<Host>,
        all_prefs: &Map<String, Value>,
        theme: Option<ThemeChoice>,
    ) -> Self {
        Self {
            format: FORMAT.to_owned(),
            version: VERSION,
            created_at,
            hosts,
            prefs: prefs_delta(all_prefs),
            theme,
        }
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// Checks the format and version before the shape, so a newer bundle says so.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let not_ours = || "This isn't a Frogg backup".to_owned();
        let v: Value = serde_json::from_slice(bytes).map_err(|_| not_ours())?;
        if v.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(not_ours());
        }
        match v.get("version").and_then(Value::as_u64) {
            Some(n) if n > u64::from(VERSION) => {
                return Err(format!(
                "This backup is version {n}; this app reads up to {VERSION}. Update Frogg first."
            ))
            }
            Some(n) if n >= 1 => {}
            _ => return Err(not_ours()),
        }
        serde_json::from_value(v).map_err(|e| format!("The backup is damaged: {e}"))
    }
}

/// The prefs worth carrying: those not at their default, without bookkeeping keys.
pub fn prefs_delta(all: &Map<String, Value>) -> Map<String, Value> {
    let defaults = prefs::defaults();
    all.iter()
        .filter(|(k, v)| k.as_str() != "meterDefaultsV" && defaults.get(k.as_str()) != Some(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Seals a bundle under a fresh code: (code, envelope).
pub fn export(bundle: &Bundle) -> Result<(String, String), String> {
    let code = seal::new_code().map_err(|e| e.to_string())?;
    let sealed = seal::seal(&code, &bundle.to_json()).map_err(|e| e.to_string())?;
    Ok((code, sealed))
}

/// Opens a file, paste or link with its code.
pub fn open(code: &str, text: &str) -> Result<Bundle, String> {
    let bytes = seal::open(code, text).map_err(|e| e.to_string())?;
    Bundle::from_json(&bytes)
}

// ----- merge -----------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Add,
    Update,
    Same,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The whole host list after the import.
    pub result: Vec<Host>,
    /// Each host the bundle touches, once, in bundle order, with what happens to it.
    pub rows: Vec<(Change, Host)>,
}

/// The saved host `incoming` is: the same serverId, else an address-only host at the same
/// direct endpoint (like `Hosts::upsert`).
fn find_match(hosts: &[Host], incoming: &Host) -> Option<usize> {
    incoming
        .server_id
        .as_ref()
        .and_then(|sid| hosts.iter().position(|h| h.server_id.as_ref() == Some(sid)))
        .or_else(|| {
            if incoming.relay.is_some() {
                return None;
            }
            hosts.iter().position(|h| {
                h.relay.is_none()
                    && h.endpoint == incoming.endpoint
                    && (h.server_id.is_none() || incoming.server_id.is_none())
            })
        })
}

/// Folds `incoming` into `base`: `base` keeps its id, name and route in use; every route of
/// `incoming` it lacks becomes an alternate, and fields `base` lacks are filled in.
pub fn merge_host(base: &Host, incoming: &Host) -> Host {
    let mut out = base.clone();
    let mut known: Vec<HostRoute> = vec![base.primary_route()];
    known.extend(base.routes.clone().unwrap_or_default());
    let mut routes = base.routes.clone().unwrap_or_default();
    let offered = std::iter::once(incoming.primary_route())
        .chain(incoming.routes.clone().unwrap_or_default());
    for r in offered {
        if known.iter().any(|k| same_route(k, &r)) {
            continue;
        }
        let mut r = r;
        if r.id == "primary" || known.iter().any(|k| k.id == r.id) {
            r.id = format!("{}_{}", incoming.id, known.len());
        }
        known.push(r.clone());
        routes.push(r);
    }
    out.routes = (!routes.is_empty()).then_some(routes);
    if base.password.is_none() && incoming.password.is_some() {
        out.password = incoming.password.clone();
        out.restored = Some(true);
    }
    out.server_id = base
        .server_id
        .clone()
        .or_else(|| incoming.server_id.clone());
    out.fingerprint = base
        .fingerprint
        .clone()
        .or_else(|| incoming.fingerprint.clone());
    out.role = base.role.clone().or_else(|| incoming.role.clone());
    out.last_online_at = base
        .last_online_at
        .clone()
        .max(incoming.last_online_at.clone());
    out
}

/// What importing `incoming` into `existing` does. `new_id` names an added host whose id is
/// already taken.
pub fn plan(existing: &[Host], incoming: &[Host], mut new_id: impl FnMut() -> String) -> Plan {
    let mut work: Vec<Host> = existing.to_vec();
    // Ids of touched hosts, first-touch order.
    let mut touched: Vec<String> = Vec::new();
    for inc in incoming {
        let id = match find_match(&work, inc) {
            Some(i) => {
                work[i] = merge_host(&work[i], inc);
                work[i].id.clone()
            }
            None => {
                let mut h = inc.clone();
                h.restored = h.password.is_some().then_some(true);
                if h.id.is_empty() || work.iter().any(|w| w.id == h.id) {
                    h.id = new_id();
                }
                let id = h.id.clone();
                work.push(h);
                id
            }
        };
        if !touched.contains(&id) {
            touched.push(id);
        }
    }
    let rows = touched
        .iter()
        .filter_map(|id| {
            let now = work.iter().find(|h| &h.id == id)?.clone();
            let change = match existing.iter().find(|h| &h.id == id) {
                None => Change::Add,
                Some(before) if *before == now => Change::Same,
                Some(_) => Change::Update,
            };
            Some((change, now))
        })
        .collect();
    Plan { result: work, rows }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::hosts::Relay;

    fn host(id: &str, endpoint: &str, sid: Option<&str>) -> Host {
        Host {
            id: id.into(),
            name: id.into(),
            endpoint: endpoint.into(),
            tls: None,
            password: None,
            server_id: sid.map(Into::into),
            relay: None,
            fingerprint: None,
            role: None,
            last_online_at: None,
            routes: None,
            appearance: None,
            ssh: None,
            restored: None,
        }
    }

    fn relay_host(id: &str, sid: &str) -> Host {
        Host {
            relay: Some(Relay {
                daemon_public_key_b64: "pk".into(),
            }),
            password: Some("tok".into()),
            ..host(id, "relay.frogg.app:443", Some(sid))
        }
    }

    fn ids() -> impl FnMut() -> String {
        let mut n = 0;
        move || {
            n += 1;
            format!("new{n}")
        }
    }

    #[test]
    fn bundle_serde_round_trip() {
        let mut box_ = relay_host("h1", "s1");
        box_.routes = Some(vec![HostRoute {
            id: "r1".into(),
            endpoint: "10.0.0.2:6767".into(),
            tls: Some(false),
            relay: None,
        }]);
        let mut all = prefs::defaults();
        all.insert("vim".into(), Value::Bool(true));
        all.insert("meterDefaultsV".into(), Value::from(2));
        let b = Bundle::new(
            "2026-12-04T00:00:00Z".into(),
            vec![box_, host("h2", "lan:6767", None)],
            &all,
            Some(ThemeChoice {
                id: "material".into(),
                ..Default::default()
            }),
        );
        assert_eq!(b.prefs.len(), 1, "only changed prefs travel");
        assert_eq!(b.prefs["vim"], Value::Bool(true));
        let back = Bundle::from_json(&b.to_json()).unwrap();
        assert_eq!(back, b);
        // ui-next's wire names, so the host list stays readable by either client.
        let text = String::from_utf8(b.to_json()).unwrap();
        assert!(text.contains("\"serverId\":\"s1\"") && text.contains("daemonPublicKeyB64"));
    }

    #[test]
    fn seal_round_trip_and_wrong_code() {
        let b = Bundle::new(
            String::new(),
            vec![relay_host("h1", "s1")],
            &Map::new(),
            None,
        );
        let code = seal::new_code().unwrap();
        let sealed = seal::seal_with(&code, &b.to_json(), 1_000).unwrap();
        assert_eq!(open(&code, &seal::link(&sealed)).unwrap(), b);
        let other = if code.starts_with('A') {
            "BBBB-BBBB-BBBB"
        } else {
            "AAAA-AAAA-AAAA"
        };
        assert!(open(other, &sealed).unwrap_err().contains("Wrong code"));
    }

    #[test]
    fn version_mismatch() {
        let newer = br#"{"format":"frogg-backup","version":2,"hosts":[]}"#;
        assert!(Bundle::from_json(newer)
            .unwrap_err()
            .contains("Update Frogg"));
        let none = br#"{"format":"frogg-backup","hosts":[]}"#;
        assert!(Bundle::from_json(none).is_err());
        let other = br#"{"format":"something","version":1}"#;
        assert!(Bundle::from_json(other)
            .unwrap_err()
            .contains("isn't a Frogg backup"));
        let old = br#"{"format":"frogg-backup","version":1}"#;
        assert!(Bundle::from_json(old).unwrap().hosts.is_empty());
    }

    #[test]
    fn merge_by_server_id_keeps_local_and_adds_routes() {
        let mut mine = host("a", "10.0.0.2:6767", Some("s1"));
        mine.name = "Desk".into();
        mine.password = Some("local".into());
        let theirs = relay_host("x", "s1");
        let p = plan(&[mine.clone()], &[theirs], ids());
        assert_eq!(p.result.len(), 1);
        let (change, h) = &p.rows[0];
        assert_eq!(*change, Change::Update);
        assert_eq!(h.id, "a");
        assert_eq!(h.name, "Desk");
        assert_eq!(h.endpoint, "10.0.0.2:6767", "the route in use stays");
        assert_eq!(h.password.as_deref(), Some("local"));
        let routes = h.routes.as_ref().unwrap();
        assert_eq!(routes.len(), 1);
        assert!(routes[0].relay.is_some());
        assert_eq!(h.restored, None, "its own credential stays");
        // Importing the same bundle again changes nothing.
        let again = plan(&p.result, &[relay_host("x", "s1")], ids());
        assert_eq!(again.rows[0].0, Change::Same);
        assert_eq!(again.result, p.result);
    }

    #[test]
    fn dedupes_within_bundle_and_adds_new() {
        let incoming = vec![
            relay_host("x", "s1"),
            host("y", "10.0.0.2:6767", Some("s1")),
            host("z", "lan:6767", None),
            host("z2", "lan:6767", None),
        ];
        let p = plan(&[], &incoming, ids());
        assert_eq!(p.result.len(), 2);
        assert!(p.rows.iter().all(|(c, _)| *c == Change::Add));
        let s1 = &p.result[0];
        assert_eq!(s1.id, "x");
        assert_eq!(s1.routes.as_ref().unwrap()[0].endpoint, "10.0.0.2:6767");
    }

    #[test]
    fn address_only_host_matches_and_gains_server_id() {
        let mine = host("a", "lan:6767", None);
        let p = plan(&[mine], &[host("b", "lan:6767", Some("s9"))], ids());
        assert_eq!(p.result.len(), 1);
        assert_eq!(p.result[0].server_id.as_deref(), Some("s9"));
        assert_eq!(p.rows[0].0, Change::Update);
        // Two different daemons at one address are not merged.
        let p = plan(&p.result, &[host("c", "lan:6767", Some("s10"))], ids());
        assert_eq!(p.result.len(), 2);
    }

    #[test]
    fn a_credential_from_the_bundle_is_marked_for_exchange() {
        let p = plan(
            &[],
            &[relay_host("x", "s1"), host("y", "lan:1", None)],
            ids(),
        );
        assert_eq!(p.result[0].restored, Some(true));
        assert_eq!(p.result[1].restored, None, "no credential to exchange");
        let p = plan(
            &[host("a", "lan:2", Some("s1"))],
            &[relay_host("x", "s1")],
            ids(),
        );
        assert_eq!(p.result[0].password.as_deref(), Some("tok"));
        assert_eq!(p.result[0].restored, Some(true));
    }

    #[test]
    fn colliding_id_gets_a_new_one() {
        let p = plan(
            &[host("a", "one:1", Some("s1"))],
            &[host("a", "two:2", Some("s2"))],
            ids(),
        );
        assert_eq!(p.result[1].id, "new1");
        assert_eq!(p.rows[0], (Change::Add, p.result[1].clone()));
    }
}
