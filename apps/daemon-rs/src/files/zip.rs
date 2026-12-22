//! `fs.directory.zip.request` (`handleDirectoryZipRequest` in `workspace-files-session.ts`
//! and `zipDirectory` in `file-explorer/zip.ts`): zips a folder in memory and streams it as
//! FileBegin/FileChunk/FileEnd frames, then answers `fs.directory.zip.response`.

use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use super::{encode_file_frame, io_err, iso, iso_from_ms, resolve_scoped, FilesCtx, FsError};
use crate::auth::Role;

const TYPE: &str = "fs.directory.zip.request";
const FRAME_BYTES: usize = 256 * 1024;

/// `ZIP_IGNORED_DIRECTORIES`.
const IGNORED: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    ".venv",
    "__pycache__",
    ".gradle",
    ".next",
    ".turbo",
    ".expo",
];

pub(crate) struct Limits {
    pub max_files: usize,
    pub max_bytes: u64,
}

pub(crate) const DEFAULT_LIMITS: Limits = Limits {
    max_files: 20_000,
    max_bytes: 256 * 1024 * 1024,
};

pub fn claims(message: &Value) -> bool {
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    message.get("type").and_then(Value::as_str) == Some(TYPE)
        && is_str("requestId")
        && is_str("cwd")
        && is_str("path")
        && message
            .get("includeIgnored")
            .map_or(true, Value::is_boolean)
}

pub(crate) struct Zipped {
    pub file_name: String,
    pub bytes: Vec<u8>,
    pub file_count: usize,
    pub skipped: Vec<String>,
}

fn dos_time(time: SystemTime) -> zip::DateTime {
    let ms = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    // "YYYY-MM-DDTHH:MM:SS.mmmZ" (UTC; Node writes local time).
    let s = iso_from_ms(ms);
    let n = |a: usize, b: usize| s.get(a..b).and_then(|v| v.parse::<u16>().ok()).unwrap_or(0);
    let year = n(0, 4).clamp(1980, 2107);
    zip::DateTime::from_date_and_time(
        year,
        n(5, 7) as u8,
        n(8, 10) as u8,
        n(11, 13) as u8,
        n(14, 16) as u8,
        n(17, 19) as u8,
    )
    .unwrap_or_default()
}

