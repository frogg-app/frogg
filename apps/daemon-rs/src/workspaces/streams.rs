//! `checkout.streams.get_graph.request`: the release-streams graph. A port of
//! `services/release-streams/` (`config.ts`, `graph.ts`, `release-streams-service.ts`) and the
//! ordering half of `@frogg/protocol/release-version`. Field order follows Node's object
//! literals and spreads, so the payload serialises byte-identically.

use super::git::{self, Opts, READ};
use super::{has_str, opt_is, Outcome};
use futures_util::future::join_all;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

const REQUEST: &str = "checkout.streams.get_graph.request";
const RESPONSE: &str = "checkout.streams.get_graph.response";

pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some(REQUEST)
        && has_str(message, "requestId")
        && has_str(message, "cwd")
        && opt_is(message, "fetch", Value::is_boolean)
}

pub async fn handle(message: &Value) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let fetch = message.get("fetch").and_then(Value::as_bool) == Some(true);
    let cwd = git::expand_tilde(&reply_cwd);
    let empty = |error: Value| {
        json!({
            "cwd": reply_cwd, "config": null, "streams": [], "flows": [], "changes": [],
            "events": [], "truncated": false, "fetchedAt": null, "fetchError": null,
            "requestId": request_id, "error": error,
        })
    };
    let Some(repo_root) = git::worktree_root(&cwd).await else {
        let error = json!({ "code": "NOT_GIT_REPO", "message": "Not a git repository" });
        return Some(Outcome::reply(RESPONSE, empty(error)));
    };
    let payload = match get_release_streams(&repo_root, fetch).await {
        Ok(result) => {
            let mut payload = Map::new();
            payload.insert("cwd".into(), json!(reply_cwd));
            payload.extend(result);
            payload.insert("error".into(), Value::Null);
            payload.insert("requestId".into(), json!(request_id));
            Value::Object(payload)
        }
        Err(err) => empty(json!({ "code": "UNKNOWN", "message": err.to_string() })),
    };
    Some(Outcome::reply(RESPONSE, payload))
}

// ---------------------------------------------------------------------------------------------
// release-streams-service.ts: a shared, short-lived result per repo and a rate-limited fetch.

const SHARED_TTL_MS: i64 = 10_000;
const FETCH_INTERVAL_MS: i64 = 60_000;

#[derive(Default)]
struct Entry {
    result: Option<Map<String, Value>>,
    computed_at: i64,
    fetched_at: Option<i64>,
}

type Entries = Mutex<HashMap<String, Arc<tokio::sync::Mutex<Entry>>>>;
static ENTRIES: LazyLock<Entries> = LazyLock::new(Default::default);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// `getReleaseStreams`. A request that arrives while another computes for the same repo shares
/// that computation's result, as Node's `inFlight` promise does.
async fn get_release_streams(repo_root: &str, fetch: bool) -> anyhow::Result<Map<String, Value>> {
    let slot = ENTRIES
        .lock()
        .unwrap()
        .entry(repo_root.to_string())
        .or_default()
        .clone();
    let mut entry = match slot.try_lock() {
        Ok(entry) => entry,
        Err(_) => {
            let entry = slot.lock().await;
            if let Some(result) = &entry.result {
                return Ok(result.clone());
            }
            entry
        }
    };
    let wants_fetch = fetch
        && entry
            .fetched_at
            .is_none_or(|at| now_ms() - at > FETCH_INTERVAL_MS);
    if let Some(result) = &entry.result {
        if !wants_fetch && now_ms() - entry.computed_at < SHARED_TTL_MS {
            return Ok(result.clone());
        }
    }
    let git = Git(repo_root.to_string());
    let remotes: Vec<String> = git
        .run(&["remote"])
        .await?
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    let config = resolve_config(read_raw(repo_root).as_ref(), &remotes);
    let mut fetch_error = Value::Null;
    if wants_fetch {
        match fetch_streams(repo_root, &config).await {
            Ok(()) => entry.fetched_at = Some(now_ms()),
            Err(err) => {
                let message = err.to_string();
                fetch_error = json!(message.split('\n').next().unwrap_or(""));
            }
        }
    }
    let mut result = build_graph(&git, &config).await;
    result.insert("config".into(), config.to_json());
    result.insert(
        "fetchedAt".into(),
        entry
            .fetched_at
            .map_or(Value::Null, |at| json!(super::worktrees::iso_millis(at))),
    );
    result.insert("fetchError".into(), fetch_error);
    entry.result = Some(result.clone());
    entry.computed_at = now_ms();
    Ok(result)
}

async fn fetch_streams(repo_root: &str, config: &Config) -> anyhow::Result<()> {
    let opts = Opts {
        timeout: Duration::from_millis(90_000),
        read_only: false,
        by_user: true,
        accept: &[0],
    };
    git::run(repo_root, &["fetch", "--quiet", "--tags", "origin"], opts).await?;
    if let Some(up) = &config.upstream {
        let heads = format!("+refs/heads/*:refs/remotes/{}/*", up.remote);
        let tags = format!("+refs/tags/*:refs/remotes/{}/tags/*", up.remote);
        let args = ["fetch", "--quiet", "--no-tags", &up.remote, &heads, &tags];
        git::run(repo_root, &args, opts).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// config.ts

#[derive(Debug, Clone, PartialEq)]
pub struct Upstream {
    pub remote: String,
    pub repository: Option<String>,
    pub development: String,
    pub stable: String,
    pub follow: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub development: String,
    pub stable: String,
    pub next: Option<String>,
    pub upstream: Option<Upstream>,
    pub declared: bool,
}

impl Config {
    fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("development".into(), json!(self.development));
        out.insert("stable".into(), json!(self.stable));
        if let Some(next) = &self.next {
            out.insert("next".into(), json!(next));
        }
        out.insert(
            "upstream".into(),
            self.upstream.as_ref().map_or(Value::Null, |u| {
                json!({ "remote": u.remote, "repository": u.repository,
                    "development": u.development, "stable": u.stable, "follow": u.follow })
            }),
        );
        out.insert("declared".into(), json!(self.declared));
        Value::Object(out)
    }
}

/// `readReleaseStreamsRaw`: frogg.json's "streams", None for absent, null or unreadable.
fn read_raw(repo_root: &str) -> Option<Value> {
    let text = std::fs::read_to_string(std::path::Path::new(repo_root).join("frogg.json")).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    json.get("streams").filter(|v| !v.is_null()).cloned()
}

#[derive(Default)]
struct RawUpstream {
    remote: Option<String>,
    repository: Option<String>,
    development: Option<String>,
    stable: Option<String>,
    follow: Option<String>,
}

#[derive(Default)]
struct RawStreams {
    development: Option<String>,
    stable: Option<String>,
    next: Option<String>,
    upstream: Option<RawUpstream>,
}

/// `FroggStreamsConfigSchema.safeParse`: None when the shape is invalid.
fn parse_raw(raw: &Value) -> Option<RawStreams> {
    fn opt_str(obj: &Map<String, Value>, key: &str) -> Result<Option<String>, ()> {
        match obj.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(()),
        }
    }
    let obj = raw.as_object()?;
    let upstream = match obj.get("upstream") {
        None => None,
        Some(Value::Object(up)) => {
            let follow = opt_str(up, "follow").ok()?;
            if follow
                .as_deref()
                .is_some_and(|f| f != "stable" && f != "development")
            {
                return None;
            }
            opt_str(up, "suffix").ok()?;
            Some(RawUpstream {
                remote: opt_str(up, "remote").ok()?,
                repository: opt_str(up, "repository").ok()?,
                development: opt_str(up, "development").ok()?,
                stable: opt_str(up, "stable").ok()?,
                follow,
            })
        }
        Some(_) => return None,
    };
    Some(RawStreams {
        development: opt_str(obj, "development").ok()?,
        stable: opt_str(obj, "stable").ok()?,
        next: opt_str(obj, "next").ok()?,
        upstream,
    })
}

