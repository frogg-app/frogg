//! Codex app-server thread items to Frogg timeline items: the Rust side of
//! `providers/codex/tool-call-mapper.ts`, `tool-call-detail-parser.ts` and the
//! item helpers in `codex-app-server-agent.ts` (`threadItemToTimeline`,
//! `toAgentUsage`, `mapCodexPlanUpdateToTodo`, the question helpers).

use serde_json::{json, Map, Value};

use crate::agents::claude_history::image_item;

fn s<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// A non-empty string field.
fn ne<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    s(v, key).filter(|t| !t.is_empty())
}

fn present(v: &Value, key: &str) -> Option<Value> {
    v.get(key).filter(|x| !x.is_null()).cloned()
}

/// `normalizeCodexThreadItemType`: PascalCase item types from older builds.
pub fn normalize_item_type(raw: &str) -> String {
    match raw {
        "UserMessage"
        | "AgentMessage"
        | "Reasoning"
        | "Plan"
        | "CommandExecution"
        | "FileChange"
        | "McpToolCall"
        | "WebSearch"
        | "CollabAgentToolCall"
        | "SubAgentActivity"
        | "ImageView"
        | "ImageGeneration" => {
            let mut chars = raw.chars();
            let first = chars.next().unwrap().to_ascii_lowercase();
            format!("{first}{}", chars.as_str())
        }
        other => other.to_string(),
    }
}

/// `normalizeToolCallStatus`.
pub fn normalize_status(raw: Option<&str>, error: &Value, output: &Value) -> &'static str {
    if !error.is_null() {
        return "failed";
    }
    if let Some(raw) = raw {
        let n = raw.trim().to_lowercase();
        if !n.is_empty() {
            return match n.as_str() {
                "failed" | "failure" | "error" | "errored" | "rejected" | "denied" => "failed",
                "canceled" | "cancelled" | "interrupted" | "aborted" => "canceled",
                "completed" | "complete" | "done" | "success" | "succeeded" => "completed",
                _ => "running",
            };
        }
    }
    if output.is_null() {
        "running"
    } else {
        "completed"
    }
}

fn is_envelope_header(line: &str) -> bool {
    let n = line.trim().to_lowercase();
    [
        "chunk id:",
        "wall time:",
        "process exited with code",
        "original token count:",
    ]
    .iter()
    .any(|p| n.starts_with(p))
}

/// `extractCodexShellOutput`: strips Codex's exec envelope header.
pub fn extract_shell_output(value: Option<&str>) -> Option<String> {
    let text = value.filter(|t| !t.is_empty())?;
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let first = lines[0].trim().to_lowercase();
    let window: Vec<String> = lines
        .iter()
        .take(8)
        .map(|l| l.trim().to_lowercase())
        .collect();
    let envelope = first.starts_with("chunk id:")
        && window.iter().any(|l| l.starts_with("wall time:"))
        && window
            .iter()
            .any(|l| l.starts_with("process exited with code"));
    if !envelope {
        return Some(text.to_string());
    }
    let non_empty = |s: String| (!s.is_empty()).then_some(s);
    if let Some(at) = lines.iter().position(|l| l.trim() == "Output:") {
        return non_empty(lines[at + 1..].join("\n"));
    }
    let body = (1..lines.len()).find(|&i| !is_envelope_header(lines[i]))?;
    non_empty(lines[body..].join("\n"))
}

fn strip_edge_quotes(v: &str) -> &str {
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        &v[1..v.len() - 1]
    } else {
        v
    }
}

fn is_posix_shell(token: &str) -> bool {
    let (dir, base) = match token.rfind('/') {
        Some(at) => (&token[..=at], &token[at + 1..]),
        None => ("", token),
    };
    (dir.is_empty() || dir.starts_with('/')) && matches!(base, "zsh" | "bash" | "sh")
}

/// `unwrapShellCommand` (POSIX wrappers): `/bin/zsh -lc "cmd"` -> `cmd`.
fn unwrap_shell_command(command: &str) -> String {
    let trimmed = command.trim();
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let shell = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim_start();
    if is_posix_shell(shell) {
        let mut flag = rest.splitn(2, char::is_whitespace);
        let f = flag.next().unwrap_or("");
        let body = flag.next().unwrap_or("").trim();
        if (f == "-lc" || f == "-c") && !body.is_empty() {
            return strip_edge_quotes(body).to_string();
        }
    }
    trimmed.to_string()
}

/// `normalizeCommandExecutionCommand`.
fn normalize_command(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(unwrap_shell_command(text)).filter(|c| !c.is_empty()),
        Value::Array(items) => {
            let parts: Vec<&str> = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() {
                return None;
            }
            if parts.len() >= 3 && (parts[1] == "-lc" || parts[1] == "-c") {
                return Some(parts[2].to_string()).filter(|c| !c.is_empty());
            }
            Some(parts.join(" "))
        }
        _ => None,
    }
}

/// `truncateDiffText` (UTF-16 lengths in TS; chars here).
pub fn truncate_diff(text: &str) -> String {
    const MAX: usize = 12_000;
    let count = text.chars().count();
    if count <= MAX {
        return text.to_string();
    }
    let head: String = text.chars().take(MAX).collect();
    format!("{head}\n...[truncated {} chars]", count - MAX)
}

/// `stripCwdPrefix`.
pub fn strip_cwd(path: &str, cwd: Option<&str>) -> String {
    let Some(cwd) = cwd.filter(|c| !c.is_empty()) else {
        return path.to_string();
    };
    if path.is_empty() {
        return String::new();
    }
    let ncwd = cwd.replace('\\', "/");
    let ncwd = ncwd.trim_end_matches('/');
    let npath = path.replace('\\', "/");
    if let Some(rest) = npath.strip_prefix(&format!("{ncwd}/")) {
        return rest.to_string();
    }
    if npath == ncwd {
        return ".".into();
    }
    path.to_string()
}

fn patch_directive(line: &str) -> Option<(&'static str, String)> {
    let t = line.trim();
    for (prefix, kind) in [
        ("*** Add File:", "add"),
        ("*** Update File:", "update"),
        ("*** Delete File:", "delete"),
    ] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return Some((kind, rest.trim().to_string()));
        }
    }
    None
}

