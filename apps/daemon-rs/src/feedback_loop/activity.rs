//! Port of `activity.mjs`: polls the timeline of each item's in-progress agent, one line per
//! step, per-turn summaries, `site/activity.json` (capped). No agent tokens are spent.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use regex_lite_shim::short_path;
use serde_json::{json, Map, Value};
use tokio::sync::Notify;

use super::node_link::NodeApi;
use super::store::{read_json, Store};

pub const POLL_MS: u64 = 4000;
const KEEP_LINES: usize = 60;
const KEEP_FILES: usize = 20;
const FETCH: u64 = 80;
const SNIP: usize = 140;

fn s(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_default()
}

pub fn one(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > n {
        let mut o: String = t.chars().take(n - 1).collect();
        o.push('…');
        o
    } else {
        t
    }
}

mod regex_lite_shim {
    /// `p.match(/(apps|packages|crates|src|site|tools|scripts)\/.*/)` or the last 3 segments.
    pub fn short_path(p: &str) -> String {
        let mut best: Option<usize> = None;
        for k in [
            "apps/",
            "packages/",
            "crates/",
            "src/",
            "site/",
            "tools/",
            "scripts/",
        ] {
            if let Some(i) = p.find(k) {
                best = Some(best.map_or(i, |b: usize| b.min(i)));
            }
        }
        match best {
            Some(i) => p[i..].to_string(),
            None => {
                let parts: Vec<&str> = p.split('/').collect();
                parts[parts.len().saturating_sub(3)..].join("/")
            }
        }
    }
}

/// One timeline item → one line (`None` = not shown).
pub fn summarise(it: &Value) -> Option<Value> {
    let ty = it["type"].as_str()?;
    match ty {
        "user_message" => return Some(json!({"kind": "turn"})),
        "assistant_message" => {
            let t = s(&it["text"]);
            return (!t.is_empty() && !t.starts_with("# Environment"))
                .then(|| json!({"kind": "say", "text": one(&t, SNIP)}));
        }
        "reasoning" | "thinking" | "thought" => {
            let t = s(&it["text"]);
            return (!t.is_empty()).then(|| json!({"kind": "think", "text": one(&t, SNIP)}));
        }
        "tool_call" => {}
        _ => return None,
    }
    if it["metadata"]["synthetic"].as_bool() == Some(true) {
        return None;
    }
    let d = &it["detail"];
    let name = s(&it["name"]);
    let st = s(&it["status"]);
    let tool = if name.is_empty() {
        s(&d["type"])
    } else {
        name.clone()
    };
    let mut base = json!({"kind": "tool", "tool": tool, "status": st});
    let fp = if d["filePath"].is_string() {
        s(&d["filePath"])
    } else {
        s(&d["path"])
    };
    let (text, file, edit) = match d["type"].as_str().unwrap_or_default() {
        "shell" => (format!("$ {}", one(&s(&d["command"]), 120)), None, false),
        "read" => (
            format!("Read {}", short_path(&s(&d["filePath"]))),
            Some(s(&d["filePath"])),
            false,
        ),
        "write" => (
            format!("Write {}", short_path(&s(&d["filePath"]))),
            Some(s(&d["filePath"])),
            true,
        ),
        "edit" | "multi_edit" | "patch" => {
            (format!("Edit {}", short_path(&fp)), Some(fp.clone()), true)
        }
        "search" | "grep" | "glob" => {
            let q = if d["pattern"].is_string() {
                s(&d["pattern"])
            } else {
                s(&d["query"])
            };
            (
                format!(
                    "{} {}",
                    if name.is_empty() { "Search" } else { &name },
                    one(&q, 80)
                ),
                None,
                false,
            )
        }
        "web" | "fetch" => {
            let q = if d["url"].is_string() {
                s(&d["url"])
            } else {
                s(&d["query"])
            };
            (format!("{name} {}", one(&q, 90)), None, false)
        }
        _ => {
            let label = if !s(&d["label"]).is_empty() {
                s(&d["label"])
            } else if !name.is_empty() && name != "tool" {
                name.clone()
            } else {
                let t = s(&d["output"]["output"][0]["tool_name"]);
                if t.is_empty() {
                    "tool".into()
                } else {
                    t
                }
            };
            let label = match label.strip_prefix("mcp__") {
                Some(rest) => rest
                    .split_once("__")
                    .map(|(_, r)| r.to_string())
                    .unwrap_or(label.clone()),
                None => label,
            };
            (one(&label, 90), None, false)
        }
    };
    base["text"] = text.into();
    if let Some(f) = file {
        base["file"] = f.into();
    }
    if edit {
        base["edit"] = true.into();
    }
    Some(base)
}

fn is_test_cmd(t: &str) -> bool {
    let words = [
        "test",
        "tests",
        "vitest",
        "jest",
        "pytest",
        "playwright",
        "tsc",
        "typecheck",
        "lint",
    ];
    t.split(|c: char| !c.is_alphanumeric())
        .any(|w| words.contains(&w))
        || t.contains(".test.")
        || (t.contains("node ") && t.contains(".mjs"))
}

