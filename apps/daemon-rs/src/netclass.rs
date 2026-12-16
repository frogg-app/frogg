//! Client address classification, ported from `server/access-policy.ts`.
//!
//! Deliberately mirrors the Node implementation's shapes (including its
//! IPv4-mapped-IPv6 handling) so the two daemons make identical trust decisions.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locality {
    Loopback,
    Lan,
    Public,
}

/// Strips an `::ffff:` prefix and lowercases, matching `normalizeIp`.
fn normalize(address: &str) -> String {
    let trimmed = address.trim().to_ascii_lowercase();
    trimmed
        .strip_prefix("::ffff:")
        .map(str::to_owned)
        .unwrap_or(trimmed)
}

pub fn is_loopback_ip(address: &str) -> bool {
    let normalized = address.trim().to_ascii_lowercase();
    if normalized == "::1" || normalized == "0:0:0:0:0:0:0:1" {
        return true;
    }
    let candidate = normalize(&normalized);
    // Node checks `startsWith("127.")` on a validated IPv4, not the full /8 range.
    matches!(candidate.parse::<Ipv4Addr>(), Ok(v4) if v4.octets()[0] == 127)
}

pub fn is_private_lan_ip(address: &str) -> bool {
    let normalized = normalize(address);
    if let Ok(v4) = normalized.parse::<Ipv4Addr>() {
        let [a, b, ..] = v4.octets();
        return a == 10
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 169 && b == 254);
    }
    let Ok(v6) = normalized.parse::<Ipv6Addr>() else {
        return false;
    };
    let first = v6.segments()[0];
    // fc00::/7 (unique local) and fe80::/10 (link local).
    (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
}

pub fn classify(address: Option<&str>) -> Locality {
    let Some(address) = address else {
        // Unix sockets and named pipes have no remote address and are local
        // by construction.
        return Locality::Loopback;
    };
    if is_loopback_ip(address) {
        Locality::Loopback
    } else if is_private_lan_ip(address) {
        Locality::Lan
    } else {
        Locality::Public
    }
}

pub fn is_loopback_alias(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    host == "localhost" || matches!(host.parse::<IpAddr>(), Ok(ip) if ip.is_loopback())
}

/// `trustedProxies`: `true` trusts every hop, else a list of `loopback` and exact
/// addresses. CIDR and the `linklocal`/`uniquelocal` keywords never match, as in
/// `isTrustedProxy` (the safe direction: more gating, never less).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustedProxies {
    All,
    List(Vec<String>),
}

impl Default for TrustedProxies {
    fn default() -> Self {
        TrustedProxies::List(vec!["loopback".into()])
    }
}

impl TrustedProxies {
    /// `parseTrustedProxiesEnv` in config.ts.
    pub fn parse_env(value: Option<&str>) -> Option<Self> {
        let trimmed = value?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if ["1", "true", "yes", "on"].contains(&lower.as_str()) {
            return Some(TrustedProxies::All);
        }
        if ["0", "false", "no", "off"].contains(&lower.as_str()) {
            return Some(TrustedProxies::List(Vec::new()));
        }
        Some(TrustedProxies::List(
            trimmed
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_owned)
                .collect(),
        ))
    }

    pub fn trusts(&self, address: &str) -> bool {
        match self {
            TrustedProxies::All => true,
            TrustedProxies::List(entries) => entries.iter().any(|entry| {
                let entry = entry.trim().to_ascii_lowercase();
                (entry == "loopback" && is_loopback_ip(address))
                    || (is_ip(&entry) && normalize(&entry) == normalize(address))
            }),
        }
    }
}

fn is_ip(value: &str) -> bool {
    value.parse::<IpAddr>().is_ok()
}

/// The caller after trusted proxies: `resolveForwardedClient` in access-policy.ts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientAddr {
    pub ip: String,
    /// At least one X-Forwarded-For hop was taken.
    pub forwarded: bool,
    /// The socket peer is a trusted proxy, so its X-Forwarded-Proto/Host count
    /// (express `req.protocol` trusts hop 0 only).
    pub peer_trusted: bool,
}

impl ClientAddr {
    /// `classifyRequestLocality`: a forwarded client is never loopback, since the
    /// header is caller-controlled.
    pub fn locality(&self) -> Locality {
        let locality = classify(Some(&self.ip));
        if self.forwarded && locality == Locality::Loopback {
            Locality::Public
        } else {
            locality
        }
    }

    /// Whether Node must be told this address with X-Forwarded-For. Node trusts
    /// exactly the front's loopback hop, so only a direct loopback caller goes bare.
    pub fn needs_forwarded_header(&self) -> bool {
        self.forwarded || classify(Some(&self.ip)) != Locality::Loopback
    }
}

