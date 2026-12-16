//! `checkout.commits.list.request` and `checkout.commits.file_diff.request`,
//! ported from `listCheckoutCommits` and `getCommitFileDiff`.

use super::diff::{highlight_file, normalize_numstat_path, parse_diff};
use super::git::{self, checkout_error, Ctx, READ};
use super::{has_str, Outcome};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const BASE_COMMIT_LIMIT: usize = 10;
const LOG_FORMAT: &str = "--format=%x1e%H%x00%h%x00%an%x00%aI%x00%s";

pub fn claims(message: &Value) -> bool {
    if !has_str(message, "requestId") || !has_str(message, "cwd") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("checkout.commits.list.request") => true,
        Some("checkout.commits.file_diff.request") => {
            has_str(message, "sha") && has_str(message, "path")
        }
        _ => false,
    }
}

pub async fn handle(message: &Value, ctx: &Ctx) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let reply_cwd = message.get("cwd")?.as_str()?.to_string();
    let cwd = git::expand_tilde(&reply_cwd);
    Some(match message.get("type")?.as_str()? {
        "checkout.commits.list.request" => match list(&cwd, ctx).await {
            Ok((base, commits)) => Outcome::reply(
                "checkout.commits.list.response",
                json!({ "cwd": reply_cwd, "baseRef": base, "commits": commits, "error": null, "requestId": request_id }),
            ),
            Err(err) => Outcome::reply(
                "checkout.commits.list.response",
                json!({ "cwd": reply_cwd, "baseRef": null, "commits": [], "error": checkout_error(&err), "requestId": request_id }),
            ),
        },
        "checkout.commits.file_diff.request" => {
            let sha = message.get("sha")?.as_str()?.to_string();
            let path = message.get("path")?.as_str()?.to_string();
            let file = file_diff(&cwd, &sha, &path).await;
            let (file, error) = match file {
                Ok(f) => (f.unwrap_or(Value::Null), Value::Null),
                Err(err) => (Value::Null, checkout_error(&err)),
            };
            Outcome::reply(
                "checkout.commits.file_diff.response",
                json!({ "cwd": reply_cwd, "sha": sha, "path": path, "file": file, "error": error, "requestId": request_id }),
            )
        }
        _ => return None,
    })
}

struct Record {
    sha: String,
    short_sha: String,
    author_name: String,
    author_date: String,
    subject: String,
    files: Vec<Value>,
}

fn status_of(letter: char) -> Option<&'static str> {
    Some(match letter {
        'A' | 'C' => "added",
        'M' | 'T' => "modified",
        'D' => "deleted",
        'R' => "renamed",
        _ => return None,
    })
}

/// `parseCheckoutCommitRecords`.
fn parse_records(stdout: &str) -> Vec<Record> {
    let mut out = Vec::new();
    for record in stdout.split('\x1e').filter(|r| !r.is_empty()) {
        let mut lines = record.split('\n');
        let fields: Vec<&str> = lines.next().unwrap_or("").split('\0').collect();
        if fields.len() < 5 || fields[0].trim().is_empty() {
            continue;
        }
        let mut order: Vec<String> = Vec::new();
        let mut stats: HashMap<String, (u64, u64)> = HashMap::new();
        let mut statuses: HashMap<String, &str> = HashMap::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let parts: Vec<&str> = line.split('\t').collect();
            if line.starts_with(':') {
                let meta = parts[0];
                let token = &meta[meta.rfind(' ').map_or(0, |i| i + 1)..];
                let Some(letter) = token.chars().next() else {
                    continue;
                };
                let Some(status) = status_of(letter) else {
                    continue;
                };
                let path = if matches!(letter, 'R' | 'C') {
                    parts.last().copied()
                } else {
                    parts.get(1).copied()
                };
                if let Some(path) = path.filter(|p| !p.is_empty()) {
                    statuses.insert(path.to_string(), status);
                }
                continue;
            }
            if parts.len() < 3 {
                continue;
            }
            let path = normalize_numstat_path(&parts[2..].join("\t"));
            if path.is_empty() {
                continue;
            }
            let stat = if parts[0] == "-" || parts[1] == "-" {
                (0, 0)
            } else {
                match (parts[0].parse(), parts[1].parse()) {
                    (Ok(a), Ok(d)) => (a, d),
                    _ => continue,
                }
            };
            if stats.insert(path.clone(), stat).is_none() {
                order.push(path);
            }
        }
        let files = order
            .into_iter()
            .map(|p| {
                let (a, d) = stats[&p];
                let mut f = json!({ "path": p, "additions": a, "deletions": d });
                if let Some(s) = statuses.get(&p) {
                    f["status"] = json!(s);
                }
                f
            })
            .collect();
        out.push(Record {
            sha: fields[0].trim().into(),
            short_sha: fields[1].trim().into(),
            author_name: fields[2].into(),
            author_date: fields[3].trim().into(),
            subject: fields[4].into(),
            files,
        });
    }
    out
}

