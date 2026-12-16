//! Worktree creation, ported from `worktree-core.ts` (`createWorktreeCore`),
//! `resolve-worktree-creation-intent.ts`, `utils/worktree.ts` (`createWorktree`,
//! `resolveWorktreeSourcePlan`, `deleteFroggWorktree` for rollback) and the
//! metadata writers of `utils/worktree-metadata.ts`.
//!
//! Change-request checkouts are native for GitHub (`gh api graphql`, like
//! `getPullRequestCheckoutTarget`), GitLab (`glab mr view`) and Gitea/Forgejo/Codeberg
//! (`tea`); a remote no forge resolves for is not claimed (see `claimable`).

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::forge::{self, resolve};
use super::git::{self, Ctx, PROBE, READ, WRITE};
use super::worktrees;

/// A worktree failure with its wire code (`toWorktreeWireError`).
#[derive(Debug)]
pub struct WireError {
    pub code: &'static str,
    pub message: String,
}

impl WireError {
    pub fn unknown(message: impl Into<String>) -> Self {
        Self {
            code: "unknown",
            message: message.into(),
        }
    }
}

impl From<anyhow::Error> for WireError {
    fn from(err: anyhow::Error) -> Self {
        Self::unknown(err.to_string())
    }
}

type Result<T> = std::result::Result<T, WireError>;

/// What a create request asks for (`CreateWorktreeCoreInput`).
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub cwd: String,
    pub worktree_slug: Option<String>,
    pub branch_name: Option<String>,
    pub ref_name: Option<String>,
    /// "branch-off" | "checkout".
    pub action: Option<String>,
    /// `{ kind: "change_request", forge?, number, projectPath? }`.
    pub checkout_source: Option<Value>,
    pub github_pr_number: Option<u64>,
    /// The caller's base branch (`resolveDefaultBranch` override).
    pub base_branch: Option<String>,
}

/// `WorktreeSource` / `WorktreeCreationIntent`.
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    BranchOff {
        base_branch: String,
        branch_name: String,
    },
    CheckoutBranch {
        branch_name: String,
    },
    ChangeRequest {
        forge: String,
        number: u64,
        head_ref: String,
        head_owner: Option<String>,
        base_ref_name: String,
        checkout_refs: Vec<(String, String)>,
        local_branch_name: Option<String>,
        push_remote_url: Option<String>,
        track_origin_head: bool,
    },
}

