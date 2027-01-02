//! CI jobs: the queue, and the hub's end of each running one. They are kept in memory only, and so is
//! their output; both may hold what a job was given in confidence.
use super::{
    egress::Egress,
    tools::{self, ToolPack},
    *,
};
use compute_worker::{
    builds::{hex, unhex},
    runs::{self, plain},
    session::{self, Msg, Out},
};
use std::{
    collections::VecDeque,
    sync::{mpsc, Condvar},
    time::{Instant, SystemTime},
};

const KEEP_OUTPUT: usize = 2 << 20;
const KEEP_JOBS: usize = 50;
/// Not yet ended, per provider.
const MAX_LIVE: usize = 20;
/// A worker may turn a job down, as its owner has the last word. Then another one gets it.
const TRIES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Queued,
    Starting,
    Running,
    Ended,
}

impl State {
    pub fn name(self) -> &'static str {
        ["queued", "starting", "running", "ended"][self as usize]
    }
}

/// What the provider asked for. No `Debug`: it holds secrets.
pub struct Spec {
    pub os: String,
    pub arch: String,
    pub labels: Vec<String>,
    pub tools: Vec<String>,
    pub queue_minutes: u64,
    /// Without one, every connection it asks for is refused.
    pub network: bool,
    pub job: runs::Job,
}

/// Where in all of the output it starts, which stream, and the bytes.
pub type Piece = (u64, &'static str, Vec<u8>);

struct Live {
    state: State,
    /// Why it ended, one word.
    reason: &'static str,
    detail: String,
    exit_code: Option<i32>,
    worker: String,
    started: Option<u64>,
    ended: Option<u64>,
    /// Set before its link is closed from this side.
    cut: Option<&'static str>,
    link: Option<Arc<Link>>,
    began: Option<Instant>,
    not_before: Instant,
    tries: u32,
    spec: Option<Arc<Spec>>,
    output: VecDeque<Piece>,
    /// Bytes ever written, and those still kept.
    total: u64,
    kept: usize,
}

pub struct Run {
    pub id: String,
    pub provider: String,
    pub label: String,
    minutes: u16,
    created: u64,
    asked: Instant,
    live: Mutex<Live>,
    changed: Condvar,
}

pub fn now() -> u64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(0, |d| d.as_millis() as u64)
}

impl Run {
    pub fn state(&self) -> State {
        self.live.lock().unwrap().state
    }

    pub fn view(&self) -> Value {
        let l = self.live.lock().unwrap();
        let ended = l.state == State::Ended;
        json!({
            "id": self.id, "provider": self.provider, "label": self.label, "state": l.state.name(),
            "reason": ended.then_some(l.reason), "detail": l.detail, "exitCode": l.exit_code,
            "worker": l.worker, "created": self.created, "started": l.started, "ended": l.ended,
            "timeLimitMinutes": self.minutes,
        })
    }

    /// How it went on the computer that ran it last, for that computer's list of jobs.
    fn result(&self) -> (Option<bool>, String) {
        let l = self.live.lock().unwrap();
        if l.state != State::Ended {
            return (Some(false), "turned down, so it was sent on".into());
        }
        let why = match (l.reason, l.exit_code) {
            ("exited", Some(code)) => return (Some(code == 0), format!("exit code {code}")),
            ("cancelled", _) => "cancelled",
            ("time-limit", _) => "over its time limit",
            ("stopped-by-job", _) => "stopped by the job",
            ("worker-stopped", _) => "stopped by the worker",
            ("refused", _) => "turned down",
            ("worker-lost", _) => "connection lost",
            _ => "failed",
        };
        (Some(false), why.into())
    }

    fn change(&self, f: impl FnOnce(&mut Live)) {
        f(&mut self.live.lock().unwrap());
        self.changed.notify_all();
    }

    fn write(&self, stream: &'static str, data: Vec<u8>) {
        self.change(|l| {
            let at = l.total;
            l.total += data.len() as u64;
            l.kept += data.len();
            l.output.push_back((at, stream, data));
            while l.kept > KEEP_OUTPUT {
                l.kept -= l.output.pop_front().map_or(0, |o| o.2.len());
            }
        });
    }

