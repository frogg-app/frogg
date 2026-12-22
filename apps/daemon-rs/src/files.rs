//! Native `file_explorer_request` (phase 2 of the full port), opt-in via
//! `FROGG_RS_NATIVE_STORE`. A port of `file-explorer/service.ts` (list and file
//! modes), `file-explorer/probe.ts`, `file-explorer/daemon-home-guard.ts` and the
//! access checks in `session/files/workspace-files-session.ts`. Everything it
//! reads is on disk: the tree itself, `config.json` (`worktrees.root`) and the
//! workspace registry for the viewer boundary.
//!
//! `acceptBinary` file reads stream binary file-transfer frames
//! (`FileBegin`, 256 KiB `FileChunk`s, `FileEnd`) as `streamExplorerFile` does.
//!
//! Paths follow Node's POSIX `path` semantics. Goldens in
//! `tests/fixtures/files` come from the TS session itself
//! (`scripts/generate-file-explorer-goldens.mts`).

use std::cmp::Ordering;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::auth::Role;
use crate::store::Layout;

const ACCESS_OUTSIDE_WORKSPACE: &str = "Access outside of workspace is not allowed";
const DAEMON_HOME_DENIED: &str = "Access to the daemon home is not allowed";
pub(crate) const VIEWER_OUTSIDE_WORKSPACE: &str =
    "Viewers can only access files inside a registered workspace";
const PROBE_ENTRY_LIMIT: usize = 200;
const PROBE_GIT_STATUS_LIMIT: usize = 24;
/// A directory listing, or a file, plus the listed folders to probe.
type Explored = (Value, Value, Vec<(usize, PathBuf)>);

const GIT_STATUS_TIMEOUT: Duration = Duration::from_millis(2_000);

/// What the explorer needs from the daemon: its home and worktrees root.
#[derive(Debug, Clone)]
pub struct FilesCtx {
    home: PathBuf,
    worktrees_root: PathBuf,
}

