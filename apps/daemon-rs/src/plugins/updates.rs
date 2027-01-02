//! "Update available" for plugins this front runs, without the Node host: the repo indexes
//! (`repo-client.ts` `fetchVerifiedIndex`), the version helpers of `repo-index.ts`
//! (`comparePluginVersions`, `pluginVersionSatisfies`, `pickPluginVersion`) and
//! `PluginService.cachedUpdate`. The full entries back the catalog and installs
//! (`fetchVerifiedTarball`, `fetchRepoPublicKey`, `assertRepoUrl`).

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use super::signing::verify_index_signature;
use crate::workspaces::https;

/// `indexCacheTtlMs` default.
pub const INDEX_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_INDEX_BYTES: usize = 10 * 1024 * 1024;
/// `MAX_PLUGIN_TARBALL_BYTES`.
const MAX_TARBALL_BYTES: usize = 50 * 1024 * 1024;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// `OFFICIAL_PLUGIN_REPO`.
pub const OFFICIAL_NAME: &str = "Frogg plugins";
pub const OFFICIAL_URL: &str = "https://frogg-app.github.io/frogg-plugins/index.json";
pub const OFFICIAL_KEY: &str = "6NkzNDGG54fvBJE/dDlQGmPD2ZZRiA9bKo6alMU+2H4=";

