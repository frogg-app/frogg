//! Checkout diff subscriptions: `subscribe_checkout_diff_request` and
//! `unsubscribe_checkout_diff_request`, ported from `checkout-diff-manager.ts`,
//! `getCheckoutDiff` (`utils/checkout-git.ts`) and `utils/diff-highlighter.ts`.
//!
//! Change detection: like TS, a filesystem watch on the worktree and git dir
//! ([`super::watch`]) wakes the subscription; it then checks a cheap fingerprint
//! (HEAD, `git status`, and the size and mtime of every changed path) and
//! recomputes the diff only when it moves. Without a watch (inotify limits) the
//! fingerprint is polled every [`POLL_INTERVAL`]. Updates are sent only
//! when the payload changes, like the TS fingerprint check.
//!
//! Highlighting uses the pure-Rust lexer shared with the Rust client
//! (`apps/client/render/src/highlight`), which emits `@frogg/highlight`'s roles.
//! Token boundaries can differ from Lezer's; the styles are the same set.

use super::git::{self, checkout_error, Ctx, Opts, READ};
use super::highlight;
use super::Outcome;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

const PER_FILE_DIFF_MAX_BYTES: usize = 1024 * 1024;
const TOTAL_DIFF_MAX_BYTES: usize = 2 * 1024 * 1024;
/// `CHECKOUT_DIFF_MAX_STRUCTURED_BYTES`: the relay's 32 MiB frame, less base64 and
/// E2EE overhead (`maxBase64EncryptedPlaintextByteLength`), less 1 MiB headroom.
const MAX_STRUCTURED_BYTES: usize = (32 * 1024 * 1024 / 4) * 3 - 40 - 1024 * 1024;
const TRACKED_DIFF_BATCH_SIZE: usize = 8;
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const MAX_HIGHLIGHT_LINE_CHARS: usize = 10_000;
const UNTRACKED_BINARY_SNIFF_BYTES: usize = 16 * 1024;
pub const POLL_INTERVAL: Duration = Duration::from_millis(750);
/// With a filesystem watch, the fingerprint is still checked this often.
const WATCHED_POLL_INTERVAL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub struct Compare {
    pub base: bool,
    pub base_ref: Option<String>,
    pub ignore_whitespace: bool,
}

impl Compare {
    /// `normalizeCompare`; None when the shape is not the schema's.
    pub fn parse(v: &Value) -> Option<Self> {
        let mode = v.get("mode")?.as_str()?;
        let ignore = match v.get("ignoreWhitespace") {
            None => false,
            Some(b) => b.as_bool()?,
        };
        let base_ref = match v.get("baseRef") {
            None => None,
            Some(r) => Some(r.as_str()?.trim().to_string()).filter(|r| !r.is_empty()),
        };
        match mode {
            "uncommitted" => Some(Self {
                base: false,
                base_ref: None,
                ignore_whitespace: ignore,
            }),
            "base" => Some(Self {
                base: true,
                base_ref,
                ignore_whitespace: ignore,
            }),
            _ => None,
        }
    }
}

pub fn claims(message: &Value) -> bool {
    match message.get("type").and_then(Value::as_str) {
        Some("subscribe_checkout_diff_request") => {
            super::has_str(message, "requestId")
                && super::has_str(message, "cwd")
                && super::has_str(message, "subscriptionId")
                && message.get("compare").and_then(Compare::parse).is_some()
        }
        Some("unsubscribe_checkout_diff_request") => super::has_str(message, "subscriptionId"),
        _ => false,
    }
}

/// A connection's live diff subscriptions. Dropping it stops them all.
#[derive(Default, Clone)]
pub struct Subscriptions {
    tasks: Arc<Mutex<HashMap<String, AbortHandle>>>,
    /// Per subscription id, the last request about it, while it subscribes.
    turns: Arc<Mutex<HashMap<String, u64>>>,
    /// The turn of the request this handle was made for ([`Self::arrived`]).
    turn: Option<u64>,
    /// Latest `checkout.ci.watched_runs.update` set per CI watch key (`forge::ci_watch`).
    ci_runs: Arc<Mutex<HashMap<String, Vec<Value>>>>,
}

impl Subscriptions {
    /// Takes a request in, in the order requests arrive: each is then answered from a task of
    /// its own, and the first snapshot of a subscription is slow. Returns the handle to answer
    /// it with.
    pub fn arrived(&self, message: &Value) -> Self {
        static TURN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let mut handle = self.clone();
        let Some(id) = message.get("subscriptionId").and_then(Value::as_str) else {
            return handle;
        };
        if !claims(message) {
            return handle;
        }
        let mut turns = self.turns.lock().unwrap();
        if message["type"] == "subscribe_checkout_diff_request" {
            let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            turns.insert(id.to_string(), turn);
            handle.turn = Some(turn);
        } else {
            turns.remove(id);
        }
        // TS unsubscribes an existing subscription with the same id first.
        self.replace(id, None);
        handle
    }

    /// Keeps the finished subscription, unless it was closed or replaced meanwhile.
    fn start(&self, id: &str, task: AbortHandle) -> bool {
        let mut turns = self.turns.lock().unwrap();
        if self.turn.is_none() || turns.get(id) != self.turn.as_ref() {
            task.abort();
            return false;
        }
        turns.remove(id);
        self.replace(id, Some(task));
        true
    }

    pub fn insert(&self, id: &str, handle: AbortHandle) {
        self.replace(id, Some(handle));
    }

    pub fn close(&self, id: &str) {
        self.replace(id, None);
        self.ci_runs.lock().unwrap().remove(id);
    }

    pub fn ci_runs(&self, id: &str) -> Option<Vec<Value>> {
        self.ci_runs.lock().unwrap().get(id).cloned()
    }

    pub fn set_ci_runs(&self, id: &str, runs: Vec<Value>) {
        self.ci_runs.lock().unwrap().insert(id.to_string(), runs);
    }

    fn replace(&self, id: &str, handle: Option<AbortHandle>) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(old) = tasks.remove(id) {
            old.abort();
        }
        if let Some(handle) = handle {
            tasks.insert(id.to_string(), handle);
        }
    }

    pub fn close_all(&self) {
        self.turns.lock().unwrap().clear();
        for (_, h) in self.tasks.lock().unwrap().drain() {
            h.abort();
        }
        self.ci_runs.lock().unwrap().clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.tasks.lock().unwrap().len()
    }
}

