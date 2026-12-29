//! The HTTP proxy CI jobs use, inside the guest. Takes `CONNECT` and plain `http://` requests, and has
//! the hub make the connections (`net`). Decides nothing itself: a job could get around it anyway.
use crate::net::Table;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc,
    },
    time::Duration,
};

const MAX_HEAD: usize = 64 * 1024;
/// Longer than the hub tries.
const ANSWER: Duration = Duration::from_secs(40);

/// Runs until the program ends. Returns the port.
pub fn start(table: Arc<Table>) -> io::Result<u16> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let port = l.local_addr()?.port();
    let next = AtomicU32::new(1);
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (table, id) = (table.clone(), next.fetch_add(1, Ordering::Relaxed));
            std::thread::spawn(move || serve(s, &table, id));
        }
    });
    Ok(port)
}

/// Where to, what to send there first, and whether it is a tunnel.
#[derive(Debug, PartialEq)]
struct Request {
    to: String,
    first: Vec<u8>,
    tunnel: bool,
}

/// `head` ends with the empty line; `rest` came after it.
fn parse(head: &[u8], rest: &[u8]) -> Option<Request> {
    let head = std::str::from_utf8(head).ok()?;
    let (line, headers) = head.split_once("\r\n")?;
    let mut words = line.split(' ');
    let (method, target, version) = (words.next()?, words.next()?, words.next()?);
    if method == "CONNECT" {
        return Some(Request {
            to: target.into(),
            first: rest.to_vec(),
            tunnel: true,
        });
    }
    let after = target
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("http://"))
        .map(|_| &target[7..])?;
    let at = after.find(['/', '?']).unwrap_or(after.len());
    let (host, path) = after.split_at(at);
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let has_port = host
        .rsplit_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let to = if has_port {
        host.to_string()
    } else {
        format!("{host}:80")
    };
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut first = format!("{method} {slash}{path} {version}\r\n");
    let upgrade = headers
        .lines()
        .any(|h| h.to_ascii_lowercase().starts_with("upgrade:"));
    for h in headers.lines().filter(|h| !h.is_empty()) {
        let name = h.split(':').next().unwrap_or("").to_ascii_lowercase();
        let ours = name.starts_with("proxy-") || (name == "connection" && !upgrade);
        if !ours {
            first += h;
            first += "\r\n";
        }
    }
    // The next request may be for another host, so it needs its own connection.
    if !upgrade {
        first += "Connection: close\r\n";
    }
    let mut first = (first + "\r\n").into_bytes();
    first.extend_from_slice(rest);
    Some(Request {
        to,
        first,
        tunnel: false,
    })
}

fn read(s: &mut TcpStream) -> io::Result<Option<Request>> {
    let mut b = Vec::new();
    let mut part = [0; 8192];
    loop {
        let n = s.read(&mut part)?;
        if n == 0 || b.len() > MAX_HEAD {
            return Ok(None);
        }
        let from = b.len().saturating_sub(3);
        b.extend_from_slice(&part[..n]);
        if let Some(i) = b[from..].windows(4).position(|w| w == b"\r\n\r\n") {
            let (head, rest) = b.split_at(from + i + 4);
            return Ok(parse(head, rest));
        }
    }
}

fn answer(s: &mut TcpStream, status: &str, text: &str) {
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}\n",
        text.len() + 1
    );
}

fn serve(mut s: TcpStream, table: &Arc<Table>, id: u32) {
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
    let Ok(request) = read(&mut s) else { return };
    let Some(r) = request else {
        return answer(
            &mut s,
            "400 Bad Request",
            "Frogg Worker: not a proxy request",
        );
    };
    let Some(conn) = table.add(id) else {
        return answer(
            &mut s,
            "503 Service Unavailable",
            "Frogg Worker: too many connections",
        );
    };
    if let Err(why) = conn.open(&r.to, ANSWER) {
        return answer(&mut s, "502 Bad Gateway", &format!("Frogg Worker: {why}"));
    }
    if r.tunnel
        && s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .is_err()
    {
        return conn.refuse("");
    }
    let _ = s.set_read_timeout(None);
    conn.carry(s, r.first, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_kinds_of_request() {
        let r = parse(b"CONNECT a.b:443 HTTP/1.1\r\nHost: x\r\n\r\n", b"tls").unwrap();
        assert_eq!(
            (r.to.as_str(), &r.first[..], r.tunnel),
            ("a.b:443", &b"tls"[..], true)
        );
        let head = b"POST http://u:p@a.b/x?y HTTP/1.1\r\nHost: a.b\r\nProxy-Authorization: z\r\nConnection: keep-alive\r\n\r\n";
        let r = parse(head, b"body").unwrap();
        assert_eq!(r.to, "a.b:80");
        assert_eq!(
            String::from_utf8(r.first).unwrap(),
            "POST /x?y HTTP/1.1\r\nHost: a.b\r\nConnection: close\r\n\r\nbody"
        );
        let to = |t: &str| parse(format!("GET {t} HTTP/1.1\r\n\r\n").as_bytes(), b"").map(|r| r.to);
        assert_eq!(to("http://a.b:8080").as_deref(), Some("a.b:8080"));
        assert_eq!(to("HTTP://[::1]?q").as_deref(), Some("[::1]:80"));
        assert_eq!(to("/local"), None);
        assert_eq!(to("ftp://a/b"), None);
    }
}