fn branch(value: Option<&str>, fallback: &str) -> String {
    match value {
        Some(v)
            if !v.is_empty()
                && !v.starts_with('-')
                && v.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-')
                }) =>
        {
            v.to_string()
        }
        _ => fallback.to_string(),
    }
}

fn is_repository(value: &str) -> bool {
    let word = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    };
    matches!(value.split_once('/'), Some((owner, name)) if word(owner) && word(name))
}

/// `resolveReleaseStreamsConfig`.
pub fn resolve_config(raw: Option<&Value>, remotes: &[String]) -> Config {
    let empty = Value::Object(Map::new());
    let parsed = parse_raw(raw.unwrap_or(&empty));
    let declared = parsed.is_some() && raw.is_some();
    let streams = parsed.unwrap_or_default();
    let development = branch(streams.development.as_deref(), "main");
    let mut stable = branch(streams.stable.as_deref(), "stable");
    if stable == development {
        stable = if development == "stable" {
            "release"
        } else {
            "stable"
        }
        .into();
    }
    let next = Some(branch(streams.next.as_deref(), "frogg-next"))
        .filter(|n| *n != development && *n != stable);
    let has_remote = |r: &str| remotes.iter().any(|x| x == r);
    let declared_up = streams.upstream;
    let upstream = (declared_up.is_some() || has_remote("upstream")).then(|| {
        let up = declared_up.unwrap_or_default();
        Upstream {
            remote: branch(up.remote.as_deref(), "upstream"),
            repository: up.repository.filter(|r| is_repository(r)),
            development: branch(up.development.as_deref(), "main"),
            stable: branch(up.stable.as_deref(), "stable"),
            follow: up.follow.unwrap_or_else(|| "stable".into()),
        }
    });
    Config {
        development,
        stable,
        next,
        upstream: upstream.filter(|u| has_remote(&u.remote)),
        declared,
    }
}

// ---------------------------------------------------------------------------------------------
// release-version.ts (ordering)

const UPSTREAM_CHANNELS: [&str; 10] = [
    "alpha", "beta", "rc", "pre", "preview", "next", "canary", "dev", "nightly", "snapshot",
];

fn is_channel(id: &str) -> bool {
    UPSTREAM_CHANNELS.contains(&id.to_lowercase().as_str())
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

struct Version {
    core: [f64; 3],
    upstream: Option<String>,
    downstream: Option<String>,
}

fn parse_version(value: &str) -> Option<Version> {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    let (core, pre) = match value.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (value, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 || !parts.iter().all(|p| is_digits(p)) {
        return None;
    }
    if let Some(pre) = pre {
        if pre.is_empty()
            || !pre
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
    }
    let (upstream, downstream) = match pre {
        None => (None, None),
        Some(pre) => {
            let ids: Vec<&str> = pre.split('.').collect();
            if !is_channel(ids[0]) {
                (None, Some(pre.to_string()))
            } else {
                let mut boundary = 1;
                while boundary < ids.len()
                    && (is_digits(ids[boundary]) || is_channel(ids[boundary]))
                {
                    boundary += 1;
                }
                let down = ids[boundary..].join(".");
                (
                    Some(ids[..boundary].join(".")),
                    (!down.is_empty()).then_some(down),
                )
            }
        }
    };
    let num = |s: &str| s.parse::<f64>().unwrap_or(f64::INFINITY);
    Some(Version {
        core: [num(parts[0]), num(parts[1]), num(parts[2])],
        upstream,
        downstream,
    })
}

fn compare_identifiers(a: &str, b: &str) -> Ordering {
    let left: Vec<&str> = a.split('.').collect();
    let right: Vec<&str> = b.split('.').collect();
    for i in 0..left.len().max(right.len()) {
        let (Some(l), Some(r)) = (left.get(i), right.get(i)) else {
            return if left.len() <= i {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        };
        let ord = match (is_digits(l), is_digits(r)) {
            (true, true) => {
                let (ln, rn) = (l.parse::<f64>().unwrap(), r.parse::<f64>().unwrap());
                ln.partial_cmp(&rn).unwrap_or(Ordering::Equal)
            }
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => l.cmp(r),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

fn compare_versions(a: &Version, b: &Version) -> Ordering {
    for i in 0..3 {
        match a.core[i].partial_cmp(&b.core[i]) {
            Some(Ordering::Equal) | None => {}
            Some(ord) => return ord,
        }
    }
    let upstream = match (&a.upstream, &b.upstream) {
        (x, y) if x == y => Ordering::Equal,
        (None, _) => Ordering::Greater,
        (_, None) => Ordering::Less,
        (Some(x), Some(y)) => compare_identifiers(x, y),
    };
    if upstream != Ordering::Equal {
        return upstream;
    }
    match (&a.downstream, &b.downstream) {
        (x, y) if x == y => Ordering::Equal,
        (None, _) => Ordering::Less,
        (_, None) => Ordering::Greater,
        (Some(x), Some(y)) => compare_identifiers(x, y),
    }
}

/// `compareVersionStrings`.
fn compare_version_strings(a: &str, b: &str) -> Ordering {
    match (parse_version(a), parse_version(b)) {
        (Some(pa), Some(pb)) => compare_versions(&pa, &pb),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

// ---------------------------------------------------------------------------------------------
// graph.ts

const CHANGE_WINDOW: usize = 150;
const RELEASES_PER_STREAM: usize = 12;
const INCOMING_WINDOW: usize = 100;
const SEP: &str = "\x1f";
const LOG_FORMAT: &str = "%H\x1f%s\x1f%an\x1f%cI";

#[derive(Clone, Copy, PartialEq, Eq)]
enum TagChannel {
    Stable,
    Beta,
}

/// `RELEASE_TAG`: `v1.2.3` with an optional `-ident(.ident)*` suffix.
fn is_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let (core, pre) = match rest.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (rest, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| is_digits(p))
        && pre.is_none_or(|pre| {
            pre.split('.')
                .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        })
}

fn tag_channel(tag: &str) -> Option<TagChannel> {
    if !is_release_tag(tag) {
        return None;
    }
    let parsed = parse_version(tag)?;
    Some(if parsed.upstream.is_none() {
        TagChannel::Stable
    } else {
        TagChannel::Beta
    })
}

fn channel_globs() -> Vec<String> {
    UPSTREAM_CHANNELS
        .iter()
        .flat_map(|c| [format!("v*-{c}"), format!("v*-{c}.*")])
        .collect()
}

static CHERRY_PICKED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(cherry picked from commit ([0-9a-f]{7,40})\)").unwrap());
static CONVENTIONAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?P<type>[a-z]+)(?:\((?P<scope>[^)]*)\))?(?P<bang>!)?:\s").unwrap()
});
static PROMOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^chore\(release\): promote \S+ (\S+) to ").unwrap());
static SYNC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Merge upstream (\S+)").unwrap());

fn is_release_cut(subject: &str) -> bool {
    subject.starts_with("chore(release): cut ") || subject.starts_with("chore(release): promote ")
}

#[derive(Clone)]
struct StreamRef {
    id: &'static str,
    label: String,
    git_ref: String,
    channel: &'static str,
    tag_namespace: String,
    tag_channel: TagChannel,
    prerelease: Option<&'static str>,
}

#[derive(Clone)]
struct Commit {
    sha: String,
    subject: String,
    author: String,
    date: Option<String>,
}

/// The checkout's git, as `gitIn`: trimmed stdout.
struct Git(String);

impl Git {
    async fn run(&self, args: &[&str]) -> anyhow::Result<String> {
        let out = git::run(&self.0, args, READ).await?;
        Ok(out.stdout.trim().to_string())
    }
    /// `tryGit`.
    async fn try_run(&self, args: &[&str]) -> Option<String> {
        self.run(args).await.ok()
    }
    async fn try_owned(&self, args: &[String]) -> Option<String> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.try_run(&args).await
    }
}

fn lines(text: Option<&str>) -> Vec<&str> {
    text.unwrap_or("")
        .split('\n')
        .filter(|l| !l.is_empty())
        .collect()
}

fn field<'a>(parts: &[&'a str], i: usize) -> &'a str {
    parts.get(i).copied().unwrap_or("")
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

