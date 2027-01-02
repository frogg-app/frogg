//! Passes build jobs from `frogg-workers-hub run` to a worker. They come in on the same loopback
//! port as browsers.
use super::*;
use compute_worker::{
    builds::{unhex, Header},
    session::{self, Msg},
};
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// No HTTP request starts like this, so a web page can't send one.
pub const HELLO: &[u8; 6] = b"\0FWB1\n";
const MAX_REQUEST: usize = 4096;

/// Follows `HELLO`: its length (`u32`), then this as JSON.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    /// The toolchain's system; empty when any will do.
    pub os: String,
    pub project: String,
    /// SHA-256 and size.
    pub packs: Vec<(String, u64)>,
    /// Only asks whether a worker is free.
    pub probe: bool,
}

impl Request {
    fn header(&self) -> Option<Header> {
        let packs = self.packs.iter().map(|(s, n)| Some((unhex(s)?, *n)));
        Some(Header {
            project: unhex(&self.project)?,
            packs: packs.collect::<Option<_>>()?,
        })
    }
}

#[derive(Clone)]
pub struct Client {
    pub id: u32,
    socket: Drain,
}

impl Client {
    /// Never waits. Its window keeps a slow reader far from the limit.
    pub fn pass(&self, data: &[u8]) {
        self.socket.push(data);
    }

    pub fn end(&self, why: &str) {
        if !why.is_empty() {
            self.pass(&session::encode(Msg::Refused, why.as_bytes()));
        }
        self.socket.finish();
    }
}

/// Browsers say `GET` first.
pub fn is_build(s: &TcpStream) -> bool {
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut b = [0; 1];
    let build = matches!(s.peek(&mut b), Ok(1)) && b[0] == HELLO[0];
    let _ = s.set_read_timeout(None);
    build
}

/// The code in a message that says how the command ended. Each message comes in a frame of its own; if
/// one ever doesn't, only the list of jobs lacks it.
pub fn exit_code(frame: &[u8]) -> Option<i32> {
    let code = frame.strip_prefix(&[Msg::Exit as u8, 4, 0, 0, 0])?;
    Some(i32::from_le_bytes(code.try_into().ok()?))
}

fn request(s: &mut TcpStream) -> io::Result<Request> {
    let mut head = [0; HELLO.len() + 4];
    s.read_exact(&mut head)?;
    let len = u32::from_le_bytes(head[HELLO.len()..].try_into().unwrap()) as usize;
    if head[..HELLO.len()] != *HELLO || len > MAX_REQUEST {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0; len];
    s.read_exact(&mut b)?;
    Ok(serde_json::from_slice(&b)?)
}

impl Hub {
    pub fn build(&self, mut s: TcpStream) {
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let Ok(r) = request(&mut s) else { return };
        let _ = s.set_read_timeout(None);
        let (from, to) = (s.peer_addr().ok(), s.local_addr().map_or(0, |a| a.port()));
        let client = Client {
            id: self.next.fetch_add(1, Ordering::SeqCst),
            socket: Drain::new(s, UNREAD),
        };
        let Some(header) = r.header() else {
            return client.end("unreadable build request");
        };
        let writer = match self.pick(&r, &header, &client) {
            Ok(w) => w,
            Err(why) => return client.end(why),
        };
        if r.probe {
            client.pass(&session::encode(Msg::Note, b"free"));
            return client.end("");
        }
        self.report();
        let id = client.id;
        self.job_starts(id, "build", json!({}));
        self.job_origin(id, from, to);
        let mut ok = writer
            .send(&Frame::new(Kind::Build, id, header.encode()))
            .is_ok();
        let mut b = vec![0; MAX_DATA];
        while ok {
            match client.socket.socket().read(&mut b) {
                Ok(n @ 1..) => ok = writer.send(&Frame::new(Kind::Data, id, &b[..n])).is_ok(),
                _ => break,
            }
        }
        let _ = writer.send(&Frame::new(Kind::Close, id, []));
        for p in self.peers.lock().unwrap().values_mut() {
            p.build.take_if(|b| b.id == id);
        }
        self.job_ends(id, Some(false), "cancelled");
        self.report();
    }

    /// Reserves a worker, unless this only asks. Prefers the one that built this project last.
    fn pick(&self, r: &Request, h: &Header, client: &Client) -> Result<Writer, &'static str> {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            let mut all = self.peers.lock().unwrap();
            let mut fit: Vec<_> = all
                .values_mut()
                .filter(|p| p.takes_builds() && (r.os.is_empty() || r.os == p.info.os))
                .collect();
            if fit.is_empty() {
                return Err("no computer takes builds right now");
            }
            fit.sort_by_key(|p| p.project != Some(h.project));
            if let Some(p) = fit
                .into_iter()
                .find(|p| p.build.is_none() && p.run.is_none())
            {
                if !r.probe {
                    p.build = Some(client.clone());
                    p.project = Some(h.project);
                }
                return Ok(p.writer.clone());
            }
            drop(all);
            // One that just ended may not be tidied up yet.
            if Instant::now() > until {
                return Err("every computer that takes builds is busy");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
