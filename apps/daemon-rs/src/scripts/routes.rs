//! Port of the hostname and route half of `server/service-proxy.ts`: service
//! labels, local/public hostnames, proxy URL projection and the route registry
//! that classifies a request's `Host` header.

use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

const MAX_DNS_LABEL_LENGTH: usize = 63;
const HASH_SUFFIX_LENGTH: usize = 8;

/// `normalizeHostHeader`: trim, lowercase, drop a trailing `:port`.
pub fn normalize_host_header(host: &str) -> String {
    let host = host.trim().to_lowercase();
    match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            name.to_string()
        }
        _ => host,
    }
}

/// `toHostnameLabel`: NFKD, strip combining marks, collapse non-`[a-z0-9]` runs to `-`.
fn to_hostname_label(value: &str) -> String {
    let lowered: String = value
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    let mut out = String::new();
    let mut dash = false;
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

fn cap_dns_label(label: String) -> String {
    if label.len() <= MAX_DNS_LABEL_LENGTH {
        return label;
    }
    let digest = Sha256::digest(label.as_bytes());
    let suffix: String = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..HASH_SUFFIX_LENGTH]
        .to_string();
    // Labels are ASCII by construction, so byte slicing is char slicing.
    let max_prefix = MAX_DNS_LABEL_LENGTH - suffix.len() - 2;
    let prefix = label[..max_prefix].trim_end_matches('-');
    let prefix = if prefix.is_empty() { "svc" } else { prefix };
    format!("{prefix}--{suffix}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceIdentity {
    pub project_slug: String,
    pub branch_name: Option<String>,
    pub script_name: String,
}

/// `buildServiceProxyLabel`; the default branch (none, `main`, `master`) is omitted.
pub fn service_label(id: &ServiceIdentity) -> String {
    let mut labels = vec![to_hostname_label(&id.script_name)];
    if let Some(branch) = id
        .branch_name
        .as_deref()
        .filter(|b| *b != "main" && *b != "master")
    {
        labels.push(to_hostname_label(branch));
    }
    labels.push(to_hostname_label(&id.project_slug));
    cap_dns_label(labels.join("--"))
}

pub fn local_hostname(id: &ServiceIdentity) -> String {
    format!("{}.localhost", service_label(id))
}

/// Splits `scheme://host[:port]/...` into (scheme, lowercased host, port).
fn parse_base(url: &str) -> Option<(String, String, Option<String>)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p.to_string())),
        _ => (authority, None),
    };
    if host.is_empty() {
        return None;
    }
    let scheme = scheme.to_lowercase();
    // WHATWG URL drops the scheme's default port.
    let port = port.filter(|p| {
        !p.is_empty()
            && !matches!(
                (scheme.as_str(), p.as_str()),
                ("http", "80") | ("https", "443")
            )
    });
    Some((scheme, host.to_lowercase(), port))
}

pub fn public_hostname(id: &ServiceIdentity, public_base_url: &str) -> Option<String> {
    let (_, host, _) = parse_base(public_base_url)?;
    Some(format!("{}.{host}", service_label(id)))
}

pub fn public_url(hostname: &str, public_base_url: &str) -> Option<String> {
    let (scheme, _, port) = parse_base(public_base_url)?;
    let port = port.map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{scheme}://{hostname}{port}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlProjection {
    pub local_proxy_url: Option<String>,
    pub public_proxy_url: Option<String>,
    pub proxy_url: Option<String>,
}