fn parse_log(text: Option<&str>) -> Vec<Commit> {
    lines(text)
        .into_iter()
        .map(|line| {
            let p: Vec<&str> = line.split(SEP).collect();
            Commit {
                sha: field(&p, 0).into(),
                subject: field(&p, 1).into(),
                author: field(&p, 2).into(),
                date: non_empty(field(&p, 3)),
            }
        })
        .collect()
}

fn without_cuts(commits: Vec<Commit>) -> Vec<Commit> {
    commits
        .into_iter()
        .filter(|c| !is_release_cut(&c.subject))
        .collect()
}

fn log_args(rest: &[&str]) -> Vec<String> {
    let mut args = vec![
        "log".to_string(),
        "--no-merges".into(),
        format!("--format={LOG_FORMAT}"),
    ];
    args.extend(rest.iter().map(|s| s.to_string()));
    args
}

/// The conventional-commit fields, in `classify`'s order.
fn classify(subject: &str, out: &mut Map<String, Value>) {
    let (kind, scope, breaking) = match CONVENTIONAL.captures(subject) {
        None => ("other".to_string(), None, false),
        Some(c) => (
            c["type"].to_string(),
            c.name("scope")
                .map(|m| m.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from),
            c.name("bang").is_some() || subject.contains("BREAKING CHANGE"),
        ),
    };
    out.insert("type".into(), json!(kind));
    out.insert("scope".into(), json!(scope));
    out.insert("breaking".into(), json!(breaking));
}

fn stream_refs(config: &Config, known: &HashSet<String>) -> Vec<StreamRef> {
    let local = |b: &str| {
        let remote = format!("refs/remotes/origin/{b}");
        if known.contains(&remote) {
            remote
        } else {
            format!("refs/heads/{b}")
        }
    };
    let mut refs = Vec::new();
    if let Some(up) = &config.upstream {
        let ns = format!("refs/remotes/{}/tags/", up.remote);
        refs.push(StreamRef {
            id: "upstream-stable",
            label: format!("{}/{}", up.remote, up.stable),
            git_ref: format!("refs/remotes/{}/{}", up.remote, up.stable),
            channel: "stable",
            tag_namespace: ns.clone(),
            tag_channel: TagChannel::Stable,
            prerelease: None,
        });
        refs.push(StreamRef {
            id: "upstream-development",
            label: format!("{}/{}", up.remote, up.development),
            git_ref: format!("refs/remotes/{}/{}", up.remote, up.development),
            channel: "beta",
            tag_namespace: ns,
            tag_channel: TagChannel::Beta,
            prerelease: None,
        });
    }
    refs.push(StreamRef {
        id: "stable",
        label: config.stable.clone(),
        git_ref: local(&config.stable),
        channel: "stable",
        tag_namespace: "refs/tags/".into(),
        tag_channel: TagChannel::Stable,
        prerelease: None,
    });
    refs.push(StreamRef {
        id: "development",
        label: config.development.clone(),
        git_ref: local(&config.development),
        channel: "beta",
        tag_namespace: "refs/tags/".into(),
        tag_channel: TagChannel::Beta,
        prerelease: None,
    });
    if let Some(next) = &config.next {
        if known.contains(&format!("refs/remotes/origin/{next}"))
            || known.contains(&format!("refs/heads/{next}"))
        {
            refs.push(StreamRef {
                id: "next",
                label: next.clone(),
                git_ref: local(next),
                channel: "beta",
                tag_namespace: "refs/tags/".into(),
                tag_channel: TagChannel::Beta,
                prerelease: Some("next"),
            });
        }
    }
    refs
}

async fn read_version(git: &Git, r: &str) -> Option<String> {
    let text = git.try_run(&["show", &format!("{r}:package.json")]).await?;
    if text.is_empty() {
        return None;
    }
    let json: Value = serde_json::from_str(&text).ok()?;
    json.get("version")?.as_str().map(String::from)
}

struct Release {
    tag: String,
    version: String,
    sha: String,
    date: Option<String>,
}

impl Release {
    fn to_json(&self) -> Value {
        json!({ "tag": self.tag, "version": self.version, "sha": self.sha, "date": self.date })
    }
}

/// `^v[^-]+-<prerelease>(?:\.|$)`.
fn has_prerelease(tag: &str, prerelease: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    match rest.find('-') {
        Some(i) if i > 0 => rest[i + 1..]
            .strip_prefix(prerelease)
            .is_some_and(|after| after.is_empty() || after.starts_with('.')),
        _ => false,
    }
}

