//! Host services the plugin host asks the front for (`plugin-host.ts` `front.call`): the agent
//! wire (native agents), provider ids, the workspace registry, speech, and to-dos (still Node's,
//! over the session channel). Answers are `{ result }` or `{ error: { code, message } }` so plugin
//! error codes (`not_found`, `not_active`) survive the trip.

use std::sync::Arc;

use base64::Engine;
use serde_json::{json, Value};

use crate::agents::{ConnRef, Dispatch, Hub};
use crate::live::LiveCtx;

#[derive(Clone, Default)]
pub struct Services {
    pub agents: Option<Arc<Hub>>,
    pub live: Option<Arc<LiveCtx>>,
    /// The agent-wire connection the host's requests run as.
    pub conn: ConnRef,
    /// `$FROGG_HOME`, for reading the registry files when Node still writes them.
    pub home: Option<std::path::PathBuf>,
}

fn err(code: &str, message: impl Into<String>) -> Value {
    json!({ "error": { "code": code, "message": message.into() } })
}

fn ok(result: Value) -> Value {
    json!({ "result": result })
}

/// Which bridges this front can serve, sent to the host at start.
pub fn availability(svc: &Services) -> Value {
    let speech = crate::voice::service::shared();
    let config = speech.config();
    json!({
        "agents": svc.agents.is_some(),
        "workspaces": crate::workspaces::registry::global().is_some() || svc.home.is_some(),
        "todos": svc.live.is_some(),
        "speech": {
            "stt": speech.servable(config.dictation_route()).is_some(),
            "tts": speech.servable(config.voice_tts_route()).is_some(),
        },
    })
}

pub async fn answer(svc: &Services, method: &str, params: &Value) -> Value {
    match method {
        "agents.dispatch" => {
            let Some(hub) = svc.agents.as_ref() else {
                return err("not_active", "Agents are not available on this host");
            };
            let message = params.get("message").cloned().unwrap_or(Value::Null);
            if !crate::agents::claims(&message) {
                return err("invalid_request", "Not an agent request");
            }
            let frames = match hub.dispatch(&message, &svc.conn) {
                Dispatch::Now(frames) => frames,
                Dispatch::Later(future) => future.await,
            };
            ok(json!({ "frames": frames }))
        }
        "agents.providers" => match svc.agents.as_ref() {
            Some(hub) => ok(json!(hub.provider_ids())),
            None => err("not_active", "Agents are not available on this host"),
        },
        "workspaces.snapshot" => match (crate::workspaces::registry::global(), svc.home.as_ref()) {
            (Some(reg), _) => {
                ok(json!({ "projects": reg.projects(), "workspaces": reg.workspaces() }))
            }
            // Node owns the registry: its files are the truth (written atomically).
            (None, Some(home)) => {
                let layout = crate::store::Layout::new(home.clone());
                ok(json!({
                    "projects": crate::store::registry::load_projects(&layout.projects_file()),
                    "workspaces": crate::store::registry::load_workspaces(&layout.workspaces_file()),
                }))
            }
            (None, None) => err("not_active", "Workspaces are not available on this host"),
        },
        "speech.transcribe" => transcribe(params).await,
        "speech.synthesize" => synthesize(params).await,
        "todos.call" => {
            let Some(live) = svc.live.as_ref() else {
                return err("not_active", "To-dos are not available on this host");
            };
            node_post(live, "plugin-todos", params).await
        }
        // Built-in features active plugins unlock (the Companion), for Node's gate.
        "features.report" => match svc.live.as_ref() {
            Some(live) => node_post(live, "plugin-features", params).await,
            None => ok(json!({})),
        },
        "todos.changes" => {
            let Some(live) = svc.live.as_ref() else {
                return err("not_active", "To-dos are not available on this host");
            };
            node_post(live, "plugin-todos-changes", params).await
        }
        _ => err("invalid_request", format!("Unknown host call {method}")),
    }
}

/// POSTs to Node's `/internal/front/<route>`, which answers `{ result }` or `{ error }`.
async fn node_post(live: &LiveCtx, route: &str, body: &Value) -> Value {
    let Some(url) = live.upstream.borrow().clone() else {
        return err("not_active", "The daemon worker is not running");
    };
    match live
        .proxy
        .post_json_timeout(
            &url,
            &format!("/internal/front/{route}"),
            (crate::http_proxy::FRONT_SECRET_HEADER, &live.secret),
            body,
            std::time::Duration::from_secs(60),
        )
        .await
    {
        Some((200, v)) => v,
        Some((status, _)) => err("not_active", format!("The daemon worker answered {status}")),
        None => err("not_active", "The daemon worker did not answer"),
    }
}

async fn transcribe(params: &Value) -> Value {
    let speech = crate::voice::service::shared();
    let Some(route) = speech.servable(speech.config().dictation_route()) else {
        return err("not_active", "This host has no speech-to-text backend");
    };
    let pcm = match base64::engine::general_purpose::STANDARD
        .decode(params.get("pcm16").and_then(Value::as_str).unwrap_or(""))
    {
        Ok(p) => p,
        Err(_) => return err("invalid_request", "pcm16 must be base64"),
    };
    if pcm.is_empty() {
        return ok(json!({ "text": "" }));
    }
    let rate = params
        .get("sampleRate")
        .and_then(Value::as_u64)
        .unwrap_or(16_000) as u32;
    let language = params.get("language").and_then(Value::as_str).unwrap_or("");
    match speech
        .transcribe(&route, &pcm, rate, language, None, "dictation")
        .await
    {
        Ok(t) => {
            let mut out = json!({ "text": t.text });
            if let Some(lang) = t.language {
                out["language"] = json!(lang);
            }
            ok(out)
        }
        Err(e) => err("internal", e),
    }
}

/// `speechFormatToMime`.
pub fn format_to_mime(format: &str) -> String {
    let f = format.trim().to_lowercase();
    if f.starts_with("audio/") {
        f
    } else if f == "mp3" {
        "audio/mpeg".into()
    } else {
        format!("audio/{f}")
    }
}

async fn synthesize(params: &Value) -> Value {
    let speech = crate::voice::service::shared();
    let Some(route) = speech.servable(speech.config().voice_tts_route()) else {
        return err("not_active", "This host has no text-to-speech backend");
    };
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    match speech.synthesize(&route, text).await {
        Ok((audio, format)) => ok(json!({
            "audio": base64::engine::general_purpose::STANDARD.encode(audio),
            "format": format_to_mime(&format),
        })),
        Err(e) => err("internal", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_without_backends() {
        let svc = Services::default();
        let r = answer(&svc, "agents.dispatch", &json!({ "message": {} })).await;
        assert_eq!(r["error"]["code"], "not_active");
        let r = answer(&svc, "todos.call", &json!({})).await;
        assert_eq!(r["error"]["code"], "not_active");
        let r = answer(&svc, "nope", &json!({})).await;
        assert_eq!(r["error"]["code"], "invalid_request");
        assert_eq!(format_to_mime("mp3"), "audio/mpeg");
        assert_eq!(format_to_mime("pcm;rate=24000"), "audio/pcm;rate=24000");
    }
}
