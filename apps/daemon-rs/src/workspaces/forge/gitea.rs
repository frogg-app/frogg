//! Native Gitea-family adapter (gitea.com, codeberg.org, self-hosted Gitea and
//! Forgejo), ported from `services/gitea-service.ts` and the forge-neutral
//! session handlers in `checkout-session.ts`. Shells out to `tea` the way the TS
//! adapter does, and answers every request fresh (Node's snapshot and head-SHA
//! caches are not reproduced).
//!
//! Native: `forge.search.request`, `pull_request_timeline_request`,
//! `checkout_pr_create_request` (title and body given), `checkout_pr_status_request`
//! (the `loadForgeSnapshot` path: lookup target from `pr::facts`, open-list then
//! recent-API PR match, commit statuses merged with paged Actions tasks and the
//! approval enrichment), `checkout_pr_merge_request` (with the Gitea merge guard),
//! `checkout.forge/github.set_auto_merge.request` (always the adapter's
//! "not supported on Gitea yet" error) and `checkout.forge/github.get_check_details.request`.
//!
//! Still served by Node, on purpose:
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
            "forge.search.request"
                | "pull_request_timeline_request"
                | "checkout_pr_create_request"
                | "checkout_pr_status_request"
                | "checkout_pr_merge_request"
                | "checkout.forge.set_auto_merge.request"
                | "checkout.github.set_auto_merge.request"
                | "checkout.forge.get_check_details.request"
                | "checkout.github.get_check_details.request"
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
        "checkout_pr_status_request" => {
            pr_status(tea, &cwd, &reply_cwd, &request_id, ctx, forge.forge.id()).await
        }
        "checkout_pr_merge_request" => {
            let method = message.get("mergeMethod")?.as_str()?;
            match merge(tea, &cwd, ctx, method).await {
                Ok(()) => Outcome::reply(
                    "checkout_pr_merge_response",
                    json!({ "cwd": reply_cwd, "success": true, "error": null, "requestId": request_id }),
                )
                .refreshing(reply_cwd),
                Err(e) => Outcome::reply(
                    "checkout_pr_merge_response",
                    json!({ "cwd": reply_cwd, "success": false, "error": checkout_error(&e), "requestId": request_id }),
                ),
            }
        }
        "checkout.forge.set_auto_merge.request" | "checkout.github.set_auto_merge.request" => {
            let response = kind.replace(".request", ".response");
            let enabled = message.get("enabled")?.as_bool()?;
            let method = message.get("mergeMethod").and_then(Value::as_str);
            let e = auto_merge_error(tea, &cwd, ctx, enabled, method).await;
            Outcome::reply(
                &response,
                json!({ "cwd": reply_cwd, "enabled": enabled, "success": false, "error": checkout_error(&e), "requestId": request_id }),
            )
        }
        "checkout.forge.get_check_details.request"
        | "checkout.github.get_check_details.request" => {
            let response = kind.replace(".request", ".response");
            let payload = match check_details(tea, &cwd, message).await {
                Ok(details) => {
                    json!({ "cwd": reply_cwd, "success": true, "details": details, "error": null, "requestId": request_id })
                }
                Err(err) => json!({ "cwd": reply_cwd, "success": false, "details": null,
                    "error": { "code": "UNKNOWN", "message": err.to_string() }, "requestId": request_id }),
            };
            Outcome::reply(&response, payload)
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

// ---------------------------------------------------------------------------
// Current-PR status (`loadForgeSnapshot` → `getPullRequestStatusUncached` →
// `getCurrentPullRequestStatus`). Gitea's `authProbeCanThrow` is unset, so no
// auth probe: the precise auth state comes from the lookup itself.

const CURRENT_PR_LOOKUP_PAGE_SIZE: usize = 50;
const CURRENT_PR_OPEN_LOOKUP_MAX_PAGES: usize = 4;
const GITEA_ACTION_PAGE_LIMIT: usize = 50;
const GITEA_ACTION_MAX_PAGES: usize = 5;
const RELATIVE_URL_ORIGIN: &str = "https://gitea.invalid";

/// `GiteaPrListItem` (tea's flattened, all-string list shape).
#[derive(Debug, Clone, Default)]
struct PrItem {
    index: String,
    state: String,
    url: String,
    title: String,
    mergeable: Option<String>,
    base: Option<String>,
    head: Option<String>,
    ci: Option<String>,
}

impl PrItem {
    fn from_list(v: &Value) -> Self {
        let o = |k: &str| s(v, k).map(str::to_string);
        Self {
            index: o("index").unwrap_or_default(),
            state: o("state").unwrap_or_default(),
            url: o("url").unwrap_or_default(),
            title: o("title").unwrap_or_default(),
            mergeable: o("mergeable"),
            base: o("base"),
            head: o("head"),
            ci: o("ci"),
        }
    }

    /// `currentPullRequestApiToListItem`.
    fn from_api(v: &Value) -> Self {
        let login = |p: &str| {
            v.pointer(p)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        let head_ref = v.pointer("/head/ref").and_then(Value::as_str).unwrap_or("");
        let head = match (
            login("/head/repo/owner/login"),
            login("/base/repo/owner/login"),
        ) {
            (Some(h), b) if Some(h) != b => format!("{h}:{head_ref}"),
            _ => head_ref.to_string(),
        };
        Self {
            index: v.get("number").map(Value::to_string).unwrap_or_default(),
            state: if v.get("merged") == Some(&Value::Bool(true)) {
                "merged".into()
            } else {
                s(v, "state").unwrap_or("").into()
            },
            url: s(v, "html_url").unwrap_or("").into(),
            title: s(v, "title").unwrap_or("").into(),
            mergeable: v
                .get("mergeable")
                .and_then(Value::as_bool)
                .map(|b| b.to_string()),
            base: v
                .pointer("/base/ref")
                .and_then(Value::as_str)
                .map(str::to_string),
            head: Some(head),
            ci: None,
        }
    }
}

/// `parseGiteaInt`: None for a missing or non-numeric value.
fn parse_int_opt(v: Option<&str>) -> Option<i64> {
    let v = v.filter(|v| !v.trim().is_empty())?;
    let t = v.trim_start();
    let (neg, digits) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let n = digits.parse::<i64>().ok()?;
    Some(if neg { -n } else { n })
}

fn parse_bool(v: Option<&str>) -> bool {
    v.is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

fn head_has_owner(head: Option<&str>) -> bool {
    head.is_some_and(|h| h.contains(':'))
}

/// `giteaHeadOwner`.
fn head_owner(item: &PrItem) -> Option<String> {
    if let Some((owner, _)) = item.head.as_deref().and_then(|h| h.split_once(':')) {
        return Some(owner.to_string());
    }
    project_path(&item.url).and_then(|p| p.split('/').next().map(str::to_string))
}

/// `matchesCurrentHeadRef`.
fn matches_head(item: &PrItem, head_ref: &str, expected_owner: Option<&str>) -> bool {
    if strip_head_owner(item.head.as_deref()) != head_ref {
        return false;
    }
    match expected_owner {
        None => !head_has_owner(item.head.as_deref()),
        Some(o) => head_owner(item).as_deref() == Some(o),
    }
}

fn map_ci_status(ci: Option<&str>) -> &'static str {
    match ci.map(str::to_lowercase).as_deref() {
        Some("success") => "success",
        Some("failure" | "error" | "warning") => "failure",
        Some("pending" | "running") => "pending",
        _ => "none",
    }
}

/// `mapGiteaCommitState` (protocol/gitea-status.ts).
fn map_commit_state(state: &str) -> &'static str {
    match state.to_lowercase().as_str() {
        "success" => "success",
        "failure" | "error" | "warning" => "failure",
        "skipped" => "skipped",
        _ => "pending",
    }
}

fn map_task_status(status: &str) -> &'static str {
    match status.to_lowercase().as_str() {
        "success" => "success",
        "failure" | "failed" | "error" => "failure",
        "cancelled" | "canceled" => "cancelled",
        "skipped" => "skipped",
        _ => "pending",
    }
}

