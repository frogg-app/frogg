//! `$FROGG_HOME/hub-relationship.json`, as `relationship-controller.ts` reads and
//! writes it (version 2, schema key order, legacy v1 `scopes` migrated), so Node and
//! this front read each other's files.

use serde_json::{json, Map, Value};

use crate::authz::Permission;

pub const FILE_NAME: &str = "hub-relationship.json";

/// The parts of a URL the Hub checks need (`new URL`), for http(s) and ws(s).
#[derive(Debug, Clone, PartialEq)]
pub struct Url {
    pub scheme: String,
    pub userinfo: bool,
    /// Lowercased host with any non-default port (`URL.host`).
    pub host: String,
    pub path: String,
    pub query: bool,
    pub fragment: bool,
}

fn default_port(scheme: &str) -> Option<&'static str> {
    match scheme {
        "http" | "ws" => Some("80"),
        "https" | "wss" => Some("443"),
        _ => None,
    }
}

pub fn parse_url(value: &str) -> Option<Url> {
    let value = value.trim();
    let (scheme, rest) = value.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        return None;
    }
    let (rest, fragment) = match rest.split_once('#') {
        Some((r, _)) => (r, true),
        None => (rest, false),
    };
    let (rest, query) = match rest.split_once('?') {
        Some((r, _)) => (r, true),
        None => (rest, false),
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((_, h)) => (true, h),
        None => (false, authority),
    };
    if hostport.is_empty() || hostport.contains(char::is_whitespace) {
        return None;
    }
    let (host, port) = if hostport.starts_with('[') {
        let end = hostport.find(']')?;
        let port = hostport[end + 1..].strip_prefix(':');
        (&hostport[..=end], port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let host = match port.filter(|p| !p.is_empty()) {
        Some(p) => {
            let n: u16 = p.parse().ok()?;
            if default_port(&scheme) == Some(&*n.to_string()) {
                host
            } else {
                format!("{host}:{n}")
            }
        }
        None => host,
    };
    Some(Url {
        scheme,
        userinfo,
        host,
        path: path.to_string(),
        query,
        fragment,
    })
}

/// `normalizeHubUrl`.
pub fn normalize_hub_url(value: &str) -> Result<String, String> {
    let url = parse_url(value).ok_or_else(|| "Invalid URL".to_string())?;
    if url.scheme != "http" && url.scheme != "https" {
        return Err("Hub URL must use HTTP or HTTPS".into());
    }
    if url.userinfo {
        return Err("Hub URL cannot include credentials".into());
    }
    if url.query || url.fragment {
        return Err("Hub URL cannot include a query or fragment".into());
    }
    let path = url.path.strip_suffix('/').unwrap_or(&url.path);
    Ok(format!("{}://{}{}", url.scheme, url.host, path))
}

/// The enrollment result and stored transport: ws(s), no fragment, and on the
/// Hub's own host with the matching security (`ensureWebSocketMatchesHubOrigin`).
pub fn check_web_socket_url(hub_origin: &str, web_socket_url: &str) -> Result<(), String> {
    let socket = parse_url(web_socket_url).ok_or("Invalid URL")?;
    if socket.scheme != "ws" && socket.scheme != "wss" {
        return Err("Hub WebSocket URL must use ws or wss".into());
    }
    if socket.fragment {
        return Err("Hub WebSocket URL cannot include a fragment".into());
    }
    let hub = parse_url(hub_origin).ok_or("Invalid URL")?;
    let expected = if hub.scheme == "https" { "wss" } else { "ws" };
    if socket.scheme != expected || socket.host != hub.host {
        return Err("Hub WebSocket URL must match the Hub origin".into());
    }
    Ok(())
}

pub fn permission(value: &str) -> Option<Permission> {
    Permission::ALL.into_iter().find(|p| p.as_str() == value)
}

/// `parseDaemonPermissions`: unique, in first-seen order, all known.
pub fn parse_permissions<S: AsRef<str>>(values: &[S]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let value = value.as_ref();
        if permission(value).is_none() {
            return Err("Invalid daemon permission".into());
        }
        if !out.iter().any(|p| p == value) {
            out.push(value.to_string());
        }
    }
    Ok(out)
}

