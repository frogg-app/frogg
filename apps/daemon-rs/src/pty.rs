//! Native PTY sessions, replacing `terminal/terminal-worker-process.ts` and the
//! `node-pty` + `@xterm/headless` pair with `portable-pty` + `vt100`.
//!
//! A session owns the child process, pumps its output to subscribers as
//! terminal stream frames, and keeps a headless screen so a late subscriber can
//! be sent a snapshot instead of replaying the whole scrollback.

use crate::term_filter::Filter;
use crate::term_reflow;
use crate::term_state::{self, Events, InputModes, Parser, StateOptions};
use anyhow::{anyhow, Context, Result};
use portable_pty::{CommandBuilder, NativePtySystem, PtyPair, PtySize, PtySystem};
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, watch};

pub struct Spawn<'a> {
    pub command: &'a str,
    pub args: &'a [String],
    pub cwd: Option<&'a str>,
    pub rows: u16,
    pub cols: u16,
    pub env: &'a [(String, String)],
}

/// The headless screen and everything derived from the same output stream,
/// under one lock so a snapshot and a subscription line up exactly.
pub struct Screen {
    pub parser: Parser,
    pub modes: InputModes,
    filter: Filter,
    /// Sequence number of the last output chunk parsed into this screen.
    pub parsed: u64,
    /// The last `OSC 633;D` (a command finished): the chunk it ended in, and its exit code text.
    pub finished: Option<(u64, Vec<u8>)>,
}

/// An output chunk and its sequence number (1, 2, ...).
pub type Chunk = (u64, Arc<Vec<u8>>);

pub struct PtySession {
    pair: Mutex<PtyPair>,
    input: InputQueue,
    screen: Arc<Mutex<Screen>>,
    output: broadcast::Sender<Chunk>,
    /// Sequence number of the last chunk broadcast; the lock orders
    /// subscribing against broadcasting.
    sent: Arc<Mutex<u64>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    /// Window titles the program sets (OSC 0/2), undebounced.
    titles: watch::Receiver<Option<String>>,
}

/// How much scrollback the headless screen keeps. Matches the Node default.
const SCROLLBACK_LINES: usize = 1000;

/// Broadcast depth in chunks (up to 8 KiB each) before a slow subscriber lags.
/// The ring keeps its newest chunks alive, so this is per-terminal memory.
pub(crate) const OUTPUT_BACKLOG: usize = 512;

/// Chunks the slowest subscriber may trail by before the reader stops reading
/// the pty, leaving output in the kernel buffer (flow control, as Node pauses
/// the pty socket). A subscriber that makes no progress for
/// [`SUBSCRIBER_STALL`] stops holding the terminal back: it lags out of the
/// broadcast and is caught up with a snapshot instead.
const SUBSCRIBER_HIGH_WATER: usize = 192;
const SUBSCRIBER_LOW_WATER: usize = 48;
const SUBSCRIBER_STALL: std::time::Duration = std::time::Duration::from_millis(500);

/// Chunks read but not yet parsed into the headless screen before the reader
/// blocks (`TerminalOutputFlow`'s 1 MiB high-water mark).
const PARSE_QUEUE: usize = 128;

/// Reader-side flow control against the slowest subscriber.
struct Throttle {
    /// Set once a subscriber stalled; cleared when the backlog drains.
    bypass: bool,
}

impl Throttle {
    /// Blocks while the slowest subscriber is too far behind and still
    /// making progress.
    fn wait(&mut self, output: &broadcast::Sender<Chunk>) {
        let mut queued = output.len();
        if self.bypass {
            if queued > SUBSCRIBER_LOW_WATER {
                return;
            }
            self.bypass = false;
        }
        let mut progress = std::time::Instant::now();
        while queued >= SUBSCRIBER_HIGH_WATER {
            std::thread::sleep(std::time::Duration::from_millis(1));
            let now = output.len();
            if now < queued {
                progress = std::time::Instant::now();
            } else if progress.elapsed() >= SUBSCRIBER_STALL {
                self.bypass = true;
                return;
            }
            queued = now;
        }
    }
}

