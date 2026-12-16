//! Deferred jobs and message receipts (`deferred-jobs.ts`, `message-receipts.ts`).
//!
//! Jobs persist to `$FROGG_HOME/companion/jobs.json` as Node writes them: one compact JSON
//! array, each job's keys in the order Node's spreads produce them, through `<file>.tmp` with
//! mode 0600. Jobs are held as JSON objects so a file Node wrote round-trips unchanged.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};
use tokio::sync::broadcast;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// `CompanionDeferredJobRunner`: the request in, the subagent's paragraph out.
pub type Runner = Arc<dyn Fn(Value) -> BoxFut<Result<String, String>> + Send + Sync>;
/// A tool's own dispatch, handed the job id (agent jobs).
pub type Dispatch = Box<dyn FnOnce(String) -> BoxFut<Result<(), String>> + Send>;

const RESTART_SUMMARY: &str =
    "The daemon restarted before this job could be reconciled. It was not repeated.";

/// `<file>.tmp` then rename, mode 0600 (`persist` / `CompanionMessageReceipts.add`).
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    {
        use std::io::Write;
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
    }
    std::fs::rename(&temp, path)
}

fn str_of<'a>(job: &'a Value, key: &str) -> Option<&'a str> {
    job.get(key).and_then(Value::as_str)
}

pub fn status(job: &Value) -> &str {
    str_of(job, "status").unwrap_or("running")
}

/// The persisted shape Node's zod schema accepts.
fn valid(job: &Value) -> bool {
    let s = |k: &str| job.get(k).is_some_and(Value::is_string);
    let opt = |k: &str, check: fn(&Value) -> bool| job.get(k).is_none_or(check);
    let nullable_str = |k: &str| job.get(k).is_some_and(|v| v.is_string() || v.is_null());
    s("jobId")
        && ["think", "read_timeline", "research", "agent"]
            .contains(&str_of(job, "kind").unwrap_or(""))
        && s("label")
        && s("question")
        && nullable_str("agentId")
        && opt("workspaceId", Value::is_string)
        && opt("conversationId", Value::is_string)
        && opt("announced", Value::is_boolean)
        && opt("dispatched", Value::is_boolean)
        && ["running", "succeeded", "failed"].contains(&status(job))
        && nullable_str("summary")
        && s("startedAt")
        && nullable_str("settledAt")
}

pub struct Jobs {
    path: Option<PathBuf>,
    runner: Runner,
    jobs: Mutex<Map<String, Value>>,
    tx: broadcast::Sender<Value>,
    now: Box<dyn Fn() -> String + Send + Sync>,
    ids: Box<dyn Fn() -> String + Send + Sync>,
}

impl Jobs {
    pub fn load(path: Option<PathBuf>, runner: Runner) -> Arc<Self> {
        Self::with_clock(
            path,
            runner,
            Box::new(super::now_iso),
            Box::new(|| uuid::Uuid::new_v4().to_string()),
        )
    }

    pub fn with_clock(
        path: Option<PathBuf>,
        runner: Runner,
        now: Box<dyn Fn() -> String + Send + Sync>,
        ids: Box<dyn Fn() -> String + Send + Sync>,
    ) -> Arc<Self> {
        let mut jobs = Map::new();
        let raw = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        if let Some(raw) = raw {
            match serde_json::from_str::<Vec<Value>>(&raw) {
                Ok(list) if list.iter().all(valid) => {
                    for mut job in list {
                        let orphaned = status(&job) == "running"
                            && (str_of(&job, "kind") != Some("agent")
                                || str_of(&job, "agentId").is_none()
                                || job.get("dispatched") == Some(&Value::Bool(false)));
                        if orphaned {
                            job["status"] = json!("failed");
                            job["summary"] = json!(RESTART_SUMMARY);
                            job["settledAt"] = json!(now());
                        }
                        let id = str_of(&job, "jobId").unwrap_or_default().to_string();
                        jobs.insert(id, job);
                    }
                }
                _ => tracing::warn!("companion jobs file is not valid; starting empty"),
            }
        }
        Arc::new(Self {
            path,
            runner,
            jobs: Mutex::new(jobs),
            tx: broadcast::channel(64).0,
            now,
            ids,
        })
    }

