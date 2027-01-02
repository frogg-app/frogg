//! Agent records under `$FROGG_HOME/agents`, read the way `agent/agent-storage.ts`
//! reads them: `*.json` at the root and one directory level down, each parsed
//! with `STORED_AGENT_SCHEMA`. Invalid files are skipped, unknown top-level keys
//! are stripped and the schema defaults (`labels: {}`, `lastStatus: "closed"`)
//! are filled in, so the record matches what Node holds in memory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// `STORED_AGENT_SCHEMA` keys, in schema order (zod emits parsed keys in this order), then
/// this daemon's own.
pub const RECORD_KEYS: &[&str] = &[
    "id",
    "provider",
    "cwd",
    "workspaceId",
    "createdAt",
    "updatedAt",
    "lastActivityAt",
    "lastUserMessageAt",
    "title",
    "labels",
    "lastStatus",
    "lastModeId",
    "config",
    "runtimeInfo",
    "features",
    "persistence",
    "lastError",
    "lastUsage",
    "lastUsageAt",
    "sessionUsage",
    "requiresAttention",
    "attentionReason",
    "attentionTimestamp",
    "internal",
    "archivedAt",
    "owner",
    "interruptedTurn",
    // Written by this daemon only; Node drops them. Last, so the rest keeps Node's order.
    "cleanCutChain",
    "heldCutSummary",
    "usageOwner",
    "usagePeople",
    "lastReplyPreview",
    "provisionalTitle",
];

const STATUSES: &[&str] = &["initializing", "idle", "running", "error", "closed"];

/// Nested objects zod parses with `z.object` (strip mode): their keys in schema
/// order. `owner` and `features` are left as written.
const NESTED_KEYS: &[(&str, &[&str])] = &[
    (
        "config",
        &[
            "modeId",
            "model",
            "thinkingOptionId",
            "providerAccountId",
            "featureValues",
            "providerOptions",
            "toolPolicy",
            "systemPrompt",
            "mcpServers",
        ],
    ),
    (
        "runtimeInfo",
        &[
            "provider",
            "sessionId",
            "model",
            "thinkingOptionId",
            "modeId",
            "extra",
        ],
    ),
    (
        "persistence",
        &["provider", "sessionId", "nativeHandle", "metadata"],
    ),
    (
        "lastUsage",
        &[
            "inputTokens",
            "cachedInputTokens",
            "outputTokens",
            "totalCostUsd",
            "contextWindowMaxTokens",
            "contextWindowUsedTokens",
        ],
    ),
    (
        "sessionUsage",
        &[
            "inputTokens",
            "cachedInputTokens",
            "outputTokens",
            "totalCostUsd",
            "turns",
            "lastReportedCostUsd",
        ],
    ),
    ("interruptedTurn", &["at", "reason"]),
];

fn reorder(value: &Value, keys: &[&str]) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    let mut out = Map::new();
    for key in keys {
        if let Some(v) = obj.get(*key) {
            out.insert((*key).to_string(), v.clone());
        }
    }
    Value::Object(out)
}

/// One parsed record. `fields` is in schema order and holds only schema keys.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRecord {
    pub fields: Map<String, Value>,
}

impl AgentRecord {
    pub fn str_field(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(Value::as_str)
    }
    pub fn id(&self) -> &str {
        self.str_field("id").unwrap_or_default()
    }
    pub fn cwd(&self) -> &str {
        self.str_field("cwd").unwrap_or_default()
    }
    pub fn workspace_id(&self) -> Option<&str> {
        self.str_field("workspaceId")
    }
    pub fn archived_at(&self) -> Option<&str> {
        self.str_field("archivedAt")
    }
    pub fn to_value(&self) -> Value {
        Value::Object(self.fields.clone())
    }
}

#[derive(Debug, PartialEq)]
pub struct ParseError(pub String);

fn expect_string(
    obj: &Map<String, Value>,
    key: &str,
    nullable: bool,
    required: bool,
) -> Result<(), ParseError> {
    match obj.get(key) {
        None if required => Err(ParseError(format!("{key}: required"))),
        None => Ok(()),
        Some(Value::String(_)) => Ok(()),
        Some(Value::Null) if nullable => Ok(()),
        Some(_) => Err(ParseError(format!("{key}: expected string"))),
    }
}

fn expect_kind(
    obj: &Map<String, Value>,
    key: &str,
    nullable: bool,
    ok: fn(&Value) -> bool,
) -> Result<(), ParseError> {
    match obj.get(key) {
        None => Ok(()),
        Some(Value::Null) if nullable => Ok(()),
        Some(v) if ok(v) => Ok(()),
        Some(_) => Err(ParseError(format!("{key}: wrong type"))),
    }
}

