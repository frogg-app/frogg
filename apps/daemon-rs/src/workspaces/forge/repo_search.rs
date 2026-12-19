//! `workspace.github.search_repositories` (session.ts
//! `handleWorkspaceGithubSearchRepositoriesRequest` over github-service.ts
//! `searchRepositories`): the caller's repositories, or a `gh search repos` query, run from
//! the home directory.

use serde_json::{json, Value};

use super::{gh_run, GhError};
use crate::workspaces::Outcome;

const KIND: &str = "workspace.github.search_repositories.request";
const RESPONSE: &str = "workspace.github.search_repositories.response";

pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some(KIND)
        && message.get("requestId").is_some_and(Value::is_string)
        && message.get("query").is_some_and(Value::is_string)
        && message
            .get("limit")
            .is_none_or(|v| v.as_u64().is_some_and(|n| (1..=50).contains(&n)))
}

pub async fn handle(message: &Value, gh: &str) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?;
    let query = message.get("query")?.as_str()?.trim();
    let limit = message.get("limit").and_then(Value::as_u64).unwrap_or(20);
    let cwd = dirs_home();
    let payload = match search(gh, &cwd, query, limit).await {
        Ok(repositories) => json!({
            "requestId": request_id, "repositories": repositories,
            "status": "success", "available": true, "error": null,
        }),
        Err(error) => {
            tracing::warn!(%error, "GitHub repository search failed");
            failure(request_id, &error)
        }
    };
    Some(Outcome::reply(RESPONSE, payload))
}

fn dirs_home() -> String {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| "/".into())
}

fn failure(request_id: &str, error: &GhError) -> Value {
    match error {
        GhError::Missing => json!({
            "status": "unavailable", "requestId": request_id, "repositories": [],
            "reason": "gh_missing", "available": false,
            "error": "GitHub CLI (gh) is not installed or not in PATH",
        }),
        GhError::Auth { .. } => json!({
            "status": "unauthenticated", "requestId": request_id, "repositories": [],
            "available": false,
            "error": "GitHub CLI is not authenticated. Run gh auth login on the host.",
        }),
        GhError::Command { stderr, .. } => {
            let trimmed = stderr.trim();
            json!({
                "status": "error", "requestId": request_id, "repositories": [],
                "available": true,
                "error": if trimmed.is_empty() { error.to_string() } else { trimmed.to_string() },
            })
        }
    }
}

/// `resolveConfiguredCloneProtocol`: gh's `git_protocol` for github.com, https by default.
async fn clone_protocol_is_ssh(gh: &str, cwd: &str) -> Result<bool, GhError> {
    match gh_run(
        gh,
        cwd,
        &["config", "get", "git_protocol", "--host", "github.com"],
        &[],
    )
    .await
    {
        Ok(out) => Ok(out.trim().eq_ignore_ascii_case("ssh")),
        Err(GhError::Command { .. }) => Ok(false),
        Err(e) => Err(e),
    }
}

async fn search(gh: &str, cwd: &str, query: &str, limit: u64) -> Result<Vec<Value>, GhError> {
    let limit_s = limit.to_string();
    let args: Vec<&str> = if query.is_empty() {
        vec![
            "repo",
            "list",
            "--json",
            "id,name,nameWithOwner,description,isPrivate,updatedAt,sshUrl,url",
            "--limit",
            &limit_s,
        ]
    } else {
        vec![
            "search",
            "repos",
            query,
            "--json",
            "id,name,fullName,description,isPrivate,updatedAt,url",
            "--sort",
            "updated",
            "--order",
            "desc",
            "--limit",
            &limit_s,
        ]
    };
    let (stdout, ssh) = tokio::join!(gh_run(gh, cwd, &args, &[]), clone_protocol_is_ssh(gh, cwd));
    let (stdout, ssh) = (stdout?, ssh?);
    parse(&stdout, query.is_empty(), ssh).map_err(|what| GhError::Command {
        args: args.iter().map(|s| s.to_string()).collect(),
        stderr: what,
    })
}

/// `parseRepositoryList` / `parseRepositorySearch` + `normalizeRepositorySummary`.
fn parse(stdout: &str, listing: bool, ssh: bool) -> Result<Vec<Value>, String> {
    let text = if stdout.trim().is_empty() {
        "[]"
    } else {
        stdout
    };
    let items: Vec<Value> =
        serde_json::from_str(text).map_err(|e| format!("gh did not return valid JSON: {e}"))?;
    items
        .iter()
        .map(|r| {
            let s = |k: &str| r.get(k).and_then(Value::as_str);
            let bad = || "gh JSON did not match the expected schema".to_string();
            let id = match r.get("id") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(Value::Number(n)) => n.to_string(),
                _ => return Err(bad()),
            };
            let name = s("name").ok_or_else(bad)?;
            let owner_name = s(if listing { "nameWithOwner" } else { "fullName" })
                .ok_or_else(bad)?
                .trim();
            let private = r
                .get("isPrivate")
                .and_then(Value::as_bool)
                .ok_or_else(bad)?;
            let updated = s("updatedAt").ok_or_else(bad)?;
            let url = s("url").ok_or_else(bad)?;
            let clone = match (listing, ssh) {
                (true, true) => s("sshUrl").ok_or_else(bad)?.to_string(),
                (false, true) => format!("git@github.com:{owner_name}.git"),
                (_, false) => url.to_string(),
            };
            if !owner_name.contains('/') {
                return Err(format!(
                    "GitHub repository is missing owner identity: {owner_name}"
                ));
            }
            Ok(json!({
                "id": id, "name": name.trim(), "nameWithOwner": owner_name,
                "description": r.get("description").cloned().filter(|d| !d.is_null()),
                "visibility": if private { "private" } else { "public" },
                "updatedAt": updated, "cloneUrl": clone.trim(),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list_and_search() {
        let list = r#"[{"id":"R_1","name":"a","nameWithOwner":"o/a","description":null,
            "isPrivate":true,"updatedAt":"t","sshUrl":"git@github.com:o/a.git","url":"https://github.com/o/a"}]"#;
        let r = parse(list, true, true).unwrap();
        assert_eq!(r[0]["cloneUrl"], "git@github.com:o/a.git");
        assert_eq!(r[0]["visibility"], "private");
        assert_eq!(r[0]["description"], Value::Null);
        let search = r#"[{"id":5,"name":"b","fullName":"o/b","isPrivate":false,"updatedAt":"t","url":"https://github.com/o/b"}]"#;
        let r = parse(search, false, true).unwrap();
        assert_eq!(r[0]["id"], "5");
        assert_eq!(r[0]["cloneUrl"], "git@github.com:o/b.git");
        assert_eq!(
            parse(search, false, false).unwrap()[0]["cloneUrl"],
            "https://github.com/o/b"
        );
    }

    #[tokio::test]
    async fn missing_gh_is_unavailable() {
        let m = json!({ "type": KIND, "requestId": "r", "query": "x" });
        assert!(claims(&m));
        let out = handle(&m, "/nonexistent/gh-binary").await.unwrap();
        let p = &out.reply["message"]["payload"];
        assert_eq!(p["status"], "unavailable");
        assert_eq!(p["reason"], "gh_missing");
        assert_eq!(p["requestId"], "r");
    }
}
