//! `file.upload` (`file-upload/index.ts` `FileUploadStore`): a client announces a file with
//! `file.upload.request`, then sends it as file-transfer frames (FileBegin, FileChunk..., FileEnd)
//! under the same request id. The bytes land in `$FROGG_HOME/uploads/<id>/<name>` and the
//! `file.upload.response` names the stored file. One store per connection, as in Node.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

/// `FILE_UPLOAD_MAX_BYTES`.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const STALE: Duration = Duration::from_secs(10 * 60);

pub const FILE_BEGIN: u8 = 0x10;
pub const FILE_CHUNK: u8 = 0x11;
pub const FILE_END: u8 = 0x12;

struct Pending {
    id: String,
    attempt: u32,
    file_name: String,
    mime_type: String,
    size: u64,
    path: PathBuf,
    received: u64,
    file: Option<tokio::fs::File>,
    touched: Instant,
}

pub struct Uploads {
    root: PathBuf,
    pending: HashMap<String, Pending>,
}

/// A request this store answers: the zod `FileUploadRequestSchema`.
pub fn claims(message: &Value) -> bool {
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    message.get("type").and_then(Value::as_str) == Some("file.upload.request")
        && message
            .get("fileName")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        && message
            .get("mimeType")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        && message.get("size").is_some_and(Value::is_u64)
        && is_str("modifiedAt")
        && is_str("requestId")
}

fn response(request_id: &str, file: Value, error: Option<String>) -> Value {
    json!({ "type": "session", "message": { "type": "file.upload.response", "payload": {
        "requestId": request_id, "file": file, "error": error,
    } } })
}

/// `sanitizeUploadId`.
fn sanitize_id(value: &str) -> String {
    let out: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "file".into()
    } else {
        out
    }
}

/// `sanitizeFileName`: the base name, unsafe characters replaced.
fn sanitize_file_name(value: &str) -> String {
    let base = value.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ' ' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        "upload".into()
    } else {
        name.into()
    }
}

fn format_gib(bytes: u64) -> String {
    let gib = (bytes as f64 / 1024f64.powi(3) * 10.0).round() / 10.0;
    format!("{gib} GB")
}

/// A decoded inbound file-transfer frame: `[opcode][idLen][id][body]`.
pub fn decode(bytes: &[u8]) -> Option<(u8, String, &[u8])> {
    let opcode = *bytes.first()?;
    if !(FILE_BEGIN..=FILE_END).contains(&opcode) {
        return None;
    }
    let len = usize::from(*bytes.get(1)?);
    let id = std::str::from_utf8(bytes.get(2..2 + len)?)
        .ok()?
        .to_string();
    let mut body = bytes.get(2 + len..)?;
    if opcode == FILE_BEGIN {
        let meta_len = usize::from(u16::from_be_bytes([*body.first()?, *body.get(1)?]));
        body = body.get(2 + meta_len..)?;
    }
    Some((opcode, id, body))
}

