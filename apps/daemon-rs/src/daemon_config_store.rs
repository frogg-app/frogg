//! `get_daemon_config_request` / `set_daemon_config_request` answered by the front
//! when no Node worker runs (`daemon-config-store.ts`). The mutable config is
//! resolved from `$FROGG_HOME/config.json` the way `resolveConfigFromPersisted` +
//! `createInitialMutableDaemonConfig` do, and a patch is merged into the persisted
//! file the way `mergeMutablePatchIntoPersistedConfig` does. Readers in this
//! daemon re-read `config.json`, so a patch applies as soon as it is written.

use serde_json::{json, Map, Value};
use std::path::Path;

static BRAND_JSON: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../.generated/branding/brand.json"
));

fn brand() -> Value {
    serde_json::from_str(BRAND_JSON).unwrap_or(Value::Null)
}

/// `isRecord`.
fn is_record(v: &Value) -> bool {
    v.is_object()
}

fn env_bool(name: &str) -> Option<bool> {
    match std::env::var(name)
        .ok()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn env_positive(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
}

/// A `FROGG_*` variable under the brand's own prefix.
pub(crate) fn brand_env(key: &str) -> Option<String> {
    std::env::var(format!("{}_{key}", crate::branding::ENV_PREFIX)).ok()
}

fn load(home: &Path) -> Value {
    crate::daemon_config::config_value(home)
}

/// The mutable view of a persisted config (`createInitialMutableDaemonConfig`
/// over `resolveConfigFromPersisted`).
pub fn resolve(persisted: &Value) -> Value {
    let brand = brand();
    let d = persisted.get("daemon").cloned().unwrap_or(Value::Null);
    let at = |p: &str| d.pointer(p).cloned().filter(|v| !v.is_null());
    let bool_at = |p: &str| at(p).and_then(|v| v.as_bool());

    let relay_env_enabled = env_bool("FROGG_RELAY_ENABLED");
    let relay = json!({
        "enabled": relay_env_enabled.or(bool_at("/relay/enabled")).unwrap_or(false),
        "endpoint": std::env::var("FROGG_RELAY_ENDPOINT").ok()
            .or_else(|| at("/relay/endpoint").and_then(|v| v.as_str().map(str::to_owned)))
            .unwrap_or_default().trim(),
        "useTls": env_bool("FROGG_RELAY_USE_TLS").or(bool_at("/relay/useTls")).unwrap_or(true),
        "endpointMutable": std::env::var_os("FROGG_RELAY_ENDPOINT").is_none()
            && std::env::var_os("FROGG_RELAY_USE_TLS").is_none(),
    });
    let mut cors: Vec<String> = at("/cors/allowedOrigins")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    if let Ok(extra) = std::env::var("FROGG_CORS_ORIGINS") {
        cors.extend(extra.split(',').map(|s| s.trim().to_string()));
    }
    let mut seen = std::collections::HashSet::new();
    cors.retain(|s| !s.is_empty() && seen.insert(s.clone()));

    let git = json!({
        "maxProcessesPerSecond": env_positive("FROGG_GIT_MAX_PROCESSES_PER_SECOND")
            .or_else(|| at("/git/maxProcessesPerSecond").and_then(|v| v.as_u64()))
            .unwrap_or(2048),
        "maxProcessConcurrency": env_positive("FROGG_GIT_MAX_PROCESS_CONCURRENCY")
            .or_else(|| env_positive("FROGG_GIT_CONCURRENCY"))
            .or_else(|| at("/git/maxProcessConcurrency").and_then(|v| v.as_u64()))
            .unwrap_or(8),
    });
    let superseded = brand.get("legacyFrogg") == Some(&Value::Bool(true));
    let persisted_base = ["pairingBaseUrl", "baseUrl"].iter().find_map(|k| {
        persisted
            .pointer(&format!("/app/{k}"))
            .and_then(Value::as_str)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty() && !(superseded && s == "https://frogg.app/pair"))
    });
    let base_url = brand_env("PAIRING_BASE_URL")
        .or_else(|| std::env::var("FROGG_APP_BASE_URL").ok())
        .or(persisted_base)
        .unwrap_or_else(|| crate::branding::PAIRING_URL.to_string());

    let legacy_clean_cut = d.get("autoCleanCutOnColdCache") != Some(&Value::Bool(false));
    let mut clean_cut = json!({
        "auto": {
            "usageLimit": bool_at("/cleanCut/auto/usageLimit").unwrap_or(legacy_clean_cut),
            "daemonRestart": bool_at("/cleanCut/auto/daemonRestart").unwrap_or(legacy_clean_cut),
        },
    });
    if let Some(v) = at("/cleanCut/idleThresholdMinutes") {
        clean_cut["idleThresholdMinutes"] = v;
    }
    if let Some(v) = at("/cleanCut/summaryModel").filter(|v| v.is_object()) {
        clean_cut["summaryModel"] = v;
    }
    // Always there: it tells clients that this daemon cuts at a context limit.
    clean_cut["contextLimitTokens"] = at("/cleanCut/contextLimitTokens")
        .filter(Value::is_number)
        .unwrap_or_else(|| json!(crate::agents::DEFAULT_CONTEXT_LIMIT));
    clean_cut["providers"] = at("/cleanCut/providers").unwrap_or_else(|| json!({}));

    let mut alerts = json!({
        "enabled": true, "warnBytes": 20u64 * 1024 * 1024 * 1024,
        "criticalBytes": 50u64 * 1024 * 1024 * 1024, "notifyAt": "warn",
    });
    if let Some(Value::Object(stored)) = at("/storage/alerts") {
        for (k, v) in stored {
            alerts[k] = v;
        }
    }
    if let (Some(c), Some(w)) = (
        alerts["criticalBytes"].as_f64(),
        alerts["warnBytes"].as_f64(),
    ) {
        if w > c {
            alerts["criticalBytes"] = alerts["warnBytes"].clone();
        }
    }
    let auto_update = json!({
        "enabled": env_bool("FROGG_AUTO_UPDATE").or(bool_at("/autoUpdate/enabled")).unwrap_or(false),
        "channel": at("/autoUpdate/channel").unwrap_or_else(|| json!("stable")),
        "checkIntervalHours": at("/autoUpdate/checkIntervalHours").unwrap_or_else(|| json!(24)),
        "quietHours": at("/autoUpdate/quietHours").unwrap_or(Value::Null),
    });
    // `extractProviderOverrides`: entries that are objects.
    let providers: Map<String, Value> = persisted
        .pointer("/agents/providers")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.is_object())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut out = json!({
        "relay": relay,
        "mcp": {
            "enabled": bool_at("/mcp/enabled").unwrap_or(true),
            "injectIntoAgents": bool_at("/mcp/injectIntoAgents").unwrap_or(false),
        },
    });
    let o = out.as_object_mut().unwrap();
    // `mergeHostnames([daemon.hostnames, FROGG_HOSTNAMES ?? FROGG_ALLOWED_HOSTS])`.
    let env_hosts = std::env::var("FROGG_HOSTNAMES")
        .ok()
        .or_else(|| std::env::var("FROGG_ALLOWED_HOSTS").ok())
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty());
    let hostnames = if at("/hostnames") == Some(Value::Bool(true))
        || env_hosts
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("true"))
    {
        Value::Bool(true)
    } else {
        let mut list: Vec<String> = Vec::new();
        let persisted_hosts = at("/hostnames").and_then(|v| v.as_array().cloned());
        let env_list = env_hosts.map(|r| {
            r.split(',')
                .map(|s| Value::String(s.to_owned()))
                .collect::<Vec<_>>()
        });
        for v in persisted_hosts
            .into_iter()
            .flatten()
            .chain(env_list.into_iter().flatten())
        {
            if let Some(h) = v.as_str().map(str::trim).filter(|h| !h.is_empty()) {
                if !list.iter().any(|x| x == h) {
                    list.push(h.to_owned());
                }
            }
        }
        json!(list)
    };
    o.insert("hostnames".into(), hostnames);
    o.insert("cors".into(), json!({ "allowedOrigins": cors }));
    o.insert(
        "trustedProxies".into(),
        at("/trustedProxies").unwrap_or_else(|| json!(["loopback"])),
    );
    o.insert(
        "trustLan".into(),
        json!(brand_env("TRUST_LAN")
            .and_then(|_| env_bool(&format!("{}_TRUST_LAN", crate::branding::ENV_PREFIX)))
            .or(bool_at("/auth/trustLan"))
            .unwrap_or(crate::branding::DEFAULT_TRUST_LAN)),
    );
    o.insert(
        "claimMode".into(),
        json!(
            env_bool(&format!("{}_CLAIM_MODE", crate::branding::ENV_PREFIX))
                .or(bool_at("/auth/claimMode"))
                .or(brand.pointer("/daemon/claimMode").and_then(Value::as_bool))
                .unwrap_or(false)
        ),
    );
    o.insert("git".into(), git);
    o.insert("app".into(), json!({ "baseUrl": base_url }));
    if let Some(t) = persisted
        .pointer("/agents/catalogRefreshTimeoutMs")
        .filter(|v| !v.is_null())
    {
        o.insert("catalogRefreshTimeoutMs".into(), t.clone());
    }
    o.insert(
        "browserTools".into(),
        json!({ "enabled": bool_at("/browserTools/enabled").unwrap_or(false) }),
    );
    o.insert("providers".into(), Value::Object(providers));
    o.insert(
        "metadataGeneration".into(),
        json!({ "providers": persisted.pointer("/agents/metadataGeneration/providers")
            .cloned().filter(Value::is_array).unwrap_or_else(|| json!([])) }),
    );
    o.insert(
        "autoArchiveAfterMerge".into(),
        json!(bool_at("/autoArchiveAfterMerge").unwrap_or(false)),
    );
    o.insert(
        "autoArchiveIdleAgentsAfterDays".into(),
        at("/autoArchiveIdleAgentsAfterDays").unwrap_or_else(|| json!(0)),
    );
    o.insert(
        "autoResumeOnUsageLimit".into(),
        json!(d.get("autoResumeOnUsageLimit") != Some(&Value::Bool(false))),
    );
    o.insert(
        "archiveCleanup".into(),
        json!(d.get("archiveCleanup") != Some(&Value::Bool(false))),
    );
    o.insert(
        "usageStats".into(),
        json!(d.get("usageStats") == Some(&Value::Bool(true))),
    );
    o.insert("cleanCut".into(), clean_cut);
    o.insert(
        "companionModel".into(),
        persisted
            .pointer("/features/companion/model")
            .cloned()
            .unwrap_or(Value::Null),
    );
    o.insert(
        "hostSettings".into(),
        json!({ "hiddenSections": at("/hostSettings/hiddenSections")
            .or_else(|| brand.pointer("/hostSettings/hiddenSections").cloned())
            .unwrap_or_else(|| json!([])) }),
    );
    o.insert("storage".into(), json!({ "alerts": alerts }));
    o.insert(
        "resources".into(),
        crate::resources::resolve(at("/resources").as_ref()),
    );
    o.insert("autoUpdate".into(), auto_update);
    o.insert(
        "enableTerminalAgentHooks".into(),
        json!(bool_at("/enableTerminalAgentHooks").unwrap_or(false)),
    );
    o.insert(
        "appendSystemPrompt".into(),
        at("/appendSystemPrompt").unwrap_or_else(|| json!("")),
    );
    if let Some(p) = at("/terminalProfiles") {
        o.insert("terminalProfiles".into(), p);
    }
    out
}

