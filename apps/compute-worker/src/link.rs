//! Encrypted, mutually authenticated connection between worker and hub (Noise XK over TCP).
use crate::{
    frame::{Frame, Kind},
    keys::{Keys, NOISE},
};
use snow::{Builder, HandshakeState, StatelessTransportState};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Both sides send something at least every 10 s, so silence this long means the other end is gone.
const SILENCE: Duration = Duration::from_secs(35);
const HANDSHAKE: Duration = Duration::from_secs(10);

fn noise(e: snow::Error) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("secure handshake failed: {e}"),
    )
}

pub(crate) fn send_raw(s: &mut TcpStream, b: &[u8]) -> io::Result<()> {
    let mut out = Vec::with_capacity(2 + b.len());
    out.extend_from_slice(&(b.len() as u16).to_be_bytes());
    out.extend_from_slice(b);
    s.write_all(&out)
}

pub(crate) fn recv_raw(s: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut n = [0; 2];
    s.read_exact(&mut n)?;
    let mut b = vec![0; u16::from_be_bytes(n) as usize];
    s.read_exact(&mut b)?;
    Ok(b)
}

pub struct Reader {
    stream: TcpStream,
    state: Arc<StatelessTransportState>,
    nonce: u64,
}

#[derive(Clone)]
pub struct Writer {
    inner: Arc<Mutex<(TcpStream, u64)>>,
    control: Arc<TcpStream>,
    state: Arc<StatelessTransportState>,
}

pub struct Link {
    pub reader: Reader,
    pub writer: Writer,
    pub peer: Vec<u8>,
}

impl Link {
    pub fn connect(mut s: TcpStream, keys: &Keys, hub_public: &[u8]) -> io::Result<Self> {
        prepare(&s)?;
        let mut h = Builder::new(NOISE.parse().unwrap())
            .local_private_key(&keys.private)
            .and_then(|b| b.remote_public_key(hub_public))
            .and_then(|b| b.build_initiator())
            .map_err(noise)?;
        say(&mut h, &mut s)?;
        hear(&mut h, &mut s)?;
        say(&mut h, &mut s)?;
        Self::finish(s, h)
    }

    pub fn accept(mut s: TcpStream, keys: &Keys) -> io::Result<Self> {
        prepare(&s)?;
        let mut h = Builder::new(NOISE.parse().unwrap())
            .local_private_key(&keys.private)
            .and_then(|b| b.build_responder())
            .map_err(noise)?;
        hear(&mut h, &mut s)?;
        say(&mut h, &mut s)?;
        hear(&mut h, &mut s)?;
        Self::finish(s, h)
    }

    fn finish(s: TcpStream, h: HandshakeState) -> io::Result<Self> {
        s.set_read_timeout(Some(SILENCE))?;
        s.set_write_timeout(Some(SILENCE))?;
        let peer = h.get_remote_static().unwrap_or_default().to_vec();
        let state = Arc::new(h.into_stateless_transport_mode().map_err(noise)?);
        Ok(Self {
            writer: Writer {
                inner: Arc::new(Mutex::new((s.try_clone()?, 0))),
                control: Arc::new(s.try_clone()?),
                state: state.clone(),
            },
            reader: Reader {
                stream: s,
                state,
                nonce: 0,
            },
            peer,
        })
    }
}

fn prepare(s: &TcpStream) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(HANDSHAKE))?;
    s.set_write_timeout(Some(HANDSHAKE))
}

fn say(h: &mut HandshakeState, s: &mut TcpStream) -> io::Result<()> {
    let mut b = [0; 1024];
    let n = h.write_message(&[], &mut b).map_err(noise)?;
    send_raw(s, &b[..n])
}

fn hear(h: &mut HandshakeState, s: &mut TcpStream) -> io::Result<()> {
    let m = recv_raw(s)?;
    h.read_message(&m, &mut [0; 1024]).map(drop).map_err(noise)
}

impl Reader {
    /// Next frame that isn't a keep-alive.
    pub fn recv(&mut self) -> io::Result<Frame> {
        loop {
            let m = recv_raw(&mut self.stream)?;
            let mut b = vec![0; m.len()];
            let n = self
                .state
                .read_message(self.nonce, &m, &mut b)
                .map_err(noise)?;
            self.nonce += 1;
            let f = Frame::decode(&b[..n])?;
            if f.kind != Kind::Ping {
                return Ok(f);
            }
        }
    }
}

impl Writer {
    pub fn send(&self, f: &Frame) -> io::Result<()> {
        let plain = f.encode();
        let mut b = vec![0; plain.len() + 16];
        let mut g = self.inner.lock().unwrap();
        let n = self
            .state
            .write_message(g.1, &plain, &mut b)
            .map_err(noise)?;
        g.1 += 1;
        let sent = send_raw(&mut g.0, &b[..n]);
        if sent.is_err() {
            // A half-sent message can't be recovered.
            self.close();
        }
        sent
    }

    pub fn close(&self) {
        let _ = self.control.shutdown(Shutdown::Both);
    }
}
