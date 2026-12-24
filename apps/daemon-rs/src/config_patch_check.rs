//! What a settings change may hold (`MutableDaemonConfigPatchSchema`). A value out of range would
//! be written to `config.json`, and 1.7 refuses to start on such a file.
//!
//! Only the change is looked at: a value already in the file does not block another one. Keys this
//! daemon does not know are let through, as the schema does. A `null` directly in the change means
//! "not given" there, as `merge_patch` reads it.

use serde_json::Value;

type Test = fn(&Value) -> bool;

/// `HostSettingsSectionSchema`.
const SECTIONS: [&str; 10] = [
    "projects",
    "pair-device",
    "devices",
    "agents",
    "providers",
    "usage",
    "skills",
    "terminals",
    "host",
    "resources",
];
const MAX_IDLE_MINUTES: f64 = 30.0 * 24.0 * 60.0;
const MIN_ALERT_BYTES: f64 = 1024.0 * 1024.0 * 1024.0;
/// `Number.MAX_SAFE_INTEGER`: zod's `int()` refuses more.
const MAX_INT: f64 = 9_007_199_254_740_991.0;

/// A whole number, also when written as `5.0`.
fn int_in(v: &Value, min: f64, max: f64) -> bool {
    v.as_f64()
        .is_some_and(|n| n.fract() == 0.0 && (min..=max).contains(&n))
}

/// Text of 1 to `max` characters, as JavaScript counts them.
fn text(v: &Value, max: usize) -> bool {
    v.as_str()
        .is_some_and(|s| (1..=max).contains(&s.encode_utf16().count()))
}

fn filled(v: &Value) -> bool {
    text(v, usize::MAX)
}

fn list_of(v: &Value, test: Test) -> bool {
    v.as_array().is_some_and(|a| a.iter().all(test))
}

fn or_null(v: &Value, test: Test) -> bool {
    v.is_null() || test(v)
}

/// An object whose `required` fields pass, and `optional` ones where there are any.
fn object(v: &Value, required: &[(&str, Test)], optional: &[(&str, Test)]) -> bool {
    v.as_object().is_some_and(|o| {
        required
            .iter()
            .all(|(key, test)| o.get(*key).is_some_and(test))
            && optional
                .iter()
                .all(|(key, test)| o.get(*key).is_none_or(test))
    })
}

fn quiet_hours(v: &Value) -> bool {
    v.is_null() || (list_of(v, |h| int_in(h, 0.0, 23.0)) && v.as_array().unwrap().len() == 2)
}

fn idle_minutes(v: &Value) -> bool {
    or_null(v, |v| int_in(v, 1.0, MAX_IDLE_MINUTES))
}

fn summary_model(v: &Value) -> bool {
    or_null(v, |v| {
        object(
            v,
            &[("provider", |v| text(v, 100)), ("model", |v| text(v, 200))],
            &[("thinkingOptionId", |v| text(v, 100))],
        )
    })
}

fn clean_cut_provider(v: &Value) -> bool {
    or_null(v, |v| {
        object(
            v,
            &[],
            &[
                ("idleThresholdMinutes", idle_minutes),
                ("summaryModel", summary_model),
            ],
        )
    })
}

fn structured_generation(v: &Value) -> bool {
    object(
        v,
        &[("provider", filled)],
        &[("model", filled), ("thinkingOptionId", filled)],
    )
}

fn provider_model(v: &Value) -> bool {
    object(
        v,
        &[("id", filled), ("label", filled)],
        &[
            ("description", Value::is_string),
            ("isDefault", Value::is_boolean),
        ],
    )
}

fn terminal_profile(v: &Value) -> bool {
    object(
        v,
        &[
            ("id", Value::is_string),
            ("name", Value::is_string),
            ("command", Value::is_string),
        ],
        &[
            ("args", |v| list_of(v, Value::is_string)),
            ("icon", Value::is_string),
        ],
    )
}

fn alert_bytes(v: &Value) -> bool {
    int_in(v, MIN_ALERT_BYTES, MAX_INT)
}

