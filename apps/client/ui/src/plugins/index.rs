//! Repo index and manifest checks for client plugins (protocol `plugins/repo-index.ts`,
//! `plugins/manifest.ts`). Pure, so the whole install check is unit-tested natively.

use std::cmp::Ordering;

use serde_json::Value;

use super::Error;

/// Plugin API versions this client runs (protocol `SUPPORTED_PLUGIN_API_VERSIONS`).
pub const SUPPORTED_API: [u64; 2] = [1, 2];

/// Protocol `PLUGIN_CAPABILITIES`; versions declaring anything else are dropped.
pub const CAPABILITIES: [&str; 19] = [
    "network",
    "filesystem.workspace",
    "process.spawn",
    "agent.read",
    "agent.write",
    "settings.store",
    "ui.contribute",
    "rpc",
    "ui.view",
    "media.microphone",
    "media.audio",
    "composer",
    "speech",
    "agent.manage",
    "agent.permissions",
    "workspaces.read",
    "todos.read",
    "todos.write",
    "ui.external",
];

/// Frogg's official repository; only its public key is trusted without a host.
pub const OFFICIAL_REPO_URL: &str = "https://frogg-app.github.io/frogg-plugins/index.json";
pub const OFFICIAL_REPO_NAME: &str = "Frogg plugins";
pub const OFFICIAL_REPO_KEY: &str = "6NkzNDGG54fvBJE/dDlQGmPD2ZZRiA9bKo6alMU+2H4=";

#[derive(Debug, Clone, PartialEq)]
pub struct IndexVersion {
    pub version: String,
    pub api_version: u64,
    pub scope: String,
    pub capabilities: Vec<String>,
    pub tarball: String,
    pub sha256: String,
    pub name: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexEntry {
    pub id: String,
    pub category: Option<String>,
    pub versions: Vec<IndexVersion>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Index {
    pub name: String,
    pub plugins: Vec<IndexEntry>,
}

/// Plugin id: `^[a-z0-9]+(\.[a-z0-9-]+)+$`, at most 128 chars.
pub fn valid_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 128 {
        return false;
    }
    let mut parts = id.split('.');
    let first = parts.next().unwrap_or_default();
    if first.is_empty()
        || !first
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return false;
    }
    let mut rest = 0;
    for p in parts {
        rest += 1;
        if p.is_empty()
            || !p
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return false;
        }
    }
    rest > 0
}

/// Contribution id: `^[a-z0-9][a-z0-9_.-]*$`, at most 64 chars.
pub fn valid_contribution_id(id: &str) -> bool {
    let b = id.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'.' | b'-')
        })
}

struct Semver<'a> {
    core: [u64; 3],
    pre: Option<&'a str>,
}

fn parse_semver(v: &str) -> Option<Semver<'_>> {
    if v.len() > 64 {
        return None;
    }
    let v = v.split_once('+').map_or(v, |(a, _)| a);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p)),
        Some(_) => return None,
        None => (v, None),
    };
    let mut nums = [0u64; 3];
    let mut it = core.split('.');
    for n in &mut nums {
        let part = it.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    if it.next().is_some() {
        return None;
    }
    if let Some(p) = pre {
        if !p
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return None;
        }
    }
    Some(Semver { core: nums, pre })
}

pub fn valid_version(v: &str) -> bool {
    parse_semver(v).is_some()
}

/// Semver order; prereleases sort below their release, numerically where they are numbers.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (Some(pa), Some(pb)) = (parse_semver(a), parse_semver(b)) else {
        return a.cmp(b);
    };
    pa.core.cmp(&pb.core).then_with(|| match (pa.pre, pb.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => {
            let mut xs = x.split('.');
            let mut ys = y.split('.');
            loop {
                match (xs.next(), ys.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(p), Some(q)) => {
                        let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                            (Ok(m), Ok(n)) => m.cmp(&n),
                            _ => p.cmp(q),
                        };
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                }
            }
        }
    })
}

fn str_field(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(str::to_owned)
}

