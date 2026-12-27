//! Claude Code's on-disk session reader (`claude/agent.ts` history replay,
//! `claude/project-dir.ts`): a session's JSONL under
//! `$CLAUDE_CONFIG_DIR/projects/<encoded cwd>/<sessionId>.jsonl` as timeline items.

use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// `claudeProjectDirSync`.
#[allow(dead_code)] // For the Claude provider's by-cwd lookup.
pub fn project_dir(config_dir: &Path, cwd: &str) -> PathBuf {
    let canonical = crate::realpath::canonicalize(cwd)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| cwd.to_string());
    config_dir.join("projects").join(encode(&canonical))
}

/// `resolveConfigDir`: `$CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub fn config_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(super::user_home()).join(".claude"))
}

const PROJECT_DIR_LENGTH_CAP: usize = 200;

fn encode(input: &str) -> String {
    let replaced: String = input
        .encode_utf16()
        .map(|u| {
            let c = char::from_u32(u32::from(u)).unwrap_or('-');
            if c.is_ascii_alphanumeric() {
                c
            } else {
                '-'
            }
        })
        .collect();
    if replaced.len() <= PROJECT_DIR_LENGTH_CAP {
        return replaced;
    }
    format!(
        "{}-{}",
        &replaced[..PROJECT_DIR_LENGTH_CAP],
        hash_suffix(input)
    )
}

fn hash_suffix(input: &str) -> String {
    let mut hash: i32 = 0;
    for u in input.encode_utf16() {
        hash = (hash << 5).wrapping_sub(hash).wrapping_add(i32::from(u));
    }
    let mut n = i64::from(hash).unsigned_abs();
    if n == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// The session's transcript in the first config dir that has it (`resolveHistoryPath`): the cwd
/// as configured and, through a symlink, its real path (both canonicalize the same way here).
pub fn find_transcript(config_dirs: &[PathBuf], cwd: &str, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() || session_id.contains(['/', '\\']) || cwd.is_empty() {
        return None;
    }
    config_dirs
        .iter()
        .map(|dir| project_dir(dir, cwd).join(format!("{session_id}.jsonl")))
        .find(|p| p.is_file())
}

/// What a resumed Claude session's `streamHistory` yields: timeline items (each with its entry's
/// `_ts`) followed by `provider_subagent` events. None when there is no transcript on disk.
#[cfg(test)]
pub fn load(config_dir: &Path, cwd: &str, session_id: &str) -> Option<Vec<Value>> {
    load_path(&find_transcript(
        &[config_dir.to_path_buf()],
        cwd,
        session_id,
    )?)
}

/// [`load`] for a known transcript path (`loadPersistedHistory`).
pub fn load_path(path: &Path) -> Option<Vec<Value>> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut converter = Converter::default();
    let sidechains = read_sidechain_history(path);
    let (events, restored) = sidechain_events(&mut converter, &content, &sidechains);
    let mut items = convert_main(&mut converter, &content, &restored);
    items.extend(
        events.into_iter().map(
            |event| json!({ "type": "provider_subagent", "provider": "claude", "event": event }),
        ),
    );
    Some(items)
}

/// The session's main-thread timeline items, or None when there is no transcript on disk.
#[allow(dead_code)]
pub fn read(config_dir: &Path, cwd: &str, session_id: &str) -> Option<Vec<Value>> {
    let path = project_dir(config_dir, cwd).join(format!("{session_id}.jsonl"));
    let text = std::fs::read_to_string(path).ok()?;
    Some(convert(&text))
}

/// JSONL text to main-thread timeline items (`ingestPersistedHistory`), with no sub-agents.
pub fn convert(text: &str) -> Vec<Value> {
    convert_main(&mut Converter::default(), text, &HashSet::new())
}

/// `ingestPersistedHistoryLine` over every line: sidechain records and notifications for restored
/// sub-agents are skipped; each entry's task snapshot comes before its items, and every item
/// carries the entry's timestamp as `_ts`.
fn convert_main(converter: &mut Converter, text: &str, restored: &HashSet<String>) -> Vec<Value> {
    let mut tasks = TaskState::default();
    let mut out = Vec::new();
    for entry in parse_records(text) {
        if truthy(entry.get("isSidechain")) {
            continue;
        }
        if task_notification_tool_use_id(&entry).is_some_and(|id| restored.contains(&id)) {
            continue;
        }
        let timestamp = replay_timestamp(entry.get("timestamp"));
        let snapshot = tasks.observe(&entry);
        for mut item in snapshot.into_iter().chain(converter.convert_entry(&entry)) {
            if let (Some(ts), Some(obj)) = (&timestamp, item.as_object_mut()) {
                obj.insert("_ts".into(), json!(ts));
            }
            out.push(item);
        }
    }
    out
}

/// `parseClaudeHistoryRecords`: one object per parseable line.
fn parse_records(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(Value::is_object)
        .collect()
}

/// `normalizeProviderReplayTimestamp`.
pub(super) fn replay_timestamp(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let text = text.trim();
            crate::push::time::parse_iso_ms(text).map(|_| text.to_string())
        }
        Value::Number(n) => {
            let n = n.as_f64().filter(|n| n.is_finite())?;
            let ms = if n > 1_000_000_000_000.0 {
                n
            } else {
                n * 1000.0
            };
            Some(crate::push::time::format_iso_ms(ms as i64))
        }
        _ => None,
    }
}

// ---- task state (`task-state.ts`) --------------------------------------------------------------

/// Claude's to-do list, kept from its task tools.
#[derive(Default)]
pub struct TaskState {
    /// Insertion-ordered, as a JS Map.
    tasks: Vec<(String, Value)>,
    calls: HashMap<String, (String, Value)>,
    applied: HashSet<String>,
}

fn record(v: Option<&Value>) -> Option<&Map<String, Value>> {
    v.and_then(Value::as_object)
}

fn tstr(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).and_then(trimmed_non_empty)
}

fn task_status(v: Option<&Value>) -> &'static str {
    match v.and_then(Value::as_str) {
        Some("completed") => "completed",
        Some("deleted") => "deleted",
        Some("in_progress") => "in_progress",
        _ => "pending",
    }
}

fn to_task_item(v: &Value) -> Option<Value> {
    let task = v.as_object()?;
    let text = tstr(task.get("subject"))
        .or_else(|| tstr(task.get("content")))
        .or_else(|| tstr(task.get("text")))?;
    let status = task_status(task.get("status"));
    if status == "deleted" {
        return None;
    }
    let mut item = Map::new();
    if let Some(id) = tstr(task.get("id")).or_else(|| tstr(task.get("taskId"))) {
        item.insert("id".into(), json!(id));
    }
    item.insert("text".into(), json!(text));
    item.insert("status".into(), json!(status));
    item.insert("completed".into(), json!(status == "completed"));
    if let Some(a) = tstr(task.get("activeForm")).or_else(|| tstr(task.get("active_form"))) {
        item.insert("activeForm".into(), json!(a));
    }
    Some(Value::Object(item))
}

impl TaskState {
    /// The list a transcript leaves, for a session that resumes it.
    pub fn of_transcript(path: &Path) -> Self {
        let mut tasks = Self::default();
        let text = std::fs::read_to_string(path).unwrap_or_default();
        for entry in parse_records(&text) {
            if !truthy(entry.get("isSidechain")) {
                tasks.observe(&entry);
            }
        }
        tasks
    }

    /// `ClaudeTaskState.observe`: the list as a `todo` item, when `message` changed it.
    pub fn observe(&mut self, message: &Value) -> Option<Value> {
        let message = message.as_object()?;
        let content = record(message.get("message")).and_then(|m| m.get("content"));
        let blocks: &[Value] = content
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut snapshot = None;
        for block in blocks
            .iter()
            .filter(|b| str_field(b, "type") == Some("tool_use"))
        {
            let (Some(id), Some(name)) = (tstr(block.get("id")), tstr(block.get("name"))) else {
                continue;
            };
            if !matches!(
                name.as_str(),
                "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList"
            ) {
                continue;
            }
            let input = block
                .get("input")
                .filter(|i| i.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            if name == "TodoWrite" {
                snapshot = Some(self.replace_legacy(input.get("todos")));
            }
            self.calls.insert(id, (name, input));
        }
        let result_id = blocks
            .iter()
            .find(|b| str_field(b, "type") == Some("tool_result"))
            .and_then(|b| tstr(b.get("tool_use_id")));
        let Some(result_id) = result_id else {
            return snapshot;
        };
        if self.applied.contains(&result_id) {
            return snapshot;
        }
        let Some((name, input)) = self.calls.remove(&result_id) else {
            return snapshot;
        };
        self.applied.insert(result_id);
        let result =
            record(message.get("toolUseResult")).or_else(|| record(message.get("tool_use_result")));
        self.apply_result(&name, &input, result).or(snapshot)
    }

    fn replace_legacy(&mut self, todos: Option<&Value>) -> Value {
        self.tasks.clear();
        for (index, task) in todos
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(mut item) = to_task_item(task) else {
                continue;
            };
            let id = str_field(&item, "id")
                .map(str::to_owned)
                .unwrap_or_else(|| format!("legacy:{index}"));
            item["id"] = json!(id);
            self.set(id, item);
        }
        self.snapshot()
    }

    fn set(&mut self, id: String, item: Value) {
        match self.tasks.iter_mut().find(|(k, _)| *k == id) {
            Some(slot) => slot.1 = item,
            None => self.tasks.push((id, item)),
        }
    }

    fn apply_result(
        &mut self,
        name: &str,
        input: &Value,
        result: Option<&Map<String, Value>>,
    ) -> Option<Value> {
        if result.and_then(|r| r.get("success")) == Some(&Value::Bool(false)) {
            return None;
        }
        let field = |k: &str| result.and_then(|r| r.get(k));
        match name {
            "TaskCreate" => {
                let task = record(field("task"));
                let id = tstr(task.and_then(|t| t.get("id"))).or_else(|| tstr(field("taskId")))?;
                let text = tstr(task.and_then(|t| t.get("subject")))
                    .or_else(|| tstr(input.get("subject")))?;
                let mut item =
                    json!({ "id": id, "text": text, "status": "pending", "completed": false });
                if let Some(a) = tstr(input.get("activeForm")) {
                    item["activeForm"] = json!(a);
                }
                self.set(id, item);
                Some(self.snapshot())
            }
            "TaskUpdate" => {
                let id = tstr(input.get("taskId")).or_else(|| tstr(field("taskId")))?;
                let pos = self.tasks.iter().position(|(k, _)| *k == id)?;
                let current = self.tasks[pos].1.clone();
                let status_value = input
                    .get("status")
                    .or_else(|| record(field("statusChange")).and_then(|s| s.get("to")));
                let status = match status_value {
                    None => match str_field(&current, "status") {
                        Some(s) => match s {
                            "completed" => "completed",
                            "in_progress" => "in_progress",
                            _ => "pending",
                        },
                        None if current["completed"] == json!(true) => "completed",
                        None => "pending",
                    },
                    Some(v) => task_status(Some(v)),
                };
                if status == "deleted" {
                    self.tasks.remove(pos);
                    return Some(self.snapshot());
                }
                let mut item = current;
                if let Some(t) = tstr(input.get("subject")) {
                    item["text"] = json!(t);
                }
                if let Some(a) = tstr(input.get("activeForm")) {
                    item["activeForm"] = json!(a);
                }
                item["status"] = json!(status);
                item["completed"] = json!(status == "completed");
                self.tasks[pos].1 = item;
                Some(self.snapshot())
            }
            "TaskList" => {
                let tasks = field("tasks")?.as_array()?;
                self.tasks.clear();
                for task in tasks {
                    if let Some(item) = to_task_item(task) {
                        if let Some(id) = str_field(&item, "id").map(str::to_owned) {
                            self.set(id, item);
                        }
                    }
                }
                Some(self.snapshot())
            }
            _ => None,
        }
    }

    fn snapshot(&self) -> Value {
        json!({ "type": "todo", "items": self.tasks.iter().map(|(_, v)| v.clone()).collect::<Vec<_>>() })
    }
}

// ---- sub-agent replay (`readClaudeSidechainHistory`, `subagents/replay-source.ts`,
// `subagents/workflow-replay-source.ts`, `subagents/workflow-children.ts`) -----------------------

#[derive(Default)]
struct WorkflowRunFiles {
    contents_by_agent: Vec<(String, Vec<String>)>,
    meta_by_agent: HashMap<String, Value>,
    journal: Option<String>,
}

#[derive(Default)]
struct SidechainHistory {
    contents: Vec<String>,
    workflow_contents: Vec<String>,
    runs: Vec<(String, WorkflowRunFiles)>,
    meta_by_agent: HashMap<String, Value>,
}

impl SidechainHistory {
    fn run(&mut self, run_id: &str) -> &mut WorkflowRunFiles {
        if let Some(i) = self.runs.iter().position(|(id, _)| id == run_id) {
            return &mut self.runs[i].1;
        }
        self.runs
            .push((run_id.to_string(), WorkflowRunFiles::default()));
        &mut self.runs.last_mut().unwrap().1
    }
}

fn sorted_dir(dir: &Path) -> Vec<std::fs::DirEntry> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map(|r| r.flatten().collect())
        .unwrap_or_default();
    entries.sort_by_key(|e| e.file_name());
    entries
}

fn meta_agent_id(name: &str) -> Option<String> {
    let id = name.strip_prefix("agent-")?.strip_suffix(".meta.json")?;
    (!id.is_empty()).then(|| id.to_string())
}

/// `readClaudeSidechainHistory`: the files beside a transcript, under `<session>/`.
fn read_sidechain_history(transcript: &Path) -> SidechainHistory {
    let mut history = SidechainHistory::default();
    let session = transcript.with_extension("");
    for entry in sorted_dir(&session.join("workflows")) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|t| t.is_file()) && name.ends_with(".json") {
            if let Ok(text) = std::fs::read_to_string(entry.path()) {
                history.workflow_contents.push(text);
            }
        }
    }
    let root = session.join("subagents");
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        for entry in sorted_dir(&dir) {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let parts: Vec<String> = path
                .strip_prefix(&root)
                .map(|r| r.iter().map(|p| p.to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if parts.len() >= 3 && parts[0] == "workflows" {
                let run = history.run(&parts[1]);
                if name == "journal.jsonl" {
                    run.journal = Some(text);
                } else if let Some(id) = meta_agent_id(&name) {
                    if let Some(meta) = parse_workflow_child_meta(&text) {
                        run.meta_by_agent.insert(id, meta);
                    }
                } else if let Some(id) = name
                    .strip_prefix("agent-")
                    .and_then(|n| n.strip_suffix(".jsonl"))
                    .filter(|n| !n.is_empty())
                {
                    match run.contents_by_agent.iter_mut().find(|(a, _)| a == id) {
                        Some((_, c)) => c.push(text),
                        None => run.contents_by_agent.push((id.to_string(), vec![text])),
                    }
                }
                continue;
            }
            if name.ends_with(".jsonl") {
                history.contents.push(text);
            } else if let Some(id) = meta_agent_id(&name) {
                if let Some(meta) = parse_subagent_meta(&text) {
                    history.meta_by_agent.insert(id, meta);
                }
            }
        }
    }
    history
}