/// `zipDirectory`. Symlinks are listed as skipped; limits stop the walk before any read.
pub(crate) fn zip_directory(
    root: &str,
    relative_path: &str,
    include_ignored: bool,
    limits: &Limits,
    is_protected: &dyn Fn(&Path) -> bool,
) -> Result<Zipped, FsError> {
    let directory = resolve_scoped(root, relative_path)?.resolved;
    let meta = std::fs::metadata(&directory).map_err(|e| io_err(e, "stat", &directory))?;
    if !meta.is_dir() {
        return Err(FsError::msg("Not a folder"));
    }
    let base = directory
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "folder".into());
    if is_protected(&directory) {
        return Err(FsError::msg("Access to this folder is not allowed"));
    }
    let mut files: Vec<(String, std::path::PathBuf, SystemTime)> = Vec::new();
    let mut folders: Vec<String> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    let mut total: u64 = 0;
    // Depth-first in sorted order, like the recursive TS walk.
    fn walk(
        absolute: &Path,
        relative: &str,
        ctx: &mut (
            &mut Vec<(String, std::path::PathBuf, SystemTime)>,
            &mut Vec<String>,
            &mut Vec<String>,
            &mut u64,
        ),
        include_ignored: bool,
        limits: &Limits,
        is_protected: &dyn Fn(&Path) -> bool,
    ) -> Result<(), FsError> {
        let mut entries: Vec<_> = std::fs::read_dir(absolute)
            .map_err(|e| io_err(e, "scandir", absolute))?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by(|a, b| {
            super::locale_compare(
                &a.file_name().to_string_lossy(),
                &b.file_name().to_string_lossy(),
            )
        });
        if entries.is_empty() && !relative.is_empty() {
            ctx.1.push(relative.to_string());
        }
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = entry.path();
            let child_rel = if relative.is_empty() {
                name.clone()
            } else {
                format!("{relative}/{name}")
            };
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                ctx.2.push(child_rel);
                continue;
            }
            if ft.is_dir() {
                if (!include_ignored && IGNORED.contains(&name.as_str())) || is_protected(&child) {
                    ctx.2.push(format!("{child_rel}/"));
                    continue;
                }
                walk(
                    &child,
                    &child_rel,
                    ctx,
                    include_ignored,
                    limits,
                    is_protected,
                )?;
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let meta = std::fs::metadata(&child).map_err(|e| io_err(e, "stat", &child))?;
            *ctx.3 += meta.len();
            if ctx.0.len() + 1 > limits.max_files {
                return Err(FsError::Message(format!(
                    "Folder has more than {} files",
                    thousands(limits.max_files)
                )));
            }
            if *ctx.3 > limits.max_bytes {
                return Err(FsError::Message(format!(
                    "Folder is larger than {} MB",
                    (limits.max_bytes as f64 / 1024.0 / 1024.0).round() as u64
                )));
            }
            ctx.0
                .push((child_rel, child, meta.modified().unwrap_or(UNIX_EPOCH)));
        }
        Ok(())
    }
    walk(
        &directory,
        "",
        &mut (&mut files, &mut folders, &mut skipped, &mut total),
        include_ignored,
        limits,
        is_protected,
    )?;

    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let zerr = |e: zip::result::ZipError| FsError::Message(e.to_string());
    let folder_time = dos_time(meta.modified().unwrap_or(UNIX_EPOCH));
    for folder in &folders {
        let options = zip::write::SimpleFileOptions::default()
            .last_modified_time(folder_time)
            .unix_permissions(0o755);
        writer
            .add_directory(format!("{base}/{folder}/"), options)
            .map_err(zerr)?;
    }
    for (name, path, modified) in &files {
        let data = std::fs::read(path).map_err(|e| io_err(e, "open", path))?;
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(dos_time(*modified))
            .unix_permissions(0o644);
        writer
            .start_file(format!("{base}/{name}"), options)
            .map_err(zerr)?;
        writer
            .write_all(&data)
            .map_err(|e| FsError::Message(e.to_string()))?;
    }
    let bytes = writer.finish().map_err(zerr)?.into_inner();
    Ok(Zipped {
        file_name: format!("{base}.zip"),
        bytes,
        file_count: files.len(),
        skipped,
    })
}