/// Where each checked value sits, and what it must be.
const FIELDS: &[(&str, Test)] = &[
    ("/relay", Value::is_object),
    ("/relay/enabled", Value::is_boolean),
    ("/relay/endpoint", Value::is_string),
    ("/relay/useTls", Value::is_boolean),
    ("/mcp", Value::is_object),
    ("/mcp/injectIntoAgents", Value::is_boolean),
    ("/browserTools", Value::is_object),
    ("/browserTools/enabled", Value::is_boolean),
    ("/providers", Value::is_object),
    ("/removeProviders", |v| list_of(v, filled)),
    ("/metadataGeneration", Value::is_object),
    ("/metadataGeneration/providers", |v| {
        list_of(v, structured_generation)
    }),
    ("/autoArchiveAfterMerge", Value::is_boolean),
    ("/autoArchiveIdleAgentsAfterDays", |v| {
        int_in(v, 0.0, 3650.0)
    }),
    ("/autoResumeOnUsageLimit", Value::is_boolean),
    ("/archiveCleanup", Value::is_boolean),
    ("/usageStats", Value::is_boolean),
    ("/companionModel", |v| {
        v.as_str()
            .is_some_and(|s| (1..=200).contains(&s.trim().encode_utf16().count()))
    }),
    ("/cleanCut", Value::is_object),
    ("/cleanCut/auto", Value::is_object),
    ("/cleanCut/auto/usageLimit", Value::is_boolean),
    ("/cleanCut/auto/daemonRestart", Value::is_boolean),
    ("/cleanCut/idleThresholdMinutes", idle_minutes),
    ("/cleanCut/summaryModel", summary_model),
    ("/cleanCut/providers", |v| {
        v.as_object().is_some_and(|o| {
            o.iter()
                .all(|(k, v)| !k.is_empty() && clean_cut_provider(v))
        })
    }),
    ("/enableTerminalAgentHooks", Value::is_boolean),
    ("/appendSystemPrompt", Value::is_string),
    ("/terminalProfiles", |v| list_of(v, terminal_profile)),
    ("/autoUpdate", Value::is_object),
    ("/autoUpdate/enabled", Value::is_boolean),
    ("/autoUpdate/channel", |v| {
        matches!(v.as_str(), Some("stable" | "beta"))
    }),
    ("/autoUpdate/checkIntervalHours", |v| {
        v.as_f64().is_some_and(|n| n > 0.0)
    }),
    ("/autoUpdate/quietHours", quiet_hours),
    ("/hostSettings", |v| {
        v.as_object()
            .is_some_and(|o| o.keys().all(|k| k == "hiddenSections"))
    }),
    ("/hostSettings/hiddenSections", |v| {
        list_of(v, |s| s.as_str().is_some_and(|s| SECTIONS.contains(&s)))
    }),
    ("/storage", Value::is_object),
    ("/storage/alerts", Value::is_object),
    ("/storage/alerts/enabled", Value::is_boolean),
    ("/storage/alerts/warnBytes", alert_bytes),
    ("/storage/alerts/criticalBytes", alert_bytes),
    ("/storage/alerts/notifyAt", |v| {
        matches!(v.as_str(), Some("warn" | "critical"))
    }),
    ("/resources", Value::is_object),
    ("/resources/buildJobs", crate::resources::is_build_jobs),
    ("/resources/lowerAgentPriority", Value::is_boolean),
    (
        "/resources/maxConcurrentSetups",
        crate::resources::is_max_setups,
    ),
];