/// `toCurrentPullRequestStatus`.
fn to_status(item: &PrItem) -> Map<String, Value> {
    let (owner, name) = match project_path(&item.url) {
        Some(p) => {
            let (o, n) = p.split_once('/').unwrap_or_default();
            (Some(o.to_string()), Some(n.to_string()))
        }
        None => (None, None),
    };
    let state = map_state(&item.state);
    let mut m = Map::new();
    if let Some(n) = parse_int_opt(Some(&item.index)) {
        m.insert("number".into(), json!(n));
    }
    if let Some(o) = &owner {
        m.insert("repoOwner".into(), json!(o));
    }
    if let Some(n) = &name {
        m.insert("repoName".into(), json!(n));
    }
    if let (Some(o), Some(n)) = (&owner, &name) {
        m.insert("projectPath".into(), json!(format!("{o}/{n}")));
    }
    m.insert("url".into(), json!(item.url));
    m.insert("title".into(), json!(item.title));
    m.insert("state".into(), json!(state));
    m.insert(
        "baseRefName".into(),
        json!(item.base.as_deref().unwrap_or("")),
    );
    m.insert(
        "headRefName".into(),
        json!(strip_head_owner(item.head.as_deref())),
    );
    m.insert("isMerged".into(), json!(state == "merged"));
    m.insert(
        "mergeable".into(),
        json!(match &item.mergeable {
            None => "UNKNOWN",
            Some(v) if parse_bool(Some(v)) => "MERGEABLE",
            Some(_) => "CONFLICTING",
        }),
    );
    m.insert("checks".into(), json!([]));
    m.insert(
        "checksStatus".into(),
        json!(map_ci_status(item.ci.as_deref())),
    );
    m.insert("reviewDecision".into(), Value::Null);
    m.insert(
        "forgeSpecific".into(),
        json!({
            "forge": "gitea",
            "mergeable": parse_bool(item.mergeable.as_deref()),
            "hasMerged": state == "merged",
            "ciStatus": item.ci.as_deref().filter(|c| !c.is_empty()),
        }),
    );
    m
}

/// `resolveCurrentRepoIdentity`: origin's `owner/name` (exactly two segments).
async fn repo_identity(cwd: &str) -> Option<(String, String)> {
    let url = git::origin_url(cwd).await?;
    let (_, path) = super::remote_host_and_path(&url)?;
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segs.as_slice() {
        [o, n] => Some((o.to_string(), n.to_string())),
        _ => None,
    }
}

fn parse_json(args: &[&str], stdout: &str) -> Result<Value, TeaError> {
    serde_json::from_str(stdout).map_err(|_| {
        command_error(
            args,
            format!(
                "tea did not return valid JSON ({} bytes)",
                stdout.encode_utf16().count()
            ),
        )
    })
}

fn schema_error(args: &[&str], what: String) -> TeaError {
    command_error(
        args,
        format!("tea JSON did not match the expected schema: {what}"),
    )
}

/// `runJson` for a schema checked by `check` (Err names the bad path).
async fn tea_json(
    tea: &str,
    cwd: &str,
    args: &[&str],
    check: fn(&Value) -> Result<(), String>,
) -> Result<Value, TeaError> {
    let stdout = tea_run(tea, cwd, args).await?;
    let v = parse_json(args, &stdout)?;
    check(&v).map_err(|e| schema_error(args, e))?;
    Ok(v)
}

/// Optional-field type check (`.nullable().optional()` when `nullable`).
fn opt_ok(v: &Value, key: &str, ty: fn(&Value) -> bool, nullable: bool) -> bool {
    match v.get(key) {
        None => true,
        Some(Value::Null) => nullable,
        Some(x) => ty(x),
    }
}

fn req(v: &Value, key: &str, ty: fn(&Value) -> bool) -> Result<(), String> {
    if v.get(key).is_some_and(ty) {
        Ok(())
    } else {
        Err(format!("{key} is invalid"))
    }
}

/// `GiteaPullRequestViewSchema` (the fields that matter here).
fn check_view(v: &Value) -> Result<(), String> {
    req(v, "index", Value::is_number)?;
    req(v, "url", Value::is_string)?;
    if !opt_ok(v, "headSha", Value::is_string, false) {
        return Err("headSha is invalid".into());
    }
    Ok(())
}

/// `GiteaCurrentPullRequestApiSchema` over the array.
fn check_api_prs(v: &Value) -> Result<(), String> {
    let items = v.as_array().ok_or("expected array")?;
    for (i, item) in items.iter().enumerate() {
        let ok = item.get("number").is_some_and(Value::is_number)
            && ["html_url", "title", "state"]
                .iter()
                .all(|k| item.get(*k).is_some_and(Value::is_string))
            && item.pointer("/head/ref").is_some_and(Value::is_string)
            && item.pointer("/head/sha").is_some_and(Value::is_string)
            && item.pointer("/base/ref").is_some_and(Value::is_string);
        if !ok {
            return Err(format!("[{i}] is invalid"));
        }
    }
    Ok(())
}

/// `GiteaCombinedCommitStatusSchema`.
fn check_combined(v: &Value) -> Result<(), String> {
    if !v.is_object() {
        return Err("expected object".into());
    }
    match v.get("statuses") {
        None => Ok(()),
        Some(Value::Array(list)) => {
            for (i, st) in list.iter().enumerate() {
                let ok = st.get("id").is_some_and(Value::is_number)
                    && st.get("status").is_some_and(Value::is_string)
                    && opt_ok(st, "target_url", Value::is_string, true)
                    && opt_ok(st, "description", Value::is_string, true)
                    && opt_ok(st, "url", Value::is_string, true)
                    && opt_ok(st, "context", Value::is_string, false);
                if !ok {
                    return Err(format!("statuses[{i}] is invalid"));
                }
            }
            Ok(())
        }
        _ => Err("statuses is invalid".into()),
    }
}

fn check_actions_page(v: &Value) -> Result<(), String> {
    if !v.is_object() {
        return Err("expected object".into());
    }
    if !opt_ok(v, "workflow_runs", Value::is_array, false) {
        return Err("workflow_runs is invalid".into());
    }
    if !opt_ok(v, "total_count", Value::is_number, false) {
        return Err("total_count is invalid".into());
    }
    Ok(())
}

/// `GiteaActionTaskSchema`, per task.
fn valid_task(t: &Value) -> bool {
    t.get("id").is_some_and(Value::is_number)
        && t.get("head_sha").is_some_and(Value::is_string)
        && t.get("status").is_some_and(Value::is_string)
        && opt_ok(t, "run_number", Value::is_number, false)
        && opt_ok(t, "need_approval", Value::is_boolean, false)
        && [
            "name",
            "head_branch",
            "event",
            "display_title",
            "workflow_id",
            "url",
            "created_at",
            "run_started_at",
        ]
        .iter()
        .all(|k| opt_ok(t, k, Value::is_string, true))
}

