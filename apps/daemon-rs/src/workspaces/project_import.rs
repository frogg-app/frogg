//! `project.import.*` (`project-import/{dispatch,service,upload,filesystem,transcript}.ts`):
//! stage a project's files and provider conversation exports, preview them, then create the
//! project and save the transcripts as read-only history.
//!
//! A daemon-source preview offers the provider sessions already on the host for that folder,
//! which are imported as resumable agents, and transcripts from `conversationDirectory`.

use std::collections::{HashMap, HashSet};
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};

/// Owner-only modes and no-follow opens are Unix permissions; elsewhere they are no-ops.
#[cfg(unix)]
const O_NOFOLLOW: i32 = libc::O_NOFOLLOW;
#[cfg(not(unix))]
const O_NOFOLLOW: i32 = 0;

#[cfg(not(unix))]
trait UnixModeShim {
    fn mode(&mut self, _mode: u32) -> &mut Self {
        self
    }
    fn custom_flags(&mut self, _flags: i32) -> &mut Self {
        self
    }
}
#[cfg(not(unix))]
impl UnixModeShim for std::fs::DirBuilder {}
#[cfg(not(unix))]
impl UnixModeShim for std::fs::OpenOptions {}

use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::archive::Deps;
use super::git::expand_tilde;
use super::placement::resolve;
use super::{envelope, Outcome};

const FILES: usize = 2000;
const TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const FILE_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK_BYTES: usize = 192 * 1024;
const SESSIONS: usize = 500;
const MESSAGE_BYTES: usize = 128 * 1024;
const TTL: Duration = Duration::from_secs(60 * 60);

pub fn claims(message: &Value) -> bool {
    let s = |k: &str| message.get(k).is_some_and(Value::is_string);
    if super::registry::global().is_none() || !s("requestId") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("project.import.prepare.request") => {
            s("cwd") && matches!(message["source"].as_str(), Some("daemon" | "client"))
        }
        Some("project.import.upload.request") => {
            s("importId")
                && s("path")
                && s("contentBase64")
                && matches!(message["kind"].as_str(), Some("code" | "conversation"))
                && message["offset"].is_u64()
                && message["complete"].is_boolean()
        }
        Some("project.import.preview.request" | "project.import.cancel.request") => s("importId"),
        Some("project.import.commit.request") => s("importId") && message["sessionIds"].is_array(),
        Some("project.import.list.request") => s("projectId"),
        Some("project.import.read.request") => s("projectId") && s("id"),
        _ => false,
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Kind {
    Code,
    Conversation,
}
impl Kind {
    fn dir(&self) -> &'static str {
        match self {
            Kind::Code => "code",
            Kind::Conversation => "conversation",
        }
    }
}

struct FileState {
    bytes: u64,
    complete: bool,
    kind: Kind,
}

/// `ImportUpload`: a private staging directory with sequential bounded writes.
struct Upload {
    id: String,
    root: PathBuf,
    files: Vec<(String, FileState)>,
    folded: HashSet<String>,
    total: u64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Message {
    role: String,
    text: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transcript {
    id: String,
    provider: String,
    native_session_id: Option<String>,
    title: String,
    messages: Vec<Message>,
}

/// What a previewed conversation is imported from.
#[derive(Clone)]
enum Source {
    /// An entry of `Hub::importable_in`.
    Native(Value),
    Transcript(Transcript),
}

struct Tx {
    home: PathBuf,
    upload: Upload,
    client: bool,
    cwd: String,
    expires: Instant,
    materialized: bool,
    conversation_dir: Option<String>,
    /// Each candidate as the client sees it.
    sessions: Vec<(Value, Source)>,
    committed: Option<Value>,
}

static TXS: LazyLock<tokio::sync::Mutex<HashMap<String, Tx>>> = LazyLock::new(Default::default);

fn err(m: impl Into<String>) -> String {
    m.into()
}

/// `validateImportPath`.
fn validate_path(value: &str) -> Result<String, String> {
    static FORBIDDEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^(?:\.git|\.frogg-import-owner|node_modules|\.env(?:\..*)?|credentials(?:\.json)?|auth\.json)$",
        )
        .unwrap()
    });
    static RESERVED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:\.|$)").unwrap()
    });
    let bad = |part: &str| {
        part.is_empty()
            || part == "."
            || part == ".."
            || part.chars().any(|c| (c as u32) < 32)
            || part.chars().any(|c| "<>:\"|?*".contains(c))
            || part.ends_with('.')
            || part.ends_with(' ')
            || RESERVED.is_match(part)
            || FORBIDDEN.is_match(part)
    };
    if value.is_empty()
        || value.encode_utf16().count() > 1024
        || value.contains('\\')
        || value.split('/').any(bad)
    {
        return Err(err("Invalid or excluded import path"));
    }
    Ok(value.to_string())
}