impl Source {
    /// `resolveIntentBaseBranch`, normalized like worktree.json's `baseRefName`.
    pub fn base_branch(&self) -> Option<String> {
        match self {
            Source::BranchOff { base_branch, .. } => Some(git::branch_name_from_ref(base_branch)),
            Source::ChangeRequest { base_ref_name, .. } => {
                Some(git::branch_name_from_ref(base_ref_name))
            }
            Source::CheckoutBranch { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Created {
    pub branch_name: String,
    pub worktree_path: String,
    pub repo_root: String,
    pub source: Source,
}

/// Whether the request's forge side is native: a change-request checkout needs
/// a remote of a known forge (or none, which TS treats as GitHub).
pub fn claimable(message: &Value, cwd: Option<&str>) -> bool {
    let source = message.get("checkoutSource");
    let wants_cr = source.is_some_and(|s| !s.is_null())
        || message.get("githubPrNumber").is_some_and(|n| !n.is_null());
    if !wants_cr {
        return true;
    }
    let Some(cwd) = cwd else { return false };
    match forge::origin_url_sync(Path::new(&git::expand_tilde(cwd))) {
        None => true,
        Some(url) => !matches!(resolve::resolve_url(&url), resolve::Resolution::Unknown),
    }
}

// ---------------------------------------------------------------------------
// Slugs (`@frogg/protocol/branch-slug`) and placeholder names (`mnemonic-id`)

pub const MAX_SLUG_LENGTH: usize = 50;

/// `slugify`: kebab-case, at most 50 chars, cut at a hyphen when it can be.
pub fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut pending_hyphen = false;
    for c in input.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            if pending_hyphen && !slug.is_empty() {
                slug.push('-');
            }
            pending_hyphen = false;
            slug.push(c);
        } else {
            pending_hyphen = true;
        }
    }
    if slug.len() <= MAX_SLUG_LENGTH {
        return slug;
    }
    let truncated = &slug[..MAX_SLUG_LENGTH];
    match truncated.rfind('-') {
        Some(i) if i > MAX_SLUG_LENGTH / 2 => truncated[..i].to_string(),
        _ => truncated.trim_end_matches('-').to_string(),
    }
}

/// `normalizeWorktreeSlug`.
pub fn normalize_slug(value: &str) -> Result<String> {
    let slug = slugify(value);
    super::branches::validate_slug(&slug)
        .map_err(|e| WireError::unknown(format!("Invalid worktree name: {e}")))?;
    Ok(slug)
}

/// A `createNameId()`-style placeholder: adjective-noun.
pub fn name_id() -> String {
    const ADJ: &[&str] = &[
        "amber", "brave", "calm", "clever", "cosmic", "crisp", "daring", "eager", "fancy",
        "gentle", "glad", "golden", "happy", "humble", "jolly", "keen", "lively", "lucky",
        "mellow", "merry", "nimble", "noble", "plucky", "proud", "quick", "quiet", "rapid",
        "shiny", "snappy", "solid", "sunny", "swift", "tidy", "vivid", "witty", "zesty",
    ];
    const NOUN: &[&str] = &[
        "badger", "beacon", "breeze", "canyon", "comet", "falcon", "fern", "harbor", "heron",
        "island", "lagoon", "lantern", "maple", "meadow", "otter", "panda", "pebble", "pine",
        "planet", "quartz", "raven", "river", "rocket", "sparrow", "summit", "tiger", "tulip",
        "valley", "willow", "wombat",
    ];
    let bytes = uuid::Uuid::new_v4();
    let b = bytes.as_bytes();
    format!(
        "{}-{}",
        ADJ[b[0] as usize % ADJ.len()],
        NOUN[b[1] as usize % NOUN.len()]
    )
}

// ---------------------------------------------------------------------------
// Intent (`resolveWorktreeCreationIntent`)

async fn default_branch(repo_root: &str, req: &Request) -> Result<String> {
    if let Some(base) = req.base_branch.as_deref().filter(|b| !b.is_empty()) {
        return Ok(base.to_string());
    }
    git::default_branch(repo_root)
        .await?
        .ok_or_else(|| WireError::unknown("Unable to resolve repository default branch"))
}

fn change_request(req: &Request) -> Option<(u64, Option<String>)> {
    if let Some(source) = req.checkout_source.as_ref().filter(|s| !s.is_null()) {
        let number = source.get("number").and_then(Value::as_u64)?;
        let forge = source
            .get("forge")
            .and_then(Value::as_str)
            .map(str::to_string);
        return Some((number, forge));
    }
    req.github_pr_number.map(|n| (n, None))
}

pub async fn resolve_intent(req: &Request, repo_root: &str, slug: Option<&str>) -> Result<Source> {
    let branch_name = || {
        req.branch_name
            .clone()
            .filter(|b| !b.is_empty())
            .or_else(|| slug.map(str::to_string))
            .unwrap_or_else(|| "worktree".into())
    };
    let ref_name = req
        .ref_name
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    if req.action.as_deref() == Some("branch-off") {
        let base_branch = match ref_name {
            Some(r) => r.to_string(),
            None => default_branch(repo_root, req).await?,
        };
        return Ok(Source::BranchOff {
            base_branch,
            branch_name: branch_name(),
        });
    }
    if let Some((number, forge)) = change_request(req) {
        let workspace_forge = match resolve::resolve_sync(Path::new(repo_root)) {
            resolve::Resolution::Known(r) => r.forge,
            _ => resolve::ForgeId::GitHub,
        };
        if let Some(forge) = forge.filter(|f| f != workspace_forge.id()) {
            return Err(WireError::unknown(format!(
                "Checkout source is for {forge}, but this workspace resolved to {}",
                workspace_forge.id()
            )));
        }
        if workspace_forge == resolve::ForgeId::GitHub {
            return github_pr_intent(req, repo_root, number, ref_name).await;
        }
        return forge_cr_intent(req, repo_root, workspace_forge, number, ref_name).await;
    }
    if req.action.as_deref() == Some("checkout") {
        return match ref_name {
            Some(r) => Ok(Source::CheckoutBranch {
                branch_name: r.to_string(),
            }),
            None => Err(WireError {
                code: "missing_checkout_target",
                message: "action \"checkout\" requires refName or checkoutSource".into(),
            }),
        };
    }
    let base_branch = match ref_name {
        Some(r) => r.to_string(),
        None => default_branch(repo_root, req).await?,
    };
    Ok(Source::BranchOff {
        base_branch,
        branch_name: branch_name(),
    })
}

const CHECKOUT_TARGET_QUERY: &str =
    "query PullRequestCheckoutTarget($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      number
      baseRefName
      headRefName
      isCrossRepository
      headRepositoryOwner {
        login
      }
      headRepository {
        sshUrl
        url
      }
    }
  }
}";

