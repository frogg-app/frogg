//! The local API for providers of CI jobs: HTTP on the loopback port browsers also use, below `/api/v1`.
//! The reference is plugins/workers/README.md.
//!
//! A web page can reach loopback too. It can't read the token, can't set `Host`, and gives itself away
//! with `Origin`; any one of these stops it.
use super::{
    jobs::{labels, Run, Spec, State},
    providers::State as Allowed,
    *,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use compute_worker::{builds::hex, pack, runs};
use serde::Deserialize;
use std::time::Instant;

pub const VERSION: u32 = 1;
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 6 << 20;
/// Of a job's files, before base64.
const MAX_FILES: usize = 4 << 20;
const MAX_CLIENTS: usize = 64;
const PING: Duration = Duration::from_secs(15);

/// What a program needs to find and use the API. Only this user can read the file.
pub struct Access {
    token: String,
    port: u16,
}

impl Access {
    /// A new token at every start.
    pub fn create(dir: &std::path::Path, port: u16) -> io::Result<Self> {
        let mut b = [0; 32];
        getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
        let token = hex(&b);
        let text = json!({ "version": VERSION, "url": format!("http://127.0.0.1:{port}/api/v1"), "token": token });
        let tmp = dir.join("api.json.tmp");
        let _ = fs::remove_file(&tmp);
        keys::write_private(&tmp, &serde_json::to_vec_pretty(&text)?)?;
        fs::rename(tmp, dir.join("api.json"))?;
        Ok(Self { token, port })
    }
}

/// Looks at the first line without taking it. Browsers ask for `/`.
pub fn is_api(s: &TcpStream) -> bool {
    let until = Instant::now() + Duration::from_secs(10);
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut b = [0; 32];
    let api = loop {
        let n = s.peek(&mut b).unwrap_or(0);
        if n == 0 || Instant::now() > until {
            break false;
        }
        match b[..n].iter().position(|c| *c == b' ') {
            Some(i) if n >= i + 6 => break &b[i..i + 6] == b" /api/",
            None if n == b.len() => break false,
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    let _ = s.set_read_timeout(None);
    api
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter().filter(|h| h.0 == name);
        let one = all.next()?;
        // Twice is a trick.
        all.next().is_none().then_some(one.1.as_str())
    }

    fn has(&self, name: &str) -> bool {
        self.headers.iter().any(|h| h.0 == name)
    }
}

/// A status and a sentence for the caller.
type Failure = (u16, String);

fn fail<T>(status: u16, why: impl Into<String>) -> Result<T, Failure> {
    Err((status, why.into()))
}

fn read(s: &mut TcpStream) -> Result<Request, Failure> {
    let mut b = Vec::new();
    let mut part = [0; 8192];
    let gone = |_| (400, "the request ended early".to_string());
    let end = loop {
        let n = s.read(&mut part).map_err(gone)?;
        if n == 0 {
            return fail(400, "the request ended early");
        }
        b.extend_from_slice(&part[..n]);
        if let Some(i) = b.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if b.len() > MAX_HEAD {
            return fail(431, "the request's headers are too long");
        }
    };
    let head = String::from_utf8(b[..end].to_vec()).map_err(|_| (400, "unreadable".to_string()))?;
    let mut body = b.split_off(end + 4);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers = lines.filter_map(|l| {
        let (k, v) = l.split_once(':')?;
        Some((k.to_ascii_lowercase(), v.trim().to_string()))
    });
    let mut r = Request {
        method: method.into(),
        path: path.into(),
        query: query.into(),
        headers: headers.collect(),
        body: Vec::new(),
    };
    if r.has("transfer-encoding") {
        return fail(411, "send Content-Length");
    }
    let len = match r.header("content-length") {
        Some(l) => l
            .parse()
            .map_err(|_| (400, "unreadable Content-Length".to_string()))?,
        None if r.has("content-length") => return fail(400, "two Content-Lengths"),
        None => 0usize,
    };
    if len > MAX_BODY {
        return fail(413, "the request is too large");
    }
    while body.len() < len {
        let n = s.read(&mut part).map_err(gone)?;
        if n == 0 {
            return fail(400, "the request ended early");
        }
        body.extend_from_slice(&part[..n]);
    }
    body.truncate(len);
    r.body = body;
    Ok(r)
}

/// Takes the same time wherever the first difference is.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// Everything that tells a program on this host from a web page.
fn is_local(r: &Request, port: u16) -> Result<(), Failure> {
    let host = r.header("host").unwrap_or("");
    let known = ["127.0.0.1", "localhost", "[::1]"];
    if !known.iter().any(|h| host == format!("{h}:{port}")) {
        return fail(403, "wrong Host");
    }
    // Not `Sec-Fetch-Mode`: Node's fetch sends that one too.
    if r.has("origin") || r.has("sec-fetch-site") {
        return fail(403, "web pages can't use this");
    }
    Ok(())
}

fn send(s: &mut TcpStream, status: u16, body: &Value) {
    let text = body.to_string();
    let _ = write!(
        s,
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{text}",
        if status < 400 { "OK" } else { "Error" },
        text.len()
    );
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Register {
    id: String,
    name: String,
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Submit {
    label: String,
    command: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    secret_env: BTreeMap<String, String>,
    #[serde(default)]
    files: Vec<runs::File>,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    os: String,
    #[serde(default)]
    arch: String,
    #[serde(default = "yes")]
    network: bool,
    #[serde(default = "an_hour")]
    time_limit_minutes: u16,
    #[serde(default = "ten")]
    queue_limit_minutes: u64,
}

fn yes() -> bool {
    true
}
fn an_hour() -> u16 {
    60
}
fn ten() -> u64 {
    10
}

/// Never repeats a value: it may be a secret, and the caller may log this.
fn unreadable(e: &serde_json::Error) -> Failure {
    let text = e.to_string();
    let safe = text.starts_with("unknown field") || text.starts_with("missing field");
    let what = if safe {
        text
    } else {
        format!("wrong type or not JSON, at column {}", e.column())
    };
    (400, format!("unreadable request: {what}"))
}

impl Submit {
    fn spec(self, dir: &std::path::Path) -> Result<(String, Spec), Failure> {
        let label = runs::plain(&self.label);
        if label.is_empty() {
            return fail(400, "a job needs a label");
        }
        if self.command.is_empty() || self.command[0].is_empty() {
            return fail(400, "a job needs a command");
        }
        if !(1..=runs::MAX_MINUTES).contains(&self.time_limit_minutes) {
            return fail(
                400,
                format!("timeLimitMinutes is 1 to {}", runs::MAX_MINUTES),
            );
        }
        if !(1..=1440).contains(&self.queue_limit_minutes) {
            return fail(400, "queueLimitMinutes is 1 to 1440");
        }
        if self.tools.len() > runs::MAX_PACKS {
            return fail(400, format!("at most {} tools", runs::MAX_PACKS));
        }
        if !tools::exist(dir, &self.tools, &self.os) {
            let all = self.tools.join(", ");
            return fail(
                400,
                format!("this host has no tool packs for: {}", runs::plain(&all)),
            );
        }
        let mut size = 0;
        for f in &self.files {
            if pack::inside(&f.path).is_none() {
                return fail(400, "a file's path must stay inside the job's folder");
            }
            match STANDARD.decode(&f.data) {
                Ok(b) => size += b.len(),
                Err(_) => return fail(400, "a file's data must be base64"),
            }
        }
        if size > MAX_FILES {
            return fail(413, format!("files over {} MB", MAX_FILES >> 20));
        }
        let names = self.env.keys().chain(self.secret_env.keys());
        if names
            .into_iter()
            .any(|k| k.is_empty() || k.contains(['=', '\0']))
        {
            return fail(400, "a variable's name is unusable");
        }
        let job = runs::Job {
            minutes: self.time_limit_minutes,
            command: self.command,
            env: self.env,
            secret_env: self.secret_env,
            files: self.files,
            ..Default::default()
        };
        let spec = Spec {
            os: self.os,
            arch: self.arch,
            labels: self.labels,
            tools: self.tools,
            queue_minutes: self.queue_limit_minutes,
            network: self.network,
            job,
        };
        Ok((label, spec))
    }
}

/// An answer, or a stream of lines.
enum Answer {
    One(u16, Value),
    Events(String),
    Output(Arc<Run>, u64),
}

impl Hub {
    pub fn api(&self, mut s: TcpStream) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(30)));
        if self.api_clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
            send(&mut s, 503, &json!({ "error": "too many connections" }));
        } else {
            match read(&mut s).and_then(|r| self.answer(&r)) {
                Ok(Answer::One(status, body)) => send(&mut s, status, &body),
                Ok(Answer::Events(id)) => drop(self.events(&mut s, &id)),
                Ok(Answer::Output(run, from)) => drop(self.follow(&mut s, &run, from)),
                Err((status, why)) => send(&mut s, status, &json!({ "error": why })),
            }
        }
        self.api_clients.fetch_sub(1, Ordering::SeqCst);
        // Closing with something unread would drop the answer.
        let _ = s.shutdown(Shutdown::Write);
        let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
        let _ = s.read(&mut [0; 1024]);
    }

    fn answer(&self, r: &Request) -> Result<Answer, Failure> {
        is_local(r, self.access.port)?;
        let key = r
            .header("authorization")
            .and_then(|a| a.strip_prefix("Bearer "));
        let key = key.ok_or((401, "send Authorization: Bearer <key>".to_string()))?;
        let path: Vec<_> = r.path.trim_end_matches('/').split('/').skip(1).collect();
        if path.first() != Some(&"api") || path.get(1) != Some(&"v1") {
            return fail(404, "this hub speaks /api/v1");
        }
        let json = r.header("content-type").unwrap_or("");
        if r.method == "POST" && !r.body.is_empty() && !json.starts_with("application/json") {
            return fail(415, "send Content-Type: application/json");
        }
        let one = |v| Ok(Answer::One(200, v));
        // The token is only for introducing oneself.
        if same(key, &self.access.token) {
            return match (r.method.as_str(), &path[2..]) {
                ("GET", []) => one(json!({ "version": VERSION, "hub": env!("CARGO_PKG_VERSION") })),
                ("POST", ["providers"]) => {
                    let p: Register =
                        serde_json::from_slice(&r.body).map_err(|e| unreadable(&e))?;
                    let state = self
                        .providers
                        .register(&p.id, &p.name, &p.key)
                        .map_err(|e| (409, e.to_string()))?;
                    self.report_ci();
                    one(json!({ "id": p.id, "state": state }))
                }
                _ => fail(403, "use the provider's own key for this"),
            };
        }
        let Some((id, me)) = self.providers.owner(key) else {
            return fail(401, "unknown key; register first");
        };
        let mine = |job: &str| {
            let run = self.jobs.get(job).filter(|j| j.provider == id);
            run.ok_or((404, "no such job".to_string()))
        };
        match (r.method.as_str(), &path[2..]) {
            ("GET", []) => one(json!({ "version": VERSION, "hub": env!("CARGO_PKG_VERSION") })),
            ("GET", ["provider"]) => one(json!({ "id": id, "name": me.name, "state": me.state })),
            _ if me.state != Allowed::Allowed => {
                fail(403, "a person must allow this provider in Frogg first")
            }
            ("GET", ["workers"]) => one(json!({ "workers": self.capacity() })),
            ("GET", ["events"]) => Ok(Answer::Events(id)),
            ("GET", ["jobs"]) => {
                let all = self.jobs.all();
                let all = all.iter().filter(|j| j.provider == id).map(|j| j.view());
                one(json!({ "jobs": all.collect::<Vec<_>>() }))
            }
            ("POST", ["jobs"]) => {
                let job: Submit = serde_json::from_slice(&r.body).map_err(|e| unreadable(&e))?;
                let (label, spec) = job.spec(&self.store.dir)?;
                let run = self.jobs.add(&id, &label, spec);
                let run = run.map_err(|e| (429, e.to_string()))?;
                self.report_ci();
                Ok(Answer::One(201, run.view()))
            }
            ("GET", ["jobs", job]) => one(mine(job)?.view()),
            ("DELETE", ["jobs", job]) => {
                let run = mine(job)?;
                run.cancel();
                one(run.view())
            }
            ("GET", ["jobs", job, "output"]) => {
                let from = r.query.strip_prefix("from=").map_or(Ok(0), str::parse);
                let from = from.map_err(|_| (400, "from is a number".to_string()))?;
                Ok(Answer::Output(mine(job)?, from))
            }
            _ => fail(404, "no such thing"),
        }
    }

    /// The computers, as a provider sees them.
    pub fn capacity(&self) -> Value {
        let peers = self.peers.lock().unwrap();
        let approved = self.store.approved();
        let all = peers
            .iter()
            .filter(|(code, _)| approved.contains_key(*code));
        let one = |(code, p): (&String, &Peer)| {
            let have = tools::all(&self.store.dir, &p.info.os).into_iter();
            let have = have.map(|(name, t)| json!({ "name": name, "version": t.version }));
            json!({
                "id": code, "name": p.prefs.name(&p.info), "os": p.info.os, "arch": p.info.arch,
                "version": p.info.version, "labels": labels(&p.info), "state": p.ci_state(),
                "unsandboxed": p.info.unsandboxed,
                "why": p.why, "tools": have.collect::<Vec<_>>(),
            })
        };
        Value::from_iter(all.map(one))
    }

    fn lines(s: &mut TcpStream) -> io::Result<()> {
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")
    }

    /// One JSON object per line, at the start and whenever something changed.
    fn events(&self, s: &mut TcpStream, id: &str) -> io::Result<()> {
        Self::lines(s)?;
        let (mut workers, mut jobs) = (Value::Null, HashMap::new());
        let mut said = Instant::now();
        while self.providers.allowed(id) {
            let mut new = Vec::new();
            let now = self.capacity();
            if now != workers {
                new.push(json!({ "event": "workers", "workers": now }));
                workers = now;
            }
            for j in self.jobs.all().iter().filter(|j| j.provider == id) {
                let now = j.view();
                if jobs.get(&j.id) != Some(&now) {
                    new.push(json!({ "event": "job", "job": now }));
                    jobs.insert(j.id.clone(), now);
                }
            }
            if new.is_empty() && said.elapsed() > PING {
                new.push(json!({ "event": "ping" }));
            }
            for e in &new {
                s.write_all(format!("{e}\n").as_bytes())?;
                said = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        s.write_all(format!("{}\n", json!({ "event": "blocked" })).as_bytes())
    }

    /// A job's output from `from` on, until it ends, then how it ended.
    fn follow(&self, s: &mut TcpStream, run: &Run, mut from: u64) -> io::Result<()> {
        Self::lines(s)?;
        let (mut said, mut state) = (Instant::now(), State::Ended);
        loop {
            let now = run.state();
            if now != state && now != State::Ended {
                state = now;
                let e = json!({ "event": "job", "job": run.view() });
                s.write_all(format!("{e}\n").as_bytes())?;
            }
            let (new, over) = run.output(from, Duration::from_millis(500));
            for (at, stream, data) in &new {
                // Text where it is text; `next` is where to go on after a lost connection.
                from = at + data.len() as u64;
                let e = json!({ "event": "output", "stream": stream, "at": at, "next": from,
                                "data": STANDARD.encode(data) });
                s.write_all(format!("{e}\n").as_bytes())?;
                said = Instant::now();
            }
            if over && new.is_empty() {
                let e = json!({ "event": "ended", "job": run.view() });
                return s.write_all(format!("{e}\n").as_bytes());
            }
            if said.elapsed() > PING {
                s.write_all(b"{\"event\":\"ping\"}\n")?;
                said = Instant::now();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(headers: &[(&str, &str)]) -> Request {
        Request {
            method: "GET".into(),
            path: "/api/v1".into(),
            query: String::new(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
        }
    }

    #[test]
    fn only_programs_on_this_host_get_in() {
        let ok = |h: &[(&str, &str)]| is_local(&request(h), 6971).is_ok();
        assert!(ok(&[("host", "127.0.0.1:6971")]) && ok(&[("host", "localhost:6971")]));
        // DNS rebinding: a page's own name points here.
        assert!(!ok(&[("host", "evil.test:6971")]) && !ok(&[]));
        assert!(!ok(&[("host", "127.0.0.1:80")]));
        assert!(!ok(&[("host", "127.0.0.1:6971"), ("host", "evil.test")]));
        for (k, v) in [
            ("origin", "null"),
            ("origin", "http://127.0.0.1:6971"),
            ("sec-fetch-site", "cross-site"),
        ] {
            assert!(!ok(&[("host", "127.0.0.1:6971"), (k, v)]), "{k}: {v}");
        }
    }

    #[test]
    fn errors_never_repeat_a_value() {
        let bad = r#"{"label":"x","command":["a"],"secretEnv":{"T":["hunter2"]}}"#;
        let e = serde_json::from_str::<Submit>(bad).err().unwrap();
        assert!(!unreadable(&e).1.contains("hunter2"));
        let e = serde_json::from_str::<Submit>(r#"{"label":"hunter2","comand":[]}"#).err();
        assert!(unreadable(&e.unwrap()).1.contains("comand"));
    }

    #[test]
    fn refuses_unusable_jobs() {
        let d = tempfile::tempdir().unwrap();
        let ask = |more: &str| {
            let text = format!(r#"{{"label":"x","command":["a"]{more}}}"#);
            let s: Submit = serde_json::from_str(&text).unwrap();
            s.spec(d.path()).map(drop).map_err(|e| e.0)
        };
        assert_eq!(ask(""), Ok(()));
        for bad in [
            r#","tools":["android"]"#,
            r#","timeLimitMinutes":0"#,
            r#","timeLimitMinutes":361"#,
            r#","files":[{"path":"../x","data":""}]"#,
            r#","files":[{"path":"x","data":"?"}]"#,
            r#","env":{"A=B":"x"}"#,
        ] {
            assert_eq!(ask(bad), Err(400), "{bad}");
        }
    }
}