/// Handles a claimed message; `subs` is what [`Subscriptions::arrived`] gave for it. `push` carries later `checkout_diff_update` envelopes.
pub async fn handle(
    message: &Value,
    ctx: &Ctx,
    subs: &Subscriptions,
    push: mpsc::Sender<Value>,
) -> Option<Outcome> {
    let id = message.get("subscriptionId")?.as_str()?.to_string();
    if message.get("type")?.as_str()? == "unsubscribe_checkout_diff_request" {
        return None;
    }
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let cwd = git::expand_tilde(message.get("cwd")?.as_str()?);
    let compare = Compare::parse(message.get("compare")?)?;

    // Both modes diff at the repo root (`requestWorkingTreeWatch` / snapshot repoRoot).
    let diff_cwd = git::worktree_root(&cwd)
        .await
        .unwrap_or_else(|| cwd.clone());
    // Edits are seen through a watch; polling remains when it can't be set up. The watch and
    // the fingerprint come first, so an edit during the snapshot still counts as a change.
    let watch = super::watch::subscribe_async(&diff_cwd).await;
    let mut changes = watch.as_ref().map(|w| w.changes());
    let mut fingerprint = change_fingerprint(&diff_cwd, &compare, ctx).await;
    let initial = snapshot(&cwd, &diff_cwd, &compare, ctx).await;
    let mut last = digest(&initial);
    let (task_id, task_cwd, task_ctx) = (id.clone(), cwd.clone(), ctx.clone());
    let task = tokio::spawn(async move {
        let _watch = watch;
        loop {
            match changes.as_mut() {
                Some(rx) => {
                    tokio::select! {
                        alive = super::watch::next_change(rx) => if !alive { changes = None },
                        _ = tokio::time::sleep(WATCHED_POLL_INTERVAL) => {}
                    }
                }
                None => tokio::time::sleep(POLL_INTERVAL).await,
            }
            let next_fp = change_fingerprint(&diff_cwd, &compare, &task_ctx).await;
            if next_fp == fingerprint {
                continue;
            }
            fingerprint = next_fp;
            let next = snapshot(&task_cwd, &diff_cwd, &compare, &task_ctx).await;
            let now = digest(&next);
            if now == last {
                continue;
            }
            last = now;
            let update = next.frame("checkout_diff_update", json!({ "subscriptionId": task_id }));
            // The frame is its own copy; do not hold two while the client reads.
            drop(next);
            if push.send(update).await.is_err() {
                return;
            }
        }
    });
    if !subs.start(&id, task.abort_handle()) {
        return None;
    }

    let ids = json!({ "subscriptionId": id, "requestId": request_id });
    let reply = initial.frame("subscribe_checkout_diff_response", ids);
    Some(Outcome {
        reply,
        ..Outcome::reply("subscribe_checkout_diff_response", Value::Null)
    })
}

/// Tells payloads apart without keeping one.
fn digest(snapshot: &Snapshot) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(snapshot.0.as_bytes()).into()
}

/// A payload without its ids, as JSON text. The coloured diff of a big branch is some 20 MB
/// written out and close to 1 GB as a tree of values.
pub struct Snapshot(String);

impl Snapshot {
    /// `files` are JSON objects.
    fn new(cwd: &str, files: &[String], rest: Value) -> Self {
        let size = files.iter().map(|f| f.len() + 1).sum::<usize>();
        let mut text = String::with_capacity(size + cwd.len() + 256);
        text.push_str(&format!("{{\"cwd\":{},\"files\":[", json!(cwd)));
        for (i, file) in files.iter().enumerate() {
            if i > 0 {
                text.push(',');
            }
            text.push_str(file);
        }
        text.push(']');
        push_fields(&mut text, &rest);
        text.push('}');
        Self(text)
    }

    /// The envelope around it, with `ids` in the payload, written out ([`super::written`]).
    fn frame(&self, kind: &str, ids: Value) -> Value {
        let mut text = String::with_capacity(self.0.len() + 512);
        text.push_str(&format!(
            "{{\"type\":\"session\",\"message\":{{\"type\":{},\"payload\":",
            json!(kind)
        ));
        text.push_str(&self.0[..self.0.len() - 1]);
        push_fields(&mut text, &ids);
        text.push_str("}}}");
        Value::String(text)
    }
}

/// Adds the fields of `object` to the JSON object that `text` is in the middle of.
fn push_fields(text: &mut String, object: &Value) {
    for (key, value) in object.as_object().into_iter().flatten() {
        text.push_str(&format!(",{}:{value}", json!(key)));
    }
}

/// What must move for the diff to have changed.
async fn change_fingerprint(diff_cwd: &str, compare: &Compare, ctx: &Ctx) -> String {
    let mut fp = String::new();
    if let Ok(o) = git::run(diff_cwd, &["rev-parse", "HEAD"], READ).await {
        fp.push_str(o.stdout.trim());
    }
    if compare.base {
        // The base side can move without HEAD moving (fetch, merge into base).
        let (stored, resolved) = git::base_ref_for_cwd(diff_cwd, ctx).await;
        if let Ok(Some(base)) =
            git::operation_base_ref(stored, resolved, compare.base_ref.as_deref())
        {
            fp.push('|');
            fp.push_str(&base);
            for r in [
                format!("refs/heads/{}", git::branch_name_from_ref(&base)),
                format!("refs/remotes/origin/{}", git::branch_name_from_ref(&base)),
            ] {
                if let Some(sha) =
                    git::read_trimmed(diff_cwd, &["rev-parse", "--verify", "--quiet", &r]).await
                {
                    fp.push('|');
                    fp.push_str(&sha);
                }
            }
        }
    }
    if compare.base {
        // It shows committed work only (`resolve_refs`), so an edit changes nothing in it.
        return fp;
    }
    let Ok(status) = git::run(
        diff_cwd,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
        READ,
    )
    .await
    else {
        return fp;
    };
    fp.push('\n');
    fp.push_str(&status.stdout);
    for entry in status.stdout.split('\0') {
        let Some(path) = entry.get(3..) else { continue };
        if let Ok(meta) = std::fs::metadata(Path::new(diff_cwd).join(path)) {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            fp.push_str(&format!("\0{}:{mtime}", meta.len()));
        }
    }
    fp
}

