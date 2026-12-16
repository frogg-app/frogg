//! The script half of `frogg.json` (`readFroggConfig` + `getScriptConfigs` in
//! `utils/worktree.ts`): configured scripts and services, the package.json `dev`
//! service fallback, and `worktree.servicePorts`.

use std::path::Path;

use serde_json::Value;

use super::ports::PortAllocation;

/// `PACKAGE_JSON_DEV_SCRIPT`.
pub const PACKAGE_JSON_DEV_SCRIPT: &str = "dev";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptConfig {
    pub command: String,
    pub service: bool,
    /// A service's explicit port.
    pub port: Option<u16>,
    /// Synthesised from package.json's `dev` script.
    pub from_package_json: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FroggScripts {
    /// In frogg.json order (`Object.entries`), the package.json `dev` service last.
    pub scripts: Vec<(String, ScriptConfig)>,
    pub service_ports: Option<PortAllocation>,
}

impl FroggScripts {
    pub fn get(&self, name: &str) -> Option<&ScriptConfig> {
        self.scripts.iter().find(|(n, _)| n == name).map(|(_, c)| c)
    }
}

/// `froggConfigParseError`'s message for an unreadable frogg.json.
pub fn parse_error(repo_root: &Path, detail: &str) -> String {
    format!(
        "Failed to parse frogg.json at {}: {detail}",
        repo_root.join("frogg.json").display()
    )
}

/// `readFroggConfig` + `getScriptConfigs(config, { repoRoot })`. Err carries the
/// parse error message; a missing frogg.json is an empty config.
pub fn read(repo_root: &Path) -> Result<FroggScripts, String> {
    let path = repo_root.join("frogg.json");
    let json = match std::fs::read_to_string(&path) {
        Ok(text) => Some(
            serde_json::from_str::<Value>(&text)
                .map_err(|e| parse_error(repo_root, &e.to_string()))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(parse_error(repo_root, &e.to_string())),
    };
    let mut out = FroggScripts::default();
    if let Some(json) = &json {
        if !json.is_object() {
            return Err(parse_error(repo_root, "Expected object"));
        }
        out.scripts = configured(json);
        out.service_ports = service_ports(json.pointer("/worktree/servicePorts"))
            .map_err(|e| parse_error(repo_root, &e))?;
    }
    if let Some(dev) = package_json_dev(repo_root, &out.scripts) {
        out.scripts.push((PACKAGE_JSON_DEV_SCRIPT.to_string(), dev));
    }
    Ok(out)
}

/// Like `readFroggConfigForProjection`: a broken frogg.json lists no configured scripts.
pub fn read_for_projection(repo_root: &Path) -> FroggScripts {
    read(repo_root).unwrap_or_else(|err| {
        tracing::warn!(%err, "Failed to parse frogg.json; treating workspace as having no scripts");
        FroggScripts::default()
    })
}

fn configured(json: &Value) -> Vec<(String, ScriptConfig)> {
    let Some(scripts) = json.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (name, entry) in scripts {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let Some(command) = entry.get("command").and_then(Value::as_str) else {
            continue;
        };
        let command = command.trim();
        if command.is_empty() {
            continue;
        }
        let service = entry.get("type").and_then(Value::as_str) == Some("service");
        let port = entry
            .get("port")
            .and_then(Value::as_f64)
            .filter(|_| service)
            .filter(|p| p.is_finite() && p.fract() == 0.0 && *p >= 0.0 && *p <= 65535.0)
            .map(|p| p as u16);
        out.push((
            name.clone(),
            ScriptConfig {
                command: command.to_string(),
                service,
                port,
                from_package_json: false,
            },
        ));
    }
    out
}

/// `FroggServicePortAllocationSchema` (strict: unknown keys and bad values reject the file).
fn service_ports(value: Option<&Value>) -> Result<Option<PortAllocation>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or("worktree.servicePorts: Expected object")?;
    if let Some(key) = object.keys().find(|k| *k != "range" && *k != "portScript") {
        return Err(format!("worktree.servicePorts: Unrecognized key '{key}'"));
    }
    let text = |key: &str| -> Result<Option<String>, String> {
        match object.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
            Some(_) => Err(format!("worktree.servicePorts.{key}: Expected string")),
        }
    };
    let range = text("range")?;
    let port_script = text("portScript")?.filter(|s| !s.is_empty());
    if let Some(range) = &range {
        let valid = range
            .split_once('-')
            .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)))
            .is_some_and(|(a, b)| a >= 1 && b <= 65_535 && a <= b);
        if !valid {
            return Err("Expected an inclusive TCP port range from 1-65535".into());
        }
    }
    if range.is_none() && port_script.is_none() {
        return Err("Expected range or portScript".into());
    }
    Ok(Some(PortAllocation { port_script, range }))
}

