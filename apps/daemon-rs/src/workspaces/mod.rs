//! Native workspace/checkout RPCs (phase 3 of the full port), opt-in via
//! `FROGG_RS_NATIVE_WORKSPACES`. Each submodule ports one TS area and shells out
//! to `git`/`gh` the way the TS daemon does.
//!
//! Node still owns the workspace git cache and `workspace_update` fan-out. After a native mutation the caller sends Node an
//! internal `checkout_refresh_request` for each touched cwd (`Outcome::refresh`),
//! which does what `notifyGitMutation` + `scheduleDiffRefresh` do in TS.

pub mod archive;
pub mod archive_bundle;
pub mod archive_disk;
pub mod archive_policy;
pub mod archive_view;
pub mod archived_chats;
pub mod auto_name;
pub mod background_fetch;
pub mod branch_hygiene;
pub mod branches;
pub mod checkout;
pub mod commits;
pub mod create;
pub mod diff;
pub mod directory;
pub mod forge;
pub mod forgotten;
pub mod git;
pub mod git_guard;
pub mod git_limits;
pub mod git_metadata;
pub mod git_runtime;
pub(crate) mod host_counters;
pub mod https;
pub mod icons;
mod idle_builds;
pub mod labels;
pub mod merge_archive;
pub mod metadata;
pub mod owned_storage;
pub mod placement;
pub mod project_config;
pub mod project_import;
pub mod project_sync;
pub mod projects;
pub mod provision;
pub mod reconcile;
pub mod recovery;
pub mod registry;
pub mod runtime_env;
pub mod setup;
pub mod setup_queue;
pub mod setup_status;
pub mod stash;
pub mod storage;
pub mod streams;
mod tree_size;
pub mod watch;
pub mod worktree_create;
pub mod worktrees;

use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::mpsc;

/// The Rust client's pure-Rust highlighter; it emits `@frogg/highlight`'s roles.
#[path = "../../../client/render/src/highlight/mod.rs"]
#[allow(dead_code)]
mod highlight;

/// Per-connection state for the native workspace handlers. Dropping it (the
/// connection closed) stops the connection's diff subscriptions.
pub struct Session {
    diffs: diff::Subscriptions,
    /// Unsolicited envelopes for this client (`checkout_diff_update`).
    push: mpsc::Sender<Value>,
    /// The native agent manager (`FROGG_RS_NATIVE_AGENTS`), which writes commit
    /// messages and PR text the client left blank. None: Node writes them.
    generator: Option<Arc<crate::agents::Hub>>,
    /// This client's socket on the session channel (`x-frogg-front-conn`), so Node
    /// runs per-session work (descriptors, updates) in its session.
    conn: Option<String>,
    /// `clientActivity.focusedAgentId` from this connection's last `client_heartbeat`.
    focus: Arc<std::sync::Mutex<Option<String>>>,
}

/// What a handler task needs, owned so the task can be `'static`.
pub type HandleCtx = (
    diff::Subscriptions,
    mpsc::Sender<Value>,
    Option<Arc<crate::agents::Hub>>,
    Option<String>,
    // The focused agent id when the message arrived.
    Option<String>,
);

impl Session {
    pub fn new(push: mpsc::Sender<Value>) -> Self {
        Self {
            diffs: diff::Subscriptions::default(),
            push,
            generator: None,
            conn: None,
            focus: Arc::default(),
        }
    }