async fn log_records(
    cwd: &str,
    revision: &str,
    max: Option<usize>,
    extra: &[&str],
) -> anyhow::Result<Vec<Record>> {
    let max_arg = max.map(|m| format!("--max-count={m}"));
    let mut args = vec!["log", revision];
    if let Some(m) = &max_arg {
        args.push(m);
    }
    args.extend_from_slice(extra);
    args.extend_from_slice(&[
        "--diff-merges=first-parent",
        LOG_FORMAT,
        "--raw",
        "--numstat",
        "-M",
    ]);
    Ok(parse_records(&git::run(cwd, &args, READ).await?.stdout))
}

/// `tryResolveCheckoutCommitsBaseRef`.
async fn commits_base_ref(
    cwd: &str,
    base: Option<&str>,
    branch: &str,
) -> anyhow::Result<Option<String>> {
    let Some(base) = base else { return Ok(None) };
    let name = git::branch_name_from_ref(base);
    if name.is_empty() || name == branch {
        return Ok(None);
    }
    match git::most_ahead_base_ref(cwd, base).await {
        Ok(r) => Ok(Some(r)),
        Err(e) if git::is_qualified_branch_ref(base) => Err(e),
        Err(_) => Ok(None),
    }
}

async fn fully_merged(cwd: &str, comparison: &str) -> bool {
    let tree = format!("{comparison}^{{tree}}");
    let merge_args = ["merge-tree", "--write-tree", comparison, "HEAD"];
    let tree_args = ["rev-parse", tree.as_str()];
    let (m, b) = tokio::join!(
        git::run(cwd, &merge_args, READ),
        git::run(cwd, &tree_args, READ)
    );
    match (m, b) {
        (Ok(m), Ok(b)) => m
            .stdout
            .lines()
            .next()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty() && t == b.stdout.trim()),
        _ => false,
    }
}

/// `listCheckoutCommits`.
async fn list(cwd: &str, ctx: &Ctx) -> anyhow::Result<(Option<String>, Vec<Value>)> {
    let Some(branch) = git::current_branch(cwd).await else {
        return Ok((None, Vec::new()));
    };
    let (_, resolved) = git::base_ref_for_cwd(cwd, ctx).await;
    let normalized = resolved.as_deref().map(git::branch_name_from_ref);
    let mut comparison = commits_base_ref(cwd, resolved.as_deref(), &branch).await?;
    if comparison.is_none() && normalized.as_deref().is_some_and(|n| n != branch) {
        // Saved worktree metadata can outlive a renamed or deleted base branch.
        let default = git::default_branch(cwd).await.ok().flatten();
        comparison = commits_base_ref(cwd, default.as_deref(), &branch).await?;
    }

    let mut workspace = Vec::new();
    let mut base_revision = Some("HEAD".to_string());
    if let Some(cmp) = &comparison {
        let range = format!("{cmp}...HEAD");
        let merge_base_args = ["merge-base", cmp.as_str(), "HEAD"];
        let (records, merge_base, merged) = tokio::join!(
            log_records(cwd, &range, None, &["--cherry-pick", "--right-only"]),
            git::read_trimmed(cwd, &merge_base_args),
            fully_merged(cwd, cmp)
        );
        workspace = if merged { Vec::new() } else { records? };
        base_revision = merge_base;
    }
    let base_records = match &base_revision {
        Some(rev) => log_records(cwd, rev, Some(BASE_COMMIT_LIMIT), &[]).await?,
        None => Vec::new(),
    };
    if workspace.is_empty() && base_records.is_empty() {
        return Ok((comparison, Vec::new()));
    }
    let unpushed: HashSet<String> =
        git::run(cwd, &["rev-list", "HEAD", "--not", "--remotes"], READ)
            .await?
            .stdout
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
    let workspace_shas: HashSet<String> = workspace.iter().map(|r| r.sha.clone()).collect();
    let commits = workspace
        .into_iter()
        .chain(base_records)
        .map(|r| {
            json!({
                "sha": r.sha, "shortSha": r.short_sha, "subject": r.subject,
                "authorName": r.author_name, "authorDate": r.author_date,
                "isOnRemote": !unpushed.contains(&r.sha), "isOnBase": !workspace_shas.contains(&r.sha),
                "files": r.files,
            })
        })
        .collect();
    Ok((comparison, commits))
}