    fn persist(&self, jobs: &Map<String, Value>) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let list: Vec<&Value> = jobs.values().collect();
        let text = serde_json::to_string(&list).map_err(|e| e.to_string())?;
        write_private(path, &text).map_err(|e| e.to_string())
    }

    fn emit(&self, job: Value) {
        let _ = self.tx.send(job);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.tx.subscribe()
    }

    /// `start`: recorded and announced before the work begins; the turn never waits.
    /// `request` carries the request's keys in the caller's order.
    pub fn start(
        self: &Arc<Self>,
        request: Map<String, Value>,
        dispatch: Option<Dispatch>,
    ) -> Result<Value, String> {
        let mut job = request;
        let id = (self.ids)();
        let agent = job.get("kind") == Some(&json!("agent"));
        job.insert("jobId".into(), json!(id));
        if agent {
            job.insert("dispatched".into(), json!(false));
        }
        job.insert("status".into(), json!("running"));
        job.insert("summary".into(), Value::Null);
        job.insert("startedAt".into(), json!((self.now)()));
        job.insert("settledAt".into(), Value::Null);
        let job = Value::Object(job);
        {
            let mut jobs = self.jobs.lock().unwrap();
            jobs.insert(id.clone(), job.clone());
            if let Err(e) = self.persist(&jobs) {
                jobs.remove(&id);
                return Err(e);
            }
        }
        self.emit(job.clone());
        let this = self.clone();
        let job_id = id.clone();
        tokio::spawn(async move {
            match dispatch {
                Some(dispatch) => {
                    if let Err(error) = dispatch(job_id.clone()).await {
                        this.settle(&job_id, "failed", &error);
                    }
                }
                None => {
                    let request = job.clone();
                    match (this.runner)(request).await {
                        Ok(summary) => this.settle(&job_id, "succeeded", summary.trim()),
                        Err(error) => {
                            tracing::warn!(%error, job_id, "Companion deferred job failed");
                            this.settle(&job_id, "failed", &error);
                        }
                    }
                }
            }
        });
        Ok(json!({ "status": "started", "jobId": id }))
    }

    /// `attachAgent`: the dispatched agent's id and workspace, then its current state.
    pub fn attach_agent(&self, job_id: &str, agent: &Value) {
        {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(job_id) else {
                return;
            };
            job["agentId"] = agent.get("id").cloned().unwrap_or(Value::Null);
            job["dispatched"] = json!(true);
            match agent.get("workspaceId").filter(|w| w.is_string()) {
                Some(ws) => job["workspaceId"] = ws.clone(),
                None => {
                    if let Some(o) = job.as_object_mut() {
                        o.remove("workspaceId");
                    }
                }
            }
            let _ = self.persist(&jobs);
        }
        self.observe_agent(agent);
    }

    /// `observeAgent`, from an agent snapshot: permissions surface as running summaries,
    /// an error or an idle agent with no turn settles the job.
    pub fn observe_agent(&self, agent: &Value) {
        let Some(agent_id) = agent.get("id").and_then(Value::as_str) else {
            return;
        };
        let watching: Vec<(String, Option<String>)> = self
            .jobs
            .lock()
            .unwrap()
            .values()
            .filter(|j| {
                str_of(j, "kind") == Some("agent")
                    && str_of(j, "agentId") == Some(agent_id)
                    && status(j) == "running"
                    && j.get("dispatched") != Some(&Value::Bool(false))
            })
            .map(|j| {
                (
                    str_of(j, "jobId").unwrap_or_default().to_string(),
                    str_of(j, "summary").map(str::to_owned),
                )
            })
            .collect();
        let pending = agent
            .get("pendingPermissions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let lifecycle = agent.get("status").and_then(Value::as_str).unwrap_or("");
        for (job_id, summary) in watching {
            if !pending.is_empty() {
                let title = agent
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("your agent");
                let list: Vec<String> = pending
                    .iter()
                    .map(|p| {
                        let name = p
                            .get("title")
                            .and_then(Value::as_str)
                            .or_else(|| p.get("name").and_then(Value::as_str))
                            .unwrap_or("");
                        let id = p.get("id").and_then(Value::as_str).unwrap_or("");
                        format!("{name} (request {id})")
                    })
                    .collect();
                let next = format!("Permission needed for {title}: {}", list.join(", "));
                if summary.as_deref() != Some(next.as_str()) {
                    let job = {
                        let mut jobs = self.jobs.lock().unwrap();
                        let Some(job) = jobs.get_mut(&job_id) else {
                            continue;
                        };
                        job["summary"] = json!(next);
                        let job = job.clone();
                        let _ = self.persist(&jobs);
                        job
                    };
                    self.emit(job);
                }
            } else if lifecycle == "error" {
                let error = agent
                    .get("lastError")
                    .and_then(Value::as_str)
                    .unwrap_or("Agent failed");
                self.settle(&job_id, "failed", error);
            } else if lifecycle == "idle" && agent.get("activeTurn").is_none_or(Value::is_null) {
                self.settle(
                    &job_id,
                    "succeeded",
                    "The agent finished. Read its timeline before describing the result.",
                );
            }
        }
    }

    pub fn list(&self) -> Vec<Value> {
        self.jobs.lock().unwrap().values().cloned().collect()
    }

    pub fn get(&self, job_id: &str) -> Option<Value> {
        self.jobs.lock().unwrap().get(job_id).cloned()
    }

    pub fn list_running(&self) -> Vec<Value> {
        self.list()
            .into_iter()
            .filter(|j| status(j) == "running")
            .collect()
    }

    pub fn mark_announced(&self, job_id: &str) -> Result<(), String> {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(before) = jobs.get(job_id).cloned() else {
            return Ok(());
        };
        jobs.get_mut(job_id).unwrap()["announced"] = json!(true);
        let result = self.persist(&jobs);
        if result.is_err() {
            jobs.insert(job_id.to_string(), before);
        }
        result
    }

    fn settle(&self, job_id: &str, status: &str, summary: &str) {
        let job = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(job) = jobs.get_mut(job_id) else {
                return;
            };
            job["status"] = json!(status);
            job["summary"] = json!(summary);
            job["settledAt"] = json!((self.now)());
            let job = job.clone();
            if let Err(error) = self.persist(&jobs) {
                tracing::warn!(%error, "Companion jobs could not be saved");
            }
            job
        };
        self.emit(job);
    }
}