/// `releasesOn`: release tags reachable from `r`, newest version first.
async fn releases_on(git: &Git, r: &str, stream: &StreamRef) -> Vec<Release> {
    let format = format!(
        "--format=%(refname){SEP}%(objectname){SEP}%(*objectname){SEP}%(creatordate:iso-strict)"
    );
    let out = git
        .try_run(&[
            "for-each-ref",
            "--merged",
            r,
            &format,
            &stream.tag_namespace,
        ])
        .await;
    let mut releases = Vec::new();
    for line in lines(out.as_deref()) {
        let p: Vec<&str> = line.split(SEP).collect();
        let refname = field(&p, 0);
        let tag = refname.get(stream.tag_namespace.len()..).unwrap_or("");
        if tag.contains('/') || tag_channel(tag) != Some(stream.tag_channel) {
            continue;
        }
        if stream
            .prerelease
            .is_some_and(|pre| !has_prerelease(tag, pre))
        {
            continue;
        }
        let (object, peeled) = (field(&p, 1), field(&p, 2));
        releases.push(Release {
            tag: tag.into(),
            version: tag[1..].into(),
            sha: if peeled.is_empty() { object } else { peeled }.into(),
            date: non_empty(field(&p, 3)),
        });
    }
    releases.sort_by(|a, b| compare_version_strings(&b.version, &a.version));
    releases
}

/// `name-rev` output to a tag name: drop `~n`/`^n` and the `tags/` or `remotes/<r>/tags/` prefix.
fn name_rev_tag(name: &str) -> &str {
    let name = &name[..name.find(['~', '^']).unwrap_or(name.len())];
    if let Some(rest) = name.strip_prefix("remotes/") {
        if let Some(slash) = rest.find('/').filter(|&i| i > 0) {
            if let Some(tag) = rest[slash + 1..].strip_prefix("tags/") {
                return tag;
            }
        }
    }
    name.strip_prefix("tags/").unwrap_or(name)
}

/// `firstReleases`: the release on a stream that first contained each commit.
async fn first_releases(git: &Git, shas: &[String], stream: &StreamRef) -> HashMap<String, String> {
    let mut result = HashMap::new();
    let globs: Vec<String> = channel_globs()
        .iter()
        .map(|g| format!("{}{g}", stream.tag_namespace))
        .collect();
    let filter: Vec<String> = if stream.tag_channel == TagChannel::Beta {
        globs.iter().map(|g| format!("--refs={g}")).collect()
    } else {
        std::iter::once(format!("--refs={}v*", stream.tag_namespace))
            .chain(globs.iter().map(|g| format!("--exclude={g}")))
            .collect()
    };
    for batch in shas.chunks(200) {
        let mut args: Vec<String> = ["name-rev", "--name-only", "--no-undefined", "--always"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        args.extend(filter.iter().cloned());
        args.extend(batch.iter().cloned());
        let out = git.try_owned(&args).await;
        let names = lines(out.as_deref());
        for (i, sha) in batch.iter().enumerate() {
            let Some(raw) = names.get(i) else { continue };
            let name = name_rev_tag(raw);
            if !name.is_empty() && tag_channel(name) == Some(stream.tag_channel) {
                result.insert(sha.clone(), name[1..].to_string());
            }
        }
    }
    result
}

struct Cherry {
    missing: Vec<String>,
    equivalent: Vec<String>,
}

async fn cherry(git: &Git, upstream: &str, head: &str, limit: Option<&str>) -> Cherry {
    let mut args = vec!["cherry", upstream, head];
    args.extend(limit);
    let out = git.try_run(&args).await;
    let mut result = Cherry {
        missing: Vec::new(),
        equivalent: Vec::new(),
    };
    for line in lines(out.as_deref()) {
        if let Some(sha) = line.strip_prefix("+ ") {
            result.missing.push(sha.into());
        } else if let Some(sha) = line.strip_prefix("- ") {
            result.equivalent.push(sha.into());
        }
    }
    result
}

async fn rev_set(git: &Git, args: &[&str]) -> HashSet<String> {
    let mut full = vec!["rev-list"];
    full.extend_from_slice(args);
    let out = git.try_run(&full).await;
    lines(out.as_deref())
        .into_iter()
        .map(String::from)
        .collect()
}

#[derive(Clone)]
struct Carrier {
    sha: String,
    date: Option<String>,
}

/// A JS `Map` of picked sha to carrier: insertion order, later sets keep their slot.
type Carriers = Vec<(String, Carrier)>;

struct Ctx<'a> {
    git: &'a Git,
    config: &'a Config,
    dev: StreamRef,
    stable: StreamRef,
    up_dev: Option<StreamRef>,
    up_stable: Option<StreamRef>,
    follow: Option<StreamRef>,
    has_stable: bool,
}

fn presence(stream: &str, state: &str, via: Option<&str>, release: Option<&str>) -> Value {
    let state = if state == "landed" && release.is_some_and(|r| !r.is_empty()) {
        "shipped"
    } else {
        state
    };
    json!({ "stream": stream, "state": state, "via": via, "release": release })
}

async fn read_stream(
    ctx: &Ctx<'_>,
    known: &HashSet<String>,
    stream: &StreamRef,
    has_dev: bool,
) -> Value {
    let git = ctx.git;
    let present = known.contains(&stream.git_ref);
    let fallback = (stream.id == "stable" && has_dev).then_some(ctx.dev.git_ref.as_str());
    let source = if present {
        Some(stream.git_ref.as_str())
    } else {
        fallback
    };
    let releases = match source {
        Some(source) => releases_on(git, source, stream).await,
        None => Vec::new(),
    };
    let newest = releases.first();
    let mut head: Option<String> = None;
    let mut head_date: Option<String> = None;
    let mut version = newest.map(|r| r.version.clone());
    let mut unreleased: i64 = 0;
    if present {
        let format = format!("--format=%H{SEP}%cI");
        let tip = git.try_run(&["log", "-1", &format, &stream.git_ref]).await;
        if let Some(tip) = tip.filter(|t| !t.is_empty()) {
            let p: Vec<&str> = tip.split(SEP).collect();
            head = p.first().map(|s| s.to_string());
            head_date = p.get(1).and_then(|s| non_empty(s));
        }
        version = read_version(git, &stream.git_ref).await;
        if let Some(newest) = newest {
            let range = format!("{}..{}", newest.sha, stream.git_ref);
            let count = git
                .try_run(&["rev-list", "--count", "--no-merges", &range])
                .await;
            unreleased = count.and_then(|c| c.parse().ok()).unwrap_or(0);
        }
    }
    let kept: Vec<Value> = releases
        .iter()
        .take(RELEASES_PER_STREAM)
        .map(Release::to_json)
        .collect();
    json!({
        "id": stream.id, "kind": stream.id, "label": stream.label, "ref": stream.git_ref,
        "channel": stream.channel, "exists": present, "head": head, "headDate": head_date,
        "version": version, "unreleased": unreleased, "releases": kept,
    })
}

/// `readBackports`: stable-only `cherry-pick -x` commits keyed by the commit they carry.
async fn read_backports(ctx: &Ctx<'_>) -> Carriers {
    let mut carriers: Carriers = Vec::new();
    if !ctx.has_stable {
        return carriers;
    }
    let format = format!("--format=%H{SEP}%cI{SEP}%B%x1e");
    let range = format!("{}..{}", ctx.dev.git_ref, ctx.stable.git_ref);
    let log = ctx
        .git
        .try_run(&[
            "log",
            "--no-merges",
            "--grep=cherry picked from commit",
            &format,
            &range,
        ])
        .await;
    for record in log.as_deref().unwrap_or("").split('\x1e') {
        let p: Vec<&str> = record.trim().split(SEP).collect();
        let sha = field(&p, 0);
        if sha.is_empty() {
            continue;
        }
        let carrier = Carrier {
            sha: sha.into(),
            date: non_empty(field(&p, 1)),
        };
        for m in CHERRY_PICKED.captures_iter(field(&p, 2)) {
            let picked = m[1].to_string();
            match carriers.iter_mut().find(|(k, _)| *k == picked) {
                Some((_, slot)) => *slot = carrier.clone(),
                None => carriers.push((picked, carrier.clone())),
            }
        }
    }
    carriers
}

