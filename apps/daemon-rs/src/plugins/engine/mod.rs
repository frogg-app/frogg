//! The embedded JS engine for daemon plugins (QuickJS via `rquickjs`), replacing the Node plugin
//! host (`plugin-host.js`) for plugins it can run. Each plugin gets its own QuickJS runtime on its
//! own thread; `prelude.js` is the port of `runtime.ts` that builds the same capability-gated
//! `ctx`. The engine only resolves relative imports inside the plugin's directory: a plugin that
//! imports `node:*` or a bare package, or touches a Node global at load time, activates as
//! [`Activation::NeedsNode`] and the service hands it to the Node host instead.
//!
//! Host calls (`agents.dispatch`, `workspaces.snapshot`, `settings.*`, ...) leave the engine as
//! [`Outbound::Call`] and are answered by the owner with `{ result }` or `{ error }`.

use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rquickjs::loader::{ImportAttributes, Loader, Resolver, ScriptLoader};
use rquickjs::{Context, Ctx, Function, Module, Runtime};
use serde_json::{json, Value};
use tokio::sync::{mpsc as tmpsc, oneshot};

const PRELUDE: &str = include_str!("prelude.js");
/// A plugin may hold this much JS heap.
const MEMORY_LIMIT: usize = 512 * 1024 * 1024;
/// One synchronous slice of plugin code (a callback, a module body) may run this long.
const SLICE_BUDGET: Duration = Duration::from_secs(10);
const NEEDS_NODE: &str = "FROGG_NEEDS_NODE";

/// What the engine needs to run one plugin.
#[derive(Debug, Clone)]
pub struct EngineSpec {
    pub manifest: Value,
    pub root_dir: PathBuf,
    pub data_dir: PathBuf,
    pub dev: bool,
    pub granted: Vec<String>,
    pub remote_control: bool,
    pub host_version: String,
    pub features: Vec<String>,
    /// `bridge::availability`: `{ agents, workspaces, todos, speech: { stt, tts } }`.
    pub availability: Value,
    pub activate_timeout: Duration,
    pub rpc_timeout: Duration,
}

/// What the plugin asks of its owner.
#[derive(Debug)]
pub enum Outbound {
    /// A host call; answer `{ result }` or `{ error: { code, message } }`.
    Call {
        method: String,
        params: Value,
        reply: CallReply,
    },
    Notify {
        message: String,
        level: String,
    },
    Event {
        event: String,
        data: Value,
    },
    Badges(Value),
    Notices(Value),
    RefreshPanel(String),
    /// A line for the plugin's Logs tab; `plugin` is false for host lines about it.
    Log {
        level: String,
        message: String,
        detail: Value,
        plugin: bool,
    },
    Audit(Value),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Activation {
    Active,
    /// No `entry.daemon`: nothing to run.
    Inactive,
    Error(String),
    /// The plugin needs Node (an unsupported import or a Node global); run it in the Node host.
    NeedsNode(String),
}

/// A plugin error as `{ code, message }`, the shape `toPluginError` gives.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineError {
    pub code: String,
    pub message: String,
}

impl EngineError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Answers one host call; dropping it unanswered fails the call.
#[derive(Debug)]
pub struct CallReply {
    id: Value,
    tx: Option<mpsc::Sender<Cmd>>,
}

impl CallReply {
    pub fn send(mut self, reply: Value) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Cmd::Recv(
                "settle",
                json!({ "id": self.id, "reply": reply }),
                None,
            ));
        }
    }
}

impl Drop for CallReply {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let reply = json!({ "error": { "code": "not_active", "message": "The plugin service stopped" } });
            let _ = tx.send(Cmd::Recv(
                "settle",
                json!({ "id": self.id, "reply": reply }),
                None,
            ));
        }
    }
}

enum Cmd {
    Recv(&'static str, Value, Option<oneshot::Sender<Value>>),
    Stop,
}

/// A running plugin. Dropping it stops the engine thread.
pub struct PluginEngine {
    tx: mpsc::Sender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PluginEngine {
    pub fn spawn(spec: EngineSpec, out: tmpsc::UnboundedSender<Outbound>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let self_tx = tx.clone();
        let id = spec
            .manifest
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("plugin")
            .to_string();
        let thread = std::thread::Builder::new()
            .name(format!("plugin:{id}"))
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                if let Err(e) = run(spec, rx, self_tx, out) {
                    tracing::warn!(plugin = %id, error = %e, "plugin engine failed");
                }
            })?;
        Ok(Self {
            tx,
            thread: Some(thread),
        })
    }