/// `toLocaleString("en")` for an integer.
fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Zips, streams frames through `send`, and returns the JSON reply envelope. Blocking.
pub fn handle(
    message: &Value,
    role: Role,
    ctx: &FilesCtx,
    send: &dyn Fn(Vec<u8>) -> bool,
) -> Value {
    let s = |k: &str| message.get(k).and_then(Value::as_str).unwrap_or_default();
    let (raw_cwd, path, request_id) = (s("cwd"), s("path"), s("requestId"));
    let cwd = raw_cwd.trim();
    let include_ignored = message.get("includeIgnored").and_then(Value::as_bool) == Some(true);
    let run = || -> Result<Zipped, FsError> {
        if cwd.is_empty() {
            return Err(FsError::msg("cwd is required"));
        }
        if request_id.is_empty() || request_id.len() > 0xff {
            return Err(FsError::msg("File transfer requestId is too long"));
        }
        ctx.assert_accessible(cwd, path)?;
        if role == Role::Viewer {
            ctx.assert_inside_workspace(cwd)?;
        }
        let zip = zip_directory(cwd, path, include_ignored, &DEFAULT_LIMITS, &|p| {
            ctx.is_protected(p).unwrap_or(true)
        })?;
        let metadata = json!({
            "mime": "application/zip",
            "size": zip.bytes.len(),
            "encoding": "binary",
            "modifiedAt": iso(SystemTime::now()),
        })
        .to_string();
        if send(encode_file_frame(0x10, request_id, metadata.as_bytes())) {
            let mut open = true;
            for chunk in zip.bytes.chunks(FRAME_BYTES) {
                if !send(encode_file_frame(0x11, request_id, chunk)) {
                    open = false;
                    break;
                }
            }
            if open {
                send(encode_file_frame(0x12, request_id, &[]));
            }
        }
        Ok(zip)
    };
    let payload = match run() {
        Ok(zip) => json!({
            "cwd": raw_cwd, "path": path, "fileName": zip.file_name, "size": zip.bytes.len(),
            "fileCount": zip.file_count, "skipped": zip.skipped, "error": null,
            "requestId": request_id,
        }),
        Err(err) => {
            tracing::warn!(cwd, path, error = err.text(), "Failed to zip folder");
            json!({
                "cwd": raw_cwd, "path": path, "fileName": null, "size": null, "fileCount": null,
                "skipped": [], "error": err.text(), "requestId": request_id,
            })
        }
    };
    json!({ "type": "session", "message": { "type": "fs.directory.zip.response", "payload": payload } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A scratch directory under the system temp dir, removed on drop.
    struct Tmp(std::path::PathBuf);
    impl Tmp {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    mod tempfile {
        pub fn tempdir() -> std::io::Result<super::Tmp> {
            let dir = std::env::temp_dir().join(format!("frogg-zip-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir)?;
            Ok(super::Tmp(crate::realpath::canonicalize(dir)?))
        }
    }

    #[test]
    fn zips_a_folder_skipping_ignored_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("proj");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "hello hello hello").unwrap();
        std::fs::write(dir.join("node_modules/x/b.js"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("src/a.txt"), dir.join("link")).unwrap();

        let home = tempfile::tempdir().unwrap();
        let ctx = FilesCtx::for_test(home.path());
        let frames = std::cell::RefCell::new(Vec::new());
        let reply = handle(
            &json!({ "type": TYPE, "cwd": root.to_str().unwrap(), "path": "proj", "requestId": "z1" }),
            Role::Owner,
            &ctx,
            &|f| {
                frames.borrow_mut().push(f);
                true
            },
        );
        let p = &reply["message"]["payload"];
        assert_eq!(p["error"], Value::Null, "{reply}");
        assert_eq!(p["fileName"], "proj.zip");
        assert_eq!(p["fileCount"], 1);
        let skipped: Vec<&str> = p["skipped"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(skipped.contains(&"node_modules/"));
        #[cfg(unix)]
        assert!(skipped.contains(&"link"));
        let frames = frames.into_inner();
        assert_eq!(frames.first().unwrap()[0], 0x10);
        assert_eq!(frames.last().unwrap()[0], 0x12);
        let body: Vec<u8> = frames[1..frames.len() - 1]
            .iter()
            .flat_map(|f| f[2 + 2..].to_vec())
            .collect();
        assert_eq!(body.len() as u64, p["size"].as_u64().unwrap());
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
        let mut text = String::new();
        archive
            .by_name("proj/src/a.txt")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "hello hello hello");
        assert!(archive.by_name("proj/empty/").is_ok());
    }

    #[test]
    fn rejects_a_file_and_too_many_files() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("f"), "x").unwrap();
        std::fs::write(tmp.path().join("g"), "x").unwrap();
        let root = tmp.path().to_str().unwrap();
        let err = zip_directory(root, "f", false, &DEFAULT_LIMITS, &|_| false)
            .err()
            .unwrap();
        assert_eq!(err.text(), "Not a folder");
        let tight = Limits {
            max_files: 1,
            max_bytes: 1 << 20,
        };
        let err = zip_directory(root, ".", false, &tight, &|_| false)
            .err()
            .unwrap();
        assert_eq!(err.text(), "Folder has more than 1 files");
        assert_eq!(thousands(20000), "20,000");
    }
}
