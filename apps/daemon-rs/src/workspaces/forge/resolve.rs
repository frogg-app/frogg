//! Which forge serves a checkout, ported from `services/forge-resolver.ts` and
//! `services/forge-registry.ts`.
//!
//! `claims` must answer synchronously, so resolution here is: the origin URL from
//! the git config file, the manifest's cloud hosts, then a per-host cache filled
//! by a background probe. A host the cache has not seen yet is not claimed (Node
//! answers it) and a probe is started, so later requests for that host can be
//! served natively once the probe lands.
//!
//! The probe mirrors TS: an `ssh -G` alias lookup for scp/ssh remotes, then the
//! cloud-host match, then `gh auth status --hostname` / `glab auth status
//! --hostname` / a `tea` login for the host, all at once; two matches mean "no
//! forge". Only GitLab is ever cached as natively servable from a probe: GitHub
//! Enterprise and the self-hosted Gitea family (whose Gitea-vs-Forgejo split
//! needs the authenticated version probe) stay with Node.

use super::{origin_url_sync, remote_host_and_path};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const NEGATIVE_PROBE_TTL: Duration = Duration::from_millis(60_000);
const PROBE_TIMEOUT: Duration = Duration::from_millis(5_000);

/// The registered forge ids the Rust side can serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForgeId {
    GitHub,
    GitLab,
    Gitea,
    Codeberg,
}

impl ForgeId {
    pub fn id(self) -> &'static str {
        match self {
            ForgeId::GitHub => "github",
            ForgeId::GitLab => "gitlab",
            ForgeId::Gitea => "gitea",
            ForgeId::Codeberg => "codeberg",
        }
    }
    /// `getForgeDefinitionOrNeutral(id).displayName`.
    pub fn display_name(self) -> &'static str {
        match self {
            ForgeId::GitHub => "GitHub",
            ForgeId::GitLab => "GitLab",
            ForgeId::Gitea => "Gitea",
            ForgeId::Codeberg => "Codeberg",
        }
    }
    pub fn is_gitea_family(self) -> bool {
        matches!(self, ForgeId::Gitea | ForgeId::Codeberg)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub forge: ForgeId,
    /// The host the forge lives on (the `ssh -G` HostName for an alias).
    pub host: String,
    /// The origin URL as configured.
    pub remote_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// No `origin` (TS: `resolve` → null, authState `no_remote`).
    NoRemote,
    Known(Resolved),
    /// Not decidable synchronously, or a forge Node keeps (GHES, self-hosted Gitea).
    Unknown,
}

/// `matchesCloudHost` over the manifest's `cloudHosts`.
pub fn forge_for_cloud_host(host: &str) -> Option<ForgeId> {
    match host {
        "github.com" | "ssh.github.com" => Some(ForgeId::GitHub),
        "gitlab.com" => Some(ForgeId::GitLab),
        "gitea.com" => Some(ForgeId::Gitea),
        "codeberg.org" => Some(ForgeId::Codeberg),
        _ => None,
    }
}

#[derive(Clone)]
struct Probed {
    /// Some((forge, resolved host)) when natively servable.
    hit: Option<(ForgeId, String)>,
    expires: Option<Instant>,
}

fn cache() -> &'static Mutex<HashMap<String, Probed>> {
    static C: OnceLock<Mutex<HashMap<String, Probed>>> = OnceLock::new();
    C.get_or_init(Default::default)
}
fn in_flight() -> &'static Mutex<std::collections::HashSet<String>> {
    static C: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn read_fresh(host: &str) -> Option<Probed> {
    let mut c = cache().lock().unwrap();
    let entry = c.get(host)?.clone();
    if entry.expires.is_some_and(|e| Instant::now() >= e) {
        c.remove(host);
        return None;
    }
    Some(entry)
}

/// Test seam: seed the probe cache.
#[cfg(test)]
pub fn remember(host: &str, hit: Option<(ForgeId, &str)>) {
    cache().lock().unwrap().insert(
        host.to_string(),
        Probed {
            hit: hit.map(|(f, h)| (f, h.to_string())),
            expires: None,
        },
    );
}

