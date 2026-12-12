//! The service's event loop: a gateway session feeds one dispatch worker. No interval polling:
//!
//! - READY / RESUMED: one catch-up (`dispatch` from the ledger cursor, plus the closed-thread
//!   sweep), so nothing posted while the service was down is lost. It is the only REST read.
//! - MESSAGE_CREATE: delivered at once (spawn a triage agent, or steer the thread's owner). Over
//!   `maxAgents` running triage agents a new post is queued (👀 ⏳) and a catch-up every
//!   `QUEUE_POLL` dispatches the oldest as slots free.
//! - INTERACTION_CREATE on an ask: acked at once, the pick recorded on the card, the answer
//!   delivered like a reply.
//! - THREAD_UPDATE: a thread archived in Discord is closed in the ledger and its agent archived;
//!   one reopened is tracked again.
//!
//! The worker handles one batch at a time, coalescing whatever queued while it was busy. A delivery
//! that failed (daemon down) stays in the carry and is retried with backoff; so is a failed catch-up.

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::config::Settings;
use crate::ctx::Ctx;
use crate::events::Carry;
use crate::gateway::{self, Event};
use crate::read::Answer;
use crate::scope::Scope;
use crate::serve::App;
use crate::state::Store;

const RETRY_MIN: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
/// How often the stall check runs while idle. It only reads the daemon.
const WATCHDOG_EVERY: Duration = Duration::from_secs(300);
/// While posts are queued for a triage slot, a catch-up this often dispatches them as agents
/// finish.
const QUEUE_POLL: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum Work {
    CatchUp,
    /// The periodic stall check (`watchdog`): daemon reads only, silent unless something stalled.
    Watchdog,
    Message(Value),
    Answer(Answer),
    Thread(Value),
}

impl App {
    /// Starts the gateway session and the dispatch worker.
    pub fn start_live(&self) {
        let (tx, rx) = unbounded_channel();
        tokio::spawn(self.clone().worker(rx));
        tokio::spawn(self.clone().gateway_loop(tx));
    }

    fn set_gateway(&self, s: impl Into<String>, failed: bool) {
        let mut st = self.status.lock().unwrap();
        st.gateway = s.into();
        st.gateway_failed = failed;
    }

    /// Holds a gateway session for the configured token, reconnecting on config changes. After a
    /// fatal close (bad token, intents refused) it waits for new settings or "Dispatch now".
    async fn gateway_loop(self, tx: UnboundedSender<Work>) {
        loop {
            let s = Settings::resolve(&self.config());
            let Some(token) = s.token.clone().filter(|_| s.channel_id.is_some()) else {
                self.set_gateway("waiting for a bot token and channel", true);
                self.reconnect.notified().await;
                continue;
            };
            self.set_gateway("connecting", false);
            let (etx, mut erx) = unbounded_channel();
            let mut gw = tokio::spawn(gateway::run(gateway::default_url(), token, etx));
            let mut scope = Scope::new(s.channel_id.clone().unwrap_or_default());
            let pump = async {
                while let Some(ev) = erx.recv().await {
                    self.on_event(ev, &tx, &mut scope);
                }
            };
            tokio::select! {
                _ = pump => {}
                _ = self.reconnect.notified() => {
                    gw.abort();
                    continue;
                }
            }
            let why = (&mut gw)
                .await
                .unwrap_or_else(|e| format!("gateway task: {e}"));
            eprintln!("gateway stopped: {why}");
            self.set_gateway(format!("stopped: {why}"), true);
            self.reconnect.notified().await;
        }
    }

    fn on_event(&self, ev: Event, tx: &UnboundedSender<Work>, scope: &mut Scope) {
        match ev {
            Event::Ready { resumed, user } => {
                self.set_gateway(
                    if resumed {
                        "connected (resumed)".to_owned()
                    } else {
                        format!("connected as {user}")
                    },
                    false,
                );
                let _ = tx.send(Work::CatchUp);
            }
            Event::Down(why) => self.set_gateway(format!("reconnecting: {why}"), false),
            Event::Dispatch { t, d } => {
                scope.observe(&t, &d);
                self.on_dispatch(&t, d, tx, scope);
            }
        }
    }