impl FilesCtx {
    /// Read once at startup, as Node resolves `worktreesRoot` once in `config.ts`.
    pub fn load(home: &Path) -> Self {
        let home = resolve(&home.to_string_lossy());
        let configured = std::fs::read_to_string(home.join("config.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| {
                v.pointer("/worktrees/root")?
                    .as_str()
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty());
        let worktrees_root = match configured {
            Some(root) => {
                let expanded = expand_tilde(&root);
                if Path::new(&expanded).is_absolute() {
                    resolve(&expanded)
                } else {
                    resolve(&home.join(expanded).to_string_lossy())
                }
            }
            None => home.join("worktrees"),
        };
        Self {
            home,
            worktrees_root,
        }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    #[cfg(test)]
    pub fn for_test(home: &Path) -> Self {
        Self::load(home)
    }
}

/// The request shapes this module answers. Anything else, or malformed, goes to Node.
pub fn claims(message: &Value) -> bool {
    if edit::claims(message) || zip::claims(message) {
        return true;
    }
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    let opt = |k: &str, check: fn(&Value) -> bool| message.get(k).map_or(true, check);
    message.get("type").and_then(Value::as_str) == Some("file_explorer_request")
        && is_str("requestId")
        && is_str("cwd")
        && opt("path", Value::is_string)
        && matches!(
            message.get("mode").and_then(Value::as_str),
            Some("list" | "file")
        )
        && opt("probe", Value::is_boolean)
        && opt("maxBytes", |v| v.as_u64().is_some_and(|n| n > 0))
        && opt("acceptBinary", Value::is_boolean)
}

// ---------------------------------------------------------------------------
// Errors, worded as Node words them.

#[derive(Debug)]
pub(crate) enum FsError {
    /// An errno error: `CODE: description, syscall 'path'`.
    Io {
        code: &'static str,
        message: String,
    },
    Message(String),
}

impl FsError {
    fn msg(text: &str) -> Self {
        FsError::Message(text.to_string())
    }
    fn code(&self) -> Option<&'static str> {
        match self {
            FsError::Io { code, .. } => Some(code),
            FsError::Message(_) => None,
        }
    }
    pub(crate) fn text(&self) -> String {
        match self {
            FsError::Io { message, .. } => message.clone(),
            FsError::Message(m) => m.clone(),
        }
    }
    fn is_missing(&self) -> bool {
        matches!(self.code(), Some("ENOENT" | "ENOTDIR" | "ELOOP"))
    }
    fn is_unreadable(&self) -> bool {
        matches!(self.code(), Some("EPERM" | "EACCES" | "EBUSY"))
    }
    fn is_outside(&self) -> bool {
        matches!(self, FsError::Message(m) if m == ACCESS_OUTSIDE_WORKSPACE)
    }
}

fn io_err(error: std::io::Error, syscall: &str, path: &Path) -> FsError {
    let (code, description) = match error.raw_os_error() {
        Some(libc::ENOENT) => ("ENOENT", "no such file or directory"),
        Some(libc::EACCES) => ("EACCES", "permission denied"),
        Some(libc::EPERM) => ("EPERM", "operation not permitted"),
        Some(libc::ENOTDIR) => ("ENOTDIR", "not a directory"),
        Some(libc::ELOOP) => ("ELOOP", "too many symbolic links encountered"),
        Some(libc::EISDIR) => ("EISDIR", "illegal operation on a directory"),
        Some(libc::EBUSY) => ("EBUSY", "resource busy or locked"),
        Some(libc::EMFILE) => ("EMFILE", "too many open files"),
        // Windows has error numbers of its own.
        _ if error.kind() == std::io::ErrorKind::NotFound => {
            ("ENOENT", "no such file or directory")
        }
        _ => return FsError::Message(error.to_string()),
    };
    FsError::Io {
        code,
        message: format!("{code}: {description}, {syscall} '{}'", path.display()),
    }
}

// ---------------------------------------------------------------------------
// Node `path` semantics of the host.

/// `path.resolve(p)`: absolute against the process cwd, lexically normalised. A Windows
/// path keeps its drive or share.
pub(crate) fn resolve(p: &str) -> PathBuf {
    let joined = if Path::new(p).is_absolute() {
        PathBuf::from(p)
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(p)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            // The drive and the root come first and stay: `pop` stops at the root.
            part => out.push(part),
        }
    }
    crate::realpath::plain(out)
}

fn user_home() -> String {
    crate::agents::user_home()
}

fn has_home_prefix(value: &str) -> bool {
    value == "~" || value.starts_with("~/") || (cfg!(windows) && value.starts_with("~\\"))
}

pub(crate) fn expand_tilde(value: &str) -> String {
    if has_home_prefix(value) {
        format!("{}{}", user_home(), &value[1..])
    } else {
        value.to_string()
    }
}

/// `expandUserPath` from `path-utils.ts`.
fn expand_user_path(value: &str) -> PathBuf {
    let trimmed = value.trim();
    if has_home_prefix(trimmed) {
        return resolve(&format!(
            "{}/{}",
            user_home(),
            trimmed.get(2..).unwrap_or("")
        ));
    }
    resolve(trimmed)
}

/// `resolvePathFromBase` from `path-utils.ts`.
fn resolve_from_base(base: &Path, requested: &str) -> PathBuf {
    let trimmed = requested.trim();
    if has_home_prefix(trimmed) || Path::new(trimmed).is_absolute() {
        return expand_user_path(trimmed);
    }
    resolve(&base.join(trimmed).to_string_lossy())
}