/// `normalizeGitHubOwnerForBranch`.
fn owner_for_branch(owner: &str) -> Option<String> {
    let o = owner.trim().to_lowercase();
    (!o.is_empty() && o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).then_some(o)
}

async fn github_pr_intent(
    req: &Request,
    repo_root: &str,
    number: u64,
    ref_name: Option<&str>,
) -> Result<Source> {
    let gh = forge::gh_bin();
    let repo = forge::gh_run(
        &gh,
        repo_root,
        &["repo", "view", "--json", "owner,name"],
        &[],
    )
    .await
    .map_err(|e| WireError::unknown(e.to_string()))?;
    let repo: Value = serde_json::from_str(&repo).unwrap_or(Value::Null);
    let (Some(owner), Some(name)) = (
        repo.pointer("/owner/login").and_then(Value::as_str),
        repo.get("name").and_then(Value::as_str),
    ) else {
        return Err(WireError::unknown(
            "Unable to resolve GitHub repository for pull request checkout",
        ));
    };
    let query = format!("query={CHECKOUT_TARGET_QUERY}");
    let (owner_arg, name_arg, number_arg) = (
        format!("owner={owner}"),
        format!("name={name}"),
        format!("number={number}"),
    );
    let raw = forge::gh_run(
        &gh,
        repo_root,
        &[
            "api",
            "graphql",
            "-f",
            &query,
            "-F",
            &owner_arg,
            "-F",
            &name_arg,
            "-F",
            &number_arg,
        ],
        &[],
    )
    .await
    .map_err(|e| WireError::unknown(e.to_string()))?;
    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let pr = parsed
        .pointer("/data/repository/pullRequest")
        .cloned()
        .unwrap_or(Value::Null);
    let text = |p: &str| {
        pr.pointer(p)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let cross = pr.get("isCrossRepository").and_then(Value::as_bool) == Some(true);
    let head_ref = match ref_name {
        Some(r) => r.to_string(),
        None if !text("/headRefName").is_empty() => text("/headRefName"),
        None => {
            return Err(WireError::unknown(
                "Pull request head branch is unavailable",
            ))
        }
    };
    let base_ref_name = match text("/baseRefName") {
        b if !b.is_empty() => b,
        _ => default_branch(repo_root, req).await?,
    };
    let owner_login = text("/headRepositoryOwner/login");
    let local = if cross {
        owner_for_branch(&owner_login).map(|o| format!("{o}/{head_ref}"))
    } else {
        None
    }
    .unwrap_or_else(|| head_ref.clone());
    let push_remote_url = if cross {
        Some(text("/headRepository/sshUrl"))
            .filter(|s| !s.is_empty())
            .or_else(|| Some(text("/headRepository/url")).filter(|s| !s.is_empty()))
    } else {
        None
    };
    Ok(Source::ChangeRequest {
        forge: "github".into(),
        number,
        head_owner: (cross && !owner_login.is_empty()).then_some(owner_login),
        base_ref_name,
        checkout_refs: vec![
            ("origin".into(), format!("refs/pull/{number}/head")),
            ("upstream".into(), format!("refs/pull/{number}/head")),
        ],
        local_branch_name: (local != head_ref).then_some(local),
        head_ref,
        push_remote_url,
        track_origin_head: !cross,
    })
}

/// `resolvePrCheckoutIntent` for GitLab and the Gitea family, from their
/// `getPullRequestCheckoutTarget`.
async fn forge_cr_intent(
    req: &Request,
    repo_root: &str,
    forge_id: resolve::ForgeId,
    number: u64,
    ref_name: Option<&str>,
) -> Result<Source> {
    let target = match forge_id {
        resolve::ForgeId::GitLab => forge::gitlab::checkout_target(repo_root, number).await,
        _ => forge::gitea::checkout_target(repo_root, number).await,
    }
    .map_err(WireError::unknown)?;
    let text = |k: &str| target[k].as_str().unwrap_or("").trim().to_string();
    let head_ref = match ref_name {
        Some(r) => r.to_string(),
        None if !text("headRefName").is_empty() => text("headRefName"),
        None => {
            return Err(WireError::unknown(
                "Pull request head branch is unavailable",
            ))
        }
    };
    let cross = target["isCrossRepository"] == true;
    let mut checkout_refs: Vec<(String, String)> = target["checkoutRefs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some((
                r["remoteName"].as_str()?.to_string(),
                r["remoteRef"].as_str()?.to_string(),
            ))
        })
        .collect();
    if checkout_refs.is_empty() {
        if cross {
            return Err(WireError::unknown(format!(
                "Checkout from change request is not supported for {} yet",
                forge_id.id()
            )));
        }
        checkout_refs.push(("origin".into(), format!("refs/heads/{head_ref}")));
    }
    let base_ref_name = match text("baseRefName") {
        b if !b.is_empty() => b,
        _ => default_branch(repo_root, req).await?,
    };
    let owner = text("headOwnerLogin");
    let push_remote_url = if cross {
        Some(text("headRepositorySshUrl"))
            .filter(|s| !s.is_empty())
            .or_else(|| Some(text("headRepositoryUrl")).filter(|s| !s.is_empty()))
    } else {
        None
    };
    Ok(Source::ChangeRequest {
        forge: forge_id.id().into(),
        number,
        head_owner: (cross && !owner.is_empty()).then_some(owner),
        base_ref_name,
        checkout_refs,
        local_branch_name: None,
        head_ref,
        push_remote_url,
        track_origin_head: !cross,
    })
}