/// Keeps the listed fields of the right JSON type (zod's `.optional().catch(undefined)`); None
/// when the text is not an object or keeps no field.
fn parse_meta(text: &str, strings: &[&str], numbers: &[&str]) -> Option<Value> {
    let parsed: Value = serde_json::from_str(text).ok()?;
    let obj = parsed.as_object()?;
    let mut out = Map::new();
    for k in strings {
        if let Some(v) = obj.get(*k).filter(|v| v.is_string()) {
            out.insert(k.to_string(), v.clone());
        }
    }
    for k in numbers {
        if let Some(v) = obj.get(*k).filter(|v| v.is_number()) {
            out.insert(k.to_string(), v.clone());
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

/// `parseClaudeSubagentMeta`.
fn parse_subagent_meta(text: &str) -> Option<Value> {
    parse_meta(
        text,
        &["agentType", "description", "toolUseId"],
        &["spawnDepth"],
    )
}

/// `parseWorkflowChildMeta`.
fn parse_workflow_child_meta(text: &str) -> Option<Value> {
    parse_meta(
        text,
        &[
            "agentType",
            "description",
            "workflowPhase",
            "model",
            "worktreePath",
        ],
        &[],
    )
}

/// A sub-agent fact (`SubagentObservation`), already folded to its store event
/// (`foldSubagentObservations`).
pub(super) fn declared(
    id: &str,
    title: Option<String>,
    description: Option<String>,
    tool_call_id: Option<&str>,
    parent_id: Option<&str>,
    timestamp: Option<String>,
) -> Value {
    let mut e = json!({ "type": "upsert", "id": id, "status": "running" });
    let mut put = |k: &str, v: Option<String>| {
        if let Some(v) = v {
            e[k] = json!(v);
        }
    };
    put("title", title);
    put("description", description);
    put("toolCallId", tool_call_id.map(str::to_owned));
    put("parentSubagentId", parent_id.map(str::to_owned));
    put("timestamp", timestamp);
    e
}

fn with_ts(mut e: Value, timestamp: Option<String>) -> Value {
    if let Some(t) = timestamp {
        e["timestamp"] = json!(t);
    }
    e
}

pub(super) fn status_event(id: &str, status: &str, timestamp: Option<String>) -> Value {
    with_ts(
        json!({ "type": "upsert", "id": id, "status": status }),
        timestamp,
    )
}

pub(super) fn subtitle_event(id: &str, subtitle: &str, timestamp: Option<String>) -> Value {
    with_ts(
        json!({ "type": "upsert", "id": id, "subtitle": subtitle }),
        timestamp,
    )
}

pub(super) fn timeline_event(id: &str, item: Value, timestamp: Option<String>) -> Value {
    with_ts(
        json!({ "type": "timeline", "id": id, "item": item }),
        timestamp,
    )
}

/// `resolveObservedClaudeModelId` without the CLI-reported catalog: the raw id.
pub(super) fn observed_model(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .and_then(trimmed_non_empty)
        .filter(|m| m != "<synthetic>")
}

/// Model id -> label from the Claude CLI's catalog (`recordClaudeModelCapabilities`).
static MODEL_LABELS: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Records the labels of a Claude catalog (`AgentModelDefinition[]`).
pub fn record_model_labels(models: &Value) {
    let Some(models) = models.as_array() else {
        return;
    };
    let mut labels = MODEL_LABELS.write().unwrap();
    for m in models {
        if let (Some(id), Some(label)) = (
            m.get("id")
                .and_then(Value::as_str)
                .and_then(trimmed_non_empty),
            m.get("label")
                .and_then(Value::as_str)
                .and_then(trimmed_non_empty),
        ) {
            labels.retain(|(i, _)| *i != id);
            labels.push((id, label));
        }
    }
}

/// The ids of the models with a fast mode, once a catalogue has been read.
static FAST_MODELS: std::sync::RwLock<Option<std::collections::HashSet<String>>> =
    std::sync::RwLock::new(None);

/// Records the models of a Claude catalogue that have a fast mode, by every id they answer to.
pub fn record_fast_models(ids: impl IntoIterator<Item = String>) {
    let mut fast = FAST_MODELS.write().unwrap();
    fast.get_or_insert_with(Default::default).extend(ids);
}

/// `claudeModelSupportsFastMode`: the id Claude reported, or that id with a date after it. None
/// before any catalogue has been read.
pub fn supports_fast_mode(model: Option<&str>) -> Option<bool> {
    let fast = FAST_MODELS.read().unwrap();
    let fast = fast.as_ref()?;
    let model = model.unwrap_or("").trim();
    Some(fast.contains(model) || undated(model).is_some_and(|m| fast.contains(m)))
}

/// `buildClaudeFeatures`.
pub fn features(config: &Value) -> Value {
    let model = config.get("model").and_then(Value::as_str);
    if supports_fast_mode(model) != Some(true) {
        return serde_json::json!([]);
    }
    serde_json::json!([{
        "type": "toggle", "id": "fast_mode", "label": "Fast",
        "description": "Lower latency Opus responses at higher token cost",
        "tooltip": "Toggle fast mode", "icon": "zap",
        "value": config.pointer("/featureValues/fast_mode") == Some(&Value::Bool(true)),
    }])
}

/// `listFeatures`: [`features`], after reading the catalogue with `models` if none was yet.
pub fn draft_features(
    models: super::provider::BoxValue,
    config: &Value,
) -> super::provider::BoxValue {
    let config = config.clone();
    Box::pin(async move {
        if supports_fast_mode(None).is_none() {
            models.await?;
        }
        Ok(features(&config))
    })
}

/// `setFeature`'s checks. `web_access` is a chat's (`chat::features`).
pub fn check_feature(config: &Value, id: &str, value: &Value) -> Result<(), String> {
    let model = config.get("model").and_then(Value::as_str);
    match id {
        "fast_mode" if value == &Value::Bool(true) && supports_fast_mode(model) == Some(false) => {
            Err(format!(
                "Claude fast mode is not available for model '{}'",
                model.unwrap_or("default")
            ))
        }
        "fast_mode" | "web_access" => Ok(()),
        other => Err(format!("Unknown Claude feature: {other}")),
    }
}

pub fn has_model_labels() -> bool {
    !MODEL_LABELS.read().unwrap().is_empty()
}

/// The id without a dated suffix, when it has one.
fn undated(model: &str) -> Option<&str> {
    model
        .rsplit_once('-')
        .filter(|(_, d)| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
        .map(|(base, _)| base)
}

/// `resolveClaudeModelLabel` (`lookupClaudeModelByAnyId`): exact id, the id
/// without a dated suffix, then any catalog id the id contains; else the id.
fn model_label(model: &str) -> String {
    let labels = MODEL_LABELS.read().unwrap();
    let find = |id: &str| labels.iter().find(|(i, _)| i == id).map(|(_, l)| l.clone());
    find(model)
        .or_else(|| undated(model).and_then(find))
        .or_else(|| {
            labels
                .iter()
                .find(|(i, _)| model.contains(i.as_str()))
                .map(|(_, l)| l.clone())
        })
        .unwrap_or_else(|| model.to_string())
}

/// `buildClaudeSubagentSubtitle`.
pub(super) fn subagent_subtitle(
    title: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    tokens: Option<f64>,
) -> Option<String> {
    let effort = effort.and_then(trimmed_non_empty).map(|e| {
        if e == "xhigh" {
            return "Extra High".to_string();
        }
        e.split(|c: char| c == '-' || c == '_' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .map(|p| {
                let mut c = p.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    let tokens = tokens.filter(|t| *t > 0.0).map(|t| {
        if t < 1000.0 {
            format!("{} tokens", t.round())
        } else {
            format!("{}k tokens", (t / 100.0).round() / 10.0)
        }
    });
    let parts: Vec<String> = [
        title.and_then(trimmed_non_empty),
        model.and_then(trimmed_non_empty).map(|m| model_label(&m)),
        effort,
        tokens,
    ]
    .into_iter()
    .flatten()
    .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// `readTotalTokens`: the last assistant usage block, summed.
fn total_tokens(usage: Option<&Value>) -> Option<f64> {
    let usage = usage?.as_object()?;
    let counters: Vec<Option<f64>> = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ]
    .iter()
    .map(|k| usage.get(*k).and_then(Value::as_f64))
    .collect();
    if counters.iter().all(Option::is_none) {
        return None;
    }
    Some(counters.into_iter().flatten().sum())
}

struct ParentFacts {
    /// Task tool_use id -> (title, description).
    tool_calls: HashMap<String, (Option<String>, Option<String>)>,
    /// agentId -> (tool call id, failed), scraped from tool-result text.
    links: HashMap<String, (String, bool)>,
    /// Task tool_use id -> failed.
    outcomes: HashMap<String, bool>,
}

fn content_array(entry: &Value) -> &[Value] {
    entry
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// `readClaudeReplayParentFacts`.
fn parent_facts(parent: &[Value]) -> ParentFacts {
    let mut tool_calls = HashMap::new();
    let ne = |v: Option<&Value>| tstr(v);
    for entry in parent {
        for block in content_array(entry) {
            let name = str_field(block, "name");
            if str_field(block, "type") != Some("tool_use")
                || !matches!(name, Some("Task") | Some("Agent"))
            {
                continue;
            }
            let Some(id) = str_field(block, "id") else {
                continue;
            };
            let input = block.get("input");
            let title = ne(input.and_then(|i| i.get("name")))
                .or_else(|| ne(input.and_then(|i| i.get("subagent_type"))));
            let description = ne(input.and_then(|i| i.get("description")));
            tool_calls.insert(id.to_string(), (title, description));
        }
    }
    let mut outcomes = HashMap::new();
    let mut links = HashMap::new();
    static AGENT_ID: OnceLock<Regex> = OnceLock::new();
    for entry in parent {
        for block in content_array(entry) {
            if str_field(block, "type") != Some("tool_result") {
                continue;
            }
            let Some(id) = str_field(block, "tool_use_id") else {
                continue;
            };
            let failed = block.get("is_error") == Some(&Value::Bool(true));
            if tool_calls.contains_key(id) {
                outcomes.insert(id.to_string(), failed);
            }
            let text = block
                .get("content")
                .map(Value::to_string)
                .unwrap_or_default();
            if let Some(c) = re(&AGENT_ID, r"agentId:\s*([A-Za-z0-9_-]+)").captures(&text) {
                links.insert(c[1].to_string(), (id.to_string(), failed));
            }
        }
    }
    ParentFacts {
        tool_calls,
        links,
        outcomes,
    }
}

/// `observeReplaySubagents` for one child (`observeSubagent`).
fn observe_subagent(
    converter: &mut Converter,
    agent_id: &str,
    meta: Option<&Value>,
    entries: &[Value],
    parent: &ParentFacts,
    out: &mut Vec<Value>,
) -> Option<String> {
    let meta_str = |k: &str| meta.and_then(|m| str_field(m, k)).map(str::to_owned);
    // `isDirectChild`.
    if meta
        .and_then(|m| m.get("spawnDepth"))
        .and_then(Value::as_f64)
        .is_some_and(|d| d > 1.0)
    {
        return None;
    }
    // `resolveParentLink`.
    let meta_tool = meta_str("toolUseId").and_then(|t| trimmed_non_empty(&t));
    let (id, status) = match meta_tool.filter(|t| parent.tool_calls.contains_key(t)) {
        Some(t) => {
            let status = parent
                .outcomes
                .get(&t)
                .map(|failed| if *failed { "failed" } else { "completed" });
            (t, status)
        }
        None => {
            let (t, failed) = parent
                .links
                .get(agent_id)
                .filter(|(t, _)| parent.tool_calls.contains_key(t))?;
            (
                t.clone(),
                Some(if *failed { "failed" } else { "completed" }),
            )
        }
    };
    let (call_title, call_description) = parent.tool_calls.get(&id).cloned().unwrap_or_default();
    let title = call_title.or_else(|| meta_str("agentType"));
    let description = call_description.or_else(|| meta_str("description"));
    let first_ts = replay_timestamp(entries.first().and_then(|e| e.get("timestamp")));
    let last_ts = || replay_timestamp(entries.last().and_then(|e| e.get("timestamp")));
    out.push(declared(
        &id,
        title.clone().filter(|t| !t.is_empty()),
        description.filter(|d| !d.is_empty()),
        Some(&id),
        None,
        first_ts,
    ));

    // `observeSubtitle`: last observed model, effort and token context.
    let (mut model, mut effort, mut tokens) = (None, None, None);
    for entry in entries
        .iter()
        .filter(|e| str_field(e, "type") == Some("assistant"))
    {
        if let Some(e) = str_field(entry, "effort").and_then(trimmed_non_empty) {
            effort = Some(e);
        }
        let message = entry.get("message");
        if let Some(m) = observed_model(message.and_then(|m| m.get("model"))) {
            model = Some(m);
        }
        if let Some(t) = total_tokens(message.and_then(|m| m.get("usage"))) {
            tokens = Some(t);
        }
    }
    if model.is_some() || effort.is_some() || tokens.is_some_and(|t| t > 0.0) {
        if let Some(subtitle) = subagent_subtitle(
            title.as_deref(),
            model.as_deref(),
            effort.as_deref(),
            tokens,
        ) {
            out.push(subtitle_event(&id, &subtitle, last_ts()));
        }
    }

    for entry in entries {
        let ts = replay_timestamp(entry.get("timestamp"));
        for item in converter.convert_entry(entry) {
            out.push(timeline_event(&id, item, ts.clone()));
        }
    }

    // `readChildTerminalStatus`: a final end_turn proves completion.
    let status = status.or_else(|| {
        let last = entries
            .iter()
            .rev()
            .find(|e| str_field(e, "type") == Some("assistant"))?;
        (last.pointer("/message/stop_reason").and_then(Value::as_str) == Some("end_turn"))
            .then_some("completed")
    });
    if let Some(status) = status {
        out.push(status_event(&id, status, last_ts()));
    }
    Some(id)
}

/// `formatClaudeWorkflowResult`.
fn workflow_result_text(result: Option<&Value>) -> Option<String> {
    let mut current = result?;
    for _ in 0..8 {
        match current.as_object() {
            Some(o) if o.len() == 1 => current = o.values().next().unwrap(),
            _ => break,
        }
    }
    let text = match current {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => return None,
        other => format!(
            "```json\n{}\n```",
            serde_json::to_string_pretty(other).ok()?
        ),
    };
    if text.is_empty() {
        return None;
    }
    const MAX: usize = 100_000;
    if text.chars().count() <= MAX {
        Some(text)
    } else {
        Some(format!(
            "{}\n\n…",
            text.chars().take(MAX).collect::<String>()
        ))
    }
}

fn iso_ms(v: Option<&Value>) -> Option<String> {
    let n = v?.as_f64().filter(|n| n.is_finite())?;
    Some(crate::push::time::format_iso_ms(n as i64))
}

/// `observeReplayWorkflows`.
fn observe_workflows(
    converter: &mut Converter,
    sidechains: &SidechainHistory,
    parent: &[Value],
    out: &mut Vec<Value>,
    declared_ids: &mut HashSet<String>,
) {
    // `readWorkflowLinks`.
    let workflow_calls: HashSet<&str> = parent
        .iter()
        .flat_map(content_array)
        .filter(|b| {
            str_field(b, "type") == Some("tool_use") && str_field(b, "name") == Some("Workflow")
        })
        .filter_map(|b| str_field(b, "id").and_then(|i| (!i.trim().is_empty()).then_some(i)))
        .collect();
    let mut run_links: HashMap<String, String> = HashMap::new();
    static RUN_ID: OnceLock<Regex> = OnceLock::new();
    for block in parent.iter().flat_map(content_array) {
        if str_field(block, "type") != Some("tool_result") {
            continue;
        }
        let Some(call) = str_field(block, "tool_use_id").and_then(trimmed_non_empty) else {
            continue;
        };
        if !workflow_calls.contains(call.as_str()) {
            continue;
        }
        let text = match block.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(a)) => a
                .iter()
                .filter(|b| str_field(b, "type") == Some("text"))
                .filter_map(|b| str_field(b, "text"))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        if let Some(c) = re(&RUN_ID, r"(?:^|\n)Run ID:\s*(wf_[A-Za-z0-9-]+)").captures(&text) {
            run_links.insert(c[1].to_string(), call);
        }
    }

    for contents in &sidechains.workflow_contents {
        let Ok(workflow) = serde_json::from_str::<Value>(contents) else {
            continue;
        };
        let Some(run_id) = workflow.get("runId").and_then(Value::as_str) else {
            continue;
        };
        if !workflow.is_object() {
            continue;
        }
        let Some(id) = run_links.get(run_id).cloned() else {
            continue;
        };
        let wstr = |k: &str| tstr(workflow.get(k));
        let description = wstr("summary").or_else(|| wstr("workflowName"));
        let started = iso_ms(workflow.get("startTime"));
        let finished = workflow
            .get("timestamp")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .and_then(crate::push::time::parse_iso_ms)
            .map(crate::push::time::format_iso_ms);
        declared_ids.insert(id.clone());
        out.push(declared(
            &id,
            Some("Workflow".into()),
            description.clone(),
            Some(&id),
            None,
            started.clone(),
        ));
        if let Some(d) = &description {
            out.push(timeline_event(
                &id,
                json!({ "type": "user_message", "text": d }),
                started.clone(),
            ));
        }
        if let Some(text) = workflow_result_text(workflow.get("result")) {
            out.push(timeline_event(
                &id,
                json!({ "type": "assistant_message", "text": text }),
                finished.clone(),
            ));
        }
        let run = sidechains
            .runs
            .iter()
            .find(|(r, _)| r == run_id)
            .map(|(_, r)| r);
        observe_workflow_children(converter, &id, &workflow, run, out, declared_ids, false);
        let tokens = workflow.get("totalTokens").and_then(Value::as_f64);
        if let Some(subtitle) = subagent_subtitle(
            Some("Workflow"),
            wstr("defaultModel").as_deref(),
            None,
            tokens,
        ) {
            out.push(subtitle_event(&id, &subtitle, finished.clone()));
        }
        let status = match workflow
            .get("status")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .as_deref()
        {
            Some("completed") => "completed",
            Some("canceled" | "cancelled" | "killed" | "stopped") => "canceled",
            _ => "failed",
        };
        out.push(status_event(&id, status, finished));
    }
}

#[derive(Default)]
struct WorkflowChild {
    agent_id: String,
    label: Option<String>,
    phase: Option<String>,
    model: Option<String>,
    state: Option<String>,
    total_tokens: Option<f64>,
    description: Option<String>,
    result: Option<String>,
    last_activity: Option<String>,
    started_at: Option<Value>,
    finished: bool,
}

/// `collectWorkflowChildren` + `observeWorkflowChildren`; with `terminalizeRunning` unless the
/// run is `live`.
fn observe_workflow_children(
    converter: &mut Converter,
    workflow_id: &str,
    workflow: &Value,
    run: Option<&WorkflowRunFiles>,
    out: &mut Vec<Value>,
    declared_ids: &mut HashSet<String>,
    live: bool,
) {
    let mut children: Vec<WorkflowChild> = Vec::new();
    fn upsert<'a>(children: &'a mut Vec<WorkflowChild>, id: &str) -> &'a mut WorkflowChild {
        if let Some(i) = children.iter().position(|c| c.agent_id == id) {
            return &mut children[i];
        }
        children.push(WorkflowChild {
            agent_id: id.to_string(),
            ..Default::default()
        });
        children.last_mut().unwrap()
    }
    // `applyJournal`.
    for line in run.and_then(|r| r.journal.as_deref()).unwrap_or("").lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        let Some(agent) = entry.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        match str_field(&entry, "type") {
            Some("started") => {
                let child = upsert(&mut children, agent);
                if let Some(l) = tstr(entry.get("label")) {
                    child.label = Some(l);
                }
                if let Some(p) = tstr(entry.get("phase")) {
                    child.phase = Some(p);
                }
            }
            Some("result") => {
                let child = upsert(&mut children, agent);
                child.finished = true;
                if let Some(r) = tstr(entry.get("result")) {
                    child.result = Some(r);
                }
            }
            _ => {}
        }
    }
    // `applyMeta`.
    if let Some(run) = run {
        for child in children.iter_mut() {
            let Some(meta) = run.meta_by_agent.get(&child.agent_id) else {
                continue;
            };
            child.label = child.label.take().or_else(|| tstr(meta.get("description")));
            child.phase = child
                .phase
                .take()
                .or_else(|| tstr(meta.get("workflowPhase")));
            if child.model.is_none() {
                child.model = observed_model(meta.get("model"));
            }
        }
    }
    // `applyProgress`.
    for agent in workflow
        .get("workflowProgress")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if str_field(agent, "type") != Some("workflow_agent") {
            continue;
        }
        let Some(agent_id) = str_field(agent, "agentId") else {
            continue;
        };
        let s = |k: &str| tstr(agent.get(k));
        let child = upsert(&mut children, agent_id);
        if let Some(v) = s("label") {
            child.label = Some(v);
        }
        if let Some(v) = s("phaseTitle") {
            child.phase = Some(v);
        }
        if let Some(v) = observed_model(agent.get("model")) {
            child.model = Some(v);
        }
        if let Some(v) = s("state") {
            child.state = Some(v);
        }
        if let Some(v) = agent.get("startedAt").filter(|v| v.is_number()) {
            child.started_at = Some(v.clone());
        }
        if let Some(t) = agent.get("tokens").and_then(Value::as_f64) {
            child.total_tokens = Some(t);
        }
        if let Some(v) = s("promptPreview") {
            child.description = Some(v);
        }
        if child.result.is_none() {
            child.result = s("resultPreview");
        }
        let activity = match (s("lastToolName"), s("lastToolSummary")) {
            (None, summary) => summary,
            (Some(n), Some(summary)) => Some(format!("{n}: {summary}")),
            (Some(n), None) => Some(n),
        };
        if activity.is_some() {
            child.last_activity = activity;
        }
    }

    for child in children {
        let id = format!("{workflow_id}::{}", child.agent_id);
        declared_ids.insert(id.clone());
        let description = child.description.as_deref().map(|d| {
            if d.chars().count() <= 200 {
                d.to_string()
            } else {
                format!("{}…", d.chars().take(200).collect::<String>().trim_end())
            }
        });
        out.push(declared(
            &id,
            Some(
                child
                    .label
                    .clone()
                    .unwrap_or_else(|| child.agent_id.clone()),
            ),
            description,
            None,
            Some(workflow_id),
            iso_ms(child.started_at.as_ref()),
        ));
        let subtitle = subagent_subtitle(
            child.phase.as_deref(),
            child.model.as_deref(),
            None,
            child.total_tokens,
        );
        let trailing: Vec<String> = [subtitle, child.last_activity.clone()]
            .into_iter()
            .flatten()
            .collect();
        if !trailing.is_empty() {
            out.push(subtitle_event(&id, &trailing.join(" · "), None));
        }
        // `observeChildTimeline`: the child's own entries, by time, then its result if new.
        let mut entries: Vec<Value> = run
            .and_then(|r| {
                r.contents_by_agent
                    .iter()
                    .find(|(a, _)| *a == child.agent_id)
            })
            .map(|(_, contents)| {
                contents
                    .iter()
                    .flat_map(|c| parse_records(c))
                    .filter(|e| {
                        str_field(e, "type") != Some("user") || is_tool_result_user_entry(e)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let key = |e: &Value| {
            replay_timestamp(e.get("timestamp")).and_then(|t| crate::push::time::parse_iso_ms(&t))
        };
        entries.sort_by(|a, b| match (key(a), key(b)) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, _) => std::cmp::Ordering::Greater,
            (_, None) => std::cmp::Ordering::Less,
            (Some(x), Some(y)) => x.cmp(&y),
        });
        let mut replayed = HashSet::new();
        for entry in &entries {
            let ts = replay_timestamp(entry.get("timestamp"));
            for item in converter.convert_entry(entry) {
                if str_field(&item, "type") == Some("assistant_message") {
                    replayed.insert(str_field(&item, "text").unwrap_or("").trim().to_string());
                }
                out.push(timeline_event(&id, item, ts.clone()));
            }
        }
        if let Some(result) = child
            .result
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            if !replayed.contains(result) {
                out.push(timeline_event(
                    &id,
                    json!({ "type": "assistant_message", "text": result }),
                    None,
                ));
            }
        }
        // `resolveChildStatus`.
        let declared_state = match child
            .state
            .as_deref()
            .map(|s| s.trim().to_lowercase())
            .as_deref()
        {
            Some("done" | "completed" | "success") => Some("completed"),
            Some("failed" | "error") => Some("failed"),
            Some("canceled" | "cancelled" | "killed" | "stopped" | "skipped") => Some("canceled"),
            Some("queued" | "pending" | "running" | "active") => Some("running"),
            _ => None,
        };
        let status = declared_state.unwrap_or(if child.finished {
            "completed"
        } else if live {
            "running"
        } else {
            "failed"
        });
        out.push(status_event(&id, status, None));
    }
}

/// A finished workflow's result from its task output file (`readClaudeWorkflowResultFile`).
pub(super) fn workflow_output(path: &Path) -> Option<String> {
    const MAX: u64 = 1024 * 1024;
    if std::fs::metadata(path).ok()?.len() > MAX {
        return None;
    }
    let output: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    workflow_result_text(output.get("result"))
}

/// The workflow runs a session has directories for.
pub(super) fn workflow_runs(session_dir: &Path) -> Vec<String> {
    sorted_dir(&session_dir.join("subagents").join("workflows"))
        .into_iter()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// The agents a running workflow fans out, which Claude never announces: they are read from the
/// run's directory (`ClaudeWorkflowChildrenWatcher`).
#[derive(Default)]
pub(super) struct WorkflowFeed {
    /// The directory's files and sizes at the last read.
    seen: Vec<(std::ffi::OsString, u64)>,
    /// Timeline events already reported, and each child's last descriptor facts.
    sent: HashSet<String>,
    facts: HashMap<(String, &'static str), Value>,
}

impl WorkflowFeed {
    /// The store events for what changed since the last read. `live` is false for the last one.
    pub(super) fn read(
        &mut self,
        session_dir: &Path,
        run_id: &str,
        workflow_id: &str,
        live: bool,
    ) -> Vec<Value> {
        let dir = session_dir.join("subagents").join("workflows").join(run_id);
        let entries = sorted_dir(&dir);
        let seen: Vec<_> = entries
            .iter()
            .map(|e| (e.file_name(), e.metadata().map_or(0, |m| m.len())))
            .collect();
        if live && seen == self.seen {
            return Vec::new();
        }
        self.seen = seen;
        let mut run = WorkflowRunFiles::default();
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            if name == "journal.jsonl" {
                run.journal = Some(text);
            } else if let Some(id) = meta_agent_id(&name) {
                if let Some(meta) = parse_workflow_child_meta(&text) {
                    run.meta_by_agent.insert(id, meta);
                }
            } else if let Some(id) = name
                .strip_prefix("agent-")
                .and_then(|n| n.strip_suffix(".jsonl"))
            {
                run.contents_by_agent.push((id.to_string(), vec![text]));
            }
        }
        let summary = session_dir.join("workflows").join(format!("{run_id}.json"));
        let summary = std::fs::read_to_string(summary)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null);
        let mut events = Vec::new();
        observe_workflow_children(
            &mut Converter::default(),
            workflow_id,
            &summary,
            Some(&run),
            &mut events,
            &mut HashSet::new(),
            live,
        );
        events.retain(|event| {
            if str_field(event, "type") == Some("timeline") {
                return self.sent.insert(event.to_string());
            }
            let id = str_field(event, "id").unwrap_or("").to_string();
            let kind = if event.get("title").is_some() {
                "declared"
            } else if event.get("subtitle").is_some() {
                "subtitle"
            } else {
                "status"
            };
            self.facts.insert((id, kind), event.clone()).as_ref() != Some(event)
        });
        events
    }
}

/// `ingestPersistedSidechains`: the session's sub-agent store events and the ids it declared.
fn sidechain_events(
    converter: &mut Converter,
    parent_content: &str,
    sidechains: &SidechainHistory,
) -> (Vec<Value>, HashSet<String>) {
    let parent: Vec<Value> = parse_records(parent_content)
        .into_iter()
        .filter(|e| e.get("isSidechain") != Some(&Value::Bool(true)))
        .collect();
    let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
    for entry in std::iter::once(parent_content)
        .chain(sidechains.contents.iter().map(String::as_str))
        .flat_map(parse_records)
        .filter(|e| e.get("isSidechain") == Some(&Value::Bool(true)))
    {
        let Some(agent) = entry
            .get("agentId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        match groups.iter_mut().find(|(a, _)| *a == agent) {
            Some((_, g)) => g.push(entry),
            None => groups.push((agent, vec![entry])),
        }
    }
    let facts = parent_facts(&parent);
    let mut out = Vec::new();
    let mut ids = HashSet::new();
    for (agent, entries) in &groups {
        if let Some(id) = observe_subagent(
            converter,
            agent,
            sidechains.meta_by_agent.get(agent),
            entries,
            &facts,
            &mut out,
        ) {
            ids.insert(id);
        }
    }
    observe_workflows(converter, sidechains, &parent, &mut out, &mut ids);
    (out, ids)
}

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static regex"))
}

const INTERRUPT_TOOL_USE_PLACEHOLDER: &str = "[Request interrupted by user for tool use]";
const NO_RESPONSE_REQUESTED_PLACEHOLDER: &str = "No response requested.";

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn str_field<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn trimmed_non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_string())
}

// ---- transcript noise -------------------------------------------------------------------------

fn is_noise_text(value: &str) -> bool {
    static AVAIL: OnceLock<Regex> = OnceLock::new();
    static INTERRUPT: OnceLock<Regex> = OnceLock::new();
    static STDOUT: OnceLock<Regex> = OnceLock::new();
    let Some(n) = trimmed_non_empty(value) else {
        return false;
    };
    re(
        &AVAIL,
        r"^(?:<system-reminder>\s*)?(?:The following (?:deferred )?tools (?:just became available|are now available|are no longer available)|The following MCP servers (?:have disconnected|require authentication)|\d+ deferred tools are available again)",
    )
    .is_match(&n)
        || re(&INTERRUPT, r"^\[Request interrupted by user(?:[^\]]*)\]$").is_match(&n)
        || n == NO_RESPONSE_REQUESTED_PLACEHOLDER
        || re(
            &STDOUT,
            r"^\s*<local-command-stdout>[\s\S]*</local-command-stdout>\s*$",
        )
        .is_match(&n)
}

fn collect_text_parts(content: &Value) -> Vec<String> {
    match content {
        Value::String(s) => trimmed_non_empty(s).into_iter().collect(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.is_object())
            .filter_map(|b| {
                str_field(b, "text")
                    .and_then(trimmed_non_empty)
                    .or_else(|| str_field(b, "input").and_then(trimmed_non_empty))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn is_noise_content(content: &Value) -> bool {
    let parts = collect_text_parts(content);
    !parts.is_empty() && parts.iter().all(|p| is_noise_text(p))
}

fn command_prompt_name(text: &str) -> Option<String> {
    static NAME: OnceLock<Regex> = OnceLock::new();
    static MESSAGE: OnceLock<Regex> = OnceLock::new();
    let slash = |s: &str| {
        if s.starts_with('/') {
            s.to_string()
        } else {
            format!("/{s}")
        }
    };
    if let Some(name) = re(&NAME, r"<command-name>([\s\S]*?)</command-name>")
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
    {
        return Some(slash(&name));
    }
    re(&MESSAGE, r"<command-message>([\s\S]*?)</command-message>")
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
        .map(|m| slash(&m))
}

/// `normalizeClaudeUserPromptText`: slash-command transcripts become `/name args`.
fn normalize_user_prompt(text: &str) -> Option<String> {
    static MESSAGE: OnceLock<Regex> = OnceLock::new();
    static ARGS: OnceLock<Regex> = OnceLock::new();
    let n = text.trim();
    if !re(&MESSAGE, r"<command-message>([\s\S]*?)</command-message>").is_match(n) {
        return (!n.is_empty()).then(|| n.to_string());
    }
    let command = command_prompt_name(n)?;
    match re(&ARGS, r"<command-args>([\s\S]*?)</command-args>")
        .captures(n)
        .and_then(|c| trimmed_non_empty(&c[1]))
    {
        Some(args) => Some(format!("{command} {args}")),
        None => Some(command),
    }
}

/// `extractUserMessageText`.
fn extract_user_message_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let n = s.trim();
            if n.is_empty() || is_noise_text(n) {
                return None;
            }
            normalize_user_prompt(n)
        }
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks.iter().filter(|b| b.is_object()) {
                let source = match str_field(block, "text").filter(|t| !t.trim().is_empty()) {
                    Some(t) => Some(t),
                    None => str_field(block, "input").filter(|t| !t.trim().is_empty()),
                };
                if let Some(t) = source {
                    let t = t.trim();
                    if !is_noise_text(t) {
                        parts.extend(normalize_user_prompt(t));
                    }
                }
            }
            let combined = parts.join("\n\n");
            trimmed_non_empty(&combined)
        }
        _ => None,
    }
}

// ---- entry classification ---------------------------------------------------------------------

fn content_blocks(entry: &Value) -> Option<&Vec<Value>> {
    entry.pointer("/message/content").and_then(Value::as_array)
}

pub(super) fn is_tool_result_user_entry(entry: &Value) -> bool {
    content_blocks(entry).is_some_and(|blocks| {
        blocks
            .iter()
            .any(|b| str_field(b, "type") == Some("tool_result"))
    })
}

/// `isSyntheticHistoryUserEntry`.
pub(super) fn is_synthetic_history_user_entry(entry: &Value) -> bool {
    let synthetic = entry.get("isSynthetic") == Some(&Value::Bool(true))
        || entry.get("isMeta") == Some(&Value::Bool(true))
        || truthy(entry.get("toolUseResult"));
    synthetic && !is_tool_result_user_entry(entry)
}

fn is_content_chunk(v: &Value) -> bool {
    v.get("type").is_some_and(Value::is_string)
}

fn has_tool_like_block(block: &Value) -> bool {
    str_field(block, "type").is_some_and(|t| t.to_lowercase().contains("tool"))
}

pub(super) fn compaction_item(entry: &Value) -> Value {
    let metadata = ["compact_metadata", "compactMetadata", "compactionMetadata"]
        .iter()
        .find_map(|k| entry.get(*k).filter(|v| v.is_object()));
    let trigger = metadata.and_then(|m| str_field(m, "trigger"));
    let pre_tokens = metadata.and_then(|m| {
        let raw = m.get("preTokens").filter(|v| !v.is_null());
        raw.or_else(|| m.get("pre_tokens"))
            .filter(|v| v.is_number())
            .cloned()
    });
    let mut item = json!({
        "type": "compaction",
        "status": "completed",
        "trigger": if trigger == Some("manual") { "manual" } else { "auto" },
    });
    if let Some(p) = pre_tokens {
        item["preTokens"] = p;
    }
    item
}

// ---- task notifications (`task-notification-tool-call.ts`) ------------------------------------

const TASK_NOTIFICATION_MARKER: &str = "<task-notification>";

#[derive(Default)]
struct TaskNotification {
    message_id: Option<String>,
    task_id: Option<String>,
    tool_use_id: Option<String>,
    status: Option<String>,
    summary: Option<String>,
    output_file: Option<String>,
    raw_text: Option<String>,
}

fn tag_value(text: &str, tag: &'static str) -> Option<String> {
    // Kept once made: compiling one takes milliseconds, and a long transcript asks thousands of
    // times.
    static PATTERNS: Mutex<BTreeMap<&'static str, Regex>> = Mutex::new(BTreeMap::new());
    let pattern = {
        let mut patterns = PATTERNS.lock().unwrap_or_else(|e| e.into_inner());
        let made = patterns.entry(tag).or_insert_with(|| {
            let tag = regex::escape(tag);
            Regex::new(&format!(r"(?i)<{tag}>\s*([\s\S]*?)\s*</{tag}>")).expect("a tag's pattern")
        });
        made.clone()
    };
    pattern
        .captures(text)
        .and_then(|c| trimmed_non_empty(&c[1]))
}

fn trimmed_field(v: &Value, key: &str) -> Option<String> {
    str_field(v, key).and_then(trimmed_non_empty)
}

fn task_notification_from_user_content(
    content: &Value,
    message_id: Option<&str>,
) -> Option<TaskNotification> {
    let parts: Vec<String> = match content {
        Value::String(s) => trimmed_non_empty(s).into_iter().collect(),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for b in blocks {
                let obj = b.as_object()?;
                for key in ["text", "input"] {
                    match obj.get(key) {
                        None => {}
                        Some(Value::String(s)) => parts.extend(trimmed_non_empty(s)),
                        Some(_) => return None,
                    }
                }
            }
            parts
        }
        _ => return None,
    };
    if parts.is_empty() {
        return None;
    }
    let raw = parts.join("\n\n");
    if !raw.contains(TASK_NOTIFICATION_MARKER) {
        return None;
    }
    Some(TaskNotification {
        message_id: message_id.and_then(trimmed_non_empty),
        task_id: tag_value(&raw, "task-id"),
        tool_use_id: tag_value(&raw, "tool-use-id").or_else(|| tag_value(&raw, "tool_use_id")),
        status: tag_value(&raw, "status"),
        summary: tag_value(&raw, "summary"),
        output_file: tag_value(&raw, "output-file").or_else(|| tag_value(&raw, "output_file")),
        raw_text: Some(raw),
    })
}

/// `TaskNotificationHistoryRecordSchema`: the string-typed fields a history record may carry.
fn notification_record_shape_ok(entry: &Value) -> bool {
    const STRING_FIELDS: [&str; 10] = [
        "type",
        "subtype",
        "uuid",
        "message_id",
        "task_id",
        "tool_use_id",
        "status",
        "summary",
        "output_file",
        "content",
    ];
    entry.is_object()
        && !STRING_FIELDS
            .iter()
            .any(|k| entry.get(*k).is_some_and(|v| !v.is_string()))
        && !entry.get("message").is_some_and(|m| !m.is_object())
}

/// `readTaskNotificationToolUseIdFromHistoryRecord`.
fn task_notification_tool_use_id(entry: &Value) -> Option<String> {
    if !notification_record_shape_ok(entry) {
        return None;
    }
    if str_field(entry, "type") == Some("user") {
        if let Some(message) = entry.get("message") {
            let id = str_field(entry, "uuid").or(str_field(entry, "message_id"));
            return task_notification_from_user_content(message.get("content")?, id)?.tool_use_id;
        }
    }
    task_notification_from_system_record(entry)?.tool_use_id
}

fn task_notification_from_system_record(entry: &Value) -> Option<TaskNotification> {
    if !notification_record_shape_ok(entry) {
        return None;
    }
    let kind = str_field(entry, "type");
    let is_system =
        kind == Some("system") && str_field(entry, "subtype") == Some("task_notification");
    let is_queue = kind == Some("queue-operation");
    if !is_system && !is_queue {
        return None;
    }
    let raw = trimmed_field(entry, "content");
    if is_queue
        && !raw
            .as_deref()
            .is_some_and(|r| r.contains(TASK_NOTIFICATION_MARKER))
    {
        return None;
    }
    let from_raw = |tag: &'static str| raw.as_deref().and_then(|r| tag_value(r, tag));
    Some(TaskNotification {
        message_id: trimmed_field(entry, "uuid").or_else(|| trimmed_field(entry, "message_id")),
        task_id: trimmed_field(entry, "task_id").or_else(|| from_raw("task-id")),
        tool_use_id: trimmed_field(entry, "tool_use_id")
            .or_else(|| from_raw("tool-use-id"))
            .or_else(|| from_raw("tool_use_id")),
        status: trimmed_field(entry, "status").or_else(|| from_raw("status")),
        summary: trimmed_field(entry, "summary").or_else(|| from_raw("summary")),
        output_file: trimmed_field(entry, "output_file")
            .or_else(|| from_raw("output-file"))
            .or_else(|| from_raw("output_file")),
        raw_text: raw.clone(),
    })
}

fn call_id_segment(segment: &str) -> Option<String> {
    static UNSAFE: OnceLock<Regex> = OnceLock::new();
    let n = re(&UNSAFE, r"[^a-zA-Z0-9._:-]+").replace_all(segment.trim(), "_");
    (!n.is_empty()).then(|| n.into_owned())
}

fn task_notification_tool_call(n: TaskNotification) -> Value {
    let call_id = if let Some(seg) = n.message_id.as_deref().and_then(call_id_segment) {
        format!("task_notification_{seg}")
    } else if let Some(seg) = n.task_id.as_deref().and_then(call_id_segment) {
        format!("task_notification_{seg}")
    } else {
        let seed = [&n.status, &n.summary, &n.output_file, &n.raw_text]
            .iter()
            .filter_map(|v| v.as_deref())
            .collect::<Vec<_>>()
            .join("|");
        let seed = if seed.is_empty() {
            "task_notification".to_string()
        } else {
            seed
        };
        format!("task_notification_{}", &sha1_hex(seed.as_bytes())[..12])
    };
    let label = match (&n.summary, &n.status) {
        (Some(s), _) => s.clone(),
        (None, Some(st)) => format!("Background task {}", st.to_lowercase()),
        _ => "Background task notification".to_string(),
    };
    let mut detail = json!({ "type": "plain_text", "label": label, "icon": "wrench" });
    if let Some(text) = n.raw_text.as_ref().or(n.summary.as_ref()) {
        detail["text"] = json!(text);
    }
    let mut metadata = json!({ "synthetic": true, "source": "claude_task_notification" });
    if let Some(t) = &n.task_id {
        metadata["taskId"] = json!(t);
    }
    if let Some(s) = &n.status {
        metadata["status"] = json!(s);
    }
    if let Some(o) = &n.output_file {
        metadata["outputFile"] = json!(o);
    }
    let normalized = n.status.as_deref().map(str::to_lowercase);
    let (status, error) = match normalized.as_deref() {
        Some("failed" | "error") => (
            "failed",
            json!({ "message": n.summary.clone().unwrap_or_else(|| "Background task failed".into()) }),
        ),
        Some("canceled" | "cancelled") => ("canceled", Value::Null),
        _ => ("completed", Value::Null),
    };
    json!({
        "type": "tool_call",
        "callId": call_id,
        "name": "task_notification",
        "detail": detail,
        "metadata": metadata,
        "status": status,
        "error": error,
    })
}

/// Minimal SHA-1 for the task-notification call id fallback (`createHash("sha1")`).
fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

// ---- conversion -------------------------------------------------------------------------------

struct ToolUseEntry {
    name: String,
    server: String,
    input: Option<Value>,
    started: bool,
}

/// The transcript mapper applied to a live stream-json session (`claude_native.rs`):
/// stream-json `assistant` and `user` frames have the transcript records' shape, so tool
/// calls are paired and rendered exactly as history renders them.
#[derive(Default)]
pub struct LiveConverter(Converter);

impl LiveConverter {
    pub fn convert(&mut self, entry: &Value) -> Vec<Value> {
        self.0.convert_entry(entry)
    }

    /// Tool calls started and not finished, for marking them canceled on interrupt.
    pub fn take_running(&mut self) -> Vec<(String, String, Value)> {
        self.0
            .tool_uses
            .drain()
            .filter(|(_, e)| e.started)
            .map(|(id, e)| (id, e.name, e.input.unwrap_or(Value::Null)))
            .collect()
    }
}

#[derive(Default)]
struct Converter {
    tool_uses: HashMap<String, ToolUseEntry>,
}

impl Converter {
    /// `convertClaudeHistoryEntry` with `mapBlocksToTimeline` as the block mapper.
    fn convert_entry(&mut self, entry: &Value) -> Vec<Value> {
        let kind = str_field(entry, "type").unwrap_or("");
        // Preamble.
        if kind == "system" && str_field(entry, "subtype") == Some("compact_boundary") {
            return vec![compaction_item(entry)];
        }
        if let Some(n) = task_notification_from_system_record(entry) {
            return vec![task_notification_tool_call(n)];
        }
        if truthy(entry.get("isCompactSummary")) {
            return Vec::new();
        }
        if kind != "user" && kind != "assistant" {
            return Vec::new();
        }
        if kind == "user" && is_synthetic_history_user_entry(entry) {
            return Vec::new();
        }
        let Some(content) = entry.get("message").and_then(|m| m.get("content")) else {
            return Vec::new();
        };
        if is_noise_content(content) {
            return Vec::new();
        }

        let blocks: Option<Vec<Value>> = match content {
            Value::Array(a) => {
                let b: Vec<Value> = a.iter().filter(|v| is_content_chunk(v)).cloned().collect();
                (!b.is_empty()).then_some(b)
            }
            v if is_content_chunk(v) => Some(vec![v.clone()]),
            _ => None,
        };
        let has_tool_block = blocks
            .as_ref()
            .is_some_and(|b| b.iter().any(has_tool_like_block));
        let uuid = str_field(entry, "uuid").filter(|u| !u.is_empty());

        let mut timeline = Vec::new();
        if kind == "user" {
            if let Some(n) = task_notification_from_user_content(content, uuid) {
                return vec![task_notification_tool_call(n)];
            }
            if let Some(text) = extract_user_message_text(content) {
                let mut item = json!({ "type": "user_message", "text": text });
                if let Some(u) = uuid {
                    item["messageId"] = json!(u);
                }
                timeline.push(item);
            }
        }

        if has_tool_block {
            let mapped = self.map_blocks(blocks.as_deref().unwrap_or_default());
            if kind == "user" {
                // Text in a tool-result user entry stays suppressed; keep only tool calls.
                // Tool-result images render as assistant messages and stay.
                timeline.extend(mapped.into_iter().filter(|i| {
                    str_field(i, "type") == Some("tool_call")
                        || (str_field(i, "type") == Some("assistant_message")
                            && str_field(i, "text").is_some_and(is_provider_image_markdown))
                }));
                return timeline;
            }
            return mapped;
        }

        if kind == "assistant" {
            let mut items = match content {
                Value::String(s) => map_string_content(s),
                _ => match &blocks {
                    Some(b) => self.map_blocks(b),
                    None => return timeline,
                },
            };
            if let Some(u) = uuid {
                for item in &mut items {
                    if str_field(item, "type") == Some("assistant_message")
                        && item.get("messageId").is_none()
                    {
                        item["messageId"] = json!(u);
                    }
                }
            }
            return items;
        }
        timeline
    }

    /// `mapBlocksToTimeline` for history (assistant_message text type).
    fn map_blocks(&mut self, blocks: &[Value]) -> Vec<Value> {
        let mut items = Vec::new();
        for block in blocks {
            match str_field(block, "type").unwrap_or("") {
                "text" | "text_delta" => {
                    let text = str_field(block, "text").unwrap_or("");
                    if !text.is_empty()
                        && text != INTERRUPT_TOOL_USE_PLACEHOLDER
                        && !is_noise_text(text)
                    {
                        items.push(json!({ "type": "assistant_message", "text": text }));
                    }
                }
                "thinking" | "thinking_delta" => {
                    if let Some(t) = str_field(block, "thinking").filter(|t| !t.is_empty()) {
                        items.push(json!({ "type": "reasoning", "text": t }));
                    }
                }
                "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                    self.tool_use_start(block, &mut items)
                }
                "tool_result"
                | "mcp_tool_result"
                | "web_fetch_tool_result"
                | "web_search_tool_result"
                | "code_execution_tool_result"
                | "bash_code_execution_tool_result"
                | "text_editor_code_execution_tool_result" => self.tool_result(block, &mut items),
                _ => {}
            }
        }
        items
    }

    fn tool_use_start(&mut self, block: &Value, items: &mut Vec<Value>) {
        let Some(id) = str_field(block, "id") else {
            return;
        };
        let block_name = str_field(block, "name").filter(|n| !n.is_empty());
        let block_server = str_field(block, "server").filter(|s| !s.is_empty());
        let entry = self
            .tool_uses
            .entry(id.to_string())
            .or_insert_with(|| ToolUseEntry {
                name: block_name.unwrap_or("tool").to_string(),
                server: block_server.or(block_name).unwrap_or("tool").to_string(),
                input: None,
                started: false,
            });
        if let Some(n) = block_name {
            entry.name = n.to_string();
        }
        if let Some(s) = block_server {
            entry.server = s.to_string();
        }
        if let Some(input) = block.get("input").filter(|i| i.is_object()) {
            entry.input = Some(input.clone());
        }
        if entry.started {
            return;
        }
        entry.started = true;
        let input = entry.input.clone().unwrap_or(Value::Null);
        items.extend(map_tool_call(
            &entry.name,
            Some(id),
            input,
            Value::Null,
            "running",
            Value::Null,
        ));
    }

    fn tool_result(&mut self, block: &Value, items: &mut Vec<Value>) {
        let tool_use_id = str_field(block, "tool_use_id");
        let entry = tool_use_id.and_then(|id| self.tool_uses.get(id));
        let block_tool_name = str_field(block, "tool_name");
        let tool_name = entry
            .map(|e| e.name.as_str())
            .or(block_tool_name)
            .unwrap_or("tool")
            .to_string();
        let call_id = tool_use_id.filter(|id| !id.is_empty());
        let input = entry.and_then(|e| e.input.clone()).unwrap_or(Value::Null);
        let (images, text) = split_tool_result_images(block.get("content"));

        if truthy(block.get("is_error")) {
            let mut error = block.as_object().cloned().unwrap_or_default();
            match &text {
                Some(t) => {
                    error.insert("content".into(), t.clone());
                }
                None => {
                    error.remove("content");
                }
            }
            items.extend(map_tool_call(
                &tool_name,
                call_id,
                input,
                Value::Null,
                "failed",
                Value::Object(error),
            ));
        } else {
            let server = entry
                .map(|e| e.server.as_str())
                .or(str_field(block, "server"))
                .unwrap_or("tool");
            let output = build_tool_output(
                server,
                &tool_name,
                text.as_ref(),
                entry.and_then(|e| e.input.as_ref()),
            );
            items.extend(map_tool_call(
                &tool_name,
                call_id,
                input,
                output.unwrap_or(Value::Null),
                "completed",
                Value::Null,
            ));
        }
        items.extend(
            images
                .iter()
                .filter_map(|(data, mime)| render_image_item(data, mime.as_deref())),
        );
        if let Some(id) = tool_use_id {
            self.tool_uses.remove(id);
        }
    }
}

fn map_string_content(content: &str) -> Vec<Value> {
    if content.is_empty() || content == INTERRUPT_TOOL_USE_PLACEHOLDER || is_noise_text(content) {
        return Vec::new();
    }
    vec![json!({ "type": "assistant_message", "text": content })]
}

/// `splitClaudeToolResultImages`: base64 image blocks become `[image]` text placeholders and are
/// returned as `(data, mimeType)` pairs to render as their own assistant messages.
fn split_tool_result_images(
    content: Option<&Value>,
) -> (Vec<(String, Option<String>)>, Option<Value>) {
    let Some(content) = content else {
        return (Vec::new(), None);
    };
    let Value::Array(blocks) = content else {
        return (Vec::new(), Some(content.clone()));
    };
    let mut images = Vec::new();
    let text = blocks
        .iter()
        .map(|b| {
            let data = (str_field(b, "type") == Some("image"))
                .then(|| b.get("source"))
                .flatten()
                .filter(|s| str_field(s, "type") == Some("base64"))
                .and_then(|s| Some((str_field(s, "data")?, str_field(s, "media_type"))));
            match data {
                Some((data, mime)) => {
                    images.push((data.to_string(), mime.map(str::to_owned)));
                    json!({ "type": "text", "text": "[image]" })
                }
                None => b.clone(),
            }
        })
        .collect();
    (images, Some(Value::Array(text)))
}

// ---- provider images (`provider-image-output.ts`) ---------------------------------------------

/// `frogg-<kind>-<pid>-<random>` in the temp dir, created once per process (`createFroggTempDirSync`).
fn attachment_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let mut bytes = [0u8; 4];
        let _ = getrandom::getrandom(&mut bytes);
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let dir =
            std::env::temp_dir().join(format!("frogg-attachments-{}-{suffix}", std::process::id()));
        std::fs::create_dir_all(&dir).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Some(dir)
    })
    .clone()
}

