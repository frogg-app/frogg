//! Native Gitea-family adapter (gitea.com, codeberg.org), ported from
//! `services/gitea-service.ts` and the forge-neutral session handlers in
//! `checkout-session.ts`. Shells out to `tea` the way the TS adapter does.
//!
//! Native: `forge.search.request`, `pull_request_timeline_request`,
//! `checkout_pr_create_request` (title and body given).
//!
//! Still served by Node, on purpose:
//! - `checkout.forge/github.get_check_details.request`: resolving the PR head SHA,
//!   merging commit statuses with paged Actions tasks and the approval enrichment
//!   are a large surface not yet ported.
//! - `checkout_pr_status_request` / `checkout_pr_merge_request`: they read Node's
//!   workspace git snapshot (`buildCheckoutPrStatusPayloadFromSnapshot`).
//! - `checkout.forge/github.set_auto_merge.request`: same snapshot dependency
//!   (the adapter itself only throws "not supported on Gitea yet").
//! - `github_search_request`: Node answers it with its GitHub service whatever
//!   the forge.

use super::resolve::Resolved;
use super::{
    invalid_timeline_identity, is_repo_segment, normalize_search_kinds, parse_optional_time,
};
use crate::workspaces::git::{self, checkout_error, Ctx};
use crate::workspaces::Outcome;
use serde_json::{json, Map, Value};
use std::time::Duration;
use tokio::process::Command;

const TEA_TIMEOUT: Duration = Duration::from_millis(30_000);
const REVIEW_COMMENTS_FAN_OUT_CONCURRENCY: usize = 5;
const PR_LIST_FIELDS: &str =
    "index,state,author,url,title,body,mergeable,base,head,created,updated,labels,comments,ci";
const ISSUE_LIST_FIELDS: &str = "index,state,author,url,title,body,labels,comments,created,updated";
const TIMELINE_PAGE_SIZE: usize = 50;
const TIMELINE_MAX_PAGES_PER_BUCKET: usize = 4;

/// The `tea` binary: `FROGG_RS_TEA_BIN` (tests), else `tea` from PATH.
pub fn tea_bin() -> String {
    std::env::var("FROGG_RS_TEA_BIN").unwrap_or_else(|_| "tea".into())
}

/// Whether this adapter fully serves `message` (its shape is already checked).
pub fn supports(message: &Value) -> bool {
    matches!(
        message.get("type").and_then(Value::as_str),
        Some(
            "forge.search.request" | "pull_request_timeline_request" | "checkout_pr_create_request"
        )
    )
}

pub async fn handle(message: &Value, ctx: &Ctx, forge: &Resolved) -> Option<Outcome> {
    handle_with(&tea_bin(), message, ctx, forge).await
}

