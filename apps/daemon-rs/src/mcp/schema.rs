//! The checks zod makes on a `tools/call`, for a daemon with no Node worker to make them:
//! arguments against the tool's listed JSON schema, worded as the MCP SDK words them
//! (`Input validation error: Invalid arguments for tool X: <message> at <path>`).

use serde_json::{json, Map, Value};

/// Schemas `frogg-tools.ts` accepts for older create_agent calls but does not list.
fn legacy_create_agent(agent_scoped: bool) -> Value {
    let text = json!({ "type": "string" });
    let filled = json!({ "type": "string", "minLength": 1 });
    let count = json!({ "type": "integer", "exclusiveMinimum": 0 });
    let branch = |properties: Value, required: Value| {
        json!({ "type": "object", "properties": properties, "required": required,
                "additionalProperties": false })
    };
    let kind = |value: &str| json!({ "type": "string", "const": value });
    let target = json!({ "oneOf": [
        branch(json!({ "kind": kind("branch-off"), "worktreeSlug": filled,
                       "branchName": filled, "baseBranch": filled }), json!(["kind"])),
        branch(json!({ "kind": kind("checkout-branch"), "branch": filled }),
               json!(["kind", "branch"])),
        branch(json!({ "kind": kind("checkout-pr"), "githubPrNumber": count }),
               json!(["kind", "githubPrNumber"])),
    ] });
    let source = json!({ "oneOf": [
        branch(json!({ "kind": kind("directory"), "path": text }), json!(["kind"])),
        branch(json!({ "kind": kind("worktree"), "cwd": text, "target": target }),
               json!(["kind", "target"])),
    ] });
    let mut fields = json!({
        "relationship": { "oneOf": [
            branch(json!({ "kind": kind("subagent") }), json!(["kind"])),
            branch(json!({ "kind": kind("detached") }), json!(["kind"])),
        ] },
        "workspace": { "oneOf": [
            branch(json!({ "kind": kind("current"), "cwd": text }), json!(["kind"])),
            branch(json!({ "kind": kind("existing"), "workspaceId": filled, "cwd": text }),
                   json!(["kind", "workspaceId"])),
            branch(json!({ "kind": kind("create"), "source": source }),
                   json!(["kind", "source"])),
        ] },
    });
    if !agent_scoped {
        for key in ["cwd", "mode", "thinking"] {
            fields[key] = text.clone();
        }
        for key in ["worktreeName", "branchName", "baseBranch", "refName"] {
            fields[key] = filled.clone();
        }
        fields["features"] = json!({ "type": "object", "additionalProperties": {} });
        fields["githubPrNumber"] = count;
    }
    fields
}

const PLACEMENT_KEYS: [&str; 8] = [
    "relationship",
    "workspace",
    "cwd",
    "worktreeName",
    "branchName",
    "baseBranch",
    "refName",
    "githubPrNumber",
];

/// create_agent's schema for these arguments: strict, with the older placement fields in
/// place of `workspaceId` when any of them is given.
fn create_agent_schema(listed: &Value, agent_scoped: bool, args: &Value) -> Value {
    let mut schema = listed.clone();
    schema["additionalProperties"] = json!(false);
    if !PLACEMENT_KEYS.iter().any(|k| args.get(k).is_some()) {
        return schema;
    }
    if let Some(properties) = schema["properties"].as_object_mut() {
        properties.remove("workspaceId");
        if let Value::Object(fields) = legacy_create_agent(agent_scoped) {
            properties.extend(fields);
        }
    }
    if agent_scoped {
        if let Some(required) = schema["required"].as_array_mut() {
            required.extend([json!("relationship"), json!("workspace")]);
        }
    }
    schema
}

/// Checks `args` for `tool` and rewrites whole floats (`15.0`) as the integers they are.
/// Err: the tool error's text.
pub(super) fn check(
    tool: &str,
    listed: &Value,
    agent_scoped: bool,
    args: &mut Value,
) -> Result<(), String> {
    let schema = if tool == "create_agent" && args.is_object() {
        create_agent_schema(listed, agent_scoped, args)
    } else {
        listed.clone()
    };
    let mut check = Check {
        tool,
        issues: Vec::new(),
    };
    check.value(&schema, args, &mut Vec::new());
    if check.issues.is_empty() {
        check.refine(args);
    }
    if check.issues.is_empty() {
        return Ok(());
    }
    Err(format!(
        "MCP error -32602: Input validation error: Invalid arguments for tool {tool}: {}",
        check.issues.join("\n")
    ))
}