fn image_extension(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "bin",
    }
}

/// `materializeProviderImage`: the bytes in a content-hashed file in the attachment dir.
fn materialize_image(data: &str, mime: Option<&str>) -> Option<PathBuf> {
    use base64::Engine;
    use sha2::Digest;
    let mut mime = mime.unwrap_or("image/png").to_string();
    let mut data = data.to_string();
    if data.starts_with("data:") {
        static DATA_URL: OnceLock<Regex> = OnceLock::new();
        if let Some(c) = re(&DATA_URL, r"^data:([^;]+);base64,([\s\S]*)$").captures(&data.clone()) {
            mime = c[1].to_string();
            data = c[2].to_string();
        }
    }
    // Node's base64 decoder is lenient: it skips whitespace and stops at invalid input.
    let cleaned: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    let cleaned = cleaned
        .trim_end_matches('=')
        .replace('-', "+")
        .replace('_', "/");
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(cleaned.as_bytes())
        .ok()?;
    let hash: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = attachment_dir()?.join(format!("{hash}.{}", image_extension(&mime)));
    std::fs::write(&path, &bytes).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Some(path)
}

/// `encodeURIComponent` of one path segment.
fn encode_uri_component(segment: &str) -> String {
    let mut out = String::new();
    for b in segment.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_file_path(path: &str) -> String {
    path.split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/")
}

/// `windowsFileUri`: drive paths (`C:\\x`, `\\\\?\\C:\\x`) and UNC shares.
fn windows_file_uri(path: &str) -> Option<String> {
    let network = path.starts_with("\\\\");
    let mut normalized = path.replace('\\', "/");
    let lower = normalized.to_ascii_lowercase();
    if lower.starts_with("//?/unc/") {
        normalized = format!("//{}", &normalized[8..]);
    } else if lower.starts_with("//?/") && is_drive(&normalized[4..]) {
        normalized = normalized[4..].to_string();
    }
    if is_drive(&normalized) {
        let (drive, rest) = normalized.split_at(2);
        return Some(format!("file:///{drive}{}", encode_file_path(rest)));
    }
    if network && normalized.starts_with("//") {
        return Some(format!("file:{}", encode_file_path(&normalized)));
    }
    None
}

fn is_drive(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/'
}

/// The `file:` URI of an absolute path; any other as it is.
pub(super) fn file_uri(path: &str) -> String {
    if let Some(uri) = windows_file_uri(path) {
        uri
    } else if path.starts_with('/') {
        format!("file://{}", encode_file_path(path))
    } else {
        path.to_string()
    }
}

/// `escapeMarkdownImageSource`: a Windows or POSIX path as a `file:` URI.
fn markdown_image_source(path: &str) -> String {
    file_uri(path).replace('\\', "\\\\").replace(')', "\\)")
}

/// `renderProviderImageOutputAsAssistantMarkdown`: an image a provider names by path or URL,
/// else sends as data.
pub(super) fn image_item(
    source: Option<&str>,
    data: Option<&str>,
    mime: Option<&str>,
) -> Option<Value> {
    let source = source.and_then(trimmed_non_empty);
    let inline = |s: &String| s.to_ascii_lowercase().starts_with("data:image/");
    match source {
        Some(source) if !inline(&source) => Some(json!({
            "type": "assistant_message",
            "text": format!("![Image]({})", markdown_image_source(&source)),
        })),
        source => {
            let data = data.and_then(trimmed_non_empty).or(source)?;
            render_image_item(&data, mime)
        }
    }
}

/// The same for a base64 image.
fn render_image_item(data: &str, mime: Option<&str>) -> Option<Value> {
    let data = trimmed_non_empty(data)?;
    let mime = mime.and_then(trimmed_non_empty);
    let text = match materialize_image(&data, mime.as_deref()) {
        Some(path) => format!(
            "![Image]({})",
            markdown_image_source(&path.to_string_lossy())
        ),
        None => "Image output was omitted because it was not available as a file path or URL."
            .to_string(),
    };
    Some(json!({ "type": "assistant_message", "text": text }))
}

/// `isProviderImageMarkdown`.
fn is_provider_image_markdown(text: &str) -> bool {
    static IMAGE: OnceLock<Regex> = OnceLock::new();
    re(
        &IMAGE,
        r"^!\[[^\]]*\]\([^)]*frogg-attachments(?:-[^/\\)]+)?[/\\]+(?:[^/\\)]+[/\\]+)?[0-9a-f]{64}\.[a-z0-9]+\)",
    )
    .is_match(text)
}

fn sorted_value(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sorted_value).collect()),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), sorted_value(&o[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `coerceToolResultContentToString`.
fn coerce_content_to_string(content: Option<&Value>) -> String {
    match content {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks))
            if blocks.iter().all(|b| {
                str_field(b, "type") == Some("text") && b.get("text").is_some_and(Value::is_string)
            }) =>
        {
            blocks.iter().filter_map(|b| str_field(b, "text")).collect()
        }
        Some(v) => serde_json::to_string(&sorted_value(v)).unwrap_or_default(),
    }
}

