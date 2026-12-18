//! File explorer edits: `fs.entry.create/rename/duplicate/delete` and `fs.file.write`
//! (`workspace-files-session.ts` + `createExplorerEntry`, `renameExplorerEntry`,
//! `duplicateExplorerEntry`, `deleteExplorerEntry`, `writeExplorerFile` in
//! `file-explorer/service.ts`). Replies carry the same payloads and error wording as Node.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use super::{
    expand_user_path, io_err, is_likely_binary, iso, normalize_relative, open_for_read,
    resolve_scoped, revision, FilesCtx, FsError,
};
use crate::auth::Role;

/// `MAX_EDITABLE_FILE_BYTES`.
const MAX_EDITABLE_FILE_BYTES: u64 = 1024 * 1024;
const MISSING_ENTRY: &str = "File or folder no longer exists";

const TYPES: &[&str] = &[
    "fs.entry.create.request",
    "fs.entry.rename.request",
    "fs.entry.duplicate.request",
    "fs.entry.delete.request",
    "fs.file.write.request",
];

/// Well-formed edit requests (the zod schemas); anything else is left alone.
pub fn claims(message: &Value) -> bool {
    let Some(kind) = message.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !TYPES.contains(&kind) {
        return false;
    }
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    let base = is_str("requestId") && is_str("cwd");
    base && match kind {
        "fs.entry.create.request" => {
            is_str("parentPath")
                && is_str("name")
                && matches!(
                    message.get("kind").and_then(Value::as_str),
                    Some("file" | "directory")
                )
        }
        "fs.entry.rename.request" => is_str("path") && is_str("name"),
        "fs.file.write.request" => {
            is_str("path")
                && is_str("content")
                && is_str("expectedModifiedAt")
                && message
                    .get("expectedRevision")
                    .map_or(true, Value::is_string)
        }
        _ => is_str("path"),
    }
}

type Mutation = Result<String, String>;

fn s<'a>(message: &'a Value, key: &str) -> &'a str {
    message.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Answers a claimed request with the full `session` envelope. Blocking: run it off the runtime.
pub fn handle(message: &Value, role: Role, ctx: &FilesCtx) -> Value {
    let kind = s(message, "type");
    let cwd = s(message, "cwd");
    let request_id = s(message, "requestId");
    let access = |paths: &[&str]| -> Option<String> {
        let check = || -> Result<(), FsError> {
            for p in paths {
                ctx.assert_accessible(cwd, p)?;
            }
            if role == Role::Viewer {
                ctx.assert_inside_workspace(cwd)?;
            }
            Ok(())
        };
        check().err().map(|e| e.text())
    };
    let mutation_payload = |extra: Value, result: &Mutation, key: Option<&str>| {
        let mut payload = extra;
        if let Some(key) = key {
            payload[key] = result.as_ref().ok().map_or(Value::Null, |p| json!(p));
        }
        payload["success"] = json!(result.is_ok());
        payload["error"] = result.as_ref().err().map_or(Value::Null, |e| json!(e));
        payload["requestId"] = json!(request_id);
        payload
    };
    let (reply_type, payload) = match kind {
        "fs.entry.create.request" => {
            let (parent, name) = (s(message, "parentPath"), s(message, "name"));
            let joined = format!("{parent}/{name}");
            let result = match access(&[parent, &joined]) {
                Some(denied) => Err(denied),
                None => create_entry(cwd, parent, name, s(message, "kind")),
            };
            (
                "fs.entry.create.response",
                mutation_payload(
                    json!({ "cwd": cwd, "parentPath": parent }),
                    &result,
                    Some("path"),
                ),
            )
        }
        "fs.entry.rename.request" => {
            let path = s(message, "path");
            let result = match access(&[path]) {
                Some(denied) => Err(denied),
                None => rename_entry(cwd, path, s(message, "name")),
            };
            (
                "fs.entry.rename.response",
                mutation_payload(
                    json!({ "cwd": cwd, "path": path }),
                    &result,
                    Some("renamedPath"),
                ),
            )
        }
        "fs.entry.duplicate.request" => {
            let path = s(message, "path");
            let result = match access(&[path]) {
                Some(denied) => Err(denied),
                None => duplicate_entry(cwd, path),
            };
            (
                "fs.entry.duplicate.response",
                mutation_payload(
                    json!({ "cwd": cwd, "path": path }),
                    &result,
                    Some("duplicatedPath"),
                ),
            )
        }
        "fs.entry.delete.request" => {
            let path = s(message, "path");
            let result = match access(&[path]) {
                Some(denied) => Err(denied),
                None => delete_entry(cwd, path),
            };
            (
                "fs.entry.delete.response",
                mutation_payload(json!({ "cwd": cwd, "path": path }), &result, None),
            )
        }
        _ => {
            let path = s(message, "path");
            let result = match access(&[path]) {
                Some(denied) => json!({ "status": "error", "error": denied }),
                None => write_file(
                    cwd,
                    path,
                    s(message, "content"),
                    s(message, "expectedModifiedAt"),
                    message.get("expectedRevision").and_then(Value::as_str),
                ),
            };
            (
                "fs.file.write.response",
                json!({ "result": result, "requestId": request_id }),
            )
        }
    };
    json!({ "type": "session", "message": { "type": reply_type, "payload": payload } })
}