/// `daemonConfigStore.get()`.
pub fn get(home: &Path) -> Value {
    resolve(&load(home))
}

/// `mergeCleanCutPatch`: `null` clears a value; an emptied provider is dropped.
fn merge_clean_cut(current: Option<&Value>, patch: &Value) -> Value {
    let mut next = current
        .cloned()
        .filter(is_record)
        .unwrap_or_else(|| json!({}));
    let apply = |target: &mut Value, patch: &Value| {
        for key in [
            "idleThresholdMinutes",
            "summaryModel",
            "contextLimit",
            "contextLimitTokens",
        ] {
            match patch.get(key) {
                Some(Value::Null) => {
                    target.as_object_mut().map(|o| o.remove(key));
                }
                Some(v) => target[key] = v.clone(),
                None => {}
            }
        }
    };
    if let Some(auto) = patch.get("auto").filter(|a| a.is_object()) {
        let mut merged = next
            .get("auto")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        for key in ["usageLimit", "daemonRestart"] {
            if let Some(v) = auto.get(key) {
                merged[key] = v.clone();
            }
        }
        next["auto"] = merged;
    }
    apply(&mut next, patch);
    if let Some(Value::Object(providers_patch)) = patch.get("providers") {
        let mut providers = next
            .get("providers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (id, p) in providers_patch {
            if p.is_null() {
                providers.remove(id);
                continue;
            }
            let mut entry = providers
                .get(id)
                .cloned()
                .filter(is_record)
                .unwrap_or_else(|| json!({}));
            apply(&mut entry, p);
            if entry.as_object().is_some_and(|o| !o.is_empty()) {
                providers.insert(id.clone(), entry);
            } else {
                providers.remove(id);
            }
        }
        next["providers"] = Value::Object(providers);
    }
    next
}

