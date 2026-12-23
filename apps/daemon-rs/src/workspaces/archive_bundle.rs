//! Port of `workspace-archive-bundle.ts`: what archive cleanup writes under
//! `<home>/archives/<workspaceId>` (a readable `chat-*.txt` per session, the
//! minimal `transcript.json`, and `session.zip` with records, full timelines and
//! attachments), reading it back for restore, and the checkout safety check.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

pub const ARCHIVE_BUNDLE_FILE: &str = "session.zip";
const LEGACY_BUNDLE_FILE: &str = "session.json.gz";
pub const MINIMAL_TRANSCRIPT_FILE: &str = "transcript.json";

/// `archiveBundleDir`.
pub fn bundle_dir(home: &Path, workspace_id: &str) -> PathBuf {
    let safe: String = workspace_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    home.join("archives").join(safe)
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn render_item(item: &Value) -> Option<String> {
    let text = || s(item, "text").trim().to_string();
    match s(item, "type") {
        "user_message" => Some(format!("You:\n{}", text())),
        "assistant_message" => Some(format!("Agent:\n{}", text())),
        "tool_call" => (s(item, "status") != "running")
            .then(|| format!("  [tool: {} — {}]", s(item, "name"), s(item, "status"))),
        "error" => Some(format!("  [error: {}]", s(item, "message"))),
        "todo" => {
            let items = item.get("items").and_then(Value::as_array)?;
            if items.is_empty() {
                return None;
            }
            let lines: Vec<String> = items
                .iter()
                .map(|t| {
                    let done = t.get("completed").and_then(Value::as_bool) == Some(true);
                    format!("   - {} {}", if done { "[x]" } else { "[ ]" }, s(t, "text"))
                })
                .collect();
            Some(format!("  [tasks]\n{}", lines.join("\n")))
        }
        "compaction" => item
            .get("cleanCut")
            .filter(|c| !c.is_null())
            .map(|_| "  [clean cut: a fresh conversation, primed with a summary]".to_string()),
        _ => None,
    }
}

/// Splits the first prompt of a session a clean cut began into the cut's summary and what the
/// user typed (`prepend_clean_cut_summary` joins them). None for any other prompt.
pub fn split_clean_cut_prompt(text: &str) -> Option<(&str, &str)> {
    const FOLLOWS: &str = "The user's message follows.";
    let rest = text.trim_start().strip_prefix("<clean_cut_summary>")?;
    let (note, after) = rest.split_once("</clean_cut_summary>")?;
    let note = note.trim();
    let summary = match note.split_once("\n\n") {
        Some((intro, summary)) if intro.starts_with("This conversation continues earlier work") => {
            summary.trim()
        }
        _ => note,
    };
    let after = after.trim_start();
    let prompt = after.strip_prefix(FOLLOWS).unwrap_or(after).trim_start();
    Some((summary, prompt))
}

/// Joins an agent's clean-cut chain into one timeline, oldest first: each earlier provider
/// session's history (`earlier(previousSessionId)`), the cut's compaction marker, then the
/// rows of the session after it. Rows that already carry cut markers (a live timeline) are
/// joined to what came before the first of them ([`links_before`]).
pub fn chain_rows(
    chain: &[Value],
    mut current: Vec<Value>,
    earlier: &dyn Fn(&Value, &str) -> Vec<Value>,
) -> Vec<Value> {
    let chain = &chain[..links_before(chain.len(), current.iter().map(|r| is_cut(&r["item"])))];
    if chain.is_empty() {
        return current;
    }
    // The chain's last link writes this marker itself.
    if current.first().is_some_and(|r| is_cut(&r["item"])) {
        current.remove(0);
    }
    let mut out: Vec<Value> = Vec::new();
    // A session joins once, whatever the links say.
    let mut seen = HashSet::new();
    for link in chain {
        let session = link.get("previousSessionId").and_then(Value::as_str);
        let session = session.filter(|session| seen.insert(*session));
        let items = session.map(|session| earlier(link, session));
        for mut item in items.unwrap_or_default() {
            let at = item
                .as_object_mut()
                .and_then(|o| o.remove("_ts"))
                .and_then(|t| t.as_str().map(str::to_owned))
                .unwrap_or_default();
            out.push(json!({ "seq": out.len(), "timestamp": at, "item": item }));
        }
        let at = s(link, "at").to_string();
        let mut marker = link.clone();
        if let Some(marker) = marker.as_object_mut() {
            marker.remove("at");
            marker.remove("previousHandle");
        }
        out.push(json!({ "seq": out.len(), "timestamp": at, "item":
            { "type": "compaction", "status": "completed", "trigger": "manual", "cleanCut": marker } }));
    }
    for mut row in current {
        row["seq"] = json!(out.len());
        out.push(row);
    }
    out
}

/// True for the marker a clean cut leaves in the timeline.
pub fn is_cut(item: &Value) -> bool {
    item.get("cleanCut").is_some_and(|c| !c.is_null())
}

/// How many of a clean-cut chain's `links` ended sessions that a timeline does not hold.
/// `cuts` says for each of its rows whether it is a cut marker. One that begins with a marker
/// was reloaded after that cut, so what came before is missing; otherwise the rows before the
/// first marker are the oldest there are.
pub fn links_before(links: usize, cuts: impl Iterator<Item = bool>) -> usize {
    let mut first = false;
    let mut count = 0;
    for (index, cut) in cuts.enumerate() {
        first |= cut && index == 0;
        count += usize::from(cut);
    }
    match (first, count) {
        (_, 0) => links,
        (true, _) => (links + 1).saturating_sub(count),
        (false, _) => 0,
    }
}

fn rows(agent: &Value) -> &[Value] {
    agent
        .get("timeline")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// `renderChatTranscript`.
pub fn render_chat_transcript(agent: &Value) -> String {
    let record = &agent["record"];
    let title = s(record, "title").trim();
    let header = [
        format!(
            "# {}",
            if title.is_empty() {
                "Untitled session"
            } else {
                title
            }
        ),
        format!("Session: {}", s(record, "id")),
        format!("Provider: {}", s(record, "provider")),
        format!("Folder: {}", s(record, "cwd")),
        format!("Started: {}", s(record, "createdAt")),
        String::new(),
    ];
    let mut body = Vec::new();
    for row in rows(agent) {
        let item = &row["item"];
        if let Some(text) = render_item(item) {
            let stamp = if s(item, "type").ends_with("message") {
                format!("[{}] ", s(row, "timestamp"))
            } else {
                String::new()
            };
            body.push(format!("{stamp}{text}"));
        }
    }
    format!("{}\n{}\n", header.join("\n"), body.join("\n\n"))
}

fn transcript_file_name(record: &Value) -> String {
    let mut slug = String::new();
    let mut dash = false;
    for c in s(record, "title").to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(c);
        } else {
            dash = true;
        }
    }
    let slug: String = slug.chars().take(48).collect();
    let slug = slug.trim_end_matches('-');
    let id: String = s(record, "id").chars().take(8).collect();
    if slug.is_empty() {
        format!("chat-{id}.txt")
    } else {
        format!("chat-{slug}-{id}.txt")
    }
}