/// `readStranded`: stable-only work development lacks, since the last promotion.
async fn read_stranded(ctx: &Ctx<'_>, carriers: &Carriers) -> Vec<Commit> {
    if !ctx.has_stable {
        return Vec::new();
    }
    let (git, dev, stable) = (ctx.git, &ctx.dev.git_ref, &ctx.stable.git_ref);
    let last_promotion = git
        .try_run(&[
            "log",
            "--first-parent",
            "--merges",
            "-1",
            "--format=%H",
            "--grep=^chore(release): promote ",
            stable,
        ])
        .await
        .filter(|s| !s.is_empty());
    let range = format!("{dev}..{stable}");
    let mut rest = vec![range.as_str()];
    let since = last_promotion.as_ref().map(|lp| format!("^{lp}"));
    rest.extend(since.as_deref());
    let stable_only = parse_log(git.try_owned(&log_args(&rest)).await.as_deref());
    let missing: HashSet<String> = cherry(git, dev, stable, last_promotion.as_deref())
        .await
        .missing
        .into_iter()
        .collect();
    let carrier_shas: HashSet<&str> = carriers.iter().map(|(_, c)| c.sha.as_str()).collect();
    without_cuts(stable_only)
        .into_iter()
        .filter(|c| !carrier_shas.contains(c.sha.as_str()) && missing.contains(&c.sha))
        .collect()
}

fn carrier_for<'a>(carriers: &'a Carriers, sha: &str) -> Option<&'a Carrier> {
    carriers
        .iter()
        .find(|(picked, _)| sha.starts_with(picked.as_str()) || picked.starts_with(sha))
        .map(|(_, c)| c)
}

struct Relations {
    window: Vec<Commit>,
    truncated: bool,
    incoming: Vec<Commit>,
    stranded: Vec<Commit>,
    fork_only: Option<HashSet<String>>,
    not_in_stable: Option<HashSet<String>>,
    promotable: HashSet<String>,
    backported: HashSet<String>,
    carriers: Carriers,
    contributed: HashSet<String>,
    uncontributed: HashSet<String>,
    in_up_dev: HashSet<String>,
    in_up_stable: HashSet<String>,
}

async fn read_relations(ctx: &Ctx<'_>) -> Relations {
    let git = ctx.git;
    let dev = ctx.dev.git_ref.as_str();
    let n = (CHANGE_WINDOW + 1).to_string();
    let mut dev_log = without_cuts(parse_log(
        git.try_owned(&log_args(&["-n", &n, dev])).await.as_deref(),
    ));
    let upstream_refs: Vec<&str> = [&ctx.up_dev, &ctx.up_stable]
        .into_iter()
        .flatten()
        .map(|s| s.git_ref.as_str())
        .collect();
    let fork_only = if upstream_refs.is_empty() {
        None
    } else {
        let mut args = vec!["--no-merges", dev, "--not"];
        args.extend(&upstream_refs);
        Some(rev_set(git, &args).await)
    };
    let incoming = match &ctx.follow {
        Some(follow) => {
            let range = format!("{dev}..{}", follow.git_ref);
            let n = INCOMING_WINDOW.to_string();
            without_cuts(parse_log(
                git.try_owned(&log_args(&["-n", &n, &range]))
                    .await
                    .as_deref(),
            ))
        }
        None => Vec::new(),
    };
    let to_stable = if ctx.has_stable {
        Some(cherry(git, &ctx.stable.git_ref, dev, None).await)
    } else {
        None
    };
    let carriers = read_backports(ctx).await;
    let to_upstream = match (&ctx.up_dev, &fork_only) {
        (Some(up_dev), Some(_)) => Some(cherry(git, &up_dev.git_ref, dev, None).await),
        _ => None,
    };
    let recent_n = (CHANGE_WINDOW * 20).to_string();
    let recent = |stream: &Option<StreamRef>| {
        let r = stream.as_ref().map(|s| s.git_ref.clone());
        let recent_n = recent_n.clone();
        async move {
            match r {
                Some(r) => rev_set(git, &["-n", &recent_n, &r]).await,
                None => HashSet::new(),
            }
        }
    };
    let truncated = dev_log.len() > CHANGE_WINDOW;
    dev_log.truncate(CHANGE_WINDOW);
    let stranded = read_stranded(ctx, &carriers).await;
    let not_in_stable = if ctx.has_stable {
        let range = format!("{}..{dev}", ctx.stable.git_ref);
        Some(rev_set(git, &[&range]).await)
    } else {
        None
    };
    let (promotable, backported) = match to_stable {
        Some(c) => (
            c.missing.into_iter().collect(),
            c.equivalent.into_iter().collect(),
        ),
        None => (HashSet::new(), HashSet::new()),
    };
    let (contributed, uncontributed) = match to_upstream {
        Some(c) => (
            c.equivalent.into_iter().collect(),
            c.missing.into_iter().collect(),
        ),
        None => (HashSet::new(), HashSet::new()),
    };
    Relations {
        window: dev_log,
        truncated,
        incoming,
        stranded,
        fork_only,
        not_in_stable,
        promotable,
        backported,
        carriers,
        contributed,
        uncontributed,
        in_up_dev: recent(&ctx.up_dev).await,
        in_up_stable: recent(&ctx.up_stable).await,
    }
}

#[derive(Default)]
struct ReleaseMaps {
    dev: HashMap<String, String>,
    stable: HashMap<String, String>,
    up_dev: HashMap<String, String>,
    up_stable: HashMap<String, String>,
}

async fn read_first_releases(ctx: &Ctx<'_>, rel: &Relations) -> ReleaseMaps {
    let git = ctx.git;
    let window: Vec<String> = rel.window.iter().map(|c| c.sha.clone()).collect();
    let carried = window
        .iter()
        .filter_map(|sha| carrier_for(&rel.carriers, sha).map(|c| c.sha.clone()));
    let stable_shas: Vec<String> = window
        .iter()
        .cloned()
        .chain(carried)
        .chain(rel.stranded.iter().map(|c| c.sha.clone()))
        .collect();
    let upstream_shas: Vec<String> = window
        .iter()
        .cloned()
        .chain(rel.incoming.iter().map(|c| c.sha.clone()))
        .collect();
    let maybe = |stream: Option<&StreamRef>, shas: &[String]| {
        let stream = stream.cloned();
        let shas = shas.to_vec();
        async move {
            match stream {
                Some(s) => first_releases(git, &shas, &s).await,
                None => HashMap::new(),
            }
        }
    };
    let (dev, stable, up_dev, up_stable) = tokio::join!(
        first_releases(git, &window, &ctx.dev),
        maybe(ctx.has_stable.then_some(&ctx.stable), &stable_shas),
        maybe(ctx.up_dev.as_ref(), &upstream_shas),
        maybe(ctx.up_stable.as_ref(), &upstream_shas),
    );
    ReleaseMaps {
        dev,
        stable,
        up_dev,
        up_stable,
    }
}

