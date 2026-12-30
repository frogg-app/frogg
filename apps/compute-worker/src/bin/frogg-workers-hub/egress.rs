//! The internet, for CI jobs only. Connections are made from this host, so what matters is where they
//! may not go: this host itself, its network, and the services cloud machines have.
//!
//! The hub resolves each name once and connects to the very address it checked, so a name that changes
//! its mind (DNS rebinding) gains nothing. Exceptions come from a person, in the plugin's settings.
use compute_worker::{
    frame::Frame,
    net::{Conn, Table},
};
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{Arc, Mutex},
    time::Duration,
};

const TRY: Duration = Duration::from_secs(10);
const MAX_ADDRESSES: usize = 3;

/// What a person allowed in spite of the rules, and the ports of the hub itself.
#[derive(Default)]
pub struct Rules {
    allowed: Mutex<HashSet<(String, u16)>>,
    pub own_ports: Vec<u16>,
}

impl Rules {
    pub fn new(own_ports: Vec<u16>) -> Self {
        Self {
            allowed: Mutex::default(),
            own_ports,
        }
    }

    /// Entries such as `jenkins.lan:8080`, apart by spaces or commas. Returns those it can't use.
    pub fn set(&self, text: &str) -> Vec<String> {
        let (mut good, mut bad) = (HashSet::new(), Vec::new());
        for e in text.split([' ', ',', ';', '\n']).filter(|e| !e.is_empty()) {
            match target(e) {
                Some(t) => drop(good.insert(t)),
                None => bad.push(e.chars().take(80).collect()),
            }
        }
        *self.allowed.lock().unwrap() = good;
        bad
    }

    fn is_exception(&self, host: &str, port: u16) -> bool {
        let all = self.allowed.lock().unwrap();
        all.contains(&(host.to_string(), port))
    }
}

/// Splits `host:port`. An IPv6 address needs brackets.
pub fn target(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.rsplit_once(':')?;
    let port = port.parse().ok().filter(|p| *p != 0)?;
    let host = host.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        let ip: Ipv6Addr = v6.parse().ok()?;
        return Some((format!("[{ip}]"), port));
    }
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
    (!host.is_empty() && host.len() <= 253 && host.bytes().all(plain))
        .then(|| (host.to_string(), port))
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    let refused = match (a, b, c) {
        // This network, private, loopback, and multicast up to broadcast.
        (0 | 10 | 127, ..) | (224.., ..) => true,
        // Between a provider and its customers (CGNAT); also Tailscale and Alibaba's metadata.
        (100, 64..=127, _) => true,
        // Link-local, with most clouds' metadata.
        (169, 254, _) => true,
        (172, 16..=31, _) | (192, 168, _) => true,
        // Protocol assignments, documentation, 6to4 relays, benchmarks.
        (192, 0, 0 | 2) | (192, 88, 99) | (198, 18..=19, _) | (198, 51, 100) | (203, 0, 113) => {
            true
        }
        // Azure's metadata.
        (168, 63, 129) => true,
        _ => false,
    };
    !refused
}

/// Only plain public addresses. The forms of IPv6 that carry an IPv4 address (mapped, compatible,
/// NAT64, 6to4, Teredo) are refused as a whole.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => {
            let s = ip.segments();
            let global = s[0] & 0xe000 == 0x2000;
            let special = (s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
                || s[0] == 0x2002
                || (s[0] == 0x3fff && s[1] < 0x1000);
            global && !special
        }
    }
}

/// Addresses of this host's own network cards.
#[cfg(unix)]
fn own() -> HashSet<IpAddr> {
    let mut all = HashSet::new();
    unsafe {
        let mut list = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return all;
        }
        let mut at = list;
        while !at.is_null() {
            let a = (*at).ifa_addr;
            if !a.is_null() {
                match i32::from((*a).sa_family) {
                    libc::AF_INET => {
                        let a = a.cast::<libc::sockaddr_in>().read_unaligned();
                        let ip = Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                        all.insert(ip.into());
                    }
                    libc::AF_INET6 => {
                        let a = a.cast::<libc::sockaddr_in6>().read_unaligned();
                        all.insert(Ipv6Addr::from(a.sin6_addr.s6_addr).into());
                    }
                    _ => {}
                }
            }
            at = (*at).ifa_next;
        }
        libc::freeifaddrs(list);
    }
    all
}
/// Elsewhere, `connect` notices.
#[cfg(not(unix))]
fn own() -> HashSet<IpAddr> {
    HashSet::new()
}