pub fn same_permissions(actual: &[String], expected: &[String]) -> bool {
    actual.len() == expected.len() && expected.iter().all(|p| actual.contains(p))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    pub daemon_id: String,
    /// Absent once revoked (the sanitized relationship).
    pub idempotency_key: Option<String>,
    pub hub_origin: String,
    pub created_at: String,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Pending {
        relationship: Relationship,
        secret: String,
        token: String,
        server_id: String,
        daemon_public_key: String,
    },
    Active {
        relationship: Relationship,
        secret: String,
        web_socket_url: String,
    },
    Disconnecting {
        relationship: Relationship,
        secret: String,
        web_socket_url: Option<String>,
    },
    Revoked {
        relationship: Relationship,
        web_socket_url: Option<String>,
        reason: Option<String>,
    },
}

impl Record {
    pub fn relationship(&self) -> &Relationship {
        match self {
            Record::Pending { relationship, .. }
            | Record::Active { relationship, .. }
            | Record::Disconnecting { relationship, .. }
            | Record::Revoked { relationship, .. } => relationship,
        }
    }

    pub fn web_socket_url(&self) -> Option<&str> {
        match self {
            Record::Active { web_socket_url, .. } => Some(web_socket_url),
            Record::Disconnecting { web_socket_url, .. }
            | Record::Revoked { web_socket_url, .. } => web_socket_url.as_deref(),
            Record::Pending { .. } => None,
        }
    }

    pub fn secret(&self) -> Option<&str> {
        match self {
            Record::Pending { secret, .. }
            | Record::Active { secret, .. }
            | Record::Disconnecting { secret, .. } => Some(secret),
            Record::Revoked { .. } => None,
        }
    }

    pub fn to_json(&self) -> Value {
        let rel = self.relationship();
        let mut relationship = Map::new();
        relationship.insert("daemonId".into(), json!(rel.daemon_id));
        if let Some(key) = &rel.idempotency_key {
            if !matches!(self, Record::Revoked { .. }) {
                relationship.insert("idempotencyKey".into(), json!(key));
            }
        }
        relationship.insert("hubOrigin".into(), json!(rel.hub_origin));
        relationship.insert("createdAt".into(), json!(rel.created_at));
        relationship.insert("permissions".into(), json!(rel.permissions));
        let transport = |url: &str| json!({ "kind": "direct_websocket", "webSocketUrl": url });
        let mut out = Map::new();
        out.insert("version".into(), json!(2));
        let state = match self {
            Record::Pending { .. } => "pending",
            Record::Active { .. } => "active",
            Record::Disconnecting { .. } => "disconnecting",
            Record::Revoked { .. } => "revoked",
        };
        out.insert("state".into(), json!(state));
        out.insert("relationship".into(), Value::Object(relationship));
        match self {
            Record::Pending {
                secret,
                token,
                server_id,
                daemon_public_key,
                ..
            } => {
                out.insert("credential".into(), json!({ "secret": secret }));
                out.insert("enrollment".into(), json!({ "token": token }));
                out.insert(
                    "identity".into(),
                    json!({ "serverId": server_id, "daemonPublicKey": daemon_public_key }),
                );
            }
            Record::Active {
                secret,
                web_socket_url,
                ..
            } => {
                out.insert("credential".into(), json!({ "secret": secret }));
                out.insert("transport".into(), transport(web_socket_url));
            }
            Record::Disconnecting {
                secret,
                web_socket_url,
                ..
            } => {
                out.insert("credential".into(), json!({ "secret": secret }));
                if let Some(url) = web_socket_url {
                    out.insert("transport".into(), transport(url));
                }
            }
            Record::Revoked {
                web_socket_url,
                reason,
                ..
            } => {
                if let Some(url) = web_socket_url {
                    out.insert("transport".into(), transport(url));
                }
                if let Some(reason) = reason {
                    out.insert("reason".into(), json!(reason));
                }
            }
        }
        Value::Object(out)
    }

    /// `JSON.stringify(record, null, 2) + "\n"`.
    pub fn to_file_text(&self) -> String {
        crate::store::atomic::to_json_pretty(&self.to_json()) + "\n"
    }