/// Err names the first value that does not fit; nothing of the change may be written then.
pub fn check(patch: &Value) -> Result<(), String> {
    let refuse = |path: &str| {
        Err(format!(
            "Invalid value for {}",
            path.trim_start_matches('/').replace('/', ".")
        ))
    };
    if !patch.is_object() {
        return Err("Invalid settings change".into());
    }
    for (path, test) in FIELDS {
        let top = !path[1..].contains('/');
        match patch.pointer(path) {
            None => {}
            Some(Value::Null) if top => {}
            Some(value) if test(value) => {}
            Some(_) => return refuse(path),
        }
    }
    for (id, config) in patch["providers"].as_object().into_iter().flatten() {
        let fits = object(
            config,
            &[],
            &[
                ("enabled", Value::is_boolean),
                ("additionalModels", |v| list_of(v, provider_model)),
            ],
        );
        if !fits {
            return refuse(&format!("/providers/{id}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_out_of_range_are_refused() {
        for patch in [
            json!([]),
            json!({ "relay": { "enabled": "yes" } }),
            json!({ "relay": { "enabled": null } }),
            json!({ "mcp": true }),
            json!({ "autoArchiveIdleAgentsAfterDays": -1 }),
            json!({ "autoArchiveIdleAgentsAfterDays": 1.5 }),
            json!({ "autoArchiveIdleAgentsAfterDays": 3651 }),
            json!({ "autoUpdate": { "channel": "nightly" } }),
            json!({ "autoUpdate": { "checkIntervalHours": 0 } }),
            json!({ "autoUpdate": { "quietHours": [1, 24] } }),
            json!({ "autoUpdate": { "quietHours": [1] } }),
            json!({ "storage": { "alerts": { "warnBytes": 5 } } }),
            json!({ "storage": { "alerts": { "notifyAt": "ok" } } }),
            json!({ "resources": { "buildJobs": 0 } }),
            json!({ "resources": { "buildJobs": "some" } }),
            json!({ "resources": { "lowerAgentPriority": 1 } }),
            json!({ "resources": { "maxConcurrentSetups": "off" } }),
            json!({ "cleanCut": { "idleThresholdMinutes": 0 } }),
            json!({ "cleanCut": { "providers": { "a": { "idleThresholdMinutes": 43201 } } } }),
            json!({ "cleanCut": { "summaryModel": { "provider": "a" } } }),
            json!({ "companionModel": " " }),
            json!({ "hostSettings": { "hiddenSections": ["nowhere"] } }),
            json!({ "metadataGeneration": { "providers": [{ "provider": "" }] } }),
            json!({ "providers": { "a": { "additionalModels": [{ "id": "m" }] } } }),
            json!({ "terminalProfiles": [{ "id": "a", "name": "b" }] }),
        ] {
            assert!(check(&patch).is_err(), "{patch}");
        }
    }

    #[test]
    fn everything_the_schema_takes_passes() {
        for patch in [
            json!({}),
            json!({ "somethingNew": { "a": 1 }, "relay": { "later": 1 } }),
            json!({ "companionModel": null, "cleanCut": { "idleThresholdMinutes": null,
                "summaryModel": null, "providers": { "a": null, "b": { "idleThresholdMinutes": 5.0,
                "summaryModel": { "provider": "p", "model": "m" } } } } }),
            json!({ "autoUpdate": { "enabled": true, "channel": "beta", "quietHours": null } }),
            json!({ "autoUpdate": { "checkIntervalHours": 0.5, "quietHours": [22, 6] } }),
            json!({ "storage": { "alerts": { "warnBytes": 1u64 << 30, "notifyAt": "critical" } } }),
            json!({ "autoArchiveIdleAgentsAfterDays": 0, "usageStats": null }),
            json!({ "resources": { "buildJobs": "off", "lowerAgentPriority": false,
                "maxConcurrentSetups": "auto" } }),
            json!({ "resources": { "buildJobs": 4, "maxConcurrentSetups": 2.0 } }),
            json!({ "providers": { "a": { "enabled": false, "command": ["x"],
                "additionalModels": [{ "id": "m", "label": "M" }] } }, "removeProviders": ["b"] }),
            json!({ "hostSettings": { "hiddenSections": ["usage"] }, "terminalProfiles": [
                { "id": "a", "name": "b", "command": "", "args": ["-l"] }] }),
        ] {
            assert_eq!(check(&patch), Ok(()), "{patch}");
        }
    }
}
