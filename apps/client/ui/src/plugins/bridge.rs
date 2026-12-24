//! The app side of a client plugin's `ctx` (ui-next `client-runtime/bridge.ts`): every call the
//! sandbox makes arrives as `{ op, args }` and is checked against the granted capabilities and
//! validated here before anything runs. Pure: it returns the [`Op`] to carry out.

use serde_json::{Map, Value};

use super::Error;

const MAX_KEY: usize = 128;
const MAX_MESSAGE: usize = 2000;
pub const MAX_SETTINGS_BYTES: usize = 1024 * 1024;
const MAX_EVENT_BYTES: usize = 256 * 1024;
const MAX_AUDIO_BASE64: usize = 32 * 1024 * 1024;
const MAX_COMPOSER_TEXT: usize = 20_000;
const MAX_COPY_TEXT: usize = 20_000;

/// A validated ctx call.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Log {
        level: String,
        message: String,
    },
    SettingsGet(String),
    SettingsAll,
    SettingsSet(String, Value),
    SettingsDelete(String),
    RpcCall {
        method: String,
        params: Value,
    },
    Notify {
        message: String,
        level: String,
    },
    OpenExternal(String),
    /// A non-https URL: answered `false` without opening anything.
    RefuseExternal,
    Emit {
        event: String,
        data: Value,
    },
    CaptureStart,
    CaptureStop,
    Play {
        data: String,
        format: String,
    },
    StopPlayback,
    ComposerInsert(String),
    /// From a view only, right after a click or key press in it; the runtime checks both.
    CopyText(String),
    CloseView,
    OpenSettings,
}

/// The capability an op needs; `None` for `log`. Unknown ops are `Err`.
pub fn op_capability(op: &str) -> Result<Option<&'static str>, Error> {
    Ok(match op {
        "log" => None,
        "settings.get" | "settings.set" | "settings.delete" | "settings.all" => {
            Some("settings.store")
        }
        "rpc.call" | "events.emit" => Some("rpc"),
        "ui.notify" | "ui.copy_text" => Some("ui.contribute"),
        "ui.open_external" => Some("ui.external"),
        "media.capture.start" | "media.capture.stop" => Some("media.microphone"),
        "media.play" | "media.stop" => Some("media.audio"),
        "composer.insert" => Some("composer"),
        "view.close" | "view.open_settings" => Some("ui.view"),
        other => {
            return Err(Error::new(
                "invalid_request",
                format!("Unknown plugin API call {other}"),
            ))
        }
    })
}

fn string(args: &Value, name: &str, max: usize) -> Result<String, Error> {
    match args[name].as_str() {
        Some(s) if !s.is_empty() && s.encode_utf16().count() <= max => Ok(s.to_owned()),
        _ => Err(Error::new(
            "invalid_request",
            format!("{name} must be a non-empty string"),
        )),
    }
}

fn json_len(v: &Value) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |s| s.len())
}

/// Validates one ctx call from `plugin_id` holding `granted`.
pub fn check(plugin_id: &str, granted: &[String], op: &Value, args: &Value) -> Result<Op, Error> {
    let op = op.as_str().unwrap_or("<non-string>");
    if let Some(cap) = op_capability(op)? {
        if !granted.iter().any(|g| g == cap) {
            return Err(Error::new(
                "forbidden",
                format!("{plugin_id} was not granted the \"{cap}\" capability"),
            ));
        }
    }
    let empty = Value::Object(Map::new());
    let args = if args.is_object() { args } else { &empty };
    Ok(match op {
        "log" => {
            let level = args["level"]
                .as_str()
                .filter(|l| matches!(*l, "debug" | "info" | "warn" | "error"))
                .unwrap_or("info");
            let message = match &args["message"] {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                v => v.to_string(),
            };
            Op::Log {
                level: level.to_owned(),
                message: message.chars().take(MAX_MESSAGE).collect(),
            }
        }
        "settings.get" => Op::SettingsGet(string(args, "key", MAX_KEY)?),
        "settings.all" => Op::SettingsAll,
        "settings.set" => Op::SettingsSet(string(args, "key", MAX_KEY)?, args["value"].clone()),
        "settings.delete" => Op::SettingsDelete(string(args, "key", MAX_KEY)?),
        "rpc.call" => Op::RpcCall {
            method: string(args, "method", 128)?,
            params: match &args["params"] {
                Value::Null => Value::Object(Map::new()),
                v => v.clone(),
            },
        },
        "ui.notify" => Op::Notify {
            message: string(args, "message", MAX_MESSAGE)?,
            level: args["level"]
                .as_str()
                .filter(|l| matches!(*l, "info" | "success" | "warning" | "error"))
                .unwrap_or("info")
                .to_owned(),
        },
        "ui.open_external" => {
            let url = string(args, "url", 4096)?;
            let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
            match scheme.as_deref() {
                Some("https") if url.len() > "https://".len() && url[6..].starts_with("//") => {
                    Op::OpenExternal(url)
                }
                Some(s)
                    if !s.is_empty()
                        && s.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
                        }) =>
                {
                    Op::RefuseExternal
                }
                _ => return Err(Error::new("invalid_request", "url is not a URL")),
            }
        }
        "events.emit" => {
            let event = string(args, "event", MAX_KEY)?;
            let data = args["data"].clone();
            if json_len(&data) > MAX_EVENT_BYTES {
                return Err(Error::new("invalid_request", "event data is too large"));
            }
            Op::Emit { event, data }
        }
        "media.capture.start" => Op::CaptureStart,
        "media.capture.stop" => Op::CaptureStop,
        "media.play" => {
            let data = string(args, "data", MAX_AUDIO_BASE64)?;
            let format = string(args, "format", MAX_KEY)?;
            if !format.starts_with("audio/") {
                return Err(Error::new(
                    "invalid_request",
                    "format must be an audio MIME type",
                ));
            }
            Op::Play { data, format }
        }
        "media.stop" => Op::StopPlayback,
        "composer.insert" => Op::ComposerInsert(string(args, "text", MAX_COMPOSER_TEXT)?),
        "ui.copy_text" => Op::CopyText(string(args, "text", MAX_COPY_TEXT)?),
        "view.open_settings" => Op::OpenSettings,
        _ => Op::CloseView,
    })
}

