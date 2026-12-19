//! Native `file_download_token_request` and `GET /api/files/download`, opt-in
//! via `FROGG_RS_NATIVE_STORE`. Port of `file-download/token-store.ts`,
//! `getDownloadableFileInfo` and `handleFileDownload` in `bootstrap.ts`.
//!
//! Tokens are in-memory and single-use, as in Node. Rust owns both the issue
//! and the redeem side when the flag is on, so Node's token store is never
//! consulted and nothing needs to cross to Node.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::auth::Role;
use crate::files::{self, FilesCtx};

/// `downloadTokenTtlMs` default in `bootstrap.ts`.
pub const TOKEN_TTL: Duration = Duration::from_millis(60_000);

/// The token lifetime: [`TOKEN_TTL`], or `FROGG_RS_DOWNLOAD_TOKEN_TTL_MS` (the test harness
/// mirrors Node's `downloadTokenTtlMs` option through it).
fn token_ttl() -> Duration {
    std::env::var("FROGG_RS_DOWNLOAD_TOKEN_TTL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(TOKEN_TTL, Duration::from_millis)
}
const FILE_TYPE_SAMPLE_BYTES: usize = 8192;
const CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct TokenEntry {
    pub token: String,
    pub path: String,
    pub absolute_path: PathBuf,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
    expires_at: Instant,
}

#[derive(Default)]
pub struct TokenStore {
    tokens: Mutex<HashMap<String, TokenEntry>>,
}

impl TokenStore {
    pub fn issue(&self, info: FileInfo, ttl: Duration, now: Instant) -> TokenEntry {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        tokens.retain(|_, e| e.expires_at > now);
        let entry = TokenEntry {
            token: uuid::Uuid::new_v4().to_string(),
            path: info.path,
            absolute_path: info.absolute_path,
            file_name: info.file_name,
            mime_type: info.mime_type,
            size: info.size,
            expires_at: now + ttl,
        };
        tokens.insert(entry.token.clone(), entry.clone());
        entry
    }

    /// Single use: a token is gone after one redeem, expired or not.
    pub fn consume(&self, token: &str, now: Instant) -> Option<TokenEntry> {
        let entry = self
            .tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(token)?;
        (entry.expires_at > now).then_some(entry)
    }
}

pub fn store() -> &'static TokenStore {
    static STORE: std::sync::OnceLock<TokenStore> = std::sync::OnceLock::new();
    STORE.get_or_init(TokenStore::default)
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileInfo {
    pub path: String,
    pub absolute_path: PathBuf,
    pub file_name: String,
    pub mime_type: String,
    pub size: u64,
}

/// `getDownloadableFileInfo`.
pub fn downloadable_file_info(root: &str, relative_path: &str) -> Result<FileInfo, String> {
    let scoped = files::resolve_scoped(root, relative_path).map_err(|e| e.text())?;
    let mut file = files::open_for_read(&scoped.resolved).map_err(|e| e.text())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Requested path is not a file".into());
    }
    let ext = files::extname(&scoped.resolved).to_lowercase();
    let mime_type = match files::image_mime(&ext) {
        Some(mime) => mime.to_string(),
        None => {
            let mut sample = vec![0u8; FILE_TYPE_SAMPLE_BYTES];
            let mut read = 0;
            while read < sample.len() {
                match file.read(&mut sample[read..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => read += n,
                }
            }
            sample.truncate(read);
            if files::is_likely_binary(&sample) {
                "application/octet-stream".into()
            } else {
                files::text_mime(&ext).to_string()
            }
        }
    };
    Ok(FileInfo {
        path: files::normalize_relative(root, &scoped.requested),
        absolute_path: scoped.resolved,
        file_name: scoped
            .requested
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        mime_type,
        size: meta.len(),
    })
}

pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some("file_download_token_request")
        && message.get("requestId").is_some_and(Value::is_string)
        && message.get("cwd").is_some_and(Value::is_string)
        && message.get("path").is_some_and(Value::is_string)
}

/// `handleFileDownloadTokenRequest`. Returns the full `session` envelope.
pub fn handle(message: &Value, role: Role, ctx: &FilesCtx) -> Value {
    let field = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or_default();
    let (request_id, raw_cwd, requested) = (field("requestId"), field("cwd"), field("path"));
    let fail = |cwd: &str, error: String| {
        json!({ "cwd": cwd, "path": requested, "token": null, "fileName": null,
            "mimeType": null, "size": null, "error": error, "requestId": request_id })
    };
    let cwd = raw_cwd.trim();
    let payload = if cwd.is_empty() {
        fail(raw_cwd, "cwd is required".into())
    } else {
        let checked = ctx
            .assert_accessible(cwd, requested)
            .and_then(|()| {
                if role == Role::Viewer {
                    ctx.assert_inside_workspace(cwd)
                } else {
                    Ok(())
                }
            })
            .map_err(|e| e.text())
            .and_then(|()| downloadable_file_info(cwd, requested));
        match checked {
            Ok(info) => {
                let entry = store().issue(info, token_ttl(), Instant::now());
                json!({ "cwd": cwd, "path": entry.path, "token": entry.token,
                    "fileName": entry.file_name, "mimeType": entry.mime_type, "size": entry.size,
                    "error": null, "requestId": request_id })
            }
            Err(error) => fail(cwd, error),
        }
    };
    json!({ "type": "session", "message": { "type": "file_download_token_response", "payload": payload } })
}