    /// Notes what the client focuses (`handleClientHeartbeat`); the heartbeat still
    /// goes on to Node.
    pub fn observe(&self, message: &Value) {
        if message.get("type").and_then(Value::as_str) != Some("client_heartbeat") {
            return;
        }
        let focused = message
            .get("focusedAgentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        *self.focus.lock().unwrap() = focused;
    }

    /// A Node frame on its way to this client: `project.update` gets the front's
    /// project sequence. `None`: forward it unchanged.
    pub fn outbound(&self, text: &str) -> Option<String> {
        project_sync::sequence_frame(self.conn.as_deref()?, text)
    }

    pub fn with_conn(mut self, conn: String) -> Self {
        self.conn = Some(conn);
        self
    }

    pub fn with_generator(mut self, generator: Option<Arc<crate::agents::Hub>>) -> Self {
        self.generator = generator;
        self
    }

    /// For `message`; called in the order messages arrive.
    pub fn handle_ctx(&self, message: &Value) -> HandleCtx {
        (
            self.diffs.arrived(message),
            self.push.clone(),
            self.generator.clone(),
            self.conn.clone(),
            self.focus.lock().unwrap().clone(),
        )
    }

    /// `claims`, plus commits/PRs without text when the native agent manager can write it.
    pub fn claims(&self, message: &Value) -> bool {
        claims(message)
            || (self.generator.is_some()
                && git_metadata::needs_text(message)
                && claims(&git_metadata::with_placeholder(message)))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.diffs.close_all();
        if let Some(conn) = &self.conn {
            project_sync::forget(conn);
            directory::forget(conn);
        }
    }
}

/// Prefix of the requestIds the front uses for its own upstream requests; replies
/// carrying it are dropped instead of relayed to the client.
pub const INTERNAL_REQUEST_PREFIX: &str = "rs-native:";

#[derive(Debug)]
pub struct Outcome {
    /// The full `session` envelope for the client, or its text (see [`written`]).
    pub reply: Value,
    /// Cwds whose git state changed; Node must refresh them.
    pub refresh: Vec<String>,
    /// The registry files changed; before the reply, Node reloads them and
    /// publishes the workspace updates (`registry::Registry::notify_node`).
    pub publish: bool,
    /// Envelopes for the client after the reply (causal `workspace_update`s).
    pub after: Vec<Value>,
}

impl Outcome {
    pub fn reply(kind: &str, payload: Value) -> Self {
        Self {
            reply: envelope(kind, payload),
            refresh: Vec::new(),
            publish: false,
            after: Vec::new(),
        }
    }
    pub fn publishing(mut self, changed: bool) -> Self {
        self.publish |= changed;
        self
    }
    pub fn refreshing(mut self, cwd: impl Into<String>) -> Self {
        self.refresh.push(cwd.into());
        self
    }
}

/// The text of a frame for the client. A big one comes already written out, as a string: as a
/// tree of values it takes many times the memory.
pub fn written(frame: Value) -> String {
    match frame {
        Value::String(text) => text,
        frame => frame.to_string(),
    }
}

pub fn envelope(kind: &str, payload: Value) -> Value {
    json!({ "type": "session", "message": { "type": kind, "payload": payload } })
}

/// The internal upstream frame that makes Node refresh `cwd` after a native mutation.
pub fn refresh_frame(cwd: &str) -> String {
    json!({ "type": "session", "message": {
        "type": "checkout_refresh_request",
        "cwd": cwd,
        "requestId": format!("{INTERNAL_REQUEST_PREFIX}{}", uuid::Uuid::new_v4()),
    }})
    .to_string()
}

/// True for an upstream frame answering one of our internal requests.
pub fn is_internal_reply(text: &str) -> bool {
    // Node serialises with JSON.stringify (no spaces), so a substring check is
    // exact enough and avoids parsing every upstream frame.
    text.contains(&format!("\"requestId\":\"{INTERNAL_REQUEST_PREFIX}"))
}

/// Whether this module answers the request. Malformed or unsupported requests
/// are not claimed, so Node answers them.
pub fn claims(message: &Value) -> bool {
    directory::claims(message).is_some()
        || stash::claims(message)
        || checkout::claims(message)
        || diff::claims(message)
        || branches::claims(message)
        || branch_hygiene::claims(message)
        || forgotten::claims(message)
        || commits::claims(message)
        || streams::claims(message)
        || worktrees::claims(message)
        || forge::claims(message)
        || forge::repo_search::claims(message)
        || forge::ci_watch::claims(message)
        || metadata::claims(message)
        || create::claims(message)
        || recovery::claims(message)
        || crate::scripts::rpc::claims(message)
        || archive::claims(message)
        || archive_view::claims(message)
        || projects::claims(message)
        || project_import::claims(message)
        || archived_chats::claims(message)
}

/// Registry-writing handlers' dependencies; None when this front does not own the registry.
fn archive_deps(
    generator: Option<Arc<crate::agents::Hub>>,
    conn: Option<String>,
) -> Option<archive::Deps> {
    Some(archive::Deps {
        registry: registry::global()?,
        ctx: git::Ctx::load(),
        hub: generator,
        conn,
    })
}

/// Answers a claimed message. None means no reply (unsubscribe has none).
pub async fn handle(
    message: &Value,
    (diffs, push, generator, conn, focus): HandleCtx,
) -> Option<Outcome> {
    if let Some(dir) = directory::claims(message) {
        // Replies through `push`, ahead of the updates that follow it on the same queue.
        dir.fetch(message, conn.as_deref().unwrap_or(""), &push)
            .await;
        return None;
    }
    if archive::claims(message) {
        return archive::handle(message, archive_deps(generator, conn)?).await;
    }
    if projects::claims(message) {
        return projects::handle(message, archive_deps(generator, conn)?).await;
    }
    if archived_chats::claims(message) {
        let message = message.clone();
        let home = git::Ctx::load().home;
        archived_chats::join_earlier(&message, &home, generator.as_ref()).await;
        return match tokio::task::spawn_blocking(move || archived_chats::handle(&message, &home))
            .await
        {
            Ok(outcome) => Some(outcome),
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(_) => None,
        };
    }
    if project_import::claims(message) {
        return project_import::handle(message, archive_deps(generator, conn)?).await;
    }
    if archive_view::claims(message) {
        return archive_view::handle(message, archive_deps(generator, conn)?).await;
    }
    let writes_text = git_metadata::needs_text(message)
        // No forge to open the PR on: say so rather than write its text first.
        && !(message["type"] == "checkout_pr_create_request"
            && forge::lacks_forge(message["cwd"].as_str().unwrap_or_default()).await);
    if let Some(hub) = generator.clone().filter(|_| writes_text) {
        let ctx = git::Ctx::load();
        let filled = match git_metadata::fill(message, &ctx, &hub, focus.as_deref()).await {
            Ok(filled) => filled,
            Err(reply) => return Some(reply),
        };
        return Box::pin(handle(&filled, (diffs, push, None, conn, focus))).await;
    }
    if recovery::claims(message) {
        let conn = create::Conn {
            push: Some(push),
            id: conn.unwrap_or_default(),
            hub: generator,
            focus: focus.clone(),
        };
        return recovery::handle(message, conn).await;
    }
    if create::claims(message) {
        let conn = create::Conn {
            push: Some(push),
            id: conn.unwrap_or_default(),
            hub: generator,
            focus: focus.clone(),
        };
        return create::handle(message, conn).await;
    }
    if commits::claims(message) {
        return commits::handle(message, &git::Ctx::load()).await;
    }
    if streams::claims(message) {
        return streams::handle(message).await;
    }
    if branches::claims(message) {
        return branches::handle(message).await;
    }
    if branch_hygiene::claims(message) {
        return branch_hygiene::handle(message, push).await;
    }
    if forgotten::claims(message) {
        return Some(forgotten::handle(message));
    }
    if worktrees::claims(message) {
        return worktrees::handle(message, &git::Ctx::load()).await;
    }
    if diff::claims(message) {
        return diff::handle(message, &git::Ctx::load(), &diffs, push).await;
    }
    if stash::claims(message) {
        return stash::handle(message).await;
    }
    if checkout::claims(message) {
        return checkout::handle(message, &git::Ctx::load()).await;
    }
    if metadata::claims(message) {
        let registry = registry::global()?;
        return metadata::handle(message, &registry).await;
    }
    if forge::ci_watch::claims(message) {
        return forge::ci_watch::handle(message, &diffs, push, forge::gh_bin()).await;
    }
    if forge::repo_search::claims(message) {
        return forge::repo_search::handle(message, &forge::gh_bin()).await;
    }
    if forge::claims(message) {
        return forge::handle(message, &git::Ctx::load(), &forge::gh_bin()).await;
    }
    if crate::scripts::rpc::claims(message) {
        return crate::scripts::rpc::handle(message).await;
    }
    None
}

/// Shared shape checks for `claims`.
pub(crate) fn has_str(message: &Value, key: &str) -> bool {
    message.get(key).is_some_and(Value::is_string)
}
pub(crate) fn opt_is(message: &Value, key: &str, check: fn(&Value) -> bool) -> bool {
    message.get(key).map_or(true, check)
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::Outcome;
    use serde_json::Value;
    use std::path::{Path, PathBuf};

    /// Writes an executable script a test then runs. `cp` makes the final file, so this process
    /// never holds it open for writing: a child another test forks meanwhile would inherit that
    /// handle, and running the script would fail with "Text file busy" (ETXTBSY).
    #[cfg(unix)]
    pub fn write_script(path: &Path, body: impl AsRef<[u8]>) {
        use std::os::unix::fs::PermissionsExt;
        let mut draft = path.as_os_str().to_owned();
        draft.push(".draft");
        let draft = PathBuf::from(draft);
        std::fs::write(&draft, body).unwrap();
        std::fs::set_permissions(&draft, std::fs::Permissions::from_mode(0o755)).unwrap();
        let copied = std::process::Command::new("cp")
            .args(["-p".as_ref(), draft.as_os_str(), path.as_os_str()])
            .status()
            .unwrap();
        assert!(copied.success());
        std::fs::remove_file(&draft).unwrap();
    }

    pub fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-p3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn sh_out(cwd: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn sh(cwd: &Path, args: &[&str]) {
        sh_out(cwd, args);
    }

    pub fn configure(repo: &Path) {
        sh(repo, &["config", "user.name", "t"]);
        sh(repo, &["config", "user.email", "t@t"]);
    }

    /// A repo on `main` with one commit of `a.txt`.
    pub fn temp_repo() -> PathBuf {
        let dir = temp_dir().join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        sh(&dir, &["init", "-q", "-b", "main"]);
        configure(&dir);
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        sh(&dir, &["add", "."]);
        sh(&dir, &["commit", "-qm", "init"]);
        dir
    }

    pub fn head_branch(repo: &Path) -> String {
        sh_out(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
    }

    pub fn payload(outcome: &Outcome) -> &Value {
        &outcome.reply["message"]["payload"]
    }

    /// A frame as the client reads it.
    pub fn read(frame: &Value) -> Value {
        serde_json::from_str(&super::written(frame.clone())).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeats_set_the_focused_agent_for_later_handlers() {
        let (tx, _rx) = mpsc::channel(1);
        let s = Session::new(tx);
        assert_eq!(s.handle_ctx(&Value::Null).4, None);
        s.observe(&json!({"type":"client_heartbeat","focusedAgentId":" a1 ","appVisible":true}));
        assert_eq!(s.handle_ctx(&Value::Null).4.as_deref(), Some("a1"));
        s.observe(&json!({"type":"fetch_agents_request","focusedAgentId":"x"}));
        assert_eq!(s.handle_ctx(&Value::Null).4.as_deref(), Some("a1"));
        s.observe(&json!({"type":"client_heartbeat","focusedAgentId":null}));
        assert_eq!(s.handle_ctx(&Value::Null).4, None);
    }

    #[test]
    fn refresh_frames_round_trip_as_internal() {
        let frame: Value = serde_json::from_str(&refresh_frame("/repo")).unwrap();
        assert_eq!(frame["message"]["type"], "checkout_refresh_request");
        assert_eq!(frame["message"]["cwd"], "/repo");
        let request_id = frame["message"]["requestId"].as_str().unwrap();
        // Node's reply, as JSON.stringify writes it.
        let reply = json!({"type":"session","message":{"type":"checkout.refresh.response",
            "payload":{"cwd":"/repo","success":true,"error":null,"requestId":request_id}}});
        assert!(is_internal_reply(&reply.to_string()));
        let client = json!({"type":"session","message":{"type":"checkout.refresh.response",
            "payload":{"requestId":"client-1"}}});
        assert!(!is_internal_reply(&client.to_string()));
    }
}
