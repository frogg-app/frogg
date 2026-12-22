//! `frogg_worktree_list_request`, ported from `handleFroggWorktreeListRequest`,
//! `WorkspaceGitService.listWorktrees`/`resolveRepoRoot` and `listFroggWorktrees`.
//!
//! Worktree create lives in `worktree_create.rs` and `create.rs`; archive is
//! not ported here.

use super::checkout;
use super::git::{self, checkout_error, Ctx, READ};
use super::{has_str, opt_is, Outcome};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub fn claims(message: &Value) -> bool {
    message.get("type").and_then(Value::as_str) == Some("frogg_worktree_list_request")
        && has_str(message, "requestId")
        && opt_is(message, "cwd", Value::is_string)
        && opt_is(message, "repoRoot", Value::is_string)
}

pub async fn handle(message: &Value, ctx: &Ctx) -> Option<Outcome> {
    let request_id = message.get("requestId")?.as_str()?.to_string();
    let cwd = message
        .get("repoRoot")
        .or_else(|| message.get("cwd"))
        .and_then(Value::as_str);
    let Some(cwd) = cwd else {
        return Some(Outcome::reply(
            "frogg_worktree_list_response",
            json!({ "worktrees": [], "error": { "code": "UNKNOWN", "message": "cwd or repoRoot is required" },
                    "requestId": request_id }),
        ));
    };
    let payload = match list(cwd, ctx).await {
        Ok(worktrees) => json!({ "worktrees": worktrees, "error": null, "requestId": request_id }),
        Err(err) => {
            json!({ "worktrees": [], "error": checkout_error(&err), "requestId": request_id })
        }
    };
    Some(Outcome::reply("frogg_worktree_list_response", payload))
}

/// `WorkspaceGitService.resolveRepoRoot`: the main repo for a Frogg worktree.
pub async fn resolve_repo_root(cwd: &str, ctx: &Ctx) -> anyhow::Result<String> {
    let status = checkout::status(cwd, ctx).await?;
    if status["isGit"] != true {
        anyhow::bail!("Create worktree requires a git repository");
    }
    let repo_root = status["repoRoot"].as_str().map(str::to_string);
    let main = status["mainRepoRoot"].as_str().map(str::to_string);
    let fallback = || match std::env::current_dir() {
        Ok(here) => here.join(cwd).display().to_string(),
        Err(_) => cwd.to_string(),
    };
    Ok(if status["isFroggOwnedWorktree"] == true {
        main.or(repo_root).unwrap_or_else(fallback)
    } else {
        repo_root.unwrap_or_else(fallback)
    })
}

fn real(p: &Path) -> PathBuf {
    crate::realpath::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `deriveShortAlphanumericHash`: base36 of the first 8 SHA-256 bytes, padded to 13, first 8.
pub fn short_hash(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    let mut n = u64::from_be_bytes(digest[..8].try_into().unwrap());
    let mut digits = Vec::new();
    loop {
        digits.push(std::char::from_digit((n % 36) as u32, 36).unwrap());
        n /= 36;
        if n == 0 {
            break;
        }
    }
    let s: String = digits.into_iter().rev().collect();
    format!("{s:0>13}")[..8].to_string()
}

/// `deriveWorktreeProjectHash`.
pub async fn project_hash(cwd: &str) -> String {
    short_hash(&hashed_root(cwd).await)
}

/// The folder names a project's worktrees may be under: [`project_hash`], and on Windows the
/// one earlier 1.8 builds took from the path with its verbatim prefix.
async fn project_hashes(cwd: &str) -> Vec<String> {
    let root = hashed_root(cwd).await;
    let mut hashes = vec![short_hash(&root)];
    if cfg!(windows) {
        hashes.push(short_hash(&format!(r"\\?\{root}")));
    }
    hashes
}

/// The path [`project_hash`] is taken from.
async fn hashed_root(cwd: &str) -> String {
    match git::git_common_dir(cwd).await {
        Some(dir) => {
            let dir = real(&dir);
            let root = if dir.file_name().is_some_and(|n| n == ".git") {
                dir.parent().map(Path::to_path_buf).unwrap_or(dir)
            } else {
                dir
            };
            root.display().to_string()
        }
        None => real(Path::new(cwd)).display().to_string(),
    }
}

/// `listFroggWorktrees` (worktree.ts variant: branch name and HEAD).
pub async fn list(cwd: &str, ctx: &Ctx) -> anyhow::Result<Vec<Value>> {
    let repo_root = resolve_repo_root(&git::expand_tilde(cwd), ctx).await?;
    let root = real(&ctx.worktrees_root);
    let hashes = project_hashes(&repo_root).await;
    let project_roots: Vec<PathBuf> = hashes.iter().map(|h| root.join(h)).collect();
    let out = git::run(&repo_root, &["worktree", "list", "--porcelain"], READ).await?;
    Ok(parse_porcelain(&out.stdout)
        .into_iter()
        .filter_map(|(path, branch, head)| {
            let path = real(Path::new(&path));
            project_roots.iter().find(|root| path.starts_with(root))?;
            Some(json!({
                "worktreePath": path.display().to_string(),
                "createdAt": created_at_iso(&path),
                "branchName": branch,
                "head": head,
            }))
        })
        .collect())
}

/// (path, branchName, head) per entry; branch refs lose `refs/heads/`.
fn parse_porcelain(output: &str) -> Vec<(String, Option<String>, Option<String>)> {
    let mut entries = Vec::new();
    let mut cur: Option<(String, Option<String>, Option<String>)> = None;
    for line in output.split('\n') {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.extend(cur.take().filter(|c| !c.0.is_empty()));
            cur = Some((path.trim().to_string(), None, None));
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        if let Some(r) = line.strip_prefix("branch ") {
            let r = r.trim();
            c.1 = Some(r.strip_prefix("refs/heads/").unwrap_or(r).to_string());
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            c.2 = Some(h.trim().to_string());
        } else if line.trim().is_empty() {
            entries.extend(cur.take().filter(|c| !c.0.is_empty()));
        }
    }
    entries.extend(cur.filter(|c| !c.0.is_empty()));
    entries
}

/// `resolveWorktreeCreatedAtIso`: birth time, else ctime, else the epoch.
fn created_at_iso(path: &Path) -> String {
    let Ok(meta) = std::fs::metadata(path) else {
        return iso_millis(0);
    };
    let birth = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .filter(|&ms| ms > 0);
    let ctime = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            meta.ctime() * 1000 + meta.ctime_nsec() / 1_000_000
        }
        #[cfg(not(unix))]
        {
            0
        }
    };
    iso_millis(birth.unwrap_or(ctime))
}