fn extract_command_text(input: Option<&Value>) -> Option<String> {
    let input = input?;
    match input.get("command") {
        Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
        Some(Value::Array(a)) => {
            let tokens: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            if !tokens.is_empty() {
                return Some(tokens.join(" "));
            }
        }
        _ => {}
    }
    non_empty(input.get("description"))
}

/// `buildToolOutput` + `buildStructuredToolResult` (non-error results).
///
/// Not ported: the generic fallback's `files` list (file changes tracked from tool input), which
/// needs the agent's cwd and filesystem probes.
fn build_tool_output(
    server: &str,
    tool: &str,
    content: Option<&Value>,
    input: Option<&Value>,
) -> Option<Value> {
    let output = coerce_content_to_string(content);
    let server_l = server.to_lowercase();
    let tool_l = tool.to_lowercase();
    let mentions_command =
        |s: &str| s.contains("bash") || s.contains("shell") || s.contains("command");
    let input_has_command = input
        .and_then(|i| i.get("command"))
        .is_some_and(|c| c.is_string() || c.is_array());
    if mentions_command(&server_l) || mentions_command(&tool_l) || input_has_command {
        let mut v = json!({
            "type": "command",
            "command": extract_command_text(input).unwrap_or_else(|| "command".into()),
            "output": output,
        });
        if let Some(cwd) = input.and_then(|i| str_field(i, "cwd")) {
            v["cwd"] = json!(cwd);
        }
        return Some(v);
    }
    let file_path = input.and_then(|i| str_field(i, "file_path"));
    if let Some(fp) = file_path {
        let input = input.expect("file_path implies input");
        if tool_l.contains("write") || tool_l == "write_file" || tool_l == "create_file" {
            return Some(json!({
                "type": "file_write",
                "filePath": fp,
                "oldContent": "",
                "newContent": str_field(input, "content").map(str::to_string).unwrap_or(output),
            }));
        }
        if tool_l.contains("edit") || tool_l.contains("patch") {
            let first = |a: &str, b: &str| str_field(input, a).or_else(|| str_field(input, b));
            let mut v = json!({ "type": "file_edit", "filePath": fp });
            if let Some(d) = first("patch", "diff") {
                v["diff"] = json!(d);
            }
            if let Some(o) = first("old_str", "old_string") {
                v["oldContent"] = json!(o);
            }
            if let Some(n) = first("new_str", "new_string") {
                v["newContent"] = json!(n);
            }
            return Some(v);
        }
        if tool_l.contains("read") || tool_l == "view_file" {
            return Some(json!({ "type": "file_read", "filePath": fp, "content": output }));
        }
    }
    if output.is_empty() {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(&output).unwrap_or(Value::String(output));
    Some(json!({ "output": parsed }))
}

// ---- tool-call-mapper.ts / tool-call-detail-parser.ts -----------------------------------------

fn is_speak_tool_name(name: &str) -> bool {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let lower = name.trim().to_lowercase();
    re(&TOKEN, r"[a-z0-9]+")
        .find_iter(&lower)
        .last()
        .is_some_and(|m| m.as_str() == "speak")
}

/// `mapClaudeToolCall`; None when the call id is missing.
pub(crate) fn map_tool_call(
    raw_name: &str,
    call_id: Option<&str>,
    input: Value,
    output: Value,
    status: &str,
    error: Value,
) -> Option<Value> {
    if raw_name.is_empty() {
        return None;
    }
    let call_id = call_id.filter(|c| !c.trim().is_empty())?;
    let trimmed = raw_name.trim();
    let detail_name = match trimmed {
        "Bash" | "bash" | "shell" | "exec_command" => "shell",
        "Read" | "read" | "read_file" | "view_file" => "read_file",
        "Write" | "write" | "write_file" | "create_file" => "write_file",
        "Edit" | "MultiEdit" | "multi_edit" | "edit" | "apply_patch" | "apply_diff"
        | "str_replace_editor" => "apply_patch",
        n if is_speak_tool_name(n) => "speak",
        n => n,
    };
    let name = if detail_name == "speak" {
        "speak"
    } else {
        trimmed
    };
    let detail = derive_detail(detail_name, &input, &output);
    let error = if status == "failed" && error.is_null() {
        json!({ "message": "Tool call failed" })
    } else {
        error
    };
    Some(json!({
        "type": "tool_call",
        "callId": call_id,
        "name": name,
        "detail": detail,
        "status": status,
        "error": error,
    }))
}

/// A schema result: Err = the schema rejected the value (whole detail falls back to unknown).
type Parsed<T> = Result<T, ()>;

fn opt_string(obj: &Map<String, Value>, key: &str) -> Parsed<Option<String>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(()),
    }
}