/// `mergeMutablePatchIntoPersistedConfig` over `pickSupportedPatchFields`.
pub fn merge_patch(persisted: &Value, patch: &Value) -> Value {
    let mut next = persisted.clone();
    if !next.is_object() {
        next = json!({});
    }
    let has = |k: &str| {
        patch.get(k).is_some_and(|v| !v.is_null())
            || patch.get(k) == Some(&Value::Null) && k == "companionModel"
    };
    let remove: Vec<String> = patch
        .get("removeProviders")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    // daemon
    let mut daemon = next
        .get("daemon")
        .cloned()
        .filter(is_record)
        .unwrap_or_else(|| json!({}));
    if let Some(relay) = patch.get("relay").filter(|r| r.is_object()) {
        let mut updates = Map::new();
        let env_enabled = std::env::var_os("FROGG_RELAY_ENABLED").is_some();
        let env_endpoint = std::env::var_os("FROGG_RELAY_ENDPOINT").is_some()
            || std::env::var_os("FROGG_RELAY_USE_TLS").is_some();
        if let Some(v) = relay.get("enabled").filter(|_| !env_enabled) {
            updates.insert("enabled".into(), v.clone());
        }
        if !env_endpoint {
            if let Some(v) = relay.get("endpoint").and_then(Value::as_str) {
                updates.insert("endpoint".into(), json!(v.trim()));
            }
            if let Some(v) = relay.get("useTls") {
                updates.insert("useTls".into(), v.clone());
            }
        }
        if !updates.is_empty() {
            let mut r = daemon
                .get("relay")
                .cloned()
                .filter(is_record)
                .unwrap_or_else(|| json!({}));
            for (k, v) in updates {
                r[k] = v;
            }
            daemon["relay"] = r;
        }
    }
    if let Some(v) = patch.pointer("/mcp/injectIntoAgents") {
        let mut m = daemon
            .get("mcp")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        m["injectIntoAgents"] = v.clone();
        daemon["mcp"] = m;
    }
    if let Some(v) = patch.pointer("/browserTools/enabled") {
        let mut b = daemon
            .get("browserTools")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        b["enabled"] = v.clone();
        daemon["browserTools"] = b;
    }
    if let Some(v) = patch.pointer("/hostSettings/hiddenSections") {
        daemon["hostSettings"] = json!({ "hiddenSections": v });
    }
    if let Some(Value::Object(a)) = patch.pointer("/storage/alerts") {
        let mut alerts = daemon
            .pointer("/storage/alerts")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        for (k, v) in a {
            alerts[k] = v.clone();
        }
        daemon["storage"] = json!({ "alerts": alerts });
    }
    if let Some(Value::Object(changed)) = patch.get("resources") {
        let mut resources = daemon
            .get("resources")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        for key in ["buildJobs", "lowerAgentPriority", "maxConcurrentSetups"] {
            if let Some(v) = changed.get(key) {
                resources[key] = v.clone();
            }
        }
        daemon["resources"] = resources;
    }
    for key in [
        "autoArchiveAfterMerge",
        "autoArchiveIdleAgentsAfterDays",
        "autoResumeOnUsageLimit",
        "archiveCleanup",
        "usageStats",
    ] {
        if let Some(v) = patch.get(key).filter(|v| !v.is_null()) {
            daemon[key] = v.clone();
        }
    }
    if let Some(cc) = patch.get("cleanCut").filter(|v| v.is_object()) {
        let merged = merge_clean_cut(daemon.get("cleanCut"), cc);
        let both = merged.pointer("/auto/usageLimit").is_some()
            && merged.pointer("/auto/daemonRestart").is_some();
        daemon["cleanCut"] = merged;
        if both {
            daemon
                .as_object_mut()
                .map(|o| o.remove("autoCleanCutOnColdCache"));
        }
    }
    if let Some(Value::Object(au)) = patch.get("autoUpdate") {
        let mut a = daemon
            .get("autoUpdate")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        for (k, v) in au {
            a[k] = v.clone();
        }
        daemon["autoUpdate"] = a;
    }
    for key in [
        "enableTerminalAgentHooks",
        "appendSystemPrompt",
        "terminalProfiles",
    ] {
        if let Some(v) = patch.get(key).filter(|v| !v.is_null()) {
            daemon[key] = v.clone();
        }
    }
    // trustLan / claimMode are access settings: Node ignores them here and only
    // applies them through auth.settings.update (`patchAccess`).
    let o = next.as_object_mut().unwrap();
    if daemon.as_object().is_some_and(|d| !d.is_empty()) {
        o.insert("daemon".into(), daemon);
    } else {
        o.remove("daemon");
    }

    // agents (`mergeMutableAgentPatch`)
    let providers_patch = patch.get("providers").filter(|v| v.is_object());
    let metadata_patch = patch
        .pointer("/metadataGeneration/providers")
        .filter(|v| v.is_array());
    if providers_patch.is_some() || metadata_patch.is_some() || !remove.is_empty() {
        let mut agents = o
            .get("agents")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        let mut overrides = agents.get("providers").and_then(Value::as_object).cloned();
        if let Some(ov) = overrides.as_mut() {
            for r in &remove {
                ov.remove(r);
            }
        }
        let patch_map = providers_patch.and_then(Value::as_object);
        if overrides.is_some() || patch_map.is_some_and(|m| !m.is_empty()) {
            let mut ov = overrides.unwrap_or_default();
            for (id, cfg) in patch_map.into_iter().flatten() {
                let mut entry = ov
                    .get(id)
                    .cloned()
                    .filter(is_record)
                    .unwrap_or_else(|| json!({}));
                if let Value::Object(fields) = cfg {
                    for (k, v) in fields {
                        entry[k] = v.clone();
                    }
                }
                ov.insert(id.clone(), entry);
            }
            if ov.is_empty() {
                agents.as_object_mut().map(|a| a.remove("providers"));
            } else {
                agents["providers"] = Value::Object(ov);
            }
        } else {
            agents.as_object_mut().map(|a| a.remove("providers"));
        }
        if let Some(list) = metadata_patch {
            agents["metadataGeneration"] = json!({ "providers": list });
        } else if !remove.is_empty() {
            if let Some(list) = agents
                .pointer("/metadataGeneration/providers")
                .and_then(Value::as_array)
                .cloned()
            {
                let kept: Vec<Value> = list
                    .into_iter()
                    .filter(|e| {
                        !e.get("provider")
                            .and_then(Value::as_str)
                            .is_some_and(|p| remove.iter().any(|r| r == p))
                    })
                    .collect();
                agents["metadataGeneration"] = json!({ "providers": kept });
            }
        }
        if agents.as_object().is_some_and(|a| !a.is_empty()) {
            o.insert("agents".into(), agents);
        } else {
            o.remove("agents");
        }
    }

    if has("companionModel") {
        let mut features = o
            .get("features")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        let mut companion = features
            .get("companion")
            .cloned()
            .filter(is_record)
            .unwrap_or_else(|| json!({}));
        match patch.get("companionModel") {
            Some(Value::String(m)) => companion["model"] = json!(m),
            _ => {
                companion.as_object_mut().map(|c| c.remove("model"));
            }
        }
        features["companion"] = companion;
        o.insert("features".into(), features);
    }
    next
}

