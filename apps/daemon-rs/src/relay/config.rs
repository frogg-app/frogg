//! Relay settings the front resolves itself (`FROGG_RS_NATIVE_RELAY=1`), as `resolveRelayConfig`
//! in `packages/server/src/server/config.ts` does: launch flags (`--relay`, `--no-relay`,
//! `--relay-use-tls`), then `FROGG_RELAY_ENABLED` / `FROGG_RELAY_ENDPOINT` /
//! `FROGG_RELAY_USE_TLS`, then `daemon.relay.{enabled,endpoint,useTls}` in `config.json`.
//! Host settings persist relay changes to `config.json`, so re-resolving picks them up.
//! Also owns `daemon-keypair.json` (daemon-keypair.ts, v2).

use std::path::Path;

use serde_json::{json, Value};

use super::crypto::{self, KeyPair};
use super::transport::RelayConfig;

/// `parseBooleanEnv`.
fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// The inputs, so tests need not touch the process environment.
pub struct Inputs<'a> {
    pub args: &'a [String],
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub persisted: &'a Value,
}

/// The relay to run, or None when relay is off or has no endpoint.
pub fn resolve(inputs: &Inputs<'_>, server_id: &str) -> Option<RelayConfig> {
    let has = |flag: &str| inputs.args.iter().any(|a| a == flag);
    let cli_enabled = if has("--no-relay") {
        Some(false)
    } else if has("--relay") {
        Some(true)
    } else {
        None
    };
    let relay = inputs.persisted.pointer("/daemon/relay");
    let persisted_bool = |k: &str| relay.and_then(|r| r.get(k)).and_then(Value::as_bool);
    let enabled = cli_enabled
        .or_else(|| (inputs.env)("FROGG_RELAY_ENABLED").and_then(|v| parse_bool(&v)))
        .or_else(|| persisted_bool("enabled"))
        .unwrap_or(false);
    let endpoint = (inputs.env)("FROGG_RELAY_ENDPOINT")
        .or_else(|| {
            relay
                .and_then(|r| r.get("endpoint"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .trim()
        .to_string();
    let use_tls = if has("--relay-use-tls") {
        true
    } else {
        match (inputs.env)("FROGG_RELAY_USE_TLS") {
            Some(v) => parse_bool(&v).unwrap_or(false),
            None => persisted_bool("useTls").unwrap_or(true),
        }
    };
    (enabled && !endpoint.is_empty()).then(|| RelayConfig {
        endpoint,
        use_tls,
        server_id: server_id.to_string(),
    })
}

/// `buildRelayConnectorUrl` over `resolveRelayConfig`: the public MCP URL the Claude connector
/// is reachable at through the relay, or None when relay is off or has no public endpoint.
/// The public endpoint and TLS fall back to the relay's own, as Node resolves them.
pub fn connector_url(inputs: &Inputs<'_>, server_id: &str) -> Option<String> {
    let (public, public_tls) = public_relay(inputs)?;
    let scheme = if public_tls { "https" } else { "http" };
    let id: String = form_urlencoded::byte_serialize(server_id.as_bytes()).collect();
    Some(format!(
        "{scheme}://{public}/d/{}/mcp",
        id.replace('+', "%20")
    ))
}

/// The relay endpoint clients are told to use (`publicEndpoint`, `publicUseTls`, falling
/// back to the relay's own), or None when relay is off or has no endpoint. Pairing offers
/// carry it (`claim-offer.ts`, `pairing-offer.ts`).
pub fn public_relay(inputs: &Inputs<'_>) -> Option<(String, bool)> {
    let has = |flag: &str| inputs.args.iter().any(|a| a == flag);
    let relay = inputs.persisted.pointer("/daemon/relay");
    let persisted_str = |k: &str| {
        relay
            .and_then(|r| r.get(k))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let persisted_bool = |k: &str| relay.and_then(|r| r.get(k)).and_then(Value::as_bool);
    let enabled = if has("--no-relay") {
        false
    } else if has("--relay") {
        true
    } else {
        (inputs.env)("FROGG_RELAY_ENABLED")
            .and_then(|v| parse_bool(&v))
            .or_else(|| persisted_bool("enabled"))
            .unwrap_or(false)
    };
    let endpoint = (inputs.env)("FROGG_RELAY_ENDPOINT")
        .or_else(|| persisted_str("endpoint"))
        .unwrap_or_default()
        .trim()
        .to_string();
    let public = (inputs.env)("FROGG_RELAY_PUBLIC_ENDPOINT")
        .or_else(|| persisted_str("publicEndpoint"))
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or(endpoint);
    let tls = |env: &str, key: &str, fallback: bool| match (inputs.env)(env) {
        Some(v) => parse_bool(&v).unwrap_or(false),
        None => persisted_bool(key).unwrap_or(fallback),
    };
    let use_tls = has("--relay-use-tls") || tls("FROGG_RELAY_USE_TLS", "useTls", true);
    let public_tls = tls("FROGG_RELAY_PUBLIC_USE_TLS", "publicUseTls", use_tls);
    if !enabled || public.is_empty() {
        return None;
    }
    Some((public, public_tls))
}

/// [`public_relay`] against this process.
pub fn current_public_relay(home: &Path) -> Option<(String, bool)> {
    let args: Vec<String> = std::env::args().collect();
    let persisted = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    let env = |k: &str| std::env::var(k).ok();
    public_relay(&Inputs {
        args: &args,
        env: &env,
        persisted: &persisted,
    })
}

/// [`connector_url`] against this process.
pub fn current_connector_url(home: &Path, server_id: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    let persisted = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    let env = |k: &str| std::env::var(k).ok();
    connector_url(
        &Inputs {
            args: &args,
            env: &env,
            persisted: &persisted,
        },
        server_id,
    )
}

/// [`resolve`] against this process: its argv, environment and `$FROGG_HOME/config.json`.
pub fn current(home: &Path, server_id: &str) -> Option<RelayConfig> {
    let args: Vec<String> = std::env::args().collect();
    let persisted = std::fs::read_to_string(home.join("config.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    let env = |k: &str| std::env::var(k).ok();
    resolve(
        &Inputs {
            args: &args,
            env: &env,
            persisted: &persisted,
        },
        server_id,
    )
}

/// `loadOrCreateDaemonKeyPair`: the stored pair, or a new one written (never over an existing
/// file, so a pair Node wrote first wins).
pub fn load_or_create_key_pair(home: &Path) -> Option<KeyPair> {
    if let Some(pair) = super::transport::load_key_pair(home) {
        return Some(pair);
    }
    let path = home.join("daemon-keypair.json");
    if path.exists() {
        // Unreadable or another version: leave it to its owner.
        tracing::warn!("daemon keypair unreadable; relay sessions cannot open");
        return None;
    }
    let pair = crypto::generate_key_pair();
    let body = json!({
        "v": 2,
        "publicKeyB64": crypto::export_key(&pair.public_key),
        "secretKeyB64": crypto::export_key(&pair.secret_key),
    });
    let text = crate::store::atomic::to_json_pretty(&body) + "\n";
    let _ = std::fs::create_dir_all(home);
    // Write a private temp file, then hard-link it into place: the link is atomic and fails
    // if Node (or another front) created the keypair first, so nobody ever reads a partial
    // file or overwrites the other's key.
    let tmp = home.join(format!(
        ".daemon-keypair.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut file| {
        use std::io::Write;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    let linked = written.and_then(|()| std::fs::hard_link(&tmp, &path));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => {
            tracing::info!("Saved daemon keypair");
            Some(pair)
        }
        // Someone else created it meanwhile.
        Err(_) => super::transport::load_key_pair(home),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str], env: &[(&str, &str)], persisted: Value) -> Option<RelayConfig> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let lookup = move |k: &str| env.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        resolve(
            &Inputs {
                args: &args,
                env: &lookup,
                persisted: &persisted,
            },
            "srv",
        )
    }

    #[test]
    fn resolves_like_node() {
        // Off by default, and enabled without an endpoint stays inactive.
        assert_eq!(run(&[], &[], Value::Null), None);
        assert_eq!(
            run(
                &[],
                &[],
                json!({ "daemon": { "relay": { "enabled": true } } })
            ),
            None
        );
        let on = json!({ "daemon": { "relay": { "enabled": true, "endpoint": " r.test:443 " } } });
        let cfg = run(&[], &[], on.clone()).unwrap();
        assert_eq!((cfg.endpoint.as_str(), cfg.use_tls), ("r.test:443", true));
        // Env beats config.json; the CLI beats env.
        assert_eq!(
            run(&[], &[("FROGG_RELAY_ENABLED", "off")], on.clone()),
            None
        );
        assert!(run(&["--relay"], &[("FROGG_RELAY_ENABLED", "0")], on.clone()).is_some());
        assert_eq!(run(&["--no-relay"], &[], on.clone()), None);
        let cfg = run(
            &[],
            &[
                ("FROGG_RELAY_ENDPOINT", "e:1"),
                ("FROGG_RELAY_USE_TLS", "nope"),
            ],
            on.clone(),
        )
        .unwrap();
        assert_eq!((cfg.endpoint.as_str(), cfg.use_tls), ("e:1", false));
        let plain = json!({ "daemon": { "relay": { "enabled": true, "endpoint": "e:1", "useTls": false } } });
        assert!(!run(&[], &[], plain.clone()).unwrap().use_tls);
        assert!(run(&["--relay-use-tls"], &[], plain).unwrap().use_tls);
    }

    #[test]
    fn creates_a_keypair_node_can_read() {
        let home = std::env::temp_dir().join(format!("frogg-relay-kp-{}", uuid::Uuid::new_v4()));
        let pair = load_or_create_key_pair(&home).unwrap();
        let again = load_or_create_key_pair(&home).unwrap();
        assert_eq!(pair.public_key, again.public_key);
        let raw: Value = serde_json::from_str(
            &std::fs::read_to_string(home.join("daemon-keypair.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["v"], 2);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn connector_url_uses_the_public_endpoint() {
        let url = |env: &[(&str, &str)], persisted: Value| {
            let env: Vec<(String, String)> = env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let lookup = move |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            connector_url(
                &Inputs {
                    args: &[],
                    env: &lookup,
                    persisted: &persisted,
                },
                "srv_1",
            )
        };
        let on =
            json!({ "daemon": { "relay": { "enabled": true, "endpoint": "relay.frogg.app" } } });
        assert_eq!(
            url(&[], on.clone()).as_deref(),
            Some("https://relay.frogg.app/d/srv_1/mcp")
        );
        assert_eq!(
            url(
                &[
                    ("FROGG_RELAY_PUBLIC_ENDPOINT", "pub.example:8080"),
                    ("FROGG_RELAY_PUBLIC_USE_TLS", "false")
                ],
                on
            )
            .as_deref(),
            Some("http://pub.example:8080/d/srv_1/mcp")
        );
        assert_eq!(
            url(
                &[],
                json!({ "daemon": { "relay": { "enabled": false, "endpoint": "r" } } })
            ),
            None
        );
        assert_eq!(url(&[("FROGG_RELAY_ENABLED", "1")], Value::Null), None);
    }
}
