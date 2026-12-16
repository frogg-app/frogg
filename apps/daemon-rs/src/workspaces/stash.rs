//! Stash RPCs, ported from `checkout-session.ts` (`handleStash*Request`) and
//! `parseWorkspaceGitStashList`.

use super::git::{self, checkout_error};
use super::{has_str, opt_is, Outcome};
use serde_json::{json, Value};

const FROGG_STASH_PREFIX: &str = "frogg-auto-stash:";

/// Whether this module answers the request. Malformed requests are not claimed,
/// so Node answers them with its schema error.
pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("stash_list_request") => opt_is(message, "froggOnly", Value::is_boolean),
        Some("stash_save_request") => opt_is(message, "branch", Value::is_string),
        Some("stash_pop_request") => message.get("stashIndex").map_or(false, Value::is_u64),
        _ => false,
    }
}

/// Answers a claimed request with a full `session` envelope. None when the request
/// is malformed; the caller then forwards it so Node returns its schema error.
pub async fn handle(message: &Value) -> Option<Outcome> {
    let kind = message.get("type")?.as_str()?;
    let request_id = message.get("requestId")?.as_str()?.to_string();
    // Replies echo the cwd as sent; git runs in the expanded path.
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    let mut mutated = false;
    let payload = match kind {
        "stash_list_request" => {
            let frogg_only = message.get("froggOnly").and_then(Value::as_bool) != Some(false);
            match stash_list(&cwd, frogg_only).await {
                Ok(entries) => json!({
                    "cwd": reply_cwd, "entries": entries, "error": null, "requestId": request_id
                }),
                Err(err) => json!({
                    "cwd": reply_cwd, "entries": [], "error": checkout_error(&err), "requestId": request_id
                }),
            }
        }
        "stash_save_request" => {
            let label = message
                .get("branch")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let msg = if label.is_empty() {
                format!("{FROGG_STASH_PREFIX} unnamed")
            } else {
                format!("{FROGG_STASH_PREFIX} {label}")
            };
            let args = ["stash", "push", "--include-untracked", "-m", &msg];
            let result = git::run(&cwd, &args, git::WRITE).await;
            mutated = result.is_ok();
            mutation_payload(&reply_cwd, &request_id, result)
        }
        "stash_pop_request" => {
            let index = message.get("stashIndex")?.as_u64()?;
            let target = format!("stash@{{{index}}}");
            let result = git::run(&cwd, &["stash", "pop", &target], git::WRITE).await;
            // A conflicting pop still changes the tree.
            mutated = true;
            mutation_payload(&reply_cwd, &request_id, result)
        }
        _ => return None,
    };
    let outcome = Outcome::reply(&kind.replace("_request", "_response"), payload);
    Some(if mutated {
        outcome.refreshing(reply_cwd)
    } else {
        outcome
    })
}

pub(crate) fn mutation_payload<T>(cwd: &str, request_id: &str, result: anyhow::Result<T>) -> Value {
    match result {
        Ok(_) => json!({ "cwd": cwd, "success": true, "error": null, "requestId": request_id }),
        Err(err) => json!({
            "cwd": cwd, "success": false, "error": checkout_error(&err), "requestId": request_id
        }),
    }
}

async fn stash_list(cwd: &str, frogg_only: bool) -> anyhow::Result<Vec<Value>> {
    let out = git::run(cwd, &["stash", "list", "--format=%gd%x00%s"], git::READ).await?;
    Ok(parse_stash_list(&out.stdout, frogg_only))
}