/// `path.relative(from, to)` for already-resolved absolute paths.
pub(crate) fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> = vec!["..".to_string(); from.len() - common];
    parts.extend(
        to[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

fn assert_within(root: &Path, candidate: &Path) -> Result<(), FsError> {
    let rel = relative(root, candidate);
    if rel.is_empty() || (!rel.starts_with("..") && !Path::new(&rel).is_absolute()) {
        Ok(())
    } else {
        Err(FsError::msg(ACCESS_OUTSIDE_WORKSPACE))
    }
}

/// `isSameOrDescendantPath` from `path-utils.ts` (string based, like TS).
fn is_same_or_descendant(base: &Path, candidate: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        s.strip_suffix('/').map(str::to_string).unwrap_or(s)
    };
    let (base, candidate) = (norm(base), norm(candidate));
    candidate == base || candidate.starts_with(&format!("{base}/"))
}

pub(crate) fn normalize_relative(root: &str, target: &Path) -> String {
    let rel = relative(
        &expand_user_path(root),
        &expand_user_path(&target.to_string_lossy()),
    );
    if rel.is_empty() {
        ".".into()
    } else {
        rel
    }
}

/// `path.extname`, lower-cased by the callers that need it.
pub(crate) fn extname(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.rfind('.') {
        Some(0) | None => String::new(),
        Some(i) => name[i..].to_string(),
    }
}

// ---------------------------------------------------------------------------
// Daemon home guard.

/// `canonicalizePath`: realpath, resolving a missing tail against its nearest existing ancestor.
fn canonicalize(target: &Path) -> Result<PathBuf, FsError> {
    let absolute = resolve(&target.to_string_lossy());
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut current = absolute.clone();
    loop {
        match crate::realpath::canonicalize(&current) {
            Ok(mut real) => {
                for part in missing.iter().rev() {
                    real.push(part);
                }
                return Ok(real);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(parent) = current.parent().map(Path::to_path_buf) else {
                    return Ok(absolute);
                };
                missing.push(current.file_name().unwrap_or_default().to_os_string());
                current = parent;
            }
            Err(e) => return Err(io_err(e, "realpath", &current)),
        }
    }
}

impl FilesCtx {
    pub(crate) fn is_protected(&self, target: &Path) -> Result<bool, FsError> {
        let canonical = canonicalize(target)?;
        let home = canonicalize(&self.home)?;
        if !is_same_or_descendant(&home, &canonical) {
            return Ok(false);
        }
        let worktrees = canonicalize(&self.worktrees_root)?;
        Ok(!(worktrees != home && is_same_or_descendant(&worktrees, &canonical)))
    }

    fn is_prompt_image(&self, cwd: &str, relative_path: &str) -> Result<bool, FsError> {
        let target = resolve_from_base(&expand_user_path(cwd), relative_path);
        let canonical = canonicalize(&target)?;
        let root = canonicalize(&self.home.join("prompt-images"))?;
        let name = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(canonical.parent() == Some(root.as_path()) && is_prompt_image_name(&name))
    }

    pub(crate) fn assert_accessible(&self, cwd: &str, relative_path: &str) -> Result<(), FsError> {
        if self.is_protected(&resolve_from_base(&expand_user_path(cwd), relative_path))? {
            return Err(FsError::msg(DAEMON_HOME_DENIED));
        }
        Ok(())
    }

    /// Roots a viewer may browse: live workspaces' cwd and worktree root.
    fn workspace_roots(&self) -> Vec<String> {
        crate::store::registry::load_workspaces(&Layout::new(&self.home).workspaces_file())
            .into_iter()
            .filter(|w| w.archived_at.is_none())
            .flat_map(|w| [w.cwd, w.worktree_root.unwrap_or_default()])
            .collect()
    }

    pub(crate) fn assert_inside_workspace(&self, cwd: &str) -> Result<(), FsError> {
        let canonical_cwd = canonicalize(&expand_user_path(cwd))?;
        for root in self.workspace_roots() {
            if root.trim().is_empty() {
                continue;
            }
            if is_same_or_descendant(&canonicalize(&expand_user_path(&root))?, &canonical_cwd) {
                return Ok(());
            }
        }
        Err(FsError::msg(VIEWER_OUTSIDE_WORKSPACE))
    }
}

/// `/^[0-9a-f]{32}\.[a-z]+$/`
fn is_prompt_image_name(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 32
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && !ext.is_empty()
        && ext.bytes().all(|b| b.is_ascii_lowercase())
}

// ---------------------------------------------------------------------------
// service.ts

pub(crate) struct Scoped {
    pub(crate) requested: PathBuf,
    pub(crate) resolved: PathBuf,
}

pub(crate) fn resolve_scoped(root: &str, relative_path: &str) -> Result<Scoped, FsError> {
    let workspace = expand_user_path(root);
    let requested = resolve_from_base(&workspace, relative_path);
    assert_within(&workspace, &requested)?;
    let canonical_root =
        crate::realpath::canonicalize(&workspace).map_err(|e| io_err(e, "realpath", &workspace))?;
    match crate::realpath::canonicalize(&requested) {
        Ok(canonical) => {
            assert_within(&canonical_root, &canonical)?;
            Ok(Scoped {
                requested,
                resolved: canonical,
            })
        }
        Err(e) => {
            let err = io_err(e, "realpath", &requested);
            if err.is_missing() {
                Ok(Scoped {
                    requested: requested.clone(),
                    resolved: requested,
                })
            } else {
                Err(err)
            }
        }
    }
}

fn iso(time: SystemTime) -> String {
    let ms = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    };
    iso_from_ms(ms)
}

