//! Slash commands, skills, custom prompts and models (`listCommands`,
//! `listCodexSkills`, `listCodexCustomPrompts`, `expandCodexCustomPrompt` and
//! `listModels` in `codex-app-server-agent.ts`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// `CODEX_HOME` from the launch env, else the process env, else `~/.codex`.
pub fn codex_home(env: &[(String, String)]) -> PathBuf {
    env.iter()
        .rev()
        .find(|(k, _)| k == "CODEX_HOME")
        .map(|(_, v)| PathBuf::from(v))
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".codex"))
}

/// `parseFrontMatter`.
pub fn parse_front_matter(markdown: &str) -> (BTreeMap<String, String>, String) {
    let lines: Vec<&str> = markdown.split('\n').collect();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return (BTreeMap::new(), markdown.to_string());
    }
    let Some(end) = lines.iter().skip(1).position(|l| l.trim() == "---") else {
        return (BTreeMap::new(), markdown.to_string());
    };
    let end = end + 1;
    let mut front = BTreeMap::new();
    for line in &lines[1..end] {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(idx) = line.find(':').filter(|i| *i > 0) else {
            continue;
        };
        let key = line[..idx].trim();
        let mut value = line[idx + 1..].trim();
        value = value.strip_prefix(['\'', '"']).unwrap_or(value);
        value = value.strip_suffix(['\'', '"']).unwrap_or(value);
        if !key.is_empty() && !value.is_empty() {
            front.insert(key.to_string(), value.to_string());
        }
    }
    (front, lines[end + 1..].join("\n"))
}

fn command(name: &str, description: &str, hint: &str, kind: &str) -> Value {
    json!({ "name": name, "description": description, "argumentHint": hint, "kind": kind })
}

/// `listCodexCustomPrompts`: `$CODEX_HOME/prompts/*.md` as `prompts:<name>`.
pub fn custom_prompts(home: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(home.join("prompts")) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let file = e.file_name().to_string_lossy().into_owned();
            let name = file
                .strip_suffix(".md")
                .filter(|n| !n.is_empty())?
                .to_string();
            let content = std::fs::read_to_string(e.path()).ok()?;
            let (front, _) = parse_front_matter(&content);
            let description = front
                .get("description")
                .cloned()
                .unwrap_or_else(|| "Custom prompt".into());
            let hint = front
                .get("argument-hint")
                .or_else(|| front.get("argument_hint"))
                .cloned()
                .unwrap_or_default();
            Some(command(
                &format!("prompts:{name}"),
                &description,
                &hint,
                "command",
            ))
        })
        .collect();
    sort(&mut out);
    out
}

fn git_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

/// `listCodexSkills`: the filesystem fallback when `skills/list` fails.
pub fn filesystem_skills(cwd: &Path, home: &Path) -> Vec<Value> {
    let mut dirs = vec![cwd.join(".codex").join("skills")];
    if let Some(root) = git_root(cwd) {
        if let Some(parent) = cwd.parent() {
            dirs.push(parent.join(".codex").join("skills"));
        }
        dirs.push(root.join(".codex").join("skills"));
    }
    dirs.push(home.join("skills"));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(content) = std::fs::read_to_string(entry.path().join("SKILL.md")) else {
                continue;
            };
            let (front, _) = parse_front_matter(&content);
            let (Some(name), Some(description)) = (front.get("name"), front.get("description"))
            else {
                continue;
            };
            if seen.insert(name.clone()) {
                out.push(command(name, description, "", "skill"));
            }
        }
    }
    sort(&mut out);
    out
}

/// `enabledCodexSkills` over a `skills/list` response: (name, description, path).
pub fn app_server_skills(response: &Value) -> Vec<(String, String, String)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let entries = response.get("data").and_then(Value::as_array);
    for entry in entries.into_iter().flatten() {
        for skill in entry
            .get("skills")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if skill.get("enabled") == Some(&Value::Bool(false)) {
                continue;
            }
            let (Some(name), Some(path)) = (
                skill.get("name").and_then(Value::as_str),
                skill.get("path").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !seen.insert(name.to_string()) {
                continue;
            }
            let description = skill
                .get("description")
                .or_else(|| skill.get("shortDescription"))
                .and_then(Value::as_str)
                .unwrap_or("Skill");
            out.push((name.to_string(), description.to_string(), path.to_string()));
        }
    }
    out
}