    async fn request(&self, kind: &'static str, body: Value) -> Result<Value, EngineError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Cmd::Recv(kind, body, Some(reply)))
            .map_err(|_| EngineError::new("not_active", "The plugin engine stopped"))?;
        let r = rx
            .await
            .map_err(|_| EngineError::new("not_active", "The plugin engine stopped"))?;
        if r.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(r.get("value").cloned().unwrap_or(Value::Null))
        } else {
            Err(EngineError::new(
                r.get("code").and_then(Value::as_str).unwrap_or("internal"),
                r.get("message").and_then(Value::as_str).unwrap_or("failed"),
            ))
        }
    }

    pub async fn activate(&self) -> Activation {
        match self.request("activate", json!({})).await {
            Ok(v) => {
                let error = v
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                match v.get("status").and_then(Value::as_str) {
                    Some("active") => Activation::Active,
                    Some("inactive") => Activation::Inactive,
                    Some("needs_node") => Activation::NeedsNode(error),
                    _ => Activation::Error(error),
                }
            }
            Err(e) => Activation::Error(e.message),
        }
    }

    /// `runtime.call`: a plugin RPC method, with the JSON result.
    pub async fn call(
        &self,
        method: &str,
        params: Value,
        context: Value,
    ) -> Result<Value, EngineError> {
        self.request(
            "call",
            json!({ "method": method, "params": params, "context": context }),
        )
        .await
    }

    pub async fn deactivate(&self) {
        let _ = self.request("deactivate", json!({})).await;
    }

    /// `{ status, badges }` as the runtime sees them.
    pub async fn status(&self) -> Result<Value, EngineError> {
        self.request("status", json!({})).await
    }

    /// A front notification for the plugin's listeners: `agents.frame`, `todos.change`,
    /// `attention`, `settings.change`.
    pub fn push(&self, method: &str, params: Value) {
        let _ = self.tx.send(Cmd::Recv(
            "push",
            json!({ "method": method, "params": params }),
            None,
        ));
    }

    pub fn set_remote_control(&self, enabled: bool) {
        let _ = self.tx.send(Cmd::Recv(
            "remote_control",
            json!({ "enabled": enabled }),
            None,
        ));
    }
}

impl Drop for PluginEngine {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(t) = self.thread.take() {
            // Never block a runtime worker on a plugin stuck in native code; it is interrupted
            // by the slice budget and exits on its own.
            drop(t);
        }
    }
}

/// Resolves only relative specifiers that stay inside the plugin's directory.
struct PluginResolver {
    root: PathBuf,
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl Resolver for PluginResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let unsupported = || {
            rquickjs::Error::new_resolving_message(
                base,
                name,
                format!("{NEEDS_NODE}: import \"{name}\" needs Node"),
            )
        };
        let path = if name.starts_with("./") || name.starts_with("../") {
            let dir = Path::new(base).parent().unwrap_or(&self.root);
            normalize(&dir.join(name))
        } else if Path::new(name).is_absolute() {
            normalize(Path::new(name))
        } else {
            return Err(unsupported());
        };
        if !path.starts_with(&self.root) {
            return Err(rquickjs::Error::new_resolving_message(
                base,
                name,
                "imports must stay inside the plugin directory",
            ));
        }
        // ESM in Node needs full paths, but bundlers sometimes leave extensionless imports.
        let path = if path.extension().is_none() && !path.exists() {
            path.with_extension("js")
        } else {
            path
        };
        Ok(path.to_string_lossy().into_owned())
    }
}

/// JSON modules are not part of the plugin contract; `.js`, `.mjs` and `.cjs`-free ESM only.
struct PluginLoader(ScriptLoader);

impl Loader for PluginLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js>> {
        if name.ends_with(".cjs") || name.ends_with(".node") {
            return Err(rquickjs::Error::new_loading_message(
                name,
                format!("{NEEDS_NODE}: {name} is not an ES module"),
            ));
        }
        self.0.load(ctx, name, attributes)
    }
}

#[derive(PartialEq, Eq)]
struct TimerAt(Instant, u64, u64);

impl Ord for TimerAt {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // Earliest first out of a max-heap; ties by insertion order.
        other.0.cmp(&self.0).then(other.2.cmp(&self.2))
    }
}
impl PartialOrd for TimerAt {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Default)]
struct State {
    timers: BinaryHeap<TimerAt>,
    /// Live timer ids and their generation, so a re-armed or cleared timer drops stale entries.
    live: HashMap<u64, u64>,
    order: u64,
    replies: HashMap<u64, oneshot::Sender<Value>>,
}

