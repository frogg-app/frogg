//! The Files tree (ui-next `daemon/files.ts`): lazily listed folders under a root (the session's
//! checkout or a typed folder), expansion state, open viewer tabs, entry actions and downloads.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};

use super::checkout::{detached, err_text};
use super::get;
use super::media::{media_kind, BlobUrl, MediaKind};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub kind: String,
    #[serde(default)]
    pub size: f64,
    #[serde(default)]
    pub modified_at: Option<String>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == "directory"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Listing {
    Loading,
    Error(String),
    Entries(Vec<Entry>),
}

/// Largest text file the viewer shows: every line becomes a row.
const MAX_TEXT_BYTES: u64 = 1_000_000;

/// The read limit for viewing `path`. An SVG counts as text, since it has a Source tab.
fn view_limit(path: &str) -> u64 {
    media_kind(path).map_or(MAX_TEXT_BYTES, |(kind, _)| kind.limit())
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[test]
    fn media_may_be_larger_than_text() {
        assert_eq!(view_limit("plans/b-1440p.png"), 50_000_000);
        assert_eq!(view_limit("Photo.JPG"), 50_000_000);
        assert_eq!(view_limit("build/play/sound-minute.mp4"), 200_000_000);
        assert_eq!(view_limit("logo.svg"), MAX_TEXT_BYTES);
        assert_eq!(view_limit("png"), MAX_TEXT_BYTES);
    }
}

#[derive(Clone, Copy)]
pub struct Files {
    pub root: RwSignal<Option<String>>,
    pub dirs: RwSignal<HashMap<String, Listing>>,
    pub expanded: RwSignal<HashSet<String>>,
    /// A folder typed into the path field; replaces the checkout as root while set.
    pub browse: RwSignal<Option<String>>,
    /// Open viewer tabs, in order; `preview` is the one a single click opened.
    pub tabs: RwSignal<Vec<String>>,
    pub preview: RwSignal<Option<String>>,
    /// A file to show at a 1-based line, taken by its viewer once loaded.
    pub goto_line: RwSignal<Option<(String, u32)>>,
    /// A file a link opened without a line, taken by its viewer to go back to View.
    pub goto_view: RwSignal<Option<String>>,
}

thread_local! {
    static STORE: Cell<Option<Files>> = const { Cell::new(None) };
}

fn fresh_expanded() -> HashSet<String> {
    HashSet::from([".".to_owned()])
}

fn reset(f: Files) {
    f.root.set(None);
    f.dirs.set(HashMap::new());
    f.expanded.set(fresh_expanded());
    f.browse.set(None);
    f.tabs.set(Vec::new());
    f.preview.set(None);
    f.goto_line.set(None);
    f.goto_view.set(None);
}

pub fn store() -> Files {
    if let Some(f) = STORE.with(|s| s.get()) {
        return f;
    }
    let f = detached(
        || Files {
            root: RwSignal::new(None),
            dirs: RwSignal::new(HashMap::new()),
            expanded: RwSignal::new(fresh_expanded()),
            browse: RwSignal::new(None),
            tabs: RwSignal::new(Vec::new()),
            preview: RwSignal::new(None),
            goto_line: RwSignal::new(None),
            goto_view: RwSignal::new(None),
        },
        reset,
    );
    STORE.with(|s| s.set(Some(f)));
    f
}

/// Folders first, then by name.
pub fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        b.is_dir()
            .cmp(&a.is_dir())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(i) => path[..i].to_owned(),
        None => ".".to_owned(),
    }
}

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || p.starts_with('~')
        || p.starts_with("\\\\")
        || (b.len() >= 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b.len() == 2 || b[2] == b'/' || b[2] == b'\\'))
}

/// Turns what was typed into a path the host can list (ui-next `resolveTypedPath`).
pub fn resolve_typed_path(input: &str, root: Option<&str>) -> Option<String> {
    let p = input.trim().trim_matches(|c| c == '"' || c == '\'');
    if p.is_empty() {
        return None;
    }
    let p = if is_absolute(p) {
        p.to_owned()
    } else {
        let root = root?;
        format!(
            "{}/{}",
            root.trim_end_matches(['/', '\\']),
            p.trim_start_matches("./")
        )
    };
    let trimmed = p.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return Some("/".into());
    }
    let b = trimmed.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Some(format!("{trimmed}/"));
    }
    Some(trimmed.to_owned())
}