/// `computeCheckoutDiffSnapshot`: the payload without subscriptionId/requestId.
pub async fn snapshot(cwd: &str, diff_cwd: &str, compare: &Compare, ctx: &Ctx) -> Snapshot {
    /// Several big ones at once would add up; the others wait their turn.
    static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let _turn = TURNS.acquire().await;
    match checkout_diff(diff_cwd, compare, ctx).await {
        Ok(None) => {
            let error = json!({ "code": "UNKNOWN", "message": "Diff too large to display" });
            Snapshot::new(cwd, &[], json!({ "diffTooLarge": true, "error": error }))
        }
        Ok(Some(mut files)) => {
            files.sort_by(|a, b| a.0.cmp(&b.0));
            let files: Vec<String> = files.into_iter().map(|(_, json)| json).collect();
            Snapshot::new(cwd, &files, json!({ "error": null }))
        }
        Err(err) => Snapshot::new(cwd, &[], json!({ "error": checkout_error(&err) })),
    }
}

struct Refs {
    base: String,
    target: Option<String>,
    include_untracked: bool,
}

impl Refs {
    fn args(&self) -> Vec<&str> {
        std::iter::once(self.base.as_str())
            .chain(self.target.as_deref())
            .collect()
    }
}

#[derive(Debug, Clone)]
struct Change {
    path: String,
    old_path: Option<String>,
    status: String,
    is_new: bool,
    is_deleted: bool,
    untracked: bool,
}

#[derive(Debug, Clone, Copy)]
struct Stat {
    additions: u64,
    deletions: u64,
    binary: bool,
}

fn diff_args<'a>(ignore_ws: bool, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["diff"];
    if ignore_ws {
        args.push("-w");
    }
    args.extend_from_slice(extra);
    args
}

/// `resolveCheckoutDiffRefs`.
async fn resolve_refs(cwd: &str, compare: &Compare, ctx: &Ctx) -> anyhow::Result<Option<Refs>> {
    if !compare.base {
        return Ok(Some(Refs {
            base: "HEAD".into(),
            target: None,
            include_untracked: true,
        }));
    }
    let (stored, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let Some(base) = git::operation_base_ref(stored, resolved, compare.base_ref.as_deref())? else {
        return Ok(None);
    };
    let best = git::best_comparison_base_ref(cwd, &base).await?;
    let merge_args = ["merge-tree", "--write-tree", best.as_str(), "HEAD"];
    if let Ok(o) = git::run(cwd, &merge_args, READ).await {
        if let Some(tree) = o
            .stdout
            .lines()
            .next()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            return Ok(Some(Refs {
                base: best,
                target: Some(tree.into()),
                include_untracked: false,
            }));
        }
    }
    let merge_base = git::read_trimmed(cwd, &["merge-base", &best, "HEAD"]).await;
    Ok(Some(Refs {
        base: merge_base.unwrap_or(best),
        target: Some("HEAD".into()),
        include_untracked: false,
    }))
}

/// `listCheckoutFileChanges`.
async fn list_changes(cwd: &str, refs: &Refs, ignore_ws: bool) -> anyhow::Result<Vec<Change>> {
    let mut extra = vec!["--name-status"];
    extra.extend(refs.args());
    let out = git::run(cwd, &diff_args(ignore_ws, &extra), READ).await?;
    let mut changes = Vec::new();
    for line in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        let status = parts[0].trim();
        if status.is_empty() {
            continue;
        }
        if status.starts_with('R') || status.starts_with('C') {
            if let Some(new) = parts.get(2).filter(|p| !p.is_empty()) {
                changes.push(Change {
                    path: new.to_string(),
                    old_path: parts
                        .get(1)
                        .filter(|p| !p.is_empty())
                        .map(|p| p.to_string()),
                    status: status.into(),
                    is_new: false,
                    is_deleted: false,
                    untracked: false,
                });
            }
            continue;
        }
        let Some(path) = parts.get(1).filter(|p| !p.is_empty()) else {
            continue;
        };
        changes.push(Change {
            path: path.to_string(),
            old_path: None,
            status: status.into(),
            is_new: status.starts_with('A'),
            is_deleted: status.starts_with('D'),
            untracked: false,
        });
    }
    if refs.include_untracked {
        let out = git::run(cwd, &["ls-files", "--others", "--exclude-standard"], READ).await?;
        for file in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
            changes.push(Change {
                path: file.into(),
                old_path: None,
                status: "U".into(),
                is_new: true,
                is_deleted: false,
                untracked: true,
            });
        }
    }
    // Dedupe by path, preferring tracked over untracked; keep first-seen order.
    let mut by_path: Vec<Change> = Vec::new();
    for c in changes {
        match by_path.iter_mut().find(|e| e.path == c.path) {
            None => by_path.push(c),
            Some(e) if e.untracked && !c.untracked => *e = c,
            Some(_) => {}
        }
    }
    Ok(by_path)
}

/// `normalizeNumstatPath`.
pub(super) fn normalize_numstat_path(field: &str) -> String {
    if let (Some(open), Some(close)) = (field.find('{'), field.rfind('}')) {
        if let Some(arrow) = field[open..close].find(" => ") {
            let renamed = &field[open + arrow + 4..close];
            return format!("{}{}{}", &field[..open], renamed, &field[close + 1..]);
        }
    }
    match field.split_once(" => ") {
        Some((_, new)) => new.into(),
        None => field.into(),
    }
}

async fn numstat(
    cwd: &str,
    refs: &Refs,
    ignore_ws: bool,
) -> anyhow::Result<HashMap<String, Option<Stat>>> {
    let mut extra = vec!["--numstat"];
    extra.extend(refs.args());
    let out = git::run(cwd, &diff_args(ignore_ws, &extra), READ).await?;
    let mut stats = HashMap::new();
    for line in out.stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let path = normalize_numstat_path(&parts[2..].join("\t"));
        if path.is_empty() {
            continue;
        }
        if parts[0] == "-" || parts[1] == "-" {
            stats.insert(
                path,
                Some(Stat {
                    additions: 0,
                    deletions: 0,
                    binary: true,
                }),
            );
            continue;
        }
        let stat = match (parts[0].parse(), parts[1].parse()) {
            (Ok(additions), Ok(deletions)) => Some(Stat {
                additions,
                deletions,
                binary: false,
            }),
            _ => None,
        };
        stats.insert(path, stat);
    }
    Ok(stats)
}

/// Each file's path and its JSON.
struct Structured {
    files: Vec<(String, String)>,
    bytes: usize,
}

impl Structured {
    /// `appendStructuredFile`: false once the payload would exceed the relay limit.
    fn push(&mut self, file: Value) -> bool {
        let sep = usize::from(!self.files.is_empty());
        let text = file.to_string();
        let next = self.bytes + sep + text.len();
        if next > MAX_STRUCTURED_BYTES {
            return false;
        }
        let path = file["path"].as_str().unwrap_or_default().to_string();
        self.files.push((path, text));
        self.bytes = next;
        true
    }
}

