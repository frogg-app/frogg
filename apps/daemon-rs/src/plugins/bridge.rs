//! Host services the plugin host asks the front for (`plugin-host.ts` `front.call`): the agent
//! wire (native agents), provider ids, the workspace registry, speech, and to-dos (Node's, over
//! the session channel, when agents are not native). Answers are `{ result }` or `{ error: { code, message } }` so plugin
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
    /// Client presence, for `clientActive` of an attention event.
    pub push: Option<Arc<crate::push::native::PushService>>,
}

impl Services {
    /// Whether someone is using an app now, so an attention event needs no relaying.
    pub fn client_active(&self, agent_id: &str) -> bool {
        self.push
            .as_ref()
            .is_some_and(|p| p.client_active(agent_id))
    }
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
        "providers": svc.agents.is_some(),
        "workspaces": crate::workspaces::registry::global().is_some() || svc.home.is_some(),
        "todos": svc.agents.is_some() || svc.live.is_some(),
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
        "providers.register" => match svc.agents.as_ref() {
            Some(hub) => match hub.register_plugin_provider(params) {
                Ok(()) => ok(json!({})),
                Err(e) => err("invalid_request", e),
            },
            None => err("not_active", "Agents are not available on this host"),
        },
        "environment.register" => match svc.agents.as_ref() {
            Some(hub) => match hub.register_plugin_env(params) {
                Ok(()) => ok(json!({})),
                Err(e) => err("invalid_request", e),
            },
            None => err("not_active", "Agents are not available on this host"),
        },
        "environment.unregister" => {
            let token = params.get("token").and_then(Value::as_str);
            if let (Some(hub), Some(token)) = (svc.agents.as_ref(), token) {
                hub.unregister_plugin_env(|t, _| t == token);
            }
            ok(json!({}))
        }
        "providers.unregister" => {
            let token = params.get("token").and_then(Value::as_str);
            if let (Some(hub), Some(token)) = (svc.agents.as_ref(), token) {
                hub.unregister_plugin_providers(|p| p.token == token);
            }
            ok(json!({}))
        }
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
            if let Some(hub) = svc.agents.as_ref() {
                return call_todos(hub, params).await;
            }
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
            if svc.agents.is_some() {
                let after = params.get("after").and_then(Value::as_u64);
                return ok(crate::mcp::todo_plugins::changes(after).await);
            }
            let Some(live) = svc.live.as_ref() else {
                return err("not_active", "To-dos are not available on this host");
            };
            node_post(live, "plugin-todos-changes", params).await
        }
        _ => err("invalid_request", format!("Unknown host call {method}")),
    }
}

/// A `ctx.todos` call `{ method, args }` on the daemon's own store.
async fn call_todos(hub: &Arc<Hub>, params: &Value) -> Value {
    let store = crate::mcp::tools::todo_store(hub);
    let method = params["method"].as_str().unwrap_or_default().to_string();
    let args = params["args"].as_array().cloned().unwrap_or_default();
    let call = move || crate::mcp::todo_plugins::call(&store, &method, &args);
    match tokio::task::spawn_blocking(call).await {
        Ok(Ok(result)) => ok(result),
        Ok(Err((code, message))) => err(code, message),
        Err(e) => err("internal", e.to_string()),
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
    async fn plugins_reach_todos_without_a_worker() {
        let home = std::env::temp_dir().join(format!("frogg-bridge-{}", uuid::Uuid::new_v4()));
        let repo = home.join("repo");
        std::fs::create_dir_all(home.join("projects")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let ts = "2026-01-01T00:00:00.000Z";
        let project = json!([{ "projectId": "p1", "rootPath": repo, "kind": "git",
            "displayName": "repo", "createdAt": ts, "updatedAt": ts, "archivedAt": null }]);
        std::fs::write(home.join("projects/projects.json"), project.to_string()).unwrap();
        let svc = Services {
            agents: Some(Hub::load(&home)),
            ..Default::default()
        };
        assert_eq!(availability(&svc)["todos"], true);
        let call = |method: &'static str, args: Value| {
            let svc = svc.clone();
            async move {
                let params = json!({ "method": method, "args": args });
                answer(&svc, "todos.call", &params).await
            }
        };
        let poll = {
            let svc = svc.clone();
            tokio::spawn(async move { answer(&svc, "todos.changes", &json!({})).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let input = json!({ "title": "Ship", "priority": "high", "category": "x" });
        let made = call("create", json!(["p1", input])).await["result"].clone();
        assert_eq!(
            (&made["title"], &made["claimedBy"]),
            (&json!("Ship"), &json!([]))
        );
        assert_eq!(made["projectId"], "p1");
        // Another test's change may come first: the buffer is the process's.
        let first = poll.await.unwrap()["result"].clone();
        assert!(first["seq"].as_u64().unwrap() >= 1);
        assert_eq!(first["changes"][0]["kind"], "upsert");

        let id = made["id"].clone();
        let noted = call("addNote", json!(["p1", id, "seen"])).await;
        assert_eq!(noted["result"], Value::Null, "{noted}");
        assert!(noted.get("error").is_none());
        call("setStatus", json!(["p1", id, "review", "by hand"])).await;
        call("update", json!(["p1", id, { "category": null }])).await;
        let got = call("get", json!(["p1", id])).await["result"].clone();
        assert_eq!(
            (&got["status"], &got["category"]),
            (&json!("review"), &Value::Null)
        );
        assert_eq!(got["progress"][0]["note"], "seen");
        assert!(got["progress"][0].get("agentId").is_none());
        assert_eq!(got["progress"][1]["note"], "by hand");
        assert_eq!(got["plan"], Value::Null);
        let only = json!(["p1", { "status": ["done"] }]);
        assert_eq!(call("list", only).await["result"], json!([]));
        let all = call("list", json!(["p1", null])).await;
        assert_eq!(all["result"].as_array().unwrap().len(), 1);

        for (method, args, code) in [
            ("get", json!(["p1", "nope"]), "not_found"),
            ("list", json!(["p2"]), "not_found"),
            ("create", json!(["p1", { "title": " " }]), "invalid_request"),
            ("setStatus", json!(["p1", id, "claimed"]), "invalid_request"),
            ("drop", json!([]), "invalid_request"),
        ] {
            let refused = call(method, args).await;
            assert_eq!(refused["error"]["code"], code, "{method}: {refused}");
        }
        std::fs::remove_dir_all(home).ok();
    }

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