fn valid_name(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Invalid name".into());
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        return Err("Name cannot contain path separators".into());
    }
    Ok(trimmed)
}

fn real_root(root: &str) -> Result<PathBuf, FsError> {
    let workspace = expand_user_path(root);
    std::fs::canonicalize(&workspace).map_err(|e| io_err(e, "realpath", &workspace))
}

fn missing(error: &std::io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound) || error.raw_os_error() == Some(libc::ENOTDIR)
}

fn os_text(error: std::io::Error, syscall: &str, path: &Path) -> String {
    io_err(error, syscall, path).text()
}

/// `createExplorerEntry`.
pub(crate) fn create_entry(root: &str, parent_path: &str, name: &str, kind: &str) -> Mutation {
    let name = valid_name(name)?;
    let parent = resolve_scoped(root, parent_path).map_err(|e| e.text())?;
    let meta =
        std::fs::metadata(&parent.resolved).map_err(|e| os_text(e, "stat", &parent.resolved))?;
    if !meta.is_dir() {
        return Err("Parent path is not a directory".into());
    }
    let target = parent.resolved.join(name);
    let created = if kind == "directory" {
        std::fs::create_dir(&target)
    } else {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o644);
        }
        options.open(&target).map(drop)
    };
    match created {
        Ok(()) => Ok(normalize_relative(root, &parent.requested.join(name))),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(format!("\"{name}\" already exists")),
        Err(e) => Err(os_text(
            e,
            if kind == "directory" { "mkdir" } else { "open" },
            &target,
        )),
    }
}

/// `duplicateExplorerEntry`: `name copy.ext`, then `name copy 2.ext`, ...
pub(crate) fn duplicate_entry(root: &str, relative_path: &str) -> Mutation {
    let source = resolve_scoped(root, relative_path).map_err(|e| e.text())?;
    if source.resolved == real_root(root).map_err(|e| e.text())? {
        return Err("Cannot duplicate the workspace root".into());
    }
    let meta = match std::fs::symlink_metadata(&source.requested) {
        Ok(meta) => meta,
        Err(e) if missing(&e) => return Err(MISSING_ENTRY.into()),
        Err(e) => return Err(os_text(e, "lstat", &source.requested)),
    };
    let file_name = source
        .requested
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = if meta.is_dir() {
        String::new()
    } else {
        super::extname(Path::new(&file_name))
    };
    let base = &file_name[..file_name.len() - extension.len()];
    let dir = source.requested.parent().unwrap_or(Path::new("/"));
    let mut copy = 1;
    let target = loop {
        let suffix = if copy == 1 {
            " copy".to_string()
        } else {
            format!(" copy {copy}")
        };
        let candidate = dir.join(format!("{base}{suffix}{extension}"));
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => copy += 1,
            Err(e) if missing(&e) => break candidate,
            Err(e) => return Err(os_text(e, "lstat", &candidate)),
        }
    };
    copy_entry(&source.requested, &target).map_err(|e| {
        if missing(&e) {
            MISSING_ENTRY.to_string()
        } else {
            os_text(e, "cp", &target)
        }
    })?;
    Ok(normalize_relative(root, &target))
}

