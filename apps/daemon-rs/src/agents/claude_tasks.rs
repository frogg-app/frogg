//! The sub-agents of a live native Claude session: their panes and their cards in the parent
//! timeline (`subagents/live-source.ts` and `sidechain-tracker.ts`).
//!
//! Claude announces a sub-agent with `task_started`, `task_updated`, `task_progress` and
//! `task_notification` frames; the sub-agent's own messages carry the parent's Task call id in
//! `parent_tool_use_id`. Task ids belong to the session, so this outlives a turn. CLIs from
//! before the task protocol only send the messages, which then declare the sub-agent too.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::claude_history::{
    declared, observed_model, status_event, subagent_subtitle, subtitle_event, timeline_event,
    workflow_output, LiveConverter,
};
use super::lifecycle::now_ms;

/// `MAX_SUB_AGENT_LOG_ENTRIES`, `MAX_SUB_AGENT_SUMMARY_CHARS`.
const MAX_ACTIONS: usize = 200;
const MAX_SUMMARY: usize = 160;

fn text(v: &Value, key: &str) -> Option<String> {
    let text = v.get(key)?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn is_subagent_tool(name: &str) -> bool {
    matches!(name, "Task" | "Agent" | "Workflow")
}

fn is_subagent_task(kind: &str) -> bool {
    matches!(kind, "local_agent" | "local_workflow")
}

/// The one-line summary of a tool call (`buildToolCallDisplayModel`).
fn summary_of(item: &Value) -> Option<String> {
    let detail = item.get("detail")?;
    let key = match detail.get("type")?.as_str()? {
        "shell" => "command",
        "read" | "edit" | "write" => "filePath",
        "search" => "query",
        "fetch" => "url",
        "sub_agent" => "description",
        "plain_text" => "label",
        _ => return None,
    };
    let summary = text(detail, key)?;
    let summary = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    if summary.chars().count() <= MAX_SUMMARY {
        return Some(summary);
    }
    let cut: String = summary.chars().take(MAX_SUMMARY).collect();
    Some(format!("{cut}..."))
}

/// `mapTaskStatus`.
fn status_of(status: &str) -> Option<&'static str> {
    match status {
        "pending" | "running" | "paused" => Some("running"),
        "completed" => Some("completed"),
        "failed" => Some("failed"),
        "killed" | "stopped" => Some("canceled"),
        _ => None,
    }
}

struct Action {
    index: usize,
    tool: String,
    summary: Option<String>,
}

#[derive(Default)]
struct Child {
    title: Option<String>,
    description: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    tokens: Option<f64>,
    subtitle: Option<String>,
    status: Option<&'static str>,
    /// Outlives the turn that started it.
    backgrounded: bool,
    workflow: bool,
    /// The parent has the call's result: its card is not running any more.
    returned: bool,
    /// The last workflow result shown.
    result: Option<String>,
    converter: LiveConverter,
    actions: Vec<Action>,
    action_count: usize,
}

impl Child {
    fn refresh_subtitle(&mut self, id: &str) -> Option<Value> {
        let subtitle = subagent_subtitle(
            self.title.as_deref(),
            self.model.as_deref(),
            self.effort.as_deref(),
            self.tokens,
        );
        if subtitle.is_none() || subtitle == self.subtitle {
            return None;
        }
        self.subtitle = subtitle;
        Some(subtitle_event(id, self.subtitle.as_deref()?, None))
    }
}

#[derive(Default)]
pub struct Tasks {
    /// The parent's Task, Agent and Workflow calls: their input, by call id.
    calls: HashMap<String, Value>,
    /// Task id -> the call id that names the sub-agent.
    by_task: HashMap<String, String>,
    /// A later call id Claude resumed a sub-agent under -> the one that names it.
    aliases: HashMap<String, String>,
    children: HashMap<String, Child>,
    /// The CLI announces its tasks, so a message for one it did not announce is not shown.
    announces: bool,
    started_workflows: Vec<String>,
    /// Workflow run directories already matched to a workflow.
    claimed_runs: HashSet<String>,
    /// Background shells and monitors, by task id: from `background_tasks_changed`, which lists
    /// them all, else (older CLIs) from the frames about each.
    /// With when each was first seen running (ms).
    background: HashMap<String, i64>,
    lists_background: bool,
    /// Housekeeping tasks, which are nobody's work.
    ambient: HashSet<String>,
    /// How many were last reported, and since when.
    reported: (usize, Option<i64>),
}

