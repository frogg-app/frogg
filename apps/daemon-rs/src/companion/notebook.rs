//! The Companion's notebook (`notebook.ts`, `store.ts`): one line per topic or task,
//! newest first, in `$FROGG_HOME/companion/notebook.json` exactly as Node writes it
//! (`writeJsonFileAtomic`: two-space JSON, temp file then rename).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const PROMPT_BYTE_CAP: usize = 2048;
pub const MAX_NOTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub status: String,
    pub agent_id: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Notebook {
    pub notes: Vec<Note>,
}

/// `CompanionNoteSchema.safeParse`: every key present, `agentId` nullable, the rest strings.
fn parse_note(v: &Value) -> Option<Note> {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let note = Note {
        id: s("id").filter(|x| !x.is_empty())?,
        kind: s("kind").filter(|k| k == "topic" || k == "task")?,
        text: s("text").filter(|x| !x.is_empty())?,
        status: s("status").filter(|k| ["open", "active", "done"].contains(&k.as_str()))?,
        agent_id: match v.get("agentId")? {
            Value::Null => None,
            Value::String(a) => Some(a.clone()),
            _ => return None,
        },
        updated_at: s("updatedAt")?,
    };
    Some(note)
}

/// `parseNotebook`: a note that no longer validates is dropped, not the notebook.
pub fn parse(raw: &Value) -> Notebook {
    let notes = raw
        .get("notes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(parse_note).take(MAX_NOTES).collect())
        .unwrap_or_default();
    Notebook { notes }
}

#[derive(Debug, Clone)]
pub struct NoteInput {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub status: String,
    pub agent_id: Option<String>,
}

/// `applyNote`: upsert by id, newest first.
pub fn apply(notebook: &Notebook, input: NoteInput, updated_at: &str) -> Notebook {
    let note = Note {
        id: input.id,
        kind: input.kind,
        text: input.text.trim().to_string(),
        status: input.status,
        agent_id: input.agent_id,
        updated_at: updated_at.to_string(),
    };
    let mut notes = vec![note.clone()];
    notes.extend(notebook.notes.iter().filter(|n| n.id != note.id).cloned());
    notes.truncate(MAX_NOTES);
    Notebook { notes }
}

/// `serializeNotebookForPrompt`: whole lines only, oldest dropped past the byte cap.
pub fn prompt_text(notebook: &Notebook) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut bytes = 0;
    for note in &notebook.notes {
        let agent = note
            .agent_id
            .as_ref()
            .map(|a| format!(" [agent {a}]"))
            .unwrap_or_default();
        let line = format!("- {} ({}): {}{agent}", note.kind, note.status, note.text);
        let cost = line.len() + usize::from(!kept.is_empty());
        if bytes + cost > PROMPT_BYTE_CAP {
            break;
        }
        bytes += cost;
        kept.push(line);
    }
    kept.join("\n")
}

/// The wire's `CompanionNotebook`: entries plus the newest note's time.
pub fn payload(notebook: &Notebook) -> Value {
    json!({
        "entries": notebook.notes,
        "updatedAt": notebook.notes.first().map_or("1970-01-01T00:00:00.000Z", |n| n.updated_at.as_str()),
    })
}

/// `writeFileAtomic`: a uniquely named temp file next to the target, then rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temp = dir.join(format!(
        ".{name}.{}.{}.{}.tmp",
        std::process::id(),
        super::now_ms(),
        uuid::Uuid::new_v4()
    ));
    let result = std::fs::write(&temp, data).and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// `CompanionNotebookStore`: owns the file; mutations are serialised on one lock.
pub struct Store {
    path: PathBuf,
    loaded: tokio::sync::Mutex<Option<Notebook>>,
}

impl Store {
    pub fn new(home: &Path) -> Self {
        Self::at(home.join("companion").join("notebook.json"))
    }

    pub fn at(path: PathBuf) -> Self {
        Self {
            path,
            loaded: tokio::sync::Mutex::new(None),
        }
    }