/// `fs.cp(src, dst, { recursive, errorOnExist, preserveTimestamps })`; symlinks are copied as links.
fn copy_entry(source: &Path, target: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(std::fs::read_link(source)?, target)?;
        #[cfg(not(unix))]
        std::fs::copy(source, target).map(drop)?;
    } else if meta.is_dir() {
        std::fs::create_dir(target)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_entry(&entry.path(), &target.join(entry.file_name()))?;
        }
        std::fs::set_permissions(target, meta.permissions())?;
    } else {
        if target.exists() {
            return Err(std::io::Error::from(ErrorKind::AlreadyExists));
        }
        std::fs::copy(source, target)?;
    }
    if !meta.file_type().is_symlink() {
        let times = std::fs::FileTimes::new();
        let times = match (meta.accessed(), meta.modified()) {
            (Ok(a), Ok(m)) => times.set_accessed(a).set_modified(m),
            (_, Ok(m)) => times.set_modified(m),
            _ => times,
        };
        if let Ok(file) = std::fs::File::open(target) {
            let _ = file.set_times(times);
        }
    }
    Ok(())
}

/// `renameExplorerEntry`: tracked files move with `git mv`.
pub(crate) fn rename_entry(root: &str, relative_path: &str, name: &str) -> Mutation {
    let name = valid_name(name)?;
    let source = resolve_scoped(root, relative_path).map_err(|e| e.text())?;
    let real = real_root(root).map_err(|e| e.text())?;
    if source.resolved == real {
        return Err("Cannot rename the workspace root".into());
    }
    let dir = source.requested.parent().unwrap_or(Path::new("/"));
    let target = dir.join(name);
    let source_meta = match std::fs::symlink_metadata(&source.requested) {
        Ok(m) => m,
        Err(e) if missing(&e) => return Err(MISSING_ENTRY.into()),
        Err(e) => return Err(os_text(e, "lstat", &source.requested)),
    };
    match std::fs::symlink_metadata(&target) {
        Ok(target_meta) => {
            if !case_only_rename(&source.requested, &target, &source_meta, &target_meta) {
                return Err(format!("\"{name}\" already exists"));
            }
        }
        Err(e) if missing(&e) => {}
        Err(e) => return Err(os_text(e, "lstat", &target)),
    }
    let source_rel = normalize_relative(root, &source.requested);
    let renamed = normalize_relative(root, &target);
    if source_rel == renamed {
        return Ok(renamed);
    }
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&real)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
    };
    let tracked = git(&["rev-parse", "--is-inside-work-tree"])
        .ok()
        .filter(|o| o.status.success())
        .and_then(|_| git(&["ls-files", "-z", "--", &source_rel]).ok())
        .is_some_and(|o| o.status.success() && !o.stdout.is_empty());
    if tracked {
        let out = git(&["mv", "--", &source_rel, &renamed]).map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    } else if let Err(e) = std::fs::rename(&source.requested, &target) {
        return Err(match e.kind() {
            ErrorKind::AlreadyExists => format!("\"{name}\" already exists"),
            _ if missing(&e) => MISSING_ENTRY.into(),
            _ => os_text(e, "rename", &source.requested),
        });
    }
    Ok(renamed)
}

#[cfg(unix)]
fn case_only_rename(
    source: &Path,
    target: &Path,
    a: &std::fs::Metadata,
    b: &std::fs::Metadata,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && source.to_string_lossy().to_lowercase() == target.to_string_lossy().to_lowercase()
}

#[cfg(not(unix))]
fn case_only_rename(
    source: &Path,
    target: &Path,
    a: &std::fs::Metadata,
    b: &std::fs::Metadata,
) -> bool {
    !a.file_type().is_symlink()
        && !b.file_type().is_symlink()
        && std::fs::canonicalize(source).ok() == std::fs::canonicalize(target).ok()
        && source.to_string_lossy().to_lowercase() == target.to_string_lossy().to_lowercase()
}