fn wrap(event: Value) -> Value {
    json!({ "type": "provider_subagent", "provider": "claude", "event": event })
}

impl Tasks {
    /// The events a frame means for sub-agents and their cards, and for background shells.
    pub fn observe(&mut self, frame: &Value) -> Vec<Value> {
        let mut events = self.sub_agent_events(frame);
        if frame.get("type").and_then(Value::as_str) == Some("system") {
            self.observe_background(frame);
            events.extend(self.background_event());
        }
        events
    }

    fn observe_background(&mut self, frame: &Value) {
        let subtype = frame.get("subtype").and_then(Value::as_str);
        if subtype == Some("background_tasks_changed") {
            self.lists_background = true;
            let tasks = frame.get("tasks").and_then(Value::as_array);
            let before = std::mem::take(&mut self.background);
            self.background = tasks
                .into_iter()
                .flatten()
                .filter(|t| t.get("ambient") != Some(&json!(true)))
                .filter(|t| !text(t, "task_type").is_some_and(|k| is_subagent_task(&k)))
                .filter_map(|t| text(t, "task_id"))
                .map(|id| {
                    let since = before.get(&id).copied().unwrap_or_else(now_ms);
                    (id, since)
                })
                .collect();
            return;
        }
        let Some(task) = text(frame, "task_id") else {
            return;
        };
        if subtype == Some("task_started") && frame.get("skip_transcript") == Some(&json!(true)) {
            self.ambient.insert(task.clone());
        }
        if self.lists_background || self.by_task.contains_key(&task) {
            return;
        }
        let patch = &frame["patch"];
        let ended = |v: &Value| {
            text(v, "status").is_some_and(|s| status_of(&s).is_some_and(|s| s != "running"))
        };
        match subtype {
            Some("task_started")
                if frame.get("is_backgrounded") == Some(&json!(true))
                    && !text(frame, "task_type").is_some_and(|k| is_subagent_task(&k)) =>
            {
                self.background.entry(task).or_insert_with(now_ms);
            }
            Some("task_updated") if ended(patch) => {
                self.background.remove(&task);
            }
            Some("task_updated") => match patch.get("is_backgrounded").and_then(Value::as_bool) {
                Some(true) => {
                    self.background.entry(task).or_insert_with(now_ms);
                }
                Some(false) => {
                    self.background.remove(&task);
                }
                None => {}
            },
            Some("task_notification") => {
                self.background.remove(&task);
            }
            _ => {}
        }
    }

    /// `background_tasks`, when the number of them or the start of the oldest changed.
    fn background_event(&mut self) -> Option<Value> {
        let starts = self.background.iter();
        let starts = starts.filter(|(id, _)| !self.ambient.contains(*id));
        let (count, since) =
            starts.fold((0, None), |(n, oldest): (usize, Option<i64>), (_, &at)| {
                (n + 1, Some(oldest.map_or(at, |o| o.min(at))))
            });
        if std::mem::replace(&mut self.reported, (count, since)) == (count, since) {
            return None;
        }
        Some(
            json!({ "type": "background_tasks", "provider": "claude", "count": count, "since": since }),
        )
    }