fn upstream_presence(sha: &str, rel: &Relations, releases: &ReleaseMaps) -> [Value; 2] {
    let on = |set: &HashSet<String>, stream: &str, map: &HashMap<String, String>| {
        if set.contains(sha) {
            presence(
                stream,
                "landed",
                Some("commit"),
                map.get(sha).map(String::as_str),
            )
        } else {
            presence(stream, "absent", None, None)
        }
    };
    [
        on(&rel.in_up_stable, "upstream-stable", &releases.up_stable),
        on(&rel.in_up_dev, "upstream-development", &releases.up_dev),
    ]
}

fn stable_presence(sha: &str, rel: &Relations, releases: &ReleaseMaps) -> Value {
    let Some(not_in_stable) = &rel.not_in_stable else {
        return presence("stable", "pending", None, None);
    };
    if !not_in_stable.contains(sha) {
        let release = releases.stable.get(sha).map(String::as_str);
        return presence("stable", "landed", Some("promotion"), release);
    }
    if rel.backported.contains(sha) {
        let release = carrier_for(&rel.carriers, sha)
            .and_then(|c| releases.stable.get(&c.sha))
            .map(String::as_str);
        return presence("stable", "landed", Some("backport"), release);
    }
    presence("stable", "pending", None, None)
}

fn change(commit: &Commit, origin: &str, presence: Vec<Value>) -> Value {
    let mut out = Map::new();
    out.insert("sha".into(), json!(commit.sha));
    out.insert("subject".into(), json!(commit.subject));
    out.insert("author".into(), json!(commit.author));
    out.insert("date".into(), json!(commit.date));
    classify(&commit.subject, &mut out);
    out.insert("origin".into(), json!(origin));
    out.insert("presence".into(), Value::Array(presence));
    Value::Object(out)
}

fn build_changes(ctx: &Ctx<'_>, rel: &Relations, releases: &ReleaseMaps) -> Vec<Value> {
    let upstream_id = ctx.follow.as_ref().map_or("upstream-development", |f| f.id);
    let has_upstream = ctx.config.upstream.is_some();
    let mut changes = Vec::new();
    for commit in &rel.window {
        let sha = commit.sha.as_str();
        let fork_made = rel.fork_only.as_ref().is_none_or(|s| s.contains(sha));
        let mut entries = Vec::new();
        if has_upstream && fork_made {
            entries.push(presence("upstream-stable", "absent", None, None));
            entries.push(if rel.contributed.contains(sha) {
                presence("upstream-development", "landed", Some("contribution"), None)
            } else {
                presence("upstream-development", "absent", None, None)
            });
        } else if has_upstream {
            entries.extend(upstream_presence(sha, rel, releases));
        }
        entries.push(stable_presence(sha, rel, releases));
        entries.push(presence(
            "development",
            "landed",
            Some(if fork_made { "commit" } else { "sync" }),
            releases.dev.get(sha).map(String::as_str),
        ));
        let origin = if fork_made {
            "development"
        } else {
            upstream_id
        };
        changes.push(change(commit, origin, entries));
    }
    for commit in &rel.incoming {
        let mut entries: Vec<Value> = upstream_presence(&commit.sha, rel, releases).into();
        entries.push(presence("stable", "pending", None, None));
        entries.push(presence("development", "pending", None, None));
        changes.push(change(commit, upstream_id, entries));
    }
    for commit in &rel.stranded {
        let mut entries = Vec::new();
        if has_upstream {
            entries.push(presence("upstream-stable", "absent", None, None));
            entries.push(presence("upstream-development", "absent", None, None));
        }
        let release = releases.stable.get(&commit.sha).map(String::as_str);
        entries.push(presence("stable", "landed", Some("commit"), release));
        entries.push(presence("development", "absent", None, None));
        changes.push(change(commit, "stable", entries));
    }
    changes
}

fn flow(from: &str, to: &str, kind: &str, pending: usize, command: &str) -> Value {
    json!({ "from": from, "to": to, "kind": kind, "pending": pending, "command": command })
}

fn build_flows(ctx: &Ctx<'_>, rel: &Relations) -> Vec<Value> {
    let pending = if ctx.has_stable {
        rel.window
            .iter()
            .filter(|c| rel.promotable.contains(&c.sha))
            .count()
    } else {
        rel.window.len()
    };
    let command = if ctx.has_stable {
        "npm run release:promote"
    } else {
        "npm run streams -- init"
    };
    let mut flows = vec![flow("development", "stable", "promote", pending, command)];
    if !rel.stranded.is_empty() {
        let shas: Vec<&str> = rel
            .stranded
            .iter()
            .map(|c| c.sha.get(..9).unwrap_or(&c.sha))
            .collect();
        let command = format!("git cherry-pick -x {}", shas.join(" "));
        flows.push(flow(
            "stable",
            "development",
            "forward-port",
            rel.stranded.len(),
            &command,
        ));
    }
    if let Some(follow) = &ctx.follow {
        let command = "npm run release:sync-upstream";
        flows.push(flow(
            follow.id,
            "development",
            "sync",
            rel.incoming.len(),
            command,
        ));
    }
    if let (Some(_), Some(fork_only)) = (&ctx.up_dev, &rel.fork_only) {
        let pending = rel
            .window
            .iter()
            .filter(|c| fork_only.contains(&c.sha) && rel.uncontributed.contains(&c.sha))
            .count();
        let command = "npm run release:contribute -- <commit...>";
        flows.push(flow(
            "development",
            "upstream-development",
            "contribute",
            pending,
            command,
        ));
    }
    flows
}

async fn recent_merges(git: &Git, r: &str, pattern: &Regex) -> Vec<Commit> {
    let format = format!("--format={LOG_FORMAT}");
    let log = git
        .try_run(&["log", "--merges", "--first-parent", &format, "-n", "40", r])
        .await;
    parse_log(log.as_deref())
        .into_iter()
        .filter(|c| pattern.is_match(&c.subject))
        .collect()
}

struct Event {
    kind: &'static str,
    from: String,
    to: &'static str,
    from_release: Option<String>,
    to_release: Option<String>,
    sha: String,
    date: Option<String>,
    count: u64,
}

impl Event {
    fn to_json(&self) -> Value {
        json!({ "kind": self.kind, "from": self.from, "to": self.to,
            "fromRelease": self.from_release, "toRelease": self.to_release,
            "sha": self.sha, "date": self.date, "count": self.count })
    }
}