fn opt_finite(obj: &Map<String, Value>, key: &str) -> Parsed<Option<Value>> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) if v.as_f64().is_some_and(f64::is_finite) => Ok(Some(v.clone())),
        Some(_) => Err(()),
    }
}

fn opt_nonneg_int(obj: &Map<String, Value>, key: &str) -> Parsed<Option<Value>> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) if v.as_f64().is_some_and(|f| f >= 0.0 && f.fract() == 0.0) => Ok(Some(v.clone())),
        Some(_) => Err(()),
    }
}

fn req<T>(v: Parsed<Option<T>>) -> Parsed<T> {
    v?.ok_or(())
}

fn ne(s: Option<String>) -> Option<String> {
    s.filter(|s| !s.is_empty())
}

fn derive_detail(name: &str, input: &Value, output: &Value) -> Value {
    let parsed = match name {
        "shell" => shell_detail(input, output),
        "read_file" => read_detail(input, output),
        "write_file" => write_detail(input, output),
        "apply_patch" => edit_detail(input, output),
        "WebSearch" | "web_search" => search_detail(input, output, "web_search"),
        "search" => search_input(input).map(|i| search_from(i, "search", Map::new())),
        "Grep" | "grep" => search_detail(input, output, "grep"),
        "Glob" | "glob" => search_detail(input, output, "glob"),
        "WebFetch" | "web_fetch" | "WebFetchTool" | "web_fetch_tool" | "webfetch" => {
            fetch_detail(input, output)
        }
        "Skill" => skill_detail(input, output),
        "speak" => speak_detail(input),
        _ => Err(()),
    };
    match parsed {
        Ok(Some(d)) => d,
        _ => json!({ "type": "unknown", "input": input, "output": output }),
    }
}

/// Insert `key` when `value` is Some.
fn put(target: &mut Value, key: &str, value: Option<impl Into<Value>>) {
    if let Some(v) = value {
        target[key] = v.into();
    }
}

// Shell.

fn command_value(v: &Value) -> Option<Option<String>> {
    match v {
        Value::String(s) => Some(ne(Some(s.clone()))),
        Value::Array(a) if a.iter().all(Value::is_string) => {
            let joined = a
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            Some(ne(Some(joined)))
        }
        _ => None,
    }
}

fn shell_input(input: &Value) -> Parsed<Option<(Option<String>, Option<String>)>> {
    let Some(obj) = input.as_object() else {
        return if input.is_null() { Ok(None) } else { Err(()) };
    };
    let (cwd, dir) = (opt_string(obj, "cwd")?, opt_string(obj, "directory")?);
    let command = obj
        .get("command")
        .and_then(command_value)
        .or_else(|| obj.get("cmd").and_then(command_value))
        .ok_or(())?;
    Ok(Some((command, ne(cwd).or(ne(dir)))))
}

fn shell_output(output: &Value) -> Parsed<Option<(Option<String>, Option<String>, Option<Value>)>> {
    let obj = match output {
        Value::Null => return Ok(None),
        Value::String(s) => return Ok(Some((None, extract_codex_shell_output(Some(s)), None))),
        Value::Object(o) => o,
        _ => return Err(()),
    };
    let mut texts = Vec::new();
    for key in [
        "output",
        "text",
        "content",
        "aggregated_output",
        "aggregatedOutput",
    ] {
        texts.push(opt_string(obj, key)?);
    }
    let command = opt_string(obj, "command")?;
    let exit_field = |o: &Map<String, Value>, k: &str| -> Parsed<Option<Value>> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) if v.as_f64().is_some_and(f64::is_finite) => Ok(Some(v.clone())),
            Some(_) => Err(()),
        }
    };
    let mut exit = exit_field(obj, "exitCode")?.or(exit_field(obj, "exit_code")?);
    if let Some(meta) = obj.get("metadata") {
        let m = meta.as_object().ok_or(())?;
        exit = exit
            .or(exit_field(m, "exitCode")?)
            .or(exit_field(m, "exit_code")?);
    }
    let mut result_command = None;
    for key in ["structuredContent", "structured_content", "result"] {
        if let Some(nested) = obj.get(key) {
            let n = nested.as_object().ok_or(())?;
            if key == "result" {
                result_command = opt_string(n, "command")?;
            }
            for k in ["output", "text", "content"] {
                texts.push(opt_string(n, k)?);
            }
        }
    }
    let raw = texts.into_iter().find_map(ne);
    Ok(Some((
        ne(command).or(ne(result_command)),
        extract_codex_shell_output(raw.as_deref()),
        exit,
    )))
}

fn extract_codex_shell_output(value: Option<&str>) -> Option<String> {
    let text = value.filter(|v| !v.is_empty())?;
    let normalized = text.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let lower: Vec<String> = lines.iter().map(|l| l.trim().to_lowercase()).collect();
    let header = |l: &str| {
        [
            "chunk id:",
            "wall time:",
            "process exited with code",
            "original token count:",
        ]
        .iter()
        .any(|p| l.starts_with(p))
    };
    let envelope = lower.first().is_some_and(|f| f.starts_with("chunk id:"))
        && lower.iter().take(8).any(|l| l.starts_with("wall time:"))
        && lower
            .iter()
            .take(8)
            .any(|l| l.starts_with("process exited with code"));
    if !envelope {
        return Some(text.to_string());
    }
    if let Some(i) = lines.iter().position(|l| l.trim() == "Output:") {
        return ne(Some(lines[i + 1..].join("\n")));
    }
    let first_body = (1..lines.len()).find(|&i| !header(&lower[i]))?;
    ne(Some(lines[first_body..].join("\n")))
}

fn shell_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = shell_input(input)?;
    let output = shell_output(output)?;
    let Some(command) = input
        .as_ref()
        .and_then(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()))
    else {
        return Ok(None);
    };
    let mut d = json!({ "type": "shell", "command": command });
    put(&mut d, "cwd", input.and_then(|i| i.1));
    if let Some((_, out, exit)) = output {
        put(&mut d, "output", ne(out));
        put(&mut d, "exitCode", exit);
    }
    Ok(Some(d))
}

// Read.

fn read_input(input: &Value) -> Parsed<Option<(String, Option<Value>, Option<Value>)>> {
    let Some(obj) = input.as_object() else {
        return if input.is_null() { Ok(None) } else { Err(()) };
    };
    let offset = opt_finite(obj, "offset")?;
    let limit = opt_finite(obj, "limit")?;
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| str_field(input, k))
        .map(|p| Some((p.to_string(), offset, limit)))
        .ok_or(())
}

fn is_read_chunk(v: &Value) -> bool {
    let Some(o) = v.as_object() else {
        return false;
    };
    let keys = ["text", "content", "output"];
    keys.iter()
        .all(|k| o.get(*k).map_or(true, Value::is_string))
        && keys.iter().any(|k| o.get(*k).is_some())
}

fn is_read_content(v: &Value) -> bool {
    v.is_string() || is_read_chunk(v) || v.as_array().is_some_and(|a| a.iter().all(is_read_chunk))
}

fn flatten_read_content(v: Option<&Value>) -> Option<String> {
    let chunk = |c: &Value| {
        non_empty(c.get("text"))
            .or_else(|| non_empty(c.get("content")))
            .or_else(|| non_empty(c.get("output")))
    };
    match v? {
        Value::String(s) => ne(Some(s.clone())),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().filter_map(chunk).collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        o @ Value::Object(_) => chunk(o),
        _ => None,
    }
}

fn read_payload(v: &Value) -> Option<Option<String>> {
    let o = v.as_object()?;
    let keys = ["content", "text", "output"];
    if !keys.iter().any(|k| o.get(*k).is_some())
        || !keys.iter().all(|k| o.get(*k).map_or(true, is_read_content))
    {
        return None;
    }
    Some(
        flatten_read_content(o.get("content"))
            .or_else(|| flatten_read_content(o.get("text")))
            .or_else(|| flatten_read_content(o.get("output"))),
    )
}

fn decode_xml_text(value: &str) -> String {
    static ENTITY: OnceLock<Regex> = OnceLock::new();
    re(
        &ENTITY,
        r"&(?:#(\d+)|#x([0-9a-fA-F]+)|amp|lt|gt|quot|apos);",
    )
    .replace_all(value, |c: &regex::Captures| {
        if let Some(d) = c.get(1) {
            return d
                .as_str()
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string());
        }
        if let Some(h) = c.get(2) {
            return u32::from_str_radix(h.as_str(), 16)
                .ok()
                .and_then(char::from_u32)
                .map(String::from)
                .unwrap_or_else(|| c[0].to_string());
        }
        match &c[0] {
            "&amp;" => "&",
            "&lt;" => "<",
            "&gt;" => ">",
            "&quot;" => "\"",
            "&apos;" => "'",
            other => other,
        }
        .to_string()
    })
    .into_owned()
}