// ---------------------------------------------------------------------------
// Create (`createWorktreeCore` + `createWorktree`)

/// `createWorktreeCore` (with `runSetup: false`: setup runs afterwards in the background).
pub async fn create(req: &Request, ctx: &Ctx) -> Result<Created> {
    let repo_root = worktrees::resolve_repo_root(&req.cwd, ctx).await?;
    let requested_slug = match req.worktree_slug.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => Some(normalize_slug(s)?),
        None => None,
    };
    let branch_off = req.action.as_deref() != Some("checkout") && change_request(req).is_none();
    let intent_slug = match (&requested_slug, branch_off) {
        (Some(s), _) => Some(s.clone()),
        (None, true) => Some(normalize_slug(&name_id())?),
        (None, false) => None,
    };
    let source = resolve_intent(req, &repo_root, intent_slug.as_deref()).await?;
    let slug = match (&requested_slug, &source) {
        (Some(s), _) => s.clone(),
        (None, Source::BranchOff { branch_name, .. })
        | (None, Source::CheckoutBranch { branch_name }) => normalize_slug(branch_name)?,
        (
            None,
            Source::ChangeRequest {
                local_branch_name,
                head_ref,
                ..
            },
        ) => normalize_slug(local_branch_name.as_deref().unwrap_or(head_ref))?,
    };
    let (branch_name, worktree_path) = create_worktree(&repo_root, &slug, &source, ctx).await?;
    Ok(Created {
        branch_name,
        worktree_path,
        repo_root,
        source,
    })
}

struct Plan {
    branch_name: String,
    base_ref_name: String,
    base_ref: Option<String>,
    lookup: Value,
    add_args: Vec<String>,
    push_remote: Option<(String, String, String, bool)>,
    tracking_remote: Option<(String, String)>,
}

async fn local_branch_exists(cwd: &str, branch: &str) -> bool {
    let r = format!("refs/heads/{branch}");
    git::run(cwd, &["show-ref", "--verify", "--quiet", &r], PROBE)
        .await
        .is_ok_and(|o| o.code == 0)
}

async fn unique_local_branch(cwd: &str, candidate: &str) -> String {
    let mut name = candidate.to_string();
    let mut suffix = 1;
    while local_branch_exists(cwd, &name).await {
        name = format!("{candidate}-{suffix}");
        suffix += 1;
    }
    name
}

async fn validate_branch_name(cwd: &str, branch: &str) -> Result<()> {
    let ok = git::run(
        cwd,
        &["check-ref-format", "--branch", branch],
        git::Opts {
            accept: &[0, 1, 128],
            ..READ
        },
    )
    .await
    .is_ok_and(|o| o.code == 0);
    if ok {
        Ok(())
    } else {
        Err(WireError::unknown(format!(
            "Invalid branch name: Git rejected ref name '{branch}'"
        )))
    }
}

/// `normalizeRequiredBaseBranch`.
fn required_base(base: &str) -> Result<String> {
    let name = git::branch_name_from_ref(base.trim());
    if name.is_empty() {
        return Err(WireError::unknown(
            "Base branch is required when creating a worktree",
        ));
    }
    if name == "HEAD" {
        return Err(WireError::unknown(
            "Base branch cannot be HEAD when creating a worktree",
        ));
    }
    Ok(name)
}

async fn verify(cwd: &str, r: &str) -> bool {
    git::run(cwd, &["rev-parse", "--verify", r], READ)
        .await
        .is_ok()
}

