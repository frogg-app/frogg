//! "Servers on your network" (classic `apps/ui/src/network-scan`). The daemon does not advertise
//! over mDNS; it answers an unauthenticated `GET /api/identity` (`{product:"frogg", serverId,
//! hostname, version, pairingRequired}`), and older ones only `GET /api/health` (`{status:"ok"}`).
//! So discovery is a bounded LAN probe: this machine's /24 subnets (plus hints from saved hosts),
//! one port, a small worker pool, short timeouts, and a cancel switch. It runs natively because
//! a webview can't open raw sockets and its fetches hit CORS and local-network rules.
//!
//! Commands: `lan_scan { port?, hints? }` → `ScanResult`, `lan_scan_cancel`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Frogg Next's daemon port.
pub const DEFAULT_PORT: u16 = 9969;
/// Upper bound on probes per scan: three /24 subnets.
pub const MAX_TARGETS: usize = 768;
/// Probe workers in flight at once.
pub const CONCURRENCY: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const IO_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_RESPONSE: usize = 16 * 1024;
/// Common home/office subnets, swept only when nothing better is known.
const FALLBACK_SUBNETS: [[u8; 3]; 3] = [[192, 168, 0], [192, 168, 1], [10, 0, 0]];

/// Bumped by every new scan and by `lan_scan_cancel`; a scan stops once it no longer matches.
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub ip: String,
    pub port: u16,
    /// `ip:port`, what a direct host stores.
    pub endpoint: String,
    pub hostname: Option<String>,
    pub version: Option<String>,
    pub server_id: Option<String>,
    /// Null when only `/api/health` answered.
    pub pairing_required: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub servers: Vec<Discovered>,
    pub scanned: usize,
    pub total: usize,
    /// The /24 prefixes swept, e.g. `192.168.1`.
    pub subnets: Vec<String>,
    pub cancelled: bool,
}

#[derive(Debug, Default, Deserialize)]
struct Identity {
    product: Option<String>,
    #[serde(rename = "serverId")]
    server_id: Option<String>,
    hostname: Option<String>,
    version: Option<String>,
    #[serde(rename = "pairingRequired")]
    pairing_required: Option<bool>,
}

// ----- pure logic (host-tested) ----------------------------------------------------------------

/// RFC 1918 and link-local: the only ranges worth sweeping.
pub fn is_private(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 10
        || (a == 192 && b == 168)
        || (a == 172 && (16..=31).contains(&b))
        || (a == 169 && b == 254)
}

/// The IPv4 address in a hint: `1.2.3.4`, `1.2.3.4:9969`, `1.2.3.4/24` or `ws://1.2.3.4:9969/ws`.
pub fn hint_ip(raw: &str) -> Option<Ipv4Addr> {
    let s = raw.trim();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    let s = s.split(['/', ':']).next()?;
    s.parse().ok()
}

/// Which /24 prefixes to sweep, most likely first, deduplicated, at most three. Local interfaces
/// win over hints; the common defaults are used only when nothing private is known.
pub fn resolve_subnets(local: &[Ipv4Addr], hints: &[String]) -> Vec<[u8; 3]> {
    let mut out: Vec<[u8; 3]> = Vec::new();
    let candidates = local
        .iter()
        .copied()
        .chain(hints.iter().filter_map(|h| hint_ip(h)));
    for ip in candidates.filter(|ip| is_private(*ip)) {
        let [a, b, c, _] = ip.octets();
        if !out.contains(&[a, b, c]) {
            out.push([a, b, c]);
        }
    }
    if out.is_empty() {
        out.extend(FALLBACK_SUBNETS);
    }
    out.truncate(MAX_TARGETS / 254);
    out
}

/// `.1` to `.254` of each subnet, minus `skip`, capped. The scan keeps this machine's own
/// address: a local daemon shows up (as "saved" when it already is).
pub fn build_targets(subnets: &[[u8; 3]], skip: &[Ipv4Addr], cap: usize) -> Vec<Ipv4Addr> {
    subnets
        .iter()
        .flat_map(|[a, b, c]| (1..=254u8).map(move |d| Ipv4Addr::new(*a, *b, *c, d)))
        .filter(|ip| !skip.contains(ip))
        .take(cap)
        .collect()
}

/// Status and body of a raw HTTP/1.x response (`Content-Length` or read-to-close; chunked too).
pub fn parse_http(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..split]).ok()?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?;
    if !status_line.starts_with("HTTP/1.") {
        return None;
    }
    let status: u16 = status_line.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let body = &raw[split + 4..];
    let body = if chunked {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    Some((status, body))
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = body.windows(2).position(|w| w == b"\r\n")?;
        let size_str = std::str::from_utf8(&body[..eol]).ok()?;
        let size = usize::from_str_radix(size_str.split(';').next()?.trim(), 16).ok()?;
        body = &body[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        body = body.get(size + 2..).unwrap_or(&[]);
    }
}

