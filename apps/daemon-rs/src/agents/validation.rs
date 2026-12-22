//! Checks an agent configuration without starting one (`agent-configuration-validator.ts`):
//! provider, model, mode, thinking option and `providerOptions`, for a Hub's
//! `hub.execution.agent.validate.request`.

use serde_json::{json, Value};

use super::{provider_rpc, providers, user_home, Hub};

/// What a `providerOptions` value may be; the 1.7 schemas (`providers/*/options.ts`).
enum Shape {
    Bool,
    Text,
    /// A whole number above 0.
    Port,
    OneOf(&'static [&'static str]),
    List(&'static Shape),
    /// Any keys, each with this value.
    Map(&'static Shape),
    /// Only these keys, all optional unless marked with `!`.
    Object(&'static [(&'static str, Shape)]),
    Either(&'static [Shape]),
    ClaudeFlags,
}

use Shape::*;

const TEXTS: Shape = List(&Text);

const CLAUDE_NETWORK: Shape = Object(&[
    ("allowedDomains", TEXTS),
    ("deniedDomains", TEXTS),
    ("strictAllowlist", Bool),
    ("allowManagedDomainsOnly", Bool),
    ("allowUnixSockets", TEXTS),
    ("allowAllUnixSockets", Bool),
    ("allowLocalBinding", Bool),
    ("allowMachLookup", TEXTS),
    ("httpProxyPort", Port),
    ("socksProxyPort", Port),
    (
        "tlsTerminate",
        Object(&[("caCertPath", Text), ("caKeyPath", Text)]),
    ),
]);

const CLAUDE_FILESYSTEM: Shape = Object(&[
    ("allowWrite", TEXTS),
    ("denyWrite", TEXTS),
    ("denyRead", TEXTS),
    ("allowRead", TEXTS),
    ("allowManagedReadPathsOnly", Bool),
    ("disabled", Bool),
]);

const CLAUDE: Shape = Object(&[
    ("allowedTools", TEXTS),
    ("disallowedTools", TEXTS),
    ("additionalDirectories", TEXTS),
    ("extraArgs", ClaudeFlags),
    (
        "sandbox",
        Object(&[
            ("enabled", Bool),
            ("failIfUnavailable", Bool),
            ("autoAllowBashIfSandboxed", Bool),
            ("excludedCommands", TEXTS),
            ("allowUnsandboxedCommands", Bool),
            ("network", CLAUDE_NETWORK),
            ("filesystem", CLAUDE_FILESYSTEM),
            ("ignoreViolations", Map(&TEXTS)),
            ("enableWeakerNestedSandbox", Bool),
            ("ripgrep", Object(&[("command!", Text), ("args", TEXTS)])),
        ]),
    ),
    (
        "settings",
        Object(&[
            (
                "permissions",
                Object(&[("allow", TEXTS), ("ask", TEXTS), ("deny", TEXTS)]),
            ),
            (
                "sandbox",
                Object(&[
                    ("enabled", Bool),
                    ("failIfUnavailable", Bool),
                    ("autoAllowBashIfSandboxed", Bool),
                    ("excludedCommands", TEXTS),
                    ("allowUnsandboxedCommands", Bool),
                    ("network", CLAUDE_NETWORK),
                    ("filesystem", CLAUDE_FILESYSTEM),
                ]),
            ),
        ]),
    ),
]);

/// Flags Frogg passes itself (`CLAUDE_RESERVED_EXTRA_ARGS`).
const CLAUDE_RESERVED_FLAGS: &[&str] = &[
    "continue",
    "fork-session",
    "include-partial-messages",
    "input-format",
    "mcp-config",
    "model",
    "output-format",
    "permission-mode",
    "permission-prompt-tool",
    "print",
    "replay-user-messages",
    "resume",
    "session-id",
    "setting-sources",
    "verbose",
];

const ALLOW_DENY: Shape = OneOf(&["allow", "deny"]);

