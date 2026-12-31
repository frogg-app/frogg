//! Carries the encrypted link through a web tunnel or reverse proxy, as a WebSocket. The link is
//! TCP on both sides, so each end puts a local connection in front of the WebSocket. Neither the
//! WebSocket nor TLS is trusted with anything: Noise inside them keeps the two ends honest.
use base64::{engine::general_purpose::STANDARD, Engine};
use rustls::{pki_types::ServerName, ClientConfig, ClientConnection, RootCertStore};
use sha1::{Digest, Sha1};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Addresses with this port are reached over HTTPS; all others over plain TCP.
pub const HTTPS: &str = "443";
pub const PATH: &str = "/worker";
/// For the first messages only: after them, `Link` watches for silence.
const TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const STALLED: Duration = Duration::from_secs(35);
const MAX_HEAD: usize = 8192;
const CHUNK: usize = 32 * 1024;

const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// The socket itself, not a copy: on Windows a copy keeps the read limit it was made with, so
/// clearing it on the original left quiet connections to end after `TIMEOUT`.
struct Shared(Arc<TcpStream>);

impl Read for Shared {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(b)
    }
}

type Sender = Arc<Mutex<Box<dyn Write + Send>>>;

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

/// The host of an address that is reached over HTTPS.
pub fn web_host(address: &str) -> Option<&str> {
    let (host, port) = address.rsplit_once(':')?;
    (port == HTTPS).then_some(host)
}

/// The value of a header in a request or answer.
pub fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (n, v) = l.split_once(':')?;
        n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn accept_key(key: &str) -> String {
    let guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    STANDARD.encode(Sha1::digest(format!("{key}{guid}")))
}

/// Worker's side: `s` is connected to `host`. Gives a connection that speaks plain link.
pub fn connect(s: TcpStream, host: &str) -> io::Result<TcpStream> {
    let roots = webpki_roots::TLS_SERVER_ROOTS.to_vec();
    connect_trusting(s, host, RootCertStore { roots })
}

fn connect_trusting(mut s: TcpStream, host: &str, roots: RootCertStore) -> io::Result<TcpStream> {
    prepare(&s)?;
    // Post-quantum key exchange would need another TLS library, and Noise is what protects the link.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = host.trim_start_matches('[').trim_end_matches(']');
    let name = ServerName::try_from(name.to_string()).map_err(io::Error::other)?;
    let mut tls = ClientConnection::new(Arc::new(config), name).map_err(io::Error::other)?;
    while tls.is_handshaking() {
        tls.complete_io(&mut s)?;
    }
    let tls = Arc::new(Mutex::new(tls));
    let write = TlsWrite {
        tls: tls.clone(),
        out: Arc::new(Mutex::new(s.try_clone()?)),
    };
    let s = Arc::new(s);
    let read = TlsRead {
        tls,
        from: Shared(s.clone()),
        out: write.clone(),
        raw: Vec::new(),
    };
    open(s, Box::new(read), Box::new(write), host)
}

fn prepare(s: &TcpStream) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(TIMEOUT))?;
    s.set_write_timeout(Some(STALLED))
}

/// `read` has to read from `s` itself.
fn open(
    s: Arc<TcpStream>,
    mut read: Box<dyn Read + Send>,
    mut write: Box<dyn Write + Send>,
    host: &str,
) -> io::Result<TcpStream> {
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|e| io::Error::other(e.to_string()))?;
    let key = STANDARD.encode(nonce);
    let request = format!(
        "GET {PATH} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: frogg-worker\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    write.write_all(request.as_bytes())?;
    write.flush()?;
    // One byte at a time, so nothing after the head is taken.
    let (mut head, mut b) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") {
        read.read_exact(&mut b)?;
        head.push(b[0]);
        if head.len() > MAX_HEAD {
            return Err(bad("the web address gave too long an answer"));
        }
    }
    let head = String::from_utf8_lossy(&head);
    let status = head.split(' ').nth(1).unwrap_or_default();
    if status != "101" {
        return Err(bad(&format!(
            "the web address answered {status} instead of Frogg Workers"
        )));
    }
    if header(&head, "Sec-WebSocket-Accept") != Some(&accept_key(&key)) {
        return Err(bad("the web address does not pass WebSockets on"));
    }
    bridge(s, read, write, true)
}