/// `daemonConfigStore.patch()`: Err when a value does not fit, which refuses all of it, and when
/// a launch override owns the relay.
pub fn patch(home: &Path, patch: &Value) -> Result<Value, String> {
    crate::config_patch_check::check(patch)?;
    if patch.pointer("/relay/enabled").is_some()
        && std::env::var_os("FROGG_RELAY_ENABLED").is_some()
    {
        return Err("Relay is controlled by a daemon launch override. Remove FROGG_RELAY_ENABLED or the relay CLI flag before changing it here.".into());
    }
    if (patch.pointer("/relay/endpoint").is_some() || patch.pointer("/relay/useTls").is_some())
        && (std::env::var_os("FROGG_RELAY_ENDPOINT").is_some()
            || std::env::var_os("FROGG_RELAY_USE_TLS").is_some())
    {
        return Err("Relay endpoint is controlled by a daemon launch override. Remove FROGG_RELAY_ENDPOINT, FROGG_RELAY_USE_TLS, or the relay TLS CLI flag before changing it here.".into());
    }
    let persisted = crate::daemon_config::config_for_write(home)?;
    remember_startup(home, &persisted);
    let next = merge_patch(&persisted, patch);
    let (before, after) = (resolve(&persisted), resolve(&next));
    if after != before || next != persisted {
        crate::daemon_config::save_config(home, &next)?;
    }
    // `daemonConfigStore.onChange` -> `broadcastDaemonConfigChanged`.
    if after != before {
        let _ = changes().send(after.clone());
    }
    last_known()
        .lock()
        .unwrap()
        .insert(home.to_path_buf(), next);
    Ok(after)
}