/// Appends to `messages`, joining text the provider streamed in pieces.
fn push_message(messages: &mut Vec<Value>, role: &str, row: &Value, item: Option<Value>) {
    messages.push(json!({ "role": role, "text": "", "timestamp": s(row, "timestamp") }));
    if let (Some(item), Some(last)) = (item, messages.last_mut()) {
        last["item"] = item;
    }
}

/// `toMinimalSession`. Messages keep timeline order. All but `assistant` ones carry their raw
/// timeline `item` (sender, tool detail, the cut's marker) so a reader renders them like a live
/// timeline; `tool` stands for every row that is neither a message nor a cut.
pub fn minimal_session(agent: &Value) -> Value {
    let mut messages: Vec<Value> = Vec::new();
    // Where a tool call's row is, for its later states.
    let mut calls: HashMap<String, usize> = HashMap::new();
    // The kind of streamed text the last message still takes.
    let mut open = "";
    for row in rows(agent) {
        let item = &row["item"];
        let kind = s(item, "type");
        let text = s(item, "text");
        if !open.is_empty() && open == kind {
            if let Some(last) = messages.last_mut() {
                let last = match kind {
                    "reasoning" => &mut last["item"]["text"],
                    _ => &mut last["text"],
                };
                *last = json!(format!("{}{text}", last.as_str().unwrap_or_default()));
            }
            continue;
        }
        open = "";
        match kind {
            "compaction" if is_cut(item) => {
                push_message(&mut messages, "cut", row, Some(item.clone()));
                messages.last_mut().unwrap()["text"] = json!(s(&item["cleanCut"], "summary"));
                calls.clear();
            }
            "user_message" => {
                let mut item = item.clone();
                if let Some((summary, prompt)) = split_clean_cut_prompt(text) {
                    // The marker of this cut was lost: the prompt says where it was.
                    if messages.last().is_none_or(|last| last["role"] != "cut") {
                        let cut = json!({ "type": "compaction", "status": "completed",
                            "trigger": "manual", "cleanCut": { "summary": summary } });
                        push_message(&mut messages, "cut", row, Some(cut));
                        messages.last_mut().unwrap()["text"] = json!(summary);
                        calls.clear();
                    }
                    item["text"] = json!(prompt);
                }
                let text = s(&item, "text").trim().to_string();
                if !text.is_empty() {
                    item["text"] = json!(text);
                    push_message(&mut messages, "user", row, Some(item));
                    messages.last_mut().unwrap()["text"] = json!(text);
                }
            }
            "assistant_message" => {
                push_message(&mut messages, "assistant", row, None);
                messages.last_mut().unwrap()["text"] = json!(text);
                open = "assistant_message";
            }
            "tool_call" => {
                let id = s(item, "callId").to_string();
                match calls.get(&id).filter(|_| !id.is_empty()) {
                    Some(at) => messages[*at]["item"] = item.clone(),
                    None => {
                        calls.insert(id, messages.len());
                        push_message(&mut messages, "tool", row, Some(item.clone()));
                    }
                }
            }
            "reasoning" => {
                push_message(&mut messages, "tool", row, Some(item.clone()));
                open = "reasoning";
            }
            "todo" | "error" | "compaction" => {
                push_message(&mut messages, "tool", row, Some(item.clone()));
            }
            _ => {}
        }
    }
    messages.retain_mut(|m| {
        if m["role"] == "assistant" {
            m["text"] = json!(s(m, "text").trim());
        }
        m["role"] != "assistant" || m["text"] != ""
    });
    let record = &agent["record"];
    let model = record
        .pointer("/runtimeInfo/model")
        .or_else(|| record.get("model"))
        .cloned()
        .unwrap_or(Value::Null);
    // Everything before the first message is known, or was looked for.
    let joined = agent["joined"] == true && messages.first().is_none_or(|m| m["role"] != "cut");
    let mut session = json!({
        "agentId": s(record, "id"),
        "title": record.get("title").cloned().unwrap_or(Value::Null),
        "provider": s(record, "provider"),
        "model": model,
        "status": record.get("status").cloned().unwrap_or(Value::Null),
        "createdAt": s(record, "createdAt"),
        "messages": messages,
    });
    if joined {
        session["joined"] = json!(true);
    }
    session
}

