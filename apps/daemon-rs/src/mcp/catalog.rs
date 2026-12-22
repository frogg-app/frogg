//! `initialize` and `tools/list` from `tools.json`: Node's catalog captured per caller shape
//! and optional tool group by `packages/server/src/server/agent/mcp-tools-fixture.test.ts`.

use std::sync::OnceLock;

use serde_json::{json, Value};

fn fixture() -> &'static Value {
    static FIXTURE: OnceLock<Value> = OnceLock::new();
    FIXTURE.get_or_init(|| serde_json::from_str(include_str!("tools.json")).expect("tools.json"))
}

/// What this host registers for one caller (`createFroggToolCatalog` options).
#[derive(Debug, Default)]
pub struct Host {
    agent_scoped: bool,
    browser: bool,
    todos: bool,
    connectors: bool,
    /// A voice caller context changes the catalog (speak, cwd locks): Node answers.
    voice: bool,
    /// A caller in this front's native voice mode: `speak` listed and served here.
    speak: bool,
}

impl Host {
    /// From `/internal/front/mcp`. A Node without `toolGroups` predates the native list,
    /// so everything is left to it.
    pub fn from_info(info: &Value, caller: Option<&str>) -> Self {
        let groups = info.get("toolGroups");
        let flag = |key: &str| {
            groups
                .and_then(|g| g.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let speak = caller.is_some_and(crate::voice::callers::is_caller);
        let voice = groups.is_none()
            || !speak
                && caller.is_some_and(|id| {
                    info.get("voiceCallers")
                        .and_then(Value::as_array)
                        .is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(id)))
                });
        Host {
            agent_scoped: caller.is_some(),
            browser: flag("browser"),
            todos: flag("todos"),
            connectors: flag("connectors"),
            voice,
            speak,
        }
    }

    pub fn native(&self) -> bool {
        !self.voice
    }

    /// The result for a request this module answers; None leaves it to Node (including
    /// malformed params, so Node's validation errors stay the reference).
    pub fn answer(&self, message: &Value) -> Option<Value> {
        if !self.native() {
            return None;
        }
        let params = message.get("params");
        match message.get("method").and_then(Value::as_str)? {
            "initialize" => {
                let requested = params?.get("protocolVersion")?.as_str()?;
                params?.get("capabilities")?.as_object()?;
                let client = params?.get("clientInfo")?;
                client.get("name")?.as_str()?;
                client.get("version")?.as_str()?;
                Some(initialize(requested))
            }
            "tools/list" => {
                if params.is_some_and(|p| !p.is_object()) {
                    return None;
                }
                Some(json!({ "tools": self.tools() }))
            }
            _ => None,
        }
    }

    /// `tools/list`, in Node's registration order.
    pub fn tools(&self) -> Vec<Value> {
        let fixture = fixture();
        let group = |name: &str| {
            fixture["groups"][name]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        let mut tools = Vec::new();
        // `enableVoiceTools`: registered before every other tool.
        if self.speak {
            tools.extend(group("speak"));
        }
        if self.browser {
            tools.extend(group("browser"));
        }
        let shape = if self.agent_scoped { "agent" } else { "top" };
        tools.extend(fixture[shape].as_array().cloned().unwrap_or_default());
        if self.todos {
            tools.extend(group("todos"));
        }
        if self.connectors {
            tools.extend(group("connectors"));
        }
        tools
    }

    /// The tool's listed definition, when this host registers it.
    pub fn tool(&self, name: &str) -> Option<Value> {
        self.tools().into_iter().find(|t| t["name"] == name)
    }
}

/// The input schema of `name` as an agent or a top-level caller sees it, whatever groups
/// the host registers. None for a name no host lists.
pub(super) fn schema(name: &str, agent_scoped: bool) -> Option<Value> {
    let fixture = fixture();
    let shape = if agent_scoped { "agent" } else { "top" };
    let groups = fixture["groups"].as_object()?.values();
    std::iter::once(&fixture[shape])
        .chain(groups)
        .filter_map(Value::as_array)
        .flatten()
        .find(|tool| tool["name"] == name)
        .map(|tool| tool["inputSchema"].clone())
}

/// `Server._oninitialize`: the requested version when supported, else the latest.
fn initialize(requested: &str) -> Value {
    let fixture = fixture();
    let mut result = fixture["initialize"].clone();
    let supported = fixture["protocolVersions"]
        .as_array()
        .is_some_and(|v| v.iter().any(|x| x.as_str() == Some(requested)));
    if supported {
        result["protocolVersion"] = json!(requested);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(host: &Host) -> Vec<String> {
        host.tools()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn lists_groups_in_node_order() {
        let info = json!({ "toolGroups": { "browser": true, "todos": true, "connectors": true } });
        let host = Host::from_info(&info, Some("a"));
        let names = names(&host);
        assert_eq!(names.first().map(String::as_str), Some("browser_list_tabs"));
        assert_eq!(
            names.last().map(String::as_str),
            Some("call_connector_tool")
        );
        assert!(names.contains(&"todo_claim".to_string()));
        let bare = Host::from_info(&json!({ "toolGroups": {} }), None);
        assert_eq!(names_len(&bare), fixture()["top"].as_array().unwrap().len());
        // The agent-scoped create_agent takes no workspace placement.
        assert_ne!(bare.tool("create_agent"), host.tool("create_agent"));
    }

    fn names_len(host: &Host) -> usize {
        host.tools().len()
    }

    #[test]
    fn voice_callers_and_old_nodes_stay_in_node() {
        let info = json!({ "toolGroups": {}, "voiceCallers": ["v"] });
        assert!(!Host::from_info(&info, Some("v")).native());
        assert!(Host::from_info(&info, Some("w")).native());
        assert!(!Host::from_info(&json!({}), None).native());
    }

    #[test]
    fn native_voice_callers_list_speak_first() {
        let id = uuid::Uuid::new_v4().to_string();
        let token =
            crate::voice::callers::register(&id, std::sync::Arc::new(|_| Box::pin(async {})));
        // Even when a Node lists it too: the agent is in this front's voice mode.
        let info = json!({ "toolGroups": {}, "voiceCallers": [id] });
        let host = Host::from_info(&info, Some(&id));
        assert!(host.native());
        assert_eq!(names(&host).first().map(String::as_str), Some("speak"));
        assert_eq!(
            names(&host).len(),
            fixture()["agent"].as_array().unwrap().len() + 1
        );
        crate::voice::callers::unregister(&id, token);
        let host = Host::from_info(&json!({ "toolGroups": {} }), Some(&id));
        assert!(host.tool("speak").is_none());
    }

    #[test]
    fn initialize_negotiates_like_the_sdk() {
        let host = Host::from_info(&json!({ "toolGroups": {} }), None);
        let init = |v: &str| {
            host.answer(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": v, "capabilities": {},
                    "clientInfo": { "name": "c", "version": "1" } } }))
        };
        assert_eq!(init("2025-06-18").unwrap()["protocolVersion"], "2025-06-18");
        assert_eq!(init("1999").unwrap()["protocolVersion"], "2025-11-25");
        assert_eq!(
            init("2025-06-18").unwrap()["serverInfo"]["name"],
            "agent-mcp"
        );
        assert!(host
            .answer(&json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))
            .is_none());
    }
}