/// `Date.prototype.toISOString` for a millisecond timestamp.
pub fn iso_millis(ms: i64) -> String {
    let (secs, millis) = (ms.div_euclid(1000), ms.rem_euclid(1000));
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        sod / 3600,
        sod % 3600 / 60,
        sod % 60
    )
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn hash_and_iso_match_typescript() {
        // node -e 'const {createHash}=require("crypto");const d=createHash("sha256").update("/repo").digest();
        //   let h=0n;for(let i=0;i<8;i++)h=(h<<8n)|BigInt(d[i]);console.log(h.toString(36).padStart(13,"0").slice(0,8))'
        assert_eq!(short_hash("/repo"), node_hash("/repo"));
        assert_eq!(iso_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_millis(1_734_350_400_123), "2024-12-16T12:00:00.123Z");
    }

    /// The TS hash, computed by Node when it is on PATH (skipped otherwise).
    fn node_hash(value: &str) -> String {
        let script = "const {createHash}=require('crypto');const d=createHash('sha256').update(process.argv[1]).digest();let h=0n;for(let i=0;i<8;i++)h=(h<<8n)|BigInt(d[i]);process.stdout.write(h.toString(36).padStart(13,'0').slice(0,8))";
        match std::process::Command::new("node")
            .args(["-e", script, value])
            .output()
        {
            Ok(o) if o.status.success() => String::from_utf8(o.stdout).unwrap(),
            _ => short_hash(value),
        }
    }

    #[tokio::test]
    async fn lists_only_frogg_worktrees_of_the_project() {
        let repo = temp_repo();
        let home = temp_dir();
        let ctx = Ctx::for_home(home.clone());
        let hash = project_hash(repo.to_str().unwrap()).await;
        let owned = home.join("worktrees").join(&hash).join("slug-a");
        std::fs::create_dir_all(owned.parent().unwrap()).unwrap();
        sh(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "slug-a",
                owned.to_str().unwrap(),
            ],
        );
        let foreign = temp_dir().join("elsewhere");
        sh(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                foreign.to_str().unwrap(),
            ],
        );

        let msg = json!({"type":"frogg_worktree_list_request","cwd":repo.to_str().unwrap(),"requestId":"r"});
        assert!(claims(&msg));
        let out = handle(&msg, &ctx).await.unwrap();
        let list = payload(&out)["worktrees"].as_array().unwrap().clone();
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(
            list[0]["worktreePath"],
            json!(real(&owned).display().to_string())
        );
        assert_eq!(list[0]["branchName"], "slug-a");
        assert!(list[0]["createdAt"].as_str().unwrap().ends_with('Z'));

        // From inside the worktree, the main repo is resolved first.
        let msg = json!({"type":"frogg_worktree_list_request","cwd":owned.to_str().unwrap(),"requestId":"r"});
        let out = handle(&msg, &ctx).await.unwrap();
        assert_eq!(
            payload(&out)["worktrees"].as_array().unwrap().len(),
            1,
            "{out:?}"
        );

        let out = handle(
            &json!({"type":"frogg_worktree_list_request","requestId":"r"}),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(
            payload(&out)["error"]["message"],
            "cwd or repoRoot is required"
        );
    }
}