fn clean(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// A Frogg daemon's identity answer, or None for anything else (another product, junk).
pub fn parse_identity(ip: Ipv4Addr, port: u16, body: &[u8]) -> Option<Discovered> {
    let id: Identity = serde_json::from_slice(body).ok()?;
    let product = clean(id.product);
    if product.as_deref().is_some_and(|p| p != "frogg") {
        return None;
    }
    let (server_id, hostname, version) =
        (clean(id.server_id), clean(id.hostname), clean(id.version));
    if server_id.is_none() && hostname.is_none() && version.is_none() {
        return None;
    }
    Some(Discovered {
        ip: ip.to_string(),
        port,
        endpoint: format!("{ip}:{port}"),
        hostname,
        version,
        server_id,
        pairing_required: id.pairing_required,
    })
}

/// `/api/health` answers `{"status":"ok"}`.
pub fn parse_health(body: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .is_some_and(|v| v.get("status").and_then(|s| s.as_str()) == Some("ok"))
}

/// Merges a find into the list. Same endpoint: the richer answer wins field by field. Same
/// `serverId` on another address (a daemon on two interfaces): kept once, the first address.
pub fn merge(list: &mut Vec<Discovered>, found: Discovered) {
    if let Some(prev) = list.iter_mut().find(|s| s.endpoint == found.endpoint) {
        prev.hostname = found.hostname.or(prev.hostname.take());
        prev.version = found.version.or(prev.version.take());
        prev.server_id = found.server_id.or(prev.server_id.take());
        prev.pairing_required = found.pairing_required.or(prev.pairing_required);
        return;
    }
    if found.server_id.is_some() && list.iter().any(|s| s.server_id == found.server_id) {
        return;
    }
    list.push(found);
    list.sort_by_key(|s| {
        (
            s.ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX),
            s.port,
        )
    });
}

// ----- network ---------------------------------------------------------------------------------

/// This machine's outward IPv4 address: a UDP "connect" picks the route without sending anything.
fn local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() && !ip.is_loopback() => Some(ip),
        _ => None,
    }
}