/// `parseStoredAgentRecord`. Validates the top level; nested objects are kept as
/// written (Node re-validates them on its own load).
pub fn parse_record(value: &Value) -> Result<AgentRecord, ParseError> {
    let obj = value
        .as_object()
        .ok_or_else(|| ParseError("expected object".into()))?;
    for key in ["id", "provider", "cwd", "createdAt", "updatedAt"] {
        expect_string(obj, key, false, true)?;
    }
    expect_string(obj, "workspaceId", false, false)?;
    expect_string(obj, "lastActivityAt", false, false)?;
    for key in [
        "lastUserMessageAt",
        "title",
        "lastModeId",
        "lastError",
        "lastUsageAt",
        "attentionTimestamp",
        "archivedAt",
    ] {
        expect_string(obj, key, true, false)?;
    }
    expect_kind(obj, "labels", false, |v| {
        v.as_object()
            .is_some_and(|m| m.values().all(Value::is_string))
    })?;
    expect_kind(obj, "lastStatus", false, |v| {
        v.as_str().is_some_and(|s| STATUSES.contains(&s))
    })?;
    expect_kind(obj, "attentionReason", true, |v| {
        matches!(v.as_str(), Some("finished" | "error" | "permission"))
    })?;
    for key in ["requiresAttention", "internal"] {
        expect_kind(obj, key, false, Value::is_boolean)?;
    }
    expect_kind(obj, "features", false, Value::is_array)?;
    for key in ["config", "persistence", "interruptedTurn"] {
        expect_kind(obj, key, true, Value::is_object)?;
    }
    for key in ["runtimeInfo", "lastUsage", "sessionUsage", "owner"] {
        expect_kind(obj, key, false, Value::is_object)?;
    }

    let mut fields = Map::new();
    for key in RECORD_KEYS {
        match (obj.get(*key), *key) {
            (Some(v), k) => {
                let v = match NESTED_KEYS.iter().find(|(name, _)| *name == k) {
                    Some((_, keys)) => reorder(v, keys),
                    None => v.clone(),
                };
                fields.insert(k.to_string(), v);
            }
            (None, "labels") => {
                fields.insert("labels".into(), Value::Object(Map::new()));
            }
            (None, "lastStatus") => {
                fields.insert("lastStatus".into(), Value::String("closed".into()));
            }
            (None, _) => {}
        }
    }
    Ok(AgentRecord { fields })
}

/// `projectDirNameFromCwd`: the per-project directory a record is written under.
pub fn project_dir_name(cwd: &str) -> String {
    let root = win32_root(cwd);
    let without_root = cwd[root.len()..].trim_end_matches(['/', '\\']);
    let sanitized_root = collapse(root, |c| c == ':' || c == '/' || c == '\\', "-")
        .trim_matches('-')
        .to_string();
    if without_root.is_empty() {
        return if sanitized_root.is_empty() {
            "root".into()
        } else {
            sanitized_root
        };
    }
    let prefix = if sanitized_root.is_empty() {
        String::new()
    } else {
        format!("{sanitized_root}-")
    };
    prefix + &collapse(without_root, |c| c == '/' || c == '\\', "-")
}