/// Port of `parseWorkspaceGitStashList`.
pub fn parse_stash_list(stdout: &str, frogg_only: bool) -> Vec<Value> {
    let mut entries = Vec::new();
    for line in stdout.trim().split('\n').filter(|l| !l.is_empty()) {
        let Some((ref_part, subject)) = line.split_once('\0') else {
            continue;
        };
        let Some(index) = ref_part
            .split_once('{')
            .and_then(|(_, rest)| rest.split_once('}'))
            .and_then(|(digits, _)| digits.parse::<u64>().ok())
        else {
            continue;
        };
        let branch = subject.find(FROGG_STASH_PREFIX).map(|at| {
            let rest = subject[at + FROGG_STASH_PREFIX.len()..].trim();
            (!rest.is_empty()).then(|| rest.to_string())
        });
        let is_frogg = branch.is_some();
        if frogg_only && !is_frogg {
            continue;
        }
        entries.push(json!({
            "index": index,
            "message": subject,
            "branch": branch.flatten(),
            "isFrogg": is_frogg,
        }));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(cwd: &std::path::Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    fn temp_repo() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("frogg-p3-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["config", "user.name", "t"]);
        git(&dir, &["config", "user.email", "t@t"]);
        std::fs::write(dir.join("a.txt"), "one").unwrap();
        git(&dir, &["add", "."]);
        git(
            &dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-qm",
                "init",
            ],
        );
        dir
    }

    fn payload(outcome: &Outcome) -> &Value {
        &outcome.reply["message"]["payload"]
    }

    #[test]
    fn parses_like_typescript() {
        let out =
            "stash@{0}\0On main: frogg-auto-stash: feat/x\nstash@{1}\0WIP on main: abc\nbad\n";
        let all = parse_stash_list(out, false);
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[0],
            json!({"index":0,"message":"On main: frogg-auto-stash: feat/x","branch":"feat/x","isFrogg":true})
        );
        assert_eq!(all[1]["isFrogg"], false);
        assert_eq!(all[1]["branch"], Value::Null);
        assert_eq!(parse_stash_list(out, true).len(), 1);
        let unnamed = parse_stash_list("stash@{2}\0On x: frogg-auto-stash:  \n", true);
        assert_eq!(unnamed[0]["branch"], Value::Null);
        assert_eq!(unnamed[0]["isFrogg"], true);
    }

    #[tokio::test]
    async fn stash_save_list_pop_round_trip() {
        let repo = temp_repo();
        let cwd = repo.to_str().unwrap();
        std::fs::write(repo.join("a.txt"), "changed").unwrap();
        std::fs::write(repo.join("new.txt"), "untracked").unwrap();

        let save = handle(
            &json!({"type":"stash_save_request","cwd":cwd,"branch":" feat/y ","requestId":"r1"}),
        )
        .await
        .unwrap();
        assert_eq!(save.reply["message"]["type"], "stash_save_response");
        assert_eq!(save.refresh, vec![cwd.to_string()]);
        assert_eq!(payload(&save)["success"], true, "{save:?}");
        assert!(
            !repo.join("new.txt").exists(),
            "untracked files are stashed"
        );

        let list = handle(&json!({"type":"stash_list_request","cwd":cwd,"requestId":"r2"}))
            .await
            .unwrap();
        let entries = payload(&list)["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["branch"], "feat/y");
        assert_eq!(payload(&list)["requestId"], "r2");

        let pop =
            handle(&json!({"type":"stash_pop_request","cwd":cwd,"stashIndex":0,"requestId":"r3"}))
                .await
                .unwrap();
        assert_eq!(payload(&pop)["success"], true, "{pop:?}");
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt")).unwrap(),
            "changed"
        );
        assert!(repo.join("new.txt").exists());

        let pop_again =
            handle(&json!({"type":"stash_pop_request","cwd":cwd,"stashIndex":0,"requestId":"r4"}))
                .await
                .unwrap();
        assert_eq!(payload(&pop_again)["success"], false);
        assert_eq!(payload(&pop_again)["error"]["code"], "UNKNOWN");
        assert!(payload(&pop_again)["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Git command failed: git stash pop stash@{0}"));
        std::fs::remove_dir_all(&repo).ok();
    }

    #[tokio::test]
    async fn not_a_repo_lists_empty_with_error() {
        let dir = std::env::temp_dir().join(format!("frogg-p3-nogit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let list = handle(
            &json!({"type":"stash_list_request","cwd":dir.to_str().unwrap(),"requestId":"r"}),
        )
        .await
        .unwrap();
        assert_eq!(payload(&list)["entries"], json!([]));
        assert_eq!(payload(&list)["error"]["code"], "UNKNOWN");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn malformed_requests_fall_through() {
        assert!(!claims(
            &json!({"type":"stash_pop_request","cwd":"/tmp","requestId":"r"})
        ));
        assert!(!claims(
            &json!({"type":"stash_pop_request","cwd":"/tmp","stashIndex":-1,"requestId":"r"})
        ));
        assert!(!claims(
            &json!({"type":"stash_list_request","cwd":"/tmp","froggOnly":"no","requestId":"r"})
        ));
        assert!(!claims(
            &json!({"type":"checkout_status_request","cwd":"/tmp","requestId":"r"})
        ));
        assert!(claims(
            &json!({"type":"stash_save_request","cwd":"/tmp","requestId":"r"})
        ));
        assert!(
            handle(&json!({"type":"stash_pop_request","cwd":"/tmp","requestId":"r"}))
                .await
                .is_none()
        );
        assert!(
            handle(&json!({"type":"stash_list_request","requestId":"r"}))
                .await
                .is_none()
        );
    }
}