fn looks_like_unified_diff(text: &str) -> bool {
    let n = text.trim_start();
    !n.is_empty()
        && (n.starts_with("diff --git")
            || n.starts_with("@@")
            || n.starts_with("--- ")
            || n.starts_with("+++ "))
}

fn looks_like_apply_patch(text: &str) -> bool {
    let n = text.trim_start();
    if n.is_empty() {
        return false;
    }
    n.starts_with("*** Begin Patch") || text.lines().any(|l| patch_directive(l).is_some())
}

/// `codexApplyPatchToUnifiedDiff`.
fn apply_patch_to_unified(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n");
    let mut out: Vec<String> = Vec::new();
    let mut saw = false;
    for line in normalized.split('\n') {
        if let Some((kind, path)) = patch_directive(line) {
            let path = path
                .trim()
                .trim_matches(|c| c == '"' || c == '\'')
                .to_string();
            if !path.is_empty() {
                if out.last().is_some_and(|l| !l.is_empty()) {
                    out.push(String::new());
                }
                let left = if kind == "add" {
                    "/dev/null".into()
                } else {
                    format!("a/{path}")
                };
                let right = if kind == "delete" {
                    "/dev/null".into()
                } else {
                    format!("b/{path}")
                };
                out.push(format!("diff --git a/{path} b/{path}"));
                out.push(format!("--- {left}"));
                out.push(format!("+++ {right}"));
                saw = true;
            }
            continue;
        }
        let t = line.trim();
        if t == "*** Begin Patch"
            || t == "*** End Patch"
            || t == "*** End of File"
            || t.starts_with("*** Move to:")
        {
            continue;
        }
        if line.starts_with("@@")
            || line.starts_with('+')
            || line.starts_with('-')
            || line.starts_with(' ')
            || line.starts_with("\\ No newline at end of file")
        {
            out.push(line.to_string());
            saw = true;
        }
    }
    if !saw {
        return text.to_string();
    }
    let joined = out.join("\n");
    let joined = joined.trim();
    if joined.is_empty() {
        text.to_string()
    } else {
        joined.to_string()
    }
}

/// `classifyDiffLikeText`: `(is_diff, text)`.
fn classify_diff(text: &str) -> (bool, String) {
    if looks_like_unified_diff(text) {
        (true, text.to_string())
    } else if looks_like_apply_patch(text) {
        (true, apply_patch_to_unified(text))
    } else {
        (false, text.to_string())
    }
}

fn deletion_diff(path: &str, content: &str) -> String {
    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let last = lines.len() - 1;
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(i, l)| !l.is_empty() || *i < last)
        .map(|(_, l)| *l)
        .collect();
    let mut out = vec![
        format!("diff --git a/{path} b/{path}"),
        format!("--- a/{path}"),
        "+++ /dev/null".to_string(),
    ];
    if !kept.is_empty() {
        out.push(format!("@@ -1,{} +0,0 @@", kept.len()));
        out.extend(kept.iter().map(|l| format!("-{l}")));
    }
    out.join("\n")
}

struct FileEntry {
    path: String,
    kind: Option<String>,
    diff: Option<String>,
}

fn file_entry(entry: &Value, cwd: Option<&str>, fallback: Option<&str>) -> Option<FileEntry> {
    let raw = ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| s(entry, k).map(str::trim).filter(|p| !p.is_empty()))
        .or_else(|| fallback.map(str::trim).filter(|p| !p.is_empty()))?;
    let kind = ne(entry, "kind")
        .or_else(|| ne(entry, "type"))
        .map(str::to_owned);
    let diff = [
        "diff",
        "patch",
        "unified_diff",
        "unifiedDiff",
        "content",
        "newString",
    ]
    .iter()
    .find_map(|k| ne(entry, k))
    .map(str::to_owned);
    Some(FileEntry {
        path: strip_cwd(raw, cwd),
        kind,
        diff,
    })
}