const CODEX: Shape = Object(&[
    (
        "approval_policy",
        Either(&[
            OneOf(&["untrusted", "on-request", "never"]),
            Object(&[(
                "granular!",
                Object(&[
                    ("sandbox_approval", Bool),
                    ("rules", Bool),
                    ("mcp_elicitations", Bool),
                    ("request_permissions", Bool),
                    ("skill_approval", Bool),
                ]),
            )]),
        ]),
    ),
    (
        "sandbox_mode",
        OneOf(&["read-only", "workspace-write", "danger-full-access"]),
    ),
    (
        "sandbox_workspace_write",
        Object(&[
            ("writable_roots", TEXTS),
            ("network_access", Bool),
            ("exclude_slash_tmp", Bool),
            ("exclude_tmpdir_env_var", Bool),
        ]),
    ),
    (
        "web_search",
        OneOf(&["disabled", "cached", "indexed", "live"]),
    ),
    (
        "features",
        Object(&[
            (
                "network_proxy",
                Either(&[
                    Bool,
                    Object(&[
                        ("enabled", Bool),
                        ("proxy_url", Text),
                        ("socks_url", Text),
                        ("enable_socks5", Bool),
                        ("enable_socks5_udp", Bool),
                        ("allow_local_binding", Bool),
                        ("allow_upstream_proxy", Bool),
                        ("dangerously_allow_all_unix_sockets", Bool),
                        ("dangerously_allow_non_loopback_proxy", Bool),
                        ("domains", Map(&ALLOW_DENY)),
                        ("unix_sockets", Map(&ALLOW_DENY)),
                    ]),
                ]),
            ),
            ("multi_agent_v2", Bool),
        ]),
    ),
]);

const ACTION: Shape = OneOf(&["ask", "allow", "deny"]);
const RULE: Shape = Either(&[ACTION, Map(&ACTION)]);

const OPENCODE: Shape = Object(&[(
    "permission",
    Either(&[
        ACTION,
        Object(&[
            ("read", RULE),
            ("edit", RULE),
            ("glob", RULE),
            ("grep", RULE),
            ("list", RULE),
            ("bash", RULE),
            ("task", RULE),
            ("external_directory", RULE),
            ("todowrite", ACTION),
            ("question", ACTION),
            ("webfetch", ACTION),
            ("websearch", ACTION),
            ("codesearch", ACTION),
            ("repo_clone", RULE),
            ("repo_overview", RULE),
            ("lsp", RULE),
            ("doom_loop", ACTION),
            ("skill", RULE),
        ]),
    ]),
)]);

/// Providers without options of their own take an empty object only.
const NONE: Shape = Object(&[]);