    /// Hands a dispatch in the channel or its threads to the worker. Other channels' messages and
    /// clicks are not ours: they are neither delivered nor acked.
    fn on_dispatch(&self, t: &str, d: Value, tx: &UnboundedSender<Work>, scope: &Scope) {
        let relevant = matches!(t, "MESSAGE_CREATE" | "THREAD_UPDATE" | "INTERACTION_CREATE");
        if !relevant || !scope.admits(&d, || Store::new(&self.state_dir).load().ok()) {
            return;
        }
        match t {
            "MESSAGE_CREATE" => {
                let _ = tx.send(Work::Message(d));
            }
            "THREAD_UPDATE" => {
                let _ = tx.send(Work::Thread(d));
            }
            // Acked off the worker: Discord wants the callback within 3 s.
            "INTERACTION_CREATE" => {
                let ctx = self.ctx();
                let tx = tx.clone();
                tokio::spawn(async move {
                    if let Some(a) = ctx.on_interaction(&d).await {
                        let _ = tx.send(Work::Answer(a));
                    }
                });
            }
            _ => {}
        }
    }

    async fn worker(self, mut rx: UnboundedReceiver<Work>) {
        let mut carry = Carry::default();
        let mut catch_up_due = false;
        let mut retry = RETRY_MIN;
        loop {
            let pending = catch_up_due || !carry.is_empty();
            let queued = Store::new(&self.state_dir)
                .load()
                .ok()
                .is_some_and(|s| s.queued.is_some_and(|q| !q.is_empty()));
            let first = tokio::select! {
                w = rx.recv() => match w {
                    Some(w) => Some(w),
                    None => return,
                },
                _ = self.kick.notified() => Some(Work::CatchUp),
                _ = tokio::time::sleep(retry), if pending => None,
                _ = tokio::time::sleep(QUEUE_POLL), if queued => Some(Work::CatchUp),
                _ = tokio::time::sleep(WATCHDOG_EVERY) => Some(Work::Watchdog),
            };
            let retrying = first.is_none();
            let mut batch: Vec<Work> = first.into_iter().collect();
            while let Ok(w) = rx.try_recv() {
                batch.push(w);
            }
            let ctx = self.ctx();
            let mut report = Vec::new();
            let mut error = None;
            for w in batch {
                match w {
                    Work::CatchUp => catch_up_due = true,
                    Work::Watchdog => {
                        report.extend(ctx.watchdog().await);
                    }
                    Work::Message(m) => carry.push_message(m),
                    Work::Answer(a) => carry.push_answer(a),
                    Work::Thread(t) => match ctx.on_thread_update(&t).await {
                        Ok(Some(r)) => report.push(r),
                        Ok(None) => {}
                        Err(e) => eprintln!("thread update: {e}"),
                    },
                }
            }
            let mut ran = !report.is_empty();
            if catch_up_due {
                ran = true;
                match ctx.catch_up(false).await {
                    Ok((r, held)) => {
                        catch_up_due = false;
                        report.extend(r);
                        for m in held {
                            carry.push_message(m);
                        }
                        self.remember_server_id(&ctx).await;
                    }
                    Err(e) => error = Some(format!("catch-up: {e}")),
                }
            }
            match ctx.deliver_events(&mut carry).await {
                Ok(Some(r)) => {
                    ran = true;
                    report.extend(r);
                }
                Ok(None) => {}
                Err(e) => {
                    ran = true;
                    error = Some(e);
                }
            }
            if ran {
                self.record(report, error);
            }
            retry = if retrying {
                (retry * 2).min(RETRY_MAX)
            } else {
                RETRY_MIN
            };
        }
    }

    /// Remembers the daemon's server id, for session links on remote daemons.
    async fn remember_server_id(&self, ctx: &Ctx) {
        let Ok(d) = ctx.daemon().await else { return };
        let Some(id) = &d.server_id else { return };
        let mut cfg = self.config();
        if cfg.daemon.server_id.as_deref() != Some(id) {
            cfg.daemon.server_id = Some(id.clone());
            let _ = cfg.save(&self.config_path);
        }
    }

    fn record(&self, report: Vec<String>, error: Option<String>) {
        let mut s = self.status.lock().unwrap();
        s.runs += 1;
        s.last_run = Some(crate::state::now_iso());
        s.last_report = report;
        if let Some(e) = &error {
            eprintln!("dispatch: {e}");
        }
        s.last_error = error;
    }
}