async fn promotion_and_backport_events(ctx: &Ctx<'_>, rel: &Relations) -> Vec<Event> {
    if !ctx.has_stable {
        return Vec::new();
    }
    let git = ctx.git;
    let promotions = recent_merges(git, &ctx.stable.git_ref, &PROMOTE).await;
    let promotion_shas: Vec<String> = promotions.iter().map(|c| c.sha.clone()).collect();
    let carrier_shas: Vec<String> = rel.carriers.iter().map(|(_, c)| c.sha.clone()).collect();
    let (promoted_to, carrier_releases) = tokio::join!(
        first_releases(git, &promotion_shas, &ctx.stable),
        first_releases(git, &carrier_shas, &ctx.stable),
    );
    let mut events: Vec<Event> = promotions
        .iter()
        .map(|c| Event {
            kind: "promote",
            from: "development".into(),
            to: "stable",
            from_release: PROMOTE.captures(&c.subject).map(|m| m[1].to_string()),
            to_release: promoted_to.get(&c.sha).cloned(),
            sha: c.sha.clone(),
            date: c.date.clone(),
            count: 0,
        })
        .collect();
    let mut by_release: Vec<(String, Event)> = Vec::new();
    for (_, carrier) in &rel.carriers {
        let release = carrier_releases.get(&carrier.sha).cloned();
        let key = release.clone().unwrap_or_else(|| "unreleased".into());
        if let Some((_, existing)) = by_release.iter_mut().find(|(k, _)| *k == key) {
            existing.count += 1;
            continue;
        }
        by_release.push((
            key,
            Event {
                kind: "backport",
                from: "development".into(),
                to: "stable",
                from_release: None,
                to_release: release,
                sha: carrier.sha.clone(),
                date: carrier.date.clone(),
                count: 1,
            },
        ));
    }
    events.extend(by_release.into_iter().map(|(_, e)| e));
    events
}

async fn upstream_events(ctx: &Ctx<'_>, rel: &Relations, releases: &ReleaseMaps) -> Vec<Event> {
    let mut events = Vec::new();
    if let Some(follow) = &ctx.follow {
        let syncs = recent_merges(ctx.git, &ctx.dev.git_ref, &SYNC).await;
        let shas: Vec<String> = syncs.iter().map(|c| c.sha.clone()).collect();
        let synced_into = first_releases(ctx.git, &shas, &ctx.dev).await;
        for c in &syncs {
            let label = SYNC.captures(&c.subject).map(|m| m[1].to_string());
            let from_release = label.filter(|l| {
                l.strip_prefix('v')
                    .is_some_and(|r| r.starts_with(|ch: char| ch.is_ascii_digit()))
            });
            events.push(Event {
                kind: "sync",
                from: follow.id.into(),
                to: "development",
                from_release: from_release.map(|l| l[1..].to_string()),
                to_release: synced_into.get(&c.sha).cloned(),
                sha: c.sha.clone(),
                date: c.date.clone(),
                count: 0,
            });
        }
    }
    for c in &rel.window {
        let fork_made = rel.fork_only.as_ref().is_some_and(|s| s.contains(&c.sha));
        if !fork_made || !rel.contributed.contains(&c.sha) {
            continue;
        }
        events.push(Event {
            kind: "contribute",
            from: "development".into(),
            to: "upstream-development",
            from_release: releases.dev.get(&c.sha).cloned(),
            to_release: releases.up_dev.get(&c.sha).cloned(),
            sha: c.sha.clone(),
            date: c.date.clone(),
            count: 1,
        });
    }
    events
}

/// The ICU root collation's primary order over the characters an ISO date holds, for
/// `localeCompare`: punctuation before symbols, symbols before digits, digits before letters.
fn collation_rank(c: char) -> u32 {
    match c {
        '_' => 1,
        '-' => 2,
        ',' => 3,
        ';' => 4,
        ':' => 5,
        '!' => 6,
        '?' => 7,
        '.' => 8,
        '+' => 20,
        '0'..='9' => 100 + (c as u32 - '0' as u32),
        'a'..='z' => 200 + (c as u32 - 'a' as u32),
        'A'..='Z' => 200 + (c as u32 - 'A' as u32),
        _ => 1000 + c as u32,
    }
}

fn locale_compare(a: &str, b: &str) -> Ordering {
    let primary = a
        .chars()
        .map(collation_rank)
        .cmp(b.chars().map(collation_rank));
    // Case is a tertiary difference: lowercase first, as ICU orders it.
    primary.then_with(|| b.cmp(a))
}