    /// `RecordSchema.parse` (legacy migration included). Errors quarantine the file.
    pub fn parse(raw: &Value) -> Result<Record, String> {
        let migrated = migrate_legacy(raw);
        let value = migrated.as_ref().unwrap_or(raw);
        let obj = value.as_object().ok_or("record is not an object")?;
        if obj.get("version") != Some(&json!(2)) {
            return Err("unsupported version".into());
        }
        let state = str_at(obj, "state")?;
        let revoked = state == "revoked";
        let relationship = parse_relationship(obj.get("relationship"), !revoked)?;
        let secret = || -> Result<String, String> {
            let credential = obj.get("credential").and_then(Value::as_object);
            nonempty(
                credential.and_then(|c| c.get("secret")),
                "credential.secret",
            )
        };
        let transport = parse_transport(obj.get("transport"))?;
        if let Some(url) = &transport {
            check_web_socket_url(&relationship.hub_origin, url)?;
        }
        let record = match state {
            "pending" => {
                let enrollment = obj.get("enrollment").and_then(Value::as_object);
                let identity = obj.get("identity").and_then(Value::as_object);
                Record::Pending {
                    secret: secret()?,
                    token: nonempty(enrollment.and_then(|e| e.get("token")), "enrollment.token")?,
                    server_id: nonempty(identity.and_then(|i| i.get("serverId")), "serverId")?,
                    daemon_public_key: nonempty(
                        identity.and_then(|i| i.get("daemonPublicKey")),
                        "daemonPublicKey",
                    )?,
                    relationship,
                }
            }
            "active" => Record::Active {
                secret: secret()?,
                web_socket_url: transport.ok_or("transport is required")?,
                relationship,
            },
            "disconnecting" => Record::Disconnecting {
                secret: secret()?,
                web_socket_url: transport,
                relationship,
            },
            "revoked" => Record::Revoked {
                web_socket_url: transport,
                reason: match obj.get("reason") {
                    None => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err("reason must be a string".into()),
                },
                relationship,
            },
            other => return Err(format!("unknown state {other}")),
        };
        Ok(record)
    }
}

fn str_at<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{key} must be a string"))
}

fn nonempty(value: Option<&Value>, name: &str) -> Result<String, String> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{name} must be a non-empty string"))
}

fn parse_relationship(value: Option<&Value>, with_key: bool) -> Result<Relationship, String> {
    let obj = value
        .and_then(Value::as_object)
        .ok_or("relationship is required")?;
    let hub_origin = str_at(obj, "hubOrigin")?.to_string();
    normalize_hub_url(&hub_origin)?;
    let permissions: Vec<String> = obj
        .get("permissions")
        .and_then(Value::as_array)
        .ok_or("permissions must be an array")?
        .iter()
        .map(|p| {
            p.as_str()
                .map(str::to_owned)
                .ok_or("permission must be a string")
        })
        .collect::<Result<_, _>>()?;
    for p in &permissions {
        if permission(p).is_none() {
            return Err(format!("Invalid daemon permission: {p}"));
        }
    }
    Ok(Relationship {
        daemon_id: nonempty(obj.get("daemonId"), "daemonId")?,
        idempotency_key: if with_key {
            Some(nonempty(obj.get("idempotencyKey"), "idempotencyKey")?)
        } else {
            None
        },
        hub_origin,
        created_at: str_at(obj, "createdAt")?.to_string(),
        permissions: parse_permissions(&permissions)?,
    })
}

fn parse_transport(value: Option<&Value>) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    let obj = value.as_object().ok_or("transport must be an object")?;
    if obj.get("kind").and_then(Value::as_str) != Some("direct_websocket") {
        return Err("transport.kind must be direct_websocket".into());
    }
    let url = str_at(obj, "webSocketUrl")?;
    let parsed = parse_url(url).ok_or("Invalid URL")?;
    if (parsed.scheme != "ws" && parsed.scheme != "wss") || parsed.fragment {
        return Err("invalid transport URL".into());
    }
    Ok(Some(url.to_string()))
}

pub fn is_legacy(value: &Value) -> bool {
    value.get("version") == Some(&json!(1))
}

/// `migrateLegacyRecord`: v1 `relationship.scopes` become v2 `permissions`.
fn migrate_legacy(value: &Value) -> Option<Value> {
    if !is_legacy(value) {
        return None;
    }
    let relationship = value.get("relationship")?.as_object()?;
    let scopes: Vec<&str> = relationship
        .get("scopes")?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    // COMPAT(semanticHubPermissions): `permissionsForLegacyHubScopes`.
    let permissions: Vec<&str> = if scopes.contains(&"hub.execution.*") {
        vec!["hub.execute"]
    } else {
        Vec::new()
    };
    let mut migrated_relationship = Map::new();
    for (k, v) in relationship {
        if k != "scopes" {
            migrated_relationship.insert(k.clone(), v.clone());
        }
    }
    migrated_relationship.insert("permissions".into(), json!(permissions));
    let mut out = value.as_object()?.clone();
    out.insert("version".into(), json!(2));
    out.insert("relationship".into(), Value::Object(migrated_relationship));
    Some(Value::Object(out))
}