pub(super) const CAPABILITIES: [&str; 19] = [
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
const SCOPES: [&str; 4] = ["daemon", "client", "hybrid", "build"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repo {
    pub url: String,
    pub public_key: String,
}

/// One valid index version (`PluginIndexVersion`).
#[derive(Debug, Clone, PartialEq)]
pub struct IndexVersion {
    pub version: String,
    pub api_version: u64,
    pub scope: String,
    pub capabilities: Vec<String>,
    pub tarball: String,
    pub sha256: String,
    /// The entry as the index has it (display metadata, `publishedAt`).
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexPlugin {
    pub id: String,
    pub category: Option<String>,
    pub versions: Vec<IndexVersion>,
}

/// A parsed repo index, plugins in index order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Index {
    pub name: String,
    pub plugins: Vec<IndexPlugin>,
}

impl Index {
    pub fn len(&self) -> usize {
        self.plugins.len()
    }
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }
    pub fn get(&self, id: &str) -> Option<&IndexPlugin> {
        self.plugins.iter().find(|p| p.id == id)
    }
}

impl std::ops::Index<&str> for Index {
    type Output = Vec<IndexVersion>;
    fn index(&self, id: &str) -> &Self::Output {
        &self.get(id).expect("plugin in index").versions
    }
}

/// `CachedIndex`: the last fetch of one repo.
#[derive(Debug, Clone)]
pub struct Cached {
    pub index: Option<Index>,
    pub at: Instant,
    pub fetched_at: SystemTime,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct IndexCache {
    entries: Mutex<HashMap<String, Cached>>,
}

impl IndexCache {
    /// Whether `url` has no entry younger than the TTL.
    pub fn stale(&self, url: &str) -> bool {
        self.entries
            .lock()
            .unwrap()
            .get(url)
            .map_or(true, |c| c.at.elapsed() >= INDEX_TTL)
    }

    /// A failed fetch keeps the last verified index and its time, and records the error: updates
    /// that were known stay known while a source can't be reached.
    pub fn put_result(&self, url: &str, r: Result<Index, String>) {
        let mut entries = self.entries.lock().unwrap();
        let now = SystemTime::now();
        let (index, fetched_at, error) = match r {
            Ok(i) => (Some(i), now, None),
            Err(e) => match entries.remove(url) {
                Some(old) if old.index.is_some() => (old.index, old.fetched_at, Some(e)),
                _ => (None, now, Some(e)),
            },
        };
        entries.insert(
            url.to_string(),
            Cached {
                index,
                at: Instant::now(),
                fetched_at,
                error,
            },
        );
    }

    pub fn get(&self, url: &str) -> Option<Cached> {
        self.entries.lock().unwrap().get(url).cloned()
    }

    /// The cached index when younger than the TTL.
    pub fn fresh(&self, url: &str) -> Option<Index> {
        let e = self.entries.lock().unwrap();
        let c = e.get(url)?;
        (c.at.elapsed() < INDEX_TTL)
            .then(|| c.index.clone())
            .flatten()
    }

    pub fn remove(&self, url: &str) {
        self.entries.lock().unwrap().remove(url);
    }

    /// `cachedUpdate`: the best version above `installed` in `range`, from the cached index.
    pub fn update_for(
        &self,
        repo_url: &str,
        id: &str,
        installed: &str,
        range: Option<&str>,
    ) -> Option<String> {
        let entries = self.entries.lock().unwrap();
        let versions = &entries.get(repo_url)?.index.as_ref()?.get(id)?.versions;
        let best = pick(versions, range)?;
        (compare(&best.version, installed) == Ordering::Greater).then(|| best.version.clone())
    }
}

/// `fetchVerifiedIndex`: `index.v2.json` first, `index.json` when v2 cannot be fetched.
pub async fn fetch_index(url: &str, public_key: &str) -> Result<Index, String> {
    if let Some(v2) = v2_url(url) {
        match fetch_file(&v2, public_key).await {
            Ok(i) => return Ok(i),
            Err((true, _)) => {}
            Err((false, e)) => return Err(e),
        }
    }
    fetch_file(url, public_key).await.map_err(|(_, e)| e)
}

/// `pluginIndexV2Url`.
pub fn v2_url(url: &str) -> Option<String> {
    let (path, query) = match url.find('?') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let base = path.strip_suffix("index.json")?;
    base.ends_with('/')
        .then(|| format!("{base}index.v2.json{query}"))
}

/// Err((fetch_failed, message)).
async fn fetch_bytes(
    url: &str,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<u8>, (bool, String)> {
    let res = https::get(url, &[], timeout)
        .await
        .map_err(|e| (true, format!("Could not fetch {url}: {e}")))?;
    if !res.ok() {
        return Err((true, format!("Could not fetch {url}: HTTP {}", res.status)));
    }
    if res.body.len() > limit {
        return Err((true, format!("{url} exceeds {limit} bytes")));
    }
    Ok(res.body)
}

async fn fetch_file(url: &str, public_key: &str) -> Result<Index, (bool, String)> {
    let sig_url = format!("{url}.sig");
    let (bytes, sig) = tokio::join!(
        fetch_bytes(url, MAX_INDEX_BYTES, FETCH_TIMEOUT),
        fetch_bytes(&sig_url, 1024, FETCH_TIMEOUT)
    );
    let (bytes, sig) = (bytes?, sig?);
    let sig = String::from_utf8_lossy(&sig);
    if !verify_index_signature(&bytes, &sig, public_key) {
        return Err((false, format!("Signature check failed for {url}")));
    }
    let raw: Value =
        serde_json::from_slice(&bytes).map_err(|_| (true, format!("{url} is not valid JSON")))?;
    parse_index(&raw).ok_or_else(|| (true, format!("{url} is not a valid plugin index")))
}

/// `parsePluginIndexTolerant`, keeping what `cachedUpdate` reads: versions that fail
/// validation are dropped, and plugins left with none.
pub fn parse_index(raw: &Value) -> Option<Index> {
    if raw.get("schemaVersion")?.as_u64()? != 1 {
        return None;
    }
    let name = raw.get("name")?.as_str()?;
    if name.is_empty() || name.chars().count() > 120 {
        return None;
    }
    raw.get("generatedAt")?.as_str()?;
    let mut out = Index {
        name: name.to_string(),
        plugins: Vec::new(),
    };
    for e in raw.get("plugins")?.as_array()? {
        let Some(id) = e.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !valid_id(id) || out.get(id).is_some() {
            continue;
        }
        let Some(raw_versions) = e.get("versions").and_then(Value::as_array) else {
            continue;
        };
        let mut versions: Vec<IndexVersion> = Vec::new();
        for v in raw_versions {
            let Some(parsed) = parse_version_entry(v) else {
                continue;
            };
            if versions.iter().any(|x| x.version == parsed.version) {
                continue;
            }
            versions.push(parsed);
        }
        if !versions.is_empty() {
            let category = e
                .get("category")
                .and_then(Value::as_str)
                .filter(|c| c.chars().count() <= 64)
                .map(String::from);
            out.plugins.push(IndexPlugin {
                id: id.to_string(),
                category,
                versions,
            });
        }
    }
    Some(out)
}

/// `PLUGIN_ID_PATTERN`: `^[a-z0-9]+(\.[a-z0-9-]+)+$`, at most 128 characters.
pub(super) fn valid_id(id: &str) -> bool {
    let mut segs = id.split('.');
    let first = segs.next().unwrap_or("");
    let lower_digit = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    id.len() <= 128
        && !first.is_empty()
        && first.chars().all(lower_digit)
        && id.contains('.')
        && segs.all(|s| !s.is_empty() && s.chars().all(|c| lower_digit(c) || c == '-'))
}

fn parse_version_entry(v: &Value) -> Option<IndexVersion> {
    let version = v.get("version")?.as_str()?;
    if version.len() > 64 || parse(version).is_none() {
        return None;
    }
    let api = v.get("apiVersion")?.as_u64().filter(|a| *a > 0)?;
    let scope = v.get("scope")?.as_str()?;
    if !SCOPES.contains(&scope) {
        return None;
    }
    let mut capabilities = Vec::new();
    for c in v.get("capabilities")?.as_array()? {
        if !CAPABILITIES.contains(&c.as_str()?) {
            return None;
        }
        capabilities.push(c.as_str()?.to_string());
    }
    for k in [
        "commit",
        "name",
        "description",
        "author",
        "homepage",
        "publishedAt",
    ] {
        if v.get(k).is_some_and(|x| !x.is_string()) {
            return None;
        }
    }
    let tarball = v.get("tarball")?.as_str()?;
    if !tarball.contains("://") {
        return None;
    }
    let sha = v.get("sha256")?.as_str()?;
    if sha.len() != 64
        || !sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some(IndexVersion {
        version: version.to_string(),
        api_version: api,
        scope: scope.to_string(),
        capabilities,
        tarball: tarball.to_string(),
        sha256: sha.to_string(),
        raw: v.clone(),
    })
}

#[derive(Debug, Clone, PartialEq)]
struct Parsed {
    nums: [u64; 3],
    pre: Option<String>,
}

/// `parsePluginVersion`: `x.y.z[-pre][+build]`.
fn parse(v: &str) -> Option<Parsed> {
    let ok = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    };
    let v = match v.split_once('+') {
        Some((a, b)) if !b.is_empty() && ok(b) => a,
        Some(_) => return None,
        None => v,
    };
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
        Some(_) => return None,
        None => (v, None),
    };
    if pre.as_deref().is_some_and(|p| {
        !p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    }) {
        return None;
    }
    let mut nums = [0u64; 3];
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums[i] = p.parse().ok()?;
    }
    Some(Parsed { nums, pre })
}