impl Uploads {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join("uploads"),
            pending: HashMap::new(),
        }
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    async fn discard(&self, upload: Pending) {
        drop(upload.file);
        let _ = tokio::fs::remove_dir_all(self.dir(&upload.id)).await;
    }

    async fn expire_stale(&mut self) {
        let stale: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, p)| p.touched.elapsed() > STALE)
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            if let Some(upload) = self.pending.remove(&key) {
                self.discard(upload).await;
            }
        }
    }

    /// `beginUpload`: the rejection to send back, if refused.
    pub async fn begin(&mut self, message: &Value) -> Option<Value> {
        self.expire_stale().await;
        let request_id = message["requestId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let size = message["size"].as_u64().unwrap_or_default();
        if size > MAX_BYTES {
            return Some(response(
                &request_id,
                Value::Null,
                Some(format!(
                    "File is too large to upload: the limit is {}.",
                    format_gib(MAX_BYTES)
                )),
            ));
        }
        let attempt = match self.pending.remove(&request_id) {
            Some(existing) => {
                let attempt = existing.attempt + 1;
                self.discard(existing).await;
                attempt
            }
            None => 1,
        };
        let base = format!("upload_{}", sanitize_id(&request_id));
        let id = if attempt == 1 {
            base
        } else {
            format!("{base}_{attempt}")
        };
        let file_name = sanitize_file_name(message["fileName"].as_str().unwrap_or_default());
        let path = self.dir(&id).join(&file_name);
        self.pending.insert(
            request_id,
            Pending {
                id,
                attempt,
                file_name,
                mime_type: message["mimeType"].as_str().unwrap_or_default().into(),
                size,
                path,
                received: 0,
                file: None,
                touched: Instant::now(),
            },
        );
        None
    }

    /// Whether a frame belongs to an upload this store is receiving.
    pub fn owns(&self, request_id: &str) -> bool {
        self.pending.contains_key(request_id)
    }

    /// `receiveFrame`: the response once the upload ends or fails.
    pub async fn frame(&mut self, opcode: u8, request_id: &str, body: &[u8]) -> Option<Value> {
        let mut upload = self.pending.remove(request_id)?;
        upload.touched = Instant::now();
        let step: Result<bool, String> = async {
            match opcode {
                FILE_BEGIN => {
                    tokio::fs::create_dir_all(self.dir(&upload.id))
                        .await
                        .map_err(|e| e.to_string())?;
                    upload.file = Some(
                        tokio::fs::File::create(&upload.path)
                            .await
                            .map_err(|e| e.to_string())?,
                    );
                    Ok(false)
                }
                FILE_CHUNK => {
                    let Some(file) = upload.file.as_mut() else {
                        return Err("Upload chunks arrived before file begin.".into());
                    };
                    let next = upload.received + body.len() as u64;
                    if next > upload.size {
                        return Err(format!(
                            "Upload exceeded declared size: expected {}, received {next}.",
                            upload.size
                        ));
                    }
                    file.write_all(body).await.map_err(|e| e.to_string())?;
                    upload.received = next;
                    Ok(false)
                }
                _ => Ok(true),
            }
        }
        .await;
        match step {
            Ok(false) => {
                self.pending.insert(request_id.to_string(), upload);
                None
            }
            Ok(true) => {
                // A failed write shows only on the next call: for the last chunk, that is this.
                if let Some(mut file) = upload.file.take() {
                    if let Err(error) = file.flush().await {
                        drop(file);
                        self.discard(upload).await;
                        return Some(response(request_id, Value::Null, Some(error.to_string())));
                    }
                }
                if upload.received != upload.size {
                    let error = format!(
                        "Upload size mismatch: expected {}, received {}.",
                        upload.size, upload.received
                    );
                    self.discard(upload).await;
                    return Some(response(request_id, Value::Null, Some(error)));
                }
                let file = json!({
                    "type": "uploaded_file",
                    "id": upload.id,
                    "fileName": upload.file_name,
                    "mimeType": upload.mime_type,
                    "size": upload.size,
                    "path": upload.path.to_string_lossy(),
                });
                Some(response(request_id, file, None))
            }
            Err(error) => {
                self.discard(upload).await;
                Some(response(request_id, Value::Null, Some(error)))
            }
        }
    }
}

