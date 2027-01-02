//! Pairing with a short code in place of the long link. A person makes the code in Frogg and types it on
//! the PC, with the host's address. The two ends prove to each other that they know it and swap their
//! long-term keys, which is all the link and the approval did. After that they connect as always.
//!
//! The code is short enough to guess, so it never travels, not even hashed: SPAKE2 gives someone in the
//! middle, or a stranger who connects, one guess for each try, and nothing to work on afterwards. The
//! hub allows [`TRIES`] for a code, and a code works once, for [`LIFE`].
//!
//!   worker -> hub   MAGIC, its half
//!   hub -> worker   1, its half, the hub's key, proof | 0 when there is no code now
//!   worker -> hub   the worker's key, proof, what it says about itself
//!   hub -> worker   1
use crate::{
    keys,
    link::{recv_raw, send_raw},
};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity, Password, Spake2};
use std::{
    io,
    net::TcpStream,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAGIC: &[u8; 8] = b"fw-pair1";
const HALF: usize = 33;
const KEY: usize = 32;
const PROOF: usize = 32;
/// Letters and digits of a code: 40 bits.
const LENGTH: usize = 8;
pub const LIFE: Duration = Duration::from_secs(10 * 60);
const TRIES: u32 = 20;
const LIMIT: Duration = Duration::from_secs(15);

fn denied(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// `K7QF-2M9P` as it is used: small letters, no dash. None unless it has the form of a code.
pub fn tidy(code: &str) -> Option<String> {
    let code: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_lowercase() {
            'o' => '0', // never in a code, and easily taken for one another
            c => c,
        })
        .collect();
    let whole = code.len() == LENGTH && code.bytes().all(|b| keys::ALPHABET.contains(&b));
    whole.then_some(code)
}

/// The addresses to try for what a person typed, best first. A name without a port is a tunnel's web
/// address or this network's; 443 means the web, with TLS (see `ws::web_host`).
pub fn addresses(typed: &str) -> Vec<String> {
    let text = typed.trim().trim_end_matches('/');
    let (web, host) = match text.split_once("://") {
        Some(("https", h)) => (true, h),
        Some(("http", h)) => (false, h),
        Some(_) => return Vec::new(),
        None => (false, text),
    };
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let v6 = bare.parse::<std::net::Ipv6Addr>().is_ok();
    let ok = |c: char| c.is_ascii_alphanumeric() || "-._:[]".contains(c);
    if host.is_empty() || !host.chars().all(ok) {
        return Vec::new();
    }
    if v6 {
        return vec![format!("[{bare}]:6970")];
    }
    if let Some((name, port)) = host.rsplit_once(':') {
        let good = !name.is_empty() && port.parse::<u16>().is_ok_and(|p| p > 0);
        return good.then(|| host.to_owned()).into_iter().collect();
    }
    let (secure, plain) = (format!("{host}:443"), format!("{host}:6970"));
    let local = host.parse::<std::net::Ipv4Addr>().is_ok()
        || !host.contains('.')
        || [".local", ".lan", ".home", ".internal"]
            .iter()
            .any(|e| host.ends_with(e));
    match (web, local) {
        (true, _) => vec![secure],
        (false, true) => vec![plain],
        (false, false) => vec![secure, plain],
    }
}

fn proof(secret: &[u8], parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("any length");
    for p in parts {
        mac.update(&(p.len() as u32).to_be_bytes());
        mac.update(p);
    }
    mac
}

fn identities() -> (Identity, Identity) {
    (
        Identity::new(b"frogg-worker"),
        Identity::new(b"frogg-workers-hub"),
    )
}

fn limit(s: &TcpStream) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(LIMIT))?;
    s.set_write_timeout(Some(LIMIT))
}

/// The worker's side: gives the hub's key once both have proved that they know the code.
pub fn join(mut s: TcpStream, code: &str, own_key: &[u8], about: &[u8]) -> io::Result<Vec<u8>> {
    limit(&s)?;
    let (a, b) = identities();
    let (state, mine) = Spake2::<Ed25519Group>::start_a(&Password::new(code), &a, &b);
    send_raw(&mut s, &[&MAGIC[..], &mine].concat())?;
    // A hub from before codes hangs up here.
    let answer = recv_raw(&mut s)
        .map_err(|_| io::Error::other("That host didn't answer to a code. Update its Frogg Workers plugin, or pair with the link."))?;
    if answer == [0] {
        return Err(denied(
            "That host has no code waiting. Make a new one in Frogg.",
        ));
    }
    if answer.len() != 1 + HALF + KEY + PROOF || answer[0] != 1 {
        return Err(io::Error::other(
            "That host gave an answer that makes no sense.",
        ));
    }
    let (theirs, rest) = answer[1..].split_at(HALF);
    let (hub_key, hub_proof) = rest.split_at(KEY);
    let wrong = || denied("That code isn't right. Check it, or make a new one in Frogg.");
    let secret = state.finish(theirs).map_err(|_| wrong())?;
    proof(&secret, &[b"hub", &mine, theirs, hub_key])
        .verify_slice(hub_proof)
        .map_err(|_| wrong())?;
    let own = proof(
        &secret,
        &[b"worker", &mine, theirs, hub_key, own_key, about],
    );
    let own = own.finalize().into_bytes();
    send_raw(&mut s, &[own_key, &own[..], about].concat())?;
    match recv_raw(&mut s)?[..] {
        [1] => Ok(hub_key.to_vec()),
        _ => Err(io::Error::other(
            "That host didn't finish pairing. Try again.",
        )),
    }
}