/// `localeCompare(.., { numeric: true })` closely enough for prerelease tags.
fn numeric_compare(a: &str, b: &str) -> Ordering {
    fn chunks(s: &str) -> Vec<(bool, String)> {
        let mut out: Vec<(bool, String)> = Vec::new();
        for c in s.chars() {
            let d = c.is_ascii_digit();
            match out.last_mut() {
                Some((ld, buf)) if *ld == d => buf.push(c),
                _ => out.push((d, c.to_string())),
            }
        }
        out
    }
    let (ca, cb) = (chunks(a), chunks(b));
    for (x, y) in ca.iter().zip(cb.iter()) {
        let o = match (x.0, y.0) {
            (true, true) => {
                x.1.parse::<u128>()
                    .unwrap_or(0)
                    .cmp(&y.1.parse::<u128>().unwrap_or(0))
            }
            _ => x.1.to_lowercase().cmp(&y.1.to_lowercase()),
        };
        if o != Ordering::Equal {
            return o;
        }
    }
    ca.len().cmp(&cb.len())
}

/// `comparePluginVersions`.
pub fn compare(a: &str, b: &str) -> Ordering {
    let (Some(pa), Some(pb)) = (parse(a), parse(b)) else {
        return a.cmp(b);
    };
    match pa.nums.cmp(&pb.nums) {
        Ordering::Equal => {}
        o => return o,
    }
    match (&pa.pre, &pb.pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => numeric_compare(x, y),
    }
}