fn file_entries(changes: &Value, cwd: Option<&str>) -> Vec<FileEntry> {
    match changes {
        Value::Array(items) => items
            .iter()
            .filter(|e| e.is_object())
            .filter_map(|e| file_entry(e, cwd, None))
            .collect(),
        Value::Object(map) => {
            if let Some(files) = map.get("files").filter(|f| f.is_array()) {
                return file_entries(files, cwd);
            }
            if let Some(single) = file_entry(changes, cwd, None) {
                return vec![single];
            }
            map.iter()
                .filter_map(|(path, value)| match value {
                    Value::Object(_) => file_entry(value, cwd, Some(path)),
                    Value::String(diff) => {
                        let p = strip_cwd(path.trim(), cwd);
                        (!p.is_empty()).then(|| FileEntry {
                            path: p,
                            kind: None,
                            diff: Some(diff.clone()),
                        })
                    }
                    _ => None,
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// `asEditTextFields` as `(unifiedDiff, newString)`.
fn edit_text_fields(text: Option<&str>) -> (Option<String>, Option<String>) {
    match text.filter(|t| !t.is_empty()) {
        None => (None, None),
        Some(t) => match classify_diff(t) {
            (true, diff) => (Some(truncate_diff(&diff)), None),
            (false, _) => (None, Some(t.to_string())),
        },
    }
}

fn file_text_fields(file: &FileEntry) -> (Option<String>, Option<String>) {
    if file.kind.as_deref() == Some("delete") {
        let diff = match &file.diff {
            Some(d) => match classify_diff(d) {
                (true, text) => truncate_diff(&text),
                (false, _) => truncate_diff(&deletion_diff(&file.path, d)),
            },
            None => deletion_diff(&file.path, ""),
        };
        return (Some(diff), None);
    }
    edit_text_fields(file.diff.as_deref())
}

/// A normalized tool envelope before the detail is derived.
struct Envelope {
    call_id: String,
    name: String,
    input: Value,
    output: Value,
    status: &'static str,
    error: Value,
    cwd: Option<String>,
}

fn obj_or_null(map: Map<String, Value>) -> Value {
    if map.is_empty() {
        Value::Null
    } else {
        Value::Object(map)
    }
}

fn command_execution(item: &Value) -> Envelope {
    let command = normalize_command(item.get("command"));
    let parsed = extract_shell_output(s(item, "aggregatedOutput"));
    let cwd = s(item, "cwd").map(str::to_owned);
    let mut input = Map::new();
    if let Some(c) = &command {
        input.insert("command".into(), json!(c));
    }
    if let Some(c) = &cwd {
        input.insert("cwd".into(), json!(c));
    }
    let exit = item.get("exitCode");
    let output = if parsed.is_some() || exit.is_some() {
        let mut out = Map::new();
        if let Some(c) = &command {
            out.insert("command".into(), json!(c));
        }
        if let Some(p) = &parsed {
            out.insert("output".into(), json!(p));
        }
        if let Some(e) = exit {
            out.insert("exitCode".into(), e.clone());
        }
        Value::Object(out)
    } else {
        Value::Null
    };
    let error = present(item, "error").unwrap_or(Value::Null);
    let status = normalize_status(s(item, "status"), &error, &output);
    Envelope {
        call_id: s(item, "id").unwrap_or("").into(),
        name: "shell".into(),
        input: obj_or_null(input),
        output,
        status,
        error,
        cwd,
    }
}

fn file_change(item: &Value, cwd: Option<&str>) -> Envelope {
    let files = file_entries(item.get("changes").unwrap_or(&Value::Null), cwd);
    let mut input = Map::new();
    let mut output = Map::new();
    if !files.is_empty() {
        let summary = |f: &FileEntry| {
            let mut m = Map::new();
            m.insert("path".into(), json!(f.path));
            if let Some(k) = &f.kind {
                m.insert("kind".into(), json!(k));
            }
            m
        };
        input.insert(
            "files".into(),
            Value::Array(files.iter().map(|f| Value::Object(summary(f))).collect()),
        );
        let out_files = files
            .iter()
            .map(|f| {
                let mut m = summary(f);
                if f.kind.as_deref() == Some("delete") {
                    if let Some(d) = file_text_fields(f).0 {
                        m.insert("patch".into(), json!(d));
                    }
                } else if let Some(t) = f.diff.as_deref().filter(|t| !t.is_empty()) {
                    match classify_diff(t) {
                        (true, d) => m.insert("patch".into(), json!(truncate_diff(&d))),
                        (false, _) => m.insert("content".into(), json!(t)),
                    };
                }
                Value::Object(m)
            })
            .collect();
        output.insert("files".into(), Value::Array(out_files));
    }
    let output = obj_or_null(output);
    if let Some(first) = files.first() {
        let (diff, new) = file_text_fields(first);
        if diff.is_some() || new.is_some() {
            input.insert("path".into(), json!(first.path));
        }
        if let Some(d) = diff {
            input.insert("patch".into(), json!(d));
        }
        if let Some(n) = new {
            input.insert("content".into(), json!(n));
        }
    }
    let error = present(item, "error").unwrap_or(Value::Null);
    let status = normalize_status(s(item, "status"), &error, &output);
    Envelope {
        call_id: s(item, "id").unwrap_or("").into(),
        name: "apply_patch".into(),
        input: obj_or_null(input),
        output,
        status,
        error,
        cwd: cwd.map(str::to_owned),
    }
}

fn is_image_block(b: &Value) -> bool {
    s(b, "type") == Some("image") && s(b, "data").is_some() && s(b, "mimeType").is_some()
}

/// `splitCodexMcpToolResultImages` (output side): image blocks become `[image]`.
fn mcp_output(result: Value) -> Value {
    let Some(content) = result.get("content").and_then(Value::as_array) else {
        return result;
    };
    if !content.iter().any(is_image_block) {
        return result;
    }
    let content: Vec<Value> = content
        .iter()
        .map(|b| {
            if is_image_block(b) {
                json!({ "type": "text", "text": "[image]" })
            } else {
                b.clone()
            }
        })
        .collect();
    let mut result = result;
    result["content"] = Value::Array(content);
    result
}

fn mcp_tool_call(item: &Value, cwd: Option<&str>) -> Option<Envelope> {
    let tool = s(item, "tool")?.trim();
    if tool.is_empty() {
        return None;
    }
    let server = s(item, "server").map(str::trim).unwrap_or("");
    let name = if server.is_empty() {
        tool.to_string()
    } else {
        format!("{server}.{tool}")
    };
    let output = mcp_output(present(item, "result").unwrap_or(Value::Null));
    let error = present(item, "error").unwrap_or(Value::Null);
    let status = normalize_status(s(item, "status"), &error, &output);
    Some(Envelope {
        call_id: s(item, "id").unwrap_or("").into(),
        name,
        input: present(item, "arguments").unwrap_or(Value::Null),
        output,
        status,
        error,
        cwd: cwd.map(str::to_owned),
    })
}

fn web_search(item: &Value) -> Envelope {
    let input = item
        .get("query")
        .and_then(Value::as_str)
        .map(|q| json!({ "query": q }))
        .unwrap_or(Value::Null);
    let output = present(item, "action").unwrap_or(Value::Null);
    let error = present(item, "error").unwrap_or(Value::Null);
    let status = normalize_status(
        Some(s(item, "status").unwrap_or("completed")),
        &error,
        &output,
    );
    Envelope {
        call_id: s(item, "id").unwrap_or("").into(),
        name: "web_search".into(),
        input,
        output,
        status,
        error,
        cwd: None,
    }
}

fn unknown_detail(input: &Value, output: &Value) -> Value {
    json!({ "type": "unknown", "input": input, "output": output })
}

fn first_ne(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| ne(v, k)).map(str::to_owned)
}

/// `deriveCodexToolDetail` for the names Codex thread items produce.
fn derive_detail(name: &str, input: &Value, output: &Value, cwd: Option<&str>) -> Value {
    let derived = match name {
        "Bash" | "shell" | "bash" | "exec" | "exec_command" | "command" => {
            shell_detail(input, output)
        }
        "edit" | "apply_patch" | "apply_diff" => edit_detail(input, output, cwd),
        "search" | "web_search" => match input {
            Value::Null => None,
            Value::Object(_) => {
                let query = s(input, "query")
                    .or_else(|| s(input, "q"))
                    .or_else(|| s(input, "pattern"));
                match query {
                    // A non-matching input fails the branch: unknown detail.
                    None => None,
                    Some("") => None,
                    Some(q) => Some(json!({ "type": "search", "query": q, "toolName": name })),
                }
            }
            _ => None,
        },
        _ => None,
    };
    derived.unwrap_or_else(|| unknown_detail(input, output))
}

fn command_string(v: &Value) -> Option<String> {
    match v {
        Value::String(t) => (!t.is_empty()).then(|| t.clone()),
        Value::Array(items) => {
            let joined = items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

fn shell_detail(input: &Value, output: &Value) -> Option<Value> {
    // ToolShellInputSchema: an object with `command` or `cmd`, or null.
    let (in_command, in_cwd) = match input {
        Value::Null => (None, None),
        Value::Object(_) => {
            let raw = input.get("command").or_else(|| input.get("cmd"))?;
            if !(raw.is_string() || raw.is_array()) {
                return None;
            }
            (
                command_string(raw),
                ne(input, "cwd").or_else(|| ne(input, "directory")),
            )
        }
        _ => return None,
    };
    let (out_command, out_text, exit) = match output {
        Value::Null => (None, None, None),
        Value::String(t) => (None, extract_shell_output(Some(t)), None),
        Value::Object(_) => {
            let nested = |k: &str, f: &str| output.get(k).and_then(|o| ne(o, f));
            let raw = ne(output, "output")
                .or_else(|| ne(output, "text"))
                .or_else(|| ne(output, "content"))
                .or_else(|| ne(output, "aggregated_output"))
                .or_else(|| ne(output, "aggregatedOutput"))
                .or_else(|| nested("structuredContent", "output"))
                .or_else(|| nested("structuredContent", "text"))
                .or_else(|| nested("structuredContent", "content"))
                .or_else(|| nested("result", "output"))
                .or_else(|| nested("result", "text"))
                .or_else(|| nested("result", "content"));
            let exit = output
                .get("exitCode")
                .filter(|e| e.is_number())
                .or_else(|| output.get("exit_code").filter(|e| e.is_number()))
                .cloned();
            (
                ne(output, "command")
                    .or_else(|| nested("result", "command"))
                    .map(str::to_owned),
                extract_shell_output(raw),
                exit,
            )
        }
        _ => return None,
    };
    let command = in_command.or(out_command)?;
    let mut d = Map::new();
    d.insert("type".into(), json!("shell"));
    d.insert("command".into(), json!(command));
    if let Some(c) = in_cwd {
        d.insert("cwd".into(), json!(c));
    }
    if let Some(o) = out_text {
        d.insert("output".into(), json!(o));
    }
    if let Some(e) = exit {
        d.insert("exitCode".into(), e);
    }
    Some(Value::Object(d))
}

fn path_of(v: &Value) -> Option<String> {
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| s(v, k))
        .map(str::to_owned)
}

fn diff_of(v: &Value) -> Option<String> {
    first_ne(v, &["patch", "diff", "unified_diff", "unifiedDiff"]).map(|d| truncate_diff(&d))
}

fn edit_detail(input: &Value, output: &Value, cwd: Option<&str>) -> Option<Value> {
    // ToolEditInputSchema requires a path; a pathless object fails the branch.
    let (in_path, old, in_new, in_diff) = match input {
        Value::Null => (None, None, None, None),
        Value::Object(_) => (
            Some(path_of(input)?),
            first_ne(
                input,
                &["old_string", "old_str", "oldContent", "old_content"],
            ),
            first_ne(
                input,
                &[
                    "new_string",
                    "new_str",
                    "newContent",
                    "new_content",
                    "content",
                ],
            ),
            diff_of(input),
        ),
        _ => return None,
    };
    let (out_path, out_new, out_diff) = if !output.is_object() {
        (None, None, None)
    } else if let Some(p) = path_of(output) {
        (
            Some(p),
            first_ne(output, &["newContent", "new_content", "content"]),
            diff_of(output),
        )
    } else if let Some(first) = output
        .get("files")
        .and_then(Value::as_array)
        .and_then(|f| f.first())
        .filter(|f| path_of(f).is_some())
    {
        (path_of(first), None, diff_of(first))
    } else {
        (
            None,
            first_ne(output, &["newContent", "new_content", "content"]),
            diff_of(output),
        )
    };
    let path = in_path.or(out_path)?;
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let mut d = Map::new();
    d.insert("type".into(), json!("edit"));
    d.insert("filePath".into(), json!(strip_cwd(path, cwd)));
    if let Some(o) = old {
        d.insert("oldString".into(), json!(o));
    }
    if let Some(n) = in_new.or(out_new) {
        d.insert("newString".into(), json!(n));
    }
    if let Some(u) = in_diff.or(out_diff) {
        d.insert("unifiedDiff".into(), json!(u));
    }
    Some(Value::Object(d))
}

fn renderable_edit(detail: &Value) -> bool {
    if s(detail, "type") != Some("edit") {
        return true;
    }
    ["unifiedDiff", "newString", "oldString"]
        .iter()
        .any(|k| s(detail, k).is_some_and(|t| !t.trim().is_empty()))
}

/// `toToolCallFromNormalizedEnvelope` + `toToolCallTimelineItem`.
fn to_tool_call(env: Envelope) -> Option<Value> {
    let name = env.name.trim().to_string();
    if env.call_id.is_empty() || name.is_empty() {
        return None;
    }
    let mut detail = derive_detail(&name, &env.input, &env.output, env.cwd.as_deref());
    let is_edit = matches!(name.as_str(), "edit" | "apply_patch" | "apply_diff");
    if is_edit && env.status != "running" && !renderable_edit(&detail) {
        detail = unknown_detail(&env.input, &env.output);
    }
    let error = if env.status == "failed" {
        if env.error.is_null() {
            json!({ "message": "Tool call failed" })
        } else {
            env.error
        }
    } else {
        Value::Null
    };
    Some(json!({
        "type": "tool_call",
        "callId": env.call_id,
        "name": name,
        "status": env.status,
        "error": error,
        "detail": detail,
    }))
}

fn collab_status(item: &Value) -> &'static str {
    let error = present(item, "error").unwrap_or(Value::Null);
    if !error.is_null() {
        return "failed";
    }
    let parent = normalize_status(s(item, "status"), &Value::Null, &Value::Null);
    if parent == "failed" {
        return "failed";
    }
    let children: Vec<&'static str> = item
        .get("agentsStates")
        .and_then(Value::as_object)
        .map(|m| {
            m.values()
                .filter_map(|v| s(v, "status"))
                .filter(|st| !st.trim().is_empty())
                .map(|st| match st.trim().to_lowercase().as_str() {
                    "error" | "errored" => "running",
                    "shutdown" => "canceled",
                    "notfound" => "failed",
                    _ => normalize_status(Some(st), &Value::Null, &Value::Null),
                })
                .collect()
        })
        .unwrap_or_default();
    if children.contains(&"failed") {
        return "failed";
    }
    if children.contains(&"canceled") {
        return "canceled";
    }
    if !children.is_empty() {
        return if children.iter().all(|c| *c == "completed") {
            "completed"
        } else {
            "running"
        };
    }
    parent
}

fn collab_tool_call(item: &Value) -> Option<Value> {
    let id = ne(item, "id")?;
    let status = collab_status(item);
    let mut detail =
        json!({ "type": "sub_agent", "subAgentType": "Sub-agent", "log": "", "actions": [] });
    if let Some(p) = ne(item, "prompt") {
        detail["description"] = json!(p);
    }
    let error = if status == "failed" {
        present(item, "error").unwrap_or_else(|| json!({ "message": "Sub-agent failed" }))
    } else {
        Value::Null
    };
    Some(json!({
        "type": "tool_call", "callId": id, "name": "Sub-agent",
        "status": status, "error": error, "detail": detail,
    }))
}

fn sub_agent_activity(item: &Value) -> Option<Value> {
    let id = ne(item, "id")?;
    let kind = s(item, "kind")?;
    if !matches!(kind, "started" | "interacted" | "interrupted")
        || ne(item, "agentThreadId").is_none()
    {
        return None;
    }
    let path = s(item, "agentPath")?;
    let native = if path == "/root" {
        ""
    } else if let Some(rest) = path.strip_prefix("/root/") {
        rest
    } else {
        match path.rfind(['/', '\\']) {
            Some(at) => &path[at + 1..],
            None => path,
        }
    };
    let pretty = native
        .split('/')
        .map(|seg| {
            seg.split(['_', '-'])
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            let mut c = seg.chars();
            let first = c
                .next()
                .map(|f| f.to_uppercase().to_string())
                .unwrap_or_default();
            format!("{first}{}", c.as_str())
        })
        .collect::<Vec<_>>()
        .join(" / ");
    let pretty = if pretty.is_empty() {
        "Sub-agent".to_string()
    } else {
        pretty
    };
    Some(json!({
        "type": "tool_call", "callId": id, "name": "Sub-agent",
        "status": if kind == "interrupted" { "canceled" } else { "running" },
        "error": null,
        "detail": { "type": "sub_agent", "subAgentType": pretty, "description": native, "log": "", "actions": [] },
    }))
}

/// `mapCodexToolCallFromThreadItem`.
pub fn tool_call_from_item(item: &Value, cwd: Option<&str>) -> Option<Value> {
    let kind = normalize_item_type(s(item, "type")?);
    let env = match kind.as_str() {
        "commandExecution" => command_execution(item),
        "fileChange" => file_change(item, cwd),
        "mcpToolCall" => mcp_tool_call(item, cwd)?,
        "webSearch" => web_search(item),
        "collabAgentToolCall" => return collab_tool_call(item),
        "subAgentActivity" => return sub_agent_activity(item),
        _ => return None,
    };
    to_tool_call(env)
}

fn normalize_plan_markdown(text: &str) -> String {
    text.split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn join_strings(v: Option<&Value>) -> String {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|x| match x {
                    Value::String(t) => t.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// `mapCodexThreadImageItem`: an image Codex looked at or made, as Markdown.
fn image(kind: &str, item: &Value) -> Option<Value> {
    if kind == "imageView" {
        return image_item(s(item, "path"), None, None);
    }
    let saved = s(item, "savedPath").or_else(|| s(item, "saved_path"));
    match item.get("result") {
        Some(Value::String(result)) => {
            let result = result.trim();
            // `codexImageOutputFromResult`: long base64 is the image, anything else its address.
            let base64 = result.len() > 64
                && result
                    .trim_end_matches('=')
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
            let (url, data) = if base64 {
                (None, Some(result))
            } else {
                (Some(result), None)
            };
            image_item(saved.or(url), data, None)
        }
        Some(result) => {
            let of = |keys: &[&str]| keys.iter().find_map(|k| ne(result, k));
            let source = saved.or_else(|| of(&["path", "savedPath", "saved_path", "url"]));
            image_item(source, of(&["data"]), of(&["mimeType", "mime_type"]))
        }
        None => image_item(saved, None, None),
    }
}

/// `mcpToolResultImagesToTimeline`: the images in an MCP tool's result, each as its own message.
pub fn tool_result_images(item: &Value) -> Vec<Value> {
    if normalize_item_type(s(item, "type").unwrap_or("")) != "mcpToolCall" {
        return Vec::new();
    }
    let content = item.pointer("/result/content").and_then(Value::as_array);
    let blocks = content.into_iter().flatten().filter(|b| is_image_block(b));
    blocks
        .filter_map(|b| image_item(None, s(b, "data"), s(b, "mimeType")))
        .collect()
}

/// `threadItemToTimeline`.
pub fn thread_item_to_timeline(
    item: &Value,
    include_user_message: bool,
    cwd: Option<&str>,
) -> Option<Value> {
    if !item.is_object() {
        return None;
    }
    let kind = normalize_item_type(s(item, "type").unwrap_or(""));
    match kind.as_str() {
        "imageView" | "imageGeneration" => image(&kind, item),
        "commandExecution"
        | "fileChange"
        | "mcpToolCall"
        | "webSearch"
        | "collabAgentToolCall"
        | "subAgentActivity" => tool_call_from_item(item, cwd),
        "userMessage" => {
            if !include_user_message {
                return None;
            }
            let text = item
                .get("content")
                .and_then(Value::as_array)
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| s(p, "type") == Some("text"))
                        .filter_map(|p| s(p, "text"))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            let mut out = json!({ "type": "user_message", "text": text });
            if let Some(id) = ne(item, "id") {
                out["messageId"] = json!(id);
            }
            let client = ne(item, "clientId")
                .or_else(|| ne(item, "client_id"))
                .or_else(|| ne(item, "clientUserMessageId"));
            if let Some(c) = client {
                out["clientMessageId"] = json!(c);
            }
            Some(out)
        }
        "agentMessage" => {
            let mut out =
                json!({ "type": "assistant_message", "text": s(item, "text").unwrap_or("") });
            if let Some(id) = ne(item, "id") {
                out["messageId"] = json!(id);
            }
            Some(out)
        }
        "plan" => {
            let text = normalize_plan_markdown(s(item, "text").unwrap_or(""));
            if text.is_empty() {
                return None;
            }
            let call_id = ne(item, "id")
                .or_else(|| ne(item, "itemId"))
                .map(str::to_owned)
                .unwrap_or_else(|| format!("plan:{text}"));
            Some(json!({
                "type": "tool_call", "callId": call_id, "name": "plan", "status": "completed",
                "error": null, "detail": { "type": "plan", "text": text },
            }))
        }
        "reasoning" => {
            let summary = join_strings(item.get("summary"));
            let text = if summary.is_empty() {
                join_strings(item.get("content"))
            } else {
                summary
            };
            (!text.is_empty()).then(|| json!({ "type": "reasoning", "text": text }))
        }
        "contextCompaction" => Some(json!({ "type": "compaction", "status": "completed" })),
        _ => None,
    }
}

fn positive(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
}

/// `toAgentUsage`.
pub fn to_agent_usage(usage: &Value) -> Option<Value> {
    if !usage.is_object() {
        return None;
    }
    let last = usage.get("last").filter(|l| l.is_object());
    let field = |k: &str| {
        last.and_then(|l| l.get(k))
            .filter(|v| v.is_number())
            .cloned()
    };
    let mut out = Map::new();
    for key in ["inputTokens", "cachedInputTokens", "outputTokens"] {
        if let Some(v) = field(key) {
            out.insert(key.into(), v);
        }
    }
    let max = positive(usage.get("model_context_window"))
        .or_else(|| positive(usage.get("modelContextWindow")));
    let used = positive(last.and_then(|l| l.get("total_tokens")))
        .or_else(|| positive(last.and_then(|l| l.get("totalTokens"))));
    if let Some(m) = max {
        out.insert("contextWindowMaxTokens".into(), json!(m as u64));
    }
    if let Some(u) = used {
        out.insert("contextWindowUsedTokens".into(), json!(u as u64));
    }
    Some(Value::Object(out))
}

/// `mapCodexPlanUpdateToTodo`.
pub fn plan_update_to_todo(plan: &[Value]) -> Value {
    let items: Vec<Value> = plan
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| {
            let text = s(entry, "step")?.trim();
            if text.is_empty() {
                return None;
            }
            let status = match s(entry, "status") {
                Some("completed") => "completed",
                Some("inProgress" | "in_progress") => "in_progress",
                _ => "pending",
            };
            Some(json!({ "id": i.to_string(), "text": text, "status": status,
                         "completed": status == "completed" }))
        })
        .collect();
    json!({ "type": "todo", "items": items })
}

/// `normalizeCodexQuestionPrompts`.
pub fn normalize_questions(raw: &Value) -> Vec<Value> {
    let Some(items) = raw.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|q| {
            let (id, header, question) = (ne(q, "id")?, ne(q, "header")?, ne(q, "question")?);
            let options: Vec<Value> = q
                .get("options")
                .and_then(Value::as_array)
                .map(|opts| {
                    opts.iter()
                        .filter_map(|o| {
                            let label = ne(o, "label")?;
                            let mut out = json!({ "label": label });
                            if let Some(d) = s(o, "description").filter(|d| !d.trim().is_empty()) {
                                out["description"] = json!(d);
                            }
                            Some(out)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut out =
                json!({ "id": id, "header": header, "question": question, "options": options });
            for flag in ["multiSelect", "isOther", "isSecret"] {
                if q.get(flag) == Some(&Value::Bool(true)) {
                    out[flag] = json!(true);
                }
            }
            Some(out)
        })
        .collect()
}

/// `formatCodexQuestionPrompts`.
pub fn format_questions(questions: &[Value]) -> String {
    questions
        .iter()
        .map(|q| {
            let mut text = format!(
                "{}: {}",
                s(q, "header").unwrap_or(""),
                s(q, "question").unwrap_or("")
            );
            let labels: Vec<&str> = q
                .get("options")
                .and_then(Value::as_array)
                .map(|o| o.iter().filter_map(|x| s(x, "label")).collect())
                .unwrap_or_default();
            if !labels.is_empty() {
                text.push_str(&format!("\nOptions: {}", labels.join(", ")));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

/// `mapCodexQuestionRequestToToolCall`.
pub fn question_tool_call(
    call_id: &str,
    questions: &[Value],
    status: &str,
    answers: Option<&Map<String, Value>>,
    error: Option<Value>,
) -> Value {
    let formatted = format_questions(questions);
    let answered = answers.filter(|a| !a.is_empty()).map(|a| {
        a.iter()
            .map(|(id, values)| {
                let list: Vec<&str> = values
                    .as_array()
                    .map(|v| v.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                format!("{id}: {}", list.join(", "))
            })
            .collect::<Vec<_>>()
            .join("\n")
    });
    let text = match (status, answered) {
        ("completed", Some(a)) => [formatted.as_str(), "Answers:", a.as_str()]
            .iter()
            .filter(|p| !p.is_empty())
            .copied()
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => formatted,
    };
    let mut metadata = json!({ "questions": questions });
    if let Some(a) = answers {
        metadata["answers"] = Value::Object(a.clone());
    }
    let error = if status == "failed" {
        error.unwrap_or_else(|| json!({ "message": "Question dismissed" }))
    } else {
        Value::Null
    };
    json!({
        "type": "tool_call", "callId": call_id, "name": "request_user_input",
        "detail": { "type": "plain_text", "text": text, "icon": "brain" },
        "metadata": metadata, "status": status, "error": error,
    })
}

/// `mapCodexQuestionResponseByHeader`: answers keyed by question id.
pub fn question_answers(questions: &[Value], response: &Value) -> Option<Map<String, Value>> {
    let answers = response.get("updatedInput")?.get("answers")?.as_object()?;
    let mut out = Map::new();
    for q in questions {
        let Some(raw) = s(q, "header")
            .and_then(|h| answers.get(h))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let values: Vec<&str> = if q.get("multiSelect") == Some(&Value::Bool(true)) {
            raw.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .collect()
        } else {
            vec![raw]
        };
        if !values.is_empty() {
            out.insert(s(q, "id").unwrap_or("").into(), json!(values));
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixtures from codex/tool-call-mapper.test.ts and codex-app-server-agent.test.ts.

    #[test]
    fn command_execution_start_is_a_running_shell_call() {
        let item = tool_call_from_item(
            &json!({ "type": "commandExecution", "id": "codex-call-1", "status": "running",
                     "command": "pwd", "cwd": "/tmp/repo" }),
            None,
        )
        .unwrap();
        assert_eq!(
            item,
            json!({ "type": "tool_call", "callId": "codex-call-1", "name": "shell",
                "status": "running", "error": null,
                "detail": { "type": "shell", "command": "pwd", "cwd": "/tmp/repo" } })
        );
    }

    #[test]
    fn unwraps_shell_wrappers() {
        for command in [
            json!(["/bin/zsh", "-lc", "echo hello"]),
            json!("/bin/zsh -lc \"echo hello\""),
            json!("/usr/bin/zsh -lc \"echo hello\""),
        ] {
            let item = tool_call_from_item(
                &json!({ "type": "commandExecution", "id": "w", "status": "running",
                         "command": command, "cwd": "/tmp/repo" }),
                None,
            )
            .unwrap();
            assert_eq!(
                item["detail"],
                json!({ "type": "shell", "command": "echo hello", "cwd": "/tmp/repo" })
            );
        }
    }

    #[test]
    fn silent_completed_command_keeps_exit_code() {
        let item = tool_call_from_item(
            &json!({ "type": "commandExecution", "id": "silent-merge", "status": "completed",
                     "command": "gh pr merge 2030 --squash", "cwd": "/workspace/project",
                     "aggregatedOutput": "", "exitCode": 0 }),
            Some("/workspace/project"),
        )
        .unwrap();
        assert_eq!(
            item,
            json!({ "type": "tool_call", "callId": "silent-merge", "name": "shell",
                "status": "completed", "error": null,
                "detail": { "type": "shell", "command": "gh pr merge 2030 --squash",
                            "cwd": "/workspace/project", "exitCode": 0 } })
        );
    }

    #[test]
    fn strips_the_shell_envelope() {
        let out = "Chunk ID: 1\nWall time: 0.1s\nProcess exited with code 0\nOriginal token count: 3\nOutput:\nhello";
        assert_eq!(extract_shell_output(Some(out)).as_deref(), Some("hello"));
        assert_eq!(
            extract_shell_output(Some("plain")).as_deref(),
            Some("plain")
        );
    }

    #[test]
    fn file_change_variants_map_to_edit_detail() {
        let content = tool_call_from_item(
            &json!({ "type": "fileChange", "id": "c1", "status": "completed",
                "changes": [{ "path": "/tmp/repo/src/content-only.ts", "kind": "modify",
                              "content": "line one\nline two\n" }] }),
            Some("/tmp/repo"),
        )
        .unwrap();
        assert_eq!(
            content["detail"],
            json!({ "type": "edit", "filePath": "src/content-only.ts",
                    "newString": "line one\nline two\n" })
        );
        let keyed = tool_call_from_item(
            &json!({ "type": "fileChange", "id": "c2", "status": "completed",
                "changes": { "/tmp/repo/src/object-map.ts":
                    { "type": "modify", "unified_diff": "@@\n-old\n+new\n" } } }),
            Some("/tmp/repo"),
        )
        .unwrap();
        assert_eq!(
            keyed["detail"],
            json!({ "type": "edit", "filePath": "src/object-map.ts",
                    "unifiedDiff": "@@\n-old\n+new\n" })
        );
        let alias = tool_call_from_item(
            &json!({ "type": "fileChange", "id": "c3", "status": "completed",
                "changes": [{ "file_path": "/tmp/repo/src/file-path-alias.ts", "kind": "modify",
                              "patch": "@@\n-before\n+after\n" }] }),
            Some("/tmp/repo"),
        )
        .unwrap();
        assert_eq!(
            alias["detail"],
            json!({ "type": "edit", "filePath": "src/file-path-alias.ts",
                    "unifiedDiff": "@@\n-before\n+after\n" })
        );
        let path_only = tool_call_from_item(
            &json!({ "type": "fileChange", "id": "c4", "status": "completed",
                "changes": [{ "path": "/tmp/repo/a.ts", "kind": "modify" }] }),
            Some("/tmp/repo"),
        )
        .unwrap();
        assert_eq!(path_only["detail"]["type"], "unknown");
    }

    #[test]
    fn apply_patch_envelopes_become_unified_diffs() {
        let item = tool_call_from_item(
            &json!({ "type": "fileChange", "id": "p", "status": "completed",
                "changes": [{ "path": "/tmp/repo/a.txt", "kind": "update",
                  "diff": "*** Begin Patch\n*** Update File: a.txt\n@@\n-old\n+new\n*** End Patch" }] }),
            Some("/tmp/repo"),
        )
        .unwrap();
        assert_eq!(
            item["detail"]["unifiedDiff"],
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@\n-old\n+new"
        );
    }

    #[test]
    fn images_show_as_markdown() {
        let shown = |item: Value| {
            let row = thread_item_to_timeline(&item, false, None)?;
            assert_eq!(row["type"], "assistant_message");
            Some(row["text"].as_str().unwrap().to_owned())
        };
        let made = |more: Value| {
            let mut item = json!({ "type": "imageGeneration", "id": "g" });
            item.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            shown(item)
        };
        let viewed = shown(json!({ "type": "imageView", "path": "/tmp/a b.png" }));
        assert_eq!(viewed.unwrap(), "![Image](file:///tmp/a%20b.png)");
        let saved = made(json!({ "savedPath": "/tmp/s.png", "result": "ignored" }));
        assert_eq!(saved.unwrap(), "![Image](file:///tmp/s.png)");
        let linked = made(json!({ "result": "https://example.com/i.png" }));
        assert_eq!(linked.unwrap(), "![Image](https://example.com/i.png)");
        assert_eq!(made(json!({})), None);
        // Image data is written to a file, never put into the chat.
        let data = "iVBORw0KGgo".repeat(8);
        for result in [
            json!(data),
            json!({ "data": data, "mimeType": "image/png" }),
        ] {
            let inline = made(json!({ "result": result })).unwrap();
            assert!(inline.starts_with("![Image](file:///"), "{inline}");
            assert!(inline.ends_with(".png)"), "{inline}");
        }
        let tool = json!({ "type": "mcpToolCall", "id": "m", "result": { "content": [
            { "type": "text", "text": "x" },
            { "type": "image", "data": data, "mimeType": "image/jpeg" }] } });
        let images = tool_result_images(&tool);
        assert_eq!(images.len(), 1);
        assert!(images[0]["text"].as_str().unwrap().ends_with(".jpg)"));
    }

    #[test]
    fn mcp_and_web_search_calls() {
        let mcp = tool_call_from_item(
            &json!({ "type": "mcpToolCall", "id": "m1", "status": "completed", "server": "fs",
                "tool": "read_file", "arguments": { "path": "/a" },
                "result": { "content": [{ "type": "image", "data": "x", "mimeType": "image/png" }] } }),
            None,
        )
        .unwrap();
        assert_eq!(mcp["name"], "fs.read_file");
        assert_eq!(
            mcp["detail"]["output"]["content"][0],
            json!({ "type": "text", "text": "[image]" })
        );
        let search = tool_call_from_item(
            &json!({ "type": "webSearch", "id": "w1", "query": "rust" }),
            None,
        )
        .unwrap();
        assert_eq!(search["status"], "completed");
        assert_eq!(
            search["detail"],
            json!({ "type": "search", "query": "rust", "toolName": "web_search" })
        );
    }

    #[test]
    fn failed_calls_carry_an_error() {
        let item = tool_call_from_item(
            &json!({ "type": "commandExecution", "id": "f", "status": "failed",
                     "command": "false", "exitCode": 1, "error": { "message": "Command failed" } }),
            None,
        )
        .unwrap();
        assert_eq!(item["status"], "failed");
        assert_eq!(item["error"], json!({ "message": "Command failed" }));
    }

    #[test]
    fn collab_agent_calls_follow_child_state() {
        let item = tool_call_from_item(
            &json!({ "type": "collabAgentToolCall", "id": "s1", "tool": "spawnAgent",
                "status": "completed", "prompt": "Validate.",
                "agentsStates": { "c": { "status": "error", "message": "x" } } }),
            None,
        )
        .unwrap();
        assert_eq!(item["status"], "running");
        assert_eq!(item["detail"]["description"], "Validate.");
        let activity = tool_call_from_item(
            &json!({ "type": "subAgentActivity", "id": "a", "kind": "started",
                     "agentThreadId": "t", "agentPath": "/root/fix_tests-now" }),
            None,
        )
        .unwrap();
        assert_eq!(activity["detail"]["subAgentType"], "Fix tests now");
    }

    #[test]
    fn usage_and_plan() {
        assert_eq!(
            to_agent_usage(&json!({ "model_context_window": 200000, "last": {
                "total_tokens": 50000, "inputTokens": 30000, "cachedInputTokens": 5000,
                "outputTokens": 15000 } }))
            .unwrap(),
            json!({ "inputTokens": 30000, "cachedInputTokens": 5000, "outputTokens": 15000,
                    "contextWindowMaxTokens": 200000, "contextWindowUsedTokens": 50000 })
        );
        assert_eq!(
            plan_update_to_todo(&[
                json!({ "step": "Read", "status": "completed" }),
                json!({ "step": "  ", "status": "pending" }),
                json!({ "step": "Write", "status": "inProgress" }),
            ]),
            json!({ "type": "todo", "items": [
                { "id": "0", "text": "Read", "status": "completed", "completed": true },
                { "id": "2", "text": "Write", "status": "in_progress", "completed": false },
            ] })
        );
    }

    #[test]
    fn thread_items() {
        assert_eq!(
            thread_item_to_timeline(
                &json!({ "type": "userMessage", "id": "u1",
                         "content": [{ "type": "text", "text": "hi" }] }),
                true,
                None
            ),
            Some(json!({ "type": "user_message", "text": "hi", "messageId": "u1" }))
        );
        assert_eq!(
            thread_item_to_timeline(
                &json!({ "type": "Reasoning", "summary": ["a", "b"] }),
                true,
                None
            ),
            Some(json!({ "type": "reasoning", "text": "a\nb" }))
        );
        assert_eq!(
            thread_item_to_timeline(
                &json!({ "type": "agentMessage", "id": "m", "text": "ok" }),
                false,
                None
            ),
            Some(json!({ "type": "assistant_message", "text": "ok", "messageId": "m" }))
        );
    }

    #[test]
    fn questions_round_trip() {
        let qs = normalize_questions(&json!([
            { "id": "q1", "header": "Color", "question": "Pick one",
              "options": [{ "label": "Red" }, { "label": "Blue" }] },
            { "id": "bad" },
        ]));
        assert_eq!(qs.len(), 1);
        assert_eq!(format_questions(&qs), "Color: Pick one\nOptions: Red, Blue");
        let answers = question_answers(
            &qs,
            &json!({ "updatedInput": { "answers": { "Color": "Blue" } } }),
        )
        .unwrap();
        assert_eq!(Value::Object(answers), json!({ "q1": ["Blue"] }));
    }
}