/// `companion.job.update` for a job.
pub fn update_payload(job: &Value) -> Value {
    let status = match status(job) {
        "succeeded" => "completed",
        other => other,
    };
    json!({
        "jobId": job.get("jobId"),
        "label": job.get("label"),
        "status": status,
        "summary": job.get("summary").cloned().unwrap_or(Value::Null),
    })
}

/// `describeSettledJob`: the synthetic turn a settled job re-enters the conversation with.
pub fn describe_settled(job: &Value) -> String {
    let s = |k: &str| str_of(job, k);
    if status(job) == "succeeded" {
        return format!(
            "The background job you started ({}, job {}, agent {}, workspace {}) finished. Result:\n{}\n\nTell the user, in one or two spoken sentences.",
            s("label").unwrap_or(""),
            s("jobId").unwrap_or(""),
            s("agentId").unwrap_or("none"),
            s("workspaceId").unwrap_or("unspecified"),
            s("summary").unwrap_or(""),
        );
    }
    format!(
        "The background job you started ({}) failed: {}. Tell the user it did not work, in one spoken sentence, and offer what to do next.",
        s("label").unwrap_or(""),
        s("summary").unwrap_or("unknown error"),
    )
}

/// `CompanionMessageReceipts`: accepted typed-message ids, persisted before the ack so a
/// reconnect retry cannot repeat a dispatch.
pub struct Receipts {
    path: PathBuf,
    ids: Mutex<Vec<String>>,
}