/// `pluginVersionSatisfies`.
pub fn satisfies(version: &str, range: Option<&str>) -> bool {
    let r = range.unwrap_or("*").trim();
    let Some(v) = parse(version) else {
        return false;
    };
    if r.is_empty() || r == "*" || r == "latest" {
        return v.pre.is_none();
    }
    let op = if r.starts_with('^') || r.starts_with('~') {
        &r[..1]
    } else {
        ""
    };
    let body = &r[op.len()..];
    let parts: Vec<&str> = body.split('.').collect();
    if op.is_empty() && parts.len() == 3 {
        return version == body;
    }
    let mut nums = Vec::new();
    for p in &parts {
        match p.parse::<u64>() {
            Ok(n) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => nums.push(n),
            _ => return false,
        }
    }
    if v.pre.is_some() {
        return false;
    }
    let floor = format!(
        "{}.{}.{}",
        nums.first().copied().unwrap_or(0),
        nums.get(1).copied().unwrap_or(0),
        nums.get(2).copied().unwrap_or(0)
    );
    if compare(version, &floor) == Ordering::Less {
        return false;
    }
    let maj = nums.first().copied().unwrap_or(0);
    let same_minor = nums.len() < 2 || Some(v.nums[1]) == nums.get(1).copied();
    if op != "^" {
        return v.nums[0] == maj && same_minor;
    }
    if maj > 0 {
        return v.nums[0] == maj;
    }
    v.nums[0] == 0 && (nums.len() < 2 || Some(v.nums[1]) == nums.get(1).copied())
}

/// `pickPluginVersion(.., isSupportedPluginApiVersion)`.
pub fn pick<'a>(versions: &'a [IndexVersion], range: Option<&str>) -> Option<&'a IndexVersion> {
    versions
        .iter()
        .filter(|v| {
            satisfies(&v.version, range) && super::service::API_VERSIONS.contains(&v.api_version)
        })
        .max_by(|a, b| compare(&a.version, &b.version))
}

/// `pickPluginVersion` without the API filter.
pub fn pick_any<'a>(versions: &'a [IndexVersion], range: Option<&str>) -> Option<&'a IndexVersion> {
    versions
        .iter()
        .filter(|v| satisfies(&v.version, range))
        .max_by(|a, b| compare(&a.version, &b.version))
}

/// `assertRepoUrl`: https, or http to a loopback host. Err is the message.
pub fn assert_repo_url(url: &str) -> Result<String, String> {
    let not_url = || format!("Not a URL: {url}");
    let (scheme, rest) = url.split_once("://").ok_or_else(not_url)?;
    let scheme = scheme.to_ascii_lowercase();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        || (matches!(scheme.as_str(), "http" | "https") && host_port.is_empty())
    {
        return Err(not_url());
    }
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map(|(h, _)| format!("{h}]"))
            .unwrap_or_default()
    } else {
        host_port
            .split(':')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
    };
    let loopback = ["localhost", "127.0.0.1", "[::1]"].contains(&host.as_str());
    if scheme != "https" && !(scheme == "http" && loopback) {
        return Err(format!("Repository URLs must use https: {url}"));
    }
    // `new URL(..).toString()`: a bare origin gains a trailing slash.
    let mut out = format!("{scheme}://{rest}");
    if !rest.contains(['/', '?', '#']) {
        out.push('/');
    }
    Ok(out)
}