/// Waits on the pty, which does not block where that can be: a write to a pty nobody reads any
/// more can block for good, even once its program is gone.
struct Ready {
    #[cfg(unix)]
    fd: Option<std::os::fd::OwnedFd>,
}

impl Ready {
    #[cfg(unix)]
    fn new(master: &dyn portable_pty::MasterPty) -> Self {
        use std::os::fd::{AsRawFd, BorrowedFd};
        let fd = master.as_raw_fd().and_then(|raw| {
            // SAFETY: `master` keeps `raw` open for the length of this call.
            let fd = unsafe { BorrowedFd::borrow_raw(raw) }
                .try_clone_to_owned()
                .ok()?;
            // SAFETY: plain flag changes on an open descriptor.
            let set = unsafe {
                let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
                flags >= 0
                    && libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) == 0
            };
            set.then_some(fd)
        });
        Self { fd }
    }

    #[cfg(not(unix))]
    fn new(_master: &dyn portable_pty::MasterPty) -> Self {
        Self {}
    }

    #[cfg(unix)]
    fn wait(&self, events: libc::c_short, timeout_ms: i32) {
        use std::os::fd::AsRawFd;
        let Some(fd) = &self.fd else { return };
        let mut poll = libc::pollfd {
            fd: fd.as_raw_fd(),
            events,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        unsafe { libc::poll(&mut poll, 1, timeout_ms) };
    }

    fn to_read(&self) {
        #[cfg(unix)]
        self.wait(libc::POLLIN, -1);
    }

    /// Returns now and then, to notice a closed terminal.
    fn to_write(&self) {
        #[cfg(unix)]
        self.wait(libc::POLLOUT, 200);
    }
}

/// Input the program has not read yet before more is refused. One write of any size is taken
/// while nothing waits.
const INPUT_BACKLOG: usize = 8 * 1024 * 1024;

/// Input on its way to the pty. Writing blocks for as long as the program does not read, so a
/// thread of its own does it, in order; it ends with the session.
#[derive(Clone)]
struct InputQueue {
    tx: std::sync::mpsc::Sender<Vec<u8>>,
    waiting: Arc<AtomicUsize>,
    /// The terminal is closed: what waits is dropped.
    closed: Arc<AtomicBool>,
}

impl InputQueue {
    fn new(mut writer: Box<dyn Write + Send>, ready: Ready) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let queue = Self {
            tx,
            waiting: waiting.clone(),
            closed: closed.clone(),
        };
        std::thread::spawn(move || {
            while let Ok(bytes) = rx.recv() {
                let mut left = &bytes[..];
                while !left.is_empty() {
                    if closed.load(Ordering::Relaxed) {
                        return;
                    }
                    match writer.write(left) {
                        Ok(0) => return,
                        Ok(n) => left = &left[n..],
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(e) if e.kind() == ErrorKind::WouldBlock => ready.to_write(),
                        Err(_) => return,
                    }
                }
                let _ = writer.flush();
                waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
            }
        });
        queue
    }

    fn push(&self, bytes: &[u8]) -> Result<()> {
        let waiting = self.waiting.fetch_add(bytes.len(), Ordering::Relaxed);
        let sent = if waiting > 0 && waiting + bytes.len() > INPUT_BACKLOG {
            Err(anyhow!(
                "the program in the terminal is not reading its input"
            ))
        } else {
            let closed = |_| anyhow!("the terminal is closed");
            self.tx.send(bytes.to_vec()).map_err(closed)
        };
        if sent.is_err() {
            self.waiting.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
        sent
    }
}