/// `buildReleaseStreamsGraph`: streams, flows, changes, events and truncated, in that order.
async fn build_graph(git: &Git, config: &Config) -> Map<String, Value> {
    let refs_out = git
        .try_run(&[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ])
        .await;
    let known: HashSet<String> = lines(refs_out.as_deref())
        .into_iter()
        .map(String::from)
        .collect();
    let refs = stream_refs(config, &known);
    let present = |id: &str| {
        refs.iter()
            .find(|s| s.id == id)
            .filter(|s| known.contains(&s.git_ref))
            .cloned()
    };
    let by_id = |id: &str| refs.iter().find(|s| s.id == id).cloned().unwrap();
    let up_dev = present("upstream-development");
    let up_stable = present("upstream-stable");
    let follow = if config.upstream.as_ref().map(|u| u.follow.as_str()) == Some("development") {
        up_dev.clone()
    } else {
        up_stable.clone()
    };
    let ctx = Ctx {
        git,
        config,
        dev: by_id("development"),
        stable: by_id("stable"),
        up_dev,
        up_stable,
        follow,
        has_stable: present("stable").is_some(),
    };
    let has_dev = present("development").is_some();
    let streams: Vec<Value> =
        join_all(refs.iter().map(|s| read_stream(&ctx, &known, s, has_dev))).await;
    let mut out = Map::new();
    out.insert("streams".into(), Value::Array(streams));
    if !has_dev {
        out.insert("flows".into(), json!([]));
        out.insert("changes".into(), json!([]));
        out.insert("events".into(), json!([]));
        out.insert("truncated".into(), json!(false));
        return out;
    }
    let rel = read_relations(&ctx).await;
    let releases = read_first_releases(&ctx, &rel).await;
    let mut events = promotion_and_backport_events(&ctx, &rel).await;
    events.extend(upstream_events(&ctx, &rel, &releases).await);
    events.sort_by(|a, b| {
        locale_compare(
            a.date.as_deref().unwrap_or(""),
            b.date.as_deref().unwrap_or(""),
        )
    });
    out.insert("flows".into(), Value::Array(build_flows(&ctx, &rel)));
    out.insert(
        "changes".into(),
        Value::Array(build_changes(&ctx, &rel, &releases)),
    );
    out.insert(
        "events".into(),
        Value::Array(events.iter().map(Event::to_json).collect()),
    );
    out.insert("truncated".into(), json!(rel.truncated));
    out
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;
    use std::path::Path;

    fn fixtures() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/release-streams")
    }

    /// generate.mts `replay`: the same commands, identities and dates, so the same shas.
    fn replay(root: &Path, steps: &[Value]) {
        for (index, step) in steps.iter().enumerate() {
            let dir = root.join(step["in"].as_str().unwrap());
            std::fs::create_dir_all(&dir).unwrap();
            if let Some(file) = step["write"].as_str() {
                std::fs::write(dir.join(file), step["text"].as_str().unwrap()).unwrap();
                continue;
            }
            let args: Vec<&str> = step["git"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            let date = format!("{} +0000", 1_767_225_600 + index * 60);
            let out = std::process::Command::new("git")
                .args(&args)
                .current_dir(&dir)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap_or_default())
                .env("HOME", std::env::temp_dir())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .env("GIT_AUTHOR_DATE", &date)
                .env("GIT_COMMITTER_DATE", &date)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn request(cwd: &str, fetch: bool) -> Value {
        json!({ "type": REQUEST, "cwd": cwd, "fetch": fetch, "requestId": "r" })
    }

    #[tokio::test]
    async fn matches_the_node_goldens_byte_for_byte() {
        let cases: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(fixtures().join("cases.json")).unwrap())
                .unwrap();
        assert!(cases.len() >= 4);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let root = temp_dir();
            replay(&root, case["steps"].as_array().unwrap());
            let cwd = root.join(case["cwd"].as_str().unwrap());
            let message = request(cwd.to_str().unwrap(), false);
            assert!(claims(&message));
            let out = handle(&message).await.unwrap();
            assert_eq!(out.reply["message"]["type"], RESPONSE);
            let mut payload = payload(&out).clone();
            payload["cwd"] = json!("<repo>");
            // Git 2.5x prints a UTC `%cI`/`iso-strict` date with `Z`, older git with `+00:00`;
            // Node and Rust both pass git's string through, so compare them in one spelling.
            let utc = |s: String| s.replace("+00:00\"", "Z\"");
            let got = utc(format!(
                "{}\n",
                serde_json::to_string_pretty(&payload).unwrap()
            ));
            let want =
                utc(std::fs::read_to_string(fixtures().join(format!("{name}.json"))).unwrap());
            assert!(got == want, "{name} differs from its golden:\n{got}");
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[tokio::test]
    async fn outside_a_repo_answers_not_git_repo() {
        let dir = temp_dir();
        let out = handle(&request(dir.to_str().unwrap(), false))
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(
            p,
            &json!({ "cwd": dir.to_str().unwrap(), "config": null, "streams": [], "flows": [],
                "changes": [], "events": [], "truncated": false, "fetchedAt": null,
                "fetchError": null, "requestId": "r",
                "error": { "code": "NOT_GIT_REPO", "message": "Not a git repository" } })
        );
        let keys: Vec<&String> = p.as_object().unwrap().keys().collect();
        assert_eq!(keys.last().unwrap().as_str(), "error");
    }

    #[tokio::test]
    async fn a_failed_fetch_is_reported_and_results_are_shared_briefly() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        let out = handle(&request(cwd, true)).await.unwrap();
        let p = payload(&out).clone();
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["fetchedAt"], Value::Null);
        assert!(
            p["fetchError"]
                .as_str()
                .unwrap()
                .starts_with("Git command failed: git fetch --quiet --tags origin (exit code: "),
            "{p}"
        );
        let keys: Vec<&str> = p.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "cwd",
                "streams",
                "flows",
                "changes",
                "events",
                "truncated",
                "config",
                "fetchedAt",
                "fetchError",
                "error",
                "requestId"
            ]
        );
        // Within the TTL a plain read reuses the result, even after a new commit.
        std::fs::write(repo.join("b.txt"), "b").unwrap();
        sh(&repo, &["add", "."]);
        sh(&repo, &["commit", "-qm", "feat: more"]);
        let again = handle(&request(cwd, false)).await.unwrap();
        assert_eq!(payload(&again)["changes"], p["changes"]);
    }

    #[test]
    fn config_defaults_collisions_and_upstream_detection() {
        let origin = vec!["origin".to_string()];
        let both = vec!["origin".to_string(), "upstream".to_string()];
        let c = resolve_config(None, &origin);
        assert_eq!(
            c.to_json(),
            json!({"development":"main","stable":"stable","next":"frogg-next","upstream":null,"declared":false})
        );
        let up = resolve_config(None, &both).upstream.unwrap();
        assert_eq!(
            (up.remote.as_str(), up.follow.as_str()),
            ("upstream", "stable")
        );
        let raw = json!({"upstream": {"remote": "frogg"}});
        assert!(resolve_config(Some(&raw), &origin).upstream.is_none());
        let raw = json!({"development": "stable", "next": "stable"});
        let c = resolve_config(Some(&raw), &origin);
        assert_eq!((c.stable.as_str(), c.next.as_deref()), ("release", None));
        let raw = json!({"development": "frogg-next"});
        assert_eq!(resolve_config(Some(&raw), &origin).next, None);
        // A malformed block falls back to the defaults and is not "declared".
        for raw in [
            json!({"development": 3}),
            json!({"upstream": {"follow": "x"}}),
            json!("x"),
        ] {
            let c = resolve_config(Some(&raw), &both);
            assert!(!c.declared && c.development == "main", "{raw}");
        }
        let raw = json!({"upstream": {"repository": "not a repo", "follow": "development"}});
        let up = resolve_config(Some(&raw), &both).upstream.unwrap();
        assert_eq!((up.repository, up.follow.as_str()), (None, "development"));
    }

    #[test]
    fn version_ordering_matches_release_version() {
        let mut v = vec![
            "1.3.6",
            "1.3.5-acme.2",
            "1.3.5-beta.1",
            "1.3.5",
            "1.3.5-acme.1",
            "1.3.5-beta.2",
            "1.3.5-beta.10",
            "1.3.5-beta.1.acme.1",
        ];
        v.sort_by(|a, b| compare_version_strings(a, b));
        assert_eq!(
            v,
            [
                "1.3.5-beta.1",
                "1.3.5-beta.1.acme.1",
                "1.3.5-beta.2",
                "1.3.5-beta.10",
                "1.3.5",
                "1.3.5-acme.1",
                "1.3.5-acme.2",
                "1.3.6"
            ]
        );
        assert!(tag_channel("v1.2.3") == Some(TagChannel::Stable));
        assert!(tag_channel("v1.2.3-acme.2") == Some(TagChannel::Stable));
        assert!(tag_channel("v1.2.3-rc.1.acme.2") == Some(TagChannel::Beta));
        assert!(tag_channel("v1.2.3-a-b").is_none() && tag_channel("1.2.3").is_none());
        assert!(tag_channel("v1.2.3-").is_none() && tag_channel("v1.2").is_none());
        assert!(has_prerelease("v1.2.3-next.4", "next") && !has_prerelease("v1.2.3-nextx", "next"));
        assert_eq!(name_rev_tag("tags/v1.0.0~2"), "v1.0.0");
        assert_eq!(name_rev_tag("remotes/upstream/tags/v1.0.0^0"), "v1.0.0");
        assert_eq!(name_rev_tag("abc1234"), "abc1234");
        assert_eq!(
            locale_compare("2026-01-01T00:00:00-01:00", "2026-01-01T00:00:00+01:00"),
            Ordering::Less
        );
        assert_eq!(locale_compare("", "2026"), Ordering::Less);
    }
}