fn ms_of(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// `Date#toISOString` for a millisecond timestamp.
pub(crate) fn iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        rem / 60_000 % 60,
        rem / 1000 % 60,
        rem % 1000
    )
}

#[cfg(unix)]
fn revision(meta: &std::fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
    format!("{}:{}:{}:{}", meta.dev(), meta.ino(), meta.size(), mtime_ns)
}

#[cfg(not(unix))]
fn revision(meta: &std::fs::Metadata) -> String {
    let ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    format!("0:0:{}:{}", meta.len(), ns)
}

pub(crate) fn image_mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".svg" => "image/svg+xml",
        _ => return None,
    })
}

pub(crate) fn text_mime(ext: &str) -> &'static str {
    if ext == ".json" {
        "application/json"
    } else {
        "text/plain"
    }
}

pub(crate) fn is_likely_binary(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut suspicious = 0usize;
    for &b in bytes {
        if b == 0 {
            return true;
        }
        if (b < 32 && b != 9 && b != 10 && b != 13) || b == 127 {
            suspicious += 1;
        }
    }
    suspicious as f64 / bytes.len() as f64 > 0.3
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// `fs.open(path, O_RDONLY | O_NOFOLLOW)`.
pub(crate) fn open_for_read(path: &Path) -> Result<std::fs::File, FsError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path).map_err(|e| io_err(e, "open", path))
}

/// `localeCompare` under the "en" collator, close enough for file names:
/// punctuation, then digits, then letters case-insensitively; lower case first
/// on a tie, then code points.
pub(crate) fn locale_compare(a: &str, b: &str) -> Ordering {
    const PUNCT: &str = "\t\n\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    let primary = |c: char| -> (u8, u32) {
        if let Some(i) = PUNCT.find(c) {
            (0, i as u32)
        } else if c.is_numeric() {
            (1, c.to_digit(10).unwrap_or(u32::from(c)))
        } else if c.is_alphabetic() {
            (2, c.to_lowercase().next().map_or(u32::from(c), u32::from))
        } else {
            (0, 1000 + u32::from(c))
        }
    };
    let pa: Vec<_> = a.chars().map(primary).collect();
    let pb: Vec<_> = b.chars().map(primary).collect();
    pa.cmp(&pb)
        .then_with(|| {
            // Tertiary: lower case sorts before upper case.
            let case = |s: &str| s.chars().map(|c| c.is_uppercase()).collect::<Vec<_>>();
            case(a).cmp(&case(b))
        })
        .then_with(|| a.cmp(b))
}

