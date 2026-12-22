//! The past sessions of Pi and Oh My Pi, from their session files
//! (`pi/session-descriptor.ts`, `omp/session-descriptor.ts`).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::push::time::parse_iso_ms;

/// How much of a file's start and end is read.
const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;
/// Files that are looked into when no folder is asked for: this many per wanted session.
const OVERSCAN: usize = 40;
const MIN_CANDIDATES: usize = 400;
const PREVIEW_CHARS: usize = 160;

/// Where one of the two keeps its files.
pub(super) struct Layout {
    /// Its folder in the home folder and in a project.
    pub config_dir: &'static str,
    pub agent_dir_env: &'static str,
    pub session_dir_env: &'static str,
}

pub(super) const PI: Layout = Layout {
    config_dir: ".pi",
    agent_dir_env: "PI_CODING_AGENT_DIR",
    session_dir_env: "PI_CODING_AGENT_SESSION_DIR",
};

pub(super) const OMP: Layout = Layout {
    config_dir: ".omp",
    agent_dir_env: "OMP_AGENT_DIR",
    session_dir_env: "OMP_SESSION_DIR",
};

/// `ImportableProviderSession` rows, newest first. `env` is the provider's own environment.
pub(super) fn list(
    layout: &Layout,
    env: &[(String, String)],
    cwd: Option<&str>,
    limit: usize,
) -> Vec<Value> {
    let mut files = Vec::new();
    walk(&sessions_dir(layout, env, cwd), &mut files);
    files.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    if cwd.is_none() {
        files.truncate((limit * OVERSCAN).max(MIN_CANDIDATES));
    }
    let canon = |p: &str| crate::realpath::canonicalize(p).unwrap_or_else(|_| p.into());
    let wanted = cwd.map(canon);
    let mut out: Vec<Value> = files
        .iter()
        .filter_map(|(modified, file)| describe(file, *modified))
        .filter(|s| {
            let folder = || canon(s["cwd"].as_str().unwrap_or(""));
            wanted.as_ref().is_none_or(|w| *w == folder())
        })
        .take(limit)
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse(s["lastActivityMs"].as_i64()));
    out
}

/// `readPiImportSessionConfig`: the model and thinking level the session last used.
pub(super) fn config(file: &str) -> Value {
    let facts = Facts::read(Path::new(file)).unwrap_or_default();
    let mut out = json!({});
    if let Some(model) = facts.model {
        out["model"] = json!(model);
    }
    if let Some(thinking) = facts.thinking {
        out["thinkingOptionId"] = json!(thinking);
    }
    out
}

fn sessions_dir(layout: &Layout, env: &[(String, String)], cwd: Option<&str>) -> PathBuf {
    let home = PathBuf::from(super::user_home());
    let set = |name: &str| {
        let own = env.iter().rfind(|(k, _)| k == name).map(|(_, v)| v.clone());
        let value = own.or_else(|| std::env::var(name).ok())?;
        (!value.trim().is_empty()).then(|| value.trim().to_string())
    };
    let resolve = |value: &str| match value.strip_prefix("~/") {
        _ if value == "~" => home.clone(),
        Some(rest) => home.join(rest),
        None => Path::new(cwd.unwrap_or("")).join(value),
    };
    if let Some(dir) = set(layout.session_dir_env) {
        return resolve(&dir);
    }
    let agent_dir = match set(layout.agent_dir_env) {
        Some(dir) => resolve(&dir),
        None => home.join(layout.config_dir).join("agent"),
    };
    let configured = |settings: PathBuf| {
        let settings: Value =
            serde_json::from_str(&std::fs::read_to_string(settings).ok()?).ok()?;
        text(&settings["sessionDir"])
    };
    cwd.and_then(|c| configured(Path::new(c).join(layout.config_dir).join("settings.json")))
        .or_else(|| configured(agent_dir.join("settings.json")))
        .map_or_else(|| agent_dir.join("sessions"), |dir| resolve(&dir))
}

fn walk(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        // Not through links, which could lead in a circle.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(&path, out);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
                out.push((modified, path));
            }
        }
    }
}

fn describe(file: &Path, modified: SystemTime) -> Option<Value> {
    let facts = Facts::read(file)?;
    let modified = modified.duration_since(SystemTime::UNIX_EPOCH).ok();
    let modified = modified.map_or(0, |d| d.as_millis() as i64);
    let preview = |text: &Option<String>| {
        let words = text.as_deref()?.split_whitespace();
        let joined = words.collect::<Vec<_>>().join(" ");
        Some(joined.chars().take(PREVIEW_CHARS).collect::<String>())
    };
    Some(json!({
        "providerHandleId": file.to_string_lossy(),
        "cwd": facts.cwd,
        "title": facts.title.as_ref().or(facts.first_prompt.as_ref()),
        "firstPromptPreview": preview(&facts.first_prompt),
        "lastPromptPreview": preview(&facts.last_prompt).or_else(|| preview(&facts.first_prompt)),
        "lastActivityMs": facts.last_activity.unwrap_or(modified),
    }))
}

/// What a session file says about itself.
#[derive(Default)]
struct Facts {
    cwd: String,
    title: Option<String>,
    first_prompt: Option<String>,
    last_prompt: Option<String>,
    last_activity: Option<i64>,
    model: Option<String>,
    thinking: Option<String>,
}