fn received(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

fn issue(path: &[Value], message: String) -> Value {
    json!({ "path": path, "message": message })
}

impl Shape {
    /// Adds what is wrong with `value`, found at `path`; the messages are zod's.
    fn check(&self, value: Option<&Value>, path: &[Value], issues: &mut Vec<Value>) {
        let at = |key: Value| [path, &[key]].concat();
        let mut expected = |what: &str| {
            let message = format!(
                "Invalid input: expected {what}, received {}",
                received(value)
            );
            issues.push(issue(path, message));
        };
        match self {
            Bool if !value.is_some_and(Value::is_boolean) => expected("boolean"),
            Text if !value.is_some_and(Value::is_string) => expected("string"),
            Bool | Text => {}
            Port => match value.and_then(Value::as_f64) {
                None => expected("number"),
                Some(n) if n.fract() != 0.0 => expected("int"),
                Some(n) if n <= 0.0 => {
                    let message = "Too small: expected number to be >0";
                    issues.push(issue(path, message.into()));
                }
                Some(_) => {}
            },
            OneOf(options) => {
                let given = value.and_then(Value::as_str);
                if !given.is_some_and(|v| options.contains(&v)) {
                    let options: Vec<String> = options.iter().map(|o| format!("\"{o}\"")).collect();
                    let message = format!("Invalid option: expected one of {}", options.join("|"));
                    issues.push(issue(path, message));
                }
            }
            List(item) => match value.and_then(Value::as_array) {
                None => expected("array"),
                Some(items) => {
                    for (i, value) in items.iter().enumerate() {
                        item.check(Some(value), &at(json!(i)), issues);
                    }
                }
            },
            Map(item) => match value.and_then(Value::as_object) {
                None => expected("record"),
                Some(entries) => {
                    for (key, value) in entries {
                        item.check(Some(value), &at(json!(key)), issues);
                    }
                }
            },
            Object(fields) => {
                let Some(entries) = value.and_then(Value::as_object) else {
                    return expected("object");
                };
                for (field, shape) in *fields {
                    let key = field.trim_end_matches('!');
                    let value = entries.get(key);
                    if value.is_some() || key != *field {
                        shape.check(value, &at(json!(key)), issues);
                    }
                }
                let known = |key: &str| fields.iter().any(|(f, _)| f.trim_end_matches('!') == key);
                let unknown: Vec<String> = entries
                    .keys()
                    .filter(|key| !known(key))
                    .map(|key| format!("\"{key}\""))
                    .collect();
                if !unknown.is_empty() {
                    let plural = if unknown.len() > 1 { "s" } else { "" };
                    let message = format!("Unrecognized key{plural}: {}", unknown.join(", "));
                    issues.push(issue(path, message));
                }
            }
            Either(shapes) => {
                let mut all = Vec::new();
                for shape in *shapes {
                    let before = all.len();
                    shape.check(value, path, &mut all);
                    if all.len() == before {
                        return;
                    }
                }
                issues.append(&mut all);
            }
            ClaudeFlags => {
                let Some(flags) = value.and_then(Value::as_object) else {
                    return expected("record");
                };
                for (name, value) in flags {
                    let letters =
                        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
                    let message = if !(value.is_string() || value.is_null()) {
                        let received = received(Some(value));
                        format!("Invalid input: expected string, received {received}")
                    } else if !name.starts_with(|c: char| c.is_ascii_lowercase())
                        || !name.chars().all(letters)
                    {
                        "Extra Claude flags are lower-case names without the leading dashes".into()
                    } else if CLAUDE_RESERVED_FLAGS.contains(&name.as_str()) {
                        "Frogg sets this Claude flag itself".into()
                    } else {
                        continue;
                    };
                    issues.push(issue(&at(json!(name)), message));
                }
            }
        }
    }
}

/// `validateProviderOptions`: what is wrong with `options` for a provider built on `extends`.
fn option_issues(extends: &str, options: Option<&Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    if options.is_some() {
        let shape = match extends {
            "claude" => CLAUDE,
            "codex" => CODEX,
            "opencode" => OPENCODE,
            _ => NONE,
        };
        shape.check(options, &[json!("providerOptions")], &mut issues);
    }
    issues
}

/// Whether a model goes by `name`, its id or an alias.
fn named(model: &Value, name: &str) -> bool {
    let aliases = model["aliases"].as_array().into_iter().flatten();
    model["id"] == name || aliases.into_iter().any(|a| a == name)
}

/// `validateAgentConfigurationAgainstProvider`; `entry` is the provider's snapshot entry.
fn config_issues(input: &Value, entry: &Value, allowed: Option<&[String]>) -> Vec<Value> {
    let text = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    };
    let provider = text("provider").unwrap_or("");
    let mut issues = Vec::new();
    let mut add = |key: &str, message: String| issues.push(issue(&[json!(key)], message));

    let models = entry["models"].as_array().into_iter().flatten();
    let selectable: Vec<&Value> = models.filter(|m| m["isSelectable"] != false).collect();
    let permitted = |m: &&&Value| allowed.is_none_or(|list| list.iter().any(|name| named(m, name)));
    let models: Vec<&Value> = selectable.iter().filter(permitted).copied().collect();
    let requested = text("model");
    let selected = match requested {
        Some(name) => models.iter().find(|m| named(m, name)),
        None => models
            .iter()
            .find(|m| m["isDefault"] == true)
            .or(models.first()),
    };
    match requested {
        Some(name) if selected.is_none() => {
            let blocked = selectable.iter().any(|m| named(m, name));
            add(
                "model",
                if blocked {
                    format!("Model '{name}' is not permitted for the selected account on provider '{provider}'")
                } else {
                    format!("Model '{name}' is not available for provider '{provider}'")
                },
            );
        }
        None if allowed.is_some() && models.is_empty() => {
            let message =
                format!("The selected account on provider '{provider}' permits no models");
            add("model", message);
        }
        _ => {}
    }
    let has = |list: Option<&Value>, id: &str| {
        let items = list.and_then(Value::as_array).into_iter().flatten();
        items.into_iter().any(|item| item["id"] == id)
    };
    if let Some(mode) = text("modeId").filter(|id| !has(entry.get("modes"), id)) {
        let message = format!("Mode '{mode}' is not available for provider '{provider}'");
        add("modeId", message);
    }
    let thinking = selected.and_then(|m| m.get("thinkingOptions"));
    if let Some(option) = text("thinkingOptionId").filter(|id| !has(thinking, id)) {
        let message =
            format!("Thinking option '{option}' is not available for provider '{provider}'");
        add("thinkingOptionId", message);
    }
    issues
}