/// `projectServiceProxyUrls`: the public URL wins when configured.
pub fn project_urls(
    id: &ServiceIdentity,
    daemon_port: Option<u16>,
    public_base_url: Option<&str>,
) -> UrlProjection {
    let host = local_hostname(id);
    let local = daemon_port.map(|p| format!("http://{host}:{p}"));
    let public = public_base_url.and_then(|base| public_url(&public_hostname(id, base)?, base));
    UrlProjection {
        proxy_url: public.clone().or_else(|| local.clone()),
        local_proxy_url: local,
        public_proxy_url: public,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteEntry {
    pub hostname: String,
    pub public_hostname: Option<String>,
    pub public_base_url: Option<String>,
    pub port: u16,
    pub workspace_id: String,
    pub project_slug: String,
    pub script_name: String,
}

impl RouteEntry {
    fn hostnames(&self) -> impl Iterator<Item = String> + '_ {
        std::iter::once(&self.hostname)
            .chain(self.public_hostname.as_ref())
            .map(|h| normalize_host_header(h))
    }
    fn same_owner(&self, other: &RouteEntry) -> bool {
        self.workspace_id == other.workspace_id && self.script_name == other.script_name
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostClass {
    /// Not a service host: the daemon's own routes.
    Daemon,
    Registered {
        hostname: String,
        port: u16,
    },
    /// Shaped like a service host but nothing is registered: answer 502/404, never the daemon.
    KnownServiceMiss,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RouteCollision {
    pub hostname: String,
    pub script_name: String,
}

impl std::fmt::Display for RouteCollision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Another workspace is already serving \"{}\" at {}. Stop that service or run this one on a different branch to free the address.",
            self.script_name, self.hostname
        )
    }
}

/// `ServiceProxyRouteRegistry`.
#[derive(Debug, Default)]
pub struct RouteRegistry {
    routes: HashMap<String, RouteEntry>,
    aliases: HashMap<String, String>,
    configured_public_bases: HashSet<String>,
}

impl RouteRegistry {
    pub fn new(public_base_url: Option<&str>) -> Self {
        let mut registry = Self::default();
        if let Some((_, host, _)) = public_base_url.and_then(parse_base) {
            registry.configured_public_bases.insert(host);
        }
        registry
    }

    pub fn register_service(
        &mut self,
        id: &ServiceIdentity,
        workspace_id: &str,
        port: u16,
        public_base_url: Option<&str>,
    ) -> Result<RouteEntry, RouteCollision> {
        let entry = RouteEntry {
            hostname: local_hostname(id),
            public_hostname: public_base_url.and_then(|b| public_hostname(id, b)),
            public_base_url: public_base_url.map(str::to_string),
            port,
            workspace_id: workspace_id.to_string(),
            project_slug: id.project_slug.clone(),
            script_name: id.script_name.clone(),
        };
        self.register(entry.clone())?;
        Ok(entry)
    }

    pub fn register(&mut self, entry: RouteEntry) -> Result<(), RouteCollision> {
        for host in entry.hostnames() {
            let canonical = self.aliases.get(&host).cloned().unwrap_or(host.clone());
            if let Some(existing) = self.routes.get(&canonical) {
                if !existing.same_owner(&entry) {
                    return Err(RouteCollision {
                        hostname: host,
                        script_name: entry.script_name.clone(),
                    });
                }
            }
        }
        if self.routes.contains_key(&entry.hostname) {
            let previous = entry.hostname.clone();
            self.remove(&previous);
        }
        // A re-registration by the same owner under a new hostname replaces the old one.
        let stale: Vec<String> = self
            .routes
            .values()
            .filter(|r| r.same_owner(&entry))
            .map(|r| r.hostname.clone())
            .collect();
        for host in stale {
            self.remove(&host);
        }
        for alias in entry.hostnames() {
            self.aliases.insert(alias, entry.hostname.clone());
        }
        self.routes.insert(entry.hostname.clone(), entry);
        Ok(())
    }

    pub fn remove(&mut self, hostname: &str) {
        let host = normalize_host_header(hostname);
        let canonical = self.aliases.get(&host).cloned().unwrap_or(host);
        if let Some(entry) = self.routes.remove(&canonical) {
            for alias in entry.hostnames() {
                self.aliases.remove(&alias);
            }
        }
    }

    pub fn remove_service(&mut self, workspace_id: &str, script_name: &str) {
        let hosts: Vec<String> = self
            .routes
            .values()
            .filter(|r| r.workspace_id == workspace_id && r.script_name == script_name)
            .map(|r| r.hostname.clone())
            .collect();
        for host in hosts {
            self.remove(&host);
        }
    }

    pub fn remove_workspace(&mut self, workspace_id: &str) {
        let hosts: Vec<String> = self
            .routes
            .values()
            .filter(|r| r.workspace_id == workspace_id)
            .map(|r| r.hostname.clone())
            .collect();
        for host in hosts {
            self.remove(&host);
        }
    }

    pub fn for_service(&self, workspace_id: &str, script_name: &str) -> Option<&RouteEntry> {
        self.routes
            .values()
            .find(|r| r.workspace_id == workspace_id && r.script_name == script_name)
    }

    pub fn routes(&self) -> impl Iterator<Item = &RouteEntry> {
        self.routes.values()
    }

    /// `classifyHost`.
    pub fn classify(&self, host: Option<&str>) -> HostClass {
        let Some(host) = host else {
            return HostClass::Daemon;
        };
        let host = normalize_host_header(host);
        let canonical = self.aliases.get(&host).unwrap_or(&host);
        if let Some(route) = self.routes.get(canonical) {
            return HostClass::Registered {
                hostname: route.hostname.clone(),
                port: route.port,
            };
        }
        if host.ends_with(".localhost") && host.split('.').next().is_some_and(|l| l.contains("--"))
        {
            return HostClass::KnownServiceMiss;
        }
        let route_bases = self
            .routes
            .values()
            .filter_map(|r| r.public_base_url.as_deref().and_then(parse_base))
            .map(|(_, h, _)| h);
        for base in self
            .configured_public_bases
            .iter()
            .cloned()
            .chain(route_bases)
        {
            if host == base || host.ends_with(&format!(".{base}")) {
                return HostClass::KnownServiceMiss;
            }
        }
        HostClass::Daemon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(project: &str, branch: Option<&str>, script: &str) -> ServiceIdentity {
        ServiceIdentity {
            project_slug: project.into(),
            branch_name: branch.map(Into::into),
            script_name: script.into(),
        }
    }

    /// Vectors produced by the TS `buildServiceProxyLabel`.
    #[test]
    fn labels_match_the_ts_daemon() {
        assert_eq!(
            service_label(&id("frogg", Some("main"), "web")),
            "web--frogg"
        );
        assert_eq!(
            service_label(&id("My Café", Some("feature/Über-x"), "Dev Server")),
            "dev-server--feature-uber-x--my-cafe"
        );
        assert_eq!(service_label(&id("p", None, "!!!")), "untitled--p");
        assert_eq!(
            service_label(&id(
                "project-with-a-really-long-name-indeed",
                Some("feature/some-extremely-long-branch-name-here"),
                "api"
            )),
            "api--feature-some-extremely-long-branch-name-here--pr--e057d392"
        );
    }

    #[test]
    fn projects_local_and_public_urls() {
        let svc = id("frogg", Some("dev"), "web");
        let urls = project_urls(&svc, Some(6767), None);
        assert_eq!(
            urls.local_proxy_url.as_deref(),
            Some("http://web--dev--frogg.localhost:6767")
        );
        assert_eq!(urls.proxy_url, urls.local_proxy_url);
        let urls = project_urls(&svc, None, Some("https://Box.example.com:443/x"));
        assert_eq!(
            urls.public_proxy_url.as_deref(),
            Some("https://web--dev--frogg.box.example.com")
        );
        assert_eq!(urls.local_proxy_url, None);
        assert_eq!(urls.proxy_url, urls.public_proxy_url);
    }

    #[test]
    fn classifies_hosts_and_rejects_collisions() {
        let mut reg = RouteRegistry::new(Some("https://dev.example.com"));
        let entry = reg
            .register_service(
                &id("frogg", None, "web"),
                "ws1",
                4000,
                Some("https://dev.example.com"),
            )
            .unwrap();
        assert_eq!(entry.hostname, "web--frogg.localhost");
        assert_eq!(
            reg.classify(Some("WEB--frogg.localhost:6767")),
            HostClass::Registered {
                hostname: "web--frogg.localhost".into(),
                port: 4000
            }
        );
        assert_eq!(
            reg.classify(Some("web--frogg.dev.example.com")),
            HostClass::Registered {
                hostname: "web--frogg.localhost".into(),
                port: 4000
            }
        );
        assert_eq!(
            reg.classify(Some("api--frogg.localhost")),
            HostClass::KnownServiceMiss
        );
        assert_eq!(
            reg.classify(Some("other.dev.example.com")),
            HostClass::KnownServiceMiss
        );
        assert_eq!(reg.classify(Some("localhost:6767")), HostClass::Daemon);
        assert_eq!(reg.classify(None), HostClass::Daemon);

        // Same hostname from another workspace collides; the owner may re-register.
        let err = reg
            .register_service(&id("frogg", None, "web"), "ws2", 4001, None)
            .unwrap_err();
        assert!(err.to_string().contains("already serving \"web\""));
        reg.register_service(&id("frogg", None, "web"), "ws1", 4002, None)
            .unwrap();
        assert_eq!(reg.for_service("ws1", "web").unwrap().port, 4002);

        // A branch switch re-registers the owner under a new hostname, dropping the old.
        reg.register_service(&id("frogg", Some("b"), "web"), "ws1", 4002, None)
            .unwrap();
        assert_eq!(reg.routes().count(), 1);
        assert_eq!(
            reg.classify(Some("web--frogg.localhost")),
            HostClass::KnownServiceMiss
        );

        reg.remove_workspace("ws1");
        assert_eq!(reg.routes().count(), 0);
    }
}