/// `GiteaActionRunMetadataSchema`.
fn valid_run(r: &Value) -> bool {
    let repo_ok = |side: &Value| {
        side.is_object()
            && match side.get("repo") {
                None | Some(Value::Null) => true,
                Some(repo) => repo.is_object() && opt_ok(repo, "id", Value::is_number, false),
            }
    };
    r.is_object()
        && ["id", "run_number", "index_in_repo"]
            .iter()
            .all(|k| opt_ok(r, k, Value::is_number, false))
        && ["head_sha", "commit_sha", "status"]
            .iter()
            .all(|k| opt_ok(r, k, Value::is_string, false))
        && opt_ok(r, "need_approval", Value::is_boolean, false)
        && match r.get("pull_requests") {
            None | Some(Value::Null) => true,
            Some(Value::Array(prs)) => prs.iter().all(|p| {
                p.is_object()
                    && ["head", "base"]
                        .iter()
                        .all(|k| p.get(*k).map_or(true, repo_ok))
            }),
            _ => false,
        }
}

/// `listPullRequestItems` for one page of open PRs.
async fn list_open_page(tea: &str, cwd: &str, page: usize) -> Result<Vec<PrItem>, TeaError> {
    let (limit, page) = (CURRENT_PR_LOOKUP_PAGE_SIZE.to_string(), page.to_string());
    let args = [
        "pr",
        "list",
        "--fields",
        PR_LIST_FIELDS,
        "--state",
        "open",
        "-o",
        "json",
        "--limit",
        &limit,
        "--page",
        &page,
    ];
    let items = tea_json_array(tea, cwd, &args, &["index", "state", "url", "title"]).await?;
    Ok(items.iter().map(PrItem::from_list).collect())
}

/// `findCurrentPullRequestForHeadRef`.
async fn find_current_pr(
    tea: &str,
    cwd: &str,
    head_ref: &str,
    head_sha: Option<&str>,
) -> Result<Option<PrItem>, TeaError> {
    let identity = repo_identity(cwd).await;
    let expected = identity.as_ref().map(|(o, _)| o.as_str());
    for page in 1..=CURRENT_PR_OPEN_LOOKUP_MAX_PAGES {
        let items = list_open_page(tea, cwd, page).await?;
        if let Some(m) = items.iter().find(|i| matches_head(i, head_ref, expected)) {
            return Ok(Some(m.clone()));
        }
        if items.len() < CURRENT_PR_LOOKUP_PAGE_SIZE {
            break;
        }
    }
    let repo_path = match &identity {
        Some((o, n)) => format!(
            "repos/{}/{}",
            encode_uri_component(o),
            encode_uri_component(n)
        ),
        None => "repos/{owner}/{repo}".into(),
    };
    let path = format!(
        "{repo_path}/pulls?state=all&sort=recentupdate&page=1&limit={CURRENT_PR_LOOKUP_PAGE_SIZE}"
    );
    let args = ["api", path.as_str()];
    let stdout = tea_run(tea, cwd, &args).await?;
    let recent = if stdout.is_empty() {
        vec![]
    } else {
        let v = parse_json(&args, &stdout)?;
        check_api_prs(&v).map_err(|e| schema_error(&args, e))?;
        v.as_array().cloned().unwrap_or_default()
    };
    let sha_matches = |i: &Value| {
        head_sha.is_some() && i.pointer("/head/sha").and_then(Value::as_str) == head_sha
    };
    let candidates: Vec<&Value> = recent
        .iter()
        .filter(|i| matches_head(&PrItem::from_api(i), head_ref, expected) || sha_matches(i))
        .collect();
    let is_open = |i: &Value| map_state(s(i, "state").unwrap_or("")) == "open";
    let found = candidates
        .iter()
        .find(|i| is_open(i))
        .or_else(|| candidates.iter().find(|i| !is_open(i) && sha_matches(i)));
    Ok(found.map(|i| PrItem::from_api(i)))
}

struct ChecksInput<'a> {
    cwd: &'a str,
    owner: &'a str,
    name: &'a str,
    sha: &'a str,
}

fn rethrow_auth(e: TeaError) -> Result<(), TeaError> {
    if e.is_auth_or_missing() {
        Err(e)
    } else {
        Ok(())
    }
}

/// `loadCombinedCommitStatusBestEffort` → the statuses.
async fn combined_statuses(tea: &str, i: &ChecksInput<'_>) -> Result<Vec<Value>, TeaError> {
    let path = format!(
        "repos/{}/{}/commits/{}/status",
        encode_uri_component(i.owner),
        encode_uri_component(i.name),
        encode_uri_component(i.sha)
    );
    match tea_json(tea, i.cwd, &["api", &path], check_combined).await {
        Ok(v) => Ok(v
            .get("statuses")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()),
        Err(e) => rethrow_auth(e).map(|()| vec![]),
    }
}

/// `loadGiteaActionPages`.
async fn action_pages(
    tea: &str,
    i: &ChecksInput<'_>,
    endpoint: &str,
    query: Option<&str>,
) -> Result<Vec<Value>, TeaError> {
    let prefix = query.map(|q| format!("{q}&")).unwrap_or_default();
    let mut items = Vec::new();
    let mut fetched = 0usize;
    for page in 1..=GITEA_ACTION_MAX_PAGES {
        let path = format!(
            "repos/{}/{}/actions/{endpoint}?{prefix}limit={GITEA_ACTION_PAGE_LIMIT}&page={page}",
            encode_uri_component(i.owner),
            encode_uri_component(i.name),
        );
        let v = tea_json(tea, i.cwd, &["api", &path], check_actions_page).await?;
        let runs = v
            .get("workflow_runs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if runs.is_empty() {
            break;
        }
        fetched += runs.len();
        items.extend(runs);
        if let Some(total) = v.get("total_count").and_then(Value::as_f64) {
            if fetched as f64 >= total {
                break;
            }
        }
    }
    Ok(items)
}

fn num(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}

/// `str ?? null` (only a null/absent value falls through `??`).
fn nn<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn truthy<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    nn(v, k).filter(|s| !s.is_empty())
}

/// `new URL(value, "https://gitea.invalid")` → (origin, pathname).
fn url_parts(value: &str) -> (String, String) {
    let (origin, rest) = match value.split_once("://") {
        Some((scheme, rest)) if !scheme.contains('/') => {
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            let authority = rest[..end].rsplit('@').next().unwrap_or("").to_lowercase();
            let scheme = scheme.to_lowercase();
            let authority = match (scheme.as_str(), authority.rsplit_once(':')) {
                ("https", Some((h, "443"))) | ("http", Some((h, "80"))) => h.to_string(),
                _ => authority,
            };
            (format!("{scheme}://{authority}"), &rest[end..])
        }
        _ => (RELATIVE_URL_ORIGIN.to_string(), value),
    };
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    (origin, path)
}