impl Upload {
    fn write(&mut self, m: &Value) -> Result<(), String> {
        let relative = validate_path(m["path"].as_str().unwrap_or_default())?;
        let kind = if m["kind"] == "code" {
            Kind::Code
        } else {
            Kind::Conversation
        };
        let b64 = m["contentBase64"].as_str().unwrap_or_default();
        let data = (b64.len() <= CHUNK_BYTES.div_ceil(3) * 4)
            .then(|| base64::engine::general_purpose::STANDARD.decode(b64).ok())
            .flatten()
            .ok_or_else(|| err("Invalid upload chunk"))?;
        let offset = m["offset"].as_u64().unwrap_or(u64::MAX);
        let index = self.files.iter().position(|(p, _)| *p == relative);
        let current = index.map(|i| &self.files[i].1);
        if current.is_some_and(|c| c.complete || c.kind != kind)
            || offset != current.map_or(0, |c| c.bytes)
        {
            return Err(err(
                "Upload offset or file state does not match; preview before retrying",
            ));
        }
        let len = data.len() as u64;
        if (current.is_none() && self.files.len() >= FILES)
            || data.len() > CHUNK_BYTES
            || offset + len > FILE_BYTES
            || self.total + len > TOTAL_BYTES
        {
            return Err(err("Project import exceeds file or byte limits"));
        }
        if current.is_none() && self.folded.contains(&relative.to_lowercase()) {
            return Err(err("Import paths collide on case-insensitive filesystems"));
        }
        let filename = self.root.join(kind.dir()).join(&relative);
        let io = |e: std::io::Error| e.to_string();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(filename.parent().unwrap_or(&self.root))
            .map_err(io)?;
        let mut options = std::fs::OpenOptions::new();
        options.custom_flags(O_NOFOLLOW).mode(0o600);
        if current.is_some() {
            options.append(true);
        } else {
            options.write(true).create_new(true);
        }
        options
            .open(&filename)
            .and_then(|mut f| f.write_all(&data))
            .map_err(io)?;
        let state = FileState {
            bytes: offset + len,
            complete: m["complete"].as_bool().unwrap_or(false),
            kind,
        };
        match index {
            Some(i) => self.files[i].1 = state,
            None => self.files.push((relative.clone(), state)),
        }
        self.folded.insert(relative.to_lowercase());
        self.total += len;
        Ok(())
    }

    fn conversations(&self) -> Result<Vec<(String, Vec<u8>)>, String> {
        if self.files.iter().any(|(_, f)| !f.complete) {
            return Err(err("Some project files have not finished uploading"));
        }
        self.files
            .iter()
            .filter(|(_, f)| f.kind == Kind::Conversation)
            .map(|(p, _)| {
                std::fs::read(self.root.join("conversation").join(p))
                    .map(|c| (p.clone(), c))
                    .map_err(|e| e.to_string())
            })
            .collect()
    }