    fn read(&self) -> Result<Notebook, String> {
        match std::fs::read_to_string(&self.path) {
            Ok(raw) => Ok(serde_json::from_str::<Value>(&raw)
                .map(|v| parse(&v))
                .unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Notebook::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub async fn get(&self) -> Result<Notebook, String> {
        let mut slot = self.loaded.lock().await;
        if slot.is_none() {
            *slot = Some(self.read()?);
        }
        Ok(slot.clone().unwrap_or_default())
    }

    pub async fn note(&self, input: NoteInput) -> Result<Notebook, String> {
        let mut slot = self.loaded.lock().await;
        let current = match slot.take() {
            Some(n) => n,
            None => self.read()?,
        };
        let next = apply(&current, input, &super::now_iso());
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        let written = write_atomic(&self.path, text.as_bytes()).map_err(|e| e.to_string());
        *slot = Some(if written.is_ok() {
            next.clone()
        } else {
            current
        });
        written.map(|()| next)
    }

    pub async fn prompt_text(&self) -> Result<String, String> {
        Ok(prompt_text(&self.get().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/companion")
            .join(name)
    }

    fn input(id: &str, kind: &str, text: &str, status: &str, agent: Option<&str>) -> NoteInput {
        NoteInput {
            id: id.into(),
            kind: kind.into(),
            text: text.into(),
            status: status.into(),
            agent_id: agent.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn reproduces_the_node_written_file_byte_for_byte() {
        // Made by `CompanionNotebookStore.note` with the same two inputs.
        let expected = std::fs::read_to_string(fixture("notebook.json")).unwrap();
        let notebook = parse(&serde_json::from_str(&expected).unwrap());
        assert_eq!(notebook.notes.len(), 2);
        assert_eq!(serde_json::to_string_pretty(&notebook).unwrap(), expected);
        let at = "2026-12-16T09:30:00.000Z";
        let rebuilt = apply(
            &apply(
                &Notebook::default(),
                input(
                    "flaky-push-test",
                    "task",
                    "  Fix the flaky push test  ",
                    "active",
                    Some("agent-1"),
                ),
                at,
            ),
            input(
                "auth",
                "topic",
                "Talking about the auth branch — naïve “quotes”",
                "open",
                None,
            ),
            at,
        );
        assert_eq!(serde_json::to_string_pretty(&rebuilt).unwrap(), expected);
    }

    #[tokio::test]
    async fn store_round_trips_and_upserts() {
        let dir = std::env::temp_dir().join(format!("companion-nb-{}", uuid::Uuid::new_v4()));
        let path = dir.join("companion").join("notebook.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(fixture("notebook.json"), &path).unwrap();
        let store = Store::new(&dir);
        assert_eq!(store.get().await.unwrap().notes[0].id, "auth");
        let next = store
            .note(input("auth", "topic", "Auth is merged", "done", None))
            .await
            .unwrap();
        assert_eq!(next.notes.len(), 2);
        assert_eq!(next.notes[0].status, "done");
        let reread = Store::new(&dir).get().await.unwrap();
        assert_eq!(reread, next);
        assert_eq!(
            store.prompt_text().await.unwrap(),
            "- topic (done): Auth is merged\n- task (active): Fix the flaky push test [agent agent-1]"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_notes_are_dropped_and_the_cap_holds() {
        let raw = json!({ "notes": [
            { "id": "a", "kind": "task", "text": "x", "status": "open", "agentId": null, "updatedAt": "t" },
            { "id": "b", "kind": "bogus", "text": "x", "status": "open", "agentId": null, "updatedAt": "t" },
            { "id": "c", "kind": "task", "text": "x", "status": "open", "updatedAt": "t" },
        ]});
        assert_eq!(parse(&raw).notes.len(), 1);
        assert!(parse(&json!([])).notes.is_empty());
        let mut nb = Notebook::default();
        for i in 0..40 {
            nb = apply(
                &nb,
                input(&format!("n{i}"), "topic", &"y".repeat(100), "open", None),
                "t",
            );
        }
        assert_eq!(nb.notes.len(), MAX_NOTES);
        let text = prompt_text(&nb);
        assert!(text.len() <= PROMPT_BYTE_CAP);
        assert!(text.starts_with("- topic (open): y"));
        assert_eq!(
            payload(&Notebook::default())["updatedAt"],
            "1970-01-01T00:00:00.000Z"
        );
    }
}
