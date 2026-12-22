//! The security posture (`security-posture.ts`) for a front with no worker: the
//! owner-only `security` in `server_info` and the owner part of `/api/setup/status`.

use std::path::Path;

use serde_json::{json, Value};

use crate::auth::AuthConfig;

/// `isExposedListenTarget`: a TCP listener on anything but loopback.
pub fn exposed(listen: &str) -> bool {
    let Some((host, port)) = listen.rsplit_once(':') else {
        return false;
    };
    if port.parse::<u16>().is_err() {
        return false;
    }
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host != "localhost" && !crate::netclass::is_loopback_ip(host)
}

/// `daemon.security.acknowledgedFindings` in config.json.
fn acknowledged(home: Option<&Path>) -> Vec<String> {
    home.map(crate::daemon_config::config_value)
        .and_then(|v| {
            v.pointer("/daemon/security/acknowledgedFindings")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

pub struct Brand {
    pub bind_loopback: bool,
    pub trust_lan: bool,
    pub claim_mode: bool,
}

pub const BRAND: Brand = Brand {
    bind_loopback: crate::branding::DEFAULT_BIND_LOOPBACK,
    trust_lan: crate::branding::DEFAULT_TRUST_LAN,
    claim_mode: crate::branding::DEFAULT_CLAIM_MODE,
};

/// `computeSecurityPosture` over the front's auth state.
pub fn posture(auth: &AuthConfig, listen: &str, home: Option<&Path>) -> Value {
    compute(auth, listen, &BRAND, &acknowledged(home))
}

fn compute(auth: &AuthConfig, listen: &str, brand: &Brand, acknowledged: &[String]) -> Value {
    let exposed = exposed(listen);
    let has_password = auth.password_hash.is_some();
    let claimed = crate::http_native::daemon_claimed(auth);
    let trust_lan = auth.trust_lan && !auth.claim_mode;
    let mut findings = Vec::new();
    let mut add = |id: &str, severity: &str, fix: &str| {
        findings.push(json!({ "id": id, "severity": severity, "fixAction": fix }));
    };
    if auth.claim_mode && !claimed {
        add(
            "unclaimed",
            if exposed { "critical" } else { "warning" },
            "claim",
        );
    }
    if exposed && !has_password && !auth.claim_mode {
        add("exposed_without_password", "critical", "set_password");
    }
    if trust_lan && !brand.trust_lan {
        add("trust_lan_diverges", "warning", "disable_trust_lan");
    }
    if exposed && brand.bind_loopback {
        add("bind_diverges", "warning", "bind_loopback");
    }
    if !auth.claim_mode && brand.claim_mode {
        add("claim_mode_diverges", "warning", "enable_claim_mode");
    }
    if acknowledged.is_empty() {
        return json!({ "findings": findings });
    }
    let (intended, active): (Vec<Value>, Vec<Value>) = findings
        .into_iter()
        .partition(|f| acknowledged.iter().any(|id| f["id"] == id.as_str()));
    if intended.is_empty() {
        json!({ "findings": active })
    } else {
        json!({ "findings": active, "acknowledged": intended })
    }
}

/// The owner part of `/api/setup/status` (`/internal/front/security`).
pub fn setup_status_extra(auth: &AuthConfig, listen: &str, home: Option<&Path>) -> Value {
    json!({
        "passwordEnabled": auth.password_hash.is_some(),
        "trustLan": auth.trust_lan && !auth.claim_mode,
        "posture": posture(auth, listen, home),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_follow_the_brand_and_acknowledgements() {
        let brand = Brand {
            bind_loopback: true,
            trust_lan: false,
            claim_mode: true,
        };
        let open = AuthConfig {
            trust_lan: true,
            ..AuthConfig::default()
        };
        let ids = |v: &Value, k: &str| -> Vec<String> {
            v[k].as_array()
                .map(|a| {
                    a.iter()
                        .map(|f| f["id"].as_str().unwrap().to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        let p = compute(&open, "0.0.0.0:1", &brand, &[]);
        assert_eq!(
            ids(&p, "findings"),
            [
                "exposed_without_password",
                "trust_lan_diverges",
                "bind_diverges",
                "claim_mode_diverges"
            ]
        );
        let p = compute(&open, "127.0.0.1:1", &brand, &["trust_lan_diverges".into()]);
        assert_eq!(ids(&p, "findings"), ["claim_mode_diverges"]);
        assert_eq!(ids(&p, "acknowledged"), ["trust_lan_diverges"]);
        let claim = AuthConfig {
            claim_mode: true,
            ..AuthConfig::default()
        };
        let p = compute(&claim, "[::1]:1", &brand, &[]);
        assert_eq!(
            p,
            json!({ "findings": [{ "id": "unclaimed", "severity": "warning", "fixAction": "claim" }] })
        );
    }

    #[test]
    fn a_damaged_config_is_not_written_over() {
        let home = std::env::temp_dir().join(format!("frogg-sec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        set_acknowledged(&home, "unclaimed", true).unwrap();
        assert_eq!(acknowledged(Some(&home)), ["unclaimed"]);
        let path = home.join("config.json");
        std::fs::write(&path, "{ \"daemon\": {}, }").unwrap();
        assert!(set_acknowledged(&home, "unclaimed", false).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ \"daemon\": {}, }"
        );
        std::fs::remove_dir_all(home).unwrap();
    }
}

/// `setSecurityFindingAcknowledged`: adds or removes the id in
/// `daemon.security.acknowledgedFindings` (sorted; removed when empty).
pub fn set_acknowledged(home: &Path, finding_id: &str, acknowledge: bool) -> Result<(), String> {
    let mut config = crate::daemon_config::config_for_write(home)?;
    let mut ids = acknowledged(Some(home));
    ids.retain(|id| id != finding_id);
    if acknowledge {
        ids.push(finding_id.to_string());
    }
    ids.sort();
    ids.dedup();
    let root = config
        .as_object_mut()
        .ok_or_else(|| "config.json is not an object".to_string())?;
    let daemon = root.entry("daemon").or_insert_with(|| json!({}));
    let security = daemon
        .as_object_mut()
        .ok_or_else(|| "config.json daemon is not an object".to_string())?
        .entry("security")
        .or_insert_with(|| json!({}));
    let security = security
        .as_object_mut()
        .ok_or_else(|| "config.json daemon.security is not an object".to_string())?;
    if ids.is_empty() {
        security.remove("acknowledgedFindings");
    } else {
        security.insert("acknowledgedFindings".into(), json!(ids));
    }
    crate::daemon_config::save_config(home, &config)
}
