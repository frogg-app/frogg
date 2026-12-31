//! The sandbox's way out to package registries, and to a provider's own hosts when it holds a
//! sign-in: an HTTPS `CONNECT` proxy that opens port 443 of listed hosts and nothing else. The
//! name is looked up here, every address it has must be public, and the connection goes to an
//! address that was checked, so a name cannot point elsewhere a moment later.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UnixListener, UnixStream};
use tokio::sync::Semaphore;

const REGISTRIES: &[&str] = &[
    "crates.io",
    "files.pythonhosted.org",
    "index.crates.io",
    "proxy.golang.org",
    "pypi.org",
    "registry.npmjs.org",
    "registry.yarnpkg.com",
    "repo.maven.apache.org",
    "rubygems.org",
    "static.crates.io",
    "sum.golang.org",
];

const MAX_HEAD: usize = 8 * 1024;
const MAX_CONNECTIONS: usize = 128;

pub struct Egress {
    hosts: Vec<&'static str>,
}

impl Egress {
    /// Registries, plus `extra` for the sign-ins this sandbox holds.
    pub fn new(extra: impl IntoIterator<Item = &'static str>) -> Self {
        let mut hosts = REGISTRIES.to_vec();
        hosts.extend(extra);
        Self { hosts }
    }

    fn allows(&self, host: &str) -> bool {
        self.hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
    }

    pub async fn serve(self: Arc<Self>, listener: UnixListener) {
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        loop {
            let Ok(slot) = slots.clone().acquire_owned().await else {
                return;
            };
            match listener.accept().await {
                Ok((stream, _)) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let _slot = slot;
                        let _ = me.connection(stream).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    async fn connection(&self, mut client: UnixStream) -> std::io::Result<()> {
        let head = tokio::time::timeout(Duration::from_secs(10), read_head(&mut client));
        let Ok(Some(head)) = head.await else {
            return refuse(&mut client, "400 Bad Request", "Not a proxy request").await;
        };
        let mut server = match self.open(&head).await {
            Ok(server) => server,
            Err(why) => return refuse(&mut client, "403 Forbidden", &why).await,
        };
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await?;
        tokio::io::copy_bidirectional(&mut client, &mut server).await?;
        Ok(())
    }

    async fn open(&self, head: &str) -> Result<TcpStream, String> {
        let host = self.target(head)?;
        let found: Vec<IpAddr> = tokio::net::lookup_host((host.as_str(), 443))
            .await
            .map_err(|_| format!("{host} was not found"))?
            .map(|a| a.ip())
            .collect();
        for ip in checked(&host, found)? {
            let connect = TcpStream::connect(SocketAddr::new(ip, 443));
            if let Ok(Ok(stream)) = tokio::time::timeout(Duration::from_secs(10), connect).await {
                return Ok(stream);
            }
        }
        Err(format!("{host} did not answer"))
    }

    /// The host a request line asks for, when it is allowed.
    fn target(&self, head: &str) -> Result<String, String> {
        let line = head.lines().next().unwrap_or("");
        let mut parts = line.split(' ');
        let (Some("CONNECT"), Some(target)) = (parts.next(), parts.next()) else {
            return Err("Only HTTPS is available in this sandbox".into());
        };
        let (host, port) = target.rsplit_once(':').unwrap_or((target, ""));
        if port != "443" || !self.allows(host) {
            return Err("This address is not available in this sandbox".into());
        }
        Ok(host.to_ascii_lowercase())
    }
}

fn checked(host: &str, found: Vec<IpAddr>) -> Result<Vec<IpAddr>, String> {
    if found.is_empty() || !found.iter().all(|ip| is_public(*ip)) {
        return Err(format!("{host} points at an address that is not public"));
    }
    Ok(found)
}

/// Reads up to the blank line, byte by byte: what follows belongs to the tunnel.
async fn read_head(client: &mut UnixStream) -> Option<String> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return None;
        }
        head.push(client.read_u8().await.ok()?);
    }
    String::from_utf8(head).ok()
}

async fn refuse(client: &mut UnixStream, status: &str, why: &str) -> std::io::Result<()> {
    let length = why.len() + 1;
    let answer = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{why}\n"
    );
    client.write_all(answer.as_bytes()).await?;
    client.shutdown().await
}

/// An address on the open internet: not this host, a private network, link-local (cloud
/// metadata), shared, reserved, multicast, or IPv6 that carries an IPv4 address of those.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19)))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    // Only global unicast, 2000::/3, and in it neither 6to4, Teredo nor the documentation ranges.
    s[0] & 0xe000 == 0x2000
        && s[0] != 0x2002
        && !(s[0] == 0x2001 && (s[1] < 0x0200 || s[1] == 0x0db8))
        && !(s[0] == 0x3fff && s[1] < 0x1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_pass() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.17.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.100.200",
            "0.0.0.0",
            "192.0.0.192",
            "198.18.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fe80::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "104.16.0.35", "2606:4700::6810:23"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_name_with_one_private_address_is_refused() {
        let ips = |list: &[&str]| list.iter().map(|i| i.parse().unwrap()).collect();
        assert!(checked("pypi.org", ips(&["1.1.1.1", "10.0.0.1"])).is_err());
        assert!(checked("pypi.org", ips(&[])).is_err());
        assert!(checked("pypi.org", ips(&["1.1.1.1"])).is_ok());
    }

    #[test]
    fn only_listed_hosts_on_the_https_port() {
        let plain = Egress::new([]);
        let ask = |e: &Egress, t: &str| e.target(&format!("CONNECT {t} HTTP/1.1\r\n\r\n"));
        assert_eq!(
            ask(&plain, "Registry.npmjs.org:443").unwrap(),
            "registry.npmjs.org"
        );
        for t in [
            "registry.npmjs.org:80",
            "registry.npmjs.org",
            "evil.registry.npmjs.org:443",
            "registry.npmjs.org.evil.com:443",
            "169.254.169.254:443",
            "127.0.0.1:443",
            "api.anthropic.com:443",
        ] {
            assert!(ask(&plain, t).is_err(), "{t}");
        }
        assert!(plain
            .target("GET http://pypi.org/ HTTP/1.1\r\n\r\n")
            .is_err());
        let signed_in = Egress::new(
            crate::guests::accounts::Cli::Claude
                .sign_in_hosts()
                .iter()
                .copied(),
        );
        assert!(ask(&signed_in, "api.anthropic.com:443").is_ok());
        assert!(ask(&signed_in, "chatgpt.com:443").is_err());
    }
}
