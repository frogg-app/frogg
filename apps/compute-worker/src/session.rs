//! What a build job's two ends say to each other, over one stream of `Data` frames.
//!
//! Each side may have only `WINDOW` bytes on the way, so a big transfer never fills the sandbox
//! channel and holds up browsers. One end is `frogg-workers-hub run`. The other is first the worker
//! (it asks for toolchain packs it wants to keep) and then the guest. The client only speaks when
//! asked, so handing over between them needs no message. CI jobs (`runs`) use the same messages, with the
//! hub itself as the client.
use crate::frame::MAX_DATA;
use std::{
    io::{self, Read, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Condvar, Mutex,
    },
};

/// About a third of the ring.
pub const WINDOW: usize = 768 * 1024;
const HEAD: usize = 5;
/// So that one message always fits in one frame.
pub const CHUNK: usize = MAX_DATA - HEAD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Msg {
    Ack = 1,
    /// Part of a transfer, which `End` finishes.
    Chunk = 2,
    End = 3,
    /// Send this pack: its place in the header, one byte.
    NeedPack = 4,
    /// Send the job: `builds::Job` as JSON, compressed.
    NeedJob = 5,
    /// Send these files, as a compressed pack: one bit for each file in the job.
    NeedFiles = 6,
    Out = 7,
    Err = 8,
    /// A line about progress.
    Note = 9,
    /// The command ended: `i32`. The requested outputs follow, as a compressed pack.
    Exit = 10,
    /// The job was not done, and why.
    Refused = 11,
    /// A CI job's command has started.
    Started = 12,
    /// A CI job asked to be ended at once, and why.
    Stopped = 13,
}

impl Msg {
    fn of(b: u8) -> Option<Self> {
        use Msg::*;
        [
            Ack, Chunk, End, NeedPack, NeedJob, NeedFiles, Out, Err, Note, Exit, Refused, Started,
            Stopped,
        ]
        .into_iter()
        .find(|m| *m as u8 == b)
    }
}

/// Small messages count for more, as each takes a whole slot in the ring.
fn cost(len: usize) -> usize {
    (len + HEAD).max(4096)
}

pub fn encode(kind: Msg, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEAD + data.len());
    b.push(kind as u8);
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    b
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the other side ended the job")
}

#[derive(Default)]
struct Flow {
    /// Bytes on the way, and whether the session is over.
    state: Mutex<(usize, bool)>,
    changed: Condvar,
}

type Sink = Arc<dyn Fn(Vec<u8>) -> io::Result<()> + Send + Sync>;

#[derive(Clone)]
pub struct Out {
    /// Must pass on each message whole.
    sink: Sink,
    flow: Arc<Flow>,
}

pub struct In {
    messages: mpsc::Receiver<(Msg, Vec<u8>)>,
    queued: Arc<AtomicUsize>,
    owed: usize,
    out: Out,
}

/// `source` returns the next bytes, in pieces of any size; an error or nothing ends the session.
pub fn start(
    mut source: impl FnMut() -> io::Result<Vec<u8>> + Send + 'static,
    sink: impl Fn(Vec<u8>) -> io::Result<()> + Send + Sync + 'static,
) -> (Out, In) {
    let out = Out {
        sink: Arc::new(sink),
        flow: Arc::default(),
    };
    let queued = Arc::new(AtomicUsize::new(0));
    let (tx, messages) = mpsc::channel();
    let (flow, count) = (out.flow.clone(), queued.clone());
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        'all: while let Ok(bytes) = source() {
            if bytes.is_empty() {
                break;
            }
            buf.extend_from_slice(&bytes);
            let mut at = 0;
            while let Some(head) = buf.get(at..at + HEAD) {
                let len = u32::from_le_bytes(head[1..5].try_into().unwrap()) as usize;
                let Some(kind) = Msg::of(head[0]).filter(|_| len <= CHUNK) else {
                    break 'all;
                };
                let Some(data) = buf.get(at + HEAD..at + HEAD + len) else {
                    break;
                };
                if kind == Msg::Ack {
                    let n = data.try_into().map_or(0, u32::from_le_bytes) as usize;
                    let mut s = flow.state.lock().unwrap();
                    s.0 = s.0.saturating_sub(n);
                    flow.changed.notify_all();
                } else {
                    // Only a peer that ignores the window gets here.
                    let full = count.fetch_add(cost(len), Ordering::SeqCst) > 2 * WINDOW;
                    if full || tx.send((kind, data.to_vec())).is_err() {
                        break 'all;
                    }
                }
                at += HEAD + len;
            }
            buf.drain(..at);
        }
        flow.state.lock().unwrap().1 = true;
        flow.changed.notify_all();
    });
    let input = In {
        messages,
        queued,
        owed: 0,
        out: out.clone(),
    };
    (out, input)
}

impl Out {
    pub fn send(&self, kind: Msg, data: &[u8]) -> io::Result<()> {
        assert!(data.len() <= CHUNK);
        let mut s = self.flow.state.lock().unwrap();
        while !s.1 && s.0 + cost(data.len()) > WINDOW {
            s = self.flow.changed.wait(s).unwrap();
        }
        if s.1 {
            return Err(closed());
        }
        s.0 += cost(data.len());
        drop(s);
        (self.sink)(encode(kind, data))
    }