pub fn compact_command() -> Value {
    command(
        "compact",
        "Summarize conversation to prevent hitting the context limit",
        "",
        "command",
    )
}

/// The `/goal` built-in, listed when the binary supports goals.
pub fn goal_command() -> Value {
    command(
        "goal",
        "Set, pause, resume, or clear the agent's goal",
        "[<objective>|pause|resume|clear]",
        "command",
    )
}

/// `parseGoalSubcommand`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Goal {
    Set(String),
    Pause,
    Resume,
    Clear,
    Usage,
}

pub fn parse_goal(args: Option<&str>) -> Goal {
    let trimmed = args.unwrap_or("").trim();
    match trimmed.to_lowercase().as_str() {
        "" => Goal::Usage,
        "pause" => Goal::Pause,
        "resume" => Goal::Resume,
        "clear" => Goal::Clear,
        _ => Goal::Set(trimmed.to_string()),
    }
}

/// `codexVersionAtLeast`: the first `x.y.z` in `output` against `min`.
pub fn version_at_least(output: &str, min: (u64, u64, u64)) -> bool {
    let bytes = output.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_digit()) {
            let parts: Vec<&str> = output[i..]
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .next()
                .unwrap_or("")
                .split('.')
                .collect();
            if parts.len() >= 3 && parts[..3].iter().all(|p| !p.is_empty()) {
                let n = |k: usize| parts[k].parse::<u64>().unwrap_or(0);
                return (n(0), n(1), n(2)) >= min;
            }
        }
        i += 1;
    }
    false
}

/// `listCommands`: built-ins, skills (app-server, else filesystem) and prompts.
pub fn command_list(
    skills: Option<Vec<(String, String, String)>>,
    cwd: &Path,
    home: &Path,
    goals: bool,
) -> Value {
    let mut out = vec![compact_command()];
    if goals {
        out.push(goal_command());
    }
    match skills {
        Some(skills) => out.extend(
            skills
                .iter()
                .map(|(name, description, _)| command(name, description, "", "skill")),
        ),
        None => out.extend(filesystem_skills(cwd, home)),
    }
    out.extend(custom_prompts(home));
    sort(&mut out);
    Value::Array(out)
}

fn sort(list: &mut [Value]) {
    list.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });
}

/// `parseSlashCommandInput`.
pub fn parse_slash(text: &str) -> Option<(String, Option<String>)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(i) => (&rest[..i], rest[i..].trim()),
        None => (rest, ""),
    };
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some((
        name.to_string(),
        (!args.is_empty()).then(|| args.to_string()),
    ))
}