fn placeholder(change: &Change, status: &str, stat: Option<Stat>) -> Value {
    let mut f = file_head(change);
    f.insert("additions".into(), json!(stat.map_or(0, |s| s.additions)));
    f.insert("deletions".into(), json!(stat.map_or(0, |s| s.deletions)));
    f.insert("hunks".into(), json!([]));
    f.insert("status".into(), json!(status));
    Value::Object(f)
}

fn file_head(change: &Change) -> Map<String, Value> {
    let mut f = Map::new();
    f.insert("path".into(), json!(change.path));
    if let Some(old) = &change.old_path {
        f.insert("oldPath".into(), json!(old));
    }
    f.insert("isNew".into(), json!(change.is_new));
    f.insert("isDeleted".into(), json!(change.is_deleted));
    f
}

/// `getCheckoutDiff` with `includeStructured: true`. Ok(None) means too large.
async fn checkout_diff(
    cwd: &str,
    compare: &Compare,
    ctx: &Ctx,
) -> anyhow::Result<Option<Vec<(String, String)>>> {
    checkout_diff_with_text(cwd, compare, ctx, &mut DiffText::default()).await
}

/// `getCheckoutDiff`'s `diff` text: capped at the total budget, with
/// `# path: ... omitted` comments for placeholder files.
#[derive(Default)]
pub struct DiffText {
    pub text: String,
}

impl DiffText {
    fn append(&mut self, text: &str) {
        if text.is_empty() || self.text.len() >= TOTAL_DIFF_MAX_BYTES {
            return;
        }
        let remaining = TOTAL_DIFF_MAX_BYTES - self.text.len();
        if text.len() <= remaining {
            self.text.push_str(text);
            return;
        }
        let mut cut = remaining;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        self.text.push_str(&text[..cut]);
    }
    fn placeholder(&mut self, path: &str, status: &str) {
        let what = if status == "binary" {
            "binary diff omitted"
        } else {
            "diff too large omitted"
        };
        self.append(&format!("# {path}: {what}\n"));
    }
}

/// `getCheckoutDiff(cwd, { ...compare, includeStructured: true })`: the files
/// without their hunks, and the unified text; `(vec![], "")` when the diff is too large.
pub async fn diff_with_text(
    cwd: &str,
    compare: &Compare,
    ctx: &Ctx,
) -> anyhow::Result<(Vec<Value>, String)> {
    let mut text = DiffText::default();
    Ok(
        match checkout_diff_with_text(cwd, compare, ctx, &mut text).await? {
            Some(files) => (
                files.iter().map(|(_, json)| without_hunks(json)).collect(),
                text.text,
            ),
            None => (Vec::new(), String::new()),
        },
    )
}

fn without_hunks(json: &str) -> Value {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(rename = "hunks")]
        _hunks: Option<serde::de::IgnoredAny>,
        #[serde(flatten)]
        rest: Map<String, Value>,
    }
    serde_json::from_str::<File>(json).map_or(Value::Null, |f| Value::Object(f.rest))
}

async fn checkout_diff_with_text(
    cwd: &str,
    compare: &Compare,
    ctx: &Ctx,
    out: &mut DiffText,
) -> anyhow::Result<Option<Vec<(String, String)>>> {
    git::require_git_repo(cwd).await?;
    let Some(mut refs) = resolve_refs(cwd, compare, ctx).await? else {
        return Ok(Some(Vec::new()));
    };
    let ignore_ws = compare.ignore_whitespace;
    let mut changes = match list_changes(cwd, &refs, ignore_ws).await {
        Ok(c) => c,
        Err(err) => {
            let msg = err.to_string();
            if !(msg.contains("--name-status HEAD") && msg.contains("ambiguous argument 'HEAD'")) {
                return Err(err);
            }
            refs.base = EMPTY_TREE.into();
            list_changes(cwd, &refs, ignore_ws).await?
        }
    };
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    let (tracked, untracked): (Vec<_>, Vec<_>) = changes.into_iter().partition(|c| !c.untracked);

    // `processTrackedChanges`
    let stats = if tracked.is_empty() {
        HashMap::new()
    } else {
        numstat(cwd, &refs, ignore_ws).await?
    };
    let mut placeholders: HashMap<String, (&str, Option<Stat>)> = HashMap::new();
    let mut diff_paths = Vec::new();
    for c in &tracked {
        match stats.get(&c.path).copied().flatten() {
            Some(s) if s.binary => {
                placeholders.insert(c.path.clone(), ("binary", Some(s)));
            }
            _ => diff_paths.push(c.path.clone()),
        }
    }
    let mut tracked_text = String::new();
    let mut total_bytes = 0usize;
    for batch in diff_paths.chunks(TRACKED_DIFF_BATCH_SIZE) {
        let results = futures_util::future::join_all(batch.iter().map(|path| {
            let mut extra = refs.args();
            extra.push("--");
            extra.push(path.as_str());
            let args = diff_args(ignore_ws, &extra)
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>();
            async move {
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                git::run(cwd, &refs, READ).await
            }
        }))
        .await;
        for (path, result) in batch.iter().zip(results) {
            let text = result?.stdout;
            let stat = stats.get(path).copied().flatten();
            if text.len() > PER_FILE_DIFF_MAX_BYTES
                || total_bytes + text.len() > TOTAL_DIFF_MAX_BYTES
            {
                placeholders.insert(path.clone(), ("too_large", stat));
                continue;
            }
            total_bytes += text.len();
            tracked_text.push_str(&text);
        }
    }
    out.append(&tracked_text);

    // `appendStructuredTrackedDiffs`
    let mut structured = Structured {
        files: Vec::new(),
        bytes: 2,
    };
    let mut parsed: HashMap<String, Value> = parse_diff(&tracked_text)
        .into_iter()
        .map(|f| (f["path"].as_str().unwrap_or_default().to_string(), f))
        .collect();
    for c in &tracked {
        if let Some((status, stat)) = placeholders.get(&c.path) {
            if !structured.push(placeholder(c, status, *stat)) {
                return Ok(None);
            }
            out.placeholder(&c.path, status);
            continue;
        }
        let stat = stats.get(&c.path).copied().flatten();
        if let Some(file) = parsed.remove(&c.path) {
            let coloured = highlight::Lang::detect(&c.path).is_some();
            let old_content = if c.is_new || !coloured {
                None
            } else {
                show_at(cwd, &refs.base, c.old_path.as_deref().unwrap_or(&c.path)).await
            };
            let new_content = match &refs.target {
                _ if !coloured => None,
                Some(t) => show_at(cwd, t, &c.path).await,
                // Working tree: TS reads the file (falls back to reconstruction).
                None => std::fs::read_to_string(Path::new(cwd).join(&c.path)).ok(),
            };
            let mut f = highlight_file(file, old_content.as_deref(), new_content.as_deref());
            let obj = f.as_object_mut().unwrap();
            obj.extend(file_head(c));
            obj.insert("status".into(), json!("ok"));
            if !structured.push(reorder(f)) {
                return Ok(None);
            }
            continue;
        }
        let whitespace_only = ignore_ws
            && c.status.starts_with('M')
            && stat.map_or(true, |s| !s.binary && s.additions == 0 && s.deletions == 0);
        if whitespace_only {
            continue;
        }
        let mut f = file_head(c);
        f.insert("additions".into(), json!(stat.map_or(0, |s| s.additions)));
        f.insert("deletions".into(), json!(stat.map_or(0, |s| s.deletions)));
        f.insert("hunks".into(), json!([]));
        f.insert("status".into(), json!("ok"));
        if !structured.push(Value::Object(f)) {
            return Ok(None);
        }
    }

    // `processUntrackedChange`
    for c in &untracked {
        if total_bytes >= TOTAL_DIFF_MAX_BYTES {
            break;
        }
        let abs = Path::new(cwd).join(&c.path);
        let inspected = inspect_untracked(&abs);
        let mut ok_text = None;
        let file = match inspected {
            Some(Untracked::Binary) => placeholder(
                c,
                "binary",
                Some(Stat {
                    additions: 0,
                    deletions: 0,
                    binary: true,
                }),
            ),
            Some(Untracked::TooLarge) => placeholder(
                c,
                "too_large",
                Some(Stat {
                    additions: 0,
                    deletions: 0,
                    binary: false,
                }),
            ),
            _ => {
                let mut extra = vec!["--no-index", "/dev/null", "--"];
                extra.push(c.path.as_str());
                let out = git::run(
                    cwd,
                    &diff_args(ignore_ws, &extra),
                    Opts {
                        accept: &[0, 1],
                        ..READ
                    },
                )
                .await?;
                if out.stdout.len() > PER_FILE_DIFF_MAX_BYTES {
                    placeholder(
                        c,
                        "too_large",
                        Some(Stat {
                            additions: 0,
                            deletions: 0,
                            binary: false,
                        }),
                    )
                } else {
                    total_bytes += out.stdout.len();
                    ok_text = Some(out.stdout.clone());
                    let parsed = parse_diff(&out.stdout).into_iter().next();
                    let mut f = match parsed {
                        Some(p) => {
                            let content = std::fs::read_to_string(&abs).ok();
                            highlight_file(p, None, content.as_deref())
                        }
                        None => {
                            json!({ "path": c.path, "isNew": c.is_new, "isDeleted": c.is_deleted,
                                        "additions": 0, "deletions": 0, "hunks": [] })
                        }
                    };
                    let obj = f.as_object_mut().unwrap();
                    obj.insert("path".into(), json!(c.path));
                    obj.insert("isNew".into(), json!(c.is_new));
                    obj.insert("isDeleted".into(), json!(c.is_deleted));
                    obj.insert("status".into(), json!("ok"));
                    reorder(f)
                }
            }
        };
        let status = file["status"].as_str().unwrap_or("ok").to_string();
        if !structured.push(file) {
            return Ok(None);
        }
        match ok_text {
            Some(text) => out.append(&text),
            None => out.placeholder(&c.path, &status),
        }
    }
    Ok(Some(structured.files))
}