    pub fn text(&self, kind: Msg, text: &str) -> io::Result<()> {
        self.send(kind, &text.as_bytes()[..text.len().min(CHUNK)])
    }

    pub fn is_closed(&self) -> bool {
        self.flow.state.lock().unwrap().1
    }

    /// A transfer. Call `finish` on it.
    pub fn bulk(&self) -> BulkOut {
        BulkOut {
            out: self.clone(),
            buf: Vec::with_capacity(CHUNK),
        }
    }
}

impl In {
    pub fn recv(&mut self) -> io::Result<(Msg, Vec<u8>)> {
        let (kind, data) = self.messages.recv().map_err(|_| closed())?;
        self.queued.fetch_sub(cost(data.len()), Ordering::SeqCst);
        self.owed += cost(data.len());
        if self.owed >= WINDOW / 4 || kind == Msg::End {
            let owed = std::mem::take(&mut self.owed) as u32;
            // If this fails, the session is over and the next read says so.
            let _ = (self.out.sink)(encode(Msg::Ack, &owed.to_le_bytes()));
        }
        Ok((kind, data))
    }

    /// Reads one transfer. Call `finish` on it.
    pub fn bulk(&mut self) -> BulkIn<'_> {
        BulkIn {
            input: self,
            data: Vec::new(),
            at: 0,
            ended: false,
        }
    }
}

pub struct BulkOut {
    out: Out,
    buf: Vec<u8>,
}

impl Write for BulkOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = b.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&b[..n]);
        if self.buf.len() == CHUNK {
            self.flush()?;
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            self.out.send(Msg::Chunk, &self.buf)?;
            self.buf.clear();
        }
        Ok(())
    }
}

impl BulkOut {
    pub fn finish(mut self) -> io::Result<()> {
        self.flush()?;
        self.out.send(Msg::End, &[])
    }
}

pub struct BulkIn<'a> {
    input: &'a mut In,
    data: Vec<u8>,
    at: usize,
    ended: bool,
}

impl Read for BulkIn<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.at == self.data.len() && !self.ended {
            match self.input.recv()? {
                (Msg::Chunk, data) => (self.data, self.at) = (data, 0),
                (Msg::End, _) => self.ended = true,
                (Msg::Refused, why) => {
                    return Err(io::Error::other(String::from_utf8_lossy(&why).into_owned()))
                }
                _ => return Err(io::Error::other("unexpected message in a transfer")),
            }
        }
        let n = b.len().min(self.data.len() - self.at);
        b[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl BulkIn<'_> {
    /// Skips to the end, for readers that stop as soon as they have what they need.
    pub fn finish(mut self) -> io::Result<()> {
        io::copy(&mut self, &mut io::sink()).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn ends() -> ((Out, In), (Out, In), Arc<AtomicUsize>) {
        let (a, from_a) = mpsc::channel::<Vec<u8>>();
        let (b, from_b) = mpsc::channel::<Vec<u8>>();
        let sent = Arc::new(AtomicUsize::new(0));
        let n = sent.clone();
        let gone = |_| closed();
        let left = start(
            move || from_b.recv().map_err(gone),
            move |m| {
                n.fetch_add(m.len(), Ordering::SeqCst);
                a.send(m).map_err(|_| closed())
            },
        );
        let right = start(
            move || from_a.recv().map_err(gone),
            move |m| b.send(m).map_err(|_| closed()),
        );
        (left, right, sent)
    }

    #[test]
    fn a_transfer_waits_for_the_reader_and_arrives_whole() {
        let ((out, _in), (_out, mut input), sent) = ends();
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i * 7) as u8).collect();
        let copy = data.clone();
        let send = std::thread::spawn(move || {
            let mut b = out.bulk();
            b.write_all(&copy).unwrap();
            b.finish().unwrap();
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(sent.load(Ordering::SeqCst) <= WINDOW);
        let mut got = Vec::new();
        let mut b = input.bulk();
        b.read_to_end(&mut got).unwrap();
        b.finish().unwrap();
        send.join().unwrap();
        assert!(got == data);
    }

    #[test]
    fn a_waiting_sender_gives_up_when_the_other_side_goes() {
        let source = || {
            std::thread::sleep(Duration::from_millis(100));
            Err(closed())
        };
        let (out, _in) = start(source, |_| Ok(()));
        assert!(out.bulk().write_all(&vec![0; 3 * WINDOW]).is_err());
    }

    #[test]
    fn junk_ends_the_session() {
        let mut once = Some(vec![9, 255, 255, 255, 255, 1, 2, 3]);
        let (out, mut input) = start(move || once.take().ok_or_else(closed), |_| Ok(()));
        assert!(input.recv().is_err());
        std::thread::sleep(Duration::from_millis(50));
        assert!(out.send(Msg::Out, b"x").is_err());
    }
}