/// `/actions/runs/<id>(/jobs/<id>)?/?$` → (run id, has a job segment).
fn run_id_in_path(path: &str) -> Option<(u64, bool)> {
    let p = path.strip_suffix('/').unwrap_or(path);
    let segs: Vec<&str> = p.split('/').collect();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let n = segs.len();
    if n >= 5 && segs[n - 2] == "jobs" && digits(segs[n - 1]) {
        if segs[n - 5] == "actions" && segs[n - 4] == "runs" && digits(segs[n - 3]) {
            return segs[n - 3].parse().ok().map(|id| (id, true));
        }
    }
    if n >= 3 && segs[n - 3] == "actions" && segs[n - 2] == "runs" && digits(segs[n - 1]) {
        return segs[n - 1].parse().ok().map(|id| (id, false));
    }
    None
}

/// `getGiteaActionRunIdFromUrl`.
fn run_id_from_url(value: Option<&str>) -> Option<u64> {
    let v = value.filter(|v| !v.is_empty())?;
    run_id_in_path(&url_parts(v).1).map(|(id, _)| id)
}

/// `getUrlOrigin` (absolute URLs only).
fn url_origin(value: Option<&str>) -> Option<String> {
    let v = value.filter(|v| v.contains("://"))?;
    Some(url_parts(v).0)
}

fn is_shadow_status(st: &Value, origins: &[String], run_ids: &[u64]) -> bool {
    let Some(url) = truthy(st, "target_url") else {
        return false;
    };
    let (origin, path) = url_parts(url);
    match run_id_in_path(&path) {
        Some((id, true)) => {
            (origin == RELATIVE_URL_ORIGIN || origins.contains(&origin)) && run_ids.contains(&id)
        }
        _ => false,
    }
}

fn status_name(st: &Value) -> String {
    match truthy(st, "context") {
        Some(c) => c.to_string(),
        None => format!("status-{}", st["id"]),
    }
}

fn task_name(t: &Value) -> String {
    truthy(t, "name")
        .or_else(|| truthy(t, "display_title"))
        .or_else(|| truthy(t, "workflow_id"))
        .map(str::to_string)
        .unwrap_or_else(|| format!("actions-{}", t["id"]))
}

fn task_execution_identity(t: &Value) -> String {
    if let Some(n) = t.get("run_number").filter(|v| v.is_number()) {
        return format!("run-number\0{n}");
    }
    if let Some(id) = run_id_from_url(nn(t, "url")) {
        return format!("run-id\0{id}");
    }
    if let Some(u) = truthy(t, "url") {
        return format!("url\0{u}");
    }
    format!("task\0{}", t["id"])
}

fn task_workflow_identity(t: &Value) -> String {
    if let Some(w) = truthy(t, "workflow_id") {
        return format!("workflow\0{w}");
    }
    if let Some(n) = truthy(t, "name").or_else(|| truthy(t, "display_title")) {
        return format!("name\0{n}");
    }
    format!("task\0{}", task_execution_identity(t))
}

fn task_time(t: &Value) -> i64 {
    let ts = nn(t, "created_at").or_else(|| nn(t, "run_started_at"));
    parse_optional_time(ts.filter(|s| !s.is_empty()))
}

fn task_recency_cmp(a: &Value, b: &Value) -> std::cmp::Ordering {
    let rn = |t: &Value| num(t, "run_number").unwrap_or(0.0);
    rn(a)
        .total_cmp(&rn(b))
        .then_with(|| task_time(a).cmp(&task_time(b)))
        .then_with(|| {
            num(a, "id")
                .unwrap_or(0.0)
                .total_cmp(&num(b, "id").unwrap_or(0.0))
        })
}

/// `latestGiteaActionTasksByWorkflow`.
fn latest_tasks(tasks: Vec<Value>) -> Vec<Value> {
    let mut latest: std::collections::HashMap<String, Value> = Default::default();
    for t in &tasks {
        let key = task_workflow_identity(t);
        let replace = latest
            .get(&key)
            .map_or(true, |cur| task_recency_cmp(cur, t).is_lt());
        if replace {
            latest.insert(key, t.clone());
        }
    }
    tasks
        .into_iter()
        .filter(|t| {
            latest
                .get(&task_workflow_identity(t))
                .is_some_and(|l| task_execution_identity(t) == task_execution_identity(l))
        })
        .collect()
}

fn is_blocked(t: &Value) -> bool {
    nn(t, "status").is_some_and(|s| s.eq_ignore_ascii_case("blocked"))
}

/// `enrichActionTaskApprovalsBestEffort`.
async fn enrich_approvals(
    tea: &str,
    i: &ChecksInput<'_>,
    tasks: Vec<Value>,
) -> Result<Vec<Value>, TeaError> {
    if !tasks.iter().any(is_blocked) {
        return Ok(tasks);
    }
    let query = format!("head_sha={}", encode_uri_component(i.sha));
    let runs = match action_pages(tea, i, "runs", Some(&query)).await {
        Ok(r) => r,
        Err(e) => return rethrow_auth(e).map(|()| tasks),
    };
    let mut numbers: Vec<f64> = vec![];
    for r in runs.iter().filter(|r| valid_run(r)) {
        if r.get("need_approval") != Some(&Value::Bool(true)) {
            continue;
        }
        let sha = nn(r, "head_sha").or_else(|| nn(r, "commit_sha"));
        let number = num(r, "run_number").or_else(|| num(r, "index_in_repo"));
        if let (Some(sha), Some(n)) = (sha, number) {
            if sha == i.sha {
                numbers.push(n);
            }
        }
    }
    Ok(tasks
        .into_iter()
        .map(|mut t| {
            if is_blocked(&t) && num(&t, "run_number").is_some_and(|n| numbers.contains(&n)) {
                t["need_approval"] = json!(true);
            }
            t
        })
        .collect())
}

/// `loadActionTasksBestEffort`.
async fn action_tasks(tea: &str, i: &ChecksInput<'_>) -> Result<Vec<Value>, TeaError> {
    let raw = match action_pages(tea, i, "tasks", None).await {
        Ok(r) => r,
        Err(e) => return rethrow_auth(e).map(|()| vec![]),
    };
    let matching: Vec<Value> = raw
        .into_iter()
        .filter(|t| valid_task(t) && nn(t, "head_sha") == Some(i.sha))
        .collect();
    enrich_approvals(tea, i, latest_tasks(matching)).await
}

fn task_run_ids(tasks: &[Value]) -> Vec<u64> {
    tasks
        .iter()
        .filter_map(|t| run_id_from_url(nn(t, "url")))
        .collect()
}

fn run_awaiting_approval(r: &Value) -> bool {
    if r.get("need_approval") == Some(&Value::Bool(true)) {
        return true;
    }
    let status = nn(r, "status").unwrap_or("").to_lowercase();
    if status != "waiting" && status != "blocked" {
        return false;
    }
    let pr = r.pointer("/pull_requests/0");
    let id = |side: &str| {
        pr.and_then(|p| p.pointer(&format!("/{side}/repo/id")))
            .and_then(Value::as_f64)
    };
    matches!((id("head"), id("base")), (Some(h), Some(b)) if h != b)
}