/// `handleCommitFileDiffRequest` validation + `getCommitFileDiff`.
async fn file_diff(cwd: &str, sha: &str, path: &str) -> anyhow::Result<Option<Value>> {
    git::assert_safe_ref(sha, "commit")?;
    if path.is_empty()
        || std::path::Path::new(path).is_absolute()
        || path.split(['/', '\\']).any(|s| s == "..")
    {
        anyhow::bail!("Invalid path: {path}");
    }
    let out = git::run(
        cwd,
        &[
            "show",
            sha,
            "--format=",
            "--diff-merges=first-parent",
            "--",
            path,
        ],
        READ,
    )
    .await?;
    if out.stdout.trim().is_empty() {
        return Ok(None);
    }
    let Some(file) = parse_diff(&out.stdout)
        .into_iter()
        .find(|f| f["path"] == path)
    else {
        return Ok(None);
    };
    let binary = out
        .stdout
        .lines()
        .any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"));
    if file["hunks"].as_array().is_some_and(Vec::is_empty) && binary {
        return Ok(None);
    }
    let show = |rev: String| async move {
        git::run(cwd, &["show", &format!("{rev}:{path}")], READ)
            .await
            .ok()
            .map(|o| o.stdout)
    };
    let (old, new) = tokio::join!(show(format!("{sha}^")), show(sha.to_string()));
    Ok(Some(highlight_file(file, old.as_deref(), new.as_deref())))
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[tokio::test]
    async fn lists_branch_and_base_commits_and_file_diffs() {
        let origin = temp_repo();
        let clone = temp_dir().join("c");
        sh(
            &origin,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        configure(&clone);
        sh(&clone, &["checkout", "-qb", "feat"]);
        std::fs::write(clone.join("lib.rs"), "fn x() {}\n").unwrap();
        sh(&clone, &["add", "."]);
        sh(&clone, &["commit", "-qm", "add lib"]);
        let cwd = clone.to_str().unwrap();
        let ctx = Ctx::for_home(temp_dir());

        let msg = json!({"type":"checkout.commits.list.request","cwd":cwd,"requestId":"r"});
        assert!(claims(&msg));
        let out = handle(&msg, &ctx).await.unwrap();
        let p = payload(&out);
        // Local and origin main are level, so the local name wins (resolveMostAheadBaseRef).
        assert_eq!(p["baseRef"], "main", "{p}");
        let commits = p["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0]["subject"], "add lib");
        assert_eq!(commits[0]["isOnBase"], false);
        assert_eq!(commits[0]["isOnRemote"], false);
        assert_eq!(
            commits[0]["files"],
            json!([{"path":"lib.rs","additions":1,"deletions":0,"status":"added"}])
        );
        assert_eq!(commits[1]["subject"], "init");
        assert_eq!(commits[1]["isOnBase"], true);
        assert_eq!(commits[1]["isOnRemote"], true);

        let sha = commits[0]["sha"].as_str().unwrap();
        let msg = json!({"type":"checkout.commits.file_diff.request","cwd":cwd,"sha":sha,"path":"lib.rs","requestId":"d"});
        let out = handle(&msg, &ctx).await.unwrap();
        let file = &payload(&out)["file"];
        assert_eq!(file["isNew"], true);
        assert_eq!(
            file["hunks"][0]["lines"][1]["tokens"][0],
            json!({"text":"fn","style":"keyword"})
        );

        let msg = json!({"type":"checkout.commits.file_diff.request","cwd":cwd,"sha":sha,"path":"../x","requestId":"d"});
        let out = handle(&msg, &ctx).await.unwrap();
        assert_eq!(payload(&out)["error"]["message"], "Invalid path: ../x");
    }
}