/// Persisted paths `daemon.config.reload` applies live, with their mutable path
/// (`RELOADABLE_PATHS` / `PERSISTED_TO_MUTABLE_PATH`).
const RELOADABLE: &[(&str, &str)] = &[
    ("daemon.relay.enabled", "relay.enabled"),
    ("daemon.relay.endpoint", "relay.endpoint"),
    ("daemon.relay.useTls", "relay.useTls"),
    ("daemon.mcp.enabled", "mcp.enabled"),
    ("daemon.mcp.injectIntoAgents", "mcp.injectIntoAgents"),
    ("daemon.browserTools.enabled", "browserTools.enabled"),
    ("daemon.hostnames", "hostnames"),
    ("daemon.cors.allowedOrigins", "cors.allowedOrigins"),
    ("daemon.trustedProxies", "trustedProxies"),
    ("daemon.auth.trustLan", "trustLan"),
    ("daemon.auth.claimMode", "claimMode"),
    (
        "daemon.git.maxProcessesPerSecond",
        "git.maxProcessesPerSecond",
    ),
    (
        "daemon.git.maxProcessConcurrency",
        "git.maxProcessConcurrency",
    ),
    ("daemon.autoArchiveAfterMerge", "autoArchiveAfterMerge"),
    (
        "daemon.autoArchiveIdleAgentsAfterDays",
        "autoArchiveIdleAgentsAfterDays",
    ),
    ("daemon.autoResumeOnUsageLimit", "autoResumeOnUsageLimit"),
    ("daemon.archiveCleanup", "archiveCleanup"),
    ("daemon.usageStats", "usageStats"),
    ("daemon.autoCleanCutOnColdCache", "cleanCut"),
    ("daemon.cleanCut", "cleanCut"),
    ("features.companion.model", "companionModel"),
    (
        "daemon.hostSettings.hiddenSections",
        "hostSettings.hiddenSections",
    ),
    ("daemon.storage.alerts", "storage.alerts"),
    ("daemon.resources", "resources"),
    ("daemon.autoUpdate", "autoUpdate"),
    (
        "daemon.enableTerminalAgentHooks",
        "enableTerminalAgentHooks",
    ),
    ("daemon.appendSystemPrompt", "appendSystemPrompt"),
    ("daemon.terminalProfiles", "terminalProfiles"),
    ("app.baseUrl", "app.baseUrl"),
    ("app.pairingBaseUrl", "app.pairingBaseUrl"),
    ("agents.providers", "providers"),
    ("agents.catalogRefreshTimeoutMs", "catalogRefreshTimeoutMs"),
    ("agents.metadataGeneration", "metadataGeneration"),
];

type HomeMap = std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, Value>>;

/// config.json as the daemon started with it, per home (`startupPersisted`).
fn startup() -> &'static HomeMap {
    static S: std::sync::OnceLock<HomeMap> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

/// config.json as last applied by a patch or reload, per home (`lastKnownPersisted`).
fn last_known() -> &'static HomeMap {
    static L: std::sync::OnceLock<HomeMap> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}

fn remember_startup(home: &Path, persisted: &Value) -> Value {
    startup()
        .lock()
        .unwrap()
        .entry(home.to_path_buf())
        .or_insert_with(|| persisted.clone())
        .clone()
}

/// Snapshot config.json at boot so a later reload can tell what needs a restart.
pub fn snapshot_startup(home: &Path) {
    remember_startup(home, &load(home));
}

fn at_path<'a>(v: &'a Value, dotted: &str) -> Option<&'a Value> {
    dotted.split('.').try_fold(v, |v, k| v.get(k))
}

fn belongs(path: &str, owner: &str) -> bool {
    path == owner || path.strip_prefix(owner).is_some_and(|r| r.starts_with('.'))
}