/// `resolveBaseBranchForWorktree`.
async fn resolve_base(cwd: &str, requested: &str) -> Result<String> {
    let requested = requested.trim();
    let normalized = required_base(requested)?;
    let exact = if requested.starts_with("refs/") {
        Some(requested.to_string())
    } else if requested.starts_with("origin/") {
        Some(format!("refs/remotes/{requested}"))
    } else {
        None
    };
    let candidates = match exact {
        Some(exact) => {
            let mut c = vec![exact.clone()];
            if let Some(rest) = exact.strip_prefix("refs/remotes/") {
                if let Some((_, branch)) = rest.split_once('/') {
                    c.push(format!("refs/heads/{branch}"));
                }
            }
            c
        }
        None => vec![
            format!("refs/heads/{requested}"),
            format!("refs/remotes/origin/{requested}"),
            requested.to_string(),
        ],
    };
    for candidate in candidates {
        if verify(cwd, &candidate).await {
            return Ok(candidate);
        }
    }
    Err(WireError::unknown(format!(
        "Base branch not found: {normalized}"
    )))
}

fn lookup(head_ref: &str, owner: Option<&str>, number: Option<u64>, local: &str) -> Value {
    let mut m = Map::new();
    m.insert("headRef".into(), json!(head_ref));
    if let Some(o) = owner {
        m.insert("headRepositoryOwner".into(), json!(o));
    }
    if let Some(n) = number {
        m.insert("changeRequestNumber".into(), json!(n));
    }
    m.insert("localBranchName".into(), json!(local));
    Value::Object(m)
}

async fn try_fetch_tracking(cwd: &str, remote: &str, head_ref: &str) -> Option<(String, String)> {
    let spec = format!("+refs/heads/{head_ref}:refs/remotes/{remote}/{head_ref}");
    let out = git::run(
        cwd,
        &["fetch", remote, &spec],
        git::Opts {
            accept: &[0, 1, 128],
            ..WRITE
        },
    )
    .await
    .ok()?;
    if out.code != 0 {
        return None;
    }
    // ensureRemoteFetchesBranch
    let key = format!("remote.{remote}.fetch");
    let exact = format!("refs/heads/{head_ref}:refs/remotes/{remote}/{head_ref}");
    let wildcard = format!("refs/heads/*:refs/remotes/{remote}/*");
    let existing = git::run(
        cwd,
        &["config", "--get-all", &key],
        git::Opts {
            accept: &[0, 1],
            ..READ
        },
    )
    .await
    .map(|o| o.stdout)
    .unwrap_or_default();
    let tracked = existing
        .lines()
        .map(|l| l.trim().trim_start_matches('+'))
        .any(|l| l == exact || l == wildcard);
    if !tracked {
        let value = format!("+{exact}");
        let _ = git::run(cwd, &["config", "--add", &key, &value], WRITE).await;
    }
    Some((remote.to_string(), head_ref.to_string()))
}

