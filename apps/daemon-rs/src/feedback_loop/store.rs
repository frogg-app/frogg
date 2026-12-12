//! JSON stores under `site/`, ported 1:1 from `items.py` / `feedback.py`.
//!
//! Same on-disk contract as the Python tools so both can edit the same files: an exclusive
//! `flock` on `<file>.lock`, a temp file in the same directory, `rename` over the original,
//! `indent=1` pretty JSON with a trailing newline and key order preserved.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};

pub const ITEM_STATUSES: &[&str] = frogg_protocol::feedback_loop::ITEM_STATUSES;
pub const THREAD_STATES: &[&str] = frogg_protocol::feedback_loop::THREAD_STATES;

/// Who is writing. Mirrors the Python tools' `FB_ACTOR` / `FB_ACTOR_EMAIL` / `FB_META` env.
#[derive(Debug, Clone, Default)]
pub struct Actor {
    /// `FB_ACTOR=reviewer`: may mark done, approve, decide.
    pub reviewer: bool,
    pub email: Option<String>,
    /// Origin metadata for messages this call creates (`FB_META`).
    pub meta: Option<Map<String, Value>>,
}

impl Actor {
    pub fn agent() -> Self {
        Self::default()
    }
    pub fn worker() -> Self {
        Self::default()
    }
    /// A signed-in app user acting through an RPC.
    pub fn user(name: &str, id: &str) -> Self {
        let mut meta = Map::new();
        meta.insert("origin".into(), "user".into());
        meta.insert("author".into(), name.into());
        meta.insert("authorId".into(), id.into());
        meta.insert("via".into(), "app".into());
        Self {
            reviewer: true,
            email: Some(name.to_string()),
            meta: Some(meta),
        }
    }
    fn by(&self) -> String {
        self.email.clone().unwrap_or_else(|| {
            if self.reviewer {
                "reviewer".into()
            } else {
                "agent".into()
            }
        })
    }
}

pub fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    iso_seconds(secs)
}

pub fn iso_seconds(secs: u64) -> String {
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let (hh, mm, ss) = (secs % 86_400 / 3600, secs % 3600 / 60, secs % 60);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// Seconds since the epoch for an ISO-8601 UTC string (`...Z`, optional fraction). Lenient.
pub fn parse_iso(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, se) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn hex_id(prefix: char) -> String {
    let u = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}{}", &u[..8])
}

/// Python `json.dump(d, f, indent=1, ensure_ascii=False)` + `\n`.
pub fn to_python_json(v: &Value) -> Vec<u8> {
    use serde::Serialize;
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    v.serialize(&mut ser).expect("json");
    out.push(b'\n');
    out
}

pub fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn write_atomic(path: &Path, v: &Value) -> Result<()> {
    let dir = path.parent().ok_or_else(|| anyhow!("no parent"))?;
    std::fs::create_dir_all(dir)?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("x");
    let tmp = dir.join(format!(".{stem}.{}.tmp", uuid::Uuid::new_v4().simple()));
    std::fs::write(&tmp, to_python_json(v))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

struct Lock(#[allow(dead_code)] File);

fn lock(path: &Path) -> Result<Lock> {
    let lp = PathBuf::from(format!("{}.lock", path.display()));
    if let Some(d) = lp.parent() {
        std::fs::create_dir_all(d)?;
    }
    let f = OpenOptions::new().append(true).create(true).open(&lp)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: valid fd for the life of `f`; released when the file closes.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            bail!("flock {}", lp.display());
        }
    }
    Ok(Lock(f))
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    }
}

fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn items_mut(d: &mut Value) -> &mut Vec<Value> {
    if !d.is_object() && !d.is_array() {
        *d = json!({"items": []});
    }
    if d.is_array() {
        return d.as_array_mut().unwrap();
    }
    let o = d.as_object_mut().unwrap();
    if !o.get("items").is_some_and(Value::is_array) {
        o.insert("items".into(), json!([]));
    }
    o.get_mut("items").unwrap().as_array_mut().unwrap()
}

