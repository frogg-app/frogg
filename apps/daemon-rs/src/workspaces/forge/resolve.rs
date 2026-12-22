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
//! forge". A `gh` hit is GitHub Enterprise (every `gh` call then carries
//! `GH_HOST`); a `tea` hit is Gitea or Forgejo, told apart by the authenticated
//! `tea api -i /api/forgejo/v1/version` probe (`detectGiteaFamilySoftware`).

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
    Forgejo,
    Codeberg,
}

impl ForgeId {
    pub fn id(self) -> &'static str {
        match self {
            ForgeId::GitHub => "github",
            ForgeId::GitLab => "gitlab",
            ForgeId::Gitea => "gitea",
            ForgeId::Forgejo => "forgejo",
            ForgeId::Codeberg => "codeberg",
        }
    }
    /// `getForgeDefinitionOrNeutral(id).displayName`.
    pub fn display_name(self) -> &'static str {
        match self {
            ForgeId::GitHub => "GitHub",
            ForgeId::GitLab => "GitLab",
            ForgeId::Gitea => "Gitea",
            ForgeId::Forgejo => "Forgejo",
            ForgeId::Codeberg => "Codeberg",
        }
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
    /// Not decidable synchronously (probe pending) or no forge recognised.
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

/// [`resolve_sync`], waiting for the probe of a host not seen before (`resolve` in TS).
pub async fn resolve(cwd: &Path) -> Resolution {
    let first = resolve_sync(cwd);
    if first != Resolution::Unknown {
        return first;
    }
    let url = origin_url_sync(cwd);
    let Some((host, _)) = url.as_deref().and_then(remote_host_and_path) else {
        return first;
    };
    // `ssh -G`, the logins, then the Gitea family check.
    let deadline = Instant::now() + PROBE_TIMEOUT * 3;
    let probing = || in_flight().lock().unwrap().contains(&host);
    while probing() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    resolve_sync(cwd)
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
    let bins = (
        super::gh_bin(),
        super::gitlab::glab_bin(),
        super::gitea::tea_bin(),
    );
    probe_resolved(resolved, &bins).await
}

async fn probe_resolved(
    resolved: String,
    (gh_bin, glab_bin, tea_bin): &(String, String, String),
) -> Option<(ForgeId, String)> {
    let auth_args = ["auth", "status", "--hostname", resolved.as_str()];
    let (gh, glab, tea) = tokio::join!(
        run_ok(gh_bin, &auth_args),
        run_ok(glab_bin, &auth_args),
        run_ok(tea_bin, &["login", "list", "-o", "json"]),
    );
    let tea_login = tea.and_then(|out| tea_login_for_host(&out, &resolved));
    // Exactly one adapter may recognise the host (`ForgeRegistry.probeHost`).
    let forge = match (gh.is_some(), glab.is_some(), tea_login) {
        (true, false, None) => ForgeId::GitHub,
        (false, true, None) => ForgeId::GitLab,
        (false, false, Some(login)) => gitea_family(tea_bin, &login).await,
        _ => return None,
    };
    Some((forge, resolved))
}

/// `findTeaLoginNameForHost`: the tea login whose ssh host, name or URL host is `host`.
pub fn tea_login_for_host(stdout: &str, host: &str) -> Option<String> {
    let logins: Vec<serde_json::Value> = serde_json::from_str(stdout).ok()?;
    let target = host.to_ascii_lowercase();
    logins.iter().find_map(|login| {
        let name = login.get("name")?.as_str()?;
        let s = |k: &str| login.get(k).and_then(|v| v.as_str()).map(str::to_string);
        let url_host = s("url").and_then(|u| {
            let rest = u.split_once("://")?.1;
            let authority = rest.split(['/', '?', '#']).next()?;
            let host_port = authority.rsplit('@').next()?;
            Some(host_port.split(':').next()?.to_string())
        });
        [s("ssh_host"), Some(name.to_string()), url_host]
            .into_iter()
            .flatten()
            .any(|c| c.to_ascii_lowercase() == target)
            .then(|| name.to_string())
    })
}

/// The first HTTP status line in a `tea api -i` dump.
fn http_status(dump: &str) -> Option<u16> {
    dump.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("HTTP/")?;
        let mut parts = rest.split_whitespace();
        let version = parts.next()?;
        if !version.chars().next()?.is_ascii_digit() {
            return None;
        }
        let code = parts.next()?;
        (code.len() == 3).then(|| code.parse().ok()).flatten()
    })
}

/// `detectGiteaFamilySoftware`: Forgejo only when its version namespace answers 2xx;
/// a 404 or an inconclusive probe keeps the Gitea default.
async fn gitea_family(tea_bin: &str, login: &str) -> ForgeId {
    let mut cmd = tokio::process::Command::new(tea_bin);
    cmd.args(["api", "--login", login, "-i", "/api/forgejo/v1/version"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(PROBE_TIMEOUT, cmd.output()).await else {
        return ForgeId::Gitea;
    };
    let status = http_status(&String::from_utf8_lossy(&out.stderr))
        .or_else(|| http_status(&String::from_utf8_lossy(&out.stdout)));
    match status {
        Some(s) if (200..300).contains(&s) => ForgeId::Forgejo,
        _ => ForgeId::Gitea,
    }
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
    fn tea_logins_and_status_lines() {
        let logins = r#"[{"name":"work","url":"https://git.acme.io:3000","ssh_host":""},
            {"name":"cb","url":"https://codeberg.org","ssh_host":"codeberg.org"}]"#;
        assert_eq!(
            tea_login_for_host(logins, "git.acme.io").as_deref(),
            Some("work")
        );
        assert_eq!(tea_login_for_host(logins, "WORK").as_deref(), Some("work"));
        assert_eq!(tea_login_for_host(logins, "other.io"), None);
        assert_eq!(tea_login_for_host("nope", "x"), None);
        assert_eq!(http_status("HTTP/1.1 404 Not Found\nx: y"), Some(404));
        assert_eq!(http_status("{}\nHTTP/2 200 OK"), Some(200));
        assert_eq!(http_status("{\"version\":\"1\"}"), None);
    }

    #[tokio::test]
    async fn probe_tells_ghes_and_forgejo_apart() {
        let dir = crate::workspaces::testutil::temp_dir();
        let script = |name: &str, body: &str| {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p.to_string_lossy().to_string()
        };
        let gh = script("gh", r#"[ "$4" = ghes.acme.io ] && exit 0; exit 1"#);
        let glab = script("glab", "exit 1");
        let tea = script(
            "tea",
            r#"case "$1" in
login) echo '[{"name":"fj","url":"https://fj.acme.io"},{"name":"gt","url":"https://gt.acme.io"}]';;
api) [ "$3" = fj ] && echo 'HTTP/1.1 200 OK' >&2 || echo 'HTTP/1.1 404 Not Found' >&2;;
esac"#,
        );
        let bins = (gh, glab, tea);
        let probe = |h: &str| probe_resolved(h.to_string(), &bins);
        assert_eq!(
            probe("ghes.acme.io").await,
            Some((ForgeId::GitHub, "ghes.acme.io".into()))
        );
        assert_eq!(
            probe("fj.acme.io").await,
            Some((ForgeId::Forgejo, "fj.acme.io".into()))
        );
        assert_eq!(
            probe("gt.acme.io").await,
            Some((ForgeId::Gitea, "gt.acme.io".into()))
        );
        assert_eq!(probe("none.acme.io").await, None);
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