type Resolve<'a> = &'a dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>>;

/// The addresses to try, all of them checked. Asks for the name once.
fn choose(rules: &Rules, to: &str, resolve: Resolve) -> Result<Vec<SocketAddr>, String> {
    let (host, port) = target(to).ok_or("not a usable address")?;
    if port == 25 {
        return Err("sending mail isn't allowed".into());
    }
    let exception = rules.is_exception(&host, port);
    let found = resolve(&host, port).map_err(|_| format!("{host}: name not found"))?;
    if found.is_empty() {
        return Err(format!("{host}: name not found"));
    }
    let own = own();
    let ok = |a: &SocketAddr| {
        let ip = a.ip().to_canonical();
        let here = ip.is_loopback() || ip.is_unspecified() || own.contains(&ip);
        if here && rules.own_ports.contains(&port) {
            return false;
        }
        exception || (public(a.ip()) && !own.contains(&ip))
    };
    let mut good: Vec<_> = found.into_iter().filter(ok).collect();
    good.truncate(MAX_ADDRESSES);
    if good.is_empty() {
        let hint = "allow it in Frogg Workers' settings if it is yours";
        return Err(format!("{host}:{port} is on a private network; {hint}"));
    }
    Ok(good)
}

fn system(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    Ok(format!("{host}:{port}").to_socket_addrs()?.collect())
}

