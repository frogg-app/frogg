//! The chat profile (`chat-profile.ts` and `providers/claude/chat-options.ts`): an agent in
//! a chat's own folder (`$FROGG_HOME/chats/<id>`) belongs to no project. It gets no shell,
//! skills, plugins, MCP servers or user settings, reads files, writes only inside its own
//! folder, and may search the web unless that is turned off.
//!
//! The profile follows from the folder at every launch, so no stored or client-sent setting
//! can switch it off. `config.chat` in a [`TurnInput`] tells the provider to enforce it; it
//! is never stored in the agent's config.

use std::path::{Component, Path};

use serde_json::{json, Map, Value};

use super::provider::{Provider, TurnInput};
use crate::workspaces::placement;

/// `CHAT_WEB_ACCESS_FEATURE_ID`.
pub const WEB_ACCESS: &str = "web_access";

const SYSTEM_PROMPT: &str = "You are in a standalone chat that is not attached to any project. \
You can read files anywhere on this machine, but you cannot run shell commands \
and you can only create or edit files inside the current working directory. \
When the user wants a change made elsewhere, show them the change to apply themselves.";

/// Settings that could widen what a chat reaches.
const WIDENING: [&str; 4] = ["mcpServers", "toolPolicy", "providerOptions", "modeId"];

/// True for a chat's own folder (`isChatCwd`); the chats root itself is not a chat.
pub fn is_chat(home: &Path, cwd: &str) -> bool {
    // Asked for every agent snapshot: only a likely path is resolved on disk.
    Path::new(cwd)
        .components()
        .any(|c| c == Component::Normal("chats".as_ref()))
        && placement::relative_inside(
            &home.join("chats").to_string_lossy(),
            &placement::resolve(cwd),
        )
        .is_some_and(|rest| !rest.is_empty())
}

/// `sanitizeChatSessionConfig`.
pub fn sanitize(config: &mut Map<String, Value>) {
    for key in WIDENING {
        config.remove(key);
    }
}

pub fn supported(provider: &dyn Provider) -> bool {
    provider.capabilities()["supportsChatProfile"] == true
}

pub fn unsupported(provider: &str) -> String {
    format!("Provider '{provider}' is not available in chats")
}

/// `applyChatLaunchConfig`: turns a launch into a chat's.
pub fn apply(input: &mut TurnInput) {
    input.mcp_servers = None;
    input.provider_options = None;
    input.mode_id = Some("default".into());
    if !input.config.is_object() {
        input.config = json!({});
    }
    if let Some(config) = input.config.as_object_mut() {
        sanitize(config);
        let append = [
            config
                .get("daemonAppendSystemPrompt")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or(""),
            SYSTEM_PROMPT,
        ];
        let append: Vec<&str> = append.into_iter().filter(|p| !p.is_empty()).collect();
        config.insert(
            "daemonAppendSystemPrompt".into(),
            json!(append.join("\n\n")),
        );
        config.insert("chat".into(), json!(true));
    }
    // A resumed session starts from its handle's settings.
    if let Some(metadata) = input
        .persistence
        .as_mut()
        .and_then(|p| p.get_mut("metadata"))
        .and_then(Value::as_object_mut)
    {
        sanitize(metadata);
    }
}

/// True when a launch config is a chat's.
pub fn enforced(config: &Value) -> bool {
    config.get("chat") == Some(&Value::Bool(true))
}

pub fn web_access(config: &Value) -> bool {
    config.pointer("/featureValues/web_access") != Some(&Value::Bool(false))
}

/// The toggle a chat shows (`CLAUDE_CHAT_WEB_ACCESS_FEATURE`), before `others`.
pub fn features(config: &Value, others: Option<Value>) -> Value {
    let mut out = vec![json!({
        "type": "toggle", "id": WEB_ACCESS, "label": "Web",
        "description": "Let this chat search and fetch web pages",
        "tooltip": "Toggle web access", "icon": "globe", "value": web_access(config),
    })];
    if let Some(Value::Array(others)) = others {
        out.extend(others);
    }
    Value::Array(out)
}

/// The only built-in tools a chat has (`buildClaudeChatOptions`).
pub fn tools(config: &Value) -> Vec<&'static str> {
    let mut tools = vec!["Read", "Glob", "Grep", "Write", "Edit", "AskUserQuestion"];
    if web_access(config) {
        tools.extend(["WebSearch", "WebFetch"]);
    }
    tools
}

/// `resolveClaudeChatPermission`: the answer to a tool call, or None to ask the user
/// (questions only).
pub fn decide(tool: &str, input: &Value, cwd: &str, web: bool) -> Option<Value> {
    let allow = || Some(json!({ "behavior": "allow" }));
    let deny = |message: String| Some(json!({ "behavior": "deny", "message": message }));
    match tool {
        "AskUserQuestion" => None,
        "Read" | "Glob" | "Grep" => allow(),
        "WebSearch" | "WebFetch" if web => allow(),
        "WebSearch" | "WebFetch" => deny("Web access is turned off for this chat.".into()),
        "Write" | "Edit" => {
            let inside = input
                .get("file_path")
                .and_then(Value::as_str)
                // Claude expands `~`, so such a path is not inside the folder.
                .filter(|p| !p.starts_with('~'))
                .is_some_and(|p| {
                    let target = Path::new(cwd).join(p);
                    Path::new(&placement::resolve(&target.to_string_lossy()))
                        .starts_with(placement::resolve(cwd))
                });
            if inside {
                return allow();
            }
            deny("Chats can only create or edit files inside the chat's own directory.".into())
        }
        _ => deny(format!("The {tool} tool is not available in chats.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_folder_inside_the_chats_root_is_a_chat() {
        let home = Path::new("/srv/home");
        assert!(is_chat(home, "/srv/home/chats/a"));
        assert!(is_chat(home, "/srv/home/chats/a/sub"));
        assert!(!is_chat(home, "/srv/home/chats"));
        assert!(!is_chat(home, "/srv/home/chats/../work"));
        assert!(!is_chat(home, "/srv/chats/a"));
    }

    #[test]
    fn tool_calls_are_decided_without_the_user() {
        let ask = |tool: &str, input: Value, web| {
            decide(tool, &input, "/c/one", web).map(|d| d["behavior"] == "allow")
        };
        assert_eq!(
            ask("Read", json!({ "file_path": "/etc/hosts" }), true),
            Some(true)
        );
        assert_eq!(ask("Bash", json!({ "command": "ls" }), true), Some(false));
        assert_eq!(ask("mcp__x__y", json!({}), true), Some(false));
        assert_eq!(ask("AskUserQuestion", json!({}), true), None);
        assert_eq!(ask("WebFetch", json!({}), true), Some(true));
        assert_eq!(ask("WebFetch", json!({}), false), Some(false));
        for (path, allowed) in [
            ("/c/one/a.md", true),
            ("a/b.md", true),
            ("/c/one-more/a.md", false),
            ("../two/a.md", false),
            ("~/a.md", false),
        ] {
            assert_eq!(
                ask("Write", json!({ "file_path": path }), true),
                Some(allowed),
                "{path}"
            );
        }
        assert_eq!(ask("Edit", json!({}), true), Some(false));
    }
}