/// `writePrivateFileAtomicSync`: 0600, atomic.
pub fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    crate::store::atomic::write_file_atomic(path, text.as_bytes())?;
    ensure_private(path);
    Ok(())
}

pub fn ensure_private(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_hub_urls_like_node() {
        assert_eq!(
            normalize_hub_url("https://Hub.Example/").unwrap(),
            "https://hub.example"
        );
        assert_eq!(normalize_hub_url("http://h:80/a/").unwrap(), "http://h/a");
        assert_eq!(
            normalize_hub_url("http://127.0.0.1:4000").unwrap(),
            "http://127.0.0.1:4000"
        );
        assert_eq!(
            normalize_hub_url("ftp://h").unwrap_err(),
            "Hub URL must use HTTP or HTTPS"
        );
        assert_eq!(
            normalize_hub_url("https://u:p@h").unwrap_err(),
            "Hub URL cannot include credentials"
        );
        assert_eq!(
            normalize_hub_url("https://h/?a=1").unwrap_err(),
            "Hub URL cannot include a query or fragment"
        );
    }

    #[test]
    fn web_socket_must_match_hub_origin() {
        assert!(check_web_socket_url("https://hub.example", "wss://hub.example/ws").is_ok());
        assert!(check_web_socket_url("http://h:4000", "ws://h:4000/x").is_ok());
        assert_eq!(
            check_web_socket_url("https://hub.example", "ws://hub.example/ws").unwrap_err(),
            "Hub WebSocket URL must match the Hub origin"
        );
        assert!(check_web_socket_url("https://hub.example", "wss://evil.example/ws").is_err());
        assert!(check_web_socket_url("https://hub.example", "wss://hub.example/#x").is_err());
    }

    #[test]
    fn parses_permissions_uniquely_and_rejects_unknown() {
        assert_eq!(
            parse_permissions(&["hub.execute", "daemon.read", "hub.execute"]).unwrap(),
            vec!["hub.execute", "daemon.read"]
        );
        assert!(parse_permissions(&["nope"]).is_err());
        assert!(same_permissions(
            &["a".into(), "b".into()],
            &["b".into(), "a".into()]
        ));
    }

    fn active_json() -> Value {
        json!({
            "version": 2, "state": "active",
            "relationship": { "daemonId": "d1", "idempotencyKey": "k1",
                "hubOrigin": "https://hub.example", "createdAt": "2026-01-01T00:00:00.000Z",
                "permissions": ["hub.execute"] },
            "credential": { "secret": "s" },
            "transport": { "kind": "direct_websocket", "webSocketUrl": "wss://hub.example/ws" },
        })
    }

    #[test]
    fn round_trips_node_records_byte_for_byte() {
        let node = active_json();
        let record = Record::parse(&node).unwrap();
        assert_eq!(
            record.to_file_text(),
            serde_json::to_string_pretty(&node).unwrap() + "\n"
        );
        let revoked = json!({
            "version": 2, "state": "revoked",
            "relationship": { "daemonId": "d1", "hubOrigin": "https://hub.example",
                "createdAt": "2026-01-01T00:00:00.000Z", "permissions": [] },
            "transport": { "kind": "direct_websocket", "webSocketUrl": "wss://hub.example/ws" },
            "reason": "Hub revoked this relationship",
        });
        assert_eq!(Record::parse(&revoked).unwrap().to_json(), revoked);
    }

    #[test]
    fn migrates_legacy_scopes_and_rejects_mismatched_transport() {
        let mut legacy = active_json();
        legacy["version"] = json!(1);
        legacy["relationship"]
            .as_object_mut()
            .unwrap()
            .remove("permissions");
        legacy["relationship"]["scopes"] = json!(["hub.execution.*"]);
        let record = Record::parse(&legacy).unwrap();
        assert_eq!(record.relationship().permissions, vec!["hub.execute"]);
        assert_eq!(record.to_json(), active_json());

        let mut bad = active_json();
        bad["transport"]["webSocketUrl"] = json!("wss://elsewhere.example/ws");
        assert!(Record::parse(&bad).is_err());
        let mut unknown = active_json();
        unknown["relationship"]["permissions"] = json!(["root"]);
        assert!(Record::parse(&unknown).is_err());
    }
}