/// `deleteExplorerEntry`: removes the link, never a symlink's target.
pub(crate) fn delete_entry(root: &str, relative_path: &str) -> Mutation {
    let scoped = resolve_scoped(root, relative_path).map_err(|e| e.text())?;
    if scoped.resolved == real_root(root).map_err(|e| e.text())? {
        return Err("Cannot delete the workspace root".into());
    }
    let meta = match std::fs::symlink_metadata(&scoped.requested) {
        Ok(m) => m,
        Err(e) if missing(&e) => return Err(MISSING_ENTRY.into()),
        Err(e) => return Err(os_text(e, "lstat", &scoped.requested)),
    };
    let removed = if meta.is_dir() {
        std::fs::remove_dir_all(&scoped.requested)
    } else {
        std::fs::remove_file(&scoped.requested)
    };
    match removed {
        Ok(()) => Ok(normalize_relative(root, &scoped.requested)),
        Err(e) if missing(&e) => Err(MISSING_ENTRY.into()),
        Err(e) => Err(os_text(e, "rm", &scoped.requested)),
    }
}

fn version(root: &str, requested: &Path, meta: &std::fs::Metadata) -> Value {
    json!({
        "status": "ready",
        "cwd": expand_user_path(root).to_string_lossy(),
        "path": normalize_relative(root, requested),
        "size": meta.len(),
        "modifiedAt": meta.modified().map(iso).unwrap_or_default(),
        "revision": revision(meta),
    })
}

fn matches_expected(meta: &std::fs::Metadata, modified_at: &str, rev: Option<&str>) -> bool {
    match rev.filter(|r| !r.is_empty()) {
        Some(rev) => revision(meta) == rev,
        None => meta.modified().map(iso).unwrap_or_default() == modified_at,
    }
}

/// `writeExplorerFile`: an optimistic, atomic replace of a text file. Returns `FileWriteResult`.
pub(crate) fn write_file(
    root: &str,
    relative_path: &str,
    content: &str,
    expected_modified_at: &str,
    expected_revision: Option<&str>,
) -> Value {
    let error = |e: String| json!({ "status": "error", "error": e });
    if content.len() as u64 > MAX_EDITABLE_FILE_BYTES {
        return error("File is too large to edit".into());
    }
    let scoped = match resolve_scoped(root, relative_path) {
        Ok(s) => s,
        Err(e) => return error(e.text()),
    };
    let current_mode;
    {
        let mut file = match open_for_read(&scoped.resolved) {
            Ok(f) => f,
            Err(e) if e.is_missing() => {
                return json!({ "status": "conflict", "version": {
                    "status": "missing",
                    "cwd": expand_user_path(root).to_string_lossy(),
                    "path": relative_path,
                } });
            }
            Err(e) => return error(e.text()),
        };
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(e) => return error(os_text(e, "fstat", &scoped.resolved)),
        };
        if !meta.is_file() {
            return error("Requested path is not a file".into());
        }
        if meta.len() > MAX_EDITABLE_FILE_BYTES {
            return error("File is too large to edit".into());
        }
        let mut current = Vec::new();
        if let Err(e) = std::io::Read::read_to_end(&mut file, &mut current) {
            return error(os_text(e, "read", &scoped.resolved));
        }
        if is_likely_binary(&current) || std::str::from_utf8(&current).is_err() {
            return error("Binary files cannot be edited".into());
        }
        current_mode = mode_of(&meta);
        if !matches_expected(&meta, expected_modified_at, expected_revision) {
            return json!({ "status": "conflict", "version": version(root, &scoped.requested, &meta) });
        }
    }
    let dir = scoped.resolved.parent().unwrap_or(Path::new("/"));
    let base = scoped
        .resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temporary = dir.join(format!(".{base}.frogg-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<Value, String> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(current_mode);
        }
        let mut handle = options
            .open(&temporary)
            .map_err(|e| os_text(e, "open", &temporary))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = handle.set_permissions(std::fs::Permissions::from_mode(current_mode & 0o7777));
        }
        std::io::Write::write_all(&mut handle, content.as_bytes())
            .map_err(|e| os_text(e, "write", &temporary))?;
        handle
            .sync_all()
            .map_err(|e| os_text(e, "fsync", &temporary))?;
        drop(handle);
        let latest = std::fs::metadata(&scoped.resolved)
            .map_err(|e| os_text(e, "stat", &scoped.resolved))?;
        if !matches_expected(&latest, expected_modified_at, expected_revision) {
            return Ok(
                json!({ "status": "conflict", "version": version(root, &scoped.requested, &latest) }),
            );
        }
        std::fs::rename(&temporary, &scoped.resolved)
            .map_err(|e| os_text(e, "rename", &temporary))?;
        let meta = std::fs::metadata(&scoped.resolved)
            .map_err(|e| os_text(e, "stat", &scoped.resolved))?;
        Ok(json!({
            "status": "written",
            "modifiedAt": meta.modified().map(iso).unwrap_or_default(),
            "size": meta.len(),
            "revision": revision(&meta),
        }))
    })();
    let _ = std::fs::remove_file(&temporary);
    result.unwrap_or_else(error)
}