fn leaf_paths(v: &serde_json::Map<String, Value>, prefix: &str, out: &mut Vec<String>) {
    for (k, val) in v {
        let p = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        match val.as_object() {
            Some(o) => leaf_paths(o, &p, out),
            None => out.push(p),
        }
    }
}

/// `diffPaths`: leaf paths that differ between two persisted configs.
fn diff_paths(prev: Option<&Value>, next: Option<&Value>, prefix: &str, out: &mut Vec<String>) {
    if prev == next {
        return;
    }
    match (
        prev.and_then(Value::as_object),
        next.and_then(Value::as_object),
    ) {
        (Some(a), Some(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for k in keys {
                let p = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                diff_paths(a.get(k), b.get(k), &p, out);
            }
        }
        (Some(o), None) | (None, Some(o)) => leaf_paths(o, prefix, out),
        (None, None) if !prefix.is_empty() => out.push(prefix.to_string()),
        _ => {}
    }
}

fn compact(paths: &[String], owners: &[&str]) -> Vec<String> {
    let mut set: Vec<String> = paths
        .iter()
        .map(|p| {
            owners
                .iter()
                .find(|o| belongs(p, o))
                .map_or_else(|| p.clone(), |o| o.to_string())
        })
        .collect();
    set.sort();
    set.dedup();
    set
}

/// Persisted paths a launch env override owns (`overrideControlledPaths` of the reload source).
fn override_owners() -> Vec<&'static str> {
    let mut owners = Vec::new();
    if std::env::var_os("FROGG_RELAY_ENABLED").is_some() {
        owners.push("daemon.relay.enabled");
    }
    if std::env::var_os("FROGG_RELAY_ENDPOINT").is_some()
        || std::env::var_os("FROGG_RELAY_USE_TLS").is_some()
    {
        owners.extend(["daemon.relay.endpoint", "daemon.relay.useTls"]);
    }
    owners
}

/// `daemonConfigStore.reload()`: re-read config.json, broadcast what changed and say which
/// persisted paths were applied, need a restart, or are held by a launch override. Err when
/// the file is damaged: nothing is applied then.
pub fn reload(home: &Path) -> Result<Value, String> {
    let persisted = crate::daemon_config::config_for_write(home)?;
    let start = remember_startup(home, &persisted);
    let previous_persisted = last_known()
        .lock()
        .unwrap()
        .get(home)
        .cloned()
        .unwrap_or_else(|| start.clone());
    let owners = override_owners();
    let mut desired = resolve(&persisted);
    let current = resolve(&previous_persisted);
    // Override-held values keep what the daemon runs with.
    for owner in &owners {
        if let Some((_, m)) = RELOADABLE.iter().find(|(p, _)| p == owner) {
            if let (Some(v), Some(slot)) =
                (at_path(&current, m).cloned(), pointer_mut(&mut desired, m))
            {
                *slot = v;
            }
        }
    }
    let mut changed = Vec::new();
    diff_paths(
        Some(&previous_persisted),
        Some(&persisted),
        "",
        &mut changed,
    );
    let overridden: Vec<String> = changed
        .into_iter()
        .filter(|p| owners.iter().any(|o| belongs(p, o)))
        .collect();
    let mut applied: Vec<String> = RELOADABLE
        .iter()
        .filter(|(p, m)| {
            !owners.iter().any(|o| belongs(p, o)) && at_path(&current, m) != at_path(&desired, m)
        })
        .map(|(p, _)| p.to_string())
        .collect();
    applied.sort();
    let mut since_start = Vec::new();
    diff_paths(Some(&start), Some(&persisted), "", &mut since_start);
    let restart: Vec<String> = since_start
        .into_iter()
        .filter(|p| {
            p != "$schema"
                && p != "version"
                && !RELOADABLE.iter().any(|(o, _)| belongs(p, o))
                && !owners.iter().any(|o| belongs(p, o))
        })
        .collect();
    if desired != current {
        let _ = changes().send(desired);
    }
    last_known()
        .lock()
        .unwrap()
        .insert(home.to_path_buf(), persisted);
    Ok(json!({
        "appliedPaths": applied,
        "restartRequiredPaths": compact(&restart, &[]),
        "overrideControlledPaths": compact(&overridden, &owners),
    }))
}

fn pointer_mut<'a>(v: &'a mut Value, dotted: &str) -> Option<&'a mut Value> {
    dotted.split('.').try_fold(v, |v, k| v.get_mut(k))
}

/// Mutable configs a native patch changed, for every connection
/// (`daemon_config_changed`).
pub fn changes() -> &'static tokio::sync::broadcast::Sender<Value> {
    static TX: std::sync::OnceLock<tokio::sync::broadcast::Sender<Value>> =
        std::sync::OnceLock::new();
    TX.get_or_init(|| tokio::sync::broadcast::channel(16).0)
}

/// The session status frame a change is broadcast as.
pub fn changed_frame(config: &Value) -> Value {
    json!({ "type": "session", "message": { "type": "status",
        "payload": { "status": "daemon_config_changed", "config": config } } })
}