/// Replaces each run of matching chars with `with`.
fn collapse(input: &str, matches: impl Fn(char) -> bool, with: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_run = false;
    for c in input.chars() {
        if matches(c) {
            if !in_run {
                out.push_str(with);
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

/// The `root` that Node's `path.win32.parse` reports.
fn win32_root(path: &str) -> &str {
    let bytes = path.as_bytes();
    let is_sep = |b: u8| b == b'/' || b == b'\\';
    if bytes.is_empty() {
        return "";
    }
    if is_sep(bytes[0]) {
        // UNC: \\server\share\ (both components required).
        if bytes.len() > 2 && is_sep(bytes[1]) && !is_sep(bytes[2]) {
            let mut i = 2;
            while i < bytes.len() && !is_sep(bytes[i]) {
                i += 1;
            }
            if i < bytes.len() {
                let share_start = i + 1;
                let mut j = share_start;
                while j < bytes.len() && !is_sep(bytes[j]) {
                    j += 1;
                }
                if j > share_start {
                    return if j < bytes.len() {
                        &path[..=j]
                    } else {
                        &path[..j]
                    };
                }
            }
        }
        return &path[..1];
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return if bytes.len() >= 3 && is_sep(bytes[2]) {
            &path[..3]
        } else {
            &path[..2]
        };
    }
    ""
}

/// All records on disk, keyed by id, plus where each came from.
#[derive(Debug, Clone, Default)]
pub struct AgentIndex {
    pub records: BTreeMap<String, AgentRecord>,
    /// The file each record in `records` came from.
    pub paths: BTreeMap<String, PathBuf>,
    /// Every file that holds a record of the id, that one included.
    pub copies: BTreeMap<String, Vec<PathBuf>>,
    pub skipped: Vec<PathBuf>,
}

impl AgentIndex {
    pub fn scan(base: &Path) -> Self {
        let mut index = Self::default();
        for path in record_files(base) {
            let parsed = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .and_then(|value| parse_record(&value).ok());
            match parsed {
                Some(record) => {
                    let copies = index.copies.entry(record.id().to_string()).or_default();
                    copies.push(path.clone());
                    // Of two copies the one written last counts.
                    let updated = |r: &AgentRecord| {
                        let at = r.str_field("updatedAt");
                        at.and_then(crate::workspaces::archive_bundle::parse_iso_ms)
                    };
                    if index
                        .records
                        .get(record.id())
                        .is_some_and(|have| updated(have) > updated(&record))
                    {
                        continue;
                    }
                    index.paths.insert(record.id().to_string(), path);
                    index.records.insert(record.id().to_string(), record);
                }
                None => {
                    tracing::warn!(path = %path.display(), "skipping invalid agent record");
                    index.skipped.push(path);
                }
            }
        }
        index
    }

    pub fn get(&self, id: &str) -> Option<&AgentRecord> {
        self.records.get(id)
    }

    pub fn list_by_workspace<'a>(
        &'a self,
        workspace_id: &'a str,
    ) -> impl Iterator<Item = &'a AgentRecord> {
        self.records
            .values()
            .filter(move |r| r.workspace_id() == Some(workspace_id))
    }
}

/// Root `*.json` files first, then each project directory's, sorted for a
/// deterministic last-wins order (Node's readdir order is unspecified too).
pub fn record_files(base: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut root_files = Vec::new();
    let mut dirs = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_file() && is_json(&path) {
            root_files.push(path);
        } else if kind.is_dir() {
            dirs.push(path);
        }
    }
    root_files.sort();
    dirs.sort();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<_> = entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .map(|e| e.path())
            .filter(|p| is_json(p))
            .collect();
        files.sort();
        root_files.extend(files);
    }
    root_files
}

fn is_json(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_dir_names_match_agent_storage() {
        assert_eq!(project_dir_name("/home/dev/app"), "home-dev-app");
        assert_eq!(project_dir_name("/home/dev/app/"), "home-dev-app");
        assert_eq!(project_dir_name("/"), "root");
        assert_eq!(project_dir_name("C:\\Users\\dev\\app"), "C-Users-dev-app");
        assert_eq!(project_dir_name("C:\\"), "C");
        assert_eq!(
            project_dir_name("\\\\server\\share\\repo"),
            "server-share-repo"
        );
        assert_eq!(project_dir_name("relative/dir"), "relative-dir");
        assert_eq!(project_dir_name("/a//b"), "a-b");
    }

    #[test]
    fn parse_strips_unknown_keys_and_fills_defaults_in_schema_order() {
        let record = parse_record(&json!({
            "updatedAt": "u", "createdAt": "c", "cwd": "/x", "provider": "claude",
            "id": "a1", "bogus": true,
        }))
        .unwrap();
        let keys: Vec<_> = record.fields.keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "id",
                "provider",
                "cwd",
                "createdAt",
                "updatedAt",
                "labels",
                "lastStatus"
            ]
        );
        assert_eq!(record.fields["lastStatus"], "closed");
    }

    #[test]
    fn parse_keeps_what_only_this_daemon_writes() {
        let record = parse_record(&json!({
            "cleanCutChain": [{ "summary": "s" }], "heldCutSummary": "h", "usageOwner": "u1", "usagePeople": ["u1"],
            "id": "a", "provider": "p", "cwd": "/", "createdAt": "c", "updatedAt": "u",
        }))
        .unwrap();
        assert_eq!(record.fields["cleanCutChain"][0]["summary"], "s");
        assert_eq!(record.fields["heldCutSummary"], "h");
        assert_eq!(record.fields["usageOwner"], "u1");
        assert_eq!(record.fields["usagePeople"], json!(["u1"]));
        let last = record.fields.keys().next_back();
        assert_eq!(last.map(String::as_str), Some("usagePeople"));
    }

    #[test]
    fn parse_rejects_what_zod_rejects() {
        let base = json!({"id":"a","provider":"p","cwd":"/","createdAt":"c","updatedAt":"u"});
        assert!(parse_record(&base).is_ok());
        for (key, bad) in [
            ("id", json!(1)),
            ("lastStatus", json!("sleeping")),
            ("labels", json!({"k": 1})),
            ("workspaceId", Value::Null),
            ("attentionReason", json!("other")),
            ("internal", json!("yes")),
        ] {
            let mut v = base.clone();
            v[key] = bad;
            assert!(parse_record(&v).is_err(), "{key} should be rejected");
        }
        assert!(parse_record(&json!([])).is_err());
    }
}