fn list_directory(
    root: &str,
    relative_path: &str,
) -> Result<(Value, Vec<(usize, PathBuf)>), FsError> {
    let dir = resolve_scoped(root, relative_path)?;
    let permission = |err: FsError| {
        if err.is_unreadable() && err.code() != Some("EBUSY") {
            FsError::Message(format!("Permission denied: {}", dir.requested.display()))
        } else {
            err
        }
    };
    let meta = std::fs::metadata(&dir.resolved)
        .map_err(|e| permission(io_err(e, "stat", &dir.resolved)))?;
    if !meta.is_dir() {
        return Err(FsError::msg("Requested path is not a directory"));
    }
    let read = std::fs::read_dir(&dir.resolved)
        .map_err(|e| permission(io_err(e, "scandir", &dir.resolved)))?;

    let mut entries: Vec<(Map<String, Value>, String, i64)> = Vec::new();
    for dirent in read {
        let dirent = dirent.map_err(|e| io_err(e, "scandir", &dir.resolved))?;
        let name = dirent.file_name().to_string_lossy().into_owned();
        let target = dir.requested.join(&name);
        let rel = normalize_relative(root, &target);
        let built = resolve_scoped(root, &rel).and_then(|scoped| {
            std::fs::metadata(&scoped.resolved).map_err(|e| io_err(e, "stat", &scoped.resolved))
        });
        let meta = match built {
            Ok(meta) => meta,
            Err(err) if err.is_missing() || err.is_unreadable() || err.is_outside() => continue,
            Err(err) => return Err(err),
        };
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        let mut entry = Map::new();
        entry.insert("name".into(), json!(name));
        entry.insert("path".into(), json!(rel));
        entry.insert(
            "kind".into(),
            json!(if meta.is_dir() { "directory" } else { "file" }),
        );
        entry.insert("size".into(), json!(meta.len()));
        entry.insert("modifiedAt".into(), json!(iso(modified)));
        entries.push((entry, name, ms_of(modified)));
    }
    entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| locale_compare(&a.1, &b.1)));

    let dirs: Vec<(usize, PathBuf)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| e.0["kind"] == "directory")
        .map(|(i, e)| (i, dir.resolved.join(&e.1)))
        .collect();
    let directory = json!({
        "path": normalize_relative(root, &dir.requested),
        "absolutePath": dir.requested.to_string_lossy(),
        "entries": entries.into_iter().map(|e| Value::Object(e.0)).collect::<Vec<_>>(),
    });
    Ok((directory, dirs))
}

/// `probe.ts`: child counts and git branch/changed counts for listed folders.
async fn probe(directory: &mut Value, dirs: Vec<(usize, PathBuf)>) {
    let probed: Vec<_> = dirs.into_iter().take(PROBE_ENTRY_LIMIT).collect();
    let mut budget = PROBE_GIT_STATUS_LIMIT;
    let mut heads = Vec::new();
    for (index, path) in &probed {
        let child_count = std::fs::read_dir(path).ok().map(|d| d.count());
        let head = read_branch(path);
        let status = head.0 && budget > 0;
        if status {
            budget -= 1;
        }
        heads.push((*index, path.clone(), child_count, head, status));
    }
    let changed = futures_util::future::join_all(heads.iter().map(|h| async move {
        if h.4 {
            count_changed(&h.1).await
        } else {
            None
        }
    }))
    .await;
    let Some(entries) = directory.get_mut("entries").and_then(Value::as_array_mut) else {
        return;
    };
    for ((index, _, child_count, (is_repo, branch), _), changed) in heads.into_iter().zip(changed) {
        let Some(entry) = entries.get_mut(index).and_then(Value::as_object_mut) else {
            continue;
        };
        if let Some(count) = child_count {
            entry.insert("childCount".into(), json!(count));
        }
        if is_repo {
            entry.insert(
                "git".into(),
                json!({ "branch": branch, "changed": changed }),
            );
        }
    }
}

fn read_branch(dir: &Path) -> (bool, Option<String>) {
    let dot_git = dir.join(".git");
    let Ok(meta) = std::fs::metadata(&dot_git) else {
        return (false, None);
    };
    let git_dir = if meta.is_file() {
        let Ok(text) = std::fs::read_to_string(&dot_git) else {
            return (false, None);
        };
        let Some(line) = text.lines().find_map(|l| l.strip_prefix("gitdir:")) else {
            return (false, None);
        };
        resolve(&dir.join(line.trim()).to_string_lossy())
    } else if meta.is_dir() {
        dot_git
    } else {
        return (false, None);
    };
    match std::fs::read_to_string(git_dir.join("HEAD")) {
        Ok(head) => {
            let head = head.trim();
            let branch = head
                .strip_prefix("ref:")
                .map(str::trim_start)
                .and_then(|r| r.strip_prefix("refs/heads/"))
                .filter(|b| !b.is_empty())
                .map(str::to_string);
            (true, branch)
        }
        Err(_) => (true, None),
    }
}