fn get(ip: Ipv4Addr, port: u16, path: &str) -> Option<(u16, Vec<u8>)> {
    let addr = SocketAddr::from((ip, port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {ip}:{port}\r\nAccept: application/json\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while buf.len() < MAX_RESPONSE {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    parse_http(&buf)
}

fn probe(ip: Ipv4Addr, port: u16) -> Option<Discovered> {
    let (status, body) = get(ip, port, "/api/identity")?;
    if status == 200 {
        if let Some(d) = parse_identity(ip, port, &body) {
            return Some(d);
        }
    }
    let (status, body) = get(ip, port, "/api/health")?;
    (status == 200 && parse_health(&body)).then(|| Discovered {
        ip: ip.to_string(),
        port,
        endpoint: format!("{ip}:{port}"),
        hostname: None,
        version: None,
        server_id: None,
        pairing_required: None,
    })
}

fn run(port: u16, hints: Vec<String>, generation: u64) -> ScanResult {
    let local: Vec<Ipv4Addr> = local_ipv4().into_iter().collect();
    let subnets = resolve_subnets(&local, &hints);
    let targets = Arc::new(build_targets(&subnets, &[], MAX_TARGETS));
    let total = targets.len();
    let next = Arc::new(AtomicUsize::new(0));
    let scanned = Arc::new(AtomicUsize::new(0));
    let found = Arc::new(Mutex::new(Vec::<Discovered>::new()));
    let live = || GENERATION.load(Ordering::SeqCst) == generation;
    std::thread::scope(|s| {
        for _ in 0..CONCURRENCY.min(total) {
            let (targets, next, scanned, found) = (&targets, &next, &scanned, &found);
            s.spawn(move || loop {
                if !live() {
                    return;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(ip) = targets.get(i).copied() else {
                    return;
                };
                let hit = probe(ip, port);
                scanned.fetch_add(1, Ordering::SeqCst);
                if let Some(d) = hit {
                    if let Ok(mut list) = found.lock() {
                        merge(&mut list, d);
                    }
                }
            });
        }
    });
    let servers = found.lock().map(|l| l.clone()).unwrap_or_default();
    ScanResult {
        servers,
        scanned: scanned.load(Ordering::SeqCst),
        total,
        subnets: subnets
            .iter()
            .map(|[a, b, c]| format!("{a}.{b}.{c}"))
            .collect(),
        cancelled: !live(),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanArgs {
    port: Option<u16>,
    #[serde(default)]
    hints: Vec<String>,
}

/// Sweeps the LAN for Frogg daemons. Starting a scan cancels any running one.
#[tauri::command]
pub async fn lan_scan(args: Option<ScanArgs>) -> Result<ScanResult, String> {
    let args = args.unwrap_or_default();
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let port = args.port.unwrap_or(DEFAULT_PORT);
    tauri::async_runtime::spawn_blocking(move || run(port, args.hints, generation))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn lan_scan_cancel() {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    #[test]
    fn private_ranges() {
        for p in [
            "10.1.2.3",
            "192.168.0.9",
            "172.16.0.1",
            "172.31.255.1",
            "169.254.1.1",
        ] {
            assert!(is_private(ip(p)), "{p}");
        }
        for p in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "127.0.0.1"] {
            assert!(!is_private(ip(p)), "{p}");
        }
    }

    #[test]
    fn hints_parse_many_shapes() {
        assert_eq!(hint_ip("192.168.1.5"), Some(ip("192.168.1.5")));
        assert_eq!(hint_ip("192.168.1.5:9969"), Some(ip("192.168.1.5")));
        assert_eq!(hint_ip("10.0.0.2/24"), Some(ip("10.0.0.2")));
        assert_eq!(hint_ip("ws://10.0.0.2:9969/ws"), Some(ip("10.0.0.2")));
        assert_eq!(hint_ip("box.local:9969"), None);
    }

    #[test]
    fn subnets_prefer_local_then_hints_and_dedupe() {
        let s = resolve_subnets(
            &[ip("192.168.4.20")],
            &[
                "192.168.4.9:9969".into(),
                "10.0.7.1:9969".into(),
                "8.8.8.8:1".into(),
            ],
        );
        assert_eq!(s, vec![[192, 168, 4], [10, 0, 7]]);
    }

    #[test]
    fn subnets_fall_back_and_cap() {
        assert_eq!(resolve_subnets(&[], &[]), FALLBACK_SUBNETS.to_vec());
        let hints: Vec<String> = (1..=6).map(|n| format!("10.0.{n}.1")).collect();
        assert_eq!(resolve_subnets(&[], &hints).len(), 3);
    }

    #[test]
    fn targets_skip_self_and_cap() {
        let t = build_targets(&[[192, 168, 1]], &[ip("192.168.1.10")], MAX_TARGETS);
        assert_eq!(t.len(), 253);
        assert!(!t.contains(&ip("192.168.1.10")));
        assert_eq!(t[0], ip("192.168.1.1"));
        assert_eq!(build_targets(&FALLBACK_SUBNETS, &[], 300).len(), 300);
    }

    #[test]
    fn http_plain_and_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\n\r\n{\"status\":\"ok\"}";
        let (st, body) = parse_http(raw).unwrap();
        assert_eq!(st, 200);
        assert!(parse_health(&body));
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"sta\r\na\r\ntus\":\"ok\"}\r\n0\r\n\r\n";
        let (_, body) = parse_http(raw).unwrap();
        assert!(parse_health(&body));
        assert!(parse_http(b"SSH-2.0-OpenSSH\r\n\r\n").is_none());
        assert!(parse_http(b"HTTP/1.1 200 OK").is_none());
    }

    #[test]
    fn identity_accepts_frogg_only() {
        let body = br#"{"product":"frogg","serverId":"s1","hostname":" box ","version":"0.9.0-next.3","pairingRequired":true}"#;
        let d = parse_identity(ip("192.168.1.2"), 9969, body).unwrap();
        assert_eq!(d.endpoint, "192.168.1.2:9969");
        assert_eq!(d.hostname.as_deref(), Some("box"));
        assert_eq!(d.pairing_required, Some(true));
        assert!(
            parse_identity(ip("1.1.1.1"), 1, br#"{"product":"other","serverId":"x"}"#).is_none()
        );
        assert!(parse_identity(ip("1.1.1.1"), 1, br#"{"product":"frogg"}"#).is_none());
        assert!(parse_identity(ip("1.1.1.1"), 1, b"<html>").is_none());
        assert!(!parse_health(br#"{"status":"down"}"#));
    }

    fn d(ipv: &str, sid: Option<&str>, host: Option<&str>) -> Discovered {
        Discovered {
            ip: ipv.into(),
            port: 9969,
            endpoint: format!("{ipv}:9969"),
            hostname: host.map(Into::into),
            version: None,
            server_id: sid.map(Into::into),
            pairing_required: None,
        }
    }

    #[test]
    fn merge_dedupes_and_sorts() {
        let mut list = Vec::new();
        merge(&mut list, d("192.168.1.20", None, None));
        merge(&mut list, d("192.168.1.3", Some("a"), Some("one")));
        // Richer answer for the same endpoint fills fields in.
        merge(&mut list, d("192.168.1.20", Some("b"), Some("two")));
        // Same daemon on another interface is dropped.
        merge(&mut list, d("10.0.0.5", Some("a"), None));
        // A bare answer does not wipe known fields.
        merge(&mut list, d("192.168.1.3", None, None));
        let eps: Vec<_> = list.iter().map(|s| s.endpoint.as_str()).collect();
        assert_eq!(eps, ["192.168.1.3:9969", "192.168.1.20:9969"]);
        assert_eq!(list[0].hostname.as_deref(), Some("one"));
        assert_eq!(list[1].server_id.as_deref(), Some("b"));
    }

    /// Live sweep against whatever answers on this LAN: `cargo test lan_scan_live -- --ignored`.
    #[test]
    #[ignore]
    fn lan_scan_live() {
        let g = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let r = run(DEFAULT_PORT, vec![], g);
        eprintln!("{r:#?}");
        assert_eq!(r.scanned, r.total);
    }

    #[test]
    fn cancel_bumps_generation() {
        let g = GENERATION.load(Ordering::SeqCst);
        lan_scan_cancel();
        assert!(GENERATION.load(Ordering::SeqCst) > g);
    }
}
