//! The Frogg tools in Oh My Pi (`omp/host-tools.ts`). It takes no MCP servers: the host names
//! its tools over the RPC connection and runs the calls that come back. They go to the daemon's
//! own MCP endpoint with the agent's credential, as other providers' calls do.

use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::body::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

use super::pi::PiProcess;

const LIST_TIMEOUT: Duration = Duration::from_secs(20);
const REGISTER_TIMEOUT: Duration = Duration::from_secs(60);

/// The daemon's MCP endpoint as one agent sees it.
#[derive(Clone)]
struct Endpoint {
    url: String,
    authorization: Option<String>,
    client: Client<HttpConnector, Full<Bytes>>,
}

impl Endpoint {
    fn new(servers: Option<&Value>) -> Option<Self> {
        let server = servers?.get(super::FROGG_MCP_SERVER)?;
        let header = server.pointer("/headers/Authorization");
        Some(Self {
            url: server.get("url")?.as_str()?.to_string(),
            authorization: header.and_then(Value::as_str).map(str::to_owned),
            client: Client::builder(TokioExecutor::new()).build_http(),
        })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut request = hyper::Request::post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(authorization) = &self.authorization {
            request = request.header("authorization", authorization);
        }
        let request = request
            .body(Full::new(Bytes::from(body.to_string())))
            .map_err(|e| e.to_string())?;
        let response = self.client.request(request).await;
        let response = response.map_err(|e| format!("The Frogg tools cannot be reached: {e}"))?;
        let status = response.status();
        let body = response.into_body().collect().await;
        let body = body.map_err(|e| e.to_string())?.to_bytes();
        let mut reply = read_reply(&String::from_utf8_lossy(&body))
            .ok_or_else(|| format!("The Frogg tools answered with status {status}"))?;
        if let Some(message) = reply.pointer("/error/message").and_then(Value::as_str) {
            return Err(message.to_string());
        }
        Ok(reply["result"].take())
    }
}

/// The JSON-RPC reply in a body that is plain JSON or an event stream.
fn read_reply(body: &str) -> Option<Value> {
    let events = body.lines().filter_map(|l| l.strip_prefix("data:"));
    std::iter::once(body)
        .chain(events)
        .filter_map(|text| serde_json::from_str::<Value>(text.trim()).ok())
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
}

/// `serializeOmpHostTools`.
fn definitions(listed: &Value) -> Vec<Value> {
    let tools = listed["tools"].as_array().into_iter().flatten();
    tools
        .map(|tool| {
            let mut definition = json!({
                "name": tool["name"],
                "description": tool["description"].as_str().unwrap_or(""),
                "loadMode": "essential",
                "parameters": tool["inputSchema"],
            });
            if let Some(title) = tool["title"].as_str() {
                definition["label"] = json!(title);
            }
            definition
        })
        .collect()
}

/// `toOmpHostToolResult`.
fn result_frame(id: &str, outcome: Result<Value, String>) -> Value {
    let result = match outcome {
        Ok(result) => {
            let mut mapped = json!({ "content": result.get("content").unwrap_or(&json!([])) });
            for (from, to) in [("structuredContent", "details"), ("isError", "isError")] {
                if let Some(value) = result.get(from) {
                    mapped[to] = value.clone();
                }
            }
            mapped
        }
        Err(error) => json!({
            "content": [{ "type": "text", "text": error }], "details": {}, "isError": true,
        }),
    };
    let mut frame = json!({ "type": "host_tool_result", "id": id });
    if let Some(failed) = result.get("isError") {
        frame["isError"] = failed.clone();
    }
    frame["result"] = result;
    frame
}

/// Gives the process the Frogg tools of this agent, if it has any, and answers its calls
/// (`frames`) for as long as it lives.
pub(super) async fn register(
    process: &Arc<PiProcess>,
    servers: Option<&Value>,
    frames: mpsc::UnboundedReceiver<Value>,
) -> Result<(), String> {
    let Some(endpoint) = Endpoint::new(servers) else {
        return Ok(());
    };
    let listed = tokio::time::timeout(LIST_TIMEOUT, endpoint.request("tools/list", json!({})));
    let listed = listed.await.map_err(|_| "tools/list timed out")??;
    tokio::spawn(answer(Arc::downgrade(process), endpoint, frames));
    let tools = json!({ "type": "set_host_tools", "tools": definitions(&listed) });
    let set = process.request(tools, Some(REGISTER_TIMEOUT)).await;
    set.map(|_| ())
}

/// Ends with the process, and the calls that run with it.
async fn answer(
    process: Weak<PiProcess>,
    endpoint: Endpoint,
    mut frames: mpsc::UnboundedReceiver<Value>,
) {
    let mut running = JoinSet::new();
    let mut calls: HashMap<String, AbortHandle> = HashMap::new();
    loop {
        let frame = tokio::select! {
            frame = frames.recv() => match frame {
                Some(frame) => frame,
                None => return,
            },
            Some(ended) = running.join_next() => {
                if let Ok(id) = ended {
                    calls.remove(&id);
                }
                continue;
            }
        };
        let text = |key: &str| frame[key].as_str().unwrap_or("").to_string();
        match frame["type"].as_str() {
            Some("host_tool_call") => {
                let (id, process, endpoint) = (text("id"), process.clone(), endpoint.clone());
                let params = json!({ "name": frame["toolName"], "arguments": frame["arguments"] });
                let call = id.clone();
                let handle = running.spawn(async move {
                    let outcome = endpoint.request("tools/call", params).await;
                    if let Some(process) = process.upgrade() {
                        let _ = process.send(&result_frame(&call, outcome)).await;
                    }
                    call
                });
                calls.insert(id, handle);
            }
            // It expects no answer to a call it gave up.
            Some("host_tool_cancel") => {
                if let Some(call) = calls.remove(&text("targetId")) {
                    call.abort();
                }
            }
            _ => {}
        }
    }
}