/// A minimal session's messages as the timeline rows they came from.
pub fn rows_of_messages(messages: &[Value]) -> Vec<Value> {
    let rows = messages.iter().enumerate().map(|(seq, m)| {
        let text = s(m, "text");
        let item = match (s(m, "role"), &m["item"]) {
            (_, item) if item.is_object() => item.clone(),
            ("cut", _) => json!({ "type": "compaction", "status": "completed",
                "trigger": "manual", "cleanCut": { "summary": text } }),
            ("user", _) => json!({ "type": "user_message", "text": text }),
            _ => json!({ "type": "assistant_message", "text": text }),
        };
        json!({ "seq": seq, "timestamp": m["timestamp"], "item": item })
    });
    rows.collect()
}

/// `collectAttachmentPaths`.
pub fn attachment_paths(home: &Path, agents: &[Value]) -> Vec<PathBuf> {
    let uploads = home.join("uploads");
    let mut found: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if !found.contains(&p) {
            found.push(p);
        }
    };
    fn visit(value: &Value, uploads: &Path, add: &mut dyn FnMut(PathBuf)) {
        match value {
            Value::String(text) => {
                let mut rest = text.as_str();
                while let Some(at) = rest.find("upload_") {
                    let tail = &rest[at..];
                    let end = tail
                        .char_indices()
                        .find(|(_, c)| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
                        .map_or(tail.len(), |(i, _)| i);
                    if end > "upload_".len() {
                        add(uploads.join(&tail[..end]));
                    }
                    rest = &tail[end.max(1)..];
                }
            }
            Value::Array(items) => items.iter().for_each(|v| visit(v, uploads, add)),
            Value::Object(map) => map.values().for_each(|v| visit(v, uploads, add)),
            _ => {}
        }
    }
    for agent in agents {
        for row in rows(agent) {
            let item = &row["item"];
            if s(item, "type") == "user_message" {
                for image in item
                    .get("images")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(p) = image.get("path").and_then(Value::as_str) {
                        add(PathBuf::from(p));
                    }
                }
            }
            visit(item, &uploads, &mut add);
        }
    }
    found
}

