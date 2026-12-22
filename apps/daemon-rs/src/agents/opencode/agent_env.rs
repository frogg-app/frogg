//! `FROGG_AGENT_ID` and `FROGG_AGENT_CWD` for the commands an OpenCode session runs, through a
//! plugin that looks the session up (the `shell.env` hook of `opencode/bridge-plugin.mjs`).

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

const PLUGIN: &str = include_str!("frogg-agent-env.mjs");
const PLUGIN_FILE: &str = "frogg-agent-env.mjs";
pub const CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// Installs the plugin in the server's folder; `config` (the `OPENCODE_CONFIG_CONTENT` the server
/// would get) with it added. Err leaves the server without it.
pub fn install(home: &Path, config: Option<&str>) -> Result<String, String> {
    let mut config: Map<String, Value> = match config.filter(|c| !c.trim().is_empty()) {
        Some(config) => serde_json::from_str(config)
            .map_err(|e| format!("{CONFIG_ENV} is not a JSON object: {e}"))?,
        None => Map::new(),
    };
    let file = home.join(PLUGIN_FILE);
    if std::fs::read_to_string(&file).ok().as_deref() != Some(PLUGIN) {
        crate::store::atomic::write_file_atomic(&file, PLUGIN.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let url = crate::agents::claude_history::file_uri(&file.to_string_lossy());
    let plugins = config.entry("plugin").or_insert_with(|| json!([]));
    plugins
        .as_array_mut()
        .ok_or("its plugin setting is not a list")?
        .push(json!(url));
    Ok(Value::Object(config).to_string())
}

fn session_file(home: &Path, session: &str) -> Option<PathBuf> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    (!session.is_empty() && session.chars().all(plain))
        .then(|| home.join("agent-env").join(format!("{session}.json")))
}

/// Records whose session it is.
pub fn bind(home: &Path, session: &str, env: Vec<(String, String)>) -> std::io::Result<()> {
    let Some(file) = session_file(home, session) else {
        return Ok(());
    };
    std::fs::create_dir_all(home.join("agent-env"))?;
    let env: Map<String, Value> = env.into_iter().map(|(k, v)| (k, json!(v))).collect();
    // The agent's own variables may hold secrets.
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(file)?;
        out.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        out.write_all(Value::Object(env).to_string().as_bytes())
    }
    #[cfg(not(unix))]
    std::fs::write(file, Value::Object(env).to_string())
}

pub fn unbind(home: &Path, session: &str) {
    if let Some(file) = session_file(home, session) {
        let _ = std::fs::remove_file(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_and_its_sub_agents_get_their_agents_env() {
        let home = std::env::temp_dir().join(format!("frogg-oc-env-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let config = install(&home, Some(r#"{"plugin":["mine"],"theme":"x"}"#)).unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(config["theme"], "x");
        assert_eq!(config["plugin"][0], "mine");
        let plugin = config["plugin"][1].as_str().unwrap();
        assert!(plugin.starts_with("file://"), "{plugin}");
        assert!(install(&home, Some("[]")).is_err());
        assert!(install(&home, Some(r#"{"plugin":"mine"}"#)).is_err());

        bind(&home, "ses_1", vec![("FROGG_AGENT_ID".into(), "a1".into())]).unwrap();
        bind(&home, "../out", vec![]).unwrap();
        assert!(!home.join("out.json").exists());
        let script = home.join("probe.mjs");
        let probe = format!(
            r#"import plugin from {};
const parents = {{ ses_child: "ses_1", ses_loop: "ses_loop" }};
const get = async ({{ path }}) => ({{ data: {{ parentID: parents[path.id] }} }});
const hooks = await plugin({{ client: {{ session: {{ get }} }} }});
const seen = [];
for (const sessionID of ["ses_1", "ses_child", "ses_loop", "ses_other", "../ses_1", undefined]) {{
  const output = {{ env: {{ KEPT: "1" }} }};
  await hooks["shell.env"]({{ cwd: "/w", sessionID }}, output);
  seen.push(output.env.KEPT + (output.env.FROGG_AGENT_ID ?? "-"));
}}
console.log(seen.join(" "));
"#,
            json!(plugin)
        );
        std::fs::write(&script, probe).unwrap();
        match std::process::Command::new("node").arg(&script).output() {
            Ok(out) => assert_eq!(
                String::from_utf8_lossy(&out.stdout).trim(),
                "1a1 1a1 1- 1- 1- 1-",
                "{}",
                String::from_utf8_lossy(&out.stderr)
            ),
            Err(_) => eprintln!("node missing; plugin not run"),
        }
        unbind(&home, "ses_1");
        assert!(!home.join("agent-env/ses_1.json").exists());
        std::fs::remove_dir_all(home).ok();
    }
}