/// The session reply for a claimed request, or None when it is not one.
pub fn handle(home: &Path, message: &Value) -> Option<Value> {
    let request_id = message.get("requestId")?.as_str()?;
    match message.get("type").and_then(Value::as_str)? {
        "get_daemon_config_request" => Some(json!({
            "type": "get_daemon_config_response",
            "payload": { "requestId": request_id, "config": get(home) },
        })),
        "set_daemon_config_request" => {
            let config = message.get("config").cloned().unwrap_or(json!({}));
            Some(match patch(home, &config) {
                Ok(config) => json!({
                    "type": "set_daemon_config_response",
                    "payload": { "requestId": request_id, "config": config },
                }),
                Err(error) => json!({
                    "type": "rpc_error",
                    "payload": { "requestId": request_id, "requestType": "set_daemon_config_request",
                                 "error": error, "code": "daemon_config_failed" },
                }),
            })
        }
        "daemon.config.reload.request" => Some(match reload(home) {
            Ok(mut payload) => {
                payload["requestId"] = json!(request_id);
                json!({ "type": "daemon.config.reload.response", "payload": payload })
            }
            Err(error) => json!({
                "type": "rpc_error",
                "payload": { "requestId": request_id, "requestType": "daemon.config.reload.request",
                             "error": error, "code": "daemon_config_reload_failed" },
            }),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("frogg-dcs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn defaults_and_patch_round_trip() {
        let h = home();
        let initial = get(&h);
        assert_eq!(initial["metadataGeneration"], json!({ "providers": [] }));
        assert_eq!(initial["mcp"]["enabled"], true);
        assert_eq!(initial["autoResumeOnUsageLimit"], true);
        assert_eq!(
            initial["cleanCut"]["auto"],
            json!({ "usageLimit": true, "daemonRestart": true })
        );
        let next = patch(
            &h,
            &json!({ "metadataGeneration": { "providers": [{ "provider": "mock", "model": "m" }] },
                     "autoArchiveAfterMerge": true, "companionModel": "c",
                     "cleanCut": { "auto": { "usageLimit": false } } }),
        )
        .unwrap();
        assert_eq!(
            next["metadataGeneration"]["providers"][0]["provider"],
            "mock"
        );
        assert_eq!(next["autoArchiveAfterMerge"], true);
        assert_eq!(next["companionModel"], "c");
        assert_eq!(next["cleanCut"]["auto"]["usageLimit"], false);
        assert_eq!(next["cleanCut"]["contextLimitTokens"], 400_000);
        let limits = |limit: Value, tokens: Value| {
            let own = json!({ "contextLimit": limit, "contextLimitTokens": tokens });
            let clean_cut = json!({ "contextLimitTokens": tokens, "providers": { "pi": own } });
            patch(&h, &json!({ "cleanCut": clean_cut })).unwrap()["cleanCut"].take()
        };
        let set = limits(json!(false), json!(90_000));
        assert_eq!(set["contextLimitTokens"], 90_000);
        let own = json!({ "contextLimit": false, "contextLimitTokens": 90_000 });
        assert_eq!(set["providers"]["pi"], own);
        let cleared = limits(Value::Null, Value::Null);
        assert_eq!(cleared["contextLimitTokens"], 400_000);
        assert_eq!(cleared["providers"], json!({}));
        let stored = load(&h);
        assert_eq!(
            stored["agents"]["metadataGeneration"]["providers"][0]["model"],
            "m"
        );
        assert_eq!(stored["features"]["companion"]["model"], "c");
        assert_eq!(stored["daemon"]["autoArchiveAfterMerge"], true);
        // null clears the companion model; removeProviders drops metadata entries.
        let cleared = patch(
            &h,
            &json!({ "companionModel": null, "removeProviders": ["mock"] }),
        )
        .unwrap();
        assert_eq!(cleared["companionModel"], Value::Null);
        assert_eq!(cleared["metadataGeneration"]["providers"], json!([]));
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn one_resource_setting_changes_without_the_others() {
        let h = home();
        let auto = json!({ "buildJobs": "auto", "lowerAgentPriority": true,
            "maxConcurrentSetups": "auto" });
        assert_eq!(get(&h)["resources"], auto);
        patch(&h, &json!({ "resources": { "buildJobs": 4 } })).unwrap();
        let next = patch(&h, &json!({ "resources": { "lowerAgentPriority": false } })).unwrap();
        assert_eq!(
            next["resources"],
            json!({ "buildJobs": 4, "lowerAgentPriority": false, "maxConcurrentSetups": "auto" })
        );
        assert_eq!(
            load(&h)["daemon"]["resources"],
            json!({ "buildJobs": 4, "lowerAgentPriority": false })
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_change_with_a_value_out_of_range_writes_nothing() {
        let h = home();
        // Already in the file: no reason to refuse another change.
        let old = r#"{ "daemon": { "autoArchiveIdleAgentsAfterDays": -4 } }"#;
        std::fs::write(h.join("config.json"), old).unwrap();
        let bad = json!({ "usageStats": true, "autoUpdate": { "channel": "nightly" } });
        assert_eq!(
            patch(&h, &bad).unwrap_err(),
            "Invalid value for autoUpdate.channel"
        );
        assert_eq!(std::fs::read_to_string(h.join("config.json")).unwrap(), old);
        assert_eq!(
            patch(&h, &json!({ "usageStats": true })).unwrap()["usageStats"],
            true
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn a_damaged_config_refuses_patch_and_reload() {
        let h = home();
        patch(&h, &json!({ "usageStats": true })).unwrap();
        let path = h.join("config.json");
        let broken = r#"{ "daemon": { "usageStats": false }, "providers": {}, }"#;
        std::fs::write(&path, broken).unwrap();
        for message in [
            json!({ "type": "set_daemon_config_request", "requestId": "r",
                "config": { "autoArchiveAfterMerge": true } }),
            json!({ "type": "daemon.config.reload.request", "requestId": "r" }),
        ] {
            let reply = handle(&h, &message).unwrap();
            assert_eq!(reply["type"], "rpc_error");
            assert_eq!(reply["payload"]["requestType"], message["type"]);
            let error = reply["payload"]["error"].as_str().unwrap();
            assert!(error.contains("Invalid JSON"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        // The daemon goes on with what it last read, and takes the file once it is repaired.
        assert_eq!(get(&h)["usageStats"], true);
        std::fs::write(&path, r#"{ "daemon": { "usageStats": false } }"#).unwrap();
        assert_eq!(
            reload(&h).unwrap()["appliedPaths"],
            json!(["daemon.usageStats"])
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn handles_get_and_set_requests() {
        let h = home();
        let reply = handle(
            &h,
            &json!({ "type": "set_daemon_config_request", "requestId": "r",
                                         "config": { "usageStats": true } }),
        )
        .unwrap();
        assert_eq!(reply["type"], "set_daemon_config_response");
        assert_eq!(reply["payload"]["config"]["usageStats"], true);
        let got = handle(
            &h,
            &json!({ "type": "get_daemon_config_request", "requestId": "g" }),
        )
        .unwrap();
        assert_eq!(got["payload"]["config"]["usageStats"], true);
        assert!(handle(&h, &json!({ "type": "other", "requestId": "x" })).is_none());
        let _ = std::fs::remove_dir_all(&h);
    }

    /// Shared with packages/server/src/server/daemon-config-parity.test.ts: Node
    /// generates the expected values, so both resolvers must agree value by value.
    #[test]
    fn matches_node_fixture() {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/daemon-config/cases.json"))
                .unwrap();
        let mut failures = Vec::new();
        // Node has no `resources` and no context limit.
        let resolve = |persisted: &Value| {
            let mut config = resolve(persisted);
            config.as_object_mut().unwrap().shift_remove("resources");
            let clean_cut = config["cleanCut"].as_object_mut().unwrap();
            clean_cut.shift_remove("contextLimitTokens");
            config
        };
        for case in fixture["resolve"].as_array().unwrap() {
            let got = resolve(&case["persisted"]);
            if got != case["expected"] {
                failures.push(format!(
                    "resolve {}:\n got {got}\n want {}",
                    case["name"], case["expected"]
                ));
            }
        }
        for case in fixture["patch"].as_array().unwrap() {
            let persisted = merge_patch(&case["persisted"], &case["patch"]);
            let got = json!({ "config": resolve(&persisted), "persisted": persisted });
            if got != case["expected"] {
                failures.push(format!(
                    "patch {}:\n got {got}\n want {}",
                    case["name"], case["expected"]
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[tokio::test]
    async fn patch_broadcasts_changes() {
        let h = home();
        let mut rx = changes().subscribe();
        patch(&h, &json!({ "companionModel": "broadcast-probe" })).unwrap();
        // Other tests may patch concurrently; wait for this one's change.
        let sent = loop {
            let v = rx.recv().await.unwrap();
            if v["companionModel"] == "broadcast-probe" {
                break v;
            }
        };
        assert_eq!(
            changed_frame(&sent)["message"]["payload"]["status"],
            "daemon_config_changed"
        );
        let _ = std::fs::remove_dir_all(&h);
    }

    #[test]
    fn reload_reports_applied_and_restart_paths() {
        let h = home();
        snapshot_startup(&h);
        std::fs::write(
            h.join("config.json"),
            r#"{"daemon":{"autoArchiveAfterMerge":true,"listen":"127.0.0.1:1"},"version":2}"#,
        )
        .unwrap();
        let mut rx = changes().subscribe();
        let r = handle(
            &h,
            &json!({ "type": "daemon.config.reload.request", "requestId": "r" }),
        )
        .unwrap();
        assert_eq!(r["type"], "daemon.config.reload.response");
        assert_eq!(r["payload"]["requestId"], "r");
        assert_eq!(
            r["payload"]["appliedPaths"],
            json!(["daemon.autoArchiveAfterMerge"])
        );
        assert_eq!(
            r["payload"]["restartRequiredPaths"],
            json!(["daemon.listen"])
        );
        assert_eq!(r["payload"]["overrideControlledPaths"], json!([]));
        assert!(rx.try_recv().is_ok());
        // Nothing new: nothing applied, the restart is still pending.
        let r = handle(
            &h,
            &json!({ "type": "daemon.config.reload.request", "requestId": "s" }),
        )
        .unwrap();
        assert_eq!(r["payload"]["appliedPaths"], json!([]));
        assert_eq!(
            r["payload"]["restartRequiredPaths"],
            json!(["daemon.listen"])
        );
    }
}