async fn handle_with(tea: &str, message: &Value, ctx: &Ctx, forge: &Resolved) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    Some(match kind {
        "forge.search.request" => {
            let query = message.get("query")?.as_str()?;
            let limit = message.get("limit").and_then(Value::as_u64);
            let kinds = normalize_search_kinds(message.get("kinds"));
            let payload = match search(tea, &cwd, query, limit, &kinds).await {
                Ok((items, auth_state)) => {
                    let items: Vec<Value> = items
                        .into_iter()
                        .map(|mut i| {
                            i["forge"] = json!(forge.forge.id());
                            i
                        })
                        .collect();
                    json!({ "items": items, "authState": auth_state, "error": null, "requestId": request_id })
                }
                Err(e) => {
                    json!({ "items": [], "authState": "error", "error": e.to_string(), "requestId": request_id })
                }
            };
            Outcome::reply("forge.search.response", payload)
        }
        "pull_request_timeline_request" => Outcome::reply(
            "pull_request_timeline_response",
            timeline_rpc(tea, &cwd, &reply_cwd, &request_id, message, forge).await,
        ),
        "checkout_pr_create_request" => {
            let title = message.get("title")?.as_str()?.trim().to_string();
            let body = message.get("body")?.as_str()?.trim().to_string();
            let base = message.get("baseRef").and_then(Value::as_str);
            match create_pull_request(tea, &cwd, ctx, &title, &body, base).await {
                Ok((url, number)) => Outcome::reply(
                    "checkout_pr_create_response",
                    json!({ "cwd": reply_cwd, "url": url, "number": number, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd),
                Err(err) => Outcome::reply(
                    "checkout_pr_create_response",
                    json!({ "cwd": reply_cwd, "url": null, "number": null, "error": checkout_error(&err), "requestId": request_id }),
                ),
            }
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// tea runner (`createForgeCliRunner` for tea)

#[derive(Debug)]
pub enum TeaError {
    Missing,
    Auth {
        #[allow(dead_code)]
        stderr: String,
    },
    Command {
        args: Vec<String>,
        stderr: String,
    },
}

impl std::fmt::Display for TeaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TeaError::Missing => f.write_str("Gitea CLI (tea) is not installed or not in PATH"),
            TeaError::Auth { .. } => f.write_str("Gitea CLI authentication failed"),
            TeaError::Command { args, .. } => {
                write!(f, "Gitea CLI command failed: tea {}", args.join(" "))
            }
        }
    }
}
impl std::error::Error for TeaError {}

impl TeaError {
    fn is_auth_or_missing(&self) -> bool {
        matches!(self, TeaError::Missing | TeaError::Auth { .. })
    }
}

/// `/\b(401|unauthorized|not logged in|authentication failed|no token|invalid token|no logins?)\b/i`
fn is_auth_failure_text(text: &str) -> bool {
    let t = text.to_lowercase();
    let b = t.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    [
        "401",
        "unauthorized",
        "not logged in",
        "authentication failed",
        "no token",
        "invalid token",
        "no logins",
        "no login",
    ]
    .iter()
    .any(|needle| {
        t.match_indices(needle).any(|(i, _)| {
            let end = i + needle.len();
            (i == 0 || !word(b[i - 1])) && (end == b.len() || !word(b[end]))
        })
    })
}

/// `redactTeaArgs`: the value after `--title`/`--description`/`--body`.
fn redact(args: &[&str]) -> Vec<String> {
    args.iter()
        .enumerate()
        .map(|(i, a)| {
            if i > 0 && matches!(args[i - 1], "--title" | "--description" | "--body") {
                "<redacted>".to_string()
            } else {
                a.to_string()
            }
        })
        .collect()
}

fn command_error(args: &[&str], stderr: String) -> TeaError {
    TeaError::Command {
        args: redact(args),
        stderr,
    }
}

async fn tea_run(tea: &str, cwd: &str, args: &[&str]) -> Result<String, TeaError> {
    let mut cmd = Command::new(tea);
    cmd.args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = match tokio::time::timeout(TEA_TIMEOUT, cmd.output()).await {
        Err(_) => {
            return Err(command_error(
                args,
                format!(
                    "tea was terminated before completing (timed out after {}ms or exceeded the output limit)",
                    TEA_TIMEOUT.as_millis()
                ),
            ))
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => return Err(TeaError::Missing),
        Ok(Err(e)) => return Err(command_error(args, e.to_string())),
        Ok(Ok(o)) => o,
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        return Ok(stdout.trim().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let message = format!("Command failed: tea {}\n{stderr}", args.join(" "));
    if is_auth_failure_text(&stderr) || is_auth_failure_text(&message) {
        return Err(TeaError::Auth { stderr });
    }
    Err(command_error(
        args,
        if stderr.is_empty() { message } else { stderr },
    ))
}

/// `runJsonArray`: empty stdout is `[]`; each item must be an object with the
/// listed string fields (`required`).
async fn tea_json_array(
    tea: &str,
    cwd: &str,
    args: &[&str],
    required: &[&str],
) -> Result<Vec<Value>, TeaError> {
    let stdout = tea_run(tea, cwd, args).await?;
    if stdout.is_empty() {
        return Ok(vec![]);
    }
    let data: Value = serde_json::from_str(&stdout).map_err(|_| {
        command_error(
            args,
            format!(
                "tea did not return valid JSON ({} bytes)",
                stdout.encode_utf16().count()
            ),
        )
    })?;
    let items = data.as_array().cloned().ok_or_else(|| {
        command_error(
            args,
            "tea JSON did not match the expected schema: expected array".into(),
        )
    })?;
    for (i, item) in items.iter().enumerate() {
        for key in required {
            let ok = match *key {
                "id" => item.get("id").is_some_and(Value::is_number),
                k => item.get(k).is_some_and(Value::is_string),
            };
            if !ok {
                return Err(command_error(
                    args,
                    format!("tea JSON did not match the expected schema: [{i}].{key} is invalid"),
                ));
            }
        }
    }
    Ok(items)
}

// ---------------------------------------------------------------------------
// Search

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn parse_gitea_int(v: Option<&str>) -> i64 {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
        return 0;
    };
    // parseInt: leading sign + digits.
    let (neg, digits) = match v.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, v.strip_prefix('+').unwrap_or(v)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    match digits.parse::<i64>() {
        Ok(n) if neg => -n,
        Ok(n) => n,
        Err(_) => 0,
    }
}

fn map_state(state: &str) -> &'static str {
    match state.to_lowercase().as_str() {
        "open" => "open",
        "merged" => "merged",
        _ => "closed",
    }
}

fn split_labels(v: Option<&str>) -> Vec<String> {
    v.unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn strip_head_owner(head: Option<&str>) -> &str {
    let head = head.unwrap_or("");
    head.split_once(':').map_or(head, |(_, b)| b)
}

/// `parseGiteaRepoFromUrl` → `owner/name`.
fn project_path(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let path = rest.split_once('/').map_or("", |(_, p)| p);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    (segs.len() >= 2).then(|| format!("{}/{}", segs[0], segs[1]))
}

fn to_item(item: &Value, pr: bool) -> Value {
    let url = s(item, "url").unwrap_or("");
    let body = s(item, "body").filter(|b| !b.is_empty());
    let mut out = Map::new();
    out.insert(
        "kind".into(),
        json!(if pr { "change_request" } else { "issue" }),
    );
    out.insert("number".into(), json!(parse_gitea_int(s(item, "index"))));
    out.insert("title".into(), json!(s(item, "title").unwrap_or("")));
    out.insert("url".into(), json!(url));
    out.insert(
        "state".into(),
        json!(map_state(s(item, "state").unwrap_or(""))),
    );
    out.insert("body".into(), json!(body));
    out.insert("labels".into(), json!(split_labels(s(item, "labels"))));
    if let Some(p) = project_path(url) {
        out.insert("projectPath".into(), json!(p));
    }
    if pr {
        out.insert("baseRefName".into(), json!(s(item, "base").unwrap_or("")));
        out.insert(
            "headRefName".into(),
            json!(strip_head_owner(s(item, "head"))),
        );
    } else {
        out.insert("baseRefName".into(), Value::Null);
        out.insert("headRefName".into(), Value::Null);
    }
    out.insert("updatedAt".into(), json!(s(item, "updated").unwrap_or("")));
    Value::Object(out)
}

async fn list(
    tea: &str,
    cwd: &str,
    pr: bool,
    query: &str,
    limit: Option<u64>,
) -> Result<Vec<Value>, TeaError> {
    let limit_s = limit.map(|l| l.to_string());
    let mut args = if pr {
        vec![
            "pr",
            "list",
            "--fields",
            PR_LIST_FIELDS,
            "--state",
            "open",
            "-o",
            "json",
        ]
    } else {
        vec![
            "issue",
            "list",
            "--fields",
            ISSUE_LIST_FIELDS,
            "--state",
            "open",
            "-o",
            "json",
        ]
    };
    if let Some(l) = &limit_s {
        args.extend(["--limit", l.as_str()]);
    }
    let items = tea_json_array(tea, cwd, &args, &["index", "state", "url", "title"]).await?;
    let q = query.trim().to_lowercase();
    Ok(items
        .iter()
        .filter(|i| q.is_empty() || s(i, "title").unwrap_or("").to_lowercase().contains(&q))
        .map(|i| to_item(i, pr))
        .collect())
}

/// `searchIssuesAndPrs` → (items, authState); Err is the first non-auth failure.
async fn search(
    tea: &str,
    cwd: &str,
    query: &str,
    limit: Option<u64>,
    kinds: &[&str],
) -> Result<(Vec<Value>, &'static str), TeaError> {
    let want_issues = kinds.contains(&"issue");
    let want_prs = kinds.contains(&"change_request");
    let (issues, prs) = tokio::join!(
        async {
            if want_issues {
                Some(list(tea, cwd, false, query, limit).await)
            } else {
                None
            }
        },
        async {
            if want_prs {
                Some(list(tea, cwd, true, query, limit).await)
            } else {
                None
            }
        }
    );
    let results: Vec<Result<Vec<Value>, TeaError>> = [issues, prs].into_iter().flatten().collect();
    if !results.is_empty()
        && results
            .iter()
            .all(|r| r.as_ref().err().is_some_and(TeaError::is_auth_or_missing))
    {
        let missing = results.iter().any(|r| matches!(r, Err(TeaError::Missing)));
        return Ok((
            vec![],
            if missing {
                "cli_missing"
            } else {
                "unauthenticated"
            },
        ));
    }
    let mut items = Vec::new();
    let mut first_err = None;
    for r in results {
        match r {
            Ok(v) => items.extend(v),
            Err(e) if !e.is_auth_or_missing() => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(_) => {}
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    items.sort_by_key(|i| std::cmp::Reverse(parse_optional_time(i["updatedAt"].as_str())));
    Ok((items, "authenticated"))
}

// ---------------------------------------------------------------------------
// Timeline

/// `findTeaLoginNameForHost(...) !== null`.
pub fn host_has_login(stdout: &str, host: &str) -> bool {
    let Ok(Value::Array(logins)) = serde_json::from_str::<Value>(stdout) else {
        return false;
    };
    // Schema: every login an object whose name/url/ssh_host are strings if present.
    let valid = logins.iter().all(|l| {
        l.is_object()
            && ["name", "url", "ssh_host"]
                .iter()
                .all(|k| l.get(*k).map_or(true, Value::is_string))
    });
    if !valid {
        return false;
    }
    let target = host.to_lowercase();
    logins.iter().any(|l| {
        let url_host = s(l, "url").and_then(|u| {
            let rest = u.split_once("://")?.1;
            let auth = rest.split(['/', '?', '#']).next()?;
            let hp = auth.rsplit('@').next()?;
            let h = if hp.starts_with('[') {
                hp.split(']').next().map(|h| format!("{h}]"))?
            } else {
                hp.split(':').next()?.to_string()
            };
            Some(h.to_lowercase())
        });
        let matched = [
            s(l, "ssh_host").map(str::to_lowercase),
            s(l, "name").map(str::to_lowercase),
            url_host,
        ]
        .into_iter()
        .flatten()
        .any(|c| c == target);
        matched && s(l, "name").is_some()
    })
}

async fn is_authenticated(tea: &str, cwd: &str, host: &str) -> bool {
    match tea_run(tea, cwd, &["login", "list", "-o", "json"]).await {
        Ok(stdout) => host_has_login(&stdout, host),
        Err(_) => false,
    }
}

fn classify_timeline_error_kind(stderr: &str) -> &'static str {
    let n = stderr.to_lowercase();
    if n.contains("404") || n.contains("not found") {
        "not_found"
    } else if n.contains("403") || n.contains("forbidden") || is_auth_failure_text(stderr) {
        "forbidden"
    } else {
        "unknown"
    }
}

fn timeline_error(e: &TeaError) -> Value {
    match e {
        TeaError::Missing | TeaError::Auth { .. } => {
            json!({ "kind": "forbidden", "message": e.to_string() })
        }
        TeaError::Command { stderr, .. } => json!({
            "kind": classify_timeline_error_kind(stderr),
            "message": if stderr.is_empty() { e.to_string() } else { stderr.clone() },
        }),
    }
}

fn encode_uri_component(s: &str) -> String {
    super::jenkins::encode_uri_component(s)
}

struct Bucket {
    items: Vec<Value>,
    truncated: bool,
}

async fn bucket_pages(
    tea: &str,
    cwd: &str,
    owner: &str,
    repo: &str,
    suffix: &str,
) -> Result<Bucket, TeaError> {
    let mut items = Vec::new();
    for page in 1..=TIMELINE_MAX_PAGES_PER_BUCKET {
        let path = format!(
            "repos/{}/{}/{suffix}?page={page}&limit={TIMELINE_PAGE_SIZE}",
            encode_uri_component(owner),
            encode_uri_component(repo)
        );
        let page_items = tea_json_array(tea, cwd, &["api", &path], &["id"]).await?;
        let n = page_items.len();
        items.extend(page_items);
        if n < TIMELINE_PAGE_SIZE {
            return Ok(Bucket {
                items,
                truncated: false,
            });
        }
    }
    Ok(Bucket {
        items,
        truncated: true,
    })
}

fn user_fields(user: Option<&Value>) -> (Value, Value, Value) {
    let user = user.filter(|u| u.is_object());
    let login = user
        .and_then(|u| s(u, "login").or_else(|| s(u, "full_name")))
        .unwrap_or("unknown");
    let url = user.and_then(|u| s(u, "html_url"));
    let avatar = user.and_then(|u| s(u, "avatar_url"));
    (json!(login), json!(url), json!(avatar))
}

fn id_str(v: &Value) -> String {
    match &v["id"] {
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn comment_item(c: &Value, pr_url: &str) -> Option<Value> {
    if c.get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t != "comment")
    {
        return None;
    }
    let (author, author_url, avatar) = user_fields(c.get("user"));
    let id = id_str(c);
    Some(json!({
        "kind": "comment",
        "id": id,
        "author": author,
        "authorUrl": author_url,
        "avatarUrl": avatar,
        "body": s(c, "body").unwrap_or(""),
        "createdAt": parse_optional_time(s(c, "created_at")),
        "url": s(c, "html_url").map(String::from).unwrap_or_else(|| format!("{pr_url}#issuecomment-{id}")),
    }))
}

fn review_state(state: &str) -> &'static str {
    match state.trim().to_uppercase().as_str() {
        "APPROVED" | "APPROVE" => "approved",
        "REQUEST_CHANGES" | "REQUESTED_CHANGES" | "CHANGES_REQUESTED" => "changes_requested",
        _ => "commented",
    }
}

fn review_item(r: &Value) -> Value {
    let (author, author_url, avatar) = user_fields(r.get("user"));
    json!({
        "kind": "review",
        "id": id_str(r),
        "author": author,
        "authorUrl": author_url,
        "avatarUrl": avatar,
        "body": s(r, "body").unwrap_or(""),
        "createdAt": parse_optional_time(s(r, "submitted_at").or_else(|| s(r, "updated_at"))),
        "url": s(r, "html_url").unwrap_or(""),
        "reviewState": review_state(s(r, "state").unwrap_or("")),
    })
}

fn review_comment_item(c: &Value) -> Value {
    let (author, author_url, avatar) = user_fields(c.get("user"));
    let mut out = Map::new();
    out.insert("kind".into(), json!("comment"));
    out.insert("id".into(), json!(id_str(c)));
    out.insert("author".into(), author);
    out.insert("authorUrl".into(), author_url);
    out.insert("avatarUrl".into(), avatar);
    out.insert("body".into(), json!(s(c, "body").unwrap_or("")));
    out.insert(
        "createdAt".into(),
        json!(parse_optional_time(
            s(c, "created_at").or_else(|| s(c, "updated_at"))
        )),
    );
    out.insert("url".into(), json!(s(c, "html_url").unwrap_or("")));
    if let Some(rid) = c.get("pull_request_review_id").filter(|v| v.is_number()) {
        out.insert("reviewId".into(), json!(rid.to_string()));
    }
    if let Some(path) = s(c, "path").filter(|p| !p.is_empty()) {
        let position = c.get("position").filter(|v| v.is_number());
        let anchor_pos = position.or_else(|| c.get("original_position").filter(|v| v.is_number()));
        let anchor = match anchor_pos {
            Some(p) => format!("pos-{p}"),
            None => format!("comment-{}", id_str(c)),
        };
        let mut loc = Map::new();
        loc.insert("path".into(), json!(path));
        if let Some(p) = position {
            loc.insert("line".into(), p.clone());
        }
        loc.insert("threadId".into(), json!(format!("{path}#{anchor}")));
        if let Some(resolver) = c.get("resolver") {
            loc.insert("isResolved".into(), json!(!resolver.is_null()));
        }
        out.insert("location".into(), Value::Object(loc));
    }
    Value::Object(out)
}

/// `getPullRequestTimeline` → (items, truncated, error).
async fn timeline(
    tea: &str,
    cwd: &str,
    pr_number: u64,
    owner: &str,
    repo: &str,
) -> (Vec<Value>, bool, Value) {
    let n = pr_number.to_string();
    let view = match tea_run(tea, cwd, &["pr", &n, "-o", "json"]).await {
        Err(e) => return (vec![], false, timeline_error(&e)),
        Ok(stdout) => stdout,
    };
    let view_args = ["pr", n.as_str(), "-o", "json"];
    let pr: Value = match serde_json::from_str(&view) {
        Ok(v) => v,
        Err(_) => {
            let e = command_error(
                &view_args,
                format!(
                    "tea did not return valid JSON ({} bytes)",
                    view.encode_utf16().count()
                ),
            );
            return (vec![], false, timeline_error(&e));
        }
    };
    let Some(pr_url) = pr
        .get("url")
        .and_then(Value::as_str)
        .filter(|_| pr.get("index").is_some_and(Value::is_number))
    else {
        let e = command_error(
            &view_args,
            "tea JSON did not match the expected schema: index/url missing".into(),
        );
        return (vec![], false, timeline_error(&e));
    };
    let (cs, rs) = (
        format!("issues/{pr_number}/comments"),
        format!("pulls/{pr_number}/reviews"),
    );
    let (comments, reviews) = tokio::join!(
        bucket_pages(tea, cwd, owner, repo, &cs),
        bucket_pages(tea, cwd, owner, repo, &rs),
    );
    if let (Err(e), Err(_)) = (&comments, &reviews) {
        return (vec![], false, timeline_error(e));
    }
    let empty = || Bucket {
        items: vec![],
        truncated: false,
    };
    let comments = comments.unwrap_or_else(|_| empty());
    let reviews = reviews.unwrap_or_else(|_| empty());
    let with_comments: Vec<&Value> = reviews
        .items
        .iter()
        .filter(|r| {
            r.get("comments_count")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                > 0.0
        })
        .collect();
    let suffixes: Vec<String> = with_comments
        .iter()
        .map(|r| format!("pulls/{pr_number}/reviews/{}/comments", id_str(r)))
        .collect();
    // At most REVIEW_COMMENTS_FAN_OUT_CONCURRENCY `tea api` processes at once.
    let mut groups: Vec<Result<Bucket, TeaError>> = Vec::new();
    for chunk in suffixes.chunks(REVIEW_COMMENTS_FAN_OUT_CONCURRENCY) {
        let futs: Vec<_> = chunk
            .iter()
            .map(|suffix| bucket_pages(tea, cwd, owner, repo, suffix))
            .collect();
        groups.extend(futures_util::future::join_all(futs).await);
    }
    let mut truncated = comments.truncated || reviews.truncated;
    let mut items: Vec<Value> = comments
        .items
        .iter()
        .filter_map(|c| comment_item(c, pr_url))
        .collect();
    items.extend(reviews.items.iter().map(review_item));
    for g in groups.into_iter().flatten() {
        truncated |= g.truncated;
        items.extend(g.items.iter().map(review_comment_item));
    }
    items.sort_by(|a, b| {
        let (ta, tb) = (a["createdAt"].as_i64(), b["createdAt"].as_i64());
        ta.cmp(&tb)
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    (items, truncated, Value::Null)
}

async fn timeline_rpc(
    tea: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    message: &Value,
    forge: &Resolved,
) -> Value {
    let pr = message.get("prNumber").cloned().unwrap_or(Value::Null);
    let owner = message["repoOwner"].as_str().unwrap_or_default();
    let repo = message["repoName"].as_str().unwrap_or_default();
    let Some(number) = pr
        .as_u64()
        .filter(|n| *n > 0 && is_repo_segment(owner) && is_repo_segment(repo))
    else {
        return invalid_timeline_identity(reply_cwd, pr, request_id);
    };
    if !is_authenticated(tea, cwd, &forge.host).await {
        return json!({ "cwd": reply_cwd, "prNumber": pr, "items": [], "truncated": false,
            "error": { "kind": "unknown", "message": format!("{} CLI is unavailable or not authenticated", forge.forge.display_name()) },
            "requestId": request_id, "githubFeaturesEnabled": false });
    }
    let (items, truncated, error) = timeline(tea, cwd, number, owner, repo).await;
    json!({ "cwd": reply_cwd, "prNumber": number, "items": items, "truncated": truncated,
        "error": error, "requestId": request_id, "githubFeaturesEnabled": true })
}

// ---------------------------------------------------------------------------
// PR create (`createPullRequest` in checkout-git.ts + the tea adapter)

fn extract_pull_request_url(stdout: &str) -> Option<&str> {
    stdout.split_whitespace().find_map(|tok| {
        // /https?:\/\/\S+\/pulls\/\d+/ — greedy \S+ takes the last /pulls/N in the token.
        let start = tok.find("http://").or_else(|| tok.find("https://"))?;
        let tok = &tok[start..];
        let scheme_end = tok.find("://")? + 3;
        let mut best = None;
        for (i, _) in tok.match_indices("/pulls/") {
            if i <= scheme_end {
                continue;
            }
            let digits = tok[i + 7..].bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                best = Some(&tok[..i + 7 + digits]);
            }
        }
        best
    })
}

fn parse_index_from_url(url: &str) -> Option<u64> {
    let i = url.find("/pulls/")?;
    let digits: String = url[i + 7..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

async fn create_pull_request(
    tea: &str,
    cwd: &str,
    ctx: &Ctx,
    title: &str,
    body: &str,
    requested_base: Option<&str>,
) -> anyhow::Result<(String, u64)> {
    git::require_git_repo(cwd).await?;
    let head = git::current_branch(cwd).await;
    let (stored, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let base = git::operation_base_ref(stored, resolved, requested_base)?;
    let Some(head) = head else {
        anyhow::bail!("Unable to determine head branch for PR");
    };
    let Some(base) = base else {
        anyhow::bail!("Unable to determine base branch for PR");
    };
    let base = git::branch_name_from_ref(&base);
    git::run(cwd, &["push", "-u", "origin", &head], git::WRITE).await?;
    let args = [
        "pr",
        "create",
        "--title",
        title,
        "--description",
        body,
        "--head",
        &head,
        "--base",
        &base,
    ];
    let stdout = tea_run(tea, cwd, &args).await?;
    let Some(url) = extract_pull_request_url(&stdout) else {
        return Err(command_error(
            &args,
            "tea reported a created pull request but returned no URL".into(),
        )
        .into());
    };
    let Some(number) = parse_index_from_url(url) else {
        return Err(command_error(
            &args,
            format!("tea returned a pull request URL without an index: {url}"),
        )
        .into());
    };
    Ok((url.to_string(), number))
}

#[cfg(test)]
mod tests {
    use super::super::resolve::ForgeId;
    use super::*;
    use crate::workspaces::testutil::{payload, sh, temp_dir, temp_repo};
    use std::path::{Path, PathBuf};

    /// A fake `tea`: each rule is (argv substring, exit code, stdout, stderr);
    /// first match wins; every call's argv is appended to `calls`.
    struct FakeTea {
        bin: PathBuf,
        log: PathBuf,
    }

    impl FakeTea {
        fn new(rules: &[(&str, i32, &str, &str)]) -> Self {
            let dir = temp_dir();
            let log = dir.join("calls");
            let mut script = format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nargs=\"$*\"\n",
                log.display()
            );
            for (i, (pat, code, out, err)) in rules.iter().enumerate() {
                let o = dir.join(format!("o{i}"));
                let e = dir.join(format!("e{i}"));
                std::fs::write(&o, out).unwrap();
                std::fs::write(&e, err).unwrap();
                script.push_str(&format!(
                    "case \"$args\" in *'{pat}'*) cat '{}'; cat '{}' >&2; exit {code};; esac\n",
                    o.display(),
                    e.display()
                ));
            }
            script.push_str("echo \"unexpected: $args\" >&2; exit 1\n");
            let bin = dir.join("tea");
            std::fs::write(&bin, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            Self { bin, log }
        }
        fn tea(&self) -> &str {
            self.bin.to_str().unwrap()
        }
        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .map(String::from)
                .collect()
        }
    }

    fn resolved() -> Resolved {
        Resolved {
            forge: ForgeId::Codeberg,
            host: "codeberg.org".into(),
            remote_url: "https://codeberg.org/acme/widgets.git".into(),
        }
    }

    fn msg(kind: &str, cwd: &Path, extra: Value) -> Value {
        let mut m = json!({ "type": kind, "requestId": "r1", "cwd": cwd.to_str().unwrap() });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        m
    }

    fn ctx() -> Ctx {
        Ctx {
            home: temp_dir(),
            ..Ctx::load()
        }
    }

    #[test]
    fn helpers_match_ts() {
        assert!(is_auth_failure_text("Error: no logins configured"));
        assert!(is_auth_failure_text("HTTP 401"));
        assert!(!is_auth_failure_text("x4011"));
        assert_eq!(
            redact(&[
                "pr",
                "create",
                "--title",
                "secret",
                "--description",
                "b",
                "--head",
                "h"
            ]),
            [
                "pr",
                "create",
                "--title",
                "<redacted>",
                "--description",
                "<redacted>",
                "--head",
                "h"
            ]
        );
        assert_eq!(parse_gitea_int(Some(" 12abc")), 12);
        assert_eq!(parse_gitea_int(Some("x")), 0);
        assert_eq!(strip_head_owner(Some("fork:feat")), "feat");
        assert_eq!(split_labels(Some("a, b,,c")), ["a", "b", "c"]);
        assert_eq!(
            project_path("https://codeberg.org/acme/w/pulls/3"),
            Some("acme/w".into())
        );
        assert_eq!(
            extract_pull_request_url("Created https://codeberg.org/a/b/pulls/12 ok"),
            Some("https://codeberg.org/a/b/pulls/12")
        );
        assert_eq!(parse_index_from_url("https://h/a/b/pulls/12"), Some(12));
        let logins = r#"[{"name":"cb","url":"https://Codeberg.org","ssh_host":""}]"#;
        assert!(host_has_login(logins, "codeberg.org"));
        assert!(!host_has_login(logins, "gitea.com"));
        assert!(!host_has_login("not json", "codeberg.org"));
        assert_eq!(review_state("request_changes"), "changes_requested");
        assert!(supports(&json!({"type": "forge.search.request"})));
        assert!(!supports(&json!({"type": "github_search_request"})));
        assert!(!supports(&json!({"type": "checkout_pr_status_request"})));
    }

    #[tokio::test]
    async fn search_parses_string_fields_filters_and_sorts() {
        let issues = r#"[{"index":"3","state":"open","url":"https://codeberg.org/acme/w/issues/3","title":"Fix bug","body":"","labels":"bug, ui","updated":"2026-01-01T00:00:00Z"},
            {"index":"4","state":"open","url":"https://codeberg.org/acme/w/issues/4","title":"Other","updated":"2026-01-03T00:00:00Z"}]"#;
        let prs = r#"[{"index":"9","state":"open","url":"https://codeberg.org/acme/w/pulls/9","title":"fix BUG fast","body":"b","base":"main","head":"fork:feat","updated":"2026-01-02T00:00:00Z","ci":"success"}]"#;
        let fake = FakeTea::new(&[("issue list", 0, issues, ""), ("pr list", 0, prs, "")]);
        let repo = temp_repo();
        let out = handle_with(
            fake.tea(),
            &msg(
                "forge.search.request",
                &repo,
                json!({ "query": " bug ", "limit": 5 }),
            ),
            &ctx(),
            &resolved(),
        )
        .await
        .unwrap();
        let p = payload(&out);
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["error"], Value::Null);
        let items = p["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["kind"], "change_request");
        assert_eq!(items[0]["number"], 9);
        assert_eq!(items[0]["headRefName"], "feat");
        assert_eq!(items[0]["forge"], "codeberg");
        assert_eq!(items[0]["projectPath"], "acme/w");
        assert_eq!(items[1]["kind"], "issue");
        assert_eq!(items[1]["body"], Value::Null);
        assert_eq!(items[1]["labels"], json!(["bug", "ui"]));
        assert_eq!(items[1]["baseRefName"], Value::Null);
        let calls = fake.calls();
        assert!(calls.contains(&format!(
            "issue list --fields {ISSUE_LIST_FIELDS} --state open -o json --limit 5"
        )));
        assert!(calls.contains(&format!(
            "pr list --fields {PR_LIST_FIELDS} --state open -o json --limit 5"
        )));
    }

    #[tokio::test]
    async fn search_auth_missing_and_errors() {
        let repo = temp_repo();
        let m = msg("forge.search.request", &repo, json!({ "query": "x" }));
        let fake = FakeTea::new(&[("list", 1, "", "Error: no logins configured")]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        assert_eq!(payload(&out)["authState"], "unauthenticated");
        let out = handle_with("/nonexistent/tea", &m, &ctx(), &resolved())
            .await
            .unwrap();
        assert_eq!(payload(&out)["authState"], "cli_missing");
        assert_eq!(payload(&out)["items"], json!([]));
        let fake = FakeTea::new(&[("issue list", 0, "[]", ""), ("pr list", 0, "{bad", "")]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["authState"], "error");
        assert_eq!(
            p["error"],
            format!("Gitea CLI command failed: tea pr list --fields {PR_LIST_FIELDS} --state open -o json")
        );
    }

    const LOGINS: &str = r#"[{"name":"cb","url":"https://codeberg.org"}]"#;

    #[tokio::test]
    async fn timeline_builds_sorted_items_with_pagination() {
        let page_of = |n: usize| {
            let v: Vec<Value> = (0..n)
                .map(|i| json!({"id": 1000 + i, "body": "c", "created_at": "2026-01-05T00:00:00Z", "user": {"login": "u"}}))
                .collect();
            serde_json::to_string(&v).unwrap()
        };
        let full = page_of(50);
        let comments = r#"[{"id":1,"body":"hi","created_at":"2026-01-01T00:00:00Z","user":{"login":"al","html_url":"https://cb/al"}},{"id":2,"type":"close","created_at":"2026-01-01T00:00:00Z"}]"#;
        let reviews = r#"[{"id":7,"state":"APPROVED","body":"lgtm","comments_count":1,"submitted_at":"2026-01-02T00:00:00Z","user":{"full_name":"Bo"}}]"#;
        let rc = r#"[{"id":8,"body":"nit","path":"a.rs","position":4,"pull_request_review_id":7,"resolver":null,"created_at":"2026-01-03T00:00:00Z"}]"#;
        let fake = FakeTea::new(&[
            ("login list", 0, LOGINS, ""),
            (
                "pr 5 -o json",
                0,
                r#"{"index":5,"url":"https://codeberg.org/acme/w/pulls/5"}"#,
                "",
            ),
            ("issues/5/comments?page=1&", 0, comments, ""),
            ("reviews/7/comments?page=", 0, rc, ""),
            ("pulls/5/reviews?page=1&", 0, reviews, ""),
            ("pulls/5/reviews?page=", 0, "[]", ""),
            ("issues/5/comments", 0, &full, ""),
        ]);
        let repo = temp_repo();
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "acme", "repoName": "w" }),
        );
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["error"], Value::Null);
        assert_eq!(p["githubFeaturesEnabled"], true);
        // Comments page 1 is short, so no truncation.
        assert_eq!(p["truncated"], false);
        let items = p["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["id"], "1");
        assert_eq!(
            items[0]["url"],
            "https://codeberg.org/acme/w/pulls/5#issuecomment-1"
        );
        assert_eq!(items[0]["authorUrl"], "https://cb/al");
        assert_eq!(items[1]["kind"], "review");
        assert_eq!(items[1]["author"], "Bo");
        assert_eq!(items[1]["reviewState"], "approved");
        assert_eq!(items[2]["reviewId"], "7");
        assert_eq!(
            items[2]["location"],
            json!({"path": "a.rs", "line": 4, "threadId": "a.rs#pos-4", "isResolved": false})
        );
        assert!(fake
            .calls()
            .contains(&"api repos/acme/w/issues/5/comments?page=1&limit=50".to_string()));
    }

    #[tokio::test]
    async fn timeline_truncates_after_four_full_pages() {
        let full: Vec<Value> = (0..50)
            .map(|i| json!({"id": i, "created_at": "2026-01-01T00:00:00Z"}))
            .collect();
        let full = serde_json::to_string(&full).unwrap();
        let fake = FakeTea::new(&[
            ("login list", 0, LOGINS, ""),
            ("pr 5 -o json", 0, r#"{"index":5,"url":"u"}"#, ""),
            ("issues/5/comments", 0, &full, ""),
            ("pulls/5/reviews", 0, "", ""),
        ]);
        let repo = temp_repo();
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "acme", "repoName": "w" }),
        );
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["truncated"], true);
        assert_eq!(p["items"].as_array().unwrap().len(), 200);
        assert_eq!(
            fake.calls()
                .iter()
                .filter(|c| c.contains("issues/5/comments"))
                .count(),
            4
        );
    }

    #[tokio::test]
    async fn timeline_gate_and_error_paths() {
        let repo = temp_repo();
        let m = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 5, "repoOwner": "acme", "repoName": "w" }),
        );
        // No login for the host.
        let fake = FakeTea::new(&[(
            "login list",
            0,
            r#"[{"name":"x","url":"https://gitea.com"}]"#,
            "",
        )]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(
            p["error"]["message"],
            "Codeberg CLI is unavailable or not authenticated"
        );
        assert_eq!(p["githubFeaturesEnabled"], false);
        assert!(p.get("authState").is_none());
        // PR view fails with a 404.
        let fake = FakeTea::new(&[
            ("login list", 0, LOGINS, ""),
            ("pr 5", 1, "", "Error: 404 Not Found"),
        ]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(
            p["error"],
            json!({"kind": "not_found", "message": "Error: 404 Not Found"})
        );
        assert_eq!(p["githubFeaturesEnabled"], true);
        // Invalid identity.
        let bad = msg(
            "pull_request_timeline_request",
            &repo,
            json!({ "prNumber": 0, "repoOwner": "acme", "repoName": "w" }),
        );
        let out = handle_with(fake.tea(), &bad, &ctx(), &resolved())
            .await
            .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "Pull request timeline request has invalid PR identity"
        );
    }

    fn feature_repo() -> PathBuf {
        let repo = temp_repo();
        let remote = repo.parent().unwrap().join("remote.git");
        sh(
            repo.parent().unwrap(),
            &["init", "-q", "--bare", remote.to_str().unwrap()],
        );
        sh(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        sh(&repo, &["push", "-q", "origin", "main"]);
        sh(&repo, &["checkout", "-qb", "feature"]);
        repo
    }

    #[tokio::test]
    async fn pr_create_pushes_and_parses_url() {
        let repo = feature_repo();
        let fake = FakeTea::new(&[(
            "pr create",
            0,
            "Created\nhttps://codeberg.org/acme/w/pulls/12\n",
            "",
        )]);
        let m = msg(
            "checkout_pr_create_request",
            &repo,
            json!({ "title": "T", "body": "B", "baseRef": "main" }),
        );
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["url"], "https://codeberg.org/acme/w/pulls/12");
        assert_eq!(p["number"], 12);
        assert_eq!(out.refresh, vec![repo.to_str().unwrap().to_string()]);
        assert_eq!(
            fake.calls(),
            ["pr create --title T --description B --head feature --base main"]
        );
        // No URL in stdout: redacted argv in the message.
        let fake = FakeTea::new(&[("pr create", 0, "done", "")]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["error"]["code"], "UNKNOWN");
        assert_eq!(
            p["error"]["message"],
            "Gitea CLI command failed: tea pr create --title <redacted> --description <redacted> --head feature --base main"
        );
        assert!(out.refresh.is_empty());
        let fake = FakeTea::new(&[("pr create", 1, "", "401 Unauthorized")]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "Gitea CLI authentication failed"
        );
    }
}