fn connect(rules: &Rules, to: &str) -> Result<TcpStream, String> {
    let mut last = String::new();
    for a in choose(rules, to, &system)? {
        match TcpStream::connect_timeout(&a, TRY) {
            Ok(s) => {
                // A connection to oneself comes from the same address.
                let same = s
                    .local_addr()
                    .is_ok_and(|l| l.ip().to_canonical() == a.ip().to_canonical());
                let exception = target(to).is_some_and(|(h, p)| rules.is_exception(&h, p));
                if same && !exception {
                    return Err(format!("{to} is this host"));
                }
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
            Err(e) => last = format!("can't connect to {to}: {e}"),
        }
    }
    Err(last)
}

/// One CI job's connections.
pub struct Egress {
    pub table: Arc<Table>,
    /// None: the job has no network.
    rules: Option<Arc<Rules>>,
}

impl Egress {
    pub fn new(
        rules: Option<Arc<Rules>>,
        send: impl Fn(Frame) -> io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            table: Table::new(send),
            rules,
        }
    }

    /// Never waits.
    pub fn handle(&self, f: &Frame) {
        let Some(to) = self.table.handle(f) else {
            return;
        };
        let Some(conn) = self.table.add(f.stream) else {
            let (table, id) = (self.table.clone(), f.stream);
            std::thread::spawn(move || {
                let op = compute_worker::net::Op::Close;
                table.send(id, op, b"too many connections")
            });
            return;
        };
        let Some(rules) = self.rules.clone() else {
            std::thread::spawn(move || conn.refuse("this job has no network"));
            return;
        };
        std::thread::spawn(move || Self::serve(&rules, conn, &to));
    }

    fn serve(rules: &Rules, conn: Conn, to: &str) {
        match connect(rules, to) {
            Ok(s) if conn.opened().is_ok() => conn.carry(s, Vec::new(), false),
            Ok(_) => {}
            Err(why) => conn.refuse(&why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn only_public_addresses() {
        for bad in [
            "0.0.0.0",
            "10.1.2.3",
            "127.0.0.1",
            "127.9.9.9",
            "100.64.0.1",
            "100.100.100.200",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.0.1",
            "192.0.0.192",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "168.63.129.16",
            "224.0.0.1",
            "239.1.1.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:8.8.8.8",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
            "64:ff9b:1::1",
            "2002:7f00:1::",
            "2002:a00:1::1",
            "2001::1",
            "2001:db8::1",
            "3fff::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd00:ec2::254",
            "ff02::1",
            "100::1",
        ] {
            assert!(!public(ip(bad)), "{bad}");
        }
        for good in [
            "1.1.1.1",
            "8.8.8.8",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.0.1",
            "198.20.0.1",
            "223.255.255.255",
            "2606:4700::1111",
            "2a00::1",
        ] {
            assert!(public(ip(good)), "{good}");
        }
    }

    #[test]
    fn a_name_is_looked_up_once_and_only_checked_addresses_are_used() {
        let rules = Rules::default();
        let asked = Cell::new(0);
        // Public the first time, this host from then on.
        let rebinding = |_: &str, port| {
            asked.set(asked.get() + 1);
            let a = if asked.get() == 1 {
                "1.1.1.1"
            } else {
                "127.0.0.1"
            };
            Ok(vec![SocketAddr::new(ip(a), port)])
        };
        let got = choose(&rules, "evil.test:443", &rebinding).unwrap();
        assert_eq!((got[0].ip(), asked.get()), (ip("1.1.1.1"), 1));
        assert!(choose(&rules, "evil.test:443", &rebinding).is_err());
        // Several at once: the private ones are left out.
        let mixed = |_: &str, port| {
            let all = ["10.0.0.1", "::ffff:127.0.0.1", "1.1.1.1", "::1"];
            Ok(all.map(|a| SocketAddr::new(ip(a), port)).to_vec())
        };
        let got = choose(&rules, "evil.test:443", &mixed).unwrap();
        assert_eq!(got, [SocketAddr::new(ip("1.1.1.1"), 443)]);
    }

    #[test]
    fn odd_ways_to_write_this_host_are_refused() {
        let rules = Rules::default();
        for to in [
            "127.0.0.1:80",
            "localhost:80",
            "LOCALHOST.:80",
            "2130706433:80",
            "0x7f.1:80",
            "0177.0.0.1:80",
            "127.1:80",
            "0:80",
            "[::1]:80",
            "[::ffff:127.0.0.1]:80",
            "[::ffff:7f00:1]:80",
            "169.254.169.254:80",
            "a b:80",
            "a/b:80",
            "a:0",
            "a",
            ":80",
            "user@1.1.1.1:80",
            "1.1.1.1:25",
            "[fe80::1%eth0]:80",
        ] {
            assert!(choose(&rules, to, &system).is_err(), "{to}");
        }
        // Every address this host has, public or not.
        for a in own() {
            let to = SocketAddr::new(a, 80).to_string();
            assert!(choose(&rules, &to, &system).is_err(), "{to}");
        }
        assert!(!own().is_empty());
        let one = |_: &str, port| Ok(vec![SocketAddr::new(ip("1.1.1.1"), port)]);
        assert!(choose(&rules, "example.com:443", &one).is_ok());
    }

    #[test]
    fn exceptions_are_exact_and_never_reach_the_hub_itself() {
        let rules = Rules::new(vec![6970, 6971]);
        let bad = rules.set("Jenkins.lan:8080, 127.0.0.1:9000 nonsense 127.0.0.1:6971");
        assert_eq!(bad, ["nonsense"]);
        let lan = |_: &str, port| Ok(vec![SocketAddr::new(ip("192.168.1.5"), port)]);
        assert!(choose(&rules, "jenkins.lan:8080", &lan).is_ok());
        assert!(choose(&rules, "jenkins.lan:8081", &lan).is_err());
        assert!(choose(&rules, "192.168.1.5:8080", &lan).is_err());
        assert!(choose(&rules, "x.jenkins.lan:8080", &lan).is_err());
        assert!(choose(&rules, "127.0.0.1:9000", &system).is_ok());
        assert!(choose(&rules, "localhost:9000", &system).is_err());
        assert!(choose(&rules, "127.0.0.1:6971", &system).is_err());
        rules.set("");
        assert!(choose(&rules, "jenkins.lan:8080", &lan).is_err());
    }
}