    /// Output from `from` on, waiting a little for some. The flag says that no more will come.
    pub fn output(&self, from: u64, wait: Duration) -> (Vec<Piece>, bool) {
        let mut l = self.live.lock().unwrap();
        if l.total <= from && l.state != State::Ended {
            l = self.changed.wait_timeout(l, wait).unwrap().0;
        }
        let new = l.output.iter().filter(|o| o.0 + o.2.len() as u64 > from);
        let new = new.map(|(at, stream, data)| {
            let skip = from.saturating_sub(*at) as usize;
            (*at + skip as u64, *stream, data[skip..].to_vec())
        });
        (new.collect(), l.state == State::Ended)
    }

    fn end(&self, reason: &'static str, detail: &str) {
        self.change(|l| {
            if l.state != State::Ended {
                l.state = State::Ended;
                l.reason = reason;
                l.detail = plain(detail);
                l.ended = Some(now());
            }
            // Its secrets are of no more use.
            l.spec = None;
            l.link = None;
        });
    }

    /// Ends it from this side.
    fn cut(&self, reason: &'static str) {
        let link = {
            let mut l = self.live.lock().unwrap();
            if l.state == State::Queued {
                drop(l);
                return self.end(reason, "");
            }
            l.cut.get_or_insert(reason);
            l.link.clone()
        };
        if let Some(link) = link {
            link.end(Why::Us);
        }
    }

    pub fn cancel(&self) {
        self.cut("cancelled");
    }
}

/// Who ended the link to a job, and in whose words.
#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    Us,
    /// The computer turned it down or stopped it.
    Worker(String),
    Lost,
}

/// Ties a job to the computer that runs it.
pub struct Link {
    pub id: u32,
    pub egress: Egress,
    inbox: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    why: Mutex<Option<Why>>,
}

impl Link {
    /// And what will come in over it.
    pub fn new(id: u32, egress: Egress) -> (Self, mpsc::Receiver<Vec<u8>>) {
        let (tx, bytes) = mpsc::channel();
        let link = Self {
            id,
            egress,
            inbox: Mutex::new(Some(tx)),
            why: Mutex::default(),
        };
        (link, bytes)
    }

    pub fn pass(&self, data: &[u8]) {
        if let Some(i) = &*self.inbox.lock().unwrap() {
            let _ = i.send(data.to_vec());
        }
    }

    pub fn end(&self, why: Why) {
        self.why.lock().unwrap().get_or_insert(why);
        self.inbox.lock().unwrap().take();
        self.egress.table.close_all();
    }
}

#[derive(Default)]
pub struct Jobs(Mutex<Vec<Arc<Run>>>);

impl Jobs {
    pub fn all(&self) -> Vec<Arc<Run>> {
        self.0.lock().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Option<Arc<Run>> {
        let all = self.0.lock().unwrap();
        all.iter().find(|r| r.id == id).cloned()
    }

    pub fn add(&self, provider: &str, label: &str, spec: Spec) -> Result<Arc<Run>, &'static str> {
        let mut all = self.0.lock().unwrap();
        let live = |r: &&Arc<Run>| r.provider == provider && r.state() != State::Ended;
        if all.iter().filter(live).count() >= MAX_LIVE {
            return Err("too many jobs at once");
        }
        while all.len() >= KEEP_JOBS {
            match all.iter().position(|r| r.state() == State::Ended) {
                Some(i) => drop(all.remove(i)),
                None => break,
            }
        }
        let mut id = [0; 8];
        getrandom::fill(&mut id).map_err(|_| "no random numbers")?;
        let run = Arc::new(Run {
            id: hex(&id),
            provider: provider.into(),
            label: plain(label),
            minutes: spec.job.minutes,
            created: now(),
            asked: Instant::now(),
            live: Mutex::new(Live {
                state: State::Queued,
                reason: "",
                detail: String::new(),
                exit_code: None,
                worker: String::new(),
                started: None,
                ended: None,
                cut: None,
                link: None,
                began: None,
                not_before: Instant::now(),
                tries: 0,
                spec: Some(Arc::new(spec)),
                output: VecDeque::new(),
                total: 0,
                kept: 0,
            }),
            changed: Condvar::new(),
        });
        all.push(run.clone());
        Ok(run)
    }

    pub fn cancel_all_of(&self, provider: &str) {
        for r in self.all().iter().filter(|r| r.provider == provider) {
            r.cancel();
        }
    }
}