/// Field order as TS's object spread produces it, so byte sizes and fingerprints agree.
fn reorder(file: Value) -> Value {
    let Value::Object(mut m) = file else {
        return file;
    };
    let mut out = Map::new();
    for k in [
        "path",
        "oldPath",
        "isNew",
        "isDeleted",
        "additions",
        "deletions",
        "hunks",
        "status",
    ] {
        if let Some(v) = m.remove(k) {
            out.insert(k.into(), v);
        }
    }
    out.extend(m);
    Value::Object(out)
}

async fn show_at(cwd: &str, rev: &str, path: &str) -> Option<String> {
    git::run(cwd, &["show", &format!("{rev}:{path}")], READ)
        .await
        .ok()
        .map(|o| o.stdout)
}

pub(super) enum Untracked {
    Binary,
    TooLarge,
    Text,
}

/// `inspectUntrackedFile`; None when not a regular file or unreadable (TS falls through to git).
pub(super) fn inspect_untracked(path: &Path) -> Option<Untracked> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = vec![0u8; UNTRACKED_BINARY_SNIFF_BYTES];
    let n = std::fs::File::open(path).ok()?.read(&mut buf).ok()?;
    if n > 0 {
        let bytes = &buf[..n];
        if bytes.contains(&0) {
            return Some(Untracked::Binary);
        }
        let suspicious = bytes
            .iter()
            .filter(|&&b| b < 7 || (b > 14 && b < 32) || b == 127)
            .count();
        if suspicious as f64 / n as f64 > 0.3 {
            return Some(Untracked::Binary);
        }
    }
    if meta.len() as usize > PER_FILE_DIFF_MAX_BYTES {
        return Some(Untracked::TooLarge);
    }
    Some(Untracked::Text)
}

// ---------------------------------------------------------------------------
// `diff-highlighter.ts`
// ---------------------------------------------------------------------------

fn strip_tab_suffix(s: &str) -> &str {
    s.split('\t').next().unwrap_or(s).trim_end()
}

fn path_from_header(lines: &[&str]) -> String {
    let first = lines.first().copied().unwrap_or("");
    // /^a\/(.+) b\/(.+)$/ — greedy first group, so split at the last " b/".
    if let Some(rest) = first.strip_prefix("a/") {
        if let Some(at) = rest.rfind(" b/") {
            let new = &rest[at + 3..];
            if !rest[..at].is_empty() && !new.is_empty() {
                return new.into();
            }
        }
    }
    let meta = |prefix: &str| {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .map(strip_tab_suffix)
            .filter(|p| *p != "/dev/null")
            .map(str::to_string)
    };
    if let Some(p) = meta("+++ ").or_else(|| meta("--- ")) {
        return p;
    }
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() == 2 && first.trim() == first {
        let (old, new) = (parts[0], parts[1]);
        let path = if new == "/dev/null" { old } else { new };
        return if old.starts_with("a/") && new.starts_with("b/") {
            path[2..].into()
        } else {
            path.into()
        };
    }
    "unknown".into()
}