    fn dispose(&self) {
        dispose_materialization(&self.root);
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// `disposeMaterialization`: remove a half-built destination this upload still owns.
fn dispose_materialization(root: &Path) {
    let Some(entry) = std::fs::read_to_string(root.join("materialization.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    else {
        return;
    };
    let (Some(path), Some(owner)) = (entry["path"].as_str(), entry["owner"].as_str()) else {
        return;
    };
    let path = Path::new(path);
    if !path
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with(".frogg-project-import-"))
        || crate::realpath::canonicalize(path).ok().as_deref() != Some(path)
    {
        return;
    }
    if std::fs::read_to_string(path.join(".frogg-import-owner"))
        .ok()
        .as_deref()
        == Some(owner)
    {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// `resolveImportDirectory`.
fn resolve_dir(dir: &str) -> std::io::Result<String> {
    let real = crate::realpath::canonicalize(dir)?;
    if !real.is_dir() {
        return Err(std::io::Error::other(
            "Select an existing project directory on the daemon",
        ));
    }
    Ok(real.to_string_lossy().into_owned())
}

fn expand(cwd: &str) -> String {
    resolve(&expand_tilde(cwd))
}

/// `assertDestinationIdentity`.
fn assert_identity(cwd: &str, existing: bool) -> Result<(), String> {
    let expected = if existing {
        PathBuf::from(cwd)
    } else {
        Path::new(cwd)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    if crate::realpath::canonicalize(&expected).map_err(|e| e.to_string())? != expected {
        return Err(err(
            "The destination changed since preview; select it again",
        ));
    }
    Ok(())
}

/// `materializeProject`: publish uploaded code into a new destination in one rename.
fn materialize(cwd: &str, upload: &Upload) -> Result<(), String> {
    upload.conversations()?;
    let files: Vec<&String> = upload
        .files
        .iter()
        .filter(|(_, f)| f.kind == Kind::Code)
        .map(|(p, _)| p)
        .collect();
    let existing = match std::fs::metadata(cwd) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    assert_identity(cwd, existing)?;
    if existing && !files.is_empty() {
        return Err(err("The destination already exists. Merge conversation files only, or select a new destination for project files"));
    }
    if existing {
        return Ok(());
    }
    let parent = Path::new(cwd).parent().unwrap_or(Path::new("/"));
    let staging = parent.join(format!(
        ".frogg-project-import-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..6]
    ));
    let io = |e: std::io::Error| e.to_string();
    let result = (|| -> Result<(), String> {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging)
            .map_err(io)?;
        let new_file = |path: &Path, data: &[u8]| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .and_then(|mut f| f.write_all(data))
                .map_err(io)
        };
        new_file(&staging.join(".frogg-import-owner"), upload.id.as_bytes())?;
        std::fs::write(
            upload.root.join("materialization.json"),
            json!({ "path": staging.to_string_lossy(), "owner": upload.id }).to_string(),
        )
        .map_err(io)?;
        for relative in files {
            let destination = staging.join(relative);
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(destination.parent().unwrap_or(&staging))
                .map_err(io)?;
            let data = std::fs::read(upload.root.join("code").join(relative)).map_err(io)?;
            new_file(&destination, &data)?;
        }
        assert_identity(cwd, false)?;
        if std::fs::symlink_metadata(cwd).is_ok() {
            return Err(err(
                "The destination was created during import; select a new directory",
            ));
        }
        std::fs::rename(&staging, cwd).map_err(io)?;
        let _ = std::fs::remove_file(Path::new(cwd).join(".frogg-import-owner"));
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// `readDaemonConversations`: `.jsonl` files under an explicit directory, bounded.
fn read_daemon_conversations(directory: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let root = crate::realpath::canonicalize(directory).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    let (mut total, mut visited) = (0u64, 0usize);
    fn visit(
        root: &Path,
        current: &Path,
        depth: usize,
        result: &mut Vec<(String, Vec<u8>)>,
        total: &mut u64,
        visited: &mut usize,
    ) -> Result<(), String> {
        let io = |e: std::io::Error| e.to_string();
        if crate::realpath::canonicalize(current).map_err(io)? != current {
            return Err(err("Conversation directory changed during preview"));
        }
        if depth > 12 {
            return Err(err("Conversation directory exceeds the nesting limit"));
        }
        let mut entries: Vec<_> = std::fs::read_dir(current)
            .map_err(io)?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            *visited += 1;
            if *visited > 2000 {
                return Err(err("Conversation directory exceeds the 2,000 entry limit"));
            }
            let kind = entry.file_type().map_err(io)?;
            let path = entry.path();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                visit(root, &path, depth + 1, result, total, visited)?;
                continue;
            }
            if !kind.is_file() || !entry.file_name().to_string_lossy().ends_with(".jsonl") {
                continue;
            }
            if result.len() >= 500 {
                return Err(err("Select at most 500 conversations"));
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(O_NOFOLLOW)
                .open(&path)
                .map_err(io)?;
            let size = file.metadata().map_err(io)?.len();
            if size > FILE_BYTES || *total + size > TOTAL_BYTES {
                return Err(err("Conversation files exceed import byte limits"));
            }
            let mut buf = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(file, size + 1), &mut buf)
                .map_err(io)?;
            if buf.len() as u64 != size {
                return Err(err(
                    "Conversation file changed while reading; retry preview",
                ));
            }
            *total += size;
            let relative = path.strip_prefix(root).unwrap_or(&path);
            result.push((relative.to_string_lossy().into_owned(), buf));
        }
        Ok(())
    }
    visit(&root, &root, 0, &mut result, &mut total, &mut visited)?;
    Ok(result)
}

fn text_content(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    let Some(parts) = content.as_array() else {
        return String::new();
    };
    parts
        .iter()
        .filter(|p| {
            matches!(
                p["type"].as_str(),
                Some("text" | "input_text" | "output_text")
            ) && p["text"].is_string()
        })
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `parseImportedTranscript`: Claude or Codex JSONL; never trusts embedded paths.
fn parse_transcript(content: &[u8]) -> Result<Transcript, String> {
    if content.len() as u64 > FILE_BYTES {
        return Err(err("Conversation exceeds the 16 MiB limit"));
    }
    let text = String::from_utf8_lossy(content);
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !l.trim().is_empty())
        .collect();
    if lines.is_empty() || lines.len() > 50_000 {
        return Err(err("Invalid conversation row count"));
    }
    let mut provider: Option<&str> = None;
    let mut native: Option<String> = None;
    let mut messages: Vec<Message> = Vec::new();
    let mut seen = HashSet::new();
    for (index, line) in lines.iter().enumerate() {
        let row: Value = serde_json::from_str(line)
            .map_err(|_| format!("Invalid JSON at conversation line {}", index + 1))?;
        if !row.is_object() {
            return Err(format!("Invalid record at conversation line {}", index + 1));
        }
        let payload = row.get("payload").filter(|p| p.is_object());
        let message = row.get("message").filter(|p| p.is_object());
        let kind = row["type"].as_str().unwrap_or_default();
        let (identified, session, role, body) = match (kind, payload, message) {
            ("session_meta", Some(p), _) if p["id"].is_string() => (
                Some("codex"),
                p["id"].as_str().map(str::to_owned),
                None,
                String::new(),
            ),
            ("response_item", Some(p), _) if p["type"] == "message" => (
                Some("codex"),
                None,
                p["role"].as_str().map(str::to_owned),
                text_content(&p["content"]),
            ),
            ("user" | "assistant", _, Some(m)) => (
                Some("claude"),
                row["sessionId"].as_str().map(str::to_owned),
                match m.get("role") {
                    Some(Value::Null) | None => Some(kind.to_string()),
                    Some(r) => r.as_str().map(str::to_owned),
                },
                text_content(&m["content"]),
            ),
            _ => (None, None, None, String::new()),
        };
        if let Some(id) = session {
            if native.as_ref().is_some_and(|n| *n != id) {
                return Err(err("A conversation file contains multiple sessions"));
            }
            native = Some(id);
        }
        if let Some(p) = identified {
            if provider.is_some_and(|q| q != p) {
                return Err(err("Mixed provider conversation format"));
            }
            provider = Some(p);
        }
        if let Some(role @ ("user" | "assistant")) = role.as_deref() {
            if body.trim().is_empty() {
                continue;
            }
            if body.len() > MESSAGE_BYTES {
                return Err(err("A conversation message exceeds the 128 KiB text limit"));
            }
            if let Some(uuid) = row["uuid"].as_str() {
                if !seen.insert(uuid.to_string()) {
                    continue;
                }
            }
            messages.push(Message {
                role: role.to_string(),
                text: body,
            });
        }
    }
    let (Some(provider), false) = (provider, messages.is_empty()) else {
        return Err(err(
            "Select a Claude or Codex JSONL conversation containing text messages",
        ));
    };
    // JSON.stringify({provider, source}); serde_json orders keys the same way here.
    let source = match &native {
        Some(n) => json!(n),
        None => serde_json::to_value(&messages).unwrap_or_default(),
    };
    let identity = json!({ "provider": provider, "source": source }).to_string();
    let title = messages
        .iter()
        .find(|m| m.role == "user")
        .unwrap_or(&messages[0])
        .text
        .encode_utf16()
        .take(120)
        .collect::<Vec<_>>();
    Ok(Transcript {
        id: hex(identity.as_bytes()),
        provider: provider.to_string(),
        native_session_id: native,
        title: String::from_utf16_lossy(&title),
        messages,
    })
}

fn hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn history_dir(home: &Path, project_id: &str) -> PathBuf {
    home.join("project-conversations")
        .join(hex(project_id.as_bytes()))
}

fn is_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn read_history(home: &Path, project_id: &str, id: &str) -> Result<Transcript, String> {
    if !is_id(id) {
        return Err(err("Invalid imported conversation ID"));
    }
    let path = history_dir(home, project_id).join(format!("{id}.json"));
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&raw).map_err(|e| e.to_string())
}

/// `saveTranscriptNow`: false when the saved history already contains this one.
fn save_transcript(home: &Path, project_id: &str, t: &Transcript) -> Result<bool, String> {
    let io = |e: std::io::Error| e.to_string();
    let dir = history_dir(home, project_id);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(io)?;
    let destination = dir.join(format!("{}.json", t.id));
    match std::fs::read_to_string(&destination) {
        Ok(saved) if !saved.is_empty() => {
            let previous: Transcript = serde_json::from_str(&saved).map_err(|e| e.to_string())?;
            let prefix = |short: &[Message], long: &[Message]| {
                short.len() <= long.len()
                    && short
                        .iter()
                        .zip(long)
                        .all(|(a, b)| a.role == b.role && a.text == b.text)
            };
            if prefix(&t.messages, &previous.messages) {
                return Ok(false);
            }
            if !prefix(&previous.messages, &t.messages) {
                return Err(err("This conversation differs from its existing imported history; neither version was overwritten"));
            }
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    let temporary = dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut f| f.write_all(serde_json::to_string(t).unwrap_or_default().as_bytes()))
        .map_err(io)?;
    std::fs::rename(&temporary, &destination).map_err(io)?;
    Ok(true)
}

/// `expireUploads`: drop expired transactions and orphaned staging folders.
fn expire(home: &Path, txs: &mut HashMap<String, Tx>) {
    let now = Instant::now();
    txs.retain(|_, tx| {
        if tx.home != home || tx.expires >= now {
            return true;
        }
        tx.upload.dispose();
        false
    });
    let root = home.join("project-import-staging");
    let active: HashSet<PathBuf> = txs.values().map(|t| t.upload.root.clone()).collect();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if !entry.file_type().is_ok_and(|t| t.is_dir())
            || name.len() != 36
            || !name.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
            || active.contains(&path)
        {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())
            .is_some_and(|age| age > TTL);
        if old {
            dispose_materialization(&path);
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

fn get<'a>(txs: &'a mut HashMap<String, Tx>, id: &str) -> Result<&'a mut Tx, String> {
    match txs.get_mut(id) {
        Some(tx) if tx.expires >= Instant::now() => {
            tx.expires = Instant::now() + TTL;
            Ok(tx)
        }
        _ => Err(err("Import expired; select the source again")),
    }
}

fn find_project(deps: &Deps, cwd: &str) -> Option<String> {
    deps.registry
        .projects()
        .into_iter()
        .find(|p| p.root_path == cwd)
        .map(|p| p.project_id)
}

async fn prepare(deps: &Deps, m: &Value) -> Result<Value, String> {
    let home = deps.ctx.home.clone();
    let mut txs = TXS.lock().await;
    expire(&home, &mut txs);
    if txs
        .values()
        .filter(|t| t.home == home && t.committed.is_none())
        .count()
        >= 3
    {
        return Err(err("Finish or cancel an existing import first"));
    }
    let requested = m["cwd"].as_str().unwrap_or_default();
    let resolved = expand(requested);
    let client = m["source"] == "client";
    let cwd = match resolve_dir(&resolved) {
        Ok(cwd) => cwd,
        Err(e) if client && e.kind() == std::io::ErrorKind::NotFound => {
            let path = Path::new(&resolved);
            let parent = resolve_dir(&path.parent().unwrap_or(Path::new("/")).to_string_lossy())
                .map_err(|e| e.to_string())?;
            Path::new(&parent)
                .join(path.file_name().unwrap_or_default())
                .to_string_lossy()
                .into_owned()
        }
        Err(e) => return Err(e.to_string()),
    };
    let conversation_dir = match m["conversationDirectory"].as_str().map(str::trim) {
        Some(d) if !d.is_empty() => Some(resolve_dir(&expand(d)).map_err(|e| e.to_string())?),
        _ => None,
    };
    let root = home
        .join("project-import-staging")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)
        .map_err(|e| e.to_string())?;
    let id = uuid::Uuid::new_v4().to_string();
    let project_id = find_project(deps, &cwd);
    txs.insert(
        id.clone(),
        Tx {
            home,
            upload: Upload {
                id: id.clone(),
                root,
                files: Vec::new(),
                folded: HashSet::new(),
                total: 0,
            },
            client,
            cwd: cwd.clone(),
            expires: Instant::now() + TTL,
            materialized: false,
            conversation_dir,
            sessions: Vec::new(),
            committed: None,
        },
    );
    Ok(json!({ "importId": id, "cwd": cwd, "projectId": project_id }))
}

/// A provider session as a candidate, under the id Node gives it.
fn native_candidate(session: &Value) -> Value {
    let (provider, handle) = (&session["providerId"], &session["providerHandleId"]);
    let title = ["title", "firstPromptPreview"]
        .iter()
        .filter_map(|k| session[k].as_str())
        .find(|t| !t.trim().is_empty())
        .or(handle.as_str());
    json!({
        "id": hex(json!([provider, handle]).to_string().as_bytes()),
        "provider": provider, "title": title, "sourcePath": session["cwd"],
        "mode": "resumable", "alreadyImportedAgentId": null, "messageCount": null,
    })
}

fn preview(tx: &mut Tx, native: Vec<Value>) -> Result<Value, String> {
    tx.sessions = native
        .into_iter()
        .map(|session| (native_candidate(&session), Source::Native(session)))
        .collect();
    let files = if tx.client {
        tx.upload.conversations()?
    } else if let Some(dir) = &tx.conversation_dir {
        read_daemon_conversations(dir)?
    } else {
        Vec::new()
    };
    for (path, content) in files {
        let t = parse_transcript(&content)?;
        let candidate = json!({
            "id": t.id, "provider": t.provider, "title": t.title, "sourcePath": path,
            "mode": "transcript", "alreadyImportedAgentId": null,
            "messageCount": t.messages.len(),
        });
        let known = tx
            .sessions
            .iter()
            .position(|(c, _)| c["id"] == t.id.as_str());
        let entry = (candidate, Source::Transcript(t));
        match known {
            Some(i) => tx.sessions[i] = entry,
            None => tx.sessions.push(entry),
        }
    }
    if tx.sessions.len() > SESSIONS {
        return Err(err("Select at most 500 conversations per import"));
    }
    Ok(json!({
        "cwd": tx.cwd,
        "sessions": tx.sessions.iter().map(|(c, _)| c.clone()).collect::<Vec<_>>(),
        "fileCount": tx.upload.files.len(),
        "totalBytes": tx.upload.total,
    }))
}

async fn commit(deps: &Deps, tx: &mut Tx, ids: &[Value]) -> Result<Value, String> {
    if let Some(done) = &tx.committed {
        return Ok(done.clone());
    }
    let mut unique: Vec<&str> = Vec::new();
    for id in ids.iter().filter_map(Value::as_str) {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    let selected = unique
        .iter()
        .map(|id| {
            tx.sessions
                .iter()
                .find(|(c, _)| c["id"] == *id)
                .map(|(_, source)| (*id, source.clone()))
                .ok_or_else(|| err("Preview the selected conversations again before importing"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if selected.is_empty() {
        return Err(err("Select at least one conversation"));
    }
    if tx.client && !tx.materialized {
        materialize(&tx.cwd, &tx.upload)?;
        tx.materialized = true;
    }
    assert_identity(&tx.cwd, true)?;
    let project = super::projects::find_or_create_project(&deps.registry, &tx.cwd, &deps.ctx)
        .await
        .map_err(|e| e.to_string())?;
    deps.registry.notify_node().await;
    let (mut imported, mut skipped, mut failures) = (Vec::new(), Vec::new(), Vec::new());
    let (mut agents, mut skipped_agents) = (Vec::new(), Vec::new());
    for (id, source) in &selected {
        let done = match source {
            Source::Transcript(t) => save_transcript(&tx.home, &project.project_id, t).map(|new| {
                let list = if new { &mut imported } else { &mut skipped };
                list.push(id.to_string());
            }),
            Source::Native(session) => import_native(deps, session).await.map(|(agent, new)| {
                let list = if new {
                    &mut agents
                } else {
                    &mut skipped_agents
                };
                list.push(agent);
            }),
        };
        if let Err(error) = done {
            failures.push(json!({ "sessionId": id, "error": error }));
        }
    }
    let result = json!({
        "projectId": project.project_id,
        "importedAgentIds": agents,
        "skippedAgentIds": skipped_agents,
        "importedTranscriptIds": imported,
        "skippedTranscriptIds": skipped,
        "failures": failures,
    });
    if failures_empty(&result) {
        tx.committed = Some(result.clone());
        tx.sessions.clear();
        tx.upload.dispose();
        tx.upload.files.clear();
    }
    Ok(result)
}

/// The agent for a provider session, and whether this import made it.
async fn import_native(deps: &Deps, session: &Value) -> Result<(String, bool), String> {
    let hub = deps.hub.as_ref();
    let hub = hub.ok_or_else(|| err("Sessions cannot be imported on this daemon"))?;
    let s = |k: &str| session[k].as_str().unwrap_or_default();
    // Imported since the preview, or by an earlier try of which another part failed.
    if let Some(agent) = hub.holder_of(s("providerId"), s("providerHandleId")) {
        return Ok((agent, false));
    }
    hub.import_native(session).await.map(|agent| (agent, true))
}

fn failures_empty(result: &Value) -> bool {
    result["failures"].as_array().is_none_or(Vec::is_empty)
}

/// `dispatch.ts` `project.import.read.request`: a page bounded to 128 KiB of text.
fn read_page(t: &Transcript, offset: usize) -> Result<Value, String> {
    let mut messages = Vec::new();
    let mut bytes = 0;
    for row in t.messages.iter().skip(offset) {
        let size = row.text.len();
        if !messages.is_empty() && bytes + size > MESSAGE_BYTES {
            break;
        }
        if size > MESSAGE_BYTES {
            return Err(err("A conversation message is too large to display"));
        }
        messages.push(json!({ "role": row.role, "text": row.text }));
        bytes += size;
    }
    let next = offset + messages.len();
    Ok(json!({
        "title": t.title,
        "messages": messages,
        "nextOffset": (next < t.messages.len()).then_some(next),
    }))
}

async fn run(deps: &Deps, m: &Value) -> Result<Value, String> {
    let home = deps.ctx.home.clone();
    let id = m["importId"].as_str().unwrap_or_default();
    match m["type"].as_str().unwrap_or_default() {
        "project.import.prepare.request" => prepare(deps, m).await,
        "project.import.upload.request" => {
            let mut txs = TXS.lock().await;
            let tx = get(&mut txs, id)?;
            if !tx.client || tx.committed.is_some() {
                return Err(err("This import does not accept uploads"));
            }
            tx.sessions.clear();
            tx.upload.write(m)?;
            Ok(json!({}))
        }
        "project.import.preview.request" => {
            let cwd = {
                let mut txs = TXS.lock().await;
                let tx = get(&mut txs, id)?;
                (!tx.client).then(|| tx.cwd.clone())
            };
            // Asks every provider, so other imports do not wait for it.
            let native = match (deps.hub.as_ref(), cwd) {
                (Some(hub), Some(cwd)) => hub.importable_in(&cwd).await,
                _ => Vec::new(),
            };
            preview(get(&mut *TXS.lock().await, id)?, native)
        }
        "project.import.commit.request" => {
            let mut txs = TXS.lock().await;
            let tx = get(&mut txs, id)?;
            let ids = m["sessionIds"].as_array().cloned().unwrap_or_default();
            if ids.len() > SESSIONS {
                return Err(err("Select at most 500 conversations per import"));
            }
            commit(deps, tx, &ids).await
        }
        "project.import.cancel.request" => {
            let mut txs = TXS.lock().await;
            get(&mut txs, id)?.upload.dispose();
            txs.remove(id);
            Ok(json!({}))
        }
        "project.import.list.request" => {
            let project = m["projectId"].as_str().unwrap_or_default();
            let names = match std::fs::read_dir(history_dir(&home, project)) {
                Ok(entries) => {
                    let mut names: Vec<String> = entries
                        .filter_map(Result::ok)
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    names.sort();
                    names
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(e) => return Err(e.to_string()),
            };
            let mut conversations = Vec::new();
            for name in names {
                let Some(id) = name.strip_suffix(".json").filter(|id| is_id(id)) else {
                    continue;
                };
                let t = read_history(&home, project, id)?;
                conversations.push(json!({ "id": t.id, "provider": t.provider, "title": t.title }));
            }
            Ok(json!({ "conversations": conversations }))
        }
        "project.import.read.request" => {
            let t = read_history(
                &home,
                m["projectId"].as_str().unwrap_or_default(),
                m["id"].as_str().unwrap_or_default(),
            )?;
            read_page(&t, m["offset"].as_u64().unwrap_or(0) as usize)
        }
        _ => Err(err("Unsupported project import request")),
    }
}

pub async fn handle(message: &Value, deps: Deps) -> Option<Outcome> {
    let kind = message["type"].as_str()?;
    let response = kind.replace(".request", ".response");
    let request_id = message["requestId"].clone();
    let payload = match run(&deps, message).await {
        Ok(Value::Object(fields)) => {
            let mut payload = json!({ "requestId": request_id, "error": null });
            payload.as_object_mut()?.extend(fields);
            payload
        }
        Ok(_) => json!({ "requestId": request_id, "error": null }),
        Err(error) => json!({ "requestId": request_id, "error": error }),
    };
    Some(Outcome {
        reply: envelope(&response, payload),
        refresh: Vec::new(),
        publish: false,
        after: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let h = std::env::temp_dir().join(format!("frogg-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    fn claude(lines: &[(&str, &str)]) -> Vec<u8> {
        lines
            .iter()
            .enumerate()
            .map(|(i, (role, text))| {
                json!({ "type": role, "sessionId": "s1", "uuid": format!("u{i}"),
                    "message": { "role": role, "content": [{ "type": "text", "text": text }] } })
                .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into_bytes()
    }

    #[test]
    fn transcript_identity_matches_node() {
        let t = parse_transcript(&claude(&[("user", "Hi"), ("assistant", "Hello")])).unwrap();
        assert_eq!(t.provider, "claude");
        assert_eq!(t.title, "Hi");
        assert_eq!(t.messages.len(), 2);
        // sha256(JSON.stringify({provider:"claude",source:"s1"})).
        assert_eq!(t.id, hex(br#"{"provider":"claude","source":"s1"}"#));
        let codex = br#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"a"}]}}"#;
        let c = parse_transcript(codex).unwrap();
        assert_eq!(
            c.id,
            hex(br#"{"provider":"codex","source":[{"role":"user","text":"a"}]}"#)
        );
        assert!(parse_transcript(b"{nope").unwrap_err().contains("line 1"));
    }

    #[test]
    fn paths_reject_secrets_and_traversal() {
        for bad in [
            "../x",
            "a/.git/c",
            ".env.local",
            "con.txt",
            "a\\b",
            "x.",
            "a//b",
        ] {
            assert!(validate_path(bad).is_err(), "{bad}");
        }
        assert_eq!(validate_path("src/main.rs").unwrap(), "src/main.rs");
    }

    #[test]
    fn history_saves_once_and_extends_by_prefix() {
        let home = scratch();
        let short = parse_transcript(&claude(&[("user", "Hi")])).unwrap();
        let long = parse_transcript(&claude(&[("user", "Hi"), ("assistant", "Yo")])).unwrap();
        assert_eq!(short.id, long.id);
        assert!(save_transcript(home.as_path(), "p", &short).unwrap());
        assert!(!save_transcript(home.as_path(), "p", &short).unwrap());
        assert!(save_transcript(home.as_path(), "p", &long).unwrap());
        assert!(!save_transcript(home.as_path(), "p", &short).unwrap());
        let read = read_history(home.as_path(), "p", &long.id).unwrap();
        let page = read_page(&read, 1).unwrap();
        assert_eq!(page["messages"][0]["text"], "Yo");
        assert_eq!(page["nextOffset"], Value::Null);
    }

    #[test]
    fn upload_materializes_a_new_project() {
        let base = crate::realpath::canonicalize(scratch()).unwrap();
        let root = base.join("staging");
        std::fs::create_dir(&root).unwrap();
        let mut up = Upload {
            id: "u".into(),
            root,
            files: Vec::new(),
            folded: HashSet::new(),
            total: 0,
        };
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        let chunk = |path: &str, offset: u64, data: &str, complete: bool| {
            json!({ "path": path, "kind": "code", "offset": offset,
                "contentBase64": b64(data), "complete": complete })
        };
        up.write(&chunk("src/a.txt", 0, "he", false)).unwrap();
        assert!(up.write(&chunk("src/a.txt", 0, "x", true)).is_err());
        up.write(&chunk("src/a.txt", 2, "llo", true)).unwrap();
        assert!(up.write(&chunk("SRC/a.txt", 0, "x", true)).is_err());
        let cwd = base.join("project");
        materialize(&cwd.to_string_lossy(), &up).unwrap();
        assert_eq!(
            std::fs::read_to_string(cwd.join("src/a.txt")).unwrap(),
            "hello"
        );
        assert!(!cwd.join(".frogg-import-owner").exists());
        assert!(materialize(&cwd.to_string_lossy(), &up).is_err());
    }

    #[test]
    fn a_preview_offers_the_sessions_on_the_host() {
        let home = scratch();
        let mut tx = Tx {
            upload: Upload {
                id: "u".into(),
                root: home.clone(),
                files: Vec::new(),
                folded: HashSet::new(),
                total: 0,
            },
            home,
            client: false,
            cwd: "/p".into(),
            expires: Instant::now() + TTL,
            materialized: false,
            conversation_dir: None,
            sessions: Vec::new(),
            committed: None,
        };
        let session = json!({ "providerId": "claude", "providerHandleId": "s1", "cwd": "/p",
            "title": null, "firstPromptPreview": "Fix it" });
        let out = preview(&mut tx, vec![session.clone()]).unwrap();
        let row = &out["sessions"][0];
        assert_eq!(
            (&row["mode"], &row["title"]),
            (&json!("resumable"), &json!("Fix it"))
        );
        // sha256 of `["claude","s1"]`, as in Node.
        assert_eq!(row["id"], hex(br#"["claude","s1"]"#));
        assert!(matches!(&tx.sessions[0].1, Source::Native(s) if *s == session));
        // Looking again does not list it twice.
        preview(&mut tx, vec![session]).unwrap();
        assert_eq!(tx.sessions.len(), 1);
    }
}