/// `loadActionRequiredRunIdsBestEffort`.
async fn action_required_run_ids(
    tea: &str,
    i: &ChecksInput<'_>,
    statuses: &[Value],
    tasks: &[Value],
) -> Result<Vec<u64>, TeaError> {
    let covered = task_run_ids(tasks);
    let uncovered = statuses.iter().any(|st| {
        run_id_from_url(nn(st, "target_url")).is_some_and(|id| !covered.contains(&id))
            && map_commit_state(nn(st, "status").unwrap_or("")) == "pending"
    });
    if !uncovered {
        return Ok(vec![]);
    }
    let query = format!("head_sha={}", encode_uri_component(i.sha));
    let runs = match action_pages(tea, i, "runs", Some(&query)).await {
        Ok(r) => r,
        Err(e) => return rethrow_auth(e).map(|()| vec![]),
    };
    Ok(runs
        .iter()
        .filter(|r| valid_run(r))
        .filter(|r| nn(r, "head_sha").or_else(|| nn(r, "commit_sha")) == Some(i.sha))
        .filter(|r| run_awaiting_approval(r))
        .filter_map(|r| r.get("id").and_then(Value::as_u64))
        .collect())
}

/// `combineGiteaChecks`.
fn combine_checks(statuses: &[Value], tasks: &[Value], required: &[u64]) -> Vec<Value> {
    let origins: Vec<String> = tasks
        .iter()
        .filter_map(|t| url_origin(nn(t, "url")))
        .collect();
    let run_ids = task_run_ids(tasks);
    let mut checks: Vec<Value> = statuses
        .iter()
        .filter(|st| !is_shadow_status(st, &origins, &run_ids))
        .map(|st| {
            let raw = nn(st, "status").unwrap_or("").to_lowercase();
            let mut c = Map::new();
            c.insert("name".into(), json!(status_name(st)));
            if run_id_from_url(nn(st, "target_url")).is_some_and(|id| required.contains(&id)) {
                c.insert("status".into(), json!("pending"));
                c.insert("traits".into(), json!(["action_required"]));
            } else {
                c.insert("status".into(), json!(map_commit_state(&raw)));
                if raw == "warning" {
                    c.insert("traits".into(), json!(["warning"]));
                }
            }
            c.insert("url".into(), json!(nn(st, "target_url")));
            c.insert("checkRunId".into(), st["id"].clone());
            Value::Object(c)
        })
        .collect();
    let mut seen: Vec<&Value> = vec![];
    for t in tasks {
        if seen.contains(&&t["id"]) {
            continue;
        }
        let raw = nn(t, "status").unwrap_or("").to_lowercase();
        let mut c = Map::new();
        c.insert("name".into(), json!(task_name(t)));
        c.insert("status".into(), json!(map_task_status(&raw)));
        if raw == "blocked" && t.get("need_approval") == Some(&Value::Bool(true)) {
            c.insert("traits".into(), json!(["action_required"]));
        }
        c.insert("url".into(), json!(nn(t, "url")));
        c.insert("workflowRunId".into(), t["id"].clone());
        checks.push(Value::Object(c));
        seen.push(&t["id"]);
    }
    checks
}

/// `pr view` → head SHA (None when tea omits it).
async fn view_head_sha(tea: &str, cwd: &str, number: i64) -> Result<Option<String>, TeaError> {
    let n = number.to_string();
    let v = tea_json(tea, cwd, &["pr", &n, "-o", "json"], check_view).await?;
    Ok(truthy(&v, "headSha").map(str::to_string))
}

/// `loadCurrentPullRequestChecks`: any failure keeps the list-level status.
async fn with_checks(tea: &str, cwd: &str, mut status: Map<String, Value>) -> Map<String, Value> {
    let (Some(number), Some(owner), Some(name)) = (
        status.get("number").and_then(Value::as_i64),
        status
            .get("repoOwner")
            .and_then(Value::as_str)
            .map(str::to_string),
        status
            .get("repoName")
            .and_then(Value::as_str)
            .map(str::to_string),
    ) else {
        return status;
    };
    let Ok(Some(sha)) = view_head_sha(tea, cwd, number).await else {
        return status;
    };
    let input = ChecksInput {
        cwd,
        owner: &owner,
        name: &name,
        sha: &sha,
    };
    let (statuses, tasks) = tokio::join!(combined_statuses(tea, &input), action_tasks(tea, &input));
    let (Ok(statuses), Ok(tasks)) = (statuses, tasks) else {
        return status;
    };
    let Ok(required) = action_required_run_ids(tea, &input, &statuses, &tasks).await else {
        return status;
    };
    let checks = combine_checks(&statuses, &tasks, &required);
    if !checks.is_empty() {
        status.insert(
            "checksStatus".into(),
            json!(super::pr::checks_status(&checks)),
        );
        status.insert("checks".into(), Value::Array(checks));
    }
    status
}

/// What Node's snapshot holds as `forge`: (authState, pullRequest, error).
struct ForgeState {
    auth_state: &'static str,
    pull_request: Option<Map<String, Value>>,
    error: Option<String>,
}

/// Port of `loadForgeSnapshot` for a Gitea-family remote, uncached.
async fn forge_state(tea: &str, cwd: &str, ctx: &Ctx) -> ForgeState {
    let state = |auth_state, pull_request, error| ForgeState {
        auth_state,
        pull_request,
        error,
    };
    let f = super::pr::facts(cwd, ctx).await;
    let Some(target) = f.target else {
        let auth = if f.branch.is_none() && f.frogg_owned {
            "authenticated"
        } else {
            "no_remote"
        };
        return state(auth, None, None);
    };
    match find_current_pr(tea, cwd, &target.head_ref, target.head_sha.as_deref()).await {
        Ok(None) => state("authenticated", None, None),
        Ok(Some(item)) => {
            let status = with_checks(tea, cwd, to_status(&item)).await;
            state("authenticated", Some(status), None)
        }
        Err(TeaError::Missing) => state("cli_missing", None, None),
        Err(TeaError::Auth { .. }) => state("unauthenticated", None, None),
        Err(e) => state("authenticated", None, Some(e.to_string())),
    }
}

/// `normalizeCheckoutPrStatusPayload`.
fn wire_status(s: &Map<String, Value>, forge: &str) -> Value {
    let mut p = Map::new();
    p.insert("forge".into(), json!(forge));
    for key in [
        "number",
        "url",
        "title",
        "state",
        "repoOwner",
        "repoName",
        "baseRefName",
        "headRefName",
        "isMerged",
    ] {
        if let Some(v) = s.get(key) {
            p.insert(key.into(), v.clone());
        }
    }
    p.insert("isDraft".into(), json!(false));
    for key in ["mergeable", "checks", "checksStatus", "reviewDecision"] {
        if let Some(v) = s.get(key) {
            p.insert(key.into(), v.clone());
        }
    }
    if let Some(pp) = s.get("projectPath") {
        p.insert("projectPath".into(), pp.clone());
    }
    if let Some(fs) = s.get("forgeSpecific") {
        p.insert("forgeSpecific".into(), fs.clone());
    }
    Value::Object(p)
}

async fn pr_status(
    tea: &str,
    cwd: &str,
    reply_cwd: &str,
    request_id: &str,
    ctx: &Ctx,
    forge: &str,
) -> Outcome {
    let st = forge_state(tea, cwd, ctx).await;
    Outcome::reply(
        "checkout_pr_status_response",
        json!({
            "cwd": reply_cwd,
            "status": st.pull_request.as_ref().map(|s| wire_status(s, forge)),
            "githubFeaturesEnabled": st.auth_state == "authenticated",
            "authState": st.auth_state,
            "forge": forge,
            "error": st.error.map(|m| json!({ "code": "UNKNOWN", "message": m })),
            "requestId": request_id,
        }),
    )
}

// ---------------------------------------------------------------------------
// Merge / auto-merge