/// `/^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/`
fn parse_hunk_header(line: &str) -> Option<Value> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let nums = |s: &str| -> Option<(u64, u64)> {
        let (a, b) = match s.split_once(',') {
            Some((a, b)) => (a, Some(b)),
            None => (s, None),
        };
        let all_digits = |x: &str| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit());
        if !all_digits(a) || b.is_some_and(|b| !all_digits(b)) {
            return None;
        }
        Some((a.parse().ok()?, b.map_or(Some(1), |b| b.parse().ok())?))
    };
    let (os, oc) = nums(old)?;
    let (ns, nc) = nums(new)?;
    // /^(@@ .+? @@)/
    let header = line[3..].find(" @@").map_or(line, |i| &line[..3 + i + 3]);
    Some(
        json!({ "oldStart": os, "oldCount": oc, "newStart": ns, "newCount": nc,
                 "lines": [{ "type": "header", "content": header }] }),
    )
}

/// `parseDiff`.
pub fn parse_diff(text: &str) -> Vec<Value> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    // Split on /^diff --git /m.
    let mut sections = Vec::new();
    let mut start = 0;
    let mut search = 0;
    while let Some(i) = text[search..].find("diff --git ") {
        let at = search + i;
        if at == 0 || text.as_bytes()[at - 1] == b'\n' {
            if at > start {
                sections.push(&text[start..at]);
            }
            start = at + "diff --git ".len();
        }
        search = at + 1;
    }
    if start < text.len() {
        sections.push(&text[start..]);
    }
    sections
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|section| {
            let lines: Vec<&str> = section.split('\n').collect();
            // Past the first hunk a line is content, even one that reads like a header: a
            // removed `-- x` is `--- x` there.
            let first_hunk = lines.iter().position(|l| parse_hunk_header(l).is_some());
            let header = &lines[..first_hunk.unwrap_or(lines.len())];
            let has = |mode: &str, null: &str| {
                header
                    .iter()
                    .any(|l| l.starts_with(mode) || l.trim_end() == null)
            };
            let is_new = has("new file mode", "--- /dev/null");
            let is_deleted = has("deleted file mode", "+++ /dev/null");
            let path = path_from_header(header);
            let mut hunks: Vec<Value> = Vec::new();
            let (mut additions, mut deletions) = (0u64, 0u64);
            for line in &lines[header.len()..] {
                if let Some(h) = parse_hunk_header(line) {
                    hunks.push(h);
                    continue;
                }
                let Some(cur) = hunks.last_mut() else {
                    continue;
                };
                let entry = if let Some(c) = line.strip_prefix('+') {
                    additions += 1;
                    json!({ "type": "add", "content": c })
                } else if let Some(c) = line.strip_prefix('-') {
                    deletions += 1;
                    json!({ "type": "remove", "content": c })
                } else if let Some(c) = line.strip_prefix(' ') {
                    json!({ "type": "context", "content": c })
                } else if !line.is_empty() && !line.starts_with('\\') {
                    json!({ "type": "context", "content": line })
                } else {
                    continue;
                };
                cur["lines"].as_array_mut().unwrap().push(entry);
            }
            json!({ "path": path, "isNew": is_new, "isDeleted": is_deleted,
                    "additions": additions, "deletions": deletions, "hunks": hunks })
        })
        .collect()
}

fn tokens_json(line: &[highlight::Token]) -> Value {
    Value::Array(
        line.iter()
            .map(|t| json!({ "text": t.text, "style": t.role.map(highlight::Role::name) }))
            .collect(),
    )
}

fn reconstruct(hunks: &[Value], old_side: bool) -> BTreeMap<u64, String> {
    let mut map = BTreeMap::new();
    for h in hunks {
        let mut n = h[if old_side { "oldStart" } else { "newStart" }]
            .as_u64()
            .unwrap_or(1);
        for l in h["lines"].as_array().into_iter().flatten() {
            let ty = l["type"].as_str().unwrap_or("");
            if ty == "context" || ty == if old_side { "remove" } else { "add" } {
                map.insert(n, l["content"].as_str().unwrap_or("").to_string());
                n += 1;
            }
        }
    }
    map
}

/// The coloured lines of one side, by line number.
#[derive(Default)]
struct Lines {
    first: u64,
    lines: Vec<Vec<highlight::Token>>,
}

impl Lines {
    fn get(&self, n: u64) -> Option<Value> {
        let i = usize::try_from(n.checked_sub(self.first)?).ok()?;
        Some(tokens_json(self.lines.get(i)?))
    }
}

