//! Connections a CI job makes to the internet. The sandbox has no network, so the guest's proxy sends
//! each connection to the hub as `Net` frames, and the hub decides whether to make it.
//!
//! Each connection may have only `WINDOW` bytes on the way per direction, and both ends always take
//! frames off the channel at once, so a slow connection holds up neither the others nor the channel.
use crate::frame::{Frame, Kind, MAX_DATA};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
        Arc, Condvar, Mutex,
    },
    time::Duration,
};

pub const WINDOW: usize = 256 * 1024;
/// At once, per job.
pub const MAX_CONNECTIONS: usize = 128;
const CHUNK: usize = MAX_DATA - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Op {
    /// Guest asks for a connection to `host:port`.
    Open = 1,
    Opened = 2,
    Data = 3,
    /// So many bytes were passed on: `u32`.
    Ack = 4,
    /// No more data from this side.
    End = 5,
    /// Over, and why.
    Close = 6,
}

impl Op {
    fn of(b: u8) -> Option<Self> {
        use Op::*;
        [Open, Opened, Data, Ack, End, Close]
            .into_iter()
            .find(|o| *o as u8 == b)
    }
}

pub fn frame(id: u32, op: Op, data: &[u8]) -> Frame {
    let mut b = Vec::with_capacity(1 + data.len());
    b.push(op as u8);
    b.extend_from_slice(data);
    Frame::new(Kind::Net, id, b)
}

/// Small messages count for more, as each has its own overhead.
fn cost(len: usize) -> usize {
    len.max(1024)
}

enum Event {
    Opened,
    Data(Vec<u8>),
    End,
    Close(String),
    /// Our own reader is done.
    Read,
}

#[derive(Default)]
struct Flow {
    /// Bytes on the way, and whether the connection is over.
    state: Mutex<(usize, bool)>,
    changed: Condvar,
    queued: AtomicUsize,
}

impl Flow {
    fn end(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }

    /// False when the connection is over.
    fn take(&self, n: usize) -> bool {
        let mut s = self.state.lock().unwrap();
        while !s.1 && s.0 + n > WINDOW {
            s = self.changed.wait(s).unwrap();
        }
        s.0 += n;
        !s.1
    }
}

type Send_ = Box<dyn Fn(Frame) -> io::Result<()> + Send + Sync>;

type Entry = (Sender<Event>, Arc<Flow>);

/// All connections of one job, on one side.
pub struct Table {
    all: Mutex<HashMap<u32, Entry>>,
    send: Send_,
}

pub struct Conn {
    id: u32,
    table: Arc<Table>,
    flow: Arc<Flow>,
    events: Receiver<Event>,
    own: Sender<Event>,
}

impl Table {
    pub fn new(send: impl Fn(Frame) -> io::Result<()> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            all: Mutex::default(),
            send: Box::new(send),
        })
    }

    /// `None` when there are too many, or the number is taken.
    pub fn add(self: &Arc<Self>, id: u32) -> Option<Conn> {
        let mut all = self.all.lock().unwrap();
        if all.len() >= MAX_CONNECTIONS || all.contains_key(&id) {
            return None;
        }
        let (own, events) = mpsc::channel();
        let flow = Arc::new(Flow::default());
        all.insert(id, (own.clone(), flow.clone()));
        Some(Conn {
            id,
            table: self.clone(),
            flow,
            events,
            own,
        })
    }

    /// Takes a frame. Never waits. Returns where to, when the other side asks for a connection.
    pub fn handle(&self, f: &Frame) -> Option<String> {
        let op = Op::of(*f.data.first()?)?;
        let data = &f.data[1..];
        if op == Op::Open {
            return Some(String::from_utf8_lossy(data).into_owned());
        }
        let mut all = self.all.lock().unwrap();
        let (tx, flow) = all.get(&f.stream)?;
        let event = match op {
            Op::Ack => {
                let n = data.try_into().map_or(0, u32::from_le_bytes) as usize;
                let mut s = flow.state.lock().unwrap();
                s.0 = s.0.saturating_sub(n);
                flow.changed.notify_all();
                return None;
            }
            Op::Data => {
                // Only a side that ignores the window gets here.
                if flow.queued.fetch_add(cost(data.len()), Ordering::SeqCst) > 2 * WINDOW {
                    Event::Close("too much data at once".into())
                } else {
                    Event::Data(data.to_vec())
                }
            }
            Op::Opened => Event::Opened,
            Op::End => Event::End,
            _ => Event::Close(String::from_utf8_lossy(data).chars().take(300).collect()),
        };
        let over = matches!(event, Event::Close(_));
        if over {
            flow.end();
        }
        let gone = tx.send(event).is_err();
        if over || gone {
            all.remove(&f.stream);
        }
        None
    }

    pub fn len(&self) -> usize {
        self.all.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn close_all(&self) {
        for (_, (tx, flow)) in self.all.lock().unwrap().drain() {
            flow.end();
            let _ = tx.send(Event::Close("the job ended".into()));
        }
    }

    pub fn send(&self, id: u32, op: Op, data: &[u8]) -> io::Result<()> {
        (self.send)(frame(id, op, data))
    }
}