fn add_path(entries: &mut Vec<(String, Vec<u8>)>, manifest: &mut Vec<Value>, path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.is_dir() {
        let mut names: Vec<_> = std::fs::read_dir(path)
            .map(|d| d.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        names.sort();
        for child in names {
            add_path(entries, manifest, &child);
        }
        return;
    }
    let display = path.display().to_string();
    if !meta.is_file() || manifest.iter().any(|a| a["path"] == display.as_str()) {
        return;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let name = format!(
        "attachments/{}-{}",
        manifest.len(),
        path.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    );
    entries.push((name.clone(), bytes));
    manifest.push(json!({ "entry": name, "path": display }));
}

fn zip_bytes(entries: &[(String, Vec<u8>)]) -> std::io::Result<Vec<u8>> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(6));
    for (name, bytes) in entries {
        writer
            .start_file(name.as_str(), options)
            .map_err(std::io::Error::other)?;
        writer.write_all(bytes)?;
    }
    Ok(writer.finish().map_err(std::io::Error::other)?.into_inner())
}

fn unzip(bytes: &[u8]) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(std::io::Error::other)?;
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(std::io::Error::other)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data)?;
        let name = file.name().map_err(std::io::Error::other)?.into_owned();
        out.push((name, data));
    }
    Ok(out)
}

pub struct Written {
    pub dir: PathBuf,
    pub attachments: Vec<Value>,
}

/// `writeArchiveBundle`. `bundle` is the `ArchiveBundle` (version, workspaceId,
/// archivedAt, workspace, agents: [{record, timeline}]).
pub fn write_bundle(home: &Path, bundle: &Value) -> std::io::Result<Written> {
    let dir = bundle_dir(home, s(bundle, "workspaceId"));
    std::fs::create_dir_all(&dir)?;
    let agents = bundle
        .get("agents")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for agent in &agents {
        std::fs::write(
            dir.join(transcript_file_name(&agent["record"])),
            render_chat_transcript(agent),
        )?;
    }
    let minimal = json!({
        "version": 1,
        "workspaceId": bundle["workspaceId"],
        "archivedAt": bundle["archivedAt"],
        "workspace": bundle["workspace"],
        "sessions": agents.iter().map(minimal_session).collect::<Vec<_>>(),
    });
    std::fs::write(dir.join(MINIMAL_TRANSCRIPT_FILE), minimal.to_string())?;

    let mut entries = Vec::new();
    let mut attachments = Vec::new();
    for path in attachment_paths(home, &agents) {
        add_path(&mut entries, &mut attachments, &path);
    }
    entries.push(("session.json".into(), bundle.to_string().into_bytes()));
    entries.push((
        "attachments.json".into(),
        Value::Array(attachments.clone()).to_string().into_bytes(),
    ));
    let zipped = zip_bytes(&entries)?;
    let tmp = dir.join(format!("{ARCHIVE_BUNDLE_FILE}.tmp"));
    std::fs::write(&tmp, &zipped)?;
    // Read back before anything is deleted on the strength of it.
    unzip(&std::fs::read(&tmp)?)?;
    std::fs::rename(&tmp, dir.join(ARCHIVE_BUNDLE_FILE))?;
    let _ = std::fs::remove_file(dir.join(LEGACY_BUNDLE_FILE));
    Ok(Written { dir, attachments })
}