/// Folds a timeline page into an item's activity entry. Returns whether anything changed.
pub fn fold(prev: &mut Value, entries: &[Value]) -> bool {
    if !prev["turns"].is_object() {
        prev["turns"] = json!({});
        prev["turn"] = 0.into();
        prev["lastSeq"] = 0.into();
        prev["lines"] = json!([]);
        prev["steps"] = 0.into();
    }
    let mut added = false;
    for e in entries {
        let seq_start = e["seqStart"].as_i64();
        let seq = e["seqEnd"].as_i64().or(seq_start).unwrap_or(0);
        let last = prev["lastSeq"].as_i64().unwrap_or(0);
        if seq <= last {
            // a call still running when first seen: refresh its line in place
            let lines = prev["lines"].as_array_mut().unwrap();
            if let Some(ln) = lines
                .iter_mut()
                .find(|l| l["seq"].as_i64() == seq_start || l["seq"].as_i64() == Some(seq))
            {
                if let Some(s2) = summarise(&e["item"]) {
                    if s2["text"] != ln["text"] || s2["status"] != ln["status"] {
                        for (k, v) in s2.as_object().unwrap() {
                            ln[k] = v.clone();
                        }
                        added = true;
                    }
                }
            }
            continue;
        }
        prev["lastSeq"] = seq.into();
        if prev["startedAt"].is_null() {
            prev["startedAt"] = e["timestamp"].clone();
        }
        let Some(sm) = summarise(&e["item"]) else {
            continue;
        };
        if sm["kind"] == "turn" {
            let t = prev["turn"].as_u64().unwrap_or(0) + 1;
            prev["turn"] = t.into();
            let turns = prev["turns"].as_object_mut().unwrap();
            turns.insert(t.to_string(), json!({"startedAt": e["timestamp"], "steps": 0, "edits": [], "cmds": 0, "tests": false, "reads": 0}));
            let mut ks: Vec<u64> = turns.keys().filter_map(|k| k.parse().ok()).collect();
            ks.sort();
            while ks.len() > 12 {
                turns.remove(&ks.remove(0).to_string());
            }
            added = true;
            continue;
        }
        let tn = prev["turn"].as_u64().unwrap_or(0).to_string();
        let turns = prev["turns"].as_object_mut().unwrap();
        let tt = turns
            .entry(tn.clone())
            .or_insert_with(|| json!({"startedAt": null, "steps": 0, "edits": [], "cmds": 0, "tests": false, "reads": 0}));
        if tt["startedAt"].is_null() {
            tt["startedAt"] = e["timestamp"].clone();
        }
        let key = seq_start.unwrap_or(seq);
        if prev["lines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["seq"].as_i64() == Some(key))
        {
            continue;
        }
        let text = s(&sm["text"]);
        if sm["kind"] == "tool" {
            prev["steps"] = (prev["steps"].as_u64().unwrap_or(0) + 1).into();
            let tt = &mut prev["turns"][&tn];
            tt["steps"] = (tt["steps"].as_u64().unwrap_or(0) + 1).into();
            let file = s(&sm["file"]);
            if sm["edit"] == true
                && !file.is_empty()
                && !tt["edits"].as_array().unwrap().iter().any(|f| *f == file)
            {
                tt["edits"].as_array_mut().unwrap().push(file.into());
            } else if text.starts_with("Read ") {
                tt["reads"] = (tt["reads"].as_u64().unwrap_or(0) + 1).into();
            } else if text.starts_with("$ ") {
                tt["cmds"] = (tt["cmds"].as_u64().unwrap_or(0) + 1).into();
                if is_test_cmd(&text) {
                    tt["tests"] = true.into();
                }
            }
        }
        let file = s(&sm["file"]);
        if sm["edit"] == true && !file.is_empty() {
            if !prev["files"].is_array() {
                prev["files"] = json!([]);
            }
            let files = prev["files"].as_array_mut().unwrap();
            if !files.iter().any(|f| *f == file) {
                files.push(file.into());
                if files.len() > KEEP_FILES {
                    files.remove(0);
                }
            }
        }
        let mut line = json!({"at": e["timestamp"], "seq": key, "turn": prev["turn"]});
        for (k, v) in sm.as_object().unwrap() {
            line[k] = v.clone();
        }
        prev["lines"].as_array_mut().unwrap().push(line);
        added = true;
    }
    let lines = prev["lines"].as_array_mut().unwrap();
    if lines.len() > KEEP_LINES {
        let cut = lines.len() - KEEP_LINES;
        lines.drain(..cut);
    }
    added
}

pub struct Activity<N: NodeApi> {
    pub node: Arc<N>,
    pub store: Store,
    pub out: PathBuf,
}

impl<N: NodeApi> Activity<N> {
    pub async fn tick(&self) -> bool {
        let mut state: Map<String, Value> = read_json(&self.out)
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let mut active: Map<String, Value> = Map::new();
        for f in self.store.threads() {
            if f["state"] == "in-progress" && !s(&f["agentId"]).is_empty() {
                active.insert(
                    s(&f["itemId"]),
                    json!({"agentId": f["agentId"], "fid": f["id"]}),
                );
            }
        }
        let mut changed = false;
        for (item, a) in state.iter_mut() {
            if a["live"] == true && active.get(item).map(|x| &x["agentId"]) != Some(&a["agentId"]) {
                a["live"] = false.into();
                changed = true;
            }
        }
        for (item, a) in &active {
            let aid = s(&a["agentId"]);
            let r = match self.node.timeline(&aid, FETCH).await {
                Ok(r) => r,
                Err(e) => {
                    tracing::debug!("activity fetch {aid}: {e}");
                    continue;
                }
            };
            let mut prev = match state.get(item) {
                Some(p) if p["agentId"] == a["agentId"] => p.clone(),
                _ => {
                    json!({"agentId": aid, "fid": a["fid"], "steps": 0, "lastSeq": 0, "lines": [], "files": [], "startedAt": null})
                }
            };
            let mut added = fold(
                &mut prev,
                r["entries"].as_array().map(Vec::as_slice).unwrap_or(&[]),
            );
            let cur = prev["lines"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|l| l["kind"] == "tool")
                .map(|l| s(&l["text"]));
            let agent = if r["agent"].is_object() {
                Some(r["agent"].clone())
            } else {
                self.node.fetch_agent(&aid).await.ok().flatten()
            };
            let live = agent.map_or(true, |ag| {
                ag["status"] == "running" || ag["activeTurn"].is_object()
            });
            let tn = prev["turn"].as_u64().unwrap_or(0).to_string();
            let last_at = prev["lines"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find(|l| l["turn"].as_u64().map(|x| x.to_string()) == Some(tn.clone()))
                .map(|l| l["at"].clone());
            if let Some(t) = prev["turns"].get_mut(&tn) {
                if live {
                    t.as_object_mut().unwrap().remove("endedAt");
                } else if t["endedAt"].is_null() {
                    t["endedAt"] = last_at.unwrap_or_else(|| super::store::now().into());
                    added = true;
                }
            }
            let was = prev["live"].clone();
            prev["live"] = live.into();
            prev["fid"] = a["fid"].clone();
            prev["current"] = cur.map(Value::from).unwrap_or_else(|| {
                if prev["current"].is_string() {
                    prev["current"].clone()
                } else {
                    "".into()
                }
            });
            if added || was != Value::Bool(live) {
                prev["updatedAt"] = super::store::now().into();
                state.insert(item.clone(), prev);
                changed = true;
            }
        }
        if changed {
            let tmp = self.out.with_extension("json.tmp");
            if std::fs::write(
                &tmp,
                serde_json::to_vec(&Value::Object(state)).unwrap_or_default(),
            )
            .is_ok()
            {
                let _ = std::fs::rename(&tmp, &self.out);
            }
        }
        changed
    }

    pub async fn run(self: Arc<Self>, stop: Arc<Notify>) {
        let mut iv = tokio::time::interval(Duration::from_millis(POLL_MS));
        loop {
            tokio::select! {
                _ = stop.notified() => break,
                _ = iv.tick() => { self.tick().await; }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarises_tools() {
        let r = summarise(&json!({"type":"tool_call","name":"Read","status":"completed","detail":{"type":"read","filePath":"/home/x/repo/apps/a/b.rs"}})).unwrap();
        assert_eq!(r["text"], "Read apps/a/b.rs");
        let r = summarise(&json!({"type":"tool_call","name":"Bash","detail":{"type":"shell","command":"cargo   test"}})).unwrap();
        assert_eq!(r["text"], "$ cargo test");
        let r = summarise(&json!({"type":"tool_call","name":"tool","detail":{"type":"other","label":"mcp__frogg__list_agents"}})).unwrap();
        assert_eq!(r["text"], "list_agents");
        assert!(summarise(&json!({"type":"assistant_message","text":"# Environment x"})).is_none());
        assert_eq!(
            summarise(&json!({"type":"user_message"})).unwrap()["kind"],
            "turn"
        );
    }

    #[test]
    fn folds_turns_and_steps() {
        let mut p =
            json!({"agentId":"a","steps":0,"lastSeq":0,"lines":[],"files":[],"startedAt":null});
        let es = vec![
            json!({"seqStart":1,"seqEnd":1,"timestamp":"t1","item":{"type":"user_message"}}),
            json!({"seqStart":2,"seqEnd":2,"timestamp":"t2","item":{"type":"tool_call","name":"Edit","detail":{"type":"edit","filePath":"/r/src/a.rs"}}}),
            json!({"seqStart":3,"seqEnd":3,"timestamp":"t3","item":{"type":"tool_call","name":"Bash","detail":{"type":"shell","command":"cargo test"}}}),
        ];
        assert!(fold(&mut p, &es));
        assert_eq!(p["turn"], 1);
        assert_eq!(p["steps"], 2);
        assert_eq!(p["turns"]["1"]["edits"][0], "/r/src/a.rs");
        assert_eq!(p["turns"]["1"]["tests"], true);
        assert!(!fold(&mut p, &es), "same page twice adds nothing");
    }
}