fn feedback_mut(d: &mut Value) -> &mut Vec<Value> {
    if !d.is_object() {
        *d = json!({"feedback": []});
    }
    let o = d.as_object_mut().unwrap();
    if !o.get("feedback").is_some_and(Value::is_array) {
        o.insert("feedback".into(), json!([]));
    }
    o.get_mut("feedback").unwrap().as_array_mut().unwrap()
}

fn id_of(v: &Value) -> String {
    s(v.get("id").unwrap_or(&Value::Null))
}

fn arr<'a>(o: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    let m = o.as_object_mut().expect("object");
    if !m.get(key).is_some_and(Value::is_array) {
        m.insert(key.into(), json!([]));
    }
    m.get_mut(key).unwrap().as_array_mut().unwrap()
}

/// Item ops from `items.py`.
#[derive(Debug, Clone)]
pub enum ItemOp {
    Status {
        status: String,
        note: String,
    },
    Order(f64),
    Assign(Vec<String>),
    Agent(AgentEv),
    #[cfg_attr(not(test), allow(dead_code))]
    Set {
        field: String,
        value: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentEv {
    Start,
    Review,
    End,
}

#[derive(Debug, Clone)]
pub struct Store {
    pub site: PathBuf,
}

impl Store {
    pub fn new(site: impl Into<PathBuf>) -> Self {
        Self { site: site.into() }
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.site.join(name)
    }
    pub fn items_path(&self) -> PathBuf {
        self.path("items.json")
    }
    pub fn feedback_path(&self) -> PathBuf {
        self.path("feedback.json")
    }
    pub fn archive_path(&self) -> PathBuf {
        self.path("archive.json")
    }

    pub fn items(&self) -> Value {
        read_json(&self.items_path()).unwrap_or_else(|| json!({"items": []}))
    }
    pub fn feedback(&self) -> Value {
        read_json(&self.feedback_path()).unwrap_or_else(|| json!({"feedback": []}))
    }
    pub fn item_list(&self) -> Vec<Value> {
        let mut d = self.items();
        items_mut(&mut d).clone()
    }
    pub fn threads(&self) -> Vec<Value> {
        let mut d = self.feedback();
        feedback_mut(&mut d).clone()
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn thread(&self, fid: &str) -> Option<Value> {
        self.threads().into_iter().find(|t| id_of(t) == fid)
    }
    pub fn item(&self, id: &str) -> Option<Value> {
        self.item_list().into_iter().find(|t| id_of(t) == id)
    }

    // ---------------- items.py ----------------

    /// `items.py status|order|assign|agent|set`. Returns the item after the edit; `None` for
    /// the page Chat (`lead`), which is never a ticket.
    pub fn item_op(&self, iid: &str, op: ItemOp, actor: &Actor) -> Result<Option<Value>> {
        let iid = iid.trim_start_matches('#').to_string();
        if matches!(iid.to_lowercase().as_str(), "lead" | "chat") {
            return Ok(None);
        }
        let f = self.items_path();
        let _l = lock(&f)?;
        let mut d = read_json(&f).unwrap_or_else(|| json!({"items": []}));
        let now = now();
        let items = items_mut(&mut d);
        let idx = match items.iter().position(|x| id_of(x) == iid) {
            Some(i) => i,
            None => {
                items.push(
                    json!({"id": iid, "title": iid, "area": "", "status": "pending",
                    "statusNote": "", "updatedAt": now, "renders": [], "notes": ""}),
                );
                items.len() - 1
            }
        };
        let it = items[idx].as_object_mut().unwrap();
        let touch = !matches!(op, ItemOp::Order(_));
        match op {
            ItemOp::Status { status, note } => {
                let mut st = status.to_lowercase();
                if st == "noui" {
                    st = "no-ui".into();
                }
                if st == "review" || st == "inreview" {
                    st = "in-review".into();
                }
                if st == "done" && !actor.reviewer {
                    st = "in-review".into();
                }
                if !ITEM_STATUSES.contains(&st.as_str()) {
                    bail!("bad status {status:?}");
                }
                it.insert("status".into(), st.into());
                it.insert("statusNote".into(), note.into());
            }
            ItemOp::Order(n) => {
                let r = (n * 1e6).round() / 1e6;
                it.insert("order".into(), json!(r));
            }
            ItemOp::Assign(names) => {
                let mut seen: Vec<String> = Vec::new();
                for n in names {
                    let n = trunc(n.trim(), 64);
                    if !n.is_empty() && !seen.contains(&n) {
                        seen.push(n);
                    }
                }
                seen.truncate(10);
                if seen.is_empty() {
                    it.remove("assignees");
                } else {
                    it.insert("assignees".into(), json!(seen));
                }
            }
            ItemOp::Set { field, value } => {
                if !["title", "area", "notes", "statusNote"].contains(&field.as_str()) {
                    bail!("bad field {field}");
                }
                it.insert(field, value.into());
            }
            ItemOp::Agent(ev) => {
                let cur = it.get("status").map(s).unwrap_or_default();
                match ev {
                    AgentEv::Start => {
                        if cur != "iterating" && cur != "rendering" {
                            it.insert(
                                "prevStatus".into(),
                                it.get("status").cloned().unwrap_or(Value::Null),
                            );
                            it.insert("status".into(), "iterating".into());
                        }
                    }
                    AgentEv::Review => {
                        if cur != "done" {
                            it.insert("status".into(), "in-review".into());
                        }
                        it.remove("prevStatus");
                    }
                    AgentEv::End => {
                        if cur == "iterating" || cur == "rendering" {
                            let prev = it.remove("prevStatus").map(|v| s(&v)).unwrap_or_default();
                            let back = if prev.is_empty() { "open".into() } else { prev };
                            it.insert("status".into(), back.into());
                        } else {
                            it.remove("prevStatus");
                        }
                    }
                }
            }
        }
        if touch {
            it.insert("updatedAt".into(), now.into());
        }
        let out = Value::Object(it.clone());
        write_atomic(&f, &d)?;
        Ok(Some(out))
    }

    /// `items.py archive <id>`.
    pub fn archive(&self, iid: &str, actor: &Actor) -> Result<Vec<String>> {
        self.archive_impl(Some(iid), None, actor)
    }
    /// `items.py archive-done [days]` (0 = all done/no-ui).
    pub fn archive_done(&self, days: f64, actor: &Actor) -> Result<Vec<String>> {
        self.archive_impl(None, Some(days), actor)
    }

    fn archive_impl(
        &self,
        iid: Option<&str>,
        days: Option<f64>,
        actor: &Actor,
    ) -> Result<Vec<String>> {
        let f = self.items_path();
        let a = self.archive_path();
        let _l = lock(&f)?;
        let mut d = read_json(&f).unwrap_or_else(|| json!({"items": []}));
        let mut ad = read_json(&a).unwrap_or_else(|| json!({"items": []}));
        let now = now();
        let by = actor.by();
        let items = items_mut(&mut d);
        let pick: Vec<usize> = match (iid, days) {
            (Some(iid), _) => {
                let p: Vec<usize> = items
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| id_of(x) == iid)
                    .map(|(i, _)| i)
                    .collect();
                if p.is_empty() {
                    bail!("no item #{iid}");
                }
                p
            }
            (None, days) => {
                let days = days.unwrap_or(0.0);
                let nowsecs = parse_iso(&now).unwrap_or(0);
                let cut = iso_seconds(nowsecs.saturating_sub((days * 86_400.0) as u64));
                items
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| {
                        let st = x.get("status").map(s).unwrap_or_default();
                        (st == "done" || st == "no-ui")
                            && (days == 0.0 || x.get("updatedAt").map(s).unwrap_or_default() <= cut)
                    })
                    .map(|(i, _)| i)
                    .collect()
            }
        };
        let mut moved = Vec::new();
        let mut taken = Vec::new();
        for i in pick.into_iter().rev() {
            taken.push(items.remove(i));
        }
        taken.reverse();
        let arch = items_mut(&mut ad);
        for mut it in taken {
            let id = id_of(&it);
            let o = it.as_object_mut().unwrap();
            o.insert("archivedAt".into(), now.clone().into());
            o.insert("archivedBy".into(), by.clone().into());
            arch.retain(|x| id_of(x) != id);
            arch.push(it);
            moved.push(id);
        }
        if !moved.is_empty() {
            write_atomic(&a, &ad)?;
            write_atomic(&f, &d)?;
        }
        Ok(moved)
    }

    /// `items.py restore <id>`.
    pub fn restore(&self, iid: &str) -> Result<Vec<String>> {
        let f = self.items_path();
        let a = self.archive_path();
        let _l = lock(&f)?;
        let mut d = read_json(&f).unwrap_or_else(|| json!({"items": []}));
        let mut ad = read_json(&a).unwrap_or_else(|| json!({"items": []}));
        let arch = items_mut(&mut ad);
        let i = arch
            .iter()
            .position(|x| id_of(x) == iid)
            .ok_or_else(|| anyhow!("#{iid} is not archived"))?;
        let mut it = arch.remove(i);
        let o = it.as_object_mut().unwrap();
        o.remove("archivedAt");
        o.remove("archivedBy");
        o.insert("updatedAt".into(), now().into());
        let items = items_mut(&mut d);
        items.push(it);
        let key = |x: &Value| {
            let id = id_of(x);
            if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                id.parse::<f64>().unwrap_or(1e9)
            } else {
                1e9
            }
        };
        items.sort_by(|a, b| {
            key(a)
                .partial_cmp(&key(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        write_atomic(&a, &ad)?;
        write_atomic(&f, &d)?;
        Ok(vec![iid.to_string()])
    }

    // ---------------- feedback.py ----------------

    fn feedback_edit<R>(
        &self,
        actor: &Actor,
        f: impl FnOnce(&mut Vec<Value>, &str) -> Result<(R, Option<(String, AgentEv)>)>,
    ) -> Result<R> {
        let p = self.feedback_path();
        let (r, ev) = {
            let _l = lock(&p)?;
            let mut d = read_json(&p).unwrap_or_else(|| json!({"feedback": []}));
            let fb = feedback_mut(&mut d);
            let counts: Vec<(String, usize)> = fb
                .iter()
                .map(|x| {
                    (
                        id_of(x),
                        x.get("messages")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len),
                    )
                })
                .collect();
            let t = now();
            let (r, ev) = f(fb, &t)?;
            // stamp origin metadata on messages this call created
            for x in fb.iter_mut() {
                let id = id_of(x);
                let old = counts.iter().find(|(i, _)| *i == id).map_or(0, |(_, n)| *n);
                if let Some(ms) = x.get_mut("messages").and_then(Value::as_array_mut) {
                    for m in ms.iter_mut().skip(old) {
                        stamp(m, actor);
                    }
                }
            }
            write_atomic(&p, &d)?;
            (r, ev)
        };
        if let Some((item, ev)) = ev {
            if item != "lead" {
                if let Err(e) = self.item_op(&item, ItemOp::Agent(ev), &Actor::worker()) {
                    tracing::warn!("items agent {item}: {e}");
                }
            }
        }
        Ok(r)
    }

    /// `feedback.py add`: a new thread.
    pub fn add_thread(
        &self,
        item_id: &str,
        text: &str,
        author: &str,
        atts: &[Value],
        actor: &Actor,
    ) -> Result<Value> {
        let atts: Vec<Value> = atts.iter().take(10).cloned().collect();
        self.feedback_edit(actor, |fb, t| {
            let author = trunc(author, 60);
            let mut m = json!({"role": "reviewer", "author": if author.is_empty() {"reviewer".to_string()} else {author.clone()},
                "text": text, "at": t, "forwarded": false});
            if !atts.is_empty() {
                m["attachments"] = json!(atts);
            }
            let out = json!({"id": hex_id('f'), "itemId": item_id, "text": text, "author": author,
                "createdAt": t, "state": "new", "history": [], "messages": [m]});
            fb.push(out);
            Ok((fb.len() - 1, None))
        })
        .map(|i| self.threads()[i].clone())
    }

    /// `feedback.py msg <fid> <role> <author> <text>`.
    pub fn msg(
        &self,
        fid: &str,
        role: &str,
        author: &str,
        text: &str,
        atts: &[Value],
        actor: &Actor,
    ) -> Result<Value> {
        if role != "reviewer" && role != "agent" {
            bail!("role must be reviewer|agent");
        }
        let atts: Vec<Value> = atts.iter().take(10).cloned().collect();
        self.feedback_edit(actor, |fb, t| {
            let x = fb.iter_mut().find(|x| id_of(x) == fid).ok_or_else(|| anyhow!("no feedback {fid}"))?;
            let text: String = trunc(text.trim(), 4000);
            if text.is_empty() && atts.is_empty() {
                bail!("empty");
            }
            let a = trunc(author, 60);
            let mut m = json!({"role": role, "author": if a.is_empty() {role.to_string()} else {a}, "text": text, "at": t});
            if !atts.is_empty() {
                m["attachments"] = json!(atts);
            }
            let state = x.get("state").map(s).unwrap_or_default();
            if role == "reviewer" {
                m["forwarded"] = false.into();
                arr(x, "messages").push(m.clone());
                if ["addressed", "failed", "in-review"].contains(&state.as_str()) {
                    let cr = state == "in-review";
                    x["state"] = "new".into();
                    arr(x, "history").push(json!({"state": "new", "at": t,
                        "note": if cr {"changes requested"} else {"reopened by reviewer reply"}}));
                    let ms = arr(x, "messages");
                    let at = ms.len() - 1;
                    ms.insert(at, json!({"role": "reviewer", "author": "status", "status": "changes",
                        "text": if cr {"Changes requested"} else {"Reopened"}, "at": t,
                        "origin": "system", "via": "script"}));
                }
            } else {
                arr(x, "messages").push(m.clone());
            }
            Ok((x.clone(), None))
        })
    }

    /// `feedback.py state|review|addressed|approve`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_state(
        &self,
        fid: &str,
        cmd: &str,
        state: Option<&str>,
        note: Option<&str>,
        agent: Option<&str>,
        agent_name: Option<&str>,
        renders: bool,
        actor: &Actor,
    ) -> Result<Value> {
        let mut st = match cmd {
            "approve" => {
                if !actor.reviewer {
                    bail!("approve is reviewer-only");
                }
                "addressed".to_string()
            }
            "addressed" | "review" => "in-review".to_string(),
            _ => state.unwrap_or_default().to_string(),
        };
        if st == "addressed" && !actor.reviewer {
            st = "in-review".into();
        }
        if !THREAD_STATES.contains(&st.as_str()) {
            bail!("bad state {st}");
        }
        let ev = match st.as_str() {
            "in-progress" => Some(AgentEv::Start),
            "in-review" => Some(AgentEv::Review),
            "failed" => Some(AgentEv::End),
            _ => None,
        };
        let email = actor.email.clone();
        let reviewer = actor.reviewer;
        self.feedback_edit(actor, |fb, t| {
            let x = fb.iter_mut().find(|x| id_of(x) == fid).ok_or_else(|| anyhow!("no feedback {fid}"))?;
            x["state"] = st.clone().into();
            if let Some(n) = note {
                x["note"] = n.into();
            }
            if let Some(a) = agent {
                x["agentId"] = a.into();
            }
            if let Some(a) = agent_name.filter(|a| !a.is_empty()) {
                x["agentName"] = a.into();
            }
            let o = x.as_object_mut().unwrap();
            if st == "in-progress" && !o.contains_key("startedAt") {
                o.insert("startedAt".into(), t.into());
            }
            if st == "addressed" {
                o.insert("addressedAt".into(), t.into());
            }
            if st == "in-review" {
                o.insert("reviewAt".into(), t.into());
            }
            if renders {
                o.insert("rendersRefreshedAt".into(), t.into());
            }
            let nt = note.unwrap_or("");
            let sfx = if nt.is_empty() { String::new() } else { format!(": {nt}") };
            let ms = arr(x, "messages");
            let last = ms.last().cloned().unwrap_or(Value::Null);
            let last_is = |k: &str| last.get("author").map(s).as_deref() == Some("status") && last.get("status").map(s).as_deref() == Some(k);
            if let (true, Some(a)) = (st == "in-progress", agent) {
                if !ms.iter().any(|m| m.get("status").map(s).as_deref() == Some("in-progress") && m.get("agentId").map(s).as_deref() == Some(a)) {
                    ms.push(json!({"role": "agent", "author": "status", "status": "in-progress", "agentId": a,
                        "text": format!("In progress, agent {}", trunc(a, 8)), "at": t}));
                }
            } else if ["addressed", "failed", "in-review"].contains(&st.as_str())
                && last_is(&st)
                && last.get("text").map(s).unwrap_or_default().ends_with(nt)
            {
            } else if st == "waiting" {
                if last.get("status").map(s).as_deref() != Some("waiting") {
                    ms.push(json!({"role": "agent", "author": "status", "status": "waiting",
                        "text": "Waiting on you: approve or request changes", "at": t}));
                }
            } else if st == "in-review" {
                ms.push(json!({"role": "agent", "author": "status", "status": "in-review", "text": format!("In review{sfx}"), "at": t}));
            } else if st == "addressed" {
                let mut m = json!({"role": if reviewer {"reviewer"} else {"agent"}, "author": "status", "status": "addressed",
                    "text": format!("{}{sfx}", if cmd == "approve" {"Approved"} else {"Addressed"}), "at": t});
                if cmd == "approve" {
                    if let Some(e) = email.as_ref() {
                        m["by"] = e.clone().into();
                        m["text"] = format!("{} by {e}", s(&m["text"])).into();
                        ms.push(m);
                        x["approvedBy"] = e.clone().into();
                    } else {
                        ms.push(m);
                    }
                } else {
                    ms.push(m);
                }
            } else if st == "failed" {
                ms.push(json!({"role": "agent", "author": "status", "status": "failed", "text": format!("Failed{sfx}"), "at": t}));
            }
            let mut h = json!({"state": st, "at": t});
            if let Some(n) = note {
                h["note"] = n.into();
            }
            if let Some(a) = agent {
                h["agentId"] = a.into();
            }
            arr(x, "history").push(h);
            let item = x.get("itemId").map(s).unwrap_or_default();
            Ok((x.clone(), ev.map(|e| (item, e))))
        })
    }

    /// `feedback.py cancelled <fid> <by>`.
    pub fn cancelled(&self, fid: &str, by: &str, actor: &Actor) -> Result<Value> {
        self.feedback_edit(actor, |fb, t| {
            let x = fb.iter_mut().find(|x| id_of(x) == fid).ok_or_else(|| anyhow!("no feedback {fid}"))?;
            let txt = format!("Task cancelled by {}", trunc(by, 60));
            x["state"] = "failed".into();
            x["note"] = txt.clone().into();
            arr(x, "history").push(json!({"state": "failed", "at": t, "note": txt}));
            arr(x, "messages").push(json!({"role": "reviewer", "author": "status", "status": "failed", "text": txt, "at": t, "forwarded": true}));
            let item = x.get("itemId").map(s).unwrap_or_default();
            Ok((x.clone(), Some((item, AgentEv::End))))
        })
    }

    /// `feedback.py moved <itemId> <text>`.
    pub fn moved(&self, item_id: &str, text: &str, actor: &Actor) -> Result<Value> {
        self.feedback_edit(actor, |fb, t| {
            let chip = json!({"role": "reviewer", "author": "status", "status": "moved", "text": trunc(text, 200), "at": t, "forwarded": true});
            if let Some(x) = fb.iter_mut().rev().find(|x| x.get("itemId").map(s).as_deref() == Some(item_id)) {
                arr(x, "messages").push(chip);
                return Ok((x.clone(), None));
            }
            let out = json!({"id": hex_id('f'), "itemId": item_id, "text": "", "author": "status", "createdAt": t,
                "state": "note", "history": [], "messages": [chip]});
            fb.push(out.clone());
            Ok((out, None))
        })
    }

    /// `feedback.py decide <actionId> <confirmed|cancelled>` (reviewer only).
    pub fn decide(&self, action_id: &str, decision: &str, actor: &Actor) -> Result<Value> {
        if !actor.reviewer {
            bail!("decide is reviewer-only");
        }
        if decision != "confirmed" && decision != "cancelled" {
            bail!("decision must be confirmed|cancelled");
        }
        let who = actor.email.clone().unwrap_or_else(|| "reviewer".into());
        self.feedback_edit(actor, |fb, t| {
            let mut hit = None;
            for (xi, x) in fb.iter().enumerate() {
                for (mi, m) in x.get("messages").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    if m.get("action").and_then(|a| a.get("id")).map(s).as_deref() == Some(action_id) {
                        hit = Some((xi, mi));
                    }
                }
            }
            let (xi, mi) = hit.ok_or_else(|| anyhow!("no action {action_id}"))?;
            let x = &mut fb[xi];
            let act = &mut x["messages"][mi]["action"];
            let cur = act.get("state").map(s).unwrap_or_default();
            if cur != "proposed" {
                bail!("action already {cur}");
            }
            act["state"] = decision.into();
            act["decidedAt"] = t.into();
            if who != "reviewer" {
                act["decidedBy"] = who.clone().into();
            }
            let act = act.clone();
            arr(x, "messages").push(json!({"role": "reviewer", "author": who,
                "text": format!("{} action {}: {}", if decision == "confirmed" {"Confirmed"} else {"Cancelled"}, s(&act["id"]), s(&act["title"])),
                "at": t, "forwarded": false, "decision": {"id": act["id"], "state": decision}}));
            Ok((act, None))
        })
    }

    /// `feedback.py ack <fid> <text>`.
    pub fn ack(&self, fid: &str, text: &str) -> Result<()> {
        self.feedback_edit(&Actor::worker(), |fb, t| {
            let x = fb
                .iter_mut()
                .find(|x| id_of(x) == fid)
                .ok_or_else(|| anyhow!("no feedback {fid}"))?;
            let txt = trunc(text, 200);
            if x.get("ack").and_then(|a| a.get("text")).map(s).as_deref() != Some(txt.as_str()) {
                x["ack"] = json!({"text": txt, "at": t});
            }
            Ok(((), None))
        })
    }

    /// `feedback.py forwarded <fid>`.
    pub fn forwarded(&self, fid: &str) -> Result<()> {
        self.feedback_edit(&Actor::worker(), |fb, _| {
            let x = fb
                .iter_mut()
                .find(|x| id_of(x) == fid)
                .ok_or_else(|| anyhow!("no feedback {fid}"))?;
            for m in arr(x, "messages").iter_mut() {
                if m.get("role").map(s).as_deref() == Some("reviewer") {
                    m["forwarded"] = true.into();
                }
            }
            Ok(((), None))
        })
    }
}

/// `feedback.py stamp`: origin metadata for a message this call created.
fn stamp(m: &mut Value, actor: &Actor) {
    let Some(o) = m.as_object_mut() else { return };
    if o.contains_key("origin") {
        return;
    }
    let is_status = o.get("author").map(s).as_deref() == Some("status");
    let has_decision = o.get("decision").is_some_and(|d| !d.is_null());
    if is_status || (has_decision && actor.meta.is_none()) {
        o.insert("origin".into(), "system".into());
        o.insert("via".into(), "script".into());
        return;
    }
    if let Some(meta) = &actor.meta {
        for k in ["origin", "author", "authorId", "via", "onBehalfOf"] {
            if let Some(v) = meta.get(k).filter(|v| !s(v).is_empty()) {
                o.insert(k.into(), trunc(&s(v), 80).into());
            }
        }
        o.entry("origin").or_insert("agent".into());
        o.entry("via").or_insert("api".into());
        return;
    }
    let author = o.get("author").map(s).unwrap_or_default();
    o.insert("origin".into(), "agent".into());
    o.insert(
        "authorId".into(),
        if author.is_empty() {
            "agent".into()
        } else {
            author.into()
        },
    );
    o.insert("via".into(), "script".into());
    if o.get("role").map(s).as_deref() == Some("reviewer") {
        o.insert("onBehalfOf".into(), "reviewer".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trip() {
        let t = 1_793_000_000;
        assert_eq!(parse_iso(&iso_seconds(t)), Some(t));
        assert_eq!(
            parse_iso("2026-11-01T09:00:00.123Z"),
            parse_iso("2026-11-01T09:00:00Z")
        );
    }

    #[test]
    fn python_json_format() {
        let v: Value = serde_json::from_str(r#"{"b":[1,{"c":"é"}],"a":[],"o":1.5}"#).unwrap();
        assert_eq!(
            String::from_utf8(to_python_json(&v)).unwrap(),
            "{\n \"b\": [\n  1,\n  {\n   \"c\": \"é\"\n  }\n ],\n \"a\": [],\n \"o\": 1.5\n}\n"
        );
    }
}