impl Drop for Uploads {
    /// A connection that ends mid-upload leaves no partial files behind.
    fn drop(&mut self) {
        for upload in self.pending.values() {
            let _ = std::fs::remove_dir_all(self.dir(&upload.id));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(opcode: u8, id: &str, body: &[u8]) -> Vec<u8> {
        if opcode == FILE_BEGIN {
            super::super::encode_file_frame(opcode, id, br#"{"mime":"text/plain"}"#)
        } else {
            super::super::encode_file_frame(opcode, id, body)
        }
    }

    fn home() -> PathBuf {
        let h = std::env::temp_dir().join(format!("frogg-upload-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    async fn send(store: &mut Uploads, bytes: Vec<u8>) -> Option<Value> {
        let (op, id, body) = decode(&bytes).unwrap();
        assert!(store.owns(&id));
        store.frame(op, &id, body).await
    }

    fn req(id: &str, name: &str, size: u64) -> Value {
        json!({ "type": "file.upload.request", "fileName": name, "mimeType": "text/plain",
            "size": size, "modifiedAt": "2026-01-01T00:00:00.000Z", "requestId": id })
    }

    /// `/dev/full` takes no byte: every write to it fails as on a full disk.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_failed_last_write_fails_the_upload() {
        let home = home();
        let mut store = Uploads::new(&home);
        store.begin(&req("r1", "a.txt", 5)).await;
        send(&mut store, frame(FILE_BEGIN, "r1", b"")).await;
        let full = std::fs::File::options().write(true).open("/dev/full");
        store.pending.get_mut("r1").unwrap().file = Some(tokio::fs::File::from_std(full.unwrap()));
        assert!(send(&mut store, frame(FILE_CHUNK, "r1", b"hello"))
            .await
            .is_none());
        let reply = send(&mut store, frame(FILE_END, "r1", b"")).await.unwrap();
        let payload = &reply["message"]["payload"];
        assert_eq!(payload["file"], Value::Null, "{payload}");
        assert!(payload["error"].is_string());
        assert_eq!(std::fs::read_dir(home.join("uploads")).unwrap().count(), 0);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn stores_the_file_and_names_it() {
        let home = home();
        let mut store = Uploads::new(&home);
        let message = req("r/1", "../a b?.txt", 5);
        assert!(claims(&message));
        assert!(store.begin(&message).await.is_none());
        assert!(send(&mut store, frame(FILE_BEGIN, "r/1", b""))
            .await
            .is_none());
        assert!(send(&mut store, frame(FILE_CHUNK, "r/1", b"hel"))
            .await
            .is_none());
        assert!(send(&mut store, frame(FILE_CHUNK, "r/1", b"lo"))
            .await
            .is_none());
        let reply = send(&mut store, frame(FILE_END, "r/1", b"")).await.unwrap();
        let p = &reply["message"]["payload"];
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["file"]["id"], "upload_r_1");
        assert_eq!(p["file"]["fileName"], "a b_.txt");
        assert_eq!(p["file"]["size"], 5);
        let path = p["file"]["path"].as_str().unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "hello");
        assert!(!store.owns("r/1"));
    }

    #[tokio::test]
    async fn refuses_oversize_overflow_mismatch_and_early_chunks() {
        let home = home();
        let mut store = Uploads::new(&home);
        let big = store.begin(&req("big", "x", MAX_BYTES + 1)).await.unwrap();
        assert_eq!(
            big["message"]["payload"]["error"],
            "File is too large to upload: the limit is 4 GB."
        );

        store.begin(&req("early", "x", 1)).await;
        let early = send(&mut store, frame(FILE_CHUNK, "early", b"x"))
            .await
            .unwrap();
        assert_eq!(
            early["message"]["payload"]["error"],
            "Upload chunks arrived before file begin."
        );

        store.begin(&req("over", "x", 1)).await;
        send(&mut store, frame(FILE_BEGIN, "over", b"")).await;
        let over = send(&mut store, frame(FILE_CHUNK, "over", b"xy"))
            .await
            .unwrap();
        assert_eq!(
            over["message"]["payload"]["error"],
            "Upload exceeded declared size: expected 1, received 2."
        );
        assert!(!home.join("uploads/upload_over").exists());

        store.begin(&req("short", "x", 3)).await;
        send(&mut store, frame(FILE_BEGIN, "short", b"")).await;
        send(&mut store, frame(FILE_CHUNK, "short", b"x")).await;
        let short = send(&mut store, frame(FILE_END, "short", b""))
            .await
            .unwrap();
        assert_eq!(
            short["message"]["payload"]["error"],
            "Upload size mismatch: expected 3, received 1."
        );
    }

    #[tokio::test]
    async fn a_retry_gets_a_new_id_and_drop_cleans_up() {
        let home = home();
        let mut store = Uploads::new(&home);
        store.begin(&req("r", "f", 1)).await;
        send(&mut store, frame(FILE_BEGIN, "r", b"")).await;
        assert!(home.join("uploads/upload_r").exists());
        store.begin(&req("r", "f", 1)).await;
        assert!(!home.join("uploads/upload_r").exists());
        send(&mut store, frame(FILE_BEGIN, "r", b"")).await;
        assert!(home.join("uploads/upload_r_2").exists());
        drop(store);
        assert!(!home.join("uploads/upload_r_2").exists());
    }
}