/// Whether a request asks for the worker connection.
pub fn wants(head: &str) -> bool {
    let mut first = head.split(' ');
    first.next() == Some("GET")
        && first.next() == Some(PATH)
        && header(head, "Upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
}

/// Hub's side, after reading the request.
pub fn accept(mut s: TcpStream, head: &str) -> io::Result<TcpStream> {
    let key = header(head, "Sec-WebSocket-Key").ok_or_else(|| bad("no WebSocket key"))?;
    prepare(&s)?;
    write!(
        s,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(key)
    )?;
    let (write, s) = (Box::new(s.try_clone()?), Arc::new(s));
    bridge(s.clone(), Box::new(Shared(s)), write, false)
}

/// A connected pair on this machine. Someone else's connection is not taken for ours.
fn pair() -> io::Result<(TcpStream, TcpStream)> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let near = TcpStream::connect(l.local_addr()?)?;
    let ours = near.local_addr()?;
    loop {
        let (far, from) = l.accept()?;
        if from == ours {
            near.set_nodelay(true)?;
            far.set_nodelay(true)?;
            return Ok((near, far));
        }
    }
}

/// Ends when either side does. The link notices silence, and closes its end.
fn bridge(
    s: Arc<TcpStream>,
    read: Box<dyn Read + Send>,
    write: Box<dyn Write + Send>,
    mask: bool,
) -> io::Result<TcpStream> {
    s.set_read_timeout(None)?;
    let (near, far) = pair()?;
    let write: Sender = Arc::new(Mutex::new(write));
    let (mut from, mut to) = (far.try_clone()?, far);
    let (out, socket) = (write.clone(), s.clone());
    std::thread::spawn(move || {
        let mut b = vec![0; CHUNK];
        while let Ok(n @ 1..) = from.read(&mut b) {
            if send(&out, BINARY, &b[..n], mask).is_err() {
                break;
            }
        }
        let _ = send(&out, CLOSE, &[], mask);
        let _ = socket.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    });
    std::thread::spawn(move || {
        let _ = receive(read, &mut to, &write, mask);
        let _ = to.shutdown(Shutdown::Both);
        let _ = s.shutdown(Shutdown::Both);
    });
    Ok(near)
}