fn parse_version(v: &Value) -> Option<IndexVersion> {
    let version = v["version"].as_str().filter(|s| valid_version(s))?;
    let api_version = v["apiVersion"].as_u64().filter(|n| *n > 0)?;
    let scope = v["scope"]
        .as_str()
        .filter(|s| matches!(*s, "daemon" | "client" | "hybrid" | "build"))?;
    let mut capabilities = Vec::new();
    for c in v["capabilities"].as_array()? {
        let c = c.as_str().filter(|c| CAPABILITIES.contains(c))?;
        capabilities.push(c.to_owned());
    }
    let tarball = v["tarball"]
        .as_str()
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))?;
    let sha256 = v["sha256"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))?;
    Some(IndexVersion {
        version: version.to_owned(),
        api_version,
        scope: scope.to_owned(),
        capabilities,
        tarball: tarball.to_owned(),
        sha256: sha256.to_owned(),
        name: str_field(v, "name"),
        description: str_field(v, "description"),
    })
}

/// Parses an index keeping what this build understands (protocol `parsePluginIndexTolerant`):
/// invalid versions and plugins left with none are dropped; `None` when the header is malformed.
pub fn parse_index(raw: &Value) -> Option<Index> {
    if raw["schemaVersion"].as_u64() != Some(1) || !raw["generatedAt"].is_string() {
        return None;
    }
    let name = raw["name"]
        .as_str()
        .filter(|n| !n.is_empty() && n.chars().count() <= 120)?;
    let mut plugins: Vec<IndexEntry> = Vec::new();
    for e in raw["plugins"].as_array()? {
        let Some(id) = e["id"].as_str().filter(|id| valid_id(id)) else {
            continue;
        };
        if plugins.iter().any(|p| p.id == id) {
            continue;
        }
        let mut versions: Vec<IndexVersion> = Vec::new();
        for v in e["versions"].as_array().into_iter().flatten() {
            if let Some(v) = parse_version(v) {
                if !versions.iter().any(|x| x.version == v.version) {
                    versions.push(v);
                }
            }
        }
        if versions.is_empty() {
            continue;
        }
        plugins.push(IndexEntry {
            id: id.to_owned(),
            category: e["category"]
                .as_str()
                .filter(|c| c.chars().count() <= 64)
                .map(str::to_owned),
            versions,
        });
    }
    Some(Index {
        name: name.to_owned(),
        plugins,
    })
}

/// `…/index.json` → `…/index.v2.json` (every API version); `None` for other URLs.
pub fn v2_url(index_url: &str) -> Option<String> {
    let (path, query) = match index_url.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (index_url, None),
    };
    let base = path.strip_suffix("index.json")?;
    if !base.ends_with('/') {
        return None;
    }
    Some(match query {
        Some(q) => format!("{base}index.v2.json?{q}"),
        None => format!("{base}index.v2.json"),
    })
}

/// The version to install: `exact` when given, else the highest release. `supported_only`
/// skips API versions this client cannot run.
pub fn pick_version<'a>(
    versions: &'a [IndexVersion],
    exact: Option<&str>,
    supported_only: bool,
) -> Option<&'a IndexVersion> {
    versions
        .iter()
        .filter(|v| match exact {
            Some(e) => v.version == e,
            None => parse_semver(&v.version).is_some_and(|s| s.pre.is_none()),
        })
        .filter(|v| !supported_only || SUPPORTED_API.contains(&v.api_version))
        .max_by(|a, b| compare_versions(&a.version, &b.version))
}

/// The version of `id` to install from `index`, or why there is none.
pub fn resolve_version<'a>(
    index: &'a Index,
    id: &str,
    exact: Option<&str>,
) -> Result<&'a IndexVersion, Error> {
    let entry = index
        .plugins
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| Error::new("not_found", format!("{id} is not in {}", index.name)))?;
    if let Some(v) = pick_version(&entry.versions, exact, true) {
        return Ok(v);
    }
    if let Some(v) = pick_version(&entry.versions, exact, false) {
        return Err(Error::new(
            "incompatible",
            format!("{id} {} needs plugin API v{}", v.version, v.api_version),
        ));
    }
    Err(Error::new(
        "not_found",
        format!("No version of {id} matches {}", exact.unwrap_or("latest")),
    ))
}

/// A tar/manifest-relative path that stays inside the plugin.
pub fn safe_relative_path(p: &str) -> bool {
    if p.is_empty() || p.contains('\0') || p.contains('\\') || p.starts_with('/') {
        return false;
    }
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return false;
    }
    let segs: Vec<&str> = p
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    !segs.is_empty() && !segs.contains(&"..")
}