const RECEIPT_LIMIT: usize = 10_000;

impl Receipts {
    pub fn load(path: PathBuf) -> Self {
        let ids: Vec<String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let skip = ids.len().saturating_sub(RECEIPT_LIMIT);
        let mut seen = Vec::new();
        for id in ids.into_iter().skip(skip) {
            if !seen.contains(&id) {
                seen.push(id);
            }
        }
        Self {
            path,
            ids: Mutex::new(seen),
        }
    }

    pub fn has(&self, id: &str) -> bool {
        self.ids.lock().unwrap().iter().any(|x| x == id)
    }

    pub fn add(&self, id: &str) -> Result<(), String> {
        let mut ids = self.ids.lock().unwrap();
        let mut next = ids.clone();
        if !next.iter().any(|x| x == id) {
            next.push(id.to_string());
        }
        if next.len() > RECEIPT_LIMIT {
            next.remove(0);
        }
        let text = serde_json::to_string(&next).map_err(|e| e.to_string())?;
        write_private(&self.path, &text).map_err(|e| e.to_string())?;
        *ids = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/companion")
            .join(name)
    }

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("companion-jobs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn runner(answer: &'static str) -> Runner {
        Arc::new(move |_| Box::pin(async move { Ok(answer.to_string()) }))
    }