impl Conn {
    /// Asks the other side for a connection and waits for its answer.
    pub fn open(&self, to: &str, wait: Duration) -> Result<(), String> {
        let sent = self.table.send(self.id, Op::Open, to.as_bytes());
        sent.map_err(|e| e.to_string())?;
        match self.events.recv_timeout(wait) {
            Ok(Event::Opened) => Ok(()),
            Ok(Event::Close(why)) => Err(why),
            Ok(_) => Err("unexpected answer".into()),
            Err(_) => Err("no answer".into()),
        }
    }

    pub fn opened(&self) -> io::Result<()> {
        self.table.send(self.id, Op::Opened, &[])
    }

    pub fn refuse(self, why: &str) {
        let _ = self.table.send(self.id, Op::Close, why.as_bytes());
    }

    /// Passes data both ways until it is over. `first` was already read from the socket. With
    /// `hang_up`, the end of the other side's data closes the socket, as clients of a proxy expect.
    pub fn carry(self, socket: TcpStream, first: Vec<u8>, hang_up: bool) {
        let Ok(mut from) = socket.try_clone() else {
            return self.refuse("out of sockets");
        };
        let (id, table, flow, own) = (
            self.id,
            self.table.clone(),
            self.flow.clone(),
            self.own.clone(),
        );
        std::thread::spawn(move || {
            let mut b = vec![0; CHUNK];
            let mut first = io::Cursor::new(first);
            loop {
                let n = match first.read(&mut b) {
                    Ok(n @ 1..) => Ok(n),
                    _ => from.read(&mut b),
                };
                match n {
                    Ok(n @ 1..) => {
                        if !flow.take(cost(n)) || table.send(id, Op::Data, &b[..n]).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Ok(_) => {
                        let _ = table.send(id, Op::End, &[]);
                        break;
                    }
                    Err(_) => {
                        let _ = own.send(Event::Close(String::new()));
                        let _ = table.send(id, Op::Close, &[]);
                        break;
                    }
                }
            }
            let _ = own.send(Event::Read);
        });
        let (mut to, mut owed, mut read, mut written) = (&socket, 0, false, false);
        while let Ok(event) = self.events.recv() {
            match event {
                Event::Data(b) => {
                    self.flow.queued.fetch_sub(cost(b.len()), Ordering::SeqCst);
                    if to.write_all(&b).is_err() {
                        let _ = self.table.send(self.id, Op::Close, &[]);
                        break;
                    }
                    owed += cost(b.len());
                    if owed >= WINDOW / 8 {
                        let n = (std::mem::take(&mut owed) as u32).to_le_bytes();
                        if self.table.send(self.id, Op::Ack, &n).is_err() {
                            break;
                        }
                    }
                }
                Event::End if hang_up => {
                    let _ = self.table.send(self.id, Op::Close, &[]);
                    break;
                }
                Event::End => {
                    let _ = socket.shutdown(Shutdown::Write);
                    written = true;
                }
                Event::Read => read = true,
                Event::Opened => {}
                Event::Close(_) => break,
            }
            if read && written {
                break;
            }
        }
        let _ = socket.shutdown(Shutdown::Both);
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.flow.end();
        let mut all = self.table.all.lock().unwrap();
        // Its number may be in use again.
        if all
            .get(&self.id)
            .is_some_and(|(_, f)| Arc::ptr_eq(f, &self.flow))
        {
            all.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::OnceLock, time::Instant};

    /// Two tables that talk to each other; the second connects to `server`.
    fn ends(server: std::net::SocketAddr) -> (Arc<Table>, Arc<AtomicUsize>) {
        let sent = Arc::new(AtomicUsize::new(0));
        let left: Arc<OnceLock<Arc<Table>>> = Arc::default();
        let l = left.clone();
        let right = Table::new(move |f| {
            l.get().unwrap().handle(&f);
            Ok(())
        });
        let s = sent.clone();
        let table = Table::new(move |f| {
            if f.data[0] == Op::Data as u8 {
                s.fetch_add(f.data.len() - 1, Ordering::SeqCst);
            }
            if right.handle(&f).is_some() {
                match right.add(f.stream) {
                    Some(c) => drop(std::thread::spawn(move || {
                        c.opened().unwrap();
                        c.carry(TcpStream::connect(server).unwrap(), Vec::new(), false);
                    })),
                    None => right.send(f.stream, Op::Close, b"too many").unwrap(),
                }
            }
            Ok(())
        });
        left.set(table.clone()).ok().unwrap();
        (table, sent)
    }

    fn client(table: &Arc<Table>, id: u32) -> TcpStream {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let far = l.accept().unwrap().0;
        let c = table.add(id).unwrap();
        c.open("x:1", Duration::from_secs(5)).unwrap();
        std::thread::spawn(move || c.carry(far, Vec::new(), true));
        near
    }

    #[test]
    fn carries_much_data_both_ways_and_ends() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let (table, _) = ends(l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                std::thread::spawn(move || io::copy(&mut &s, &mut &s));
            }
        });
        let clients: Vec<_> = (0..8u32)
            .map(|id| {
                let mut s = client(&table, id);
                std::thread::spawn(move || {
                    let data: Vec<u8> = (0..2_000_000u32).map(|i| (i * 7 + id) as u8).collect();
                    let (mut to, copy) = (s.try_clone().unwrap(), data.clone());
                    std::thread::spawn(move || {
                        to.write_all(&copy).unwrap();
                        to.shutdown(Shutdown::Write).unwrap();
                    });
                    let mut got = Vec::new();
                    s.read_to_end(&mut got).unwrap();
                    assert!(got == data);
                })
            })
            .collect();
        clients.into_iter().for_each(|c| c.join().unwrap());
        let t = Instant::now();
        while !table.is_empty() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(table.is_empty());
    }

    #[test]
    fn one_that_reads_nothing_stops_at_its_window_and_leaves_others_alone() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let (table, sent) = ends(l.local_addr().unwrap());
        let mut stuck = client(&table, 1);
        let _never_read = l.accept().unwrap();
        stuck.set_nonblocking(true).unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(1) {
            let _ = stuck.write(&[0; 65536]);
        }
        // The window, and what the system's own buffers took.
        let n = sent.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(n, sent.load(Ordering::SeqCst));
        let mut other = client(&table, 2);
        let mut far = l.accept().unwrap().0;
        other.write_all(b"hello").unwrap();
        let mut b = [0; 5];
        far.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"hello");
    }

    #[test]
    fn there_is_a_limit() {
        let table = Table::new(|_| Ok(()));
        let mut all: Vec<_> = (0..MAX_CONNECTIONS as u32)
            .map(|i| table.add(i).unwrap())
            .collect();
        assert!(table.add(9999).is_none() && table.add(3).is_none());
        all.pop();
        assert!(table.add(9999).is_some());
        table.close_all();
        assert!(table.is_empty());
    }
}