struct Check<'a> {
    tool: &'a str,
    issues: Vec<String>,
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// The words `frogg-tools.ts` gives a length limit instead of zod's.
fn length_message(tool: &str, path: &str, too_long: bool) -> Option<&'static str> {
    Some(match (tool, path, too_long) {
        ("create_agent", "title", false) => "Title is required",
        ("create_agent", "title", true) => "Title must be 60 characters or fewer",
        ("create_agent", "initialPrompt", false) => "initialPrompt is required",
        ("rename_workspace", "title", false) => "title is required",
        ("inspect_provider", "provider", false) => "provider is required",
        ("speak", "text", false) => "text is required",
        ("speak", "text", true) => "text must be 4000 characters or fewer",
        _ => return None,
    })
}

/// Whether the tool's zod schema trims this string before measuring it.
fn trims(tool: &str, path: &str) -> bool {
    match tool {
        "create_workspace" | "rename_workspace" => true,
        "create_agent" => matches!(path, "title" | "initialPrompt"),
        "inspect_provider" => path == "provider",
        "speak" => path == "text",
        _ => false,
    }
}

const BROWSER_ID_MESSAGE: &str =
    "browserId must be a real id returned by browser_new_tab or browser_list_tabs";

impl Check<'_> {
    fn issue(&mut self, path: &[String], message: impl std::fmt::Display) {
        self.issues.push(if path.is_empty() {
            message.to_string()
        } else {
            let mut dotted = path[0].clone();
            for part in &path[1..] {
                if !part.starts_with('[') {
                    dotted.push('.');
                }
                dotted.push_str(part);
            }
            format!("{message} at {dotted}")
        });
    }

    /// The issue for a value of the wrong type; `got` None when it is missing.
    fn wrong_type(&mut self, schema: &Value, got: Option<&Value>, path: &[String]) {
        if path == ["browserId"] {
            return self.issue(path, BROWSER_ID_MESSAGE);
        }
        if let Some(options) = schema["enum"].as_array() {
            let options: Vec<String> = options.iter().map(Value::to_string).collect();
            let options = options.join("|");
            return self.issue(path, format!("Invalid option: expected one of {options}"));
        }
        let expected = match schema["type"].as_str() {
            Some("integer") => "number",
            Some("object") if schema["additionalProperties"].is_object() => "record",
            Some(other) => other,
            None if schema["type"].is_array() => "string",
            None => "object",
        };
        let got = got.map_or("undefined", type_name);
        self.issue(
            path,
            format!("Invalid input: expected {expected}, received {got}"),
        );
    }

    fn value(&mut self, schema: &Value, value: &mut Value, path: &mut Vec<String>) {
        if schema["oneOf"].is_array() {
            return self.union(schema, value, path);
        }
        let types: Vec<&str> = match &schema["type"] {
            Value::String(one) => vec![one.as_str()],
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            _ => return,
        };
        let fits = types.iter().any(|t| match *t {
            "integer" => value.is_number(),
            other => other == type_name(value),
        });
        if !fits {
            return self.wrong_type(schema, Some(value), path);
        }
        if let Some(options) = schema["enum"].as_array() {
            if !options.contains(value) {
                self.wrong_type(schema, Some(value), path);
            }
            return;
        }
        match value {
            Value::Number(_) => self.number(schema, value, path),
            Value::String(text) => self.string(schema, text, path),
            Value::Array(items) => {
                let min = schema["minItems"].as_u64().unwrap_or(0);
                if (items.len() as u64) < min {
                    self.issue(
                        path,
                        format!("Too small: expected array to have >={min} items"),
                    );
                }
                for (index, item) in items.iter_mut().enumerate() {
                    path.push(format!("[{index}]"));
                    self.value(&schema["items"], item, path);
                    path.pop();
                }
            }
            Value::Object(map) => self.object(schema, map, path),
            _ => {}
        }
    }

    fn number(&mut self, schema: &Value, value: &mut Value, path: &[String]) {
        let Some(number) = value.as_f64() else { return };
        const SAFE: f64 = 9_007_199_254_740_991.0;
        if number.fract() == 0.0 && number.abs() <= SAFE {
            *value = json!(number as i64);
        } else if schema["type"] == "integer" && number.fract() != 0.0 {
            return self.issue(path, "Invalid input: expected int, received number");
        }
        if let Some(min) = schema["exclusiveMinimum"].as_f64() {
            if number <= min {
                self.issue(path, format!("Too small: expected number to be >{min}"));
            }
        }
        let max = schema["maximum"].as_f64().or_else(|| {
            // Any `.int()` is held to the safe range.
            (schema["type"] == "integer").then_some(SAFE)
        });
        if let Some(max) = max.filter(|max| number > *max) {
            self.issue(path, format!("Too big: expected number to be <={max}"));
        }
    }

    fn string(&mut self, schema: &Value, text: &str, path: &[String]) {
        let name = path.join(".");
        let measured = if trims(self.tool, &name) {
            text.trim()
        } else {
            text
        };
        let length = measured.encode_utf16().count() as u64;
        if let Some(pattern) = schema["pattern"].as_str() {
            if !crate::browser::tools::fits_pattern(&name, text) {
                if name == "browserId" {
                    self.issue(path, BROWSER_ID_MESSAGE);
                } else {
                    self.issue(
                        path,
                        format!("Invalid string: must match pattern /{pattern}/"),
                    );
                }
            }
            return;
        }
        if let Some(min) = schema["minLength"].as_u64().filter(|min| length < *min) {
            match length_message(self.tool, &name, false) {
                Some(message) => self.issue(path, message),
                None => self.issue(
                    path,
                    format!("Too small: expected string to have >={min} characters"),
                ),
            }
        }
        if let Some(max) = schema["maxLength"].as_u64().filter(|max| length > *max) {
            match length_message(self.tool, &name, true) {
                Some(message) => self.issue(path, message),
                None => self.issue(
                    path,
                    format!("Too big: expected string to have <={max} characters"),
                ),
            }
        }
    }

    fn object(&mut self, schema: &Value, map: &mut Map<String, Value>, path: &mut Vec<String>) {
        let empty = Map::new();
        let properties = schema["properties"].as_object().unwrap_or(&empty);
        for (key, property) in properties {
            path.push(key.clone());
            match map.get_mut(key) {
                Some(value) => self.value(property, value, path),
                None => {
                    let required = schema["required"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|k| k == key));
                    if required {
                        self.wrong_type(property, None, path);
                    }
                }
            }
            path.pop();
        }
        let extra = map.iter_mut().filter(|(k, _)| !properties.contains_key(*k));
        match &schema["additionalProperties"] {
            Value::Bool(false) => {
                let keys: Vec<String> = extra.map(|(k, _)| format!("\"{k}\"")).collect();
                match keys.len() {
                    0 => {}
                    1 => self.issue(path, format!("Unrecognized key: {}", keys[0])),
                    _ => self.issue(path, format!("Unrecognized keys: {}", keys.join(", "))),
                }
            }
            of @ Value::Object(_) => {
                for (key, value) in extra {
                    path.push(key.clone());
                    self.value(of, value, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    /// `z.discriminatedUnion`: the branch whose constant property matches.
    fn union(&mut self, schema: &Value, value: &mut Value, path: &mut Vec<String>) {
        let Value::Object(map) = value else {
            return self.wrong_type(schema, Some(value), path);
        };
        let branches = schema["oneOf"].as_array().cloned().unwrap_or_default();
        let discriminator = branches.iter().find_map(|b| {
            let properties = b["properties"].as_object()?;
            let (key, _) = properties.iter().find(|(_, p)| p.get("const").is_some())?;
            Some(key.clone())
        });
        let Some(key) = discriminator else { return };
        let constant = |branch: &Value| branch["properties"][&key]["const"].clone();
        let chosen = map.get(&key).cloned();
        match branches.iter().find(|b| Some(constant(b)) == chosen) {
            Some(branch) => self.object(branch, map, path),
            None => {
                let options: Vec<String> = branches
                    .iter()
                    .map(|b| format!("'{}'", constant(b).as_str().unwrap_or("")))
                    .collect();
                path.push(key);
                self.issue(
                    path,
                    format!(
                        "Invalid discriminator value. Expected {}",
                        options.join(" | ")
                    ),
                );
                path.pop();
            }
        }
    }

    /// The `.refine` checks a JSON schema does not carry.
    fn refine(&mut self, args: &Value) {
        let text = |key: &str| args[key].as_str().unwrap_or("");
        let pair = |value: &str| {
            value
                .split_once('/')
                .is_some_and(|(p, m)| !p.trim().is_empty() && !m.trim().is_empty())
        };
        let provider = ["provider".to_string()];
        match self.tool {
            "create_agent" if !pair(text("provider")) => self.issue(
                &provider,
                "provider must be provider/model, for example codex/gpt-5.4",
            ),
            "inspect_provider" if text("provider").contains('/') && !pair(text("provider")) => self
                .issue(
                    &provider,
                    "provider must be provider or provider/model, for example codex/gpt-5.4",
                ),
            "browser_wait" if text("text").is_empty() == text("url").is_empty() => {
                self.issue(&[], "browser_wait requires exactly one of text or url")
            }
            "browser_new_tab" | "browser_navigate"
                if args["url"].is_string() && !crate::browser::tools::is_http_url(text("url")) =>
            {
                self.issue(&["url".to_string()], "URL must use http/https only")
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(tool: &str, scoped: bool, mut args: Value) -> String {
        let listed = crate::mcp::catalog::schema(tool, scoped).expect("listed");
        match check(tool, &listed, scoped, &mut args) {
            Ok(()) => String::new(),
            Err(e) => {
                let prefix = format!(
                    "MCP error -32602: Input validation error: Invalid arguments for tool {tool}: "
                );
                e.strip_prefix(&prefix).expect("prefix").to_string()
            }
        }
    }

    /// Messages printed by zod 4.5 and the SDK's `getParseErrorMessage`.
    #[test]
    fn words_errors_like_zod() {
        assert_eq!(
            error("kill_terminal", true, json!({})),
            "Invalid input: expected string, received undefined at terminalId"
        );
        assert_eq!(
            error(
                "list_agents",
                true,
                json!({ "limit": 1.5, "sinceHours": 0, "statuses": ["idle", "x"] })
            ),
            "Too small: expected number to be >0 at sinceHours\n\
             Invalid option: expected one of \"initializing\"|\"idle\"|\"running\"|\"error\"|\"closed\" at statuses[1]\n\
             Invalid input: expected int, received number at limit"
        );
        assert_eq!(
            error("list_agents", true, json!({ "limit": 201 })),
            "Too big: expected number to be <=200 at limit"
        );
        assert_eq!(
            error(
                "respond_to_permission",
                true,
                json!({ "agentId": "a", "requestId": "r", "response": { "behavior": "maybe" } })
            ),
            "Invalid discriminator value. Expected 'allow' | 'deny' at response.behavior"
        );
        assert_eq!(
            error(
                "update_agent",
                true,
                json!({ "agentId": "a", "labels": { "k": 1 }, "settings": { "x": 1, "model": null } })
            )
            .lines()
            .collect::<std::collections::BTreeSet<_>>(),
            [
                "Invalid input: expected string, received number at labels.k",
                "Unrecognized key: \"x\" at settings",
            ]
            .into()
        );
        assert_eq!(
            error("browser_snapshot", true, json!({ "browserId": "tab" })),
            format!("{BROWSER_ID_MESSAGE} at browserId")
        );
        assert_eq!(
            error(
                "rename_workspace",
                true,
                json!({ "title": "  ", "workspaceId": " " })
            )
            .lines()
            .count(),
            2
        );
    }

    #[test]
    fn create_agent_gives_its_own_reasons() {
        let args = |extra: Value| {
            let mut args =
                json!({ "title": "T", "provider": "claude/opus", "initialPrompt": "Go" });
            for (key, value) in extra.as_object().unwrap() {
                args[key] = value.clone();
            }
            args
        };
        assert_eq!(error("create_agent", true, args(json!({}))), "");
        let long = args(json!({ "title": "x".repeat(61) }));
        assert_eq!(
            error("create_agent", true, long),
            "Title must be 60 characters or fewer at title"
        );
        let padded = args(json!({ "title": format!("  {}  ", "x".repeat(60)) }));
        assert_eq!(error("create_agent", true, padded), "");
        assert_eq!(
            error("create_agent", true, args(json!({ "provider": "claude" }))),
            "provider must be provider/model, for example codex/gpt-5.4 at provider"
        );
        assert_eq!(
            error("create_agent", true, args(json!({ "cwd": "/x" })))
                .lines()
                .last(),
            Some("Unrecognized key: \"cwd\"")
        );
        // The older placement form.
        let placed = |kind: &str| {
            args(json!({ "relationship": { "kind": "subagent" }, "workspace": { "kind": kind } }))
        };
        assert_eq!(error("create_agent", true, placed("current")), "");
        assert_eq!(
            error("create_agent", true, placed("existing")),
            "Invalid input: expected string, received undefined at workspace.workspaceId"
        );
        assert_eq!(
            error("create_agent", false, args(json!({ "cwd": "/x" }))),
            ""
        );
    }

    #[test]
    fn whole_floats_become_integers() {
        let listed = crate::mcp::catalog::schema("list_agents", true).unwrap();
        let mut args = json!({ "limit": 15.0 });
        check("list_agents", &listed, true, &mut args).unwrap();
        assert_eq!(args, json!({ "limit": 15 }));
        // Node's passthrough: unknown keys are ignored.
        let mut args = json!({ "nope": 1 });
        check("list_agents", &listed, true, &mut args).unwrap();
    }
}