fn run(
    spec: EngineSpec,
    rx: mpsc::Receiver<Cmd>,
    self_tx: mpsc::Sender<Cmd>,
    out: tmpsc::UnboundedSender<Outbound>,
) -> Result<(), String> {
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(MEMORY_LIMIT);
    rt.set_max_stack_size(4 * 1024 * 1024);
    let slice_start: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
    {
        let slice_start = slice_start.clone();
        rt.set_interrupt_handler(Some(Box::new(move || {
            slice_start
                .borrow()
                .is_some_and(|at| at.elapsed() > SLICE_BUDGET)
        })));
    }
    let root = normalize(&spec.root_dir);
    rt.set_loader(
        PluginResolver { root: root.clone() },
        PluginLoader(
            ScriptLoader::default()
                .with_extension("mjs")
                .with_extension("js"),
        ),
    );
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    let state = Rc::new(RefCell::new(State::default()));
    let next_rid = std::cell::Cell::new(1u64);

    let entry = spec
        .manifest
        .pointer("/entry/daemon")
        .and_then(Value::as_str)
        .map(|e| normalize(&root.join(e)));
    let entry_ok = entry.as_ref().map(|e| e.starts_with(&root) && e != &root);
    let init = json!({
        "manifest": spec.manifest,
        "dataDir": spec.data_dir.to_string_lossy(),
        "dev": spec.dev,
        "granted": spec.granted,
        "remoteControl": spec.remote_control,
        "hostVersion": spec.host_version,
        "features": spec.features,
        "availability": spec.availability,
        "activateTimeoutMs": spec.activate_timeout.as_millis() as u64,
        "rpcTimeoutMs": spec.rpc_timeout.as_millis() as u64,
        "entryPath": entry.as_ref().map(|e| e.to_string_lossy().into_owned()),
    });

    ctx.with(|ctx| -> Result<(), String> {
        let globals = ctx.globals();
        let st = state.clone();
        let tx = out.clone();
        let wake = self_tx.clone();
        let out_fn = Function::new(ctx.clone(), move |kind: String, body: String| {
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            outbound(&st, &tx, &wake, &kind, v);
        })
        .map_err(|e| e.to_string())?;
        globals
            .set("__frogg_out", out_fn)
            .map_err(|e| e.to_string())?;
        let sync_fn = Function::new(ctx.clone(), move |kind: String, body: String| -> String {
            let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            match kind.as_str() {
                "uuid" => uuid::Uuid::new_v4().to_string(),
                "b64utf8" => {
                    use base64::Engine;
                    base64::engine::general_purpose::STANDARD
                        .decode(v.as_str().unwrap_or(""))
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default()
                }
                _ => String::new(),
            }
        })
        .map_err(|e| e.to_string())?;
        globals
            .set("__frogg_sync", sync_fn)
            .map_err(|e| e.to_string())?;
        Module::evaluate(ctx.clone(), "frogg:prelude", PRELUDE)
            .and_then(|p| p.finish::<()>())
            .map_err(|e| js_error(&ctx, e))?;
        Ok(())
    })?;
    let _ = std::fs::create_dir_all(&spec.data_dir);

    let deliver = |kind: &str, body: &Value| {
        *slice_start.borrow_mut() = Some(Instant::now());
        ctx.with(|ctx| {
            let recv: rquickjs::Result<Function> = ctx
                .globals()
                .get::<_, rquickjs::Object>("__frogg")
                .and_then(|o| o.get("recv"));
            if let Ok(recv) = recv {
                if let Err(e) = recv.call::<_, ()>((kind, body.to_string())) {
                    let message = js_error(&ctx, e);
                    let _ = out.send(Outbound::Log {
                        level: "error".into(),
                        message: format!("plugin engine: {message}"),
                        detail: Value::Null,
                        plugin: false,
                    });
                }
            }
        });
        *slice_start.borrow_mut() = None;
    };
    deliver("init", &init);

    loop {
        // Drain the microtask queue (promise reactions, module evaluation).
        *slice_start.borrow_mut() = Some(Instant::now());
        loop {
            match ctx.with(|ctx| run_pending_job(&ctx)) {
                Ok(true) => {
                    *slice_start.borrow_mut() = Some(Instant::now());
                }
                Ok(false) => break,
                Err(message) => {
                    let _ = out.send(Outbound::Log {
                        level: "warn".into(),
                        message: format!("plugin job failed: {message}"),
                        detail: Value::Null,
                        plugin: false,
                    });
                }
            }
        }
        *slice_start.borrow_mut() = None;

        // Fire due timers.
        let now = Instant::now();
        let due: Vec<u64> = {
            let mut s = state.borrow_mut();
            let mut due = Vec::new();
            while s.timers.peek().is_some_and(|t| t.0 <= now) {
                let TimerAt(_, id, generation) = s.timers.pop().unwrap();
                if s.live.get(&id) == Some(&generation) {
                    s.live.remove(&id);
                    due.push(id);
                }
            }
            due
        };
        if !due.is_empty() {
            for id in due {
                deliver("timer", &json!({ "id": id }));
            }
            continue;
        }

        let wait = state
            .borrow()
            .timers
            .peek()
            .map(|t| t.0.saturating_duration_since(Instant::now()));
        let cmd = match wait {
            Some(w) => match rx.recv_timeout(w) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        match cmd {
            Cmd::Stop => break,
            Cmd::Recv(kind, mut body, reply) => {
                if let Some(reply) = reply {
                    let rid = next_rid.get();
                    next_rid.set(rid + 1);
                    if kind == "activate" && entry_ok == Some(false) {
                        let _ = reply.send(json!({ "ok": true, "value": {
                            "status": "error", "error": "entry.daemon escapes the plugin directory" } }));
                        continue;
                    }
                    state.borrow_mut().replies.insert(rid, reply);
                    body["rid"] = json!(rid);
                }
                deliver(kind, &body);
            }
        }
    }
    Ok(())
}

fn outbound(
    state: &Rc<RefCell<State>>,
    out: &tmpsc::UnboundedSender<Outbound>,
    wake: &mpsc::Sender<Cmd>,
    kind: &str,
    v: Value,
) {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match kind {
        "reply" => {
            let rid = v.get("rid").and_then(Value::as_u64).unwrap_or(0);
            if let Some(tx) = state.borrow_mut().replies.remove(&rid) {
                let _ = tx.send(v);
            }
        }
        "timer" => {
            let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
            let ms = v.get("ms").and_then(Value::as_u64).unwrap_or(0);
            let mut st = state.borrow_mut();
            st.order += 1;
            let generation = st.order;
            st.live.insert(id, generation);
            st.timers.push(TimerAt(
                Instant::now() + Duration::from_millis(ms),
                id,
                generation,
            ));
        }
        "clear_timer" => {
            let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
            state.borrow_mut().live.remove(&id);
        }
        "call" => {
            let reply = CallReply {
                id: v.get("id").cloned().unwrap_or(Value::Null),
                tx: Some(wake.clone()),
            };
            // A closed owner drops the reply, which fails the call.
            let _ = out.send(Outbound::Call {
                method: s("method"),
                params: v.get("params").cloned().unwrap_or(Value::Null),
                reply,
            });
        }
        "notify" => {
            let _ = out.send(Outbound::Notify {
                message: s("message"),
                level: s("level"),
            });
        }
        "event" => {
            let _ = out.send(Outbound::Event {
                event: s("event"),
                data: v.get("data").cloned().unwrap_or(Value::Null),
            });
        }
        "badges" => {
            let _ = out.send(Outbound::Badges(v));
        }
        "notices" => {
            let _ = out.send(Outbound::Notices(v));
        }
        "refresh_panel" => {
            let _ = out.send(Outbound::RefreshPanel(s("panelId")));
        }
        "log" | "plugin_log" => {
            let _ = out.send(Outbound::Log {
                level: s("level"),
                message: s("message"),
                detail: v.get("detail").cloned().unwrap_or(Value::Null),
                plugin: kind == "plugin_log",
            });
        }
        "audit" => {
            let _ = out.send(Outbound::Audit(v));
        }
        _ => {}
    }
}

/// Runs one queued job: `Ok(false)` when the queue is empty, `Err` with the message when it threw.
/// rquickjs only drains the whole queue at once, which would put every job in one interrupt slice.
fn run_pending_job(ctx: &Ctx<'_>) -> Result<bool, String> {
    let mut job_ctx = std::ptr::null_mut();
    // SAFETY: `ctx` is live and holds the runtime lock; `job_ctx` is borrowed and never read.
    let ran = unsafe {
        let rt = rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        rquickjs::qjs::JS_ExecutePendingJob(rt, &mut job_ctx)
    };
    if ran < 0 {
        return Err(js_error(ctx, rquickjs::Error::Exception));
    }
    Ok(ran > 0)
}

/// The pending exception's message (and stack), for logs and activation errors.
fn js_error(ctx: &Ctx<'_>, e: rquickjs::Error) -> String {
    if !matches!(e, rquickjs::Error::Exception) {
        return e.to_string();
    }
    let v = ctx.catch();
    if let Some(ex) = v.as_exception() {
        let msg = ex.message().unwrap_or_default();
        match ex.stack() {
            Some(stack) if !stack.is_empty() => format!("{msg}\n{stack}"),
            _ => msg,
        }
    } else {
        format!("{v:?}")
    }
}

#[cfg(test)]
mod tests;