#[cfg(unix)]
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn mode_of(_meta: &std::fs::Metadata) -> u32 {
    0o600
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> PathBuf {
        let t = std::env::temp_dir().join(format!("frogg-edit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(t.join("src")).unwrap();
        std::fs::write(t.join("src/a.txt"), "hello").unwrap();
        t
    }

    fn req(kind: &str, root: &Path, extra: Value) -> Value {
        let mut m = json!({ "type": kind, "cwd": root.to_string_lossy(), "requestId": "r1" });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    }

    fn home() -> FilesCtx {
        let h = std::env::temp_dir().join(format!("frogg-edit-home-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&h).unwrap();
        FilesCtx::for_test(&h)
    }

    #[test]
    fn claims_only_well_formed_edits() {
        let root = Path::new("/tmp");
        assert!(claims(&req(
            "fs.entry.create.request",
            root,
            json!({ "parentPath": ".", "name": "x", "kind": "file" })
        )));
        assert!(!claims(&req(
            "fs.entry.create.request",
            root,
            json!({ "parentPath": ".", "name": "x", "kind": "link" })
        )));
        assert!(!claims(&req(
            "fs.file.write.request",
            root,
            json!({ "path": "a" })
        )));
        assert!(!claims(&req("file_explorer_request", root, json!({}))));
    }

    #[test]
    fn create_rename_duplicate_delete() {
        let root = tree();
        let ctx = home();
        let r = root.to_string_lossy().to_string();
        let reply = handle(
            &req(
                "fs.entry.create.request",
                &root,
                json!({ "parentPath": "src", "name": " b.txt ", "kind": "file" }),
            ),
            Role::Owner,
            &ctx,
        );
        let p = &reply["message"]["payload"];
        assert_eq!(reply["message"]["type"], "fs.entry.create.response");
        assert_eq!(p["path"], "src/b.txt");
        assert_eq!(p["success"], true);
        assert_eq!(p["error"], Value::Null);
        assert!(root.join("src/b.txt").is_file());

        assert_eq!(
            create_entry(&r, "src", "b.txt", "file"),
            Err("\"b.txt\" already exists".into())
        );
        assert_eq!(
            create_entry(&r, ".", "a/b", "file"),
            Err("Name cannot contain path separators".into())
        );
        assert_eq!(
            create_entry(&r, ".", "..", "file"),
            Err("Invalid name".into())
        );
        assert_eq!(create_entry(&r, ".", "dir", "directory"), Ok("dir".into()));
        assert_eq!(
            create_entry(&r, "src/a.txt", "x", "file"),
            Err("Parent path is not a directory".into())
        );

        assert_eq!(
            duplicate_entry(&r, "src/a.txt"),
            Ok("src/a copy.txt".into())
        );
        assert_eq!(
            duplicate_entry(&r, "src/a.txt"),
            Ok("src/a copy 2.txt".into())
        );
        assert_eq!(duplicate_entry(&r, "src"), Ok("src copy".into()));
        assert_eq!(
            std::fs::read_to_string(root.join("src copy/a.txt")).unwrap(),
            "hello"
        );
        assert_eq!(
            duplicate_entry(&r, "."),
            Err("Cannot duplicate the workspace root".into())
        );
        assert_eq!(duplicate_entry(&r, "nope"), Err(MISSING_ENTRY.into()));

        assert_eq!(
            rename_entry(&r, "src/a.txt", "c.txt"),
            Ok("src/c.txt".into())
        );
        assert_eq!(
            rename_entry(&r, "src/c.txt", "b.txt"),
            Err("\"b.txt\" already exists".into())
        );
        assert_eq!(
            rename_entry(&r, ".", "x"),
            Err("Cannot rename the workspace root".into())
        );
        assert_eq!(rename_entry(&r, "gone", "x"), Err(MISSING_ENTRY.into()));

        assert_eq!(delete_entry(&r, "src copy"), Ok("src copy".into()));
        assert!(!root.join("src copy").exists());
        assert_eq!(delete_entry(&r, "src copy"), Err(MISSING_ENTRY.into()));
        assert_eq!(
            delete_entry(&r, "."),
            Err("Cannot delete the workspace root".into())
        );
        assert_eq!(
            delete_entry(&r, "../outside"),
            Err("Access outside of workspace is not allowed".into())
        );
    }

    #[test]
    fn delete_removes_a_symlink_not_its_target() {
        let root = tree();
        std::os::unix::fs::symlink(root.join("src"), root.join("link")).unwrap();
        let r = root.to_string_lossy();
        // The link resolves inside the workspace, so its resolved path is `src`, not the root.
        assert_eq!(delete_entry(&r, "link"), Ok("link".into()));
        assert!(root.join("src/a.txt").is_file());
    }

    #[test]
    fn rename_moves_tracked_files_with_git() {
        let root = tree();
        let git = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success());
        };
        git(&["init", "-q"]);
        git(&["add", "src/a.txt"]);
        let r = root.to_string_lossy();
        assert_eq!(
            rename_entry(&r, "src/a.txt", "z.txt"),
            Ok("src/z.txt".into())
        );
        let staged = Command::new("git")
            .args(["diff", "--cached", "--name-status"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&staged.stdout).contains("src/z.txt"));
    }

    #[test]
    fn write_checks_revision_and_replaces_atomically() {
        let root = tree();
        let r = root.to_string_lossy().to_string();
        let meta = std::fs::metadata(root.join("src/a.txt")).unwrap();
        let rev = revision(&meta);
        let written = write_file(&r, "src/a.txt", "new", "", Some(&rev));
        assert_eq!(written["status"], "written", "{written}");
        assert_eq!(written["size"], 3);
        assert_eq!(
            std::fs::read_to_string(root.join("src/a.txt")).unwrap(),
            "new"
        );
        // The old revision is stale now.
        let conflict = write_file(&r, "src/a.txt", "x", "", Some(&rev));
        assert_eq!(conflict["status"], "conflict");
        assert_eq!(conflict["version"]["path"], "src/a.txt");
        assert_eq!(conflict["version"]["revision"], written["revision"]);
        // Without a revision the ISO mtime is compared.
        let ok = write_file(
            &r,
            "src/a.txt",
            "y",
            written["modifiedAt"].as_str().unwrap(),
            None,
        );
        assert_eq!(ok["status"], "written");
        let gone = write_file(&r, "src/none.txt", "y", "", None);
        assert_eq!(gone["version"]["status"], "missing");
        std::fs::write(root.join("bin"), [0u8, 1, 2]).unwrap();
        assert_eq!(
            write_file(&r, "bin", "y", "", None)["error"],
            "Binary files cannot be edited"
        );
        let big = "a".repeat(MAX_EDITABLE_FILE_BYTES as usize + 1);
        assert_eq!(
            write_file(&r, "src/a.txt", &big, "", None)["error"],
            "File is too large to edit"
        );
        assert!(std::fs::read_dir(root.join("src")).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
    }

    #[test]
    fn denies_the_daemon_home_and_viewers_outside_workspaces() {
        let ctx = home();
        let reply = handle(
            &req(
                "fs.entry.delete.request",
                &ctx.home,
                json!({ "path": "config.json" }),
            ),
            Role::Owner,
            &ctx,
        );
        let p = &reply["message"]["payload"];
        assert_eq!(p["success"], false);
        assert_eq!(p["error"], "Access to the daemon home is not allowed");
        let root = tree();
        let reply = handle(
            &req(
                "fs.file.write.request",
                &root,
                json!({ "path": "src/a.txt", "content": "x", "expectedModifiedAt": "" }),
            ),
            Role::Viewer,
            &ctx,
        );
        assert_eq!(
            reply["message"]["payload"]["result"]["error"],
            super::super::VIEWER_OUTSIDE_WORKSPACE
        );
    }
}