/// Words a provider can choose workers by.
pub fn labels(info: &Info) -> [String; 3] {
    [info.os.clone(), info.arch.clone(), "frogg-worker".into()]
}

fn send_pack(out: &Out, path: &std::path::Path) -> io::Result<()> {
    let mut b = out.bulk();
    io::copy(&mut fs::File::open(path)?, &mut b)?;
    b.finish()
}

impl Hub {
    /// Hands out jobs and ends those that take too long, for as long as the hub runs.
    pub fn dispatch(self: &Arc<Self>) {
        let mut seen = 0;
        loop {
            std::thread::sleep(Duration::from_millis(200));
            for run in self.jobs.all() {
                self.tend(&run);
            }
            // Also shows changes made by the jobs' own threads.
            seen += 1;
            if seen % 2 == 0 {
                self.report_ci();
            }
        }
    }

    fn tend(self: &Arc<Self>, run: &Arc<Run>) {
        let (state, began, spec, ready) = {
            let l = run.live.lock().unwrap();
            (
                l.state,
                l.began,
                l.spec.clone(),
                Instant::now() >= l.not_before,
            )
        };
        let limit = Duration::from_secs(u64::from(run.minutes) * 60);
        if state == State::Running && began.is_some_and(|b| b.elapsed() > limit) {
            return run.cut("time-limit");
        }
        let (State::Queued, Some(spec), true) = (state, spec, ready) else {
            return;
        };
        if run.asked.elapsed() > Duration::from_secs(spec.queue_minutes * 60) {
            return run.end("no-worker", "no computer was free in time");
        }
        // It may have been blocked since.
        if !self.providers.allowed(&run.provider) {
            return run.end("cancelled", "the provider isn't allowed");
        }
        let Some((name, writer, link, bytes, packs)) = self.reserve(&spec) else {
            return;
        };
        let mut go = false;
        run.change(|l| {
            // It may have been cancelled a moment ago.
            go = l.state == State::Queued;
            if go {
                l.state = State::Starting;
                l.link = Some(link.clone());
                l.tries += 1;
                l.worker = name;
            }
        });
        if !go {
            return self.release(&link);
        }
        let (hub, run) = (self.clone(), run.clone());
        std::thread::spawn(move || hub.drive(&run, &spec, &writer, &link, bytes, &packs));
    }

    /// A free computer that has all the job needs.
    #[allow(clippy::type_complexity)]
    fn reserve(
        &self,
        spec: &Spec,
    ) -> Option<(
        String,
        Writer,
        Arc<Link>,
        mpsc::Receiver<Vec<u8>>,
        Vec<(String, ToolPack)>,
    )> {
        let mut all = self.peers.lock().unwrap();
        for (code, p) in all.iter_mut() {
            let has = labels(&p.info);
            let fits = (spec.os.is_empty() || spec.os == p.info.os)
                && (spec.arch.is_empty() || spec.arch == p.info.arch)
                && spec.labels.iter().all(|l| has.contains(l));
            if !fits || p.ci_state() != "free" {
                continue;
            }
            let have = tools::all(&self.store.dir, &p.info.os);
            let packs = spec.tools.iter();
            let packs = packs.map(|n| Some((n.clone(), have.get(n)?.clone())));
            let Some(packs) = packs.collect::<Option<Vec<_>>>() else {
                continue;
            };
            let w = p.writer.clone();
            let rules = spec.network.then(|| self.rules.clone());
            let egress = Egress::new(rules, move |f| w.send(&f));
            let id = self.next.fetch_add(1, Ordering::SeqCst);
            let (link, bytes) = Link::new(id, egress);
            let link = Arc::new(link);
            p.run = Some(link.clone());
            let name = if p.prefs.name(&p.info).is_empty() {
                code.clone()
            } else {
                p.prefs.name(&p.info).to_owned()
            };
            return Some((name, p.writer.clone(), link, bytes, packs));
        }
        None
    }