/// `tokenizeCommandArgs`.
fn tokenize(args: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = args.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else if ch == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], 'n' | 't' | '\\')
                || ch == '\\' && i + 1 < chars.len() && chars[i + 1] == q
            {
                i += 1;
                current.push(match chars[i] {
                    'n' => '\n',
                    't' => '\t',
                    c => c,
                });
            } else {
                current.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
        i += 1;
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// `expandCodexCustomPrompt`: `$ARGUMENTS`, `$1`..`$9`, `$KEY` and `$$`.
pub fn expand_prompt(template: &str, args: Option<&str>) -> String {
    const DOLLAR: &str = "__CODEX_DOLLAR_PLACEHOLDER__";
    let trimmed = args.map(str::trim).unwrap_or("");
    let mut named: Vec<(String, String)> = Vec::new();
    let mut positional = Vec::new();
    for token in tokenize(trimmed) {
        match token.find('=') {
            Some(i) if i > 0 => named.push((token[..i].to_string(), token[i + 1..].to_string())),
            _ => positional.push(token),
        }
    }
    let mut out = template
        .replace("$$", DOLLAR)
        .replace("$ARGUMENTS", trimmed);
    for i in 1..=9 {
        let value = positional.get(i - 1).map(String::as_str).unwrap_or("");
        out = out.replace(&format!("${i}"), value);
    }
    named.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
    for (key, value) in named {
        let pattern = format!("${key}");
        let mut result = String::new();
        let mut rest = out.as_str();
        while let Some(at) = rest.find(&pattern) {
            let after = &rest[at + pattern.len()..];
            let boundary = after
                .chars()
                .next()
                .map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
            result.push_str(&rest[..at]);
            result.push_str(if boundary { &value } else { &pattern });
            rest = after;
        }
        result.push_str(rest);
        out = result;
    }
    out.replace(DOLLAR, "$")
}

fn thinking(id: Option<&str>) -> Option<String> {
    id.map(str::trim)
        .filter(|t| !t.is_empty() && *t != "default")
        .map(str::to_owned)
}

/// `readCodexConfiguredDefaults` from the `getUserSavedConfig` and
/// `config/read` responses: (model, reasoning effort).
pub fn configured_defaults(
    saved: Option<&Value>,
    read: Option<&Value>,
) -> (Option<String>, Option<String>) {
    let model = |v: Option<&Value>| {
        v.and_then(|r| r.pointer("/config/model"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
    };
    let saved_model = model(saved);
    let saved_effort = thinking(
        saved
            .and_then(|r| r.pointer("/config/modelReasoningEffort"))
            .and_then(Value::as_str),
    );
    let read_effort = thinking(
        read.and_then(|r| r.pointer("/config/model_reasoning_effort"))
            .and_then(Value::as_str),
    );
    (
        saved_model.or_else(|| model(read)),
        saved_effort.or(read_effort),
    )
}

/// `buildCodexModelDefinition` for each `model/list` entry.
pub fn model_definitions(
    provider: &str,
    list: &Value,
    default_model: Option<&str>,
    default_effort: Option<&str>,
) -> Value {
    let models: Vec<&Value> = list
        .get("data")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|m| m.get("id").and_then(Value::as_str).is_some())
                .collect()
        })
        .unwrap_or_default();
    let has_configured = default_model.is_some_and(|d| models.iter().any(|m| m["id"] == d));
    let defs = models.iter().map(|model| {
        let own_effort = thinking(model.get("defaultReasoningEffort").and_then(Value::as_str));
        let resolved = default_effort.map(str::to_owned).or(own_effort);
        let mut options: Vec<Value> = Vec::new();
        let supported = model
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array);
        for entry in supported.into_iter().flatten() {
            let Some(id) = thinking(entry.get("reasoningEffort").and_then(Value::as_str)) else {
                continue;
            };
            let mut option = json!({ "id": id, "label": id });
            if let Some(d) = entry
                .get("description")
                .and_then(Value::as_str)
                .filter(|d| !d.trim().is_empty())
            {
                option["description"] = json!(d);
            }
            match options.iter_mut().find(|o| o["id"] == id.as_str()) {
                Some(existing) => *existing = option,
                None => options.push(option),
            }
        }
        if let Some(r) = &resolved {
            if !options.iter().any(|o| o["id"] == r.as_str()) {
                let description = if default_effort == Some(r.as_str()) {
                    "Configured default reasoning effort"
                } else {
                    "Model default reasoning effort"
                };
                options.push(json!({ "id": r, "label": r, "description": description }));
            }
        }
        for option in &mut options {
            option["isDefault"] = json!(resolved.as_deref() == option["id"].as_str());
        }
        let default_thinking = resolved.clone().or_else(|| {
            options
                .first()
                .and_then(|o| o["id"].as_str())
                .map(str::to_owned)
        });
        let is_default = if has_configured {
            Some(model["id"].as_str()) == Some(default_model)
        } else {
            model.get("isDefault").and_then(Value::as_bool) == Some(true)
        };
        let label = model
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .split(' ')
            .map(|w| {
                // `normalizeCodexModelLabel`: \bgpt\b -> GPT.
                w.split('-')
                    .map(|p| {
                        if p.eq_ignore_ascii_case("gpt") {
                            "GPT".to_string()
                        } else {
                            p.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("-")
            })
            .collect::<Vec<_>>()
            .join(" ");
        let mut def = Map::new();
        def.insert("provider".into(), json!(provider));
        def.insert("id".into(), model["id"].clone());
        def.insert("label".into(), json!(label));
        if let Some(d) = model.get("description") {
            def.insert("description".into(), d.clone());
        }
        def.insert("isDefault".into(), json!(is_default));
        if !options.is_empty() {
            def.insert("thinkingOptions".into(), json!(options));
        }
        if let Some(t) = default_thinking {
            def.insert("defaultThinkingOptionId".into(), json!(t));
        }
        def.insert(
            "metadata".into(),
            json!({
                "model": model.get("model"),
                "defaultReasoningEffort": model.get("defaultReasoningEffort"),
                "supportedReasoningEfforts": model.get("supportedReasoningEfforts"),
            }),
        );
        Value::Object(def)
    });
    Value::Array(defs.collect())
}