/// The manifest fields the client runtime relies on, checked like the protocol schema.
pub fn check_manifest(m: &Value) -> Result<(), Error> {
    let bad = |why: &str| {
        Err(Error::new(
            "manifest_mismatch",
            format!("frogg-plugin.json is invalid: {why}"),
        ))
    };
    if !m["id"].as_str().is_some_and(valid_id) {
        return bad("id");
    }
    if !m["name"]
        .as_str()
        .is_some_and(|n| !n.is_empty() && n.chars().count() <= 80)
    {
        return bad("name");
    }
    if !m["version"].as_str().is_some_and(valid_version) {
        return bad("version");
    }
    let Some(api) = m["apiVersion"].as_u64().filter(|n| *n > 0) else {
        return bad("apiVersion");
    };
    let Some(scope) = m["scope"]
        .as_str()
        .filter(|s| matches!(*s, "daemon" | "client" | "hybrid" | "build"))
    else {
        return bad("scope");
    };
    let Some(caps) = m["capabilities"].as_array() else {
        return bad("capabilities");
    };
    let mut seen: Vec<&str> = Vec::new();
    for c in caps {
        match c.as_str() {
            Some(c) if CAPABILITIES.contains(&c) && !seen.contains(&c) => seen.push(c),
            _ => return bad("capabilities"),
        }
    }
    if scope != "client" && scope != "hybrid" {
        return Err(Error::new(
            "invalid_request",
            format!(
                "{} has no client half",
                m["id"].as_str().unwrap_or_default()
            ),
        ));
    }
    if !SUPPORTED_API.contains(&api) {
        return Err(Error::new(
            "incompatible",
            format!(
                "{} needs plugin API v{api}",
                m["id"].as_str().unwrap_or_default()
            ),
        ));
    }
    match m["entry"]["client"].as_str() {
        Some(p) if p.len() <= 256 && safe_relative_path(p.trim_start_matches("./")) => {}
        _ => return bad("entry.client"),
    }
    let mut ids: Vec<&str> = Vec::new();
    for v in m["contributes"]["views"].as_array().into_iter().flatten() {
        match v["id"].as_str() {
            Some(id)
                if valid_contribution_id(id) && !ids.contains(&id) && v["title"].is_string() =>
            {
                ids.push(id)
            }
            _ => return bad("contributes.views"),
        }
    }
    Ok(())
}