/// `readArchiveBundle`: the bundle in `session.zip`, else the legacy `session.json.gz`.
pub fn read_bundle(home: &Path, workspace_id: &str) -> Option<Value> {
    let dir = bundle_dir(home, workspace_id);
    let zipped = std::fs::read(dir.join(ARCHIVE_BUNDLE_FILE))
        .ok()
        .and_then(|bytes| unzip(&bytes).ok());
    if let Some(bundle) = zipped.and_then(|files| {
        let (_, bytes) = files.into_iter().find(|(n, _)| n == "session.json")?;
        serde_json::from_slice(&bytes).ok()
    }) {
        return Some(bundle);
    }
    let raw = std::fs::read(dir.join(LEGACY_BUNDLE_FILE)).ok()?;
    let mut text = String::new();
    flate2::read::GzDecoder::new(raw.as_slice())
        .read_to_string(&mut text)
        .ok()?;
    serde_json::from_str(&text).ok()
}

/// `ownedUploadDirs`: upload folders under `<home>/uploads` the archive holds.
/// `restoreArchiveAttachments`: puts archived attachments back where they were;
/// existing files are left alone. Returns how many it wrote.
pub fn restore_attachments(home: &Path, workspace_id: &str) -> usize {
    let Some(files) = std::fs::read(bundle_dir(home, workspace_id).join(ARCHIVE_BUNDLE_FILE))
        .ok()
        .and_then(|bytes| unzip(&bytes).ok())
    else {
        return 0;
    };
    let manifest: Vec<Value> = files
        .iter()
        .find(|(n, _)| n == "attachments.json")
        .and_then(|(_, b)| serde_json::from_slice(b).ok())
        .unwrap_or_default();
    let mut restored = 0;
    for a in manifest {
        let (Some(entry), Some(path)) = (a["entry"].as_str(), a["path"].as_str()) else {
            continue;
        };
        let path = Path::new(path);
        if path.exists() {
            continue;
        }
        let Some((_, data)) = files.iter().find(|(n, _)| n == entry) else {
            continue;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::write(path, data).is_ok() {
            restored += 1;
        }
    }
    restored
}

pub fn owned_upload_dirs(home: &Path, attachments: &[Value]) -> Vec<PathBuf> {
    let root = home.join("uploads");
    let mut dirs: Vec<PathBuf> = Vec::new();
    for a in attachments {
        let Some(path) = a["path"].as_str() else {
            continue;
        };
        let Ok(rel) = Path::new(path).strip_prefix(&root) else {
            continue;
        };
        let Some(first) = rel.components().next() else {
            continue;
        };
        let id = first.as_os_str().to_string_lossy();
        if id.starts_with("upload_") {
            let dir = root.join(id.as_ref());
            if !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

/// `Date.parse` for `YYYY-MM-DDTHH:MM:SS(.sss)Z` (what the daemon writes).
pub fn parse_iso_ms(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| iso.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, sec) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let ms = if b.get(19) == Some(&b'.') {
        let frac: String = iso[20..].chars().take_while(char::is_ascii_digit).collect();
        format!("{frac:0<3}")[..3].parse::<i64>().ok()?
    } else {
        0
    };
    // Days from civil (Howard Hinnant).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;

    fn agent() -> Value {
        json!({
            "record": {"id":"abcdef1234","title":"Fix the Bug!","provider":"mock","cwd":"/w",
                "createdAt":"2026-01-01T00:00:00.000Z"},
            "timeline": [
                {"seq":1,"timestamp":"t1","item":{"type":"user_message","text":" hi upload_abc.png "}},
                {"seq":2,"timestamp":"t2","item":{"type":"assistant_message","text":"Hel"}},
                {"seq":3,"timestamp":"t3","item":{"type":"assistant_message","text":"lo "}},
                {"seq":4,"timestamp":"t4","item":{"type":"tool_call","name":"ls","status":"completed"}},
                {"seq":5,"timestamp":"t5","item":{"type":"assistant_message","text":"done"}},
            ]
        })
    }

    #[test]
    fn transcripts_render_like_the_ts() {
        let text = render_chat_transcript(&agent());
        assert!(text.starts_with("# Fix the Bug!\nSession: abcdef1234\n"));
        assert!(text.contains("[t1] You:\nhi upload_abc.png"));
        assert!(text.contains("  [tool: ls — completed]"));
        assert_eq!(
            transcript_file_name(&agent()["record"]),
            "chat-fix-the-bug-abcdef12.txt"
        );
        let minimal = minimal_session(&agent());
        let texts: Vec<_> = minimal["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["text"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(texts, ["hi upload_abc.png", "Hello", "", "done"]);
        let roles: Vec<_> = minimal["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(roles, ["user", "assistant", "tool", "assistant"]);
    }

    #[test]
    fn bundles_round_trip_with_attachments() {
        let home = temp_dir();
        std::fs::create_dir_all(home.join("uploads")).unwrap();
        std::fs::write(home.join("uploads/upload_abc.png"), b"png").unwrap();
        let bundle = json!({"version":1,"workspaceId":"wks/1","archivedAt":"2026-01-01T00:00:00.000Z",
            "workspace":null,"agents":[agent()]});
        let written = write_bundle(&home, &bundle).unwrap();
        assert!(written.dir.ends_with("archives/wks_1"));
        assert_eq!(written.attachments.len(), 1);
        assert_eq!(
            owned_upload_dirs(&home, &written.attachments),
            [home.join("uploads/upload_abc.png")]
        );
        let read = read_bundle(&home, "wks/1").unwrap();
        assert_eq!(read["agents"][0]["record"]["id"], "abcdef1234");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn iso_parsing_matches_date_parse() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso_ms("2026-12-16T10:20:30.123Z"),
            Some(1_797_416_430_123)
        );
    }
}

#[cfg(test)]
mod chain_tests {
    use super::*;

    fn msg(role: &str, text: &str) -> Value {
        json!({ "type": format!("{role}_message"), "text": text })
    }

    #[test]
    fn merges_clean_cut_chain_oldest_first() {
        let chain = vec![
            json!({ "summary": "one", "previousSessionId": "s0", "at": "2026-01-01T00:00:01Z" }),
            json!({ "summary": "two", "previousSessionId": "s1", "at": "2026-01-01T00:00:02Z" }),
            json!({ "summary": "three", "previousSessionId": "s2", "at": "2026-01-01T00:00:03Z" }),
        ];
        let wrap = |s: &str| {
            format!("<clean_cut_summary>\nx\n\n{s}\n</clean_cut_summary>\n\nThe user's message follows.\n\n")
        };
        let earlier = |_: &Value, id: &str| match id {
            "s0" => vec![msg("user", "first q"), msg("assistant", "first a")],
            "s1" => vec![
                msg("user", &format!("{}second q", wrap("one"))),
                msg("assistant", "second a"),
            ],
            "s2" => vec![
                msg("user", &format!("{}third q", wrap("two"))),
                msg("assistant", "third a"),
            ],
            _ => vec![],
        };
        let current = vec![json!({ "seq": 0, "timestamp": "t",
            "item": msg("user", &format!("{}fourth q", wrap("three"))) })];
        let merged = chain_rows(&chain, current, &earlier);
        let agent = json!({ "record": { "id": "a" }, "timeline": merged });
        let m = minimal_session(&agent);
        let got: Vec<(String, String)> = m["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                (
                    m["role"].as_str().unwrap().into(),
                    m["text"].as_str().unwrap().into(),
                )
            })
            .collect();
        let want = [
            ("user", "first q"),
            ("assistant", "first a"),
            ("cut", "one"),
            ("user", "second q"),
            ("assistant", "second a"),
            ("cut", "two"),
            ("user", "third q"),
            ("assistant", "third a"),
            ("cut", "three"),
            ("user", "fourth q"),
        ];
        assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
    }

    #[test]
    fn live_timelines_with_markers_are_left_alone() {
        let chain = vec![json!({ "summary": "x", "previousSessionId": "s0" })];
        let row = |item: Value| json!({ "seq": 0, "timestamp": "t", "item": item });
        let cut = |s: &str| row(json!({ "type": "compaction", "cleanCut": { "summary": s } }));
        let current = vec![row(msg("user", "one")), cut("x")];
        let out = chain_rows(&chain, current.clone(), &|_, _| vec![msg("user", "dup")]);
        assert_eq!(out, current);

        // Reloaded after the first cut, then cut again: only what came before is added.
        let chain = vec![
            json!({ "summary": "x", "previousSessionId": "s0", "at": "t" }),
            json!({ "summary": "y", "previousSessionId": "s1", "at": "t" }),
        ];
        let current = vec![cut("x"), row(msg("user", "two")), cut("y")];
        let out = chain_rows(&chain, current, &|_, session| vec![msg("user", session)]);
        let said: Vec<&str> = out
            .iter()
            .map(|r| match is_cut(&r["item"]) {
                true => s(&r["item"]["cleanCut"], "summary"),
                false => s(&r["item"], "text"),
            })
            .collect();
        assert_eq!(said, ["s0", "x", "two", "y"]);
    }

    #[test]
    fn a_link_that_names_a_session_again_adds_it_once() {
        let link = |s: &str| json!({ "summary": s, "previousSessionId": "s0", "at": "t" });
        let said = |_: &Value, _: &str| vec![msg("user", "once")];
        let out = chain_rows(&[link("x"), link("y")], Vec::new(), &said);
        let kinds: Vec<&str> = out.iter().map(|r| s(&r["item"], "type")).collect();
        assert_eq!(kinds, ["user_message", "compaction", "compaction"]);
    }

    #[test]
    fn a_prompt_with_a_summary_becomes_the_cut_it_followed() {
        let prompt = "<clean_cut_summary>\nThis conversation continues earlier work in this \
            workspace. More.\n\n## Goal\n\nShip it\n</clean_cut_summary>\n\n\
            The user's message follows.\n\ngo on";
        assert_eq!(
            split_clean_cut_prompt(prompt),
            Some(("## Goal\n\nShip it", "go on"))
        );
        assert_eq!(split_clean_cut_prompt("go on"), None);
        let row = |item: Value| json!({ "seq": 0, "timestamp": "t", "item": item });
        let call = |status: &str| {
            row(json!({ "type": "tool_call", "callId": "c", "name": "ls", "status": status }))
        };
        let think = |text: &str| row(json!({ "type": "reasoning", "text": text }));
        let rows = vec![
            row(msg("user", prompt)),
            think("Hm"),
            think("m."),
            call("running"),
            row(json!({ "type": "error", "message": "no" })),
            call("completed"),
        ];
        let agent = json!({ "record": { "id": "a" }, "timeline": rows, "joined": true });
        let minimal = minimal_session(&agent);
        let m = minimal["messages"].as_array().unwrap();
        let roles: Vec<&str> = m.iter().map(|m| s(m, "role")).collect();
        assert_eq!(roles, ["cut", "user", "tool", "tool", "tool"]);
        assert_eq!(m[0]["text"], "## Goal\n\nShip it");
        assert_eq!(m[1]["item"]["text"], "go on");
        assert_eq!(m[2]["item"]["text"], "Hmm.");
        assert_eq!(m[3]["item"]["status"], "completed");
        // What came before the cut is still to be looked for.
        assert!(minimal.get("joined").is_none());
        // The rows a session's messages came from give the same messages.
        let agent = json!({ "record": { "id": "a" }, "timeline": rows_of_messages(m) });
        assert_eq!(minimal_session(&agent)["messages"], minimal["messages"]);
    }
}