/// `resolveCurrentPullRequest`.
async fn current_pr(
    tea: &str,
    cwd: &str,
    ctx: &Ctx,
    op: &str,
) -> anyhow::Result<(Map<String, Value>, String)> {
    match forge_state(tea, cwd, ctx).await.pull_request {
        Some(pr) if pr.get("number").is_some_and(Value::is_number) => {
            let n = pr["number"].to_string();
            Ok((pr, n))
        }
        _ => anyhow::bail!("Unable to determine current change request number for {op}"),
    }
}

/// `mergePullRequest` with `assertGiteaDirectMergeReady`.
async fn merge(tea: &str, cwd: &str, ctx: &Ctx, method: &str) -> anyhow::Result<()> {
    let (pr, number) = current_pr(tea, cwd, ctx, "merge").await?;
    let Some(f) = pr.get("forgeSpecific").filter(|f| f["forge"] == "gitea") else {
        anyhow::bail!("Gitea merge facts are unavailable for this pull request");
    };
    if f["hasMerged"] == true {
        anyhow::bail!("This pull request is already merged");
    }
    if f["mergeable"] != true {
        anyhow::bail!("Gitea does not report this pull request as ready for direct merge");
    }
    tea_run(tea, cwd, &["pr", "merge", &number, "--style", method]).await?;
    Ok(())
}

/// `handleCheckoutForgeSetAutoMergeRequest`: always an error, since the Gitea
/// adapter's enable/disable only throw `notSupported`.
async fn auto_merge_error(
    tea: &str,
    cwd: &str,
    ctx: &Ctx,
    enabled: bool,
    method: Option<&str>,
) -> anyhow::Error {
    if let Err(e) = current_pr(tea, cwd, ctx, "auto-merge").await {
        return e;
    }
    anyhow::anyhow!(match (enabled, method) {
        (true, None) => "mergeMethod is required when enabling auto-merge",
        (true, Some(_)) => "enablePullRequestAutoMerge is not supported on Gitea yet",
        (false, Some(_)) => "mergeMethod is not allowed when disabling auto-merge",
        (false, None) => "disablePullRequestAutoMerge is not supported on Gitea yet",
    })
}

// ---------------------------------------------------------------------------
// Check details (`getCheckDetails`), uncached.

/// `resolveCurrentPullRequestHeadSha` / `resolvePullRequestHeadShaByNumber`.
async fn resolve_head_sha(tea: &str, cwd: &str, number: Option<i64>) -> anyhow::Result<String> {
    let number = match number {
        Some(n) => n,
        None => {
            let Some(head_ref) = git::current_branch(cwd).await else {
                anyhow::bail!("Gitea check details require a current branch");
            };
            let found = find_current_pr(tea, cwd, &head_ref, None).await?;
            match found.and_then(|m| parse_int_opt(Some(&m.index))) {
                Some(n) => n,
                None => anyhow::bail!("Gitea pull request for branch {head_ref} was not found"),
            }
        }
    };
    match view_head_sha(tea, cwd, number).await? {
        Some(sha) => Ok(sha),
        None => anyhow::bail!("Gitea pull request #{number} did not include a head SHA"),
    }
}

fn status_details(st: &Value) -> Value {
    let raw = nn(st, "status").unwrap_or("");
    let output = match nn(st, "description") {
        Some(d) => json!({ "title": truthy(st, "context"), "summary": d, "text": null }),
        None => Value::Null,
    };
    json!({
        "checkRunId": st["id"],
        "name": status_name(st),
        "status": raw,
        "conclusion": map_commit_state(raw),
        "url": nn(st, "target_url"),
        "detailsUrl": nn(st, "url"),
        "output": output,
        "annotations": [],
        "failedJobs": [],
        "truncated": false,
    })
}

fn task_details(t: &Value) -> Value {
    let raw = nn(t, "status").unwrap_or("");
    json!({
        "checkRunId": t["id"],
        "workflowRunId": t["id"],
        "name": task_name(t),
        "status": raw,
        "conclusion": map_task_status(raw),
        "url": nn(t, "url"),
        "detailsUrl": nn(t, "url"),
        "output": {
            "title": nn(t, "display_title").or_else(|| nn(t, "name")).or_else(|| nn(t, "workflow_id")),
            "summary": nn(t, "workflow_id"),
            "text": null,
        },
        "annotations": [],
        "failedJobs": [],
        "truncated": false,
    })
}