/// Whether a connection starts with [`MAGIC`] and not a handshake, whose first message is longer.
pub fn is_pairing(s: &TcpStream) -> bool {
    let _ = s.set_read_timeout(Some(LIMIT));
    let until = Instant::now() + LIMIT;
    let mut b = [0; 2];
    loop {
        match s.peek(&mut b) {
            Ok(2) => return usize::from(u16::from_be_bytes(b)) == MAGIC.len() + HALF,
            Ok(1) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            _ => return false,
        }
    }
}

struct Code {
    text: String,
    until: Instant,
    tries: u32,
}

/// The hub's side: the one code that counts now, if any.
#[derive(Default)]
pub struct Desk(Mutex<Option<Code>>);

impl Desk {
    /// A new code, in place of the last one, written as people read it.
    pub fn open(&self) -> io::Result<String> {
        let mut random = [0; LENGTH];
        getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
        // 256 is a multiple of the 32 characters, so each is as likely.
        let text: String = random
            .iter()
            .map(|b| keys::ALPHABET[usize::from(b & 31)] as char)
            .collect();
        let shown = format!("{}-{}", &text[..4], &text[4..]).to_uppercase();
        *self.0.lock().unwrap() = Some(Code {
            text,
            until: Instant::now() + LIFE,
            tries: TRIES,
        });
        Ok(shown)
    }

    /// The code for one more try.
    fn take(&self) -> Option<String> {
        let mut now = self.0.lock().unwrap();
        let code = now
            .as_mut()
            .filter(|c| c.tries > 0 && Instant::now() < c.until)?;
        code.tries -= 1;
        Some(code.text.clone())
    }

    /// Ends the code that was used. False when it was used or replaced meanwhile.
    fn spend(&self, text: &str) -> bool {
        let mut now = self.0.lock().unwrap();
        let mine = now.as_ref().is_some_and(|c| c.text == text);
        if mine {
            *now = None;
        }
        mine
    }