fn parse_xml_read_output(value: &str) -> Option<(Option<String>, Option<String>)> {
    static PATH: OnceLock<Regex> = OnceLock::new();
    static CONTENT: OnceLock<Regex> = OnceLock::new();
    static HAS_CONTENT: OnceLock<Regex> = OnceLock::new();
    let t = value.trim();
    if !t.starts_with("<path>") || !re(&HAS_CONTENT, r"(?i)<content>").is_match(t) {
        return None;
    }
    let path = re(&PATH, r"(?i)<path>([\s\S]*?)</path>")
        .captures(t)
        .and_then(|c| trimmed_non_empty(&c[1]));
    let content = re(&CONTENT, r"(?i)<content>([\s\S]*?)</content>")
        .captures(t)
        .map(|c| c[1].to_string());
    if path.is_none() && content.is_none() {
        return None;
    }
    let content = content.map(|c| {
        let c = c
            .strip_prefix("\r\n")
            .or(c.strip_prefix('\n'))
            .unwrap_or(&c);
        let c = c.strip_suffix("\r\n").or(c.strip_suffix('\n')).unwrap_or(c);
        decode_xml_text(c)
    });
    Some((path.map(|p| decode_xml_text(&p)), content))
}

/// `ToolReadOutputSchema`; None when the output doesn't match (detail then uses input only).
fn read_output(output: &Value) -> Option<(Option<String>, Option<String>)> {
    match output {
        Value::String(s) => {
            Some(parse_xml_read_output(s).unwrap_or_else(|| (None, ne(Some(s.clone())))))
        }
        v if is_read_chunk(v) => Some((None, flatten_read_content(Some(v)))),
        Value::Array(a) if a.iter().all(is_read_chunk) => {
            Some((None, flatten_read_content(Some(output))))
        }
        v => {
            if let Some(c) = read_payload(v) {
                return Some((None, c));
            }
            ["data", "structuredContent", "structured_content"]
                .iter()
                .find_map(|k| v.get(*k).and_then(read_payload))
                .map(|c| (None, c))
        }
    }
}

fn strip_read_gutter(content: &str) -> Option<(String, Option<u64>)> {
    static GUTTER: OnceLock<Regex> = OnceLock::new();
    let gutter = re(&GUTTER, r"^\s*(\d+)\t(.*)$");
    if content.is_empty() {
        return None;
    }
    let normalized = content.replace("\r\n", "\n");
    let mut stripped = Vec::new();
    let (mut non_empty_lines, mut matched) = (0usize, 0usize);
    let mut start = None;
    let mut prev: Option<u64> = None;
    let mut sequential = true;
    let mut first_matched = false;
    let mut saw = false;
    for line in normalized.split('\n') {
        if line.is_empty() {
            stripped.push(line.to_string());
            continue;
        }
        non_empty_lines += 1;
        let Some(c) = gutter.captures(line) else {
            if !saw {
                return None;
            }
            stripped.push(line.to_string());
            continue;
        };
        if !saw {
            first_matched = true;
        }
        saw = true;
        matched += 1;
        let n: u64 = c[1].parse().unwrap_or(0);
        start.get_or_insert(n);
        if prev.is_some_and(|p| n != p + 1) {
            sequential = false;
        }
        prev = Some(n);
        stripped.push(c[2].to_string());
    }
    if !first_matched || !sequential || non_empty_lines == 0 {
        return None;
    }
    if (matched as f64) / (non_empty_lines as f64) < 0.5 {
        return None;
    }
    Some((stripped.join("\n"), start))
}

fn read_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = read_input(input)?;
    let output = read_output(output);
    let file_path = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let raw = output.and_then(|o| o.1);
    let stripped = raw.as_deref().and_then(strip_read_gutter);
    let content = stripped.as_ref().map(|s| s.0.clone()).or(raw);
    let offset = input
        .as_ref()
        .and_then(|i| i.1.clone())
        .or_else(|| stripped.and_then(|s| s.1).map(Value::from));
    let mut d = json!({ "type": "read", "filePath": file_path });
    put(&mut d, "content", ne(content));
    put(&mut d, "offset", offset);
    put(&mut d, "limit", input.and_then(|i| i.2));
    Ok(Some(d))
}

// Write / edit.

fn path_input(obj: &Map<String, Value>) -> Option<String> {
    ["path", "file_path", "filePath"]
        .iter()
        .find_map(|k| obj.get(*k).and_then(Value::as_str))
        .map(str::to_string)
}

fn write_content(obj: &Map<String, Value>) -> Parsed<Option<String>> {
    let c = opt_string(obj, "content")?;
    let n1 = opt_string(obj, "new_content")?;
    let n2 = opt_string(obj, "newContent")?;
    Ok(ne(c).or(ne(n1)).or(ne(n2)))
}

fn write_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = match input {
        Value::Null => None,
        Value::Object(o) => Some((path_input(o).ok_or(())?, write_content(o)?)),
        _ => return Err(()),
    };
    let output = match output {
        Value::Null => None,
        Value::String(_) => Some((None, None)),
        Value::Object(o) => Some((path_input(o), write_content(o)?)),
        _ => return Err(()),
    };
    let file_path = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let content = input.and_then(|i| i.1).or_else(|| output.and_then(|o| o.1));
    let mut d = json!({ "type": "write", "filePath": file_path });
    put(&mut d, "content", content);
    Ok(Some(d))
}

const EDIT_TEXT_KEYS: [&str; 13] = [
    "old_string",
    "old_str",
    "oldContent",
    "old_content",
    "new_string",
    "new_str",
    "newContent",
    "new_content",
    "content",
    "patch",
    "diff",
    "unified_diff",
    "unifiedDiff",
];

fn edit_text_ok(obj: &Map<String, Value>) -> bool {
    EDIT_TEXT_KEYS
        .iter()
        .all(|k| obj.get(*k).map_or(true, Value::is_string))
}

fn first_ne(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| non_empty(obj.get(*k)))
}

fn truncate_diff(text: Option<String>) -> Option<String> {
    const MAX: usize = 12_000;
    let text = text?;
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= MAX {
        return Some(text);
    }
    Some(format!(
        "{}\n...[truncated {} chars]",
        String::from_utf16_lossy(&units[..MAX]),
        units.len() - MAX
    ))
}

const DIFF_KEYS: [&str; 4] = ["patch", "diff", "unified_diff", "unifiedDiff"];

/// (filePath, oldString, newString, unifiedDiff)
type EditFields = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn edit_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input: Option<EditFields> = match input {
        Value::Null => None,
        Value::Object(o) if edit_text_ok(o) => Some((
            Some(path_input(o).ok_or(())?),
            first_ne(o, &["old_string", "old_str", "oldContent", "old_content"]),
            first_ne(
                o,
                &[
                    "new_string",
                    "new_str",
                    "newContent",
                    "new_content",
                    "content",
                ],
            ),
            truncate_diff(first_ne(o, &DIFF_KEYS)),
        )),
        _ => return Err(()),
    };
    let output: Option<EditFields> = match output {
        Value::Null => None,
        Value::Object(o) => {
            let new_string = first_ne(o, &["newContent", "new_content", "content"]);
            let diff = truncate_diff(first_ne(o, &DIFF_KEYS));
            match (edit_text_ok(o), path_input(o)) {
                (true, Some(p)) => Some((Some(p), None, new_string, diff)),
                _ => {
                    let files = o
                        .get("files")
                        .and_then(Value::as_array)
                        .filter(|f| !f.is_empty());
                    let file = files.and_then(|f| f[0].as_object());
                    match file.and_then(|f| path_input(f).map(|p| (p, f))) {
                        Some((p, f))
                            if DIFF_KEYS
                                .iter()
                                .all(|k| f.get(*k).map_or(true, Value::is_string)) =>
                        {
                            Some((Some(p), None, None, truncate_diff(first_ne(f, &DIFF_KEYS))))
                        }
                        _ if edit_text_ok(o) => Some((None, None, new_string, diff)),
                        _ => return Err(()),
                    }
                }
            }
        }
        _ => return Err(()),
    };
    let file_path = input
        .as_ref()
        .and_then(|i| i.0.clone())
        .or_else(|| output.as_ref().and_then(|o| o.0.clone()));
    let Some(file_path) = file_path.and_then(|p| trimmed_non_empty(&p)) else {
        return Ok(None);
    };
    let new_string = input
        .as_ref()
        .and_then(|i| i.2.clone())
        .or_else(|| output.as_ref().and_then(|o| o.2.clone()));
    let diff = input
        .as_ref()
        .and_then(|i| i.3.clone())
        .or_else(|| output.and_then(|o| o.3));
    let mut d = json!({ "type": "edit", "filePath": file_path });
    put(&mut d, "oldString", input.and_then(|i| i.1));
    put(&mut d, "newString", new_string);
    put(&mut d, "unifiedDiff", diff);
    Ok(Some(d))
}

// Search / fetch / skill / speak.

fn search_input(input: &Value) -> Parsed<Option<String>> {
    if input.is_null() {
        return Ok(None);
    }
    ["query", "q", "pattern"]
        .iter()
        .find_map(|k| str_field(input, k))
        .map(|q| Some(q.to_string()))
        .ok_or(())
}

fn search_from(query: Option<String>, tool_name: &str, extra: Map<String, Value>) -> Option<Value> {
    let query = query.filter(|q| !q.is_empty())?;
    let mut d = json!({ "type": "search", "query": query, "toolName": tool_name });
    for (k, v) in extra {
        d[k] = v;
    }
    Some(d)
}

fn string_array(v: Option<&Value>) -> Parsed<Vec<Value>> {
    let a = v.and_then(Value::as_array).ok_or(())?;
    if a.iter().all(Value::is_string) {
        Ok(a.clone())
    } else {
        Err(())
    }
}

fn grep_output(o: &Map<String, Value>) -> Parsed<Map<String, Value>> {
    let num_files = req(opt_nonneg_int(o, "numFiles"))?;
    let filenames = string_array(o.get("filenames"))?;
    let content = opt_string(o, "content")?;
    for k in ["numLines", "appliedLimit", "appliedOffset"] {
        opt_nonneg_int(o, k)?;
    }
    let num_matches = opt_nonneg_int(o, "numMatches")?;
    let mode = match o.get("mode") {
        None => None,
        Some(Value::String(m))
            if ["content", "files_with_matches", "count"].contains(&m.as_str()) =>
        {
            Some(m.clone())
        }
        Some(_) => return Err(()),
    };
    let mut extra = Map::new();
    if let Some(c) = ne(content) {
        extra.insert("content".into(), json!(c));
    }
    if !filenames.is_empty() {
        extra.insert("filePaths".into(), Value::Array(filenames));
    }
    extra.insert("numFiles".into(), num_files);
    if let Some(n) = num_matches {
        extra.insert("numMatches".into(), n);
    }
    if let Some(m) = mode {
        extra.insert("mode".into(), json!(m));
    }
    Ok(extra)
}

fn search_output(output: &Value, tool: &str) -> Parsed<Map<String, Value>> {
    let o = match output {
        Value::Null => return Ok(Map::new()),
        Value::Object(o) => o,
        _ => return Err(()),
    };
    match tool {
        "grep" => grep_output(o).or_else(|_| {
            let text = req(opt_string(o, "output"))?;
            let mut extra = Map::new();
            if !text.is_empty() {
                extra.insert("content".into(), json!(text));
            }
            extra.insert("numFiles".into(), json!(0));
            Ok(extra)
        }),
        "glob" => {
            let duration = req(opt_finite(o, "durationMs"))?;
            let num_files = req(opt_nonneg_int(o, "numFiles"))?;
            let filenames = string_array(o.get("filenames"))?;
            let truncated = o.get("truncated").filter(|t| t.is_boolean()).ok_or(())?;
            let mut extra = Map::new();
            if !filenames.is_empty() {
                extra.insert("filePaths".into(), Value::Array(filenames));
            }
            extra.insert("numFiles".into(), num_files);
            extra.insert("durationMs".into(), duration);
            extra.insert("truncated".into(), truncated.clone());
            Ok(extra)
        }
        _ => {
            req(opt_string(o, "query"))?;
            let duration = req(opt_finite(o, "durationSeconds"))?;
            let results = o.get("results").and_then(Value::as_array).ok_or(())?;
            let (mut hits, mut notes) = (Vec::new(), Vec::new());
            for r in results {
                match r {
                    Value::String(_) => notes.push(r.clone()),
                    Value::Object(e) => {
                        req(opt_string(e, "tool_use_id"))?;
                        let content = e.get("content").and_then(Value::as_array).ok_or(())?;
                        for hit in content {
                            let ok = hit.as_object().is_some_and(|h| {
                                h.get("title").is_some_and(Value::is_string)
                                    && h.get("url").is_some_and(Value::is_string)
                            });
                            if !ok {
                                return Err(());
                            }
                            hits.push(hit.clone());
                        }
                    }
                    _ => return Err(()),
                }
            }
            let mut extra = Map::new();
            if !hits.is_empty() {
                extra.insert("webResults".into(), Value::Array(hits));
            }
            if !notes.is_empty() {
                extra.insert("annotations".into(), Value::Array(notes));
            }
            extra.insert("durationSeconds".into(), duration);
            Ok(extra)
        }
    }
}

fn search_detail(input: &Value, output: &Value, tool: &str) -> Parsed<Option<Value>> {
    let query = search_input(input)?;
    let extra = search_output(output, tool)?;
    Ok(search_from(query, tool, extra))
}

fn fetch_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let input = match input {
        Value::Null => None,
        Value::Object(o) => Some((req(opt_string(o, "url"))?, req(opt_string(o, "prompt"))?)),
        _ => return Err(()),
    };
    let output = match output {
        Value::Null => None,
        Value::Object(o) => {
            let bytes = req(opt_nonneg_int(o, "bytes"))?;
            let code = o
                .get("code")
                .filter(|c| c.as_f64().is_some_and(|f| f.fract() == 0.0))
                .cloned()
                .ok_or(())?;
            let code_text = req(opt_string(o, "codeText"))?;
            let result = req(opt_string(o, "result"))?;
            let duration = req(opt_finite(o, "durationMs"))?;
            let url = req(opt_string(o, "url"))?;
            Some((bytes, code, code_text, result, duration, url))
        }
        _ => return Err(()),
    };
    let url = input
        .as_ref()
        .map(|i| i.0.clone())
        .or_else(|| output.as_ref().map(|o| o.5.clone()))
        .filter(|u| !u.is_empty());
    let Some(url) = url else {
        return Ok(None);
    };
    let mut d = json!({ "type": "fetch", "url": url });
    put(&mut d, "prompt", input.and_then(|i| ne(Some(i.1))));
    if let Some((bytes, code, code_text, result, duration, _)) = output {
        put(&mut d, "result", ne(Some(result)));
        d["code"] = code;
        put(&mut d, "codeText", ne(Some(code_text)));
        d["bytes"] = bytes;
        d["durationMs"] = duration;
    }
    Ok(Some(d))
}

fn skill_detail(input: &Value, output: &Value) -> Parsed<Option<Value>> {
    let skill = match input {
        Value::Null => None,
        Value::Object(o) => Some(req(opt_string(o, "skill"))?),
        _ => return Err(()),
    };
    let text = match output {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => Some(req(opt_string(o, "output"))?),
        _ => return Err(()),
    };
    let Some(skill) = skill.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let mut d = json!({ "type": "plain_text", "label": skill, "icon": "sparkles" });
    put(&mut d, "text", ne(text));
    Ok(Some(d))
}

fn speak_detail(input: &Value) -> Parsed<Option<Value>> {
    let text = match input {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => Some(req(opt_string(o, "text"))?),
        _ => return Err(()),
    };
    let text = text.map(|t| t.trim().to_string()).unwrap_or_default();
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        json!({ "type": "unknown", "input": text, "output": null }),
    ))
}

#[cfg(test)]
mod windows_path_tests {
    use super::markdown_image_source;