/// What `GET /api/files/download` answers.
pub enum Download {
    /// Status and `{ error }` body, as Express's `res.status(..).json(..)`.
    Error(u16, &'static str),
    File {
        file: std::fs::File,
        mime_type: String,
        file_name: String,
        size: u64,
    },
}

/// `handleFileDownload` up to the point of streaming.
pub fn redeem(token: Option<&str>, ctx: &FilesCtx) -> Download {
    let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else {
        return Download::Error(400, "Missing download token");
    };
    let Some(entry) = store().consume(token, Instant::now()) else {
        return Download::Error(403, "Invalid or expired token");
    };
    // Re-checked at serve time: the path may now be a symlink into the daemon home.
    if ctx.is_protected(&entry.absolute_path).unwrap_or(true) {
        return Download::Error(403, "Access to the daemon home is not allowed");
    }
    let Ok(file) = files::open_for_read(&entry.absolute_path) else {
        return Download::Error(404, "File not found");
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() => Download::File {
            file,
            mime_type: entry.mime_type,
            file_name: entry.file_name.replace(['"', '\r', '\n'], "_"),
            size: meta.len(),
        },
        _ => Download::Error(404, "File not found"),
    }
}

/// Reads `file` on the blocking pool into a channel of body chunks.
pub fn stream_body(
    mut file: std::fs::File,
) -> tokio::sync::mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = tokio::sync::mpsc::channel(4);
    tokio::task::spawn_blocking(move || loop {
        let mut buf = vec![0u8; CHUNK];
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                buf.truncate(n);
                if tx.blocking_send(Ok(buf)).is_err() {
                    break;
                }
            }
            Err(e) => {
                let _ = tx.blocking_send(Err(e));
                break;
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(path: &str) -> FileInfo {
        FileInfo {
            path: path.into(),
            absolute_path: PathBuf::from("/x").join(path),
            file_name: path.into(),
            mime_type: "text/plain".into(),
            size: 1,
        }
    }

    #[test]
    fn tokens_are_single_use_and_expire() {
        let store = TokenStore::default();
        let now = Instant::now();
        let a = store.issue(info("a"), TOKEN_TTL, now);
        assert_eq!(store.consume(&a.token, now).unwrap().path, "a");
        assert!(store.consume(&a.token, now).is_none(), "single use");
        let b = store.issue(info("b"), Duration::from_millis(10), now);
        assert!(
            store
                .consume(&b.token, now + Duration::from_millis(10))
                .is_none(),
            "expired"
        );
        assert!(store.consume("nope", now).is_none());
    }

    #[test]
    fn issue_then_redeem_streams_the_file() {
        let dir = std::env::temp_dir().join(format!("frogg-dl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a\"b.md"), "# hi").unwrap();
        std::fs::write(dir.join("img.png"), [0u8, 1, 2]).unwrap();
        let ctx = FilesCtx::for_test(&dir.join("home"));
        let cwd = dir.to_string_lossy().into_owned();

        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r","cwd":cwd,"path":"sub/a\"b.md"}),
            Role::Developer,
            &ctx,
        );
        let p = &reply["message"]["payload"];
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["path"], "sub/a\"b.md");
        assert_eq!(p["fileName"], "a\"b.md");
        assert_eq!(p["mimeType"], "text/plain");
        assert_eq!(p["size"], 4);
        let token = p["token"].as_str().unwrap().to_string();
        match redeem(Some(&token), &ctx) {
            Download::File {
                file_name,
                size,
                mime_type,
                ..
            } => {
                assert_eq!(file_name, "a_b.md");
                assert_eq!(size, 4);
                assert_eq!(mime_type, "text/plain");
            }
            Download::Error(code, e) => panic!("{code} {e}"),
        }
        assert!(matches!(
            redeem(Some(&token), &ctx),
            Download::Error(403, "Invalid or expired token")
        ));
        assert!(matches!(redeem(None, &ctx), Download::Error(400, _)));

        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r","cwd":cwd,"path":"img.png"}),
            Role::Developer,
            &ctx,
        );
        assert_eq!(reply["message"]["payload"]["mimeType"], "image/png");

        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r","cwd":cwd,"path":"missing"}),
            Role::Developer,
            &ctx,
        );
        assert!(reply["message"]["payload"]["error"]
            .as_str()
            .unwrap()
            .contains("ENOENT"));
        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r","cwd":"  ","path":"x"}),
            Role::Developer,
            &ctx,
        );
        assert_eq!(reply["message"]["payload"]["error"], "cwd is required");
        // Viewers stay inside registered workspaces (none here).
        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r","cwd":cwd,"path":"img.png"}),
            Role::Viewer,
            &ctx,
        );
        assert_eq!(
            reply["message"]["payload"]["error"],
            files::VIEWER_OUTSIDE_WORKSPACE
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_daemon_home_is_refused() {
        let home = std::env::temp_dir().join(format!("frogg-dl-home-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("config.json"), "{}").unwrap();
        let ctx = FilesCtx::for_test(&home);
        let reply = handle(
            &json!({"type":"file_download_token_request","requestId":"r",
                "cwd": home.to_string_lossy(),"path":"config.json"}),
            Role::Owner,
            &ctx,
        );
        assert_eq!(
            reply["message"]["payload"]["error"],
            "Access to the daemon home is not allowed"
        );
        std::fs::remove_dir_all(&home).unwrap();
    }
}