    fn sub_agent_events(&mut self, frame: &Value) -> Vec<Value> {
        if let Some(parent) = text(frame, "parent_tool_use_id") {
            return self.message(frame, &parent);
        }
        let blocks = frame.pointer("/message/content").and_then(Value::as_array);
        match frame.get("type").and_then(Value::as_str) {
            Some("assistant") => {
                for block in blocks.into_iter().flatten() {
                    let named = text(block, "name").is_some_and(|n| is_subagent_tool(&n));
                    if let Some(id) = text(block, "id").filter(|_| named) {
                        self.calls.insert(id, block["input"].clone());
                    }
                }
                Vec::new()
            }
            Some("user") => {
                let mut events = Vec::new();
                for block in blocks.into_iter().flatten() {
                    let Some(id) = text(block, "tool_use_id") else {
                        continue;
                    };
                    let Some(child) = self.children.get_mut(&id) else {
                        continue;
                    };
                    child.returned = true;
                    if !self.announces && child.status == Some("running") {
                        let failed = block.get("is_error") == Some(&json!(true));
                        let status = if failed { "failed" } else { "completed" };
                        child.status = Some(status);
                        events.push(wrap(status_event(&id, status, None)));
                    }
                }
                events
            }
            Some("system") => match frame.get("subtype").and_then(Value::as_str) {
                Some("task_started") => self.started(frame),
                Some("task_updated") => {
                    let patch = &frame["patch"];
                    if let Some(on) = patch.get("is_backgrounded").and_then(Value::as_bool) {
                        if let Some((_, child)) = self.child_of(frame) {
                            child.backgrounded = on;
                        }
                    }
                    self.status(frame, text(patch, "status"))
                        .into_iter()
                        .collect()
                }
                Some("task_progress") => self.usage(frame).into_iter().collect(),
                Some("task_notification") => {
                    let mut events = Vec::new();
                    events.extend(self.workflow_result(frame));
                    events.extend(self.usage(frame));
                    events.extend(self.status(frame, text(frame, "status")));
                    events
                }
                _ => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// The effort a hook reports from inside a sub-agent, the only place Claude says it.
    pub fn observe_hook(&mut self, input: &Value) -> Vec<Value> {
        let task = text(input, "agent_id").and_then(|t| self.by_task.get(&t).cloned());
        let effort = input.get("effort").and_then(|e| text(e, "level"));
        let (Some(id), Some(effort)) = (task, effort) else {
            return Vec::new();
        };
        let Some(child) = self.children.get_mut(&id) else {
            return Vec::new();
        };
        child.effort = Some(effort);
        child.refresh_subtitle(&id).map(wrap).into_iter().collect()
    }

    /// Whether a `task_notification` is about a sub-agent, whose card and pane already say it.
    pub fn owns_notification(&self, frame: &Value) -> bool {
        text(frame, "task_id").is_some_and(|t| self.by_task.contains_key(&t))
            || text(frame, "tool_use_id").is_some_and(|c| self.calls.contains_key(&c))
    }

    /// `buildSubagentToolCallCard`: what a Task call's card shows.
    pub fn card(&mut self, call: &str, input: &Value) -> Value {
        if input.is_object() {
            self.calls.insert(call.to_string(), input.clone());
        }
        let input = self.calls.get(call).unwrap_or(&Value::Null);
        let child = self.children.get(call);
        let title = text(input, "name")
            .or_else(|| text(input, "subagent_type"))
            .or_else(|| child.and_then(|c| c.title.clone()));
        let description =
            text(input, "description").or_else(|| child.and_then(|c| c.description.clone()));
        let mut detail = json!({ "type": "sub_agent", "log": "", "actions": [] });
        if let Some(title) = title {
            detail["subAgentType"] = json!(title);
        }
        if let Some(description) = description {
            detail["description"] = json!(description);
        }
        let actions = child.map(|c| c.actions.as_slice()).unwrap_or_default();
        let log: Vec<String> = actions
            .iter()
            .map(|a| match &a.summary {
                Some(summary) => format!("[{}] {summary}", a.tool),
                None => format!("[{}]", a.tool),
            })
            .collect();
        detail["log"] = json!(log.join("\n"));
        detail["actions"] = actions
            .iter()
            .map(|a| {
                let mut action = json!({ "index": a.index, "toolName": a.tool });
                if let Some(summary) = &a.summary {
                    action["summary"] = json!(summary);
                }
                action
            })
            .collect();
        detail
    }

    /// A stopped turn stops the sub-agents it was waiting for, not the backgrounded ones.
    pub fn cancel_foreground(&mut self) -> Vec<Value> {
        self.settle("canceled", |child| !child.backgrounded)
    }

    /// Every sub-agent and background shell dies with the process.
    pub fn fail_running(&mut self) -> Vec<Value> {
        let mut events = self.settle("failed", |_| true);
        self.background.clear();
        events.extend(self.background_event());
        events
    }

    /// Workflows announced since the last call, whose own sub-agents have to be looked for.
    pub fn take_started_workflows(&mut self) -> Vec<String> {
        std::mem::take(&mut self.started_workflows)
    }

    /// The run directory that is a workflow's: the only one that appeared since it started and
    /// is not another's. With several, it waits until the others are matched.
    pub fn claim_run(&mut self, runs: &[String], before: &[String]) -> Option<String> {
        let mut new = runs
            .iter()
            .filter(|r| !before.contains(r) && !self.claimed_runs.contains(*r));
        let run = new.next().filter(|_| new.next().is_none())?.clone();
        self.claimed_runs.insert(run.clone());
        Some(run)
    }

    pub fn is_running(&self, id: &str) -> bool {
        self.children
            .get(id)
            .is_some_and(|c| c.status == Some("running"))
    }

    fn settle(&mut self, status: &'static str, which: impl Fn(&Child) -> bool) -> Vec<Value> {
        let mut events = Vec::new();
        for (id, child) in &mut self.children {
            if child.status == Some("running") && which(child) {
                child.status = Some(status);
                events.push(wrap(status_event(id, status, None)));
            }
        }
        events
    }

    fn child_of(&mut self, frame: &Value) -> Option<(String, &mut Child)> {
        let id = self.by_task.get(&text(frame, "task_id")?)?.clone();
        let child = self.children.get_mut(&id)?;
        Some((id, child))
    }

    fn started(&mut self, frame: &Value) -> Vec<Value> {
        self.announces = true;
        // Shell commands (`local_bash`) are announced too, with a call id of their own.
        let kind = text(frame, "task_type");
        let is_subagent = match kind.as_deref() {
            Some(kind) => is_subagent_task(kind),
            None => text(frame, "subagent_type").is_some(),
        };
        let (Some(id), Some(task)) = (text(frame, "tool_use_id"), text(frame, "task_id")) else {
            return Vec::new();
        };
        if !is_subagent || frame.get("skip_transcript") == Some(&json!(true)) {
            return Vec::new();
        }
        let workflow = kind.as_deref() == Some("local_workflow");
        let description = text(frame, "description");
        // A workflow's prompt is its script.
        let prompt = if workflow {
            description.clone()
        } else {
            text(frame, "prompt")
        };
        let prompt = prompt.map(|p| json!({ "type": "user_message", "text": p }));

        if let Some(first) = self.by_task.get(&task).cloned() {
            let mut events = Vec::new();
            if let Some(child) = self.children.get_mut(&first) {
                if child.status != Some("running") {
                    child.status = Some("running");
                    events.push(wrap(status_event(&first, "running", None)));
                }
            }
            events.extend(prompt.map(|p| wrap(timeline_event(&first, p, None))));
            if id != first {
                self.aliases.insert(id, first);
            }
            return events;
        }

        let title = if workflow {
            Some("Workflow".to_string())
        } else {
            self.calls
                .get(&id)
                .and_then(|input| text(input, "name"))
                .or_else(|| text(frame, "subagent_type"))
        };
        let child = Child {
            title: title.clone(),
            description: description.clone(),
            subtitle: subagent_subtitle(title.as_deref(), None, None, None),
            status: Some("running"),
            workflow,
            ..Child::default()
        };
        self.by_task.insert(task, id.clone());
        self.children.insert(id.clone(), child);
        let mut events = vec![wrap(declared(
            &id,
            title,
            description,
            Some(&id),
            None,
            None,
        ))];
        events.extend(prompt.map(|p| wrap(timeline_event(&id, p, None))));
        if workflow {
            self.started_workflows.push(id);
        } else {
            events.push(self.parent_card(&id));
        }
        events
    }

    fn status(&mut self, frame: &Value, status: Option<String>) -> Option<Value> {
        let status = status_of(&status?)?;
        let (id, child) = self.child_of(frame)?;
        if child.status == Some(status) {
            return None;
        }
        child.status = Some(status);
        Some(wrap(status_event(&id, status, None)))
    }

    fn usage(&mut self, frame: &Value) -> Option<Value> {
        let tokens = frame.pointer("/usage/total_tokens")?.as_f64()?;
        let (id, child) = self.child_of(frame)?;
        child.tokens = Some(tokens);
        child.refresh_subtitle(&id).map(wrap)
    }

    fn workflow_result(&mut self, frame: &Value) -> Option<Value> {
        let (id, child) = self.child_of(frame)?;
        if !child.workflow {
            return None;
        }
        let result = workflow_output(std::path::Path::new(&text(frame, "output_file")?))?;
        if child.result.as_ref() == Some(&result) {
            return None;
        }
        child.result = Some(result.clone());
        let item = json!({ "type": "assistant_message", "text": result });
        Some(wrap(timeline_event(&id, item, None)))
    }

    /// The call's card in the parent timeline.
    fn parent_card(&mut self, id: &str) -> Value {
        let detail = self.card(id, &Value::Null);
        let returned = self.children.get(id).is_some_and(|c| c.returned);
        json!({ "type": "timeline", "provider": "claude", "item": {
            "type": "tool_call", "callId": id, "name": "Task", "detail": detail,
            "status": if returned { "completed" } else { "running" }, "error": null } })
    }

    /// A message from inside a sub-agent.
    fn message(&mut self, frame: &Value, parent: &str) -> Vec<Value> {
        let id = self
            .aliases
            .get(parent)
            .cloned()
            .unwrap_or_else(|| parent.to_string());
        let mut events = Vec::new();
        if !self.children.contains_key(&id) {
            if self.announces {
                return events;
            }
            let input = self.calls.get(&id).cloned().unwrap_or(Value::Null);
            let kind = text(&input, "name").or_else(|| text(&input, "subagent_type"));
            let title = kind.unwrap_or_else(|| "Claude subagent".into());
            let description = text(&input, "description");
            let child = Child {
                title: Some(title.clone()),
                description: description.clone(),
                status: Some("running"),
                ..Child::default()
            };
            self.children.insert(id.clone(), child);
            events.push(wrap(declared(
                &id,
                Some(title),
                description,
                Some(&id),
                None,
                None,
            )));
        }
        let kind = frame.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("assistant" | "user")) {
            return events;
        }
        let Some(child) = self.children.get_mut(&id) else {
            return events;
        };
        if let Some(model) =
            observed_model(frame.pointer("/message/model")).filter(|_| kind == Some("assistant"))
        {
            child.model = Some(model);
            events.extend(child.refresh_subtitle(&id).map(wrap));
        }
        let mut shown = false;
        for item in child.converter.convert(frame) {
            match item.get("type").and_then(Value::as_str) {
                // Its prompt, which opened the pane.
                Some("user_message") => continue,
                Some("tool_call") if item["status"] == "running" => {
                    child.action_count += 1;
                    child.actions.push(Action {
                        index: child.action_count,
                        tool: text(&item, "name").unwrap_or_else(|| "tool".into()),
                        summary: summary_of(&item),
                    });
                    if child.actions.len() > MAX_ACTIONS {
                        child.actions.remove(0);
                    }
                }
                _ => {}
            }
            shown = true;
            events.push(wrap(timeline_event(&id, item, None)));
        }
        if shown && !child.workflow {
            events.push(self.parent_card(&id));
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(task: &str, call: &str, kind: &str) -> Value {
        json!({ "type": "system", "subtype": "task_started", "task_id": task, "tool_use_id": call,
                "task_type": kind, "subagent_type": "Explore", "description": "Look around",
                "prompt": "Find it" })
    }

    fn events(all: &[Value]) -> Vec<&Value> {
        all.iter().filter_map(|e| e.get("event")).collect()
    }

    #[test]
    fn a_sub_agent_opens_a_pane_and_logs_its_work_on_its_card() {
        let mut tasks = Tasks::default();
        let opened = tasks.observe(&start("t1", "c1", "local_agent"));
        assert_eq!(opened[0]["event"]["title"], "Explore");
        assert_eq!(opened[0]["event"]["status"], "running");
        assert_eq!(opened[1]["event"]["item"]["text"], "Find it");
        assert_eq!(opened[2]["item"]["detail"]["description"], "Look around");

        let work = tasks.observe(&json!({ "type": "assistant", "parent_tool_use_id": "c1",
            "message": { "model": "zz-model", "content": [
                { "type": "text", "text": "Reading" },
                { "type": "tool_use", "id": "x1", "name": "Bash", "input": { "command": "ls" } } ] } }));
        assert_eq!(work[0]["event"]["subtitle"], "Explore · zz-model");
        assert_eq!(work[1]["event"]["item"]["text"], "Reading");
        assert_eq!(work[2]["event"]["item"]["status"], "running");
        assert_eq!(work[3]["item"]["detail"]["log"], "[Bash] ls");
        assert_eq!(work[3]["item"]["detail"]["actions"][0]["index"], 1);

        let done = tasks.observe(&json!({ "type": "user", "parent_tool_use_id": "c1",
            "message": { "content": [
                { "type": "tool_result", "tool_use_id": "x1", "content": "a.txt" }] } }));
        assert_eq!(done[0]["event"]["item"]["status"], "completed");

        let hook = json!({ "agent_id": "t1", "effort": { "level": "high" } });
        let effort = tasks.observe_hook(&hook);
        assert_eq!(effort[0]["event"]["subtitle"], "Explore · zz-model · High");
        assert!(tasks.observe_hook(&hook).is_empty());

        let end = json!({ "type": "system", "subtype": "task_notification", "task_id": "t1",
            "status": "completed", "usage": { "total_tokens": 1500 } });
        assert!(tasks.owns_notification(&end));
        let end = tasks.observe(&end);
        assert_eq!(
            end[0]["event"]["subtitle"],
            "Explore · zz-model · High · 1.5k tokens"
        );
        assert_eq!(end[1]["event"]["status"], "completed");
    }

    #[test]
    fn background_shells_are_not_sub_agents() {
        let mut tasks = Tasks::default();
        let mut shell = start("b1", "c1", "local_bash");
        shell["subagent_type"] = Value::Null;
        assert!(tasks.observe(&shell).is_empty());
        let end = json!({ "type": "system", "subtype": "task_notification", "task_id": "b1",
                          "tool_use_id": "c1", "status": "completed" });
        assert!(!tasks.owns_notification(&end));
        assert!(tasks.observe(&end).is_empty());
        // Nor does a message for a task that was not announced as one make it so.
        let stray = json!({ "type": "assistant", "parent_tool_use_id": "c1",
                            "message": { "content": [{ "type": "text", "text": "x" }] } });
        assert!(tasks.observe(&stray).is_empty());
    }

    fn counts(events: &[Value]) -> Vec<u64> {
        events
            .iter()
            .filter(|e| e["type"] == "background_tasks")
            .map(|e| e["count"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn background_shells_are_counted_from_the_full_list() {
        let mut tasks = Tasks::default();
        let list = |tasks: Value| json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks });
        let task =
            |id: &str, kind: &str| json!({ "task_id": id, "task_type": kind, "description": "d" });
        let some = list(json!([
            task("b1", "local_bash"),
            task("b2", "monitor"),
            task("t1", "local_agent")
        ]));
        assert_eq!(counts(&tasks.observe(&some)), [2]);
        assert!(tasks.observe(&some).is_empty());
        // The frames about each change nothing: the list is the whole truth.
        let mut again = start("b3", "c3", "local_bash");
        again["is_backgrounded"] = json!(true);
        assert!(counts(&tasks.observe(&again)).is_empty());
        // Housekeeping is announced after the list that has it.
        let hidden = list(json!([task("b1", "local_bash"), task("h1", "local_bash")]));
        assert!(tasks.observe(&hidden).is_empty());
        let mut ambient = start("h1", "c4", "local_bash");
        ambient["skip_transcript"] = json!(true);
        assert_eq!(counts(&tasks.observe(&ambient)), [1]);
        // An end that was never announced cannot leave one behind.
        assert_eq!(counts(&tasks.observe(&list(json!([])))), [0]);
    }

    #[test]
    fn background_shells_keep_their_start() {
        let mut tasks = Tasks::default();
        tasks.background = HashMap::from([("b1".into(), 1_000), ("b2".into(), 2_000)]);
        let list = |ids: &[&str]| {
            let all: Vec<Value> = ids.iter().map(|id| json!({ "task_id": id })).collect();
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": all })
        };
        let since = |events: &[Value]| events[0]["since"].as_i64();
        assert_eq!(since(&tasks.observe(&list(&["b1", "b2"]))), Some(1_000));
        assert_eq!(since(&tasks.observe(&list(&["b2"]))), Some(2_000));
        // The same number of them, but another one.
        let now = since(&tasks.observe(&list(&["b3"])));
        assert!(now.unwrap() > 2_000);
        assert_eq!(since(&tasks.observe(&list(&[]))), None);
    }

    #[test]
    fn an_older_cli_has_its_background_shells_counted_one_by_one() {
        let mut tasks = Tasks::default();
        let updated = |id: &str, patch: Value| json!({ "type": "system", "subtype": "task_updated", "task_id": id, "patch": patch });
        // In the foreground until it is moved.
        assert!(tasks.observe(&start("b1", "c1", "local_bash")).is_empty());
        let moved = updated("b1", json!({ "is_backgrounded": true }));
        assert_eq!(counts(&tasks.observe(&moved)), [1]);
        let mut second = start("b2", "c2", "local_bash");
        second["is_backgrounded"] = json!(true);
        assert_eq!(counts(&tasks.observe(&second)), [2]);
        let done = updated("b1", json!({ "status": "completed" }));
        assert_eq!(counts(&tasks.observe(&done)), [1]);
        // The rest ends with the process.
        assert_eq!(counts(&tasks.fail_running()), [0]);
    }

    #[test]
    fn a_stopped_turn_spares_backgrounded_sub_agents() {
        let mut tasks = Tasks::default();
        tasks.observe(&start("t1", "c1", "local_agent"));
        tasks.observe(&start("t2", "c2", "local_agent"));
        tasks.observe(
            &json!({ "type": "system", "subtype": "task_updated", "task_id": "t2",
                               "patch": { "is_backgrounded": true } }),
        );
        let canceled = tasks.cancel_foreground();
        assert_eq!(canceled.len(), 1);
        assert_eq!(canceled[0]["event"]["id"], "c1");
        assert_eq!(canceled[0]["event"]["status"], "canceled");
        let failed = tasks.fail_running();
        assert_eq!(events(&failed)[0]["id"], "c2");
        assert_eq!(failed[0]["event"]["status"], "failed");
    }

    #[test]
    fn a_resumed_sub_agent_keeps_its_pane() {
        let mut tasks = Tasks::default();
        tasks.observe(&start("t1", "c1", "local_agent"));
        tasks.observe(&json!({ "type": "system", "subtype": "task_notification",
                               "task_id": "t1", "status": "completed" }));
        let again = tasks.observe(&start("t1", "c9", "local_agent"));
        assert_eq!(again[0]["event"]["id"], "c1");
        assert_eq!(again[0]["event"]["status"], "running");
        let work = tasks.observe(&json!({ "type": "assistant", "parent_tool_use_id": "c9",
            "message": { "content": [{ "type": "text", "text": "More" }] } }));
        assert_eq!(work[0]["event"]["id"], "c1");
    }

    /// CLIs from before the task protocol.
    #[test]
    fn messages_alone_declare_a_sub_agent() {
        let mut tasks = Tasks::default();
        tasks.observe(&json!({ "type": "assistant", "message": { "content": [
            { "type": "tool_use", "id": "c1", "name": "Task",
              "input": { "subagent_type": "Plan", "description": "Think" } }] } }));
        let work = tasks.observe(&json!({ "type": "assistant", "parent_tool_use_id": "c1",
            "message": { "content": [{ "type": "text", "text": "Hm" }] } }));
        assert_eq!(work[0]["event"]["title"], "Plan");
        let done = tasks.observe(&json!({ "type": "user", "message": { "content": [
            { "type": "tool_result", "tool_use_id": "c1", "content": "ok" }] } }));
        assert_eq!(done[0]["event"]["status"], "completed");
    }
}