fn lookup_from_reconstruction(map: &BTreeMap<u64, String>, path: &str) -> Lines {
    let Some((&min, _)) = map.iter().next() else {
        return Lines::default();
    };
    let max = *map.keys().last().unwrap();
    let content = (min..=max)
        .map(|i| map.get(&i).cloned().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    Lines {
        first: min,
        lines: highlight::highlight(&content, path),
    }
}

fn lookup_full(content: &str, path: &str) -> Option<Lines> {
    if content
        .split('\n')
        .any(|l| l.encode_utf16().count() > MAX_HIGHLIGHT_LINE_CHARS)
    {
        return None;
    }
    Some(Lines {
        first: 1,
        lines: highlight::highlight(content, path),
    })
}

/// `highlightDiffWithFileContent` (content already loaded by the caller).
pub(super) fn highlight_file(
    mut file: Value,
    old_content: Option<&str>,
    new_content: Option<&str>,
) -> Value {
    let path = file["path"].as_str().unwrap_or("").to_string();
    if highlight::Lang::detect(&path).is_none() {
        return file;
    }
    let oversized = file["hunks"].as_array().into_iter().flatten().any(|h| {
        h["lines"].as_array().into_iter().flatten().any(|l| {
            l["content"]
                .as_str()
                .is_some_and(|c| c.encode_utf16().count() > MAX_HIGHLIGHT_LINE_CHARS)
        })
    });
    if oversized {
        return file;
    }
    let side = |content: Option<&str>, old: bool| {
        content
            .and_then(|c| lookup_full(c, &path))
            .unwrap_or_else(|| {
                let hunks = file["hunks"].as_array().map_or(&[][..], Vec::as_slice);
                lookup_from_reconstruction(&reconstruct(hunks, old), &path)
            })
    };
    let (old_tokens, new_tokens) = (side(old_content, true), side(new_content, false));
    for h in file["hunks"].as_array_mut().into_iter().flatten() {
        let mut old_n = h["oldStart"].as_u64().unwrap_or(1);
        let mut new_n = h["newStart"].as_u64().unwrap_or(1);
        for l in h["lines"].as_array_mut().into_iter().flatten() {
            let tokens = match l["type"].as_str() {
                Some("add") => {
                    new_n += 1;
                    new_tokens.get(new_n - 1)
                }
                Some("remove") => {
                    old_n += 1;
                    old_tokens.get(old_n - 1)
                }
                Some("context") => {
                    old_n += 1;
                    new_n += 1;
                    new_tokens.get(new_n - 1)
                }
                _ => None,
            };
            if let Some(t) = tokens {
                l["tokens"] = t;
            }
        }
    }
    file
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    fn ctx() -> Ctx {
        Ctx::for_home(temp_dir())
    }

    async fn shown(cwd: &str, compare: &Compare) -> Value {
        let snap = snapshot(cwd, cwd, compare, &ctx()).await;
        serde_json::from_str(&snap.0).unwrap()
    }

    #[test]
    fn parses_unified_diffs_like_typescript() {
        let text = "diff --git a/src/x.rs b/src/x.rs\nindex 1..2 100644\n--- a/src/x.rs\n+++ b/src/x.rs\n@@ -1,2 +1,3 @@ fn main\n fn a() {}\n-let x = 1;\n+let x = 2;\n+let y = 3;\n\\ No newline at end of file\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hi\n";
        let files = parse_diff(text);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["path"], "src/x.rs");
        assert_eq!(files[0]["additions"], 2);
        assert_eq!(files[0]["deletions"], 1);
        let hunk = &files[0]["hunks"][0];
        assert_eq!(
            hunk["lines"][0],
            json!({"type":"header","content":"@@ -1,2 +1,3 @@"})
        );
        assert_eq!(hunk["oldCount"], 2);
        assert_eq!(hunk["lines"].as_array().unwrap().len(), 5);
        assert_eq!(files[1]["isNew"], true);
        assert_eq!(files[1]["hunks"][0]["oldStart"], 0);
        assert_eq!(files[1]["hunks"][0]["newCount"], 1);
    }

    #[test]
    fn numstat_rename_paths() {
        assert_eq!(normalize_numstat_path("src/{a => b}/x.rs"), "src/b/x.rs");
        assert_eq!(normalize_numstat_path("old.rs => new.rs"), "new.rs");
        assert_eq!(normalize_numstat_path("plain.rs"), "plain.rs");
    }

    #[tokio::test]
    async fn uncommitted_diff_has_tracked_untracked_and_binary_files() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(repo.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
        let compare = Compare::parse(&json!({"mode":"uncommitted"})).unwrap();
        let snap = shown(cwd, &compare).await;
        assert_eq!(snap["error"], Value::Null, "{snap}");
        let files = snap["files"].as_array().unwrap();
        let paths: Vec<_> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["a.txt", "blob.bin", "main.rs"]);
        assert_eq!(files[0]["status"], "ok");
        assert_eq!(files[0]["additions"], 2);
        assert_eq!(files[0]["deletions"], 1);
        assert_eq!(files[1]["status"], "binary");
        assert_eq!(files[2]["isNew"], true);
        let line = &files[2]["hunks"][0]["lines"][1];
        assert_eq!(line["content"], "fn main() {}");
        assert_eq!(line["tokens"][0], json!({"text":"fn","style":"keyword"}));
    }

    #[tokio::test]
    async fn files_with_non_english_names_keep_their_names_and_contents() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        std::fs::write(repo.join("é.txt"), "one\n").unwrap();
        std::fs::write(repo.join("old 測試.txt"), "same\nfile\nhere\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "names"]);
        std::fs::write(repo.join("é.txt"), "one\ntwo\n").unwrap();
        std::fs::write(repo.join("новый.txt"), "new\n").unwrap();
        sh(&repo, &["mv", "old 測試.txt", "🐸 測試.txt"]);
        let compare = Compare::parse(&json!({"mode":"uncommitted"})).unwrap();
        let snap = shown(cwd, &compare).await;
        assert_eq!(snap["error"], Value::Null, "{snap}");
        let file = |path: &str| {
            let files = snap["files"].as_array().unwrap();
            let found = files.iter().find(|f| f["path"] == path);
            found.unwrap_or_else(|| panic!("no {path}: {snap}")).clone()
        };
        for path in ["é.txt", "новый.txt"] {
            let file = file(path);
            assert_eq!(file["additions"], 1, "{file}");
            assert_eq!(file["hunks"].as_array().unwrap().len(), 1, "{file}");
        }
        assert_eq!(file("🐸 測試.txt")["status"], "ok");
    }

    #[tokio::test]
    async fn base_diff_shows_branch_work_only() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "feat"]);
        std::fs::write(repo.join("f.txt"), "f\n").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "f"]);
        std::fs::write(repo.join("dirty.txt"), "not committed\n").unwrap();
        let compare = Compare::parse(&json!({"mode":"base","baseRef":"main"})).unwrap();
        let snap = shown(cwd, &compare).await;
        let files = snap["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{snap}");
        assert_eq!(files[0]["path"], "f.txt");
    }

    /// Regression: an edit rebuilt the whole diff, 20 MB of it, only to find it the same.
    #[tokio::test]
    async fn an_edit_does_not_rebuild_the_diff_of_committed_work() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        sh(&repo, &["checkout", "-qb", "feat"]);
        let print = |mode: &'static str| async move {
            let compare = Compare::parse(&json!({"mode":mode,"baseRef":"main"})).unwrap();
            change_fingerprint(cwd, &compare, &ctx()).await
        };
        let (base, dirty) = (print("base").await, print("uncommitted").await);
        std::fs::write(repo.join("a.txt"), "edited\n").unwrap();
        assert_eq!(print("base").await, base);
        assert_ne!(print("uncommitted").await, dirty);
        sh(&repo, &["commit", "-qam", "edit"]);
        assert_ne!(print("base").await, base);
    }

    #[test]
    fn a_payload_is_written_as_the_values_would_be() {
        let snap = Snapshot::new(
            "/a \"b\"",
            &["{\"path\":\"x\"}".into(), "{}".into()],
            json!({"error":null}),
        );
        let frame =
            super::super::written(snap.frame("k", json!({"subscriptionId":"s","requestId":"r"})));
        let payload = json!({"cwd":"/a \"b\"","files":[{"path":"x"},{}],"error":null,"subscriptionId":"s","requestId":"r"});
        assert_eq!(frame, super::super::envelope("k", payload).to_string());
        assert_eq!(
            without_hunks("{\"path\":\"x\",\"hunks\":[{\"lines\":[1]}],\"status\":\"ok\"}"),
            json!({"path":"x","status":"ok"})
        );
    }

    /// Regression (WSP-27): content that reads like a header is shown and counted.
    #[test]
    fn content_that_reads_like_a_header_stays_in_the_diff() {
        let text = "diff --git a/q.sql b/q.sql\nindex 1..2 100644\n--- a/q.sql\n+++ b/q.sql\n\
            @@ -1,3 +1,3 @@\n--- header comment\n--- /dev/null\n+++ b/other.sql\n\
            +++ /dev/null\n+new file mode\n select 1;\n";
        let file = &parse_diff(text)[0];
        assert_eq!(file["path"], "q.sql");
        assert_eq!(
            (&file["isNew"], &file["isDeleted"]),
            (&json!(false), &json!(false))
        );
        assert_eq!(
            (&file["additions"], &file["deletions"]),
            (&json!(3), &json!(2))
        );
        assert_eq!(
            file["hunks"][0]["lines"][1],
            json!({ "type": "remove", "content": "-- header comment" })
        );
        let added = "diff --git a/n b/n\nnew file mode 100644\nindex 0..1\n--- /dev/null\n\
            +++ b/n\n@@ -0,0 +1 @@\n+x\n";
        assert_eq!(parse_diff(added)[0]["isNew"], true);
    }

    /// Regression (WSP-26): files written while the first snapshot is made show up.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn edits_during_the_first_snapshot_arrive() {
        let repo = temp_repo();
        for i in 0..300 {
            std::fs::write(repo.join(format!("f{i}.txt")), "x\n").unwrap();
        }
        let subs = Subscriptions::default();
        let (tx, mut rx) = mpsc::channel(8);
        let msg = json!({"type":"subscribe_checkout_diff_request","subscriptionId":"s1",
            "cwd":repo.to_str().unwrap(),"compare":{"mode":"uncommitted"},"requestId":"r"});
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = tokio::spawn({
            let (repo, done) = (repo.clone(), done.clone());
            async move {
                let mut n = 0;
                while n < 25 && !done.load(std::sync::atomic::Ordering::SeqCst) {
                    std::fs::write(repo.join(format!("late{n}.txt")), "x\n").unwrap();
                    n += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                n
            }
        });
        let out = handle(&msg, &ctx(), &subs.arrived(&msg), tx).await.unwrap();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let expected = 300 + writer.await.unwrap();
        let mut seen = read(&out.reply)["message"]["payload"]["files"]
            .as_array()
            .unwrap()
            .len();
        while seen < expected {
            let update = tokio::time::timeout(Duration::from_secs(60), rx.recv())
                .await
                .expect("the late files arrive")
                .unwrap();
            seen = read(&update)["message"]["payload"]["files"]
                .as_array()
                .unwrap()
                .len();
        }
        subs.close_all();
    }

    /// The requests of a connection are answered from separate tasks, in any order.
    #[tokio::test]
    async fn a_subscription_closed_or_replaced_before_its_first_snapshot_does_not_start() {
        let repo = temp_repo();
        let subs = Subscriptions::default();
        let (tx, _rx) = mpsc::channel(8);
        let msg = json!({"type":"subscribe_checkout_diff_request","subscriptionId":"s1",
            "cwd":repo.to_str().unwrap(),"compare":{"mode":"uncommitted"},"requestId":"r"});
        let unsub = json!({"type":"unsubscribe_checkout_diff_request","subscriptionId":"s1"});
        let answer = |message: Value, turn: Subscriptions| {
            let tx = tx.clone();
            async move { handle(&message, &ctx(), &turn, tx).await }
        };

        let first = subs.arrived(&msg);
        let closed = subs.arrived(&unsub);
        assert!(answer(unsub.clone(), closed).await.is_none());
        assert!(answer(msg.clone(), first).await.is_none());
        assert_eq!(subs.len(), 0);

        let (first, second) = (subs.arrived(&msg), subs.arrived(&msg));
        assert!(answer(msg.clone(), second).await.is_some());
        assert!(answer(msg.clone(), first).await.is_none());
        assert_eq!(subs.len(), 1);

        let pending = subs.arrived(&msg);
        subs.close_all();
        assert!(answer(msg, pending).await.is_none());
        assert_eq!(subs.len(), 0);
    }

    #[tokio::test]
    async fn subscription_pushes_updates_and_stops_on_unsubscribe() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        let subs = Subscriptions::default();
        let (tx, mut rx) = mpsc::channel(8);
        let msg = json!({"type":"subscribe_checkout_diff_request","subscriptionId":"s1","cwd":cwd,
                         "compare":{"mode":"uncommitted"},"requestId":"r"});
        assert!(claims(&msg));
        let out = handle(&msg, &ctx(), &subs.arrived(&msg), tx.clone())
            .await
            .unwrap();
        assert_eq!(
            read(&out.reply)["message"]["type"],
            "subscribe_checkout_diff_response"
        );
        assert_eq!(read(&out.reply)["message"]["payload"]["files"], json!([]));
        assert_eq!(
            read(&out.reply)["message"]["payload"]["subscriptionId"],
            "s1"
        );
        assert_eq!(subs.len(), 1);

        std::fs::write(repo.join("a.txt"), "edited\n").unwrap();
        // The watch makes this prompt: well inside a second.
        let update = tokio::time::timeout(Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let update = read(&update);
        assert_eq!(update["message"]["type"], "checkout_diff_update");
        assert_eq!(update["message"]["payload"]["subscriptionId"], "s1");
        assert_eq!(update["message"]["payload"]["files"][0]["path"], "a.txt");

        // Editing the same dirty file again is still seen (mtime/size in the fingerprint).
        std::fs::write(repo.join("a.txt"), "edited twice, longer\n").unwrap();
        let update = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let update = read(&update);
        assert_eq!(
            update["message"]["payload"]["files"][0]["hunks"][0]["lines"][2]["content"],
            "edited twice, longer"
        );

        let unsub = json!({"type":"unsubscribe_checkout_diff_request","subscriptionId":"s1"});
        assert!(claims(&unsub));
        assert!(handle(&unsub, &ctx(), &subs.arrived(&unsub), tx)
            .await
            .is_none());
        assert_eq!(subs.len(), 0);
        std::fs::write(repo.join("a.txt"), "after unsubscribe\n").unwrap();
        let after = tokio::time::timeout(POLL_INTERVAL * 3, rx.recv()).await;
        assert!(
            !matches!(after, Ok(Some(_))),
            "no updates after unsubscribe: {after:?}"
        );
    }
}