/// Walks X-Forwarded-For from the right, skipping hops while the current address
/// is a trusted proxy, exactly as `resolveForwardedClient`.
pub fn resolve_client(
    remote: &str,
    forwarded_for: &[&str],
    trusted: &TrustedProxies,
) -> ClientAddr {
    let hops: Vec<&str> = forwarded_for
        .iter()
        .flat_map(|h| h.split(','))
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .collect();
    let mut client = remote.to_string();
    let mut taken = 0;
    for hop in hops.iter().rev() {
        if !trusted.trusts(&client) {
            break;
        }
        if !is_ip(&normalize(hop)) {
            break;
        }
        client = hop.to_string();
        taken += 1;
    }
    ClientAddr {
        ip: client,
        forwarded: taken > 0,
        peer_trusted: trusted.trusts(remote),
    }
}

/// `throttleKeyForAddress`: IPv4 as is, IPv6 collapsed to its /64.
pub fn throttle_key(address: &str) -> String {
    let normalized = address.trim().to_ascii_lowercase();
    let v4 = normalized.strip_prefix("::ffff:").unwrap_or(&normalized);
    if v4.parse::<Ipv4Addr>().is_ok() {
        return v4.to_string();
    }
    match normalized.parse::<Ipv6Addr>() {
        Ok(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        Err(_) => normalized,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_is_walked_only_through_trusted_proxies() {
        let loopback = TrustedProxies::default();
        let c = resolve_client("127.0.0.1", &["203.0.113.5"], &loopback);
        assert_eq!(
            c,
            ClientAddr {
                ip: "203.0.113.5".into(),
                forwarded: true,
                peer_trusted: true
            }
        );
        assert_eq!(c.locality(), Locality::Public);
        // Only the trusted hop is skipped: the spoofed leftmost hop is not reached.
        let c = resolve_client("127.0.0.1", &["10.0.0.9, 203.0.113.5"], &loopback);
        assert_eq!(c.ip, "203.0.113.5");
        // A forwarded loopback address is public.
        let c = resolve_client("127.0.0.1", &["127.0.0.1"], &loopback);
        assert_eq!(c.locality(), Locality::Public);
        assert!(c.needs_forwarded_header());
        // An untrusted peer's header is ignored.
        let c = resolve_client("192.168.1.4", &["127.0.0.1"], &loopback);
        assert_eq!(
            c,
            ClientAddr {
                ip: "192.168.1.4".into(),
                forwarded: false,
                peer_trusted: false
            }
        );
        // Garbage stops the walk.
        let c = resolve_client("127.0.0.1", &["nope"], &loopback);
        assert_eq!(c.locality(), Locality::Loopback);
        assert!(!c.needs_forwarded_header());
        let none = TrustedProxies::parse_env(Some("off")).unwrap();
        assert!(!resolve_client("127.0.0.1", &["8.8.8.8"], &none).forwarded);
        let all = TrustedProxies::parse_env(Some("true")).unwrap();
        assert_eq!(
            resolve_client("8.8.4.4", &["1.1.1.1, 8.8.8.8"], &all).ip,
            "1.1.1.1"
        );
    }

    #[test]
    fn throttle_keys_collapse_ipv6_to_64() {
        assert_eq!(throttle_key("::ffff:10.0.0.1"), "10.0.0.1");
        assert_eq!(throttle_key("2001:db8:1:2:aaaa::1"), "2001:db8:1:2::/64");
    }

    #[test]
    fn classifies_loopback() {
        assert!(is_loopback_ip("127.0.0.1"));
        assert!(is_loopback_ip("127.5.5.5"));
        assert!(is_loopback_ip("::1"));
        assert!(is_loopback_ip("0:0:0:0:0:0:0:1"));
        assert!(is_loopback_ip("::ffff:127.0.0.1"));
        assert!(!is_loopback_ip("128.0.0.1"));
        assert!(!is_loopback_ip(""));
    }

    #[test]
    fn classifies_private_lan_ranges() {
        for addr in [
            "10.0.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.10",
            "169.254.1.1",
        ] {
            assert!(is_private_lan_ip(addr), "{addr} should be LAN");
        }
        for addr in ["172.15.0.1", "172.32.0.1", "8.8.8.8", "1.1.1.1"] {
            assert!(!is_private_lan_ip(addr), "{addr} should not be LAN");
        }
        assert!(is_private_lan_ip("fd00::1")); // unique local
        assert!(is_private_lan_ip("fe80::1")); // link local
        assert!(!is_private_lan_ip("2001:4860::1"));
    }

    #[test]
    fn missing_address_is_treated_as_loopback() {
        assert_eq!(classify(None), Locality::Loopback);
        assert_eq!(classify(Some("192.168.0.5")), Locality::Lan);
        assert_eq!(classify(Some("8.8.8.8")), Locality::Public);
    }
}
