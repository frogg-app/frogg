//! Node's `resolveLogConfigFromEnv`: `LOG_LEVEL` (or `LOG`), `LOG_FORMAT`, the
//! `LOG_CONSOLE_*` and `LOG_FILE_*` overrides, over `config.json`'s `log`.

use serde_json::Value;

pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

fn var(env: Env, key: &str) -> Option<String> {
    env(&format!("{}_{key}", crate::branding::ENV_PREFIX))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// A Node log level as a tracing filter directive; `fatal` has no tracing level.
fn level(raw: Option<String>) -> Option<&'static str> {
    Some(match raw?.trim().to_lowercase().as_str() {
        "trace" => "trace",
        "debug" => "debug",
        "info" => "info",
        "warn" => "warn",
        "error" | "fatal" => "error",
        _ => return None,
    })
}

fn json_format(raw: Option<String>) -> Option<bool> {
    match raw?.trim().to_lowercase().as_str() {
        "json" => Some(true),
        "pretty" => Some(false),
        _ => None,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Sink {
    pub level: &'static str,
    pub json: bool,
}

/// The level and format for the sink in use (`file` or console), env over `config.json`.
pub fn sink(env: Env, persisted: &Value, file: bool) -> Sink {
    let (lk, fk, ptr) = if file {
        ("LOG_FILE_LEVEL", None, "/log/file")
    } else {
        (
            "LOG_CONSOLE_LEVEL",
            Some("LOG_CONSOLE_FORMAT"),
            "/log/console",
        )
    };
    let persisted_str = |p: &str| {
        persisted
            .pointer(p)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let level = level(var(env, lk))
        .or_else(|| level(var(env, "LOG_LEVEL").or_else(|| var(env, "LOG"))))
        .or_else(|| level(persisted_str(&format!("{ptr}/level"))))
        .or_else(|| level(persisted_str("/log/level")))
        .unwrap_or("info");
    let json = fk
        .and_then(|k| json_format(var(env, k)))
        .or_else(|| json_format(var(env, "LOG_FORMAT")))
        .or_else(|| json_format(persisted_str(&format!("{ptr}/format"))))
        .or_else(|| json_format(persisted_str("/log/format")))
        // Node's file sink writes JSON lines; its console is pretty.
        .unwrap_or(file);
    Sink { level, json }
}

/// `LOG_FILE_PATH` over `log.file.path`; relative paths sit under the home.
pub fn file_path(env: Env, persisted: &Value, home: &std::path::Path) -> std::path::PathBuf {
    let configured = var(env, "LOG_FILE_PATH").or_else(|| {
        persisted
            .pointer("/log/file/path")
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    match configured {
        Some(path) if std::path::Path::new(&path).is_absolute() => path.into(),
        Some(path) => home.join(path),
        None => home.join("daemon.log"),
    }
}

/// `LOG_FILE_ROTATE_SIZE`/`_COUNT`, then the supervisor's `LOG_ROTATE_*`, then `log.file.rotate`.
pub fn rotate(env: Env, persisted: &Value) -> (Option<String>, Option<u32>) {
    let size = var(env, "LOG_FILE_ROTATE_SIZE")
        .or_else(|| var(env, "LOG_ROTATE_SIZE"))
        .or_else(|| {
            persisted
                .pointer("/log/file/rotate/maxSize")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let count = var(env, "LOG_FILE_ROTATE_COUNT")
        .or_else(|| var(env, "LOG_ROTATE_COUNT"))
        .and_then(|v| v.parse::<u32>().ok())
        .or_else(|| {
            persisted
                .pointer("/log/file/rotate/maxFiles")
                .and_then(Value::as_u64)
                .map(|n| n as u32)
        })
        .filter(|n| *n > 0);
    (size, count)
}

pub fn persisted(home: Option<&std::path::Path>) -> Value {
    home.and_then(|h| std::fs::read_to_string(h.join("config.json")).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn levels_and_formats_follow_node_precedence() {
        let none = env_of(&[]);
        assert_eq!(
            sink(&none, &Value::Null, false),
            Sink {
                level: "info",
                json: false
            }
        );
        assert_eq!(
            sink(&none, &Value::Null, true),
            Sink {
                level: "info",
                json: true
            }
        );
        let cfg = json!({"log": {"level": "warn", "console": {"format": "json"}}});
        assert_eq!(
            sink(&none, &cfg, false),
            Sink {
                level: "warn",
                json: true
            }
        );
        let env = env_of(&[("FROGG_LOG", "DEBUG"), ("FROGG_LOG_FORMAT", "pretty")]);
        assert_eq!(
            sink(&env, &cfg, false),
            Sink {
                level: "debug",
                json: false
            }
        );
        let env = env_of(&[
            ("FROGG_LOG_LEVEL", "trace"),
            ("FROGG_LOG", "warn"),
            ("FROGG_LOG_FILE_LEVEL", "fatal"),
        ]);
        assert_eq!(sink(&env, &cfg, false).level, "trace");
        assert_eq!(sink(&env, &cfg, true).level, "error");
        let env = env_of(&[("FROGG_LOG_LEVEL", "bogus")]);
        assert_eq!(sink(&env, &Value::Null, false).level, "info");
    }

    #[test]
    fn file_path_and_rotation_read_the_env() {
        let home = std::path::Path::new("/h");
        let cfg = json!({"log": {"file": {"path": "cfg.log", "rotate": {"maxSize": "1m", "maxFiles": 2}}}});
        assert_eq!(file_path(&env_of(&[]), &cfg, home), home.join("cfg.log"));
        let env = env_of(&[
            ("FROGG_LOG_FILE_PATH", "/var/x.log"),
            ("FROGG_LOG_FILE_ROTATE_SIZE", "5m"),
            ("FROGG_LOG_FILE_ROTATE_COUNT", "7"),
        ]);
        assert_eq!(
            file_path(&env, &cfg, home),
            std::path::PathBuf::from("/var/x.log")
        );
        assert_eq!(rotate(&env, &cfg), (Some("5m".into()), Some(7)));
        assert_eq!(rotate(&env_of(&[]), &cfg), (Some("1m".into()), Some(2)));
    }
}