    fn drive(
        &self,
        run: &Run,
        spec: &Spec,
        writer: &Writer,
        link: &Arc<Link>,
        bytes: mpsc::Receiver<Vec<u8>>,
        packs: &[(String, ToolPack)],
    ) {
        self.report();
        let from = self.providers.list().remove(&run.provider);
        let source = from.map_or_else(|| run.provider.clone(), |p| p.name);
        let what = json!({ "title": run.label, "source": source, "run": run.id });
        self.job_starts(link.id, "ci", what);
        self.converse(run, spec, writer, link, bytes, packs);
        let (ok, result) = run.result();
        self.job_ends(link.id, ok, &result);
        // Its sandbox goes before the computer takes the next job, which comes after this message.
        let _ = writer.send(&Frame::new(Kind::Close, link.id, []));
        self.release(link);
        self.report();
        self.report_ci();
    }

    /// Frees the computer.
    fn release(&self, link: &Link) {
        link.end(Why::Us);
        for p in self.peers.lock().unwrap().values_mut() {
            p.run.take_if(|l| l.id == link.id);
        }
    }

    /// Answers whatever the computer asks, until the job is over.
    fn converse(
        &self,
        run: &Run,
        spec: &Spec,
        writer: &Writer,
        link: &Arc<Link>,
        bytes: mpsc::Receiver<Vec<u8>>,
        packs: &[(String, ToolPack)],
    ) {
        let header = runs::Header {
            minutes: run.minutes,
            label: run.label.clone(),
            packs: packs
                .iter()
                .filter_map(|(_, t)| Some((unhex(&t.pack.sha256)?, t.pack.size)))
                .collect(),
        };
        let (id, w) = (link.id, writer.clone());
        let sent = writer.send(&Frame::new(Kind::Run, id, header.encode()));
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        let (out, mut input) = session::start(
            move || bytes.recv().map_err(gone),
            move |m| w.send(&Frame::new(Kind::Data, id, m)),
        );
        let mut started = false;
        while sent.is_ok() {
            let Ok((kind, data)) = input.recv() else {
                break;
            };
            let text = || String::from_utf8_lossy(&data).into_owned();
            let answered = match kind {
                Msg::NeedJob => (|| {
                    let mut job = spec.job.clone();
                    job.tools = packs.iter().map(|(n, t)| t.tool(n)).collect();
                    let mut z = zstd::Encoder::new(out.bulk(), 3)?;
                    serde_json::to_writer(&mut z, &job)?;
                    z.finish()?.finish()
                })(),
                Msg::NeedPack => {
                    let p = data.first().and_then(|i| packs.get(usize::from(*i)));
                    let Some((name, t)) = p else { break };
                    let mb = t.pack.size >> 20;
                    run.change(|l| l.detail = format!("sending {name}, {mb} MB"));
                    send_pack(&out, &toolchain::pack_path(&self.store.dir, &t.pack.sha256))
                }
                Msg::Note => {
                    run.change(|l| l.detail = plain(&text()));
                    Ok(())
                }
                Msg::Started => {
                    started = true;
                    run.change(|l| {
                        l.state = State::Running;
                        l.detail = String::new();
                        l.started = Some(now());
                        l.began = Some(Instant::now());
                    });
                    Ok(())
                }
                Msg::Out => {
                    run.write("stdout", data);
                    Ok(())
                }
                Msg::Err => {
                    run.write("stderr", data);
                    Ok(())
                }
                Msg::Exit => {
                    let code = data[..].try_into().map_or(1, i32::from_le_bytes);
                    run.change(|l| l.exit_code = Some(code));
                    return run.end("exited", "");
                }
                Msg::Stopped => return run.end("stopped-by-job", &text()),
                Msg::Refused => return run.end("failed", &text()),
                _ => break,
            };
            // It may have said why; the next message, or the lack of one, tells.
            if answered.is_err() && out.is_closed() {
                break;
            }
        }
        let why = link.why.lock().unwrap().clone();
        let mut again = false;
        run.change(|l| {
            // Its command never ran, so nothing is lost by trying again.
            again = l.cut.is_none() && !started && l.tries < TRIES;
            if again {
                l.state = State::Queued;
                l.link = None;
                l.worker = String::new();
                l.not_before = Instant::now() + Duration::from_secs(3);
            }
        });
        if again {
            return;
        }
        let cut = run.live.lock().unwrap().cut;
        match (cut, why) {
            (Some(reason), _) => run.end(reason, ""),
            (None, Some(Why::Worker(w))) if started => run.end("worker-stopped", &w),
            (None, Some(Why::Worker(w))) => run.end("refused", &w),
            (None, _) => run.end("worker-lost", "the connection to the computer was lost"),
        }
    }
}