async fn check_details(tea: &str, cwd: &str, message: &Value) -> anyhow::Result<Value> {
    let id = |k: &str| message.get(k).and_then(Value::as_u64);
    let (check_run_id, workflow_run_id) = (id("checkRunId"), id("workflowRunId"));
    if check_run_id.is_none() && workflow_run_id.is_none() {
        anyhow::bail!("Check details request must address a check by checkRunId or workflowRunId");
    }
    let seg = |k: &str| {
        message
            .get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let (Some(owner), Some(name)) = (seg("repoOwner"), seg("repoName")) else {
        anyhow::bail!("Gitea getCheckDetails requires repoOwner and repoName");
    };
    let number = message.get("changeRequestNumber").and_then(Value::as_i64);
    let sha = resolve_head_sha(tea, cwd, number).await?;
    let input = ChecksInput {
        cwd,
        owner,
        name,
        sha: &sha,
    };
    let statuses = combined_statuses(tea, &input).await?;
    if let Some(cr) = check_run_id {
        if let Some(st) = statuses.iter().find(|s| s["id"].as_u64() == Some(cr)) {
            return Ok(status_details(st));
        }
    }
    let tasks = action_tasks(tea, &input).await?;
    let wanted = workflow_run_id.or(check_run_id).unwrap_or_default();
    match tasks.iter().find(|t| t["id"].as_u64() == Some(wanted)) {
        Some(t) => Ok(task_details(t)),
        None => anyhow::bail!("Gitea check {wanted} was not found"),
    }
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
        assert!(supports(&json!({"type": "checkout_pr_status_request"})));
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

    async fn run(tea: &str, m: &Value) -> Value {
        payload(&handle_with(tea, m, &ctx(), &resolved()).await.unwrap()).clone()
    }

    const PR7_LIST: &str = r#"[{"index":"7","state":"open","url":"https://codeberg.org/acme/widgets/pulls/7","title":"Feat","mergeable":"true","base":"main","head":"feature","ci":"success"}]"#;
    const PR7_VIEW: &str =
        r#"{"index":7,"url":"https://codeberg.org/acme/widgets/pulls/7","headSha":"abc"}"#;
    const STATUSES: &str = r#"{"state":"pending","statuses":[
        {"id":11,"status":"warning","context":"lint","target_url":"https://ci.example/1","description":"2 warnings","url":"https://codeberg.org/api/s/11"},
        {"id":12,"status":"pending","context":"ci / build (push)","target_url":"https://codeberg.org/acme/widgets/actions/runs/99/jobs/0"}]}"#;
    const TASKS: &str = r#"{"total_count":3,"workflow_runs":[
        {"id":501,"head_sha":"abc","status":"failure","run_number":1,"workflow_id":"ci.yml","name":"build","url":"https://codeberg.org/acme/widgets/actions/runs/98"},
        {"id":502,"head_sha":"abc","status":"running","run_number":2,"workflow_id":"ci.yml","name":"build","url":"https://codeberg.org/acme/widgets/actions/runs/99"},
        {"id":503,"head_sha":"other","status":"success","run_number":3,"workflow_id":"ci.yml","name":"build"}]}"#;

    fn codeberg_repo() -> PathBuf {
        let repo = temp_repo();
        sh(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://codeberg.org/acme/widgets.git",
            ],
        );
        sh(&repo, &["checkout", "-qb", "feature"]);
        repo
    }

    fn found_rules() -> Vec<(&'static str, i32, &'static str, &'static str)> {
        vec![
            ("pr list", 0, PR7_LIST, ""),
            ("pr 7 -o json", 0, PR7_VIEW, ""),
            ("commits/abc/status", 0, STATUSES, ""),
            ("actions/tasks?limit=50&page=1", 0, TASKS, ""),
        ]
    }

    #[tokio::test]
    async fn pr_status_found_merges_statuses_and_latest_tasks() {
        let repo = codeberg_repo();
        let fake = FakeTea::new(&found_rules());
        let m = msg("checkout_pr_status_request", &repo, json!({}));
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["githubFeaturesEnabled"], true);
        assert_eq!(p["forge"], "codeberg");
        assert_eq!(p["error"], Value::Null);
        let s = &p["status"];
        assert_eq!(
            s.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "forge",
                "number",
                "url",
                "title",
                "state",
                "repoOwner",
                "repoName",
                "baseRefName",
                "headRefName",
                "isMerged",
                "isDraft",
                "mergeable",
                "checks",
                "checksStatus",
                "reviewDecision",
                "projectPath",
                "forgeSpecific"
            ]
        );
        assert_eq!(s["number"], 7);
        assert_eq!(s["mergeable"], "MERGEABLE");
        assert_eq!(s["projectPath"], "acme/widgets");
        assert_eq!(
            s["forgeSpecific"],
            json!({ "forge": "gitea", "mergeable": true, "hasMerged": false, "ciStatus": "success" })
        );
        // The shadow status of run 99 is dropped; only the latest task of ci.yml stays.
        assert_eq!(
            s["checks"],
            json!([
                { "name": "lint", "status": "failure", "traits": ["warning"], "url": "https://ci.example/1", "checkRunId": 11 },
                { "name": "build", "status": "pending", "url": "https://codeberg.org/acme/widgets/actions/runs/99", "workflowRunId": 502 }
            ])
        );
        assert_eq!(s["checksStatus"], "failure");
        assert!(out.refresh.is_empty());
    }

    #[tokio::test]
    async fn pr_status_none_recent_fallback_auth_missing_and_error() {
        let repo = codeberg_repo();
        let head =
            crate::workspaces::git::read_trimmed(repo.to_str().unwrap(), &["rev-parse", "HEAD"])
                .await
                .unwrap();
        let m = msg("checkout_pr_status_request", &repo, json!({}));
        // No open match and no recent match: no PR.
        let fake = FakeTea::new(&[("pr list", 0, "[]", ""), ("pulls?state=all", 0, "[]", "")]);
        let p = run(fake.tea(), &m).await;
        assert_eq!(p["status"], Value::Null);
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(
            fake.calls()[1],
            "api repos/acme/widgets/pulls?state=all&sort=recentupdate&page=1&limit=50"
        );
        // A merged cross-fork PR matches on the head SHA.
        let recent = format!(
            r#"[{{"number":3,"html_url":"https://codeberg.org/acme/widgets/pulls/3","title":"Old","state":"closed","merged":true,"mergeable":null,
                "head":{{"ref":"feature","sha":"{head}","repo":{{"owner":{{"login":"bob"}}}}}},"base":{{"ref":"main","repo":{{"owner":{{"login":"acme"}}}}}}}}]"#
        );
        let fake = FakeTea::new(&[
            ("pr list", 0, "[]", ""),
            ("pulls?state=all", 0, &recent, ""),
            ("pr 3 -o json", 0, r#"{"index":3,"url":"u"}"#, ""),
        ]);
        let p = run(fake.tea(), &m).await;
        assert_eq!(p["status"]["number"], 3);
        assert_eq!(p["status"]["state"], "merged");
        assert_eq!(p["status"]["isMerged"], true);
        assert_eq!(p["status"]["mergeable"], "UNKNOWN");
        assert_eq!(p["status"]["checksStatus"], "none");
        // Auth / missing CLI / command failure.
        let fake = FakeTea::new(&[("pr list", 1, "", "401 Unauthorized")]);
        let p = run(fake.tea(), &m).await;
        assert_eq!(p["authState"], "unauthenticated");
        assert_eq!(p["githubFeaturesEnabled"], false);
        let p = run("/nonexistent/tea", &m).await;
        assert_eq!(p["authState"], "cli_missing");
        let fake = FakeTea::new(&[("pr list", 1, "", "boom")]);
        let p = run(fake.tea(), &m).await;
        assert_eq!(p["authState"], "authenticated");
        assert_eq!(p["status"], Value::Null);
        assert_eq!(
            p["error"],
            json!({ "code": "UNKNOWN", "message": format!("Gitea CLI command failed: tea pr list --fields {PR_LIST_FIELDS} --state open -o json --limit 50 --page 1") })
        );
    }

    #[tokio::test]
    async fn pr_merge_guards_and_args() {
        let repo = codeberg_repo();
        let m = msg(
            "checkout_pr_merge_request",
            &repo,
            json!({ "mergeMethod": "squash" }),
        );
        let conflicting = PR7_LIST.replace(r#""mergeable":"true""#, r#""mergeable":"false""#);
        let fake = FakeTea::new(&[
            ("pr list", 0, &conflicting, ""),
            ("pr 7 -o json", 1, "", "x"),
        ]);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["success"], false);
        assert_eq!(
            p["error"]["message"],
            "Gitea does not report this pull request as ready for direct merge"
        );
        assert!(out.refresh.is_empty());
        let fake = FakeTea::new(&[("pr list", 0, "[]", ""), ("pulls?state=all", 0, "[]", "")]);
        let p = run(fake.tea(), &m).await;
        assert_eq!(
            p["error"]["message"],
            "Unable to determine current change request number for merge"
        );
        let mut rules = found_rules();
        rules.insert(0, ("pr merge", 0, "", ""));
        let fake = FakeTea::new(&rules);
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        let p = payload(&out);
        assert_eq!(p["success"], true);
        assert_eq!(p["error"], Value::Null);
        assert_eq!(out.refresh, vec![repo.to_str().unwrap().to_string()]);
        assert_eq!(fake.calls().last().unwrap(), "pr merge 7 --style squash");
    }

    #[tokio::test]
    async fn auto_merge_is_refused() {
        let repo = codeberg_repo();
        let fake = FakeTea::new(&found_rules());
        let cases = [
            (
                json!({ "enabled": true, "mergeMethod": "merge" }),
                "enablePullRequestAutoMerge is not supported on Gitea yet",
            ),
            (
                json!({ "enabled": true }),
                "mergeMethod is required when enabling auto-merge",
            ),
            (
                json!({ "enabled": false }),
                "disablePullRequestAutoMerge is not supported on Gitea yet",
            ),
            (
                json!({ "enabled": false, "mergeMethod": "merge" }),
                "mergeMethod is not allowed when disabling auto-merge",
            ),
        ];
        for (extra, err) in cases {
            let m = msg(
                "checkout.forge.set_auto_merge.request",
                &repo,
                extra.clone(),
            );
            let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
                .await
                .unwrap();
            assert_eq!(
                out.reply["message"]["type"],
                "checkout.forge.set_auto_merge.response"
            );
            let p = payload(&out);
            assert_eq!(p["success"], false);
            assert_eq!(p["enabled"], extra["enabled"]);
            assert_eq!(p["error"]["message"], err);
            assert!(out.refresh.is_empty());
        }
        let fake = FakeTea::new(&[("pr list", 0, "[]", ""), ("pulls?state=all", 0, "[]", "")]);
        let m = msg(
            "checkout.github.set_auto_merge.request",
            &repo,
            json!({ "enabled": true, "mergeMethod": "merge" }),
        );
        let p = run(fake.tea(), &m).await;
        assert_eq!(
            p["error"]["message"],
            "Unable to determine current change request number for auto-merge"
        );
        assert!(!fake.calls().iter().any(|c| c.starts_with("pr merge")));
    }

    #[tokio::test]
    async fn check_details_statuses_tasks_and_errors() {
        let repo = codeberg_repo();
        let fake = FakeTea::new(&found_rules());
        let details = |extra: Value| {
            let m = msg("checkout.forge.get_check_details.request", &repo, extra);
            let tea = fake.tea().to_string();
            async move { run(&tea, &m).await }
        };
        let base = json!({ "repoOwner": "acme", "repoName": "widgets" });
        let with = |extra: Value| {
            let mut v = base.clone();
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        let p = details(with(json!({ "checkRunId": 11, "changeRequestNumber": 7 }))).await;
        assert_eq!(p["success"], true);
        assert_eq!(
            p["details"],
            json!({ "checkRunId": 11, "name": "lint", "status": "warning", "conclusion": "failure",
                "url": "https://ci.example/1", "detailsUrl": "https://codeberg.org/api/s/11",
                "output": { "title": "lint", "summary": "2 warnings", "text": null },
                "annotations": [], "failedJobs": [], "truncated": false })
        );
        // No number: the current branch's PR resolves the SHA.
        let p = details(with(json!({ "workflowRunId": 502 }))).await;
        assert_eq!(p["details"]["workflowRunId"], 502);
        assert_eq!(p["details"]["conclusion"], "pending");
        assert_eq!(
            p["details"]["output"],
            json!({ "title": "build", "summary": "ci.yml", "text": null })
        );
        let p = details(with(json!({ "checkRunId": 5, "changeRequestNumber": 7 }))).await;
        assert_eq!(p["success"], false);
        assert_eq!(p["details"], Value::Null);
        assert_eq!(p["error"]["message"], "Gitea check 5 was not found");
        let p = details(json!({ "checkRunId": 5 })).await;
        assert_eq!(
            p["error"]["message"],
            "Gitea getCheckDetails requires repoOwner and repoName"
        );
        let p = details(base.clone()).await;
        assert_eq!(
            p["error"]["message"],
            "Check details request must address a check by checkRunId or workflowRunId"
        );
        let fake = FakeTea::new(&[("pr 8 -o json", 0, r#"{"index":8,"url":"u"}"#, "")]);
        let m = msg(
            "checkout.github.get_check_details.request",
            &repo,
            with(json!({ "checkRunId": 1, "changeRequestNumber": 8 })),
        );
        let out = handle_with(fake.tea(), &m, &ctx(), &resolved())
            .await
            .unwrap();
        assert_eq!(
            out.reply["message"]["type"],
            "checkout.github.get_check_details.response"
        );
        assert_eq!(
            payload(&out)["error"]["message"],
            "Gitea pull request #8 did not include a head SHA"
        );
        // An auth failure surfaces instead of "not found".
        let fake = FakeTea::new(&[
            ("pr 7 -o json", 0, PR7_VIEW, ""),
            ("commits/abc/status", 1, "", "401 Unauthorized"),
        ]);
        let m = msg(
            "checkout.forge.get_check_details.request",
            &repo,
            with(json!({ "checkRunId": 1, "changeRequestNumber": 7 })),
        );
        let p = run(fake.tea(), &m).await;
        assert_eq!(p["error"]["message"], "Gitea CLI authentication failed");
    }

    #[test]
    fn action_helpers_match_ts() {
        assert_eq!(
            run_id_from_url(Some("https://h/o/r/actions/runs/12/jobs/3/")),
            Some(12)
        );
        assert_eq!(run_id_from_url(Some("/o/r/actions/runs/12")), Some(12));
        assert_eq!(run_id_from_url(Some("https://h/o/r/actions/runs/x")), None);
        assert_eq!(url_parts("HTTPS://Host:443/a?b").0, "https://host");
        assert_eq!(url_parts("/a/b").0, RELATIVE_URL_ORIGIN);
        let run = json!({ "id": 4, "status": "waiting", "pull_requests": [{ "head": { "repo": { "id": 1 } }, "base": { "repo": { "id": 2 } } }] });
        assert!(valid_run(&run) && run_awaiting_approval(&run));
        assert!(!run_awaiting_approval(&json!({ "status": "waiting" })));
        assert_eq!(parse_int_opt(Some("x")), None);
        assert_eq!(parse_int_opt(Some(" 12a")), Some(12));
        assert_eq!(map_ci_status(Some("Warning")), "failure");
    }
}

/// `getPullRequestCheckoutTarget` with `resolveForkCheckoutFacts`
/// (`PullRequestCheckoutTarget`'s JSON shape).
pub async fn checkout_target(cwd: &str, number: u64) -> Result<Value, String> {
    let tea = tea_bin();
    let n = number.to_string();
    let view = tea_json(&tea, cwd, &["pr", &n, "-o", "json"], check_view)
        .await
        .map_err(|e| e.to_string())?;
    let index = view["index"].clone();
    let url = s(&view, "url").unwrap_or("").to_string();
    let head = strip_head_owner(s(&view, "head")).to_string();
    let mut refs =
        vec![json!({ "remoteName": "origin", "remoteRef": format!("refs/pull/{index}/head") })];
    if !head.is_empty() {
        refs.push(json!({ "remoteName": "origin", "remoteRef": format!("refs/heads/{head}") }));
    }
    let mut target = json!({
        "number": index, "baseRefName": s(&view, "base").unwrap_or(""), "headRefName": head,
        "checkoutRefs": refs, "headOwnerLogin": null, "headRepositorySshUrl": null,
        "headRepositoryUrl": null, "isCrossRepository": false,
    });
    if let Some(path) = project_path(&url) {
        let (owner, name) = path.split_once('/').unwrap_or((&path, ""));
        let api = format!(
            "repos/{}/{}/pulls/{index}",
            super::jenkins::encode_uri_component(owner),
            super::jenkins::encode_uri_component(name)
        );
        let pr = tea_json(&tea, cwd, &["api", &api], |_| Ok(()))
            .await
            .map_err(|e| e.to_string())?;
        let (head_repo, base_repo) = (&pr["head"]["repo"], &pr["base"]["repo"]);
        let (hid, bid) = (&head_repo["id"], &base_repo["id"]);
        if !hid.is_null() && !bid.is_null() && hid != bid {
            target["isCrossRepository"] = json!(true);
            target["headOwnerLogin"] = head_repo["owner"]["login"].clone();
            target["headRepositorySshUrl"] = head_repo["ssh_url"].clone();
            target["headRepositoryUrl"] = head_repo["html_url"].clone();
        }
    }
    Ok(target)
}