/// Applies a settings write, refusing a store over [`MAX_SETTINGS_BYTES`].
pub fn apply_settings(current: &Map<String, Value>, op: &Op) -> Result<Map<String, Value>, Error> {
    let mut next = current.clone();
    match op {
        Op::SettingsSet(k, v) => {
            next.insert(k.clone(), v.clone());
        }
        Op::SettingsDelete(k) => {
            next.remove(k);
        }
        _ => return Ok(next),
    }
    if json_len(&Value::Object(next.clone())) > MAX_SETTINGS_BYTES {
        return Err(Error::new("invalid_request", "settings store is full"));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn caps(c: &[&str]) -> Vec<String> {
        c.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn capability_gate() {
        let none = caps(&[]);
        assert!(matches!(
            check("p.x", &none, &json!("log"), &json!({"message": "hi"})),
            Ok(Op::Log { .. })
        ));
        let e = check("p.x", &none, &json!("settings.get"), &json!({"key": "a"})).unwrap_err();
        assert_eq!(e.code, "forbidden");
        assert!(e.message.contains("settings.store"));
        assert_eq!(
            check("p.x", &none, &json!("fs.read"), &json!({}))
                .unwrap_err()
                .code,
            "invalid_request"
        );
        assert_eq!(
            check("p.x", &none, &json!(5), &json!({})).unwrap_err().code,
            "invalid_request"
        );
        assert_eq!(
            check("p.x", &none, &json!("view.close"), &json!({}))
                .unwrap_err()
                .code,
            "forbidden"
        );
        assert_eq!(
            check(
                "p.x",
                &caps(&["ui.view"]),
                &json!("view.close"),
                &json!(null)
            )
            .unwrap(),
            Op::CloseView
        );
    }

    #[test]
    fn argument_validation() {
        let all = caps(&[
            "settings.store",
            "rpc",
            "ui.contribute",
            "ui.external",
            "media.audio",
            "composer",
        ]);
        assert_eq!(
            check("p.x", &all, &json!("settings.get"), &json!({"key": ""}))
                .unwrap_err()
                .code,
            "invalid_request"
        );
        assert_eq!(
            check("p.x", &all, &json!("rpc.call"), &json!({"method": "m"})).unwrap(),
            Op::RpcCall {
                method: "m".into(),
                params: json!({})
            }
        );
        assert_eq!(
            check(
                "p.x",
                &all,
                &json!("ui.notify"),
                &json!({"message": "m", "level": "bogus"})
            )
            .unwrap(),
            Op::Notify {
                message: "m".into(),
                level: "info".into()
            }
        );
        assert_eq!(
            check(
                "p.x",
                &all,
                &json!("ui.open_external"),
                &json!({"url": "https://a.b/c"})
            )
            .unwrap(),
            Op::OpenExternal("https://a.b/c".into())
        );
        assert_eq!(
            check(
                "p.x",
                &all,
                &json!("ui.open_external"),
                &json!({"url": "javascript:alert(1)"})
            )
            .unwrap(),
            Op::RefuseExternal
        );
        assert_eq!(
            check(
                "p.x",
                &all,
                &json!("ui.open_external"),
                &json!({"url": "file:///etc"})
            )
            .unwrap(),
            Op::RefuseExternal
        );
        assert!(check(
            "p.x",
            &all,
            &json!("ui.open_external"),
            &json!({"url": "not a url"})
        )
        .is_err());
        assert!(check(
            "p.x",
            &all,
            &json!("media.play"),
            &json!({"data": "AA", "format": "text/html"})
        )
        .is_err());
        assert!(check(
            "p.x",
            &all,
            &json!("events.emit"),
            &json!({"event": "e", "data": "x".repeat(300_000)})
        )
        .is_err());
    }

    #[test]
    fn view_calls() {
        let run = |c: &[&str], op: &str, args: Value| check("p.x", &caps(c), &json!(op), &args);
        let text = json!({"text": "hi"});
        assert_eq!(
            run(&["ui.contribute"], "ui.copy_text", text.clone()).unwrap(),
            Op::CopyText("hi".into())
        );
        assert_eq!(
            run(&["ui.view"], "ui.copy_text", text).unwrap_err().code,
            "forbidden"
        );
        for (len, ok) in [(0, false), (20_000, true), (20_001, false)] {
            let args = json!({"text": "x".repeat(len)});
            assert_eq!(run(&["ui.contribute"], "ui.copy_text", args).is_ok(), ok);
        }
        assert_eq!(
            run(&["ui.view"], "view.open_settings", json!({})).unwrap(),
            Op::OpenSettings
        );
        assert!(run(&["ui.contribute"], "view.open_settings", json!({})).is_err());
    }

    #[test]
    fn settings_store() {
        let cur = Map::new();
        let next = apply_settings(&cur, &Op::SettingsSet("a".into(), json!(1))).unwrap();
        assert_eq!(next["a"], 1);
        assert!(apply_settings(&next, &Op::SettingsDelete("a".into()))
            .unwrap()
            .is_empty());
        assert!(apply_settings(
            &cur,
            &Op::SettingsSet("a".into(), json!("x".repeat(MAX_SETTINGS_BYTES)))
        )
        .is_err());
    }
}