/// The smallest terminal the screen parser survives: vt100 panics when a line wraps on a single
/// row, and when a wide character reaches a single column. (xterm's own minimum is 2 columns.)
fn usable_size(rows: u16, cols: u16) -> (u16, u16) {
    (rows.max(2), cols.max(2))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl PtySession {
    pub fn spawn(spawn: Spawn<'_>) -> Result<Arc<Self>> {
        let (rows, cols) = usable_size(spawn.rows, spawn.cols);
        let pty = NativePtySystem::default();
        let pair = pty
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("opening a pty")?;

        let mut command = CommandBuilder::new(spawn.command);
        command.args(spawn.args);
        if let Some(cwd) = spawn.cwd {
            command.cwd(cwd);
        }
        for key in crate::command::daemon_env() {
            command.env_remove(key);
        }
        // Without TERM, curses programs refuse to draw.
        command.env("TERM", "xterm-256color");
        for (k, v) in spawn.env {
            command.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(command)
            .context("spawning the child process")?;
        crate::oom_score::raise_pid(child.process_id());
        let mut reader = pair
            .master
            .try_clone_reader()
            .context("cloning the pty reader")?;
        let readable = Ready::new(&*pair.master);
        let input = InputQueue::new(
            pair.master.take_writer().context("taking the pty writer")?,
            Ready::new(&*pair.master),
        );

        let (output, _) = broadcast::channel(OUTPUT_BACKLOG);
        let screen = Arc::new(Mutex::new(Screen {
            parser: vt100::Parser::new_with_callbacks(
                rows,
                cols,
                SCROLLBACK_LINES,
                Events::default(),
            ),
            modes: InputModes::default(),
            filter: Filter::default(),
            parsed: 0,
            finished: None,
        }));
        let (title_tx, titles) = watch::channel(None);
        let sent = Arc::new(Mutex::new(0u64));

        let session = Arc::new(Self {
            pair: Mutex::new(pair),
            input: input.clone(),
            screen: screen.clone(),
            output: output.clone(),
            sent: sent.clone(),
            child: Mutex::new(child),
            titles,
        });

        // Parsing runs behind the stream on its own thread, as xterm does in
        // Node: raw output reaches clients at pty speed, and a client that
        // cannot keep up is what backs up, not the parser.
        let (parse_tx, parse_rx) = std::sync::mpsc::sync_channel::<Chunk>(PARSE_QUEUE);
        std::thread::spawn(move || {
            while let Ok((seq, chunk)) = parse_rx.recv() {
                let mut screen = lock(&screen);
                let Screen {
                    parser,
                    modes,
                    filter,
                    ..
                } = &mut *screen;
                let replies = filter.feed(parser, modes, &chunk);
                screen.parsed = seq;
                let title = screen.parser.callbacks_mut().take_title();
                if let Some(code) = screen.parser.callbacks_mut().take_finished() {
                    screen.finished = Some((seq, code));
                }
                drop(screen);
                if let Some(title) = title {
                    let _ = title_tx.send(Some(title));
                }
                for reply in replies {
                    let _ = input.push(&reply);
                }
            }
        });

        // The pty read side is blocking, so it gets a dedicated thread rather
        // than a tokio task; parking a runtime worker on read(2) would starve
        // unrelated connections.
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut throttle = Throttle { bypass: false };
            loop {
                throttle.wait(&output);
                match reader.read(&mut buffer) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => readable.to_read(),
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = Arc::new(buffer[..n].to_vec());
                        let seq = {
                            let mut sent = lock(&sent);
                            *sent += 1;
                            // Err just means nobody is subscribed right now.
                            let _ = output.send((*sent, chunk.clone()));
                            *sent
                        };
                        // Blocks while the parser is behind: backpressure on the pty.
                        if parse_tx.send((seq, chunk)).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Ok(session)
    }

    #[cfg(test)]
    pub fn subscribe(&self) -> broadcast::Receiver<Chunk> {
        self.output.subscribe()
    }

    /// Subscribes to output: every chunk after the returned sequence number.
    pub fn subscribe_at(&self) -> (u64, broadcast::Receiver<Chunk>) {
        let sent = lock(&self.sent);
        (*sent, self.output.subscribe())
    }

    /// [`Self::screen_at`] without waiting: None while the parser is behind `at`.
    pub fn try_screen_at<R>(&self, at: u64, f: impl FnOnce(&mut Screen) -> R) -> Option<(R, u64)> {
        let mut screen = lock(&self.screen);
        (screen.parsed >= at).then(|| {
            let parsed = screen.parsed;
            (f(&mut screen), parsed)
        })
    }

    /// Runs `f` on the screen once it has parsed at least through chunk `at`;
    /// returns what it parsed through, so streamed chunks up to it are skipped.
    pub async fn screen_at<R>(&self, at: u64, f: impl FnOnce(&mut Screen) -> R) -> (R, u64) {
        loop {
            {
                let mut screen = lock(&self.screen);
                if screen.parsed >= at {
                    let parsed = screen.parsed;
                    return (f(&mut screen), parsed);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    }

    pub fn titles(&self) -> watch::Receiver<Option<String>> {
        self.titles.clone()
    }

    /// Queues input for the program; never waits for it to read.
    pub fn write_input(&self, bytes: &[u8]) -> Result<()> {
        self.input.push(bytes)
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        let (rows, cols) = usable_size(rows, cols);
        let pair = lock(&self.pair);
        pair.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .context("resizing the pty")?;
        term_reflow::resize(&mut lock(&self.screen).parser, rows, cols, SCROLLBACK_LINES);
        Ok(())
    }

    /// `getState` as `TerminalState` JSON.
    pub fn state(&self, title: Option<&str>, options: StateOptions) -> Value {
        term_state::state(&mut lock(&self.screen).parser, title, options)
    }

    /// Plain text of the visible screen, without formatting.
    #[allow(dead_code)]
    pub fn visible_text(&self) -> String {
        lock(&self.screen).parser.screen().contents()
    }

    pub fn size(&self) -> (u16, u16) {
        lock(&self.screen).parser.screen().size()
    }

    /// None while the child is still running.
    pub fn exit_status(&self) -> Option<u32> {
        let mut child = self.child.lock().ok()?;
        match child.try_wait() {
            Ok(Some(status)) => Some(status.exit_code()),
            _ => None,
        }
    }

    pub fn kill(&self) {
        self.input.closed.store(true, Ordering::Relaxed);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.input.closed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_smallest_terminal_survives_wrapping_and_wide_characters() {
        use crate::term_state::Events;
        for asked in [(1, 10), (10, 1), (1, 1), (0, 0)] {
            let (rows, cols) = super::usable_size(asked.0, asked.1);
            let mut parser = vt100::Parser::new_with_callbacks(rows, cols, 100, Events::default());
            parser.process(
                "a line that wraps \u{4f60}\u{597d}\r\n\u{4f60}\u{597d}\u{4f60}".as_bytes(),
            );
            crate::term_reflow::resize(&mut parser, 24, 80, 100);
            crate::term_reflow::resize(&mut parser, rows, cols, 100);
            parser.process("and wraps again \u{4f60}\u{597d}".as_bytes());
            assert_eq!(parser.screen().size(), (rows, cols));
        }
    }

    /// The pty reader waits on this parser (`PARSE_QUEUE`), so parse speed caps
    /// terminal throughput. Unoptimized vt100 managed ~4 MB/s and starved the
    /// slow-client snapshot path under load (#258); Cargo.toml optimizes it in dev.
    #[test]
    fn headless_parser_keeps_up_with_bulk_output() {
        let mut parser =
            vt100::Parser::new_with_callbacks(24, 80, SCROLLBACK_LINES, Events::default());
        let chunk = vec![b'A'; 8192];
        let started = std::time::Instant::now();
        for _ in 0..(8 * 1024 * 1024 / chunk.len()) {
            parser.process(&chunk);
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "8 MiB took {elapsed:?} to parse"
        );
    }

    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(session: &PtySession, needle: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if session.visible_text().contains(needle) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn sh(script: &str) -> Arc<PtySession> {
        PtySession::spawn(Spawn {
            command: "/bin/sh",
            args: &["-c".into(), script.into()],
            cwd: Some("/tmp"),
            rows: 24,
            cols: 80,
            env: &[],
        })
        .unwrap()
    }

    #[test]
    fn the_reader_waits_for_a_reading_subscriber_but_not_a_stalled_one() {
        let (tx, mut rx) = broadcast::channel::<Chunk>(OUTPUT_BACKLOG);
        let chunk = Arc::new(vec![0u8; 16]);
        for seq in 0..SUBSCRIBER_HIGH_WATER as u64 {
            tx.send((seq, chunk.clone())).unwrap();
        }
        // Stalled: waits out the stall budget once, then stops waiting.
        let mut throttle = Throttle { bypass: false };
        let started = Instant::now();
        throttle.wait(&tx);
        assert!(started.elapsed() >= SUBSCRIBER_STALL);
        assert!(throttle.bypass);
        let started = Instant::now();
        throttle.wait(&tx);
        assert!(started.elapsed() < Duration::from_millis(50));

        // Draining below the low-water mark restores flow control, and a
        // subscriber that keeps reading is waited for, however long it takes.
        while tx.len() > SUBSCRIBER_LOW_WATER {
            rx.try_recv().unwrap();
        }
        throttle.wait(&tx);
        assert!(!throttle.bypass, "bypass ends once the backlog drains");
        // 20 chunks over the high-water mark: the reader waits ~20 reads.
        for seq in 0..(SUBSCRIBER_HIGH_WATER - SUBSCRIBER_LOW_WATER + 20) as u64 {
            tx.send((seq, chunk.clone())).unwrap();
        }
        let reader = std::thread::spawn(move || {
            // Slower than the stall budget overall, but always progressing.
            for _ in 0..40 {
                std::thread::sleep(Duration::from_millis(5));
                let _ = rx.try_recv();
            }
        });
        let started = Instant::now();
        throttle.wait(&tx);
        assert!(
            !throttle.bypass,
            "a progressing subscriber was treated as stalled"
        );
        assert!(started.elapsed() >= Duration::from_millis(60));
        assert!(tx.len() < SUBSCRIBER_HIGH_WATER);
        reader.join().unwrap();
    }

    #[test]
    fn a_burst_far_past_the_backlog_reaches_a_reading_subscriber_intact() {
        let session =
            sh("head -c 30000000 /dev/zero | tr '\\0' z; echo; echo DONE_$((6*7)); sleep 5");
        let mut rx = session.subscribe();
        let mut bytes = 0usize;
        let mut tail = Vec::new();
        loop {
            match rx.blocking_recv() {
                Ok((_, chunk)) => {
                    bytes += chunk.len();
                    tail.extend_from_slice(&chunk);
                    if String::from_utf8_lossy(&tail).contains("DONE_42") {
                        break;
                    }
                    let keep = tail.len().saturating_sub(16);
                    tail.drain(..keep);
                }
                Err(e) => panic!("subscriber fell behind after {bytes} bytes: {e:?}"),
            }
        }
        assert!(bytes >= 30_000_000);
        session.kill();
    }

    #[test]
    fn runs_a_command_and_captures_its_output() {
        let session = sh("echo NATIVE_PTY_OK");
        assert!(
            wait_for(&session, "NATIVE_PTY_OK"),
            "got: {:?}",
            session.visible_text()
        );
    }

    #[test]
    fn streams_output_to_subscribers() {
        let session = sh("echo STREAMED; sleep 5");
        let mut rx = session.subscribe();
        // Subscribing races the first write, so fall back to the screen, which
        // is what a real late subscriber would be sent as a snapshot.
        let streamed = match rx.blocking_recv() {
            Ok((_, chunk)) => String::from_utf8_lossy(&chunk[..]).contains("STREAMED"),
            Err(_) => false,
        };
        assert!(streamed || wait_for(&session, "STREAMED"));
        session.kill();
    }

    #[test]
    fn accepts_input_and_echoes_it_back() {
        let session = sh("read line; echo GOT:$line");
        session.write_input(b"typed\n").unwrap();
        assert!(
            wait_for(&session, "GOT:typed"),
            "got: {:?}",
            session.visible_text()
        );
    }

    #[test]
    fn a_question_is_answered_once_with_nobody_attached() {
        // Reads until the terminal has been quiet for half a second.
        let session = sh(
            "stty raw -echo min 0 time 5; printf 'ab\\033[6n'; a=$(cat | od -An -tx1 | tr -d ' \\n'); \
             printf \"\\r\\n[$a]\"; sleep 5",
        );
        assert!(
            wait_for(&session, "[1b5b313b3352]"),
            "{}",
            session.visible_text()
        );
    }

    #[test]
    fn input_a_program_does_not_read_waits_without_blocking() {
        // Raw, so the terminal does not cut the line short.
        let session = sh("stty raw -echo; echo READY; sleep 1; head -c 600000 | cksum; sleep 5");
        assert!(wait_for(&session, "READY"));
        let sent: Vec<u8> = (0..600_000u32).map(|i| b'a' + (i % 23) as u8).collect();
        let started = Instant::now();
        for part in sent.chunks(1000) {
            session.write_input(part).unwrap();
        }
        assert!(started.elapsed() < Duration::from_millis(500));
        // All of it arrives, in order: the sum is the one `cksum` gives for `sent`.
        let mut sum = std::process::Command::new("cksum")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        sum.stdin.take().unwrap().write_all(&sent).unwrap();
        let sum = String::from_utf8(sum.wait_with_output().unwrap().stdout).unwrap();
        assert!(wait_for(&session, sum.trim()), "{}", session.visible_text());
        session.kill();
    }

    #[test]
    fn input_nobody_reads_is_refused_past_the_backlog_and_goes_with_the_terminal() {
        let session = sh("stty raw -echo; echo READY; sleep 30");
        assert!(wait_for(&session, "READY"));
        let mib = vec![b'x'; 1024 * 1024];
        let taken = (0..20)
            .take_while(|_| session.write_input(&mib).is_ok())
            .count();
        assert_eq!(taken, INPUT_BACKLOG / mib.len());
        // The thread holds the counter until it ends.
        let waiting = Arc::downgrade(&session.input.waiting);
        session.kill();
        drop(session);
        let deadline = Instant::now() + Duration::from_secs(5);
        while waiting.upgrade().is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(waiting.upgrade().is_none(), "the writer is still blocked");
    }

    #[test]
    fn resizing_updates_the_screen_and_the_child_sees_it() {
        let session = sh("sleep 5");
        assert_eq!(session.size(), (24, 80));
        session.resize(40, 120).unwrap();
        assert_eq!(session.size(), (40, 120));
        // Degenerate sizes are clamped rather than rejected.
        session.resize(0, 0).unwrap();
        assert_eq!(session.size(), (2, 2));
        session.kill();
    }

    #[test]
    fn state_carries_cells_with_their_formatting() {
        let session = sh("printf '\\033[1;31mRED\\033[0m\\n'; sleep 5");
        assert!(wait_for(&session, "RED"));
        let state = session.state(None, StateOptions::default());
        assert_eq!(state["grid"][0][0]["char"], "R");
        assert_eq!(state["grid"][0][0]["bold"], true);
        assert_eq!(state["grid"][0][0]["fgMode"], 1);
        session.kill();
    }

    #[test]
    fn shrinking_keeps_the_cursor_line_like_xterm() {
        let session = sh("i=1; while [ $i -le 30 ]; do echo L$i; i=$((i+1)); done; sleep 5");
        assert!(wait_for(&session, "L30"));
        session.resize(5, 80).unwrap();
        let lines = crate::term_state::plain_lines(&session.state(None, StateOptions::default()));
        let grid: Vec<&String> = lines.iter().rev().take(5).collect();
        assert!(grid.iter().any(|l| l.as_str() == "L30"), "{lines:?}");
        session.kill();
    }

    #[test]
    fn reports_exit_status_once_the_child_finishes() {
        let session = sh("exit 3");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && session.exit_status().is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(session.exit_status(), Some(3));
    }
}