    /// Lets in the worker that knows the code: `admit` gets its key and what it says about itself.
    pub fn accept(
        &self,
        mut s: TcpStream,
        own_key: &[u8],
        admit: impl FnOnce(&[u8], &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        limit(&s)?;
        let first = recv_raw(&mut s)?;
        let theirs = first
            .strip_prefix(&MAGIC[..])
            .filter(|h| h.len() == HALF)
            .ok_or_else(|| denied("not a pairing request"))?;
        let Some(code) = self.take() else {
            return send_raw(&mut s, &[0]);
        };
        let (a, b) = identities();
        let (state, mine) = Spake2::<Ed25519Group>::start_b(&Password::new(&code), &a, &b);
        let secret = state.finish(theirs).map_err(|_| denied("bad request"))?;
        let own = proof(&secret, &[b"hub", theirs, &mine, own_key]);
        let own = own.finalize().into_bytes();
        send_raw(&mut s, &[&[1][..], &mine, own_key, &own].concat())?;
        let last = recv_raw(&mut s)?;
        if last.len() < KEY + PROOF {
            return Err(denied("bad request"));
        }
        let (key, rest) = last.split_at(KEY);
        let (their_proof, about) = rest.split_at(PROOF);
        proof(&secret, &[b"worker", theirs, &mine, own_key, key, about])
            .verify_slice(their_proof)
            .map_err(|_| denied("wrong code"))?;
        if !self.spend(&code) {
            return Err(denied("the code was used already"));
        }
        admit(key, about)?;
        send_raw(&mut s, &[1])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const HUB: [u8; KEY] = [7; KEY];
    const WORKER: [u8; KEY] = [9; KEY];

    fn sockets() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (c, l.accept().unwrap().0)
    }

    /// One try with `code`: what the worker got, and whom the hub let in.
    fn attempt(desk: &Desk, code: &str) -> (io::Result<Vec<u8>>, Option<(Vec<u8>, Vec<u8>)>) {
        let (c, s) = sockets();
        std::thread::scope(|t| {
            let worker = t.spawn(|| join(c, code, &WORKER, b"about"));
            assert!(is_pairing(&s));
            let mut let_in = None;
            let _ = desk.accept(s, &HUB, |key, about| {
                let_in = Some((key.to_vec(), about.to_vec()));
                Ok(())
            });
            (worker.join().unwrap(), let_in)
        })
    }

    #[test]
    fn swaps_keys_once_for_the_right_code() {
        let desk = Desk::default();
        let code = tidy(&desk.open().unwrap()).unwrap();
        let (got, let_in) = attempt(&desk, &code);
        assert_eq!(got.unwrap(), HUB);
        assert_eq!(let_in, Some((WORKER.to_vec(), b"about".to_vec())));
        let (again, let_in) = attempt(&desk, &code);
        assert!(again.unwrap_err().to_string().contains("no code waiting"));
        assert_eq!(let_in, None);
    }

    #[test]
    fn a_wrong_code_lets_nobody_in_and_runs_out() {
        let desk = Desk::default();
        let code = tidy(&desk.open().unwrap()).unwrap();
        let wrong = if code == "aaaaaaaa" {
            "bbbbbbbb"
        } else {
            "aaaaaaaa"
        };
        for _ in 0..TRIES {
            let (got, let_in) = attempt(&desk, wrong);
            assert!(got.unwrap_err().to_string().contains("isn't right"));
            assert_eq!(let_in, None);
        }
        // Even the right one is too late now.
        assert!(attempt(&desk, &code).0.is_err());
    }

    #[test]
    fn a_changed_key_is_noticed() {
        // Someone in the middle passes all on, but puts their own key in place of one of the two.
        for change_hub in [true, false] {
            let desk = Desk::default();
            let code = tidy(&desk.open().unwrap()).unwrap();
            let ((worker_end, mut near), (mut far, hub_end)) = (sockets(), sockets());
            std::thread::scope(|t| {
                let worker = t.spawn(|| join(worker_end, &code, &WORKER, b""));
                let hub = t.spawn(|| desk.accept(hub_end, &HUB, |_, _| Ok(())));
                send_raw(&mut far, &recv_raw(&mut near).unwrap()).unwrap();
                let mut answer = recv_raw(&mut far).unwrap();
                if change_hub {
                    answer[1 + HALF] ^= 1;
                }
                send_raw(&mut near, &answer).unwrap();
                if !change_hub {
                    let mut last = recv_raw(&mut near).unwrap();
                    last[0] ^= 1;
                    send_raw(&mut far, &last).unwrap();
                    assert!(hub.join().unwrap().is_err());
                }
                drop((near, far));
                assert!(worker.join().unwrap().is_err());
            });
        }
    }

    #[test]
    fn an_old_code_and_a_replaced_one_do_not_count() {
        let desk = Desk::default();
        assert!(desk.take().is_none());
        let first = tidy(&desk.open().unwrap()).unwrap();
        desk.open().unwrap();
        assert!(attempt(&desk, &first).0.is_err());
        desk.0.lock().unwrap().as_mut().unwrap().until = Instant::now();
        assert!(desk.take().is_none());
    }

    #[test]
    fn a_handshake_is_not_taken_for_pairing() {
        let (mut c, s) = sockets();
        send_raw(&mut c, &[0; 48]).unwrap();
        assert!(!is_pairing(&s));
    }

    #[test]
    fn reads_what_people_type() {
        assert_eq!(tidy(" k7qf-2M9p ").as_deref(), Some("k7qf2m9p"));
        assert_eq!(tidy("KO00 2222").as_deref(), Some("k0002222"));
        for bad in ["", "K7QF", "K7QF-2M9P2", "K7QF-2M9!"] {
            assert_eq!(tidy(bad), None, "{bad}");
        }
        let to = |t: &str| addresses(t).join(" ");
        assert_eq!(
            to("workers.frogg.dev"),
            "workers.frogg.dev:443 workers.frogg.dev:6970"
        );
        assert_eq!(to(" https://workers.frogg.dev/ "), "workers.frogg.dev:443");
        assert_eq!(to("192.168.1.20"), "192.168.1.20:6970");
        assert_eq!(to("desk"), "desk:6970");
        assert_eq!(to("desk.lan:7000"), "desk.lan:7000");
        assert_eq!(to("fe80::1"), "[fe80::1]:6970");
        assert_eq!(to("[fe80::1]:7000"), "[fe80::1]:7000");
        for bad in ["", "a b", "ftp://x", "x:0", "x:99999", "a/b", "me@x"] {
            assert_eq!(to(bad), "", "{bad}");
        }
    }
}