impl Facts {
    /// None when the file does not begin like a session.
    fn read(file: &Path) -> Option<Self> {
        let mut source = std::fs::File::open(file).ok()?;
        let size = source.metadata().ok()?.len();
        let mut part = |from: u64, length: u64| -> Option<String> {
            source.seek(SeekFrom::Start(from)).ok()?;
            let mut bytes = Vec::new();
            (&mut source).take(length).read_to_end(&mut bytes).ok()?;
            Some(String::from_utf8_lossy(&bytes).into_owned())
        };
        let head = part(0, HEAD_BYTES)?;
        let header: Value = serde_json::from_str(head.lines().next()?.trim()).ok()?;
        if header["type"] != "session" || !header["id"].is_string() {
            return None;
        }
        let mut facts = Self {
            cwd: text(&header["cwd"])?,
            title: text(&header["title"]),
            ..Self::default()
        };
        facts.scan(&head);
        if size > HEAD_BYTES {
            // Later lines win; one that is cut off at either end does not parse.
            let from = size.saturating_sub(TAIL_BYTES).max(HEAD_BYTES);
            facts.scan(&part(from, size - from).unwrap_or_default());
        }
        Some(facts)
    }

    fn scan(&mut self, lines: &str) {
        for line in lines.lines() {
            let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else {
                continue;
            };
            let message = &entry["message"];
            let model = |of: &Value, key: &str| {
                Some(format!("{}/{}", text(&of["provider"])?, text(&of[key])?))
            };
            let found = match entry["type"].as_str() {
                Some("session_info") => {
                    self.title = text(&entry["name"]).or(self.title.take());
                    None
                }
                Some("title") => {
                    self.title = text(&entry["title"]).or(self.title.take());
                    None
                }
                Some("thinking_level_change") => {
                    self.thinking = text(&entry["thinkingLevel"]).or(self.thinking.take());
                    None
                }
                // Pi writes provider and model id; Oh My Pi one string.
                Some("model_change") => model(&entry, "modelId").or_else(|| text(&entry["model"])),
                Some("message") => {
                    self.last_activity = timestamp(&entry["timestamp"]).or(self.last_activity);
                    if message["role"] == "user" {
                        let prompt = message_text(&message["content"]);
                        self.first_prompt = self.first_prompt.take().or(prompt.clone());
                        self.last_prompt = prompt.or(self.last_prompt.take());
                    }
                    model(message, "model")
                }
                _ => None,
            };
            self.model = found.or(self.model.take());
        }
    }
}

fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn timestamp(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| parse_iso_ms(value.as_str()?))
}

fn message_text(content: &Value) -> Option<String> {
    if content.is_string() {
        return text(content);
    }
    let parts = content.as_array()?.iter();
    let parts = parts.filter(|p| p["type"] == "text");
    let parts: Vec<&str> = parts.filter_map(|p| p["text"].as_str()).collect();
    text(&json!(parts.join("\n\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_the_sessions_of_a_folder_newest_first() {
        let root = std::env::temp_dir().join(format!("frogg-pi-list-{}", uuid::Uuid::new_v4()));
        let (one, two) = (root.join("one"), root.join("two"));
        std::fs::create_dir_all(root.join("sessions/nested")).unwrap();
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let write = |name: &str, cwd: &Path, day: u32, filler: usize| {
            let prompt = |text: &str, minute: u32| {
                json!({ "type": "message", "timestamp": format!("2026-01-{day:02}T10:{minute:02}:00.000Z"),
                        "message": { "role": "user", "content": [{ "type": "text", "text": text }] } })
            };
            let mut lines = vec![
                json!({ "type": "session", "id": name, "cwd": cwd }),
                json!({ "type": "model_change", "provider": "a", "modelId": "old" }),
                prompt("first\n  question", 1),
            ];
            lines.push(json!({ "type": "noise", "text": "x".repeat(filler) }));
            lines.push(json!({ "type": "message", "timestamp": format!("2026-01-{day:02}T10:02:00.000Z"),
                "message": { "role": "assistant", "provider": "a", "model": "new", "content": [] } }));
            lines.push(json!({ "type": "thinking_level_change", "thinkingLevel": "high" }));
            lines.push(prompt("last question", 3));
            let lines: Vec<String> = lines.iter().map(Value::to_string).collect();
            let file = root.join("sessions").join(name);
            std::fs::write(&file, lines.join("\n")).unwrap();
            file.to_string_lossy().into_owned()
        };
        write("a.jsonl", &one, 1, 10);
        // Longer than what is read of it.
        let long = write("nested/b.jsonl", &one, 2, 600_000);
        write("c.jsonl", &two, 3, 10);
        std::fs::write(root.join("sessions/broken.jsonl"), "not a session\n").unwrap();
        let env = vec![(
            PI.agent_dir_env.to_string(),
            root.to_string_lossy().into_owned(),
        )];
        assert_eq!(list(&PI, &env, None, 20).len(), 3);
        let found = list(&PI, &env, one.to_str(), 20);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0]["providerHandleId"], long);
        assert_eq!(found[0]["firstPromptPreview"], "first question");
        assert_eq!(found[0]["lastPromptPreview"], "last question");
        assert_eq!(
            found[0]["lastActivityMs"].as_i64(),
            parse_iso_ms("2026-01-02T10:03:00.000Z")
        );
        assert_eq!(
            config(&long),
            json!({ "model": "a/new", "thinkingOptionId": "high" })
        );
        std::fs::remove_dir_all(root).ok();
    }
}
