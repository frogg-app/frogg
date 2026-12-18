//! `agent.provider_definitions.list.request` (`provider-agent-definitions.ts`): read-only
//! discovery of the agent definition files each provider CLI loads from disk.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

struct Spec {
    provider: &'static str,
    toml: bool,
    suffix: &'static str,
    user: fn(&Path, &Path) -> Vec<PathBuf>,
    project: fn(&Path) -> Vec<PathBuf>,
}

const SPECS: &[Spec] = &[
    Spec {
        provider: "claude",
        toml: false,
        suffix: ".md",
        user: |home, _| vec![home.join(".claude/agents")],
        project: |root| vec![root.join(".claude/agents")],
    },
    Spec {
        provider: "codex",
        toml: true,
        suffix: ".toml",
        user: |home, _| vec![home.join(".codex/agents")],
        project: |root| vec![root.join(".codex/agents")],
    },
    Spec {
        provider: "opencode",
        toml: false,
        suffix: ".md",
        user: |_, xdg| vec![xdg.join("opencode/agent"), xdg.join("opencode/agents")],
        project: |root| vec![root.join(".opencode/agent"), root.join(".opencode/agents")],
    },
    Spec {
        provider: "copilot",
        toml: false,
        suffix: ".agent.md",
        user: |home, _| vec![home.join(".copilot/agents")],
        project: |root| vec![root.join(".github/agents")],
    },
];

fn unquote(raw: &str) -> &str {
    let v = raw.trim();
    let b = v.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[0] == b[b.len() - 1] {
        return v[1..v.len() - 1].trim();
    }
    v
}

/// `readKeyValues`: top-level scalar `name` and `description`.
fn key_values(block: &str, separator: char) -> (Option<String>, Option<String>) {
    let (mut name, mut description) = (None, None);
    for line in block.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)) {
        let Some(index) = line.find(separator) else {
            continue;
        };
        if index == 0 || line.starts_with(char::is_whitespace) {
            continue;
        }
        let value = unquote(&line[index + 1..]);
        if value.is_empty() || value == "|" || value == ">" {
            continue;
        }
        match line[..index].trim() {
            "name" => name = Some(value.to_string()),
            "description" => description = Some(value.to_string()),
            _ => {}
        }
    }
    (name, description)
}

fn frontmatter(content: &str) -> (Option<String>, Option<String>) {
    let body = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(rest) = body
        .strip_prefix("---\n")
        .or_else(|| body.strip_prefix("---\r\n"))
    else {
        return (None, None);
    };
    // The block ends at the first "\n---" (optionally "\r\n---").
    let Some(end) = rest.find("\n---") else {
        return (None, None);
    };
    let block = rest[..end].strip_suffix('\r').unwrap_or(&rest[..end]);
    key_values(block, ':')
}

fn toml_top(content: &str) -> (Option<String>, Option<String>) {
    let header: Vec<&str> = content
        .split('\n')
        .take_while(|l| !l.trim_start().starts_with('['))
        .collect();
    key_values(&header.join("\n"), '=')
}

fn read_dir(spec: &Spec, scope: &str, dir: &Path) -> Vec<Value> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<String> = entries
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(spec.suffix))
        .collect();
    files.sort();
    files
        .into_iter()
        .filter_map(|file| {
            let path = dir.join(&file);
            let content = std::fs::read_to_string(&path).ok()?;
            let (name, description) = if spec.toml {
                toml_top(&content)
            } else {
                frontmatter(&content)
            };
            let fallback = &file[..file.len() - spec.suffix.len()];
            Some(json!({
                "provider": spec.provider, "scope": scope,
                "name": name.unwrap_or_else(|| fallback.to_string()),
                "description": description, "path": path.to_string_lossy(),
            }))
        })
        .collect()
}

pub fn list(project_root: Option<&str>, home: &Path, xdg: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    for spec in SPECS {
        let (scope, dirs) = match project_root {
            Some(root) => ("project", (spec.project)(Path::new(root))),
            None => ("user", (spec.user)(home, xdg)),
        };
        for dir in dirs {
            out.extend(read_dir(spec, scope, &dir));
        }
    }
    let key = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_lowercase();
    out.sort_by(|a, b| {
        key(a, "provider")
            .cmp(&key(b, "provider"))
            .then_with(|| key(a, "name").cmp(&key(b, "name")))
    });
    out
}

pub fn handle(message: &Value) -> Value {
    let cwd = message
        .get("cwd")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    json!({ "type": "agent.provider_definitions.list.response", "payload": {
        "requestId": message.get("requestId").cloned().unwrap_or(Value::Null),
        "cwd": cwd, "definitions": list(cwd, &home, &xdg), "error": null,
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_project_definitions_with_fallback_names() {
        let root = std::env::temp_dir().join(format!("frogg-defs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join(".claude/agents")).unwrap();
        std::fs::create_dir_all(root.join(".codex/agents")).unwrap();
        std::fs::write(
            root.join(".claude/agents/rev.md"),
            "---\nname: \"Reviewer\"\ndescription: Reviews code\n  nested: x\n---\nbody",
        )
        .unwrap();
        std::fs::write(root.join(".claude/agents/plain.md"), "no frontmatter").unwrap();
        std::fs::write(
            root.join(".codex/agents/w.toml"),
            "description = 'Writes'\n[section]\nname = \"ignored\"",
        )
        .unwrap();
        let defs = list(
            root.to_str(),
            Path::new("/nonexistent"),
            Path::new("/nonexistent"),
        );
        let names: Vec<_> = defs
            .iter()
            .map(|d| (d["provider"].as_str().unwrap(), d["name"].as_str().unwrap()))
            .collect();
        assert_eq!(
            names,
            [("claude", "plain"), ("claude", "Reviewer"), ("codex", "w")]
        );
        assert_eq!(defs[1]["description"], "Reviews code");
        assert_eq!(defs[2]["description"], "Writes");
        assert_eq!(defs[0]["scope"], "project");
        let _ = std::fs::remove_dir_all(root);
    }
}