fn send(to: &Sender, kind: u8, data: &[u8], mask: bool) -> io::Result<()> {
    let mut f = Vec::with_capacity(data.len() + 14);
    f.push(0x80 | kind);
    let m = if mask { 0x80 } else { 0 };
    match data.len() {
        n @ 0..=125 => f.push(m | n as u8),
        n @ 126..=0xffff => {
            f.push(m | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(m | 127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    if mask {
        let mut key = [0; 4];
        getrandom::fill(&mut key).map_err(|e| io::Error::other(e.to_string()))?;
        f.extend_from_slice(&key);
        f.extend(data.iter().zip(key.iter().cycle()).map(|(d, k)| d ^ k));
    } else {
        f.extend_from_slice(data);
    }
    let mut w = to.lock().unwrap();
    w.write_all(&f)?;
    w.flush()
}

/// Messages are only a way to carry bytes, so where one ends makes no difference.
fn receive(
    mut from: Box<dyn Read + Send>,
    to: &mut TcpStream,
    reply: &Sender,
    mask: bool,
) -> io::Result<()> {
    let mut b = vec![0; CHUNK];
    loop {
        let mut h = [0; 2];
        from.read_exact(&mut h)?;
        let kind = h[0] & 15;
        let mut left = match h[1] & 127 {
            126 => {
                let mut n = [0; 2];
                from.read_exact(&mut n)?;
                u16::from_be_bytes(n) as u64
            }
            127 => {
                let mut n = [0; 8];
                from.read_exact(&mut n)?;
                u64::from_be_bytes(n)
            }
            n => n as u64,
        };
        let mut key = [0; 4];
        if h[1] & 0x80 != 0 {
            from.read_exact(&mut key)?;
        }
        if kind >= CLOSE && left > 125 {
            return Err(bad("control frame too long"));
        }
        let mut at = 0;
        let mut whole = Vec::new();
        while left > 0 {
            let n = left.min(CHUNK as u64) as usize;
            // What is there already goes on at once, also when the frame isn't complete.
            let n = from.read(&mut b[..n])?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            for d in &mut b[..n] {
                *d ^= key[at % 4];
                at += 1;
            }
            left -= n as u64;
            if kind < CLOSE {
                to.write_all(&b[..n])?;
            } else {
                whole.extend_from_slice(&b[..n]);
            }
        }
        match kind {
            0..=BINARY | PONG => {}
            PING => send(reply, PONG, &whole, mask)?,
            CLOSE => return Ok(()),
            _ => return Err(bad("unknown frame")),
        }
    }
}

/// The two halves of a TLS connection, for a thread each. rustls has no such split.
#[derive(Clone)]
struct TlsWrite {
    tls: Arc<Mutex<ClientConnection>>,
    /// Taken before `tls`, which keeps records in order without holding up reading.
    out: Arc<Mutex<TcpStream>>,
}

struct TlsRead {
    tls: Arc<Mutex<ClientConnection>>,
    from: Shared,
    out: TlsWrite,
    raw: Vec<u8>,
}

impl Write for TlsWrite {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.tls.lock().unwrap().writer().write(b)?;
        self.flush()?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut out = self.out.lock().unwrap();
        let mut records = Vec::new();
        {
            let mut tls = self.tls.lock().unwrap();
            while tls.wants_write() {
                tls.write_tls(&mut records)?;
            }
        }
        out.write_all(&records)
    }
}

impl Read for TlsRead {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            let answer = {
                let mut tls = self.tls.lock().unwrap();
                match tls.reader().read(b) {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    done => return done,
                }
                // Only as much as it takes, since it refuses more while plain text waits.
                let mut rest = &self.raw[..];
                if !rest.is_empty() {
                    tls.read_tls(&mut rest)?;
                    let used = self.raw.len() - rest.len();
                    self.raw.drain(..used);
                    tls.process_new_packets().map_err(io::Error::other)?;
                }
                tls.wants_write()
            };
            if answer {
                self.out.flush()?;
            }
            if self.raw.is_empty() && !self.has_plain()? {
                let mut more = vec![0; CHUNK];
                let n = self.from.read(&mut more)?;
                if n == 0 {
                    return Ok(0);
                }
                more.truncate(n);
                self.raw = more;
            }
        }
    }
}

impl TlsRead {
    /// Whether decrypted data waits, so that the next step isn't to wait for the network.
    fn has_plain(&self) -> io::Result<bool> {
        let mut tls = self.tls.lock().unwrap();
        let state = tls.process_new_packets().map_err(io::Error::other)?;
        Ok(state.plaintext_bytes_to_read() > 0 || state.peer_has_closed())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        frame::{Frame, Kind},
        keys,
        link::Link,
    };

    #[test]
    fn only_the_https_port_is_a_web_address() {
        assert_eq!(web_host("w.example.com:443"), Some("w.example.com"));
        assert_eq!(web_host("10.0.0.2:6970"), None);
        assert_eq!(web_host("10.0.0.2:4430"), None);
    }

    #[test]
    fn answers_as_the_standard_says() {
        let accept = accept_key("dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn wants_needs_the_path_and_the_upgrade() {
        assert!(wants("GET /worker HTTP/1.1\r\nupgrade: WebSocket\r\n\r\n"));
        assert!(!wants("GET /worker HTTP/1.1\r\n\r\n"));
        assert!(!wants(
            "GET /download/a HTTP/1.1\r\nUpgrade: websocket\r\n\r\n"
        ));
    }

    fn read_head(s: &mut TcpStream) -> String {
        let (mut head, mut b) = (Vec::new(), [0]);
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).unwrap();
            head.push(b[0]);
        }
        String::from_utf8(head).unwrap()
    }

    const N: u32 = 300;

    /// Both ends send all they have at the same time.
    fn exchange(mut link: Link) -> Link {
        let size = |i: u32| (i as usize * 97) % crate::frame::MAX_DATA;
        let w = link.writer.clone();
        let sending = std::thread::spawn(move || {
            for i in 0..N {
                w.send(&Frame::new(Kind::Data, i, vec![i as u8; size(i)]))
                    .unwrap();
            }
        });
        for i in 0..N {
            let f = link.reader.recv().unwrap();
            assert_eq!((f.stream, f.data.len()), (i, size(i)));
            assert!(f.data.iter().all(|b| *b == i as u8));
        }
        sending.join().unwrap();
        link
    }

    /// `join` is the worker's way to a hub that listens at the address it gets.
    fn check(join: impl FnOnce(std::net::SocketAddr) -> TcpStream) {
        let dir = tempfile::tempdir().unwrap();
        let hub = keys::load_or_create(&dir.path().join("hub")).unwrap();
        let worker = keys::load_or_create(&dir.path().join("worker")).unwrap();
        let public = hub.public.clone();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let far = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().0;
            let head = read_head(&mut s);
            assert!(wants(&head));
            let link = exchange(Link::accept(accept(s, &head).unwrap(), &hub).unwrap());
            // A quiet connection stays.
            std::thread::sleep(TIMEOUT * 3 / 2);
            let mut link = exchange(link);
            // The worker going away is noticed here.
            assert!(link.reader.recv().is_err());
        });
        let link = exchange(Link::connect(join(at), &worker, &public).unwrap());
        std::thread::sleep(TIMEOUT * 3 / 2);
        let link = exchange(link);
        link.writer.close();
        far.join().unwrap();
    }

    #[test]
    fn carries_the_link_both_ways_at_once() {
        check(|at| {
            let s = TcpStream::connect(at).unwrap();
            prepare(&s).unwrap();
            let (w, s) = (s.try_clone().unwrap(), Arc::new(s));
            open(s.clone(), Box::new(Shared(s)), Box::new(w), "x").unwrap()
        });
    }

    #[test]
    fn carries_a_pairing_code() {
        use crate::pairing::{is_pairing, join, tidy, Desk};
        let desk = Desk::default();
        let code = tidy(&desk.open().unwrap()).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        prepare(&s).unwrap();
        let hub_key = std::thread::scope(|t| {
            t.spawn(|| {
                let mut s = l.accept().unwrap().0;
                let head = read_head(&mut s);
                let s = accept(s, &head).unwrap();
                assert!(is_pairing(&s));
                desk.accept(s, &[7; 32], |_, _| Ok(())).unwrap();
            });
            let (w, s) = (s.try_clone().unwrap(), Arc::new(s));
            let s = open(s.clone(), Box::new(Shared(s)), Box::new(w), "x").unwrap();
            join(s, &code, &[9; 32], b"").unwrap()
        });
        assert_eq!(hub_key, [7; 32]);
    }

    /// A proxy that takes TLS and passes the rest on, as a tunnel does.
    #[test]
    fn carries_the_link_through_a_tls_proxy() {
        let made = rcgen::generate_simple_self_signed(["w.test".to_string()]).unwrap();
        let cert = made.cert.der().clone();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(made.signing_key.serialize_der().into());
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(cert).unwrap();
        check(|hub| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            std::thread::spawn(move || {
                let mut web = l.accept().unwrap().0;
                let mut hub = TcpStream::connect(hub).unwrap();
                let mut tls = rustls::ServerConnection::new(Arc::new(config)).unwrap();
                let short = Some(Duration::from_millis(1));
                while tls.is_handshaking() {
                    tls.complete_io(&mut web).unwrap();
                }
                web.set_read_timeout(short).unwrap();
                hub.set_read_timeout(short).unwrap();
                let waits = |e: &io::Error| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    )
                };
                let mut b = [0; 5000];
                loop {
                    match tls.read_tls(&mut web) {
                        Ok(0) => return,
                        Err(e) if !waits(&e) => return,
                        _ => {}
                    }
                    // Also what came along with the end of the handshake.
                    let n = tls.process_new_packets().unwrap().plaintext_bytes_to_read();
                    let mut plain = vec![0; n];
                    tls.reader().read_exact(&mut plain).unwrap();
                    if hub.write_all(&plain).is_err() {
                        return;
                    }
                    match hub.read(&mut b) {
                        Ok(0) => return,
                        Ok(n) => tls.writer().write_all(&b[..n]).unwrap(),
                        Err(e) if waits(&e) => {}
                        Err(_) => return,
                    }
                    while tls.wants_write() {
                        match tls.write_tls(&mut web) {
                            Err(e) if !waits(&e) => return,
                            _ => {}
                        }
                    }
                }
            });
            connect_trusting(s, "w.test", roots).unwrap()
        });
    }

    /// Needs the internet: `cargo test --lib -- --ignored`.
    #[test]
    #[ignore]
    fn a_real_site_that_is_no_hub_says_so() {
        let s = TcpStream::connect("www.cloudflare.com:443").unwrap();
        let e = connect(s, "www.cloudflare.com").unwrap_err().to_string();
        assert!(e.contains("instead of Frogg Workers"), "{e}");
    }
}