async fn count_changed(dir: &Path) -> Option<usize> {
    let args = ["status", "--porcelain", "--untracked-files=normal"];
    let mut git = crate::workspaces::git_guard::command_async(dir, &args, false)
        .await
        .ok()?;
    let output = tokio::time::timeout(
        GIT_STATUS_TIMEOUT,
        git.env("GIT_OPTIONAL_LOCKS", "0")
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !output.status.success() || output.stdout.len() > 1024 * 1024 {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\n')
            .filter(|l| !l.is_empty())
            .count(),
    )
}

fn read_file(root: &str, relative_path: &str, max_bytes: Option<u64>) -> Result<Value, FsError> {
    let scoped = resolve_scoped(root, relative_path)?;
    let mut file = open_for_read(&scoped.resolved)?;
    let meta = file
        .metadata()
        .map_err(|e| io_err(e, "fstat", &scoped.resolved))?;
    if !meta.is_file() {
        return Err(FsError::msg("Requested path is not a file"));
    }
    if max_bytes.is_some_and(|max| meta.len() > max) {
        return Err(FsError::msg("File is too large to display"));
    }
    let ext = extname(&scoped.resolved).to_lowercase();
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.read_to_end(&mut bytes)
        .map_err(|e| io_err(e, "read", &scoped.resolved))?;

    let path = normalize_relative(root, &scoped.requested);
    let modified = iso(meta.modified().unwrap_or(UNIX_EPOCH));
    let (kind, encoding, content, mime) = if let Some(mime) = image_mime(&ext) {
        ("image", "base64", Some(base64(&bytes)), mime)
    } else if is_likely_binary(&bytes) {
        ("binary", "none", None, "application/octet-stream")
    } else {
        match String::from_utf8(bytes) {
            Ok(text) => ("text", "utf-8", Some(text), text_mime(&ext)),
            Err(_) => ("binary", "none", None, "application/octet-stream"),
        }
    };
    let mut out = Map::new();
    out.insert("path".into(), json!(path));
    out.insert("kind".into(), json!(kind));
    out.insert("encoding".into(), json!(encoding));
    if let Some(content) = content {
        out.insert("content".into(), json!(content));
    }
    out.insert("mimeType".into(), json!(mime));
    out.insert("size".into(), json!(meta.len()));
    out.insert("modifiedAt".into(), json!(modified));
    out.insert("revision".into(), json!(revision(&meta)));
    Ok(Value::Object(out))
}

pub const STREAM_CHUNK_BYTES: usize = 256 * 1024;

/// What a native file request sends the client.
pub enum Emit {
    Text(Value),
    Binary(Vec<u8>),
}

/// `encodeFileTransferFrame`: `[opcode][idLen][requestId]` then, for FileBegin,
/// a u16 big-endian metadata length and the metadata JSON; for FileChunk, the bytes.
pub fn encode_file_frame(opcode: u8, request_id: &str, body: &[u8]) -> Vec<u8> {
    let id = request_id.as_bytes();
    let mut out = Vec::with_capacity(4 + id.len() + body.len());
    out.push(opcode);
    out.push(id.len() as u8);
    out.extend_from_slice(id);
    if opcode == 0x10 {
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// Streams one file as file-transfer frames. Errors before or during the
/// stream come back as Err, which the caller turns into the JSON error reply.
fn stream_file(
    root: &str,
    relative_path: &str,
    max_bytes: Option<u64>,
    request_id: &str,
    send: &dyn Fn(Vec<u8>) -> bool,
) -> Result<(), FsError> {
    let id_len = request_id.len();
    if id_len == 0 || id_len > 0xff {
        return Err(FsError::msg("File transfer requestId is too long"));
    }
    let scoped = resolve_scoped(root, relative_path)?;
    let mut file = open_for_read(&scoped.resolved)?;
    let meta = file
        .metadata()
        .map_err(|e| io_err(e, "fstat", &scoped.resolved))?;
    if !meta.is_file() {
        return Err(FsError::msg("Requested path is not a file"));
    }
    if max_bytes.is_some_and(|max| meta.len() > max) {
        return Err(FsError::msg("File is too large to display"));
    }
    let size = meta.len() as usize;
    let advertised = revision(&meta);
    let ext = extname(&scoped.resolved).to_lowercase();
    // The TS stream reads the file twice (sniff, then send); reading it once
    // into chunks gives the same bytes and the same final revision check.
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut read = 0usize;
    while read < size {
        let mut chunk = vec![0u8; STREAM_CHUNK_BYTES.min(size - read)];
        let n = file
            .read(&mut chunk)
            .map_err(|e| io_err(e, "read", &scoped.resolved))?;
        if n == 0 {
            return Err(FsError::msg("File changed during transfer"));
        }
        chunk.truncate(n);
        read += n;
        chunks.push(chunk);
    }
    let image = image_mime(&ext);
    let binary = image.is_some() || {
        let all = chunks.concat();
        is_likely_binary(&all) || std::str::from_utf8(&all).is_err()
    };
    let mime = match image {
        Some(mime) => mime,
        None if binary => "application/octet-stream",
        None => text_mime(&ext),
    };
    let metadata = json!({
        "mime": mime,
        "size": size,
        "encoding": if binary { "binary" } else { "utf-8" },
        "modifiedAt": iso(meta.modified().unwrap_or(UNIX_EPOCH)),
        "revision": advertised,
    })
    .to_string();
    if metadata.len() > 0xffff {
        return Err(FsError::msg("FileBegin metadata is too long"));
    }
    if !send(encode_file_frame(0x10, request_id, metadata.as_bytes())) {
        return Ok(());
    }
    for chunk in &chunks {
        if !send(encode_file_frame(0x11, request_id, chunk)) {
            return Ok(());
        }
    }
    let final_meta = file
        .metadata()
        .map_err(|e| io_err(e, "fstat", &scoped.resolved))?;
    if revision(&final_meta) != advertised {
        return Err(FsError::msg("File changed during transfer"));
    }
    send(encode_file_frame(0x12, request_id, &[]));
    Ok(())
}

/// `handleFileExplorerRequest` for every mode, binary streaming included.
pub async fn handle_streaming(
    message: &Value,
    role: Role,
    ctx: &FilesCtx,
    out: tokio::sync::mpsc::Sender<Emit>,
) {
    if edit::claims(message) {
        let (message, ctx) = (message.clone(), ctx.clone());
        let reply = tokio::task::spawn_blocking(move || edit::handle(&message, role, &ctx)).await;
        if let Ok(reply) = reply {
            let _ = out.send(Emit::Text(reply)).await;
        }
        return;
    }
    if zip::claims(message) {
        let (message, ctx, tx) = (message.clone(), ctx.clone(), out.clone());
        let reply = tokio::task::spawn_blocking(move || {
            zip::handle(&message, role, &ctx, &|frame| {
                tx.blocking_send(Emit::Binary(frame)).is_ok()
            })
        })
        .await;
        if let Ok(reply) = reply {
            let _ = out.send(Emit::Text(reply)).await;
        }
        return;
    }
    let accept_binary = message.get("acceptBinary").and_then(Value::as_bool) == Some(true);
    let is_file = message.get("mode").and_then(Value::as_str) == Some("file");
    let cwd = message
        .get("cwd")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if !(accept_binary && is_file && !cwd.is_empty()) {
        let reply = handle(message, role, ctx).await;
        let _ = out.send(Emit::Text(reply)).await;
        return;
    }
    let request_id = message["requestId"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let path = message
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(".")
        .to_string();
    let max_bytes = message.get("maxBytes").and_then(Value::as_u64);
    let ctx = ctx.clone();
    let (c, p, id, tx) = (cwd.clone(), path.clone(), request_id.clone(), out.clone());
    let result = tokio::task::spawn_blocking(move || -> Result<(), FsError> {
        if !ctx.is_prompt_image(&c, &p)? {
            ctx.assert_accessible(&c, &p)?;
            if role == Role::Viewer {
                ctx.assert_inside_workspace(&c)?;
            }
        }
        stream_file(&c, &p, max_bytes, &id, &|frame| {
            tx.blocking_send(Emit::Binary(frame)).is_ok()
        })
    })
    .await
    .unwrap_or_else(|e| Err(FsError::Message(e.to_string())));
    if let Err(err) = result {
        tracing::warn!(cwd, path, error = err.text(), "file explorer stream failed");
        let reply = json!({ "type": "session", "message": { "type": "file_explorer_response", "payload": {
            "cwd": cwd, "path": path, "mode": "file", "directory": null, "file": null,
            "error": err.text(), "requestId": request_id,
        } } });
        let _ = out.send(Emit::Text(reply)).await;
    }
}

/// `handleFileExplorerRequest`. Returns the full `session` envelope.
pub async fn handle(message: &Value, role: Role, ctx: &FilesCtx) -> Value {
    let str_field = |k: &str| {
        message
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let request_id = str_field("requestId");
    let raw_cwd = str_field("cwd");
    let requested_path = message
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(".")
        .to_string();
    let mode = str_field("mode");
    let respond = |cwd: &str, path: &str, directory: Value, file: Value, error: Value| {
        json!({ "type": "session", "message": { "type": "file_explorer_response", "payload": {
            "cwd": cwd, "path": path, "mode": mode, "directory": directory, "file": file,
            "error": error, "requestId": request_id,
        } } })
    };
    let cwd = raw_cwd.trim().to_string();
    if cwd.is_empty() {
        return respond(
            &raw_cwd,
            &requested_path,
            Value::Null,
            Value::Null,
            json!("cwd is required"),
        );
    }

    let ctx = ctx.clone();
    let probe_requested = message.get("probe").and_then(Value::as_bool) == Some(true);
    let max_bytes = message.get("maxBytes").and_then(Value::as_u64);
    let (c, p, m) = (cwd.clone(), requested_path.clone(), mode.clone());
    // Filesystem work off the async workers; only git probing awaits.
    let result = tokio::task::spawn_blocking(move || -> Result<Explored, FsError> {
        let prompt_image = m == "file" && ctx.is_prompt_image(&c, &p)?;
        if !prompt_image {
            ctx.assert_accessible(&c, &p)?;
            if role == Role::Viewer {
                ctx.assert_inside_workspace(&c)?;
            }
        }
        if m == "list" {
            let (directory, dirs) = list_directory(&c, &p)?;
            Ok((directory, Value::Null, dirs))
        } else {
            Ok((Value::Null, read_file(&c, &p, max_bytes)?, Vec::new()))
        }
    })
    .await
    .unwrap_or_else(|e| Err(FsError::Message(e.to_string())));

    match result {
        Ok((mut directory, file, dirs)) => {
            if probe_requested && !directory.is_null() {
                probe(&mut directory, dirs).await;
            }
            let path = if directory.is_null() {
                &file["path"]
            } else {
                &directory["path"]
            };
            let path = path.as_str().unwrap_or_default().to_string();
            respond(&cwd, &path, directory, file, Value::Null)
        }
        Err(err) => {
            tracing::warn!(
                cwd,
                path = requested_path,
                error = err.text(),
                "file explorer request failed"
            );
            respond(
                &cwd,
                &requested_path,
                Value::Null,
                Value::Null,
                json!(err.text()),
            )
        }
    }
}

pub(crate) mod edit;
pub(crate) mod upload;
pub(crate) mod watch;
pub(crate) mod zip;

#[cfg(test)]
mod tests;