/// `packageJsonDevScript`.
fn package_json_dev(
    repo_root: &Path,
    configured: &[(String, ScriptConfig)],
) -> Option<ScriptConfig> {
    if configured.iter().any(|(name, _)| {
        name == PACKAGE_JSON_DEV_SCRIPT || name.starts_with("dev:") || name.starts_with("dev-")
    }) {
        return None;
    }
    let text = std::fs::read_to_string(repo_root.join("package.json")).ok()?;
    let pkg: Value = serde_json::from_str(&text).ok()?;
    let dev = pkg.pointer("/scripts/dev")?.as_str()?;
    if dev.trim().is_empty() {
        return None;
    }
    let runner = if repo_root.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if repo_root.join("yarn.lock").exists() {
        "yarn"
    } else if repo_root.join("bun.lockb").exists() || repo_root.join("bun.lock").exists() {
        "bun"
    } else {
        "npm"
    };
    Some(ScriptConfig {
        command: format!("{runner} run {PACKAGE_JSON_DEV_SCRIPT}"),
        service: true,
        port: None,
        from_package_json: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-scripts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_scripts_services_and_ports() {
        let d = dir();
        std::fs::write(
            d.join("frogg.json"),
            r#"{"scripts":{"web":{"type":"service","command":" npm start ","port":4100},
                "lint":{"command":"npm run lint"},"empty":{"command":"  "},"bad":3},
                "worktree":{"servicePorts":{"range":"4000-4999"}}}"#,
        )
        .unwrap();
        let cfg = read(&d).unwrap();
        let names: Vec<_> = cfg.scripts.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["web", "lint"]);
        let web = cfg.get("web").unwrap();
        assert!(web.service);
        assert_eq!(web.command, "npm start");
        assert_eq!(web.port, Some(4100));
        assert!(!cfg.get("lint").unwrap().service);
        assert_eq!(
            cfg.service_ports,
            Some(PortAllocation {
                port_script: None,
                range: Some("4000-4999".into())
            })
        );
    }

    #[test]
    fn package_json_dev_is_a_service_unless_frogg_json_has_one() {
        let d = dir();
        std::fs::write(d.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
        std::fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        let dev = read(&d).unwrap();
        let (name, config) = &dev.scripts[0];
        assert_eq!(name, "dev");
        assert_eq!(config.command, "pnpm run dev");
        assert!(config.service && config.from_package_json);

        std::fs::write(
            d.join("frogg.json"),
            r#"{"scripts":{"dev:web":{"command":"x"}}}"#,
        )
        .unwrap();
        assert!(read(&d).unwrap().get("dev").is_none());
    }

    #[test]
    fn broken_json_and_bad_ports_are_parse_errors() {
        let d = dir();
        std::fs::write(d.join("frogg.json"), "{ nope").unwrap();
        assert!(read(&d)
            .unwrap_err()
            .starts_with("Failed to parse frogg.json at "));
        assert!(read_for_projection(&d).scripts.is_empty());
        std::fs::write(
            d.join("frogg.json"),
            r#"{"worktree":{"servicePorts":{"range":"9-1"}}}"#,
        )
        .unwrap();
        assert!(read(&d).is_err());
        assert!(read(&dir()).unwrap().scripts.is_empty());
    }
}