    #[test]
    fn windows_paths_become_file_uris() {
        assert_eq!(
            markdown_image_source("C:\\Users\\me\\a b.png"),
            "file:///C:/Users/me/a%20b.png"
        );
        assert_eq!(
            markdown_image_source("\\\\?\\C:\\x\\y.png"),
            "file:///C:/x/y.png"
        );
        assert_eq!(
            markdown_image_source("\\\\server\\share\\y.png"),
            "file://server/share/y.png"
        );
        assert_eq!(
            markdown_image_source("\\\\?\\UNC\\server\\share\\y.png"),
            "file://server/share/y.png"
        );
        assert_eq!(
            markdown_image_source("/tmp/a(1).png"),
            "file:///tmp/a(1\\).png"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(entries: &[Value]) -> String {
        entries
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn extracts_user_text_like_extract_user_message_text() {
        assert_eq!(
            extract_user_message_text(&json!("  Hello world  ")).as_deref(),
            Some("Hello world")
        );
        assert_eq!(
            extract_user_message_text(&json!([
                { "type": "text", "text": "First line" },
                { "type": "text", "text": "Second line" }
            ]))
            .as_deref(),
            Some("First line\n\nSecond line")
        );
        assert_eq!(
            extract_user_message_text(&json!("<command-message>diagnose</command-message>\n<command-name>/diagnose</command-name>\n<command-args>recently the PR data does not update</command-args>")).as_deref(),
            Some("/diagnose recently the PR data does not update")
        );
        assert_eq!(
            extract_user_message_text(&json!("<command-message>caveman:caveman</command-message>\n<command-name>/caveman:caveman</command-name>")).as_deref(),
            Some("/caveman:caveman")
        );
        assert_eq!(
            extract_user_message_text(&json!([{ "type": "image", "source": "foo.png" }])),
            None
        );
    }

    #[test]
    fn user_and_assistant_messages_carry_uuid() {
        let out = convert(&lines(&[
            json!({ "type": "user", "uuid": "u1", "message": { "role": "user", "content": "Run npm test" } }),
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [
                { "type": "thinking", "thinking": "Let me reason about this..." },
                { "type": "text", "text": "Here is my answer." }
            ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "user_message", "text": "Run npm test", "messageId": "u1" }),
                json!({ "type": "reasoning", "text": "Let me reason about this..." }),
                json!({ "type": "assistant_message", "text": "Here is my answer.", "messageId": "a1" }),
            ]
        );
    }

    #[test]
    fn compaction_metadata_variants() {
        let out = convert(&lines(&[
            json!({ "type": "system", "subtype": "compact_boundary", "compactMetadata": { "trigger": "manual", "preTokens": 12 } }),
            json!({ "type": "system", "subtype": "compact_boundary", "compact_metadata": { "trigger": "manual", "pre_tokens": 34 } }),
            json!({ "type": "system", "subtype": "compact_boundary", "compactionMetadata": { "trigger": "auto", "preTokens": 56 } }),
            json!({ "type": "user", "isCompactSummary": true, "message": { "content": "summary" } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "compaction", "status": "completed", "trigger": "manual", "preTokens": 12 }),
                json!({ "type": "compaction", "status": "completed", "trigger": "manual", "preTokens": 34 }),
                json!({ "type": "compaction", "status": "completed", "trigger": "auto", "preTokens": 56 }),
            ]
        );
    }

    #[test]
    fn skips_synthetic_meta_noise_bookkeeping_and_sidechain() {
        let out = convert(&lines(&[
            json!({ "type": "user", "isSynthetic": true, "message": { "content": [{ "type": "text", "text": "Base directory for this skill: /tmp/skill" }] } }),
            json!({ "type": "user", "isMeta": true, "message": { "content": [{ "type": "text", "text": "Base directory" }] } }),
            json!({ "type": "user", "message": { "content": [{ "type": "text", "text": "[Request interrupted by user]" }] } }),
            json!({ "type": "assistant", "message": { "content": "No response requested." } }),
            json!({ "type": "api-request-blob", "message": { "content": [{ "type": "text", "text": "system" }] } }),
            json!({ "type": "user", "message": { "content": "<local-command-stdout>Set model to claude-opus-4-6</local-command-stdout>" } }),
            json!({ "type": "user", "message": { "content": "<local-command-stdout></local-command-stdout>" } }),
            json!({ "type": "user", "isSidechain": true, "message": { "content": "sub-agent prompt" } }),
            json!({ "type": "user", "message": { "content": "fix the bug in auth.ts" } }),
        ]));
        assert_eq!(
            out,
            vec![json!({ "type": "user_message", "text": "fix the bug in auth.ts" })]
        );
    }

    #[test]
    fn task_notifications_become_synthetic_tool_calls() {
        let content = "<task-notification>\n<task-id>bg-queue-1</task-id>\n<status>completed</status>\n<summary>Background task completed</summary>\n<output-file>/tmp/bg-queue-1.txt</output-file>\n</task-notification>";
        let out = convert(&lines(&[
            json!({ "type": "system", "subtype": "task_notification", "uuid": "task-note-system-1", "task_id": "bg-fail-1", "status": "failed", "summary": "Background task failed", "output_file": "/tmp/bg-fail-1.txt" }),
            json!({ "type": "queue-operation", "operation": "enqueue", "uuid": "task-note-queue-1", "content": content }),
            json!({ "type": "queue-operation", "operation": "enqueue" }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({
                    "type": "tool_call", "callId": "task_notification_task-note-system-1", "name": "task_notification",
                    "status": "failed", "error": { "message": "Background task failed" },
                    "detail": { "type": "plain_text", "label": "Background task failed", "icon": "wrench", "text": "Background task failed" },
                    "metadata": { "synthetic": true, "source": "claude_task_notification", "taskId": "bg-fail-1", "status": "failed", "outputFile": "/tmp/bg-fail-1.txt" }
                }),
                json!({
                    "type": "tool_call", "callId": "task_notification_task-note-queue-1", "name": "task_notification",
                    "status": "completed", "error": null,
                    "detail": { "type": "plain_text", "label": "Background task completed", "icon": "wrench", "text": content },
                    "metadata": { "synthetic": true, "source": "claude_task_notification", "taskId": "bg-queue-1", "status": "completed", "outputFile": "/tmp/bg-queue-1.txt" }
                }),
            ]
        );
    }

    #[test]
    fn bash_tool_use_and_result_pair() {
        let out = convert(&lines(&[
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [
                { "type": "text", "text": "Running it." },
                { "type": "tool_use", "id": "toolu_1", "name": "Bash", "input": { "command": "echo done", "description": "Echo" } }
            ] } }),
            json!({ "type": "user", "uuid": "u2", "toolUseResult": { "stdout": "done" }, "message": { "content": [
                { "type": "tool_result", "tool_use_id": "toolu_1", "content": "done" }
            ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                // Assistant entries with tool blocks keep the mapper output untouched (no messageId).
                json!({ "type": "assistant_message", "text": "Running it." }),
                json!({ "type": "tool_call", "callId": "toolu_1", "name": "Bash", "status": "running", "error": null,
                        "detail": { "type": "shell", "command": "echo done" } }),
                json!({ "type": "tool_call", "callId": "toolu_1", "name": "Bash", "status": "completed", "error": null,
                        "detail": { "type": "shell", "command": "echo done", "output": "done" } }),
            ]
        );
    }

    #[test]
    fn read_strips_gutter_and_edit_write_details() {
        let out = convert(&lines(&[
            json!({ "type": "assistant", "message": { "content": [
                { "type": "tool_use", "id": "r1", "name": "Read", "input": { "file_path": "/tmp/a.ts" } },
                { "type": "tool_use", "id": "e1", "name": "Edit", "input": { "file_path": "/tmp/a.ts", "old_string": "a", "new_string": "b" } },
                { "type": "tool_use", "id": "w1", "name": "Write", "input": { "file_path": "/tmp/b.ts", "content": "hello" } }
            ] } }),
            json!({ "type": "user", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "r1", "content": "     3\tconst a = 1;\n     4\tconst b = 2;" },
                { "type": "tool_result", "tool_use_id": "e1", "content": "updated" },
                { "type": "tool_result", "tool_use_id": "w1", "content": "written", "is_error": true }
            ] } }),
        ]));
        let completed: Vec<&Value> = out.iter().skip(3).collect();
        assert_eq!(
            completed[0]["detail"],
            json!({ "type": "read", "filePath": "/tmp/a.ts", "content": "const a = 1;\nconst b = 2;", "offset": 3 })
        );
        assert_eq!(
            completed[1]["detail"],
            json!({ "type": "edit", "filePath": "/tmp/a.ts", "oldString": "a", "newString": "b" })
        );
        assert_eq!(completed[2]["status"], "failed");
        assert_eq!(
            completed[2]["detail"],
            json!({ "type": "write", "filePath": "/tmp/b.ts", "content": "hello" })
        );
        assert_eq!(
            completed[2]["error"],
            json!({ "type": "tool_result", "tool_use_id": "w1", "content": "written", "is_error": true })
        );
    }

    #[test]
    fn search_fetch_skill_and_unknown_details() {
        assert_eq!(
            derive_detail(
                "Grep",
                &json!({ "pattern": "foo" }),
                &json!({ "output": "a.ts:1:foo" })
            ),
            json!({ "type": "search", "query": "foo", "toolName": "grep", "content": "a.ts:1:foo", "numFiles": 0 })
        );
        assert_eq!(
            derive_detail(
                "Glob",
                &json!({ "pattern": "**/*.ts" }),
                &json!({ "durationMs": 5, "numFiles": 1, "filenames": ["a.ts"], "truncated": false })
            ),
            json!({ "type": "search", "query": "**/*.ts", "toolName": "glob", "filePaths": ["a.ts"], "numFiles": 1, "durationMs": 5, "truncated": false })
        );
        assert_eq!(
            derive_detail(
                "WebFetch",
                &json!({ "url": "https://example.com", "prompt": "summarize" }),
                &json!({ "bytes": 10, "code": 200, "codeText": "OK", "result": "page", "durationMs": 3, "url": "https://example.com" })
            ),
            json!({ "type": "fetch", "url": "https://example.com", "prompt": "summarize", "result": "page", "code": 200, "codeText": "OK", "bytes": 10, "durationMs": 3 })
        );
        assert_eq!(
            derive_detail(
                "Skill",
                &json!({ "skill": "pdf" }),
                &json!({ "output": "loaded" })
            ),
            json!({ "type": "plain_text", "label": "pdf", "icon": "sparkles", "text": "loaded" })
        );
        assert_eq!(
            derive_detail("Task", &json!({ "prompt": "go" }), &Value::Null),
            json!({ "type": "unknown", "input": { "prompt": "go" }, "output": null })
        );
        // Plain-text Glob output fails the schema, exactly as the TS union does.
        assert_eq!(
            derive_detail(
                "Glob",
                &json!({ "pattern": "x" }),
                &json!({ "output": "a.ts" })
            )["type"],
            "unknown"
        );
        let speak = map_tool_call(
            "mcp__frogg__speak",
            Some("s1"),
            json!({ "text": " hi " }),
            Value::Null,
            "running",
            Value::Null,
        )
        .unwrap();
        assert_eq!(speak["name"], "speak");
        assert_eq!(
            speak["detail"],
            json!({ "type": "unknown", "input": "hi", "output": null })
        );
        assert!(map_tool_call(
            "Bash",
            None,
            Value::Null,
            Value::Null,
            "running",
            Value::Null
        )
        .is_none());
    }

    #[test]
    fn user_text_beside_tool_results_is_kept_first() {
        let out = convert(&lines(&[
            json!({ "type": "user", "uuid": "u9", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "orphan", "content": "{\"ok\":true}" },
            { "type": "text", "text": "and also this" }
        ] } }),
        ]));
        assert_eq!(
            out,
            vec![
                json!({ "type": "user_message", "text": "and also this", "messageId": "u9" }),
                json!({ "type": "tool_call", "callId": "orphan", "name": "tool", "status": "completed", "error": null,
                        "detail": { "type": "unknown", "input": null, "output": { "output": { "ok": true } } } }),
            ]
        );
    }

    #[test]
    fn sha1_matches_known_vector() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    // ---- images, timestamps, task state -------------------------------------------------------

    #[test]
    fn tool_result_images_become_assistant_image_messages() {
        let png = "iVBORw0KGgo=";
        let out = convert(&lines(&[
            json!({ "type": "assistant", "uuid": "a1", "message": { "content": [
                { "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "/x.png" } }
            ] } }),
            json!({ "type": "user", "uuid": "u1", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": [
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": png } }
                ] }
            ] } }),
        ]));
        let types: Vec<_> = out.iter().map(|i| i["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["tool_call", "tool_call", "assistant_message"]);
        let text = out[2]["text"].as_str().unwrap();
        assert!(is_provider_image_markdown(text), "{text}");
        assert!(text.starts_with("![Image](file://") && text.ends_with(".png)"));
        let raw = serde_json::to_string(&out[1]).unwrap();
        assert!(!raw.contains(png), "base64 must not reach the tool output");
        assert!(!is_provider_image_markdown("![x](/tmp/elsewhere/a.png)"));
    }

    #[test]
    fn tags_are_read_from_a_notification() {
        let text = "<task-notification>\n<Task-ID> a1 </task-id>\n<status></status>\n\
            <summary>one\ntwo</summary></task-notification>";
        // Twice: the second time from the kept pattern.
        for _ in 0..2 {
            assert_eq!(tag_value(text, "task-id").as_deref(), Some("a1"));
            assert_eq!(tag_value(text, "summary").as_deref(), Some("one\ntwo"));
            assert_eq!(tag_value(text, "status"), None);
            assert_eq!(tag_value(text, "output-file"), None);
        }
    }

    #[test]
    fn items_carry_their_entry_timestamp() {
        let out = convert(&lines(&[
            json!({ "type": "user", "uuid": "u1", "timestamp": "2026-08-06T08:04:45.000Z",
                "message": { "content": "hi" } }),
            json!({ "type": "assistant", "uuid": "a1", "timestamp": 1754467485,
                "message": { "content": [{ "type": "text", "text": "hello" }] } }),
            json!({ "type": "assistant", "uuid": "a2", "timestamp": "not a date",
                "message": { "content": [{ "type": "text", "text": "again" }] } }),
        ]));
        assert_eq!(out[0]["_ts"], "2026-08-06T08:04:45.000Z");
        assert_eq!(out[1]["_ts"], "2025-08-06T08:04:45.000Z");
        assert!(out[2].get("_ts").is_none());
    }

    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": id, "name": name, "input": input }] } })
    }