/// `formatProviderOptionPath`.
fn option_path(path: &[Value]) -> String {
    let mut out = "providerOptions".to_string();
    for part in path {
        let plain = part.as_str().filter(|name| {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
            name.chars().all(word) && !name.starts_with(|c: char| c.is_ascii_digit())
        });
        match plain.filter(|name| !name.is_empty()) {
            Some(name) => out.push_str(&format!(".{name}")),
            None => out.push_str(&format!("[{part}]")),
        }
    }
    out
}

/// `ProviderOptionsValidationError` and `ToolPolicyUnsupportedError`: what stops an agent with
/// these provider options and tool policy, as the Hub's create error.
fn create_refusal(provider: &str, extends: &str, config: &Value) -> Option<Value> {
    let mut issues = option_issues(extends, config.get("providerOptions"));
    if !issues.is_empty() {
        let mut details = Vec::new();
        for issue in &mut issues {
            // Relative to the options here.
            if let Some(path) = issue["path"].as_array_mut().filter(|p| !p.is_empty()) {
                path.remove(0);
                let message = issue["message"].as_str().unwrap_or("");
                let path = issue["path"].as_array().map_or(&[][..], Vec::as_slice);
                details.push(format!("{}: {message}", option_path(path)));
            }
        }
        let details = details.join("; ");
        return Some(
            json!({ "code": "provider_options_invalid", "provider": provider,
            "issues": issues,
            "message": format!("Invalid providerOptions for '{provider}': {details}") }),
        );
    }
    let policy = config.get("toolPolicy").is_some_and(|p| !p.is_null());
    let supported = ["claude", "codex", "opencode"].contains(&extends);
    (policy && !supported).then(|| {
        json!({ "code": "tool_policy_unsupported", "provider": provider,
            "message": format!("Provider '{provider}' cannot preapprove exact MCP tools for unattended execution; select Claude, Codex, or OpenCode") })
    })
}

impl Hub {
    /// Why an agent with `config` cannot be made for the Hub, as `toHubCreateError` words it.
    pub fn refuse_owned(&self, config: &Value) -> Option<Value> {
        let provider = config["provider"].as_str().unwrap_or("");
        let listed = providers::listing(&self.home);
        // One that is not configured is refused by the create itself.
        let listed = listed.iter().find(|l| l.id == provider)?;
        create_refusal(provider, &listed.extends, config)
    }

