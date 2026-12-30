//! Queues in front of everything that may be slow to take data.
//!
//! The rule they are for: a thread that empties a channel never waits for anything else, neither for
//! room in another channel nor for a lock held by someone who does. Otherwise one stuck browser client
//! holds up all others, and two ends that wait for each other never go on. Before, the sandbox
//! was then taken for dead after 30 s and ended.
use crate::frame::Frame;
use std::{
    collections::VecDeque,
    io::{self, Write},
    net::{Shutdown, TcpStream},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

fn gone() -> io::Error {
    io::ErrorKind::BrokenPipe.into()
}

struct Queue<T> {
    items: VecDeque<T>,
    bytes: usize,
    closed: bool,
}

struct Shared<T> {
    queue: Mutex<Queue<T>>,
    /// Something came, went, or it closed.
    changed: Condvar,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        Self {
            queue: Mutex::new(Queue {
                items: VecDeque::new(),
                bytes: 0,
                closed: false,
            }),
            changed: Condvar::new(),
        }
    }
}

/// Frames on their way into a channel, which one thread empties with `recv`.
#[derive(Clone, Default)]
pub struct Outbox(Arc<Shared<Frame>>);

/// Data waits outside once this much is queued.
const FULL: usize = 1 << 20;

impl Outbox {
    /// Never waits. For threads that empty a channel, and for messages that others cause.
    pub fn push(&self, f: Frame) -> io::Result<()> {
        let mut q = self.0.queue.lock().unwrap();
        if q.closed {
            return Err(gone());
        }
        q.bytes += f.data.len();
        q.items.push_back(f);
        self.0.changed.notify_all();
        Ok(())
    }

    /// Waits for room. Never call it with a lock, or from a thread that empties a channel the
    /// other end needs emptied to go on.
    pub fn send(&self, f: Frame) -> io::Result<()> {
        let mut q = self.0.queue.lock().unwrap();
        while q.bytes >= FULL && !q.closed {
            q = self.0.changed.wait(q).unwrap();
        }
        drop(q);
        self.push(f)
    }

    /// Waits for the next frame. `None` once closed.
    pub fn recv(&self) -> Option<Frame> {
        let mut q = self.0.queue.lock().unwrap();
        loop {
            if q.closed {
                return None;
            }
            if let Some(f) = q.items.pop_front() {
                q.bytes -= f.data.len();
                self.0.changed.notify_all();
                return Some(f);
            }
            q = self.0.changed.wait(q).unwrap();
        }
    }

    /// What is queued is dropped, and everyone waiting goes on.
    pub fn close(&self) {
        let mut q = self.0.queue.lock().unwrap();
        q.closed = true;
        q.items.clear();
        self.0.changed.notify_all();
    }
}

/// A socket that never holds up whoever has data for it. One that takes nothing until `limit` bytes
/// wait is cut off, so that only its own job suffers.
#[derive(Clone)]
pub struct Drain {
    shared: Arc<Shared<Vec<u8>>>,
    socket: Arc<TcpStream>,
    limit: usize,
}

/// For the rest of a finished connection.
const LINGER: Duration = Duration::from_secs(60);

impl Drain {
    pub fn new(socket: TcpStream, limit: usize) -> Self {
        let me = Self {
            shared: Arc::default(),
            socket: Arc::new(socket),
            limit,
        };
        let d = me.clone();
        std::thread::spawn(move || {
            loop {
                let mut q = d.shared.queue.lock().unwrap();
                while q.items.is_empty() && !q.closed {
                    q = d.shared.changed.wait(q).unwrap();
                }
                let Some(b) = q.items.pop_front() else { break };
                drop(q);
                if (&*d.socket).write_all(&b).is_err() {
                    break;
                }
                d.shared.queue.lock().unwrap().bytes -= b.len();
            }
            d.cut();
        });
        me
    }

    pub fn socket(&self) -> &TcpStream {
        &self.socket
    }

    /// Never waits. False when the connection is over, or was cut off now.
    pub fn push(&self, data: &[u8]) -> bool {
        let mut q = self.shared.queue.lock().unwrap();
        if q.closed {
            return false;
        }
        if q.bytes + data.len() > self.limit {
            drop(q);
            self.cut();
            return false;
        }
        q.bytes += data.len();
        q.items.push_back(data.to_vec());
        self.shared.changed.notify_all();
        true
    }

    /// Closes it after what is queued. Never waits.
    pub fn finish(&self) {
        let mut q = self.shared.queue.lock().unwrap();
        q.closed = true;
        self.shared.changed.notify_all();
        if q.bytes > 0 {
            let socket = self.socket.clone();
            std::thread::spawn(move || {
                std::thread::sleep(LINGER);
                let _ = socket.shutdown(Shutdown::Both);
            });
        }
    }

    /// Closes it now.
    pub fn cut(&self) {
        let mut q = self.shared.queue.lock().unwrap();
        q.closed = true;
        q.items.clear();
        self.shared.changed.notify_all();
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Kind;
    use std::{io::Read, net::TcpListener, time::Instant};

    fn data(n: usize) -> Frame {
        Frame::new(Kind::Data, 1, vec![7; n])
    }

    #[test]
    fn data_waits_for_room_and_other_messages_do_not() {
        let o = Outbox::default();
        o.send(data(FULL)).unwrap();
        o.push(Frame::new(Kind::Close, 1, [])).unwrap();
        let (late, t) = (o.clone(), Instant::now());
        let waits = std::thread::spawn(move || late.send(data(1)).map(|()| t.elapsed()));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(o.recv().unwrap().data.len(), FULL);
        assert!(waits.join().unwrap().unwrap() >= Duration::from_millis(90));
        assert_eq!(o.recv().unwrap().kind, Kind::Close);
        o.recv().unwrap();
        o.send(data(FULL)).unwrap();
        let late = o.clone();
        let waits = std::thread::spawn(move || late.send(data(1)));
        std::thread::sleep(Duration::from_millis(50));
        o.close();
        assert!(waits.join().unwrap().is_err() && o.recv().is_none());
    }

    fn sockets() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    #[test]
    fn a_reader_that_stops_holds_nobody_up_and_is_cut_off_in_the_end() {
        let (ours, _theirs) = sockets();
        let d = Drain::new(ours, 64 << 20);
        let (t, chunk) = (Instant::now(), vec![0; 1 << 20]);
        let took = (0..200).take_while(|_| d.push(&chunk)).count();
        assert!((64..100).contains(&took), "{took}");
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(!d.push(b"x"));
    }

    #[test]
    fn what_was_queued_still_arrives_when_it_finishes() {
        let (ours, mut theirs) = sockets();
        let d = Drain::new(ours, 64 << 20);
        for i in 0..100u8 {
            assert!(d.push(&vec![i; 100_000]));
        }
        d.finish();
        let mut got = Vec::new();
        theirs.read_to_end(&mut got).unwrap();
        assert!(got.len() == 10_000_000 && got[9_999_999] == 99 && got[0] == 0);
    }
}