    fn tool_result(id: &str, result: Value) -> Value {
        json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": id, "content": "ok" }] },
            "toolUseResult": result })
    }

    #[test]
    fn task_state_accumulates_create_and_update() {
        let mut s = TaskState::default();
        s.observe(&tool_use(
            "c1",
            "TaskCreate",
            json!({ "subject": "Alpha", "activeForm": "Doing alpha" }),
        ));
        assert_eq!(
            s.observe(&tool_result(
                "c1",
                json!({ "task": { "id": "1", "subject": "Alpha" } })
            )),
            Some(
                json!({ "type": "todo", "items": [{ "id": "1", "text": "Alpha", "status": "pending",
                "completed": false, "activeForm": "Doing alpha" }] })
            )
        );
        s.observe(&tool_use(
            "u1",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "in_progress" }),
        ));
        assert_eq!(
            s.observe(&tool_result(
                "u1",
                json!({ "success": true, "taskId": "1" })
            ))
            .unwrap()["items"][0]["status"],
            "in_progress"
        );
    }

    #[test]
    fn task_state_deletes_ignores_replays_and_keeps_status() {
        let mut s = TaskState::default();
        s.observe(&tool_use(
            "c",
            "TaskCreate",
            json!({ "subject": "Disposable" }),
        ));
        s.observe(&tool_result(
            "c",
            json!({ "task": { "id": "1", "subject": "Disposable" } }),
        ));
        s.observe(&tool_use(
            "d",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "deleted" }),
        ));
        let r = tool_result("d", json!({ "success": true, "taskId": "1" }));
        assert_eq!(s.observe(&r), Some(json!({ "type": "todo", "items": [] })));
        assert_eq!(s.observe(&r), None);

        let mut s = TaskState::default();
        s.observe(&tool_use(
            "c",
            "TaskCreate",
            json!({ "subject": "Original" }),
        ));
        s.observe(&tool_result(
            "c",
            json!({ "task": { "id": "1", "subject": "Original" } }),
        ));
        s.observe(&tool_use(
            "k",
            "TaskUpdate",
            json!({ "taskId": "1", "status": "completed" }),
        ));
        s.observe(&tool_result("k", json!({ "success": true, "taskId": "1" })));
        s.observe(&tool_use(
            "r",
            "TaskUpdate",
            json!({ "taskId": "1", "subject": "Renamed" }),
        ));
        assert_eq!(
            s.observe(&tool_result("r", json!({ "success": true, "taskId": "1" }))),
            Some(json!({ "type": "todo", "items": [
                { "id": "1", "text": "Renamed", "status": "completed", "completed": true }] }))
        );
    }

    #[test]
    fn task_state_snapshots_from_todowrite_and_tasklist() {
        let mut s = TaskState::default();
        assert_eq!(
            s.observe(&tool_use(
                "l",
                "TodoWrite",
                json!({ "todos": [
                { "content": "Legacy", "status": "in_progress", "activeForm": "Working" }] })
            )),
            Some(
                json!({ "type": "todo", "items": [{ "id": "legacy:0", "text": "Legacy",
                "status": "in_progress", "completed": false, "activeForm": "Working" }] })
            )
        );
        s.observe(&tool_use("list", "TaskList", json!({})));
        assert_eq!(
            s.observe(&tool_result("list", json!({ "tasks": [
                { "id": "7", "subject": "Current", "status": "completed", "activeForm": "Finishing" }] }))),
            Some(json!({ "type": "todo", "items": [{ "id": "7", "text": "Current",
                "status": "completed", "completed": true, "activeForm": "Finishing" }] }))
        );
        assert_eq!(
            s.observe(&tool_use("t", "Task", json!({ "description": "x" }))),
            None
        );
    }

    #[test]
    fn replay_puts_task_snapshot_before_the_entry_items() {
        let out = convert(&lines(&[tool_use(
            "l",
            "TodoWrite",
            json!({ "todos": [
            { "content": "A", "status": "pending" }] }),
        )]));
        assert_eq!(out[0]["type"], "todo");
        assert_eq!(out[1]["type"], "tool_call");
    }

    // ---- sub-agents ---------------------------------------------------------------------------

    struct Fixture {
        config: PathBuf,
        cwd: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("claude-hist-{}", uuid::Uuid::new_v4()));
            let cwd = root.join("work");
            std::fs::create_dir_all(&cwd).unwrap();
            Fixture {
                config: root.join("config"),
                cwd,
            }
        }
        fn session(&self) -> PathBuf {
            let dir = project_dir(&self.config, self.cwd.to_str().unwrap());
            std::fs::create_dir_all(&dir).unwrap();
            dir.join("s1.jsonl")
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.session().with_extension("").join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        fn load(&self) -> Vec<Value> {
            load(&self.config, self.cwd.to_str().unwrap(), "s1").unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.config.parent().unwrap());
        }
    }

    fn events(items: &[Value]) -> Vec<Value> {
        items
            .iter()
            .filter(|i| i["type"] == "provider_subagent")
            .map(|i| {
                assert_eq!(i["provider"], "claude");
                i["event"].clone()
            })
            .collect()
    }

    fn task_parent(result: Option<(&str, bool)>) -> Vec<Value> {
        let mut out = vec![
            json!({ "type": "assistant", "uuid": "p1", "timestamp": "2026-01-01T00:00:00.000Z",
            "message": { "content": [{ "type": "tool_use", "id": "toolu_task", "name": "Task",
                "input": { "subagent_type": "Explore", "description": "Find things" } }] } }),
        ];
        if let Some((text, failed)) = result {
            out.push(
                json!({ "type": "user", "uuid": "p2", "message": { "content": [
                { "type": "tool_result", "tool_use_id": "toolu_task", "is_error": failed,
                  "content": [{ "type": "text", "text": text }] }] } }),
            );
        }
        out
    }

    fn child_lines(agent: &str) -> String {
        lines(&[
            json!({ "type": "user", "isSidechain": true, "agentId": agent,
                "timestamp": "2026-01-01T00:00:01.000Z", "message": { "content": "Find things" } }),
            json!({ "type": "assistant", "isSidechain": true, "agentId": agent, "uuid": "c2",
                "timestamp": "2026-01-01T00:00:02.000Z", "effort": "xhigh",
                "message": { "model": "claude-sonnet-5", "stop_reason": "end_turn",
                    "usage": { "input_tokens": 400, "cache_read_input_tokens": 20000, "output_tokens": 50 },
                    "content": [{ "type": "text", "text": "found it" }] } }),
        ])
    }

    #[test]
    fn links_a_subagent_through_its_meta_sidecar() {
        let f = Fixture::new();
        std::fs::write(f.session(), lines(&task_parent(Some(("done", false))))).unwrap();
        f.write("subagents/agent-abc.jsonl", &child_lines("abc"));
        f.write(
            "subagents/agent-abc.meta.json",
            &json!({ "toolUseId": "toolu_task", "agentType": "Explore", "spawnDepth": 1 })
                .to_string(),
        );
        let out = f.load();
        let ev = events(&out);
        assert_eq!(
            ev[0],
            json!({ "type": "upsert", "id": "toolu_task", "status": "running", "title": "Explore",
                "description": "Find things", "toolCallId": "toolu_task",
                "timestamp": "2026-01-01T00:00:01.000Z" })
        );
        assert_eq!(
            ev[1],
            json!({ "type": "upsert", "id": "toolu_task",
                "subtitle": "Explore · claude-sonnet-5 · Extra High · 20.5k tokens",
                "timestamp": "2026-01-01T00:00:02.000Z" })
        );
        assert_eq!(ev[2]["type"], "timeline");
        assert_eq!(
            ev[2]["item"],
            json!({ "type": "user_message", "text": "Find things" })
        );
        assert_eq!(ev[3]["item"]["text"], "found it");
        assert_eq!(ev[3]["timestamp"], "2026-01-01T00:00:02.000Z");
        assert_eq!(ev.last().unwrap()["status"], "completed");
        // Main thread: the Task call, its result, nothing from the sidechain.
        assert!(out
            .iter()
            .filter(|i| i["type"] != "provider_subagent")
            .all(|i| i["type"] == "tool_call"));
    }

    #[test]
    fn meta_link_without_parent_result_and_legacy_scrape() {
        // No parent tool_result: the child's own end_turn completes it.
        let f = Fixture::new();
        std::fs::write(f.session(), lines(&task_parent(None))).unwrap();
        f.write("subagents/agent-abc.jsonl", &child_lines("abc"));
        f.write(
            "subagents/agent-abc.meta.json",
            &json!({ "toolUseId": "toolu_task" }).to_string(),
        );
        assert_eq!(events(&f.load()).last().unwrap()["status"], "completed");

        // No meta: the agentId scraped from the parent's result links it, failure included.
        let f = Fixture::new();
        std::fs::write(
            f.session(),
            lines(&task_parent(Some(("agentId: abc (use SendMessage)", true)))),
        )
        .unwrap();
        f.write("subagents/agent-abc.jsonl", &child_lines("abc"));
        let ev = events(&f.load());
        assert_eq!(ev[0]["id"], "toolu_task");
        assert_eq!(ev.last().unwrap()["status"], "failed");
    }

    #[test]
    fn skips_grandchildren_and_unlinked_sidechains() {
        let f = Fixture::new();
        std::fs::write(f.session(), lines(&task_parent(Some(("done", false))))).unwrap();
        f.write("subagents/agent-deep.jsonl", &child_lines("deep"));
        f.write(
            "subagents/agent-deep.meta.json",
            &json!({ "toolUseId": "toolu_task", "spawnDepth": 2 }).to_string(),
        );
        f.write("subagents/agent-skill.jsonl", &child_lines("skill"));
        f.write(
            "subagents/agent-skill.meta.json",
            &json!({ "toolUseId": "toolu_other" }).to_string(),
        );
        assert!(events(&f.load()).is_empty());
    }

    #[test]
    fn restored_subagent_notifications_are_skipped() {
        let f = Fixture::new();
        let mut parent = task_parent(Some(("done", false)));
        parent.push(json!({ "type": "system", "subtype": "task_notification", "uuid": "n1",
            "task_id": "abc", "tool_use_id": "toolu_task", "status": "completed", "summary": "done" }));
        parent.push(json!({ "type": "system", "subtype": "task_notification", "uuid": "n2",
            "task_id": "bg", "tool_use_id": "toolu_bash", "status": "completed", "summary": "bg done" }));
        std::fs::write(f.session(), lines(&parent)).unwrap();
        f.write("subagents/agent-abc.jsonl", &child_lines("abc"));
        f.write(
            "subagents/agent-abc.meta.json",
            &json!({ "toolUseId": "toolu_task" }).to_string(),
        );
        let out = f.load();
        let notes: Vec<_> = out
            .iter()
            .filter(|i| i["name"] == "task_notification")
            .map(|i| i["callId"].clone())
            .collect();
        assert_eq!(notes, [json!("task_notification_n2")]);
    }

    #[test]
    fn replays_a_workflow_with_children_beneath_it() {
        let f = Fixture::new();
        std::fs::write(
            f.session(),
            lines(&[
                json!({ "type": "assistant", "message": { "content": [{ "type": "tool_use",
                    "id": "toolu_wf", "name": "Workflow", "input": {} }] } }),
                json!({ "type": "user", "message": { "content": [{ "type": "tool_result",
                    "tool_use_id": "toolu_wf",
                    "content": "Workflow launched in background.\nRun ID: wf_run-1" }] } }),
                json!({ "type": "system", "subtype": "task_notification", "uuid": "wn",
                    "tool_use_id": "toolu_wf", "status": "completed" }),
            ]),
        )
        .unwrap();
        f.write(
            "workflows/wf_run-1.json",
            &json!({ "runId": "wf_run-1", "summary": "Verify things", "status": "completed",
                "startTime": 1754467485000u64, "timestamp": "2026-08-06T08:05:00Z",
                "defaultModel": "claude-sonnet-5", "totalTokens": 20400,
                "workflowProgress": [{ "type": "workflow_phase" },
                    { "type": "workflow_agent", "agentId": "kid", "phaseTitle": "Inspect",
                      "model": "claude-sonnet-5", "state": "done" }] })
            .to_string(),
        );
        f.write(
            "subagents/workflows/wf_run-1/journal.jsonl",
            &lines(&[
                json!({ "type": "launched" }),
                json!({ "type": "started", "agentId": "kid", "label": "earlier" }),
                json!({ "type": "result", "agentId": "kid", "result": "kid result" }),
            ]),
        );
        f.write(
            "subagents/workflows/wf_run-1/agent-kid.jsonl",
            &lines(&[
                json!({ "type": "assistant", "isSidechain": true, "agentId": "kid",
                "timestamp": "2026-08-06T08:04:45.000Z",
                "message": { "content": [{ "type": "text", "text": "kid result" }] } }),
            ]),
        );
        let out = f.load();
        let ev = events(&out);
        assert_eq!(
            ev[0],
            json!({ "type": "upsert", "id": "toolu_wf", "status": "running", "title": "Workflow",
                "description": "Verify things", "toolCallId": "toolu_wf",
                "timestamp": "2025-08-06T08:04:45.000Z" })
        );
        assert_eq!(
            ev[1]["item"],
            json!({ "type": "user_message", "text": "Verify things" })
        );
        let kid = "toolu_wf::kid";
        assert!(
            ev.contains(&json!({ "type": "upsert", "id": kid, "status": "running",
            "title": "earlier", "parentSubagentId": "toolu_wf" }))
        );
        assert!(ev.contains(
            &json!({ "type": "upsert", "id": kid, "subtitle": "Inspect · claude-sonnet-5" })
        ));
        // The recorded result already ends the transcript: not appended twice.
        let kid_lines: Vec<_> = ev
            .iter()
            .filter(|e| e["id"] == kid && e["type"] == "timeline")
            .collect();
        assert_eq!(kid_lines.len(), 1);
        assert_eq!(kid_lines[0]["timestamp"], "2026-08-06T08:04:45.000Z");
        assert!(ev.contains(&json!({ "type": "upsert", "id": kid, "status": "completed" })));
        assert!(ev.contains(&json!({ "type": "upsert", "id": "toolu_wf",
            "subtitle": "Workflow · claude-sonnet-5 · 20.4k tokens",
            "timestamp": "2026-08-06T08:05:00.000Z" })));
        assert_eq!(
            ev.last().unwrap(),
            &json!({ "type": "upsert", "id": "toolu_wf", "status": "completed",
                "timestamp": "2026-08-06T08:05:00.000Z" })
        );
        assert!(!out.iter().any(|i| i["name"] == "task_notification"));
    }

    #[test]
    fn a_running_workflows_agents_are_reported_once() {
        let root = std::env::temp_dir().join(format!("workflow-feed-{}", uuid::Uuid::new_v4()));
        let run = root.join("subagents/workflows/wf_1");
        std::fs::create_dir_all(&run).unwrap();
        assert_eq!(workflow_runs(&root), ["wf_1"]);
        let started = json!({ "type": "started", "agentId": "k1", "label": "Reader" });
        std::fs::write(run.join("journal.jsonl"), format!("{started}\n")).unwrap();
        let line = json!({ "type": "assistant", "uuid": "a", "timestamp": "2026-01-01T00:00:00.000Z",
            "message": { "content": [{ "type": "text", "text": "Reading" }] } });
        std::fs::write(run.join("agent-k1.jsonl"), format!("{line}\n")).unwrap();
        let mut feed = WorkflowFeed::default();
        let events = feed.read(&root, "wf_1", "c1", true);
        assert_eq!(events[0]["id"], "c1::k1");
        assert_eq!(events[0]["title"], "Reader");
        assert_eq!(events[0]["parentSubagentId"], "c1");
        assert_eq!(events[1]["item"]["text"], "Reading");
        assert_eq!(events[2]["status"], "running");
        assert!(feed.read(&root, "wf_1", "c1", true).is_empty());

        let result = json!({ "type": "result", "agentId": "k1", "result": "Found it" });
        std::fs::write(run.join("journal.jsonl"), format!("{started}\n{result}\n")).unwrap();
        let events = feed.read(&root, "wf_1", "c1", false);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0]["item"]["text"], "Found it");
        assert_eq!(events[1]["status"], "completed");
    }

    #[test]
    fn missing_transcript_is_none() {
        let f = Fixture::new();
        assert!(load(&f.config, f.cwd.to_str().unwrap(), "s1").is_none());
        assert!(find_transcript(&[f.config.clone()], f.cwd.to_str().unwrap(), "../x").is_none());
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    #[test]
    fn subtitles_use_catalog_labels() {
        record_model_labels(&serde_json::json!([
            { "id": "zz-test-model", "label": "ZZ Test" },
        ]));
        assert_eq!(model_label("zz-test-model"), "ZZ Test");
        assert_eq!(model_label("zz-test-model-20260101"), "ZZ Test");
        assert_eq!(model_label("gateway/zz-test-model"), "ZZ Test");
        assert_eq!(model_label("other"), "other");
        assert_eq!(
            subagent_subtitle(Some("Explore"), Some("zz-test-model"), Some("xhigh"), None)
                .as_deref(),
            Some("Explore · ZZ Test · Extra High")
        );
    }
}

// ---- importable sessions (`listImportableSessions`) ---------------------------------------------

/// `extractClaudeUserText`: a user message's first non-noise text.
fn importable_user_text(message: &Value) -> Option<String> {
    let clean = |s: &str| {
        let n = s.trim();
        (!n.is_empty() && !is_noise_text(n))
            .then(|| normalize_user_prompt(n))
            .flatten()
    };
    if let Some(s) = message.get("content").and_then(Value::as_str) {
        return clean(s);
    }
    if let Some(s) = message.get("text").and_then(Value::as_str) {
        return clean(s);
    }
    message
        .get("content")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .find_map(clean)
}

/// `normalizeImportablePromptPreview`: whitespace collapsed, 160 chars.
fn importable_preview(text: &str) -> Option<String> {
    let n = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!n.is_empty()).then(|| n.chars().take(160).collect())
}

/// `parseClaudeSessionDescriptor`: None when the file names no session or cwd.
pub fn importable_descriptor(path: &Path, mtime_ms: u64) -> Option<Value> {
    let content = std::fs::read_to_string(path).ok()?;
    let (mut session, mut cwd, mut title) = (None::<String>, None::<String>, None::<String>);
    let (mut first, mut last) = (None::<String>, None::<String>);
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if !entry.is_object()
            || entry
                .get("isSidechain")
                .is_some_and(|v| v.as_bool() == Some(true))
        {
            continue;
        }
        let is_user = entry.get("type").and_then(Value::as_str) == Some("user");
        let truthy = |k: &str| {
            entry
                .get(k)
                .is_some_and(|v| !v.is_null() && v != &json!(false) && v != &json!(""))
        };
        if is_user
            && (entry.get("isSynthetic") == Some(&json!(true))
                || entry.get("isMeta") == Some(&json!(true))
                || truthy("toolUseResult"))
        {
            continue;
        }
        if session.is_none() {
            session = entry
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if cwd.is_none() {
            cwd = entry.get("cwd").and_then(Value::as_str).map(str::to_owned);
        }
        if is_user {
            if let Some(text) = entry.get("message").and_then(importable_user_text) {
                if title.is_none() {
                    title = Some(text.clone());
                }
                let preview = importable_preview(&text);
                if first.is_none() {
                    first = preview.clone();
                }
                last = preview;
            }
        }
        if session.is_some() && cwd.is_some() && title.is_some() {
            break;
        }
    }
    let (session, cwd) = (session?, cwd?);
    let title = title
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| {
            format!(
                "Claude session {}",
                session.chars().take(8).collect::<String>()
            )
        });
    Some(json!({
        "providerHandleId": session,
        "cwd": cwd,
        "title": title,
        "firstPromptPreview": first,
        "lastPromptPreview": last,
        "lastActivityMs": mtime_ms,
    }))
}

/// `ClaudeAgentClient.listImportableSessions`: the newest transcripts under
/// `<configDir>/projects` (or the cwd's project dir), as descriptors.
pub fn importable_sessions(config_dir: &Path, cwd: Option<&str>, limit: usize) -> Vec<Value> {
    let jsonl = |dir: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "jsonl") && p.is_file())
                    .collect()
            })
            .unwrap_or_default()
    };
    let files: Vec<PathBuf> = match cwd {
        Some(cwd) => jsonl(&project_dir(config_dir, cwd)),
        None => std::fs::read_dir(config_dir.join("projects"))
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .flat_map(|p| jsonl(&p))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let mut stamped: Vec<(u64, PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let ms = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            Some((ms, p))
        })
        .collect();
    stamped.sort_by(|a, b| b.0.cmp(&a.0));
    stamped
        .into_iter()
        .take(limit * 3)
        .filter_map(|(ms, p)| importable_descriptor(&p, ms))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod importable_tests {
    use super::*;

    #[test]
    fn lists_recent_transcripts_with_title_and_previews() {
        let root = std::env::temp_dir().join(format!("frogg-importable-{}", std::process::id()));
        let project = root.join("projects").join("-tmp-x");
        std::fs::create_dir_all(&project).unwrap();
        let lines = [
            json!({"type":"user","isMeta":true,"sessionId":"s1","cwd":"/tmp/x","message":{"content":"meta"}}),
            json!({"type":"user","sessionId":"s1","cwd":"/tmp/x","message":{"content":[{"type":"text","text":"  Fix   the\nbug  "}]}}),
        ];
        let text: Vec<String> = lines.iter().map(Value::to_string).collect();
        std::fs::write(project.join("s1.jsonl"), text.join("\n")).unwrap();
        std::fs::write(project.join("bad.jsonl"), "{}\n").unwrap();
        let found = importable_sessions(&root, None, 20);
        std::fs::remove_dir_all(&root).ok();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["providerHandleId"], "s1");
        assert_eq!(found[0]["cwd"], "/tmp/x");
        assert_eq!(found[0]["title"], "Fix   the\nbug");
        assert_eq!(found[0]["firstPromptPreview"], "Fix the bug");
    }
}