fn split_parent(abs: &str) -> Option<(String, String)> {
    let i = abs.rfind(['/', '\\'])?;
    if i == abs.len() - 1 {
        return None;
    }
    let parent = if i == 0 {
        "/".to_owned()
    } else {
        abs[..i].to_owned()
    };
    let b = parent.as_bytes();
    let parent = if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        format!("{parent}/")
    } else {
        parent
    };
    Some((parent, abs[i + 1..].to_owned()))
}

fn entries_of(dir: &serde_json::Value) -> Vec<Entry> {
    let mut v: Vec<Entry> = dir["entries"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| serde_json::from_value(e.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    sort_entries(&mut v);
    v
}

/// `abs` relative to `root`, when it is strictly inside it and has no `..` left to resolve.
fn within(root: &str, abs: &str) -> Option<String> {
    let root = root.replace('\\', "/");
    let abs = abs.replace('\\', "/");
    let rel = abs
        .strip_prefix(root.trim_end_matches('/'))?
        .strip_prefix('/')?;
    let parts: Vec<&str> = rel
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

/// The one file among `hits` that `path` names by its tail (`files.rs`, `panels/files.rs`);
/// `Err` is how many share it.
fn by_tail(hits: &[String], path: &str) -> Result<Option<String>, usize> {
    let tail = format!("/{path}");
    let mut found = hits.iter().filter(|h| format!("/{h}").ends_with(&tail));
    match (found.next(), found.count()) {
        (None, _) => Ok(None),
        (Some(h), 0) => Ok(Some(h.clone())),
        (Some(_), more) => Err(more + 1),
    }
}

async fn search_files(
    c: &frogg_client_core::DaemonClient,
    root: String,
    query: String,
    limit: i64,
) -> Result<Vec<String>, String> {
    let r = c
        .get_directory_suggestions(
            &frogg_client_core::protocol::inbound::DirectorySuggestionsRequest {
                query,
                cwd: Some(root),
                include_files: Some(true),
                include_directories: Some(false),
                include_hidden_directories: None,
                match_mode: None,
                limit: Some(limit),
                request_id: String::new(),
            },
        )
        .await
        .map_err(err_text)?;
    if let Some(e) = r.error {
        return Err(e);
    }
    Ok(r.entries
        .into_iter()
        .map(|e| e.path.replace('\\', "/"))
        .collect())
}

/// `success: false` / `error` of an fs response, as an error message.
fn op_error(v: impl Serialize) -> Option<String> {
    let v = serde_json::to_value(v).ok()?;
    if let Some(e) = v["error"].as_str() {
        return Some(e.to_owned());
    }
    (v["success"] == serde_json::Value::Bool(false)).then(|| "failed".to_owned())
}

/// A file read for viewing.
#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    pub text: Option<String>,
    pub kind: String,
    pub mime: String,
    pub size: u64,
    pub bytes: Vec<u8>,
    /// A media file, held by the WebView instead of `bytes`.
    pub media: Option<(MediaKind, BlobUrl)>,
    /// For conflict-checked writes.
    pub modified_at: Option<String>,
    pub revision: Option<String>,
}

impl Files {
    pub fn set_root(self, root: String) {
        if self.root.get_untracked().as_deref() == Some(&root) {
            return;
        }
        self.root.set(Some(root));
        self.dirs.set(HashMap::new());
        self.expanded.set(fresh_expanded());
        self.tabs.set(Vec::new());
        self.preview.set(None);
        self.load_dir(".".into());
    }

    pub fn load_dir(self, path: String) {
        let (Some(root), Some(c)) = (self.root.get_untracked(), get().conn.client()) else {
            return;
        };
        self.dirs.update(|d| {
            d.insert(path.clone(), Listing::Loading);
        });
        spawn_local(async move {
            let res = c.list_directory(&root, &path).await;
            if self.root.get_untracked().as_deref() != Some(&root) {
                return;
            }
            let l = match res {
                Ok(dir) => Listing::Entries(entries_of(&dir)),
                Err(e) => Listing::Error(err_text(e)),
            };
            self.dirs.update(|d| {
                d.insert(path, l);
            });
        });
    }

    pub fn toggle_dir(self, path: &str) {
        let open = !self.expanded.with_untracked(|e| e.contains(path));
        self.expanded.update(|e| {
            if open {
                e.insert(path.to_owned());
            } else {
                e.remove(path);
            }
        });
        if open && self.dirs.with_untracked(|d| !d.contains_key(path)) {
            self.load_dir(path.to_owned());
        }
    }

    /// Points the tree at a typed path. A folder becomes the root; a file roots the tree at its
    /// folder and is returned so the caller can open it.
    pub async fn jump_to(self, input: String) -> Result<Option<String>, String> {
        let c = get().conn.client().ok_or("not connected")?;
        let abs = resolve_typed_path(&input, self.root.get_untracked().as_deref())
            .ok_or("Type a folder path, like ~/projects or C:/Users")?;
        match c.list_directory(&abs, ".").await {
            Ok(dir) => {
                let root = dir["absolutePath"].as_str().unwrap_or(&abs).to_owned();
                self.browse.set(Some(root.clone()));
                self.set_root(root);
                Ok(None)
            }
            Err(e) => {
                if let Some((parent, name)) = split_parent(&abs) {
                    if let Ok(dir) = c.list_directory(&parent, ".").await {
                        if entries_of(&dir)
                            .iter()
                            .any(|x| x.name == name && !x.is_dir())
                        {
                            let root = dir["absolutePath"].as_str().unwrap_or(&parent).to_owned();
                            self.browse.set(Some(root.clone()));
                            self.set_root(root);
                            return Ok(Some(name));
                        }
                    }
                }
                let msg = err_text(e);
                let low = msg.to_lowercase();
                Err(if low.contains("enoent") || low.contains("no such file") {
                    format!("Nothing at {abs}")
                } else if low.contains("enotdir") {
                    format!("{abs} is not a folder")
                } else if low.contains("eacces") || low.contains("eperm") {
                    format!("No permission to open {abs}")
                } else {
                    msg
                })
            }
        }
    }

    /// Opens a path written in a reply. A file inside the checkout `cwd` keeps the checkout as
    /// the root; anything else goes through [`Self::jump_to`]. A relative path that is not there
    /// is looked up by name, since replies often shorten paths. Returns the file to open, or
    /// `None` for a folder.
    pub async fn open_from(
        self,
        cwd: Option<String>,
        path: &str,
    ) -> Result<Option<String>, String> {
        let c = get().conn.client().ok_or("not connected")?;
        let abs = resolve_typed_path(path, cwd.as_deref()).ok_or("No session folder to look in")?;
        let Some((cwd, rel)) = cwd.and_then(|w| within(&w, &abs).map(|r| (w, r))) else {
            return self.jump_to(abs).await;
        };
        let parent = parent_of(&rel);
        let name = rel.rsplit('/').next().unwrap_or(&rel);
        let there = c.list_directory(&cwd, &parent).await.ok().and_then(|dir| {
            entries_of(&dir)
                .into_iter()
                .find(|e| e.name == name)
                .map(|e| e.is_dir())
        });
        let file = match there {
            Some(true) => return self.jump_to(abs).await,
            Some(false) => rel,
            None if is_absolute(path) || path.ends_with('/') => {
                return Err(format!("Nothing at {abs}"))
            }
            None => {
                let hits = search_files(&c, cwd.clone(), name.to_owned(), 100).await?;
                match by_tail(&hits, &rel) {
                    Ok(Some(hit)) => hit,
                    Ok(None) => return Err(format!("Nothing at {abs}")),
                    Err(n) => return Err(format!("{n} files here are named {rel}")),
                }
            }
        };
        self.browse.set(None);
        self.set_root(cwd);
        Ok(Some(file))
    }

    pub async fn read(self, path: String) -> Result<Doc, String> {
        let root = self.root.get_untracked().ok_or("no folder open")?;
        let c = get().conn.client().ok_or("not connected")?;
        let res = c
            .read_file(&root, &path, Some(view_limit(&path)))
            .await
            .map_err(err_text)?;
        // A PDF can be plain ASCII. Other media that reads as text isn't media (a Git LFS pointer).
        if let Some((kind, mime)) =
            media_kind(&path).filter(|_| res.kind != "text" || res.bytes.starts_with(b"%PDF"))
        {
            let blob = BlobUrl::new(&res.bytes, mime).ok_or("not enough memory to show this")?;
            return Ok(Doc {
                text: None,
                kind: res.kind,
                mime: mime.to_owned(),
                size: res.size,
                bytes: Vec::new(),
                media: Some((kind, blob)),
                modified_at: res.modified_at,
                revision: res.revision,
            });
        }
        // An SVG is a picture with a source.
        let has_text = res.kind == "text" || res.mime == "image/svg+xml";
        let text = (has_text && res.bytes.len() as u64 >= res.size)
            .then(|| String::from_utf8_lossy(&res.bytes).into_owned());
        Ok(Doc {
            text,
            kind: res.kind,
            mime: res.mime,
            size: res.size,
            bytes: res.bytes,
            media: None,
            modified_at: res.modified_at,
            revision: res.revision,
        })
    }

    /// Writes a text file read as `doc`; fails with a conflict when it changed on disk since
    /// (ui-next `daemon/files.ts` `saveText`). Returns the doc as written.
    pub async fn write(self, path: String, content: String, doc: Doc) -> Result<Doc, String> {
        let root = self.root.get_untracked().ok_or("no folder open")?;
        let c = get().conn.client().ok_or("not connected")?;
        let r = c
            .write_file(
                &root,
                &path,
                &content,
                doc.modified_at.as_deref().unwrap_or_default(),
                doc.revision.as_deref(),
            )
            .await
            .map_err(err_text)?;
        match r["status"].as_str() {
            Some("written") => Ok(Doc {
                size: r["size"].as_u64().unwrap_or(content.len() as u64),
                modified_at: r["modifiedAt"].as_str().map(str::to_owned),
                revision: r["revision"].as_str().map(str::to_owned),
                bytes: content.clone().into_bytes(),
                text: Some(content),
                ..doc
            }),
            Some("conflict") => Err("The file changed on disk. Reload it first.".into()),
            _ => Err(r["error"].as_str().unwrap_or("could not save").to_owned()),
        }
    }

    /// Fuzzy file-name search across the root (gitignore respected), names only.
    pub async fn search(self, query: String, limit: i64) -> Result<Vec<String>, String> {
        let root = self.root.get_untracked().ok_or("no folder open")?;
        let c = get().conn.client().ok_or("not connected")?;
        search_files(&c, root, query, limit).await
    }

    /// Reads a file whole, or zips a folder, for saving on this device: (name, mime, bytes).
    pub async fn fetch_download(
        self,
        path: String,
        dir: bool,
    ) -> Result<(String, String, Vec<u8>), String> {
        let root = self.root.get_untracked().ok_or("no folder open")?;
        let c = get().conn.client().ok_or("not connected")?;
        let base = super::checkout::base_name(if path == "." { &root } else { &path });
        let base = if base.is_empty() {
            "file".to_owned()
        } else {
            base
        };
        if !dir {
            let res = c.read_file(&root, &path, None).await.map_err(err_text)?;
            let mime = if res.mime.is_empty() {
                "application/octet-stream".to_owned()
            } else {
                res.mime
            };
            return Ok((base, mime, res.bytes));
        }
        if !c.has_feature("directoryZip") {
            return Err("Update the host's daemon to download folders.".into());
        }
        let res = c
            .zip_directory(&root, &path, false)
            .await
            .map_err(err_text)?;
        if let Some(e) = res.payload.error {
            return Err(e);
        }
        let bytes = res.bytes.ok_or("The folder could not be zipped.")?;
        Ok((
            res.payload
                .file_name
                .unwrap_or_else(|| format!("{base}.zip")),
            "application/zip".into(),
            bytes,
        ))
    }

    async fn op<F, Fut, T>(self, parent: String, f: F) -> Option<String>
    where
        F: FnOnce(frogg_client_core::DaemonClient, String) -> Fut,
        Fut: std::future::Future<Output = frogg_client_core::Result<T>>,
        T: Serialize,
    {
        let (Some(root), Some(c)) = (self.root.get_untracked(), get().conn.client()) else {
            return Some("not connected".into());
        };
        let res = f(c, root).await;
        self.load_dir(parent);
        match res {
            Ok(v) => op_error(v),
            Err(e) => Some(err_text(e)),
        }
    }

    pub async fn create(self, parent: String, name: String, kind: &'static str) -> Option<String> {
        let p = parent.clone();
        self.op(parent, move |c, root| async move {
            c.create_file_entry(&root, &p, &name, kind).await
        })
        .await
    }

    pub async fn rename(self, path: String, name: String) -> Option<String> {
        self.op(parent_of(&path), move |c, root| async move {
            c.rename_file_entry(&root, &path, &name).await
        })
        .await
    }

    pub async fn duplicate(self, path: String) -> Option<String> {
        self.op(parent_of(&path), move |c, root| async move {
            c.duplicate_file_entry(&root, &path).await
        })
        .await
    }

    pub async fn delete(self, path: String) -> Option<String> {
        let p = path.clone();
        let err = self
            .op(parent_of(&path), move |c, root| async move {
                c.delete_file_entry(&root, &p).await
            })
            .await;
        if err.is_none() {
            self.close_tabs(&[path]);
        }
        err
    }

    /// Opens `path` in the preview slot, replacing the previous preview.
    pub fn preview_tab(self, path: &str) {
        if self.tabs.with_untracked(|t| t.iter().any(|p| p == path)) {
            return;
        }
        let prev = self.preview.get_untracked();
        self.tabs.update(
            |t| match prev.and_then(|p| t.iter().position(|x| *x == p)) {
                Some(i) => t[i] = path.to_owned(),
                None => t.push(path.to_owned()),
            },
        );
        self.preview.set(Some(path.to_owned()));
    }

    /// Keeps a preview tab open.
    pub fn pin_tab(self, path: &str) {
        if self.preview.get_untracked().as_deref() == Some(path) {
            self.preview.set(None);
        }
    }

    pub fn close_tabs(self, paths: &[String]) {
        self.tabs.update(|t| t.retain(|p| !paths.contains(p)));
        if self
            .preview
            .get_untracked()
            .is_some_and(|p| paths.contains(&p))
        {
            self.preview.set(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_paths() {
        assert_eq!(resolve_typed_path("~/x/", None).as_deref(), Some("~/x"));
        assert_eq!(resolve_typed_path("/", None).as_deref(), Some("/"));
        assert_eq!(resolve_typed_path("C:", None).as_deref(), Some("C:/"));
        assert_eq!(
            resolve_typed_path("src", Some("/r/")).as_deref(),
            Some("/r/src")
        );
        assert_eq!(resolve_typed_path("src", None), None);
        assert_eq!(resolve_typed_path("  ", Some("/r")), None);
        assert_eq!(split_parent("/a/b"), Some(("/a".into(), "b".into())));
        assert_eq!(split_parent("/a"), Some(("/".into(), "a".into())));
        assert_eq!(parent_of("a/b/c"), "a/b");
        assert_eq!(parent_of("a"), ".");
    }

    #[test]
    fn reply_paths() {
        assert_eq!(within("/r", "/r/a/./b.rs").as_deref(), Some("a/b.rs"));
        assert_eq!(within("/r/", "/r/a").as_deref(), Some("a"));
        assert_eq!(within("C:\\r", "C:/r/a").as_deref(), Some("a"));
        assert_eq!(within("/r", "/r"), None);
        assert_eq!(within("/r", "/rest/a"), None);
        assert_eq!(within("/r", "/r/../a"), None);
        let hits = ["x/files.rs", "y/files.rs", "y/my-files.rs", "z/one.rs"].map(str::to_owned);
        assert_eq!(by_tail(&hits, "one.rs"), Ok(Some("z/one.rs".into())));
        assert_eq!(by_tail(&hits, "y/files.rs"), Ok(Some("y/files.rs".into())));
        assert_eq!(by_tail(&hits, "files.rs"), Err(2));
        assert_eq!(by_tail(&hits, "none.rs"), Ok(None));
    }
}