/// Fetch failures: (code, message), codes as `PluginServiceError`.
pub type FetchError = (&'static str, String);

/// `fetchRepoPublicKey`: TOFU, the key `<index>.pub` serves now.
pub async fn fetch_public_key(index_url: &str) -> Result<String, FetchError> {
    let url = format!("{index_url}.pub");
    let bytes = fetch_bytes(&url, 1024, Duration::from_secs(15))
        .await
        .map_err(|(_, e)| ("fetch_failed", e))?;
    let key = String::from_utf8_lossy(&bytes).trim().to_string();
    if !super::signing::is_valid_public_key(&key) {
        return Err((
            "invalid_request",
            format!("{url} is not a base64 ed25519 public key"),
        ));
    }
    Ok(key)
}

/// `fetchVerifiedTarball`: the sha256 is checked before anything reads it.
pub async fn fetch_tarball(url: &str, sha256: &str) -> Result<Vec<u8>, FetchError> {
    let bytes = fetch_bytes(url, MAX_TARBALL_BYTES, Duration::from_secs(120))
        .await
        .map_err(|(_, e)| ("fetch_failed", e))?;
    if super::signing::sha256_hex(&bytes) != sha256.to_ascii_lowercase() {
        return Err(("hash_mismatch", format!("sha256 mismatch for {url}")));
    }
    Ok(bytes)
}

/// `fetchVerifiedIndex` with the error code (`signature_invalid` or `fetch_failed`).
pub async fn fetch_index_coded(url: &str, public_key: &str) -> Result<Index, FetchError> {
    fetch_index(url, public_key).await.map_err(|e| {
        let code = if e.starts_with("Signature check failed") {
            "signature_invalid"
        } else {
            "fetch_failed"
        };
        (code, e)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_compare_and_satisfy_like_repo_index() {
        assert_eq!(compare("1.2.0", "1.10.0"), Ordering::Less);
        assert_eq!(compare("1.0.0", "1.0.0-beta.1"), Ordering::Greater);
        assert_eq!(compare("1.0.0-beta.2", "1.0.0-beta.10"), Ordering::Less);
        assert!(satisfies("1.4.0", None));
        assert!(!satisfies("1.4.0-rc.1", None));
        assert!(satisfies("1.4.0", Some("^1")));
        assert!(!satisfies("2.0.0", Some("^1.2")));
        assert!(satisfies("0.3.9", Some("^0.3")));
        assert!(!satisfies("0.4.0", Some("^0.3")));
        assert!(satisfies("1.2.7", Some("~1.2")));
        assert!(!satisfies("1.3.0", Some("~1.2")));
        assert!(satisfies("1.2.3", Some("1.2.3")));
        assert!(!satisfies("1.2.4", Some("1.2.3")));
        assert_eq!(
            v2_url("https://x.io/p/index.json?a=1").as_deref(),
            Some("https://x.io/p/index.v2.json?a=1")
        );
        assert_eq!(v2_url("https://x.io/p/plugins.json"), None);
    }

    fn entry(version: &str, api: u64, caps: Value) -> Value {
        json!({ "version": version, "apiVersion": api, "scope": "daemon", "capabilities": caps,
            "tarball": "https://x/t.tgz", "sha256": "a".repeat(64) })
    }

    #[test]
    fn tolerant_index_and_cached_update() {
        let raw = json!({ "schemaVersion": 1, "name": "R", "generatedAt": "t", "plugins": [
            { "id": "frogg.discord", "versions": [
                entry("1.0.0", 2, json!(["rpc"])),
                entry("1.2.0", 2, json!(["rpc"])),
                entry("1.3.0", 2, json!(["capability.from.the.future"])),
                entry("1.4.0", 9, json!([])),
                entry("2.0.0-beta.1", 2, json!([])),
            ] },
            { "id": "Bad Id", "versions": [entry("1.0.0", 1, json!([]))] },
        ] });
        let index = parse_index(&raw).unwrap();
        assert_eq!(index.len(), 1);
        assert_eq!(index["frogg.discord"].len(), 4);
        let cache = IndexCache::default();
        assert!(cache.stale("u"));
        cache.put_result("u", Ok(index));
        assert!(!cache.stale("u"));
        assert_eq!(
            cache
                .update_for("u", "frogg.discord", "1.0.0", None)
                .as_deref(),
            Some("1.2.0")
        );
        assert_eq!(cache.update_for("u", "frogg.discord", "1.2.0", None), None);
        assert_eq!(
            cache.update_for("u", "frogg.discord", "1.0.0", Some("1.0.0")),
            None
        );
        assert_eq!(
            cache.update_for("other", "frogg.discord", "1.0.0", None),
            None
        );
    }

    #[tokio::test]
    async fn fetches_a_signed_index_preferring_v2() {
        let keys = crate::plugins::signing::generate_key_pair();
        let body = json!({ "schemaVersion": 1, "name": "R", "generatedAt": "t", "plugins": [
            { "id": "a.b", "versions": [entry("1.1.0", 2, json!([]))] } ] })
        .to_string();
        let sig = crate::plugins::signing::sign_index(body.as_bytes(), &keys.private_key).unwrap();
        let (b, s) = (body.clone(), sig.clone());
        let (base, _) = https::mock::serve(move |path: &str| match path {
            "/r/index.v2.json" => (200, b.clone()),
            "/r/index.v2.json.sig" => (200, s.clone()),
            _ => (404, String::new()),
        })
        .await;
        let url = format!("{base}/r/index.json");
        let index = fetch_index(&url, &keys.public_key).await.unwrap();
        assert_eq!(index["a.b"][0].version, "1.1.0");
        let other = crate::plugins::signing::generate_key_pair();
        let e = fetch_index(&url, &other.public_key).await.unwrap_err();
        assert!(e.contains("Signature check failed"), "{e}");
    }
}