/// Resolve from an origin URL without spawning anything.
pub fn resolve_url(url: &str) -> Resolution {
    let Some((host, _)) = remote_host_and_path(url) else {
        return Resolution::Unknown;
    };
    if let Some(forge) = forge_for_cloud_host(&host) {
        return Resolution::Known(Resolved {
            forge,
            host,
            remote_url: url.to_string(),
        });
    }
    match read_fresh(&host) {
        Some(Probed {
            hit: Some((forge, resolved)),
            ..
        }) => Resolution::Known(Resolved {
            forge,
            host: resolved,
            remote_url: url.to_string(),
        }),
        Some(_) => Resolution::Unknown,
        None => {
            start_probe(url, &host);
            Resolution::Unknown
        }
    }
}

pub fn resolve_sync(cwd: &Path) -> Resolution {
    match origin_url_sync(cwd) {
        None => {
            // A checkout with no git dir at all is not ours to judge.
            if super::ci::has_git_dir(cwd) {
                Resolution::NoRemote
            } else {
                Resolution::Unknown
            }
        }
        Some(url) => resolve_url(&url),
    }
}

fn start_probe(url: &str, host: &str) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if !in_flight().lock().unwrap().insert(host.to_string()) {
        return;
    }
    let ssh = !url.contains("://") || url.to_ascii_lowercase().starts_with("ssh://");
    let host = host.to_string();
    handle.spawn(async move {
        let hit = probe(&host, ssh).await;
        cache().lock().unwrap().insert(
            host.clone(),
            Probed {
                expires: hit.is_none().then(|| Instant::now() + NEGATIVE_PROBE_TTL),
                hit,
            },
        );
        in_flight().lock().unwrap().remove(&host);
    });
}

async fn run_ok(bin: &str, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

/// `parseSshHostname` over `ssh -G` output.
pub fn parse_ssh_hostname(stdout: &str) -> Option<String> {
    stdout.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let key = parts.next()?;
        if !key.eq_ignore_ascii_case("hostname") {
            return None;
        }
        let v = parts
            .next()?
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        (!v.is_empty()).then_some(v)
    })
}

async fn probe(host: &str, ssh: bool) -> Option<(ForgeId, String)> {
    let mut resolved = host.to_string();
    if ssh {
        if let Some(out) = run_ok("ssh", &["-G", host]).await {
            if let Some(h) = parse_ssh_hostname(&out) {
                resolved = h;
            }
        }
        if let Some(forge) = forge_for_cloud_host(&resolved) {
            return Some((forge, resolved));
        }
    }
    let gh_bin = super::gh_bin();
    let auth_args = ["auth", "status", "--hostname", resolved.as_str()];
    let (gh, glab, tea) = tokio::join!(
        run_ok(&gh_bin, &auth_args),
        run_ok("glab", &auth_args),
        run_ok("tea", &["login", "list", "-o", "json"]),
    );
    let tea_has_login = tea.is_some_and(|out| out.contains(&resolved));
    // Exactly one adapter may recognise the host; only GitLab is native.
    (glab.is_some() && gh.is_none() && !tea_has_login).then_some((ForgeId::GitLab, resolved))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_hosts_and_cache() {
        assert_eq!(forge_for_cloud_host("gitlab.com"), Some(ForgeId::GitLab));
        assert_eq!(
            forge_for_cloud_host("codeberg.org"),
            Some(ForgeId::Codeberg)
        );
        assert_eq!(forge_for_cloud_host("example.com"), None);
        match resolve_url("git@gitea.com:o/r.git") {
            Resolution::Known(r) => {
                assert_eq!((r.forge, r.host.as_str()), (ForgeId::Gitea, "gitea.com"))
            }
            other => panic!("{other:?}"),
        }
        remember("gl-work", Some((ForgeId::GitLab, "gitlab.example.com")));
        match resolve_url("git@gl-work:grp/proj.git") {
            Resolution::Known(r) => assert_eq!(r.host, "gitlab.example.com"),
            other => panic!("{other:?}"),
        }
        remember("ghes.example.com", None);
        assert_eq!(
            resolve_url("https://ghes.example.com/o/r"),
            Resolution::Unknown
        );
    }

    #[test]
    fn ssh_hostname_parsing() {
        assert_eq!(
            parse_ssh_hostname("user git\nhostname GitLab.Example.com\nport 22\n"),
            Some("gitlab.example.com".into())
        );
        assert_eq!(parse_ssh_hostname("user git\n"), None);
    }
}