async fn source_plan(cwd: &str, source: &Source, desired_slug: &str) -> Result<Plan> {
    match source {
        Source::BranchOff {
            base_branch,
            branch_name,
        } => {
            validate_branch_name(cwd, branch_name).await?;
            let normalized = required_base(base_branch)?;
            let resolved = resolve_base(cwd, base_branch).await?;
            let exists = local_branch_exists(cwd, branch_name).await;
            let base = if exists {
                branch_name.clone()
            } else {
                resolved.clone()
            };
            let candidate = if exists {
                desired_slug
            } else {
                branch_name.as_str()
            };
            let new_branch = unique_local_branch(cwd, candidate).await;
            Ok(Plan {
                lookup: lookup(&new_branch, None, None, &new_branch),
                add_args: vec!["-b".into(), new_branch.clone(), "--no-track".into(), base],
                branch_name: new_branch,
                base_ref_name: normalized,
                base_ref: Some(resolved),
                push_remote: None,
                tracking_remote: None,
            })
        }
        Source::CheckoutBranch { branch_name } => {
            validate_branch_name(cwd, branch_name).await?;
            if !local_branch_exists(cwd, branch_name).await {
                let spec = format!("{branch_name}:{branch_name}");
                if git::run(cwd, &["fetch", "origin", &spec], WRITE)
                    .await
                    .is_err()
                {
                    return Err(WireError {
                        code: "unknown_branch",
                        message: format!("Unknown branch: {branch_name}"),
                    });
                }
            }
            let checked_out = git::run(cwd, &["worktree", "list", "--porcelain"], READ)
                .await
                .map(|o| {
                    git::parse_worktree_list(&o.stdout).iter().any(|e| {
                        e.branch_ref
                            .as_deref()
                            .map(git::branch_name_from_ref)
                            .as_deref()
                            == Some(branch_name.as_str())
                    })
                })
                .unwrap_or(false);
            if checked_out {
                let branch = unique_local_branch(cwd, branch_name).await;
                return Ok(Plan {
                    lookup: lookup(&branch, None, None, &branch),
                    add_args: vec![
                        "-b".into(),
                        branch.clone(),
                        "--no-track".into(),
                        branch_name.clone(),
                    ],
                    branch_name: branch,
                    base_ref_name: branch_name.clone(),
                    base_ref: None,
                    push_remote: None,
                    tracking_remote: None,
                });
            }
            Ok(Plan {
                lookup: lookup(branch_name, None, None, branch_name),
                add_args: vec![branch_name.clone()],
                branch_name: branch_name.clone(),
                base_ref_name: branch_name.clone(),
                base_ref: None,
                push_remote: None,
                tracking_remote: None,
            })
        }
        Source::ChangeRequest {
            number,
            head_ref,
            head_owner,
            base_ref_name,
            checkout_refs,
            local_branch_name,
            push_remote_url,
            track_origin_head,
            ..
        } => {
            let candidate = local_branch_name.as_deref().unwrap_or(head_ref);
            validate_branch_name(cwd, candidate).await?;
            let local = unique_local_branch(cwd, candidate).await;
            let normalized = required_base(base_ref_name)?;
            let mut last_err = String::new();
            let mut fetched = false;
            for (remote, remote_ref) in checkout_refs {
                let spec = format!("+{remote_ref}:refs/heads/{local}");
                match git::run(
                    cwd,
                    &["fetch", remote, &spec, "--force"],
                    git::Opts {
                        accept: &[0, 1, 128],
                        ..WRITE
                    },
                )
                .await
                {
                    Ok(o) if o.code == 0 => {
                        fetched = true;
                        break;
                    }
                    Ok(_) => last_err.clear(),
                    Err(e) => last_err = e.to_string(),
                }
            }
            if !fetched {
                let attempted = checkout_refs
                    .iter()
                    .map(|(r, rf)| format!("{r} {rf}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let suffix = if last_err.is_empty() {
                    String::new()
                } else {
                    format!("\n{last_err}")
                };
                return Err(WireError::unknown(format!(
                    "Unable to fetch change request refs for worktree branch {local}: {attempted}{suffix}"
                )));
            }
            let tracking = if *track_origin_head {
                try_fetch_tracking(cwd, "origin", head_ref).await
            } else {
                None
            };
            let remote_name = format!("frogg-pr-{number}");
            let push_remote = if let Some(url) = push_remote_url {
                Some((remote_name, url.clone(), head_ref.clone(), true))
            } else if *track_origin_head && local != *head_ref {
                git::read_trimmed(cwd, &["remote", "get-url", "--push", "origin"])
                    .await
                    .map(|url| (remote_name, url, head_ref.clone(), false))
            } else {
                None
            };
            Ok(Plan {
                lookup: lookup(head_ref, head_owner.as_deref(), Some(*number), &local),
                add_args: vec![local.clone()],
                branch_name: local,
                base_ref_name: normalized,
                base_ref: None,
                push_remote,
                tracking_remote: tracking,
            })
        }
    }
}

async fn set_upstream(cwd: &str, branch: &str, remote: &str, head_ref: &str) {
    let upstream = format!("{remote}/{head_ref}");
    let _ = git::run(
        cwd,
        &["branch", "--set-upstream-to", &upstream, branch],
        WRITE,
    )
    .await;
}

async fn configure_push_remote(cwd: &str, branch: &str, remote: &(String, String, String, bool)) {
    let (name, url, head_ref, track) = remote;
    let _ = git::run(cwd, &["config", &format!("remote.{name}.url"), url], WRITE).await;
    let _ = git::run(
        cwd,
        &[
            "config",
            &format!("remote.{name}.push"),
            &format!("HEAD:refs/heads/{head_ref}"),
        ],
        WRITE,
    )
    .await;
    let _ = git::run(
        cwd,
        &["config", &format!("branch.{branch}.pushRemote"), name],
        WRITE,
    )
    .await;
    if !*track {
        return;
    }
    let _ = git::run(
        cwd,
        &[
            "config",
            &format!("remote.{name}.fetch"),
            &format!("+refs/heads/{head_ref}:refs/remotes/{name}/{head_ref}"),
        ],
        WRITE,
    )
    .await;
    if let Some((remote, head)) = try_fetch_tracking(cwd, name, head_ref).await {
        set_upstream(cwd, branch, &remote, &head).await;
    }
}

fn real(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `createWorktree`: `git worktree add` under `<worktrees-root>/<project-hash>/<slug>`.
async fn create_worktree(
    repo_root: &str,
    slug: &str,
    source: &Source,
    ctx: &Ctx,
) -> Result<(String, String)> {
    let plan = source_plan(repo_root, source, slug).await?;
    let base = ctx
        .worktrees_root
        .join(worktrees::project_hash(repo_root).await)
        .join(slug);
    if let Some(parent) = base.parent() {
        std::fs::create_dir_all(parent).map_err(|e| WireError::unknown(e.to_string()))?;
    }
    let mut path = base.clone();
    let mut suffix = 1;
    while path.exists() {
        path = PathBuf::from(format!("{}-{suffix}", base.display()));
        suffix += 1;
    }
    let path_text = path.display().to_string();
    let mut args: Vec<&str> = vec!["worktree", "add", &path_text];
    args.extend(plan.add_args.iter().map(String::as_str));
    git::run(repo_root, &args, WRITE).await?;
    let worktree_path = real(&path).display().to_string();

    if let Some(remote) = &plan.push_remote {
        configure_push_remote(repo_root, &plan.branch_name, remote).await;
    }
    if let Some((remote, head)) = &plan.tracking_remote {
        set_upstream(repo_root, &plan.branch_name, remote, head).await;
    }
    let mut metadata = json!({ "version": 1, "baseRefName": plan.base_ref_name });
    if let Some(base_ref) = &plan.base_ref {
        metadata["baseRef"] = json!(base_ref);
    }
    metadata["changeRequestLookupTarget"] = plan.lookup.clone();
    write_metadata(Path::new(&worktree_path), &metadata)
        .map_err(|e| WireError::unknown(e.to_string()))?;
    seed_config(repo_root, &worktree_path);
    Ok((plan.branch_name, worktree_path))
}

// ---------------------------------------------------------------------------
// worktree.json writers (`utils/worktree-metadata.ts`)

pub fn write_metadata(worktree_root: &Path, metadata: &Value) -> std::io::Result<()> {
    let path = git::worktree_metadata_path(worktree_root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(
        &tmp,
        format!("{}\n", serde_json::to_string_pretty(metadata)?),
    )?;
    std::fs::rename(tmp, path)
}

/// `writeFroggWorktreeFirstAgentBranchAutoNameMetadata`.
pub fn mark_auto_name_pending(worktree_root: &Path, placeholder: &str) -> std::io::Result<()> {
    let Some(mut m) = git::read_worktree_metadata(worktree_root) else {
        return Err(std::io::Error::other("missing base metadata"));
    };
    m["version"] = json!(2);
    m["firstAgentBranchAutoName"] =
        json!({ "status": "pending", "placeholderBranchName": placeholder });
    write_metadata(worktree_root, &m)
}

/// `markFroggWorktreeFirstAgentBranchAutoNameAttempted`.
pub fn mark_auto_name_attempted(worktree_root: &Path) {
    let Some(mut m) = git::read_worktree_metadata(worktree_root) else {
        return;
    };
    if m["version"] != 2 || m.pointer("/firstAgentBranchAutoName/status") != Some(&json!("pending"))
    {
        return;
    }
    let placeholder = m["firstAgentBranchAutoName"]["placeholderBranchName"].clone();
    m["firstAgentBranchAutoName"] = json!({ "status": "attempted",
        "placeholderBranchName": placeholder, "attemptedAt": crate::now_iso8601() });
    let _ = write_metadata(worktree_root, &m);
}

/// `writeFroggWorktreeRuntimeMetadata`.
pub fn write_runtime_port(worktree_root: &Path, port: u16) -> std::io::Result<()> {
    let Some(mut m) = git::read_worktree_metadata(worktree_root) else {
        return Ok(());
    };
    m["version"] = json!(2);
    m["runtime"] = json!({ "worktreePort": port });
    write_metadata(worktree_root, &m)
}

/// `seedFroggConfigFile`: copy frogg.json unless the target has one.
pub fn seed_config(source_cwd: &str, target_cwd: &str) {
    let source = Path::new(source_cwd).join("frogg.json");
    let target = Path::new(target_cwd).join("frogg.json");
    if source.exists() && !target.exists() {
        let _ = std::fs::copy(source, target);
    }
}

/// `rollbackCreatedFroggWorktree` → `deleteFroggWorktree` without teardown
/// commands (setup never ran): remove the worktree, its directory, and prune.
pub async fn rollback(repo_root: &str, worktree_path: &str) {
    let _ = git::run(
        repo_root,
        &["worktree", "remove", worktree_path, "--force"],
        WRITE,
    )
    .await;
    for delay in [0u64, 100, 300, 700, 1500] {
        if !Path::new(worktree_path).exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    let _ = git::run(repo_root, &["worktree", "prune"], WRITE).await;
}

#[cfg(test)]
mod tests {
    use super::super::testutil::*;
    use super::*;

    #[test]
    fn change_request_checkout_is_claimed_for_known_forges() {
        let repo = temp_repo();
        let cwd = repo.to_string_lossy().to_string();
        let msg = json!({ "checkoutSource": { "kind": "change_request", "number": 3 } });
        let origin = |url: &str| {
            let _ = std::process::Command::new("git")
                .args(["remote", "remove", "origin"])
                .current_dir(&repo)
                .output();
            std::process::Command::new("git")
                .args(["remote", "add", "origin", url])
                .current_dir(&repo)
                .output()
                .unwrap();
        };
        origin("https://gitlab.com/acme/widgets.git");
        assert!(claimable(&msg, Some(&cwd)));
        origin("https://codeberg.org/acme/widgets.git");
        assert!(claimable(&msg, Some(&cwd)));
        origin("https://github.com/acme/widgets.git");
        assert!(claimable(&msg, Some(&cwd)));
        assert!(claimable(&json!({}), None));
    }

    #[test]
    fn slugify_matches_ts() {
        assert_eq!(slugify("Fix the Login Bug!"), "fix-the-login-bug");
        assert_eq!(slugify("--a__b--"), "a-b");
        assert_eq!(slugify("feature/x"), "feature-x");
        let long = "word ".repeat(20);
        let s = slugify(&long);
        assert!(s.len() <= MAX_SLUG_LENGTH && !s.ends_with('-'));
        assert!(normalize_slug("!!!").is_err());
        let n = name_id();
        assert!(normalize_slug(&n).is_ok(), "{n}");
    }

    #[tokio::test]
    async fn branch_off_creates_worktree_with_metadata() {
        let repo = temp_repo();
        let home = temp_dir();
        let ctx = Ctx::for_home(home.clone());
        let req = Request {
            cwd: repo.display().to_string(),
            worktree_slug: Some("My Feature".into()),
            ..Default::default()
        };
        let created = create(&req, &ctx).await.unwrap();
        assert_eq!(created.branch_name, "my-feature");
        assert!(created.worktree_path.ends_with("/my-feature"));
        assert_eq!(head_branch(Path::new(&created.worktree_path)), "my-feature");
        let meta = git::read_worktree_metadata(Path::new(&created.worktree_path)).unwrap();
        assert_eq!(meta["baseRefName"], "main");
        assert_eq!(meta["baseRef"], "refs/heads/main");
        assert_eq!(
            meta["changeRequestLookupTarget"]["localBranchName"],
            "my-feature"
        );
        // A second create with the same slug gets fresh branch and path names.
        let again = create(&req, &ctx).await.unwrap();
        assert_eq!(again.branch_name, "my-feature-1");
        assert!(again.worktree_path.ends_with("/my-feature-1"));
        mark_auto_name_pending(Path::new(&again.worktree_path), "my-feature-1").unwrap();
        mark_auto_name_attempted(Path::new(&again.worktree_path));
        let meta = git::read_worktree_metadata(Path::new(&again.worktree_path)).unwrap();
        assert_eq!(meta["firstAgentBranchAutoName"]["status"], "attempted");
        rollback(&created.repo_root, &created.worktree_path).await;
        assert!(!Path::new(&created.worktree_path).exists());
    }

    #[tokio::test]
    async fn checkout_branch_and_errors() {
        let repo = temp_repo();
        sh(&repo, &["branch", "topic"]);
        let ctx = Ctx::for_home(temp_dir());
        let req = Request {
            cwd: repo.display().to_string(),
            action: Some("checkout".into()),
            ref_name: Some("topic".into()),
            ..Default::default()
        };
        let created = create(&req, &ctx).await.unwrap();
        assert_eq!(created.branch_name, "topic");
        assert_eq!(created.source.base_branch(), None);
        let missing = Request {
            ref_name: Some("nope".into()),
            ..req.clone()
        };
        assert_eq!(
            create(&missing, &ctx).await.unwrap_err().code,
            "unknown_branch"
        );
        let no_target = Request {
            ref_name: None,
            ..req
        };
        assert_eq!(
            create(&no_target, &ctx).await.unwrap_err().code,
            "missing_checkout_target"
        );
    }
}