/// What differs between a tarball's manifest and its signed index entry.
pub fn manifest_mismatches(m: &Value, id: &str, v: &IndexVersion) -> Vec<String> {
    let mut out = Vec::new();
    let mid = m["id"].as_str().unwrap_or_default();
    if mid != id {
        out.push(format!("id {mid} != {id}"));
    }
    let mv = m["version"].as_str().unwrap_or_default();
    if mv != v.version {
        out.push(format!("version {mv} != {}", v.version));
    }
    let ms = m["scope"].as_str().unwrap_or_default();
    if ms != v.scope {
        out.push(format!("scope {ms} != {}", v.scope));
    }
    let mut a: Vec<&str> = m["capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut b: Vec<&str> = v.capabilities.iter().map(String::as_str).collect();
    a.sort_unstable();
    b.sort_unstable();
    if a != b {
        out.push(format!(
            "capabilities [{}] != [{}]",
            a.join(","),
            b.join(",")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ver(v: &str, api: u64) -> Value {
        json!({"version": v, "apiVersion": api, "scope": "client", "capabilities": ["rpc"],
               "tarball": "https://x/p.tgz", "sha256": "a".repeat(64)})
    }

    #[test]
    fn ids_and_versions() {
        assert!(valid_id("acme.hello"));
        assert!(valid_id("a1.b-c.d"));
        assert!(!valid_id("acme"));
        assert!(!valid_id("Acme.x"));
        assert!(!valid_id("acme..x"));
        assert!(!valid_id("-a.b"));
        assert!(valid_version("1.2.3-beta.1+b"));
        assert!(!valid_version("1.2"));
        assert!(!valid_version("1.2.x"));
        assert_eq!(compare_versions("1.10.0", "1.9.0"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.0.0-beta.2", "1.0.0-beta.10"),
            Ordering::Less
        );
        assert_eq!(compare_versions("1.0.0", "1.0.0-rc.1"), Ordering::Greater);
    }

    #[test]
    fn tolerant_index_drops_what_it_cannot_read() {
        let raw = json!({"schemaVersion": 1, "name": "R", "generatedAt": "t", "plugins": [
            {"id": "acme.a", "versions": [ver("1.0.0", 1), ver("1.0.0", 1), {"version": "2.0.0"}]},
            {"id": "acme.a", "versions": [ver("9.0.0", 1)]},
            {"id": "bad", "versions": [ver("1.0.0", 1)]},
            {"id": "acme.b", "versions": [{"version": "1.0.0", "apiVersion": 1, "scope": "client",
              "capabilities": ["future.cap"], "tarball": "https://x", "sha256": "a".repeat(64)}]}
        ]});
        let idx = parse_index(&raw).unwrap();
        assert_eq!(idx.plugins.len(), 1);
        assert_eq!(idx.plugins[0].versions.len(), 1);
        assert!(parse_index(&json!({"schemaVersion": 2})).is_none());
    }

    #[test]
    fn picks_and_resolves() {
        let raw = json!({"schemaVersion": 1, "name": "R", "generatedAt": "t", "plugins": [
            {"id": "acme.a", "versions": [ver("1.0.0", 1), ver("1.2.0", 2), ver("2.0.0-beta.1", 1), ver("3.0.0", 9)]}
        ]});
        let idx = parse_index(&raw).unwrap();
        assert_eq!(
            resolve_version(&idx, "acme.a", None).unwrap().version,
            "1.2.0"
        );
        assert_eq!(
            resolve_version(&idx, "acme.a", Some("2.0.0-beta.1"))
                .unwrap()
                .version,
            "2.0.0-beta.1"
        );
        assert_eq!(
            resolve_version(&idx, "acme.a", Some("3.0.0"))
                .unwrap_err()
                .code,
            "incompatible"
        );
        assert_eq!(
            resolve_version(&idx, "acme.a", Some("4.0.0"))
                .unwrap_err()
                .code,
            "not_found"
        );
        assert_eq!(
            resolve_version(&idx, "acme.z", None).unwrap_err().code,
            "not_found"
        );
    }

    #[test]
    fn v2_urls() {
        assert_eq!(
            v2_url("https://h/r/index.json").as_deref(),
            Some("https://h/r/index.v2.json")
        );
        assert_eq!(
            v2_url("https://h/index.json?x=1").as_deref(),
            Some("https://h/index.v2.json?x=1")
        );
        assert_eq!(v2_url("https://h/myindex.json"), None);
        assert_eq!(v2_url("https://h/plugins.json"), None);
    }

    #[test]
    fn paths() {
        assert!(safe_relative_path("dist/client.js"));
        assert!(!safe_relative_path("../x"));
        assert!(!safe_relative_path("/etc/x"));
        assert!(!safe_relative_path("C:/x"));
        assert!(!safe_relative_path("a\\b"));
        assert!(!safe_relative_path("./"));
    }

    #[test]
    fn manifest_checks_and_mismatches() {
        let m = json!({"id": "acme.a", "name": "A", "version": "1.0.0", "apiVersion": 1,
            "scope": "client", "capabilities": ["rpc", "ui.view"], "entry": {"client": "./c.js"},
            "contributes": {"views": [{"id": "main", "title": "Main"}]}});
        check_manifest(&m).unwrap();
        let mut daemon = m.clone();
        daemon["scope"] = json!("daemon");
        assert_eq!(check_manifest(&daemon).unwrap_err().code, "invalid_request");
        let mut esc = m.clone();
        esc["entry"]["client"] = json!("../c.js");
        assert_eq!(check_manifest(&esc).unwrap_err().code, "manifest_mismatch");
        let mut dup = m.clone();
        dup["capabilities"] = json!(["rpc", "rpc"]);
        assert!(check_manifest(&dup).is_err());
        let mut api = m.clone();
        api["apiVersion"] = json!(7);
        assert_eq!(check_manifest(&api).unwrap_err().code, "incompatible");
        let v = parse_version(&ver("1.0.0", 1)).unwrap();
        let problems = manifest_mismatches(&m, "acme.a", &v);
        assert_eq!(
            problems,
            vec!["capabilities [rpc,ui.view] != [rpc]".to_owned()]
        );
        assert!(manifest_mismatches(&m, "acme.b", &v)[0].starts_with("id "));
    }
}