    /// `ProviderSnapshotManager.validateAgentConfiguration`: what would stop an agent with this
    /// configuration, empty when nothing would.
    pub async fn validate_configuration(&self, input: &Value) -> Vec<Value> {
        let provider = input["provider"].as_str().unwrap_or("");
        let refused = |message: String| vec![issue(&[json!("provider")], message)];
        let Some(listed) = providers::listing(&self.home)
            .into_iter()
            .find(|l| l.id == provider)
        else {
            return refused(format!("Provider '{provider}' is not configured"));
        };
        if !listed.enabled {
            return refused(format!("Provider '{provider}' is disabled"));
        }
        let entry = self.provider_snapshot("", Some(provider)).await.pop();
        let entry = entry.unwrap_or_default();
        if entry["status"] != "ready" {
            let error = entry["error"]
                .as_str()
                .filter(|_| entry["status"] == "error");
            return refused(match error {
                Some(error) => error.to_string(),
                None => format!("Provider '{provider}' is not available"),
            });
        }
        // Absent: the active account. Null: the provider's own default.
        let account = input
            .get("providerAccountId")
            .map(|v| v.as_str().map(str::to_owned));
        let home = std::path::PathBuf::from(user_home());
        let allowed = provider_rpc::account_allowed_models(&self.home, &home, provider, account);
        let mut issues = config_issues(input, &entry, allowed.as_deref());
        issues.extend(option_issues(&listed.extends, input.get("providerOptions")));
        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(issues: &[Value]) -> Vec<String> {
        let line = |i: &Value| format!("{} {}", i["path"], i["message"].as_str().unwrap());
        issues.iter().map(line).collect()
    }

    #[test]
    fn a_refused_create_names_its_code_provider_and_issues() {
        let config = json!({ "providerOptions": { "allowedTools": [1] }, "toolPolicy": {} });
        let refused = create_refusal("mine", "claude", &config).unwrap();
        assert_eq!(refused["code"], "provider_options_invalid");
        assert_eq!(refused["provider"], "mine");
        assert_eq!(refused["issues"][0]["path"], json!(["allowedTools", 0]));
        assert_eq!(
            refused["message"],
            "Invalid providerOptions for 'mine': providerOptions.allowedTools[0]: \
             Invalid input: expected string, received number"
        );
        assert_eq!(option_path(&[json!("a-b")]), "providerOptions[\"a-b\"]");
        let policy = json!({ "toolPolicy": { "preapproved": [] } });
        let refused = create_refusal("pi", "pi", &policy).unwrap();
        assert_eq!(refused["code"], "tool_policy_unsupported");
        for (extends, config) in [("codex", policy), ("pi", json!({ "toolPolicy": null }))] {
            assert_eq!(create_refusal("x", extends, &config), None);
        }
    }

    #[test]
    fn checks_provider_options() {
        let check =
            |extends: &str, options: Value| messages(&option_issues(extends, Some(&options)));
        assert!(option_issues("claude", None).is_empty());
        let fine = json!({ "allowedTools": ["Bash"], "extraArgs": { "chrome": null },
            "sandbox": { "network": { "httpProxyPort": 80 }, "ripgrep": { "command": "rg" } } });
        assert_eq!(check("claude", fine), [""; 0]);
        assert_eq!(
            check(
                "claude",
                json!({ "allowedTools": [1], "model": "x",
                "extraArgs": { "resume": null, "--x": null }, "sandbox": { "ripgrep": {} } })
            ),
            [
                r#"["providerOptions","allowedTools",0] Invalid input: expected string, received number"#,
                r#"["providerOptions","extraArgs","resume"] Frogg sets this Claude flag itself"#,
                r#"["providerOptions","extraArgs","--x"] Extra Claude flags are lower-case names without the leading dashes"#,
                r#"["providerOptions","sandbox","ripgrep","command"] Invalid input: expected string, received undefined"#,
                r#"["providerOptions"] Unrecognized key: "model""#,
            ]
        );
        let fine = json!({ "approval_policy": { "granular": { "rules": true } },
            "features": { "network_proxy": { "domains": { "a.example": "allow" } } } });
        assert_eq!(check("codex", fine), [""; 0]);
        assert_eq!(
            check("codex", json!({ "sandbox_mode": "none" })),
            [
                r#"["providerOptions","sandbox_mode"] Invalid option: expected one of "read-only"|"workspace-write"|"danger-full-access""#
            ]
        );
        let fine = json!({ "permission": { "bash": { "git *": "allow" }, "edit": "ask" } });
        assert_eq!(check("opencode", fine), [""; 0]);
        assert_eq!(
            check("opencode", json!({ "permission": { "bash": 1 } })).len(),
            3
        );
        assert_eq!(check("acp", json!({})), [""; 0]);
        assert_eq!(check("acp", json!({ "a": 1, "b": 1 })).len(), 1);
    }

    #[test]
    fn checks_model_mode_and_thinking() {
        let entry = json!({
            "models": [
                { "id": "big", "aliases": ["b"], "isDefault": true, "thinkingOptions": [{ "id": "high" }] },
                { "id": "small" }, { "id": "old", "isSelectable": false },
            ],
            "modes": [{ "id": "ask" }],
        });
        let check = |mut input: Value, allowed: Option<&[&str]>| {
            input["provider"] = json!("p");
            let allowed = allowed.map(|a| a.iter().map(|m| m.to_string()).collect::<Vec<_>>());
            messages(&config_issues(&input, &entry, allowed.as_deref()))
        };
        let fine = json!({ "model": "b", "modeId": "ask", "thinkingOptionId": "high" });
        assert_eq!(check(fine, Some(&["big"])), [""; 0]);
        assert_eq!(check(json!({ "thinkingOptionId": "high" }), None), [""; 0]);
        assert_eq!(
            check(
                json!({ "model": "small", "modeId": "x", "thinkingOptionId": "high" }),
                None
            ),
            [
                r#"["modeId"] Mode 'x' is not available for provider 'p'"#,
                r#"["thinkingOptionId"] Thinking option 'high' is not available for provider 'p'"#,
            ]
        );
        assert_eq!(
            check(json!({ "model": "old" }), None),
            [r#"["model"] Model 'old' is not available for provider 'p'"#]
        );
        assert_eq!(
            check(json!({ "model": "small" }), Some(&["b"])),
            [
                r#"["model"] Model 'small' is not permitted for the selected account on provider 'p'"#
            ]
        );
        assert_eq!(
            check(json!({}), Some(&[])),
            [r#"["model"] The selected account on provider 'p' permits no models"#]
        );
    }
}