    fn clocked(path: Option<PathBuf>, run: Runner) -> Arc<Jobs> {
        let n = Arc::new(AtomicUsize::new(0));
        let ids = n.clone();
        Jobs::with_clock(
            path,
            run,
            Box::new(move || format!("2026-12-16T10:00:{:02}.000Z", n.load(Ordering::SeqCst))),
            Box::new(move || format!("job-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)),
        )
    }

    async fn settled(jobs: &Arc<Jobs>, id: &str) -> Value {
        for _ in 0..200 {
            if let Some(job) = jobs.get(id).filter(|j| status(j) != "running") {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("job {id} never settled");
    }

    fn think_request(
        conversation: &str,
        workspace: Option<&str>,
        kind: &str,
        label: &str,
        q: &str,
    ) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("conversationId".into(), json!(conversation));
        if let Some(w) = workspace {
            m.insert("workspaceId".into(), json!(w));
        }
        m.insert("kind".into(), json!(kind));
        m.insert("label".into(), json!(label));
        m.insert("question".into(), json!(q));
        m.insert("agentId".into(), Value::Null);
        m
    }

    #[tokio::test]
    async fn reproduces_the_node_written_jobs_file() {
        // deferred-jobs.ts wrote this for a think job (announced) and a research job.
        let expected = std::fs::read_to_string(fixture("jobs.json")).unwrap();
        let dir = scratch();
        let path = dir.join("jobs.json");
        let jobs = clocked(Some(path.clone()), runner("The flaky test is fixed."));
        let first = jobs
            .start(
                think_request(
                    "conv-1",
                    Some("ws-1"),
                    "think",
                    "flaky test",
                    "Why does the push test flake?",
                ),
                None,
            )
            .unwrap();
        assert_eq!(first, json!({ "status": "started", "jobId": "job-1" }));
        settled(&jobs, "job-1").await;
        jobs.start(
            think_request(
                "conv-1",
                None,
                "research",
                "upstream issue",
                "Find the upstream issue",
            ),
            None,
        )
        .unwrap();
        settled(&jobs, "job-2").await;
        jobs.mark_announced("job-1").unwrap();
        // Timestamps follow the injected clock, so compare all but those, then the bytes
        // of a reload, which must not change a thing.
        let ours: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let node: Vec<Value> = serde_json::from_str(&expected).unwrap();
        let strip = |v: &Vec<Value>| -> Vec<Vec<String>> {
            v.iter()
                .map(|j| j.as_object().unwrap().keys().cloned().collect())
                .collect()
        };
        assert_eq!(
            strip(&ours),
            strip(&node),
            "key order matches Node's spreads"
        );
        for (a, b) in ours.iter().zip(&node) {
            for key in [
                "jobId",
                "kind",
                "label",
                "question",
                "status",
                "summary",
                "announced",
                "workspaceId",
            ] {
                assert_eq!(a.get(key), b.get(key), "{key}");
            }
        }
        std::fs::copy(fixture("jobs.json"), &path).unwrap();
        let reloaded = Jobs::load(Some(path.clone()), runner(""));
        assert_eq!(reloaded.list(), node);
        reloaded.mark_announced("job-1").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_dispatch_pending_at_restart_reloads_as_failed() {
        let dir = scratch();
        let path = dir.join("jobs.json");
        std::fs::copy(fixture("jobs-pending.json"), &path).unwrap();
        let jobs = Jobs::load(Some(path), runner(""));
        let job = jobs.get("job-agent").unwrap();
        assert_eq!(status(&job), "failed");
        assert_eq!(job["summary"], RESTART_SUMMARY);
        assert!(jobs.list_running().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn agent_jobs_follow_the_agent() {
        let jobs = clocked(None, runner(""));
        let mut events = jobs.subscribe();
        let mut request = think_request("c", Some("w"), "agent", "Agent task", "do it");
        request.insert("agentId".into(), json!("a1"));
        let started = jobs
            .start(request, Some(Box::new(|_| Box::pin(async { Ok(()) }))))
            .unwrap();
        let id = started["jobId"].as_str().unwrap().to_string();
        assert_eq!(events.recv().await.unwrap()["dispatched"], false);
        let running = json!({ "id": "a1", "workspaceId": "w", "status": "running", "title": "Fixer",
            "activeTurn": { "turnId": "t" }, "pendingPermissions": [] });
        jobs.attach_agent(&id, &running);
        assert_eq!(status(&jobs.get(&id).unwrap()), "running");
        let asking = json!({ "id": "a1", "status": "running", "title": "Fixer",
            "pendingPermissions": [{ "id": "p1", "name": "Bash", "title": "Run tests" }] });
        jobs.observe_agent(&asking);
        assert_eq!(
            jobs.get(&id).unwrap()["summary"],
            "Permission needed for Fixer: Run tests (request p1)"
        );
        jobs.observe_agent(
            &json!({ "id": "a1", "status": "idle", "activeTurn": null, "pendingPermissions": [] }),
        );
        let done = jobs.get(&id).unwrap();
        assert_eq!(status(&done), "succeeded");
        assert_eq!(update_payload(&done)["status"], "completed");
        assert!(describe_settled(&done).contains("agent a1, workspace w) finished"));
    }

    #[tokio::test]
    async fn failures_settle_with_the_error() {
        let failing: Runner = Arc::new(|_| Box::pin(async { Err("no provider".to_string()) }));
        let jobs = clocked(None, failing);
        jobs.start(think_request("c", None, "think", "why", "q"), None)
            .unwrap();
        let job = settled(&jobs, "job-1").await;
        assert_eq!(job["summary"], "no provider");
        assert_eq!(
            describe_settled(&job),
            "The background job you started (why) failed: no provider. Tell the user it did not work, in one spoken sentence, and offer what to do next."
        );
    }

    #[test]
    fn receipts_round_trip_the_node_file() {
        let dir = scratch();
        let path = dir.join("messages.json");
        std::fs::copy(fixture("messages.json"), &path).unwrap();
        let receipts = Receipts::load(path.clone());
        assert!(receipts.has("req-1") && receipts.has("req-2") && !receipts.has("req-3"));
        receipts.add("req-3").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"["req-1","req-2","req-3"]"#
        );
        // Node wrote ["req-1","req-2"] for the first two adds.
        let fresh = Receipts::load(dir.join("fresh.json"));
        fresh.add("req-1").unwrap();
        fresh.add("req-2").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("fresh.json")).unwrap(),
            std::fs::read_to_string(fixture("messages.json")).unwrap()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
