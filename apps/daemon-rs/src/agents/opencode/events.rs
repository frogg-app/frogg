//! What an OpenCode session says, read for as long as the agent is open: by the turn that runs,
//! else by [`BetweenTurns`], which turns a run OpenCode starts by itself into a turn of the chat
//! and gives its questions an answer. A dropped event stream is opened again while the server
//! lives, and what was missed is read from the session (`reconcileAfterGap`).

use std::collections::VecDeque;
use std::sync::Weak;

use super::*;

/// The first and longest pause between two tries to reach a server that lives.
const RETRY: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(1);

/// `createOpenCodeMessageId`: OpenCode sorts messages by id, so it begins with the time.
pub(super) fn new_message_id() -> String {
    static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let counter = {
        let mut last = LAST.lock().unwrap();
        *last = if last.0 == now {
            (now, last.1 + 1)
        } else {
            (now, 1)
        };
        last.1
    };
    let ascending = (now * 0x1000 + counter) & 0xffff_ffff_ffff;
    let random = uuid::Uuid::new_v4().simple().to_string();
    format!("msg_{ascending:012x}{}", &random[..14])
}

/// Something for the reader of a [`Feed`].
enum Item {
    /// An OpenCode event to translate.
    Raw(Value),
    /// A stream event for the chat, as it is.
    Emit(Value),
}

fn raw(kind: &str, properties: Value) -> Item {
    Item::Raw(json!({ "type": kind, "properties": properties }))
}

/// What the reader of a [`Feed`] waits for.
#[derive(Clone, Copy)]
enum Waiting<'a> {
    /// The end of a turn, with the message its prompt became. `/compact` and the turns
    /// OpenCode starts have none.
    Turn(Option<&'a str>),
    /// OpenCode starting something by itself.
    Idle,
}

pub(super) struct Feed {
    /// None once the stream ended.
    events: Option<mpsc::Receiver<Value>>,
    /// What was missed while there was no stream.
    queue: VecDeque<Item>,
    pub translator: Translator,
}

/// Permission and question requests the user has not answered; true for a question.
type Asked = Arc<Mutex<HashMap<String, bool>>>;

/// One agent's session on the server.
pub(super) struct Followed {
    pub server: Arc<Server>,
    pub session: String,
    /// The settings of its last turn.
    pub input: Mutex<TurnInput>,
    /// Read by the turn that runs, else by [`BetweenTurns`].
    pub feed: Arc<tokio::sync::Mutex<Feed>>,
    /// The turns that run or wait for `feed`.
    turns: watch::Sender<usize>,
    asked: Asked,
    children: Children,
}

/// Counts one reader that is not [`BetweenTurns`] in [`Followed::turns`].
pub(super) struct TurnGuard(Arc<Followed>);

impl TurnGuard {
    pub fn new(followed: &Arc<Followed>) -> Self {
        followed.turns.send_modify(|n| *n += 1);
        Self(followed.clone())
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.0.turns.send_modify(|n| *n -= 1);
    }
}

/// Opens the server's events, once they are certain to arrive.
async fn open(http: &Http) -> Result<mpsc::Receiver<Value>, String> {
    let mut events = http.sse("/global/event").await?;
    let connected = tokio::time::timeout(STREAM_READY_TIMEOUT, async {
        while let Some(record) = events.recv().await {
            if mapper::unwrap_global(&record).is_some_and(|e| e["type"] == "server.connected") {
                return true;
            }
        }
        false
    })
    .await;
    if connected == Ok(true) {
        Ok(events)
    } else {
        Err("OpenCode event stream did not connect".into())
    }
}

impl Followed {
    pub fn new(
        server: Arc<Server>,
        session: String,
        input: &TurnInput,
        children: Children,
    ) -> Arc<Self> {
        let mut translator = Translator::new(&session);
        translator.windows = server.windows.clone();
        Arc::new(Self {
            feed: Arc::new(tokio::sync::Mutex::new(Feed {
                events: None,
                queue: VecDeque::new(),
                translator,
            })),
            server,
            session,
            input: Mutex::new(input.clone()),
            turns: watch::Sender::new(0),
            asked: Asked::default(),
            children,
        })
    }

    fn path(&self, rest: &str) -> String {
        format!("/session/{}{rest}", encode(&self.session))
    }

    fn directory(&self) -> String {
        self.input.lock().unwrap().cwd.clone()
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        let directory = self.directory();
        self.server
            .http
            .ok("GET", path, Some(&directory), None)
            .await
    }

    /// Starts reading if nothing does yet.
    pub async fn connect(&self, feed: &mut Feed) -> Result<(), String> {
        if feed.events.is_none() {
            feed.events = Some(open(&self.server.http).await?);
        }
        Ok(())
    }

    /// Finds child sessions and what became of the known ones, for the chat.
    pub async fn find_children(&self, feed: &mut Feed) -> Vec<Value> {
        let mut known = self
            .children
            .lock()
            .unwrap()
            .get(&self.session)
            .cloned()
            .unwrap_or_default();
        let directory = self.directory();
        let found =
            discover_children(&self.server.http, &self.session, &directory, &mut known).await;
        for (child, presentation) in &known {
            feed.translator.adopt_child(child, presentation.clone());
        }
        self.children
            .lock()
            .unwrap()
            .insert(self.session.clone(), known);
        found
    }

    /// What came since the last turn, without its end: that turn said how it ended.
    pub async fn catch_up(&self, feed: &mut Feed, out: &mpsc::Sender<ProviderEvent>) {
        let mut late: Vec<Item> = feed.queue.drain(..).collect();
        while let Some(Ok(record)) = feed.events.as_mut().map(|e| e.try_recv()) {
            late.extend(mapper::unwrap_global(&record).map(Item::Raw));
        }
        for item in late {
            for action in self.idle_actions(feed, item) {
                match action {
                    Action::Stream(event) => {
                        let _ = out.send(ProviderEvent::Stream(event)).await;
                    }
                    Action::Permission(request) => self.ask(out, request).await,
                }
            }
        }
    }

    /// The actions of an event, keeping what is known of the child sessions.
    fn translate(&self, feed: &mut Feed, event: &Value) -> Vec<Action> {
        let actions = feed.translator.translate(event);
        if actions
            .iter()
            .any(|a| matches!(a, Action::Stream(e) if e["type"] == "provider_subagent"))
        {
            self.children
                .lock()
                .unwrap()
                .insert(self.session.clone(), feed.translator.known_children());
        }
        actions
    }

    /// What of an event concerns the chat while no turn runs: sub-agents and requests.
    fn idle_actions(&self, feed: &mut Feed, item: Item) -> Vec<Action> {
        let event = match item {
            Item::Emit(event) => return vec![Action::Stream(event)],
            Item::Raw(event) => event,
        };
        let mut actions = self.translate(feed, &event);
        actions.retain(|a| match a {
            Action::Stream(e) => e["type"] == "provider_subagent",
            Action::Permission(_) => true,
        });
        actions
    }

    /// True when the session's own work goes on.
    fn is_busy(&self, event: &Value) -> bool {
        event["type"] == "session.status"
            && event["properties"]["sessionID"] == self.session.as_str()
            && matches!(
                event["properties"]["status"]["type"].as_str(),
                Some("busy" | "retry")
            )
    }

    /// The next thing the session says. Safe to drop: a stream that opens again later is
    /// caught up with then. Fails once the server is gone.
    async fn next(&self, feed: &mut Feed, waiting: Waiting<'_>) -> Result<Item, String> {
        loop {
            if let Some(item) = feed.queue.pop_front() {
                return Ok(item);
            }
            let Some(events) = &mut feed.events else {
                self.recover(feed, waiting).await?;
                continue;
            };
            match events.recv().await {
                Some(record) => {
                    if let Some(event) = mapper::unwrap_global(&record) {
                        return Ok(Item::Raw(event));
                    }
                }
                None => feed.events = None,
            }
        }
    }

    /// Runs `work` until it succeeds, for as long as the server lives and answers within
    /// [`STREAM_READY_TIMEOUT`].
    async fn retry<T, F: std::future::Future<Output = Result<T, String>>>(
        &self,
        mut work: impl FnMut() -> F,
    ) -> Result<T, String> {
        let give_up = tokio::time::Instant::now() + STREAM_READY_TIMEOUT;
        let mut pause = RETRY;
        loop {
            // A server that died takes a moment to be seen as gone.
            tokio::time::sleep(pause).await;
            if !self.server.alive().await {
                return Err("OpenCode event stream closed".into());
            }
            match work().await {
                Ok(value) => return Ok(value),
                Err(error) if tokio::time::Instant::now() >= give_up => return Err(error),
                Err(_) => pause = (pause * 2).min(RETRY_MAX),
            }
        }
    }

    /// `reconcileAfterGap`: opens the stream again and queues what was missed.
    async fn recover(&self, feed: &mut Feed, waiting: Waiting<'_>) -> Result<(), String> {
        let events = self.retry(|| open(&self.server.http)).await?;
        let mut queue = VecDeque::new();
        self.missed_children(feed, &mut queue).await;
        self.missed_requests(feed, &mut queue).await;

        let statuses = self
            .retry(|| async {
                let statuses = self.get("/session/status").await?;
                if statuses.is_object() {
                    Ok(statuses)
                } else {
                    Err("OpenCode returned an invalid session status response".into())
                }
            })
            .await?;
        // OpenCode leaves idle sessions out.
        let status = &statuses[self.session.as_str()];
        let idle = !matches!(status["type"].as_str(), Some("busy" | "retry"));
        let ended = raw(
            "session.status",
            json!({ "sessionID": self.session, "status": { "type": "idle" } }),
        );
        match waiting {
            Waiting::Idle if idle => {}
            Waiting::Idle => queue.push_back(raw(
                "session.status",
                json!({ "sessionID": self.session, "status": { "type": "busy" } }),
            )),
            Waiting::Turn(None) if idle => queue.push_back(ended),
            Waiting::Turn(None) => {}
            Waiting::Turn(Some(message)) => {
                let path = self.path("/message");
                let messages = self.retry(|| self.get(&path)).await?;
                let messages = messages.as_array().map(Vec::as_slice).unwrap_or_default();
                match messages.iter().position(|m| m["info"]["id"] == message) {
                    Some(from) => {
                        let own = &messages[from..];
                        replay(feed, own, &mut queue);
                        if idle {
                            let error = last_error(own).map(|error| {
                                raw(
                                    "session.error",
                                    json!({ "sessionID": self.session, "error": error }),
                                )
                            });
                            queue.push_back(error.unwrap_or(ended));
                        }
                    }
                    None if idle => queue.push_back(raw(
                        "session.error",
                        json!({ "sessionID": self.session, "error":
                            "OpenCode's event stream was interrupted, and the prompt is not in the session" }),
                    )),
                    None => {}
                }
            }
        }
        feed.queue.append(&mut queue);
        feed.events = Some(events);
        Ok(())
    }

    /// What child sessions said and became. One that is new is told whole.
    async fn missed_children(&self, feed: &mut Feed, queue: &mut VecDeque<Item>) {
        let before: Vec<String> = feed.translator.known_children().into_keys().collect();
        queue.extend(self.find_children(feed).await.into_iter().map(Item::Emit));
        let now = feed.translator.known_children();
        for child in before {
            let path = format!("/session/{}/message", encode(&child));
            let Ok(messages) = self.get(&path).await else {
                continue;
            };
            let messages = messages.as_array().map(Vec::as_slice).unwrap_or_default();
            // Older ones are in the chat from before.
            let Some(from) = messages.iter().position(|m| {
                m["info"]["id"]
                    .as_str()
                    .is_some_and(|id| feed.translator.child_saw(&child, id))
            }) else {
                continue;
            };
            replay(feed, &messages[from..], queue);
            // Rows mark a child as running.
            match now.get(&child).and_then(|p| p.status.as_deref()) {
                Some("completed") => queue.push_back(raw(
                    "session.status",
                    json!({ "sessionID": child, "status": { "type": "idle" } }),
                )),
                Some("failed") => queue.push_back(raw(
                    "session.error",
                    json!({ "sessionID": child, "error": last_error(&messages[from..]) }),
                )),
                _ => {}
            }
        }
    }

    /// `reconcileBlockingRequests`: requests not asked yet, and those somebody answered.
    async fn missed_requests(&self, feed: &Feed, queue: &mut VecDeque<Item>) {
        let children = feed.translator.known_children();
        for (path, kind, question) in [
            ("/permission", "permission.asked", false),
            ("/question", "question.asked", true),
        ] {
            let Ok(Value::Array(open)) = self.get(path).await else {
                continue;
            };
            let mut asked = self.asked.lock().unwrap();
            asked.retain(|id, of| {
                let gone = *of == question && !open.iter().any(|r| r["id"] == id.as_str());
                if gone {
                    queue.push_back(Item::Emit(json!({
                        "type": "permission_resolved", "provider": PROVIDER,
                        "requestId": id, "resolution": { "behavior": "allow" },
                    })));
                }
                !gone
            });
            for request in open {
                let session = request["sessionID"].as_str().unwrap_or("");
                let own = session == self.session || children.contains_key(session);
                if own && !asked.contains_key(request["id"].as_str().unwrap_or("")) {
                    queue.push_back(raw(kind, request));
                }
            }
        }
    }

    /// Has the user answer a request, or answers it when they let everything pass.
    async fn ask(&self, out: &mpsc::Sender<ProviderEvent>, request: Value) {
        let _ = self.begin_ask(out, request).await;
    }

    /// [`Self::ask`]; None when nobody has to answer, else it ends with the answer.
    async fn begin_ask(
        &self,
        out: &mpsc::Sender<ProviderEvent>,
        request: Value,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if self.auto_answer(&request).await {
            return None;
        }
        let id = request["id"].as_str().unwrap_or("").to_string();
        let question = request["kind"] == "question";
        // Told again after a gap.
        if self.asked.lock().unwrap().insert(id, question).is_some() {
            return None;
        }
        Some(spawn_permission(
            self.server.http.clone(),
            out.clone(),
            self.directory(),
            request,
            self.asked.clone(),
        ))
    }

    async fn auto_answer(&self, request: &Value) -> bool {
        let wanted = {
            let input = self.input.lock().unwrap();
            auto_accept(&input.config, input.mode_id.as_deref())
        };
        if request["kind"] != "tool" || !wanted {
            return false;
        }
        let id = encode(request["id"].as_str().unwrap_or(""));
        let _ = self
            .server
            .http
            .call(
                "POST",
                &format!("/permission/{id}/reply"),
                Some(&self.directory()),
                Some(json!({ "reply": "once" })),
            )
            .await;
        true
    }

    /// True when the session has the message `id`.
    async fn has_message(&self, id: &str) -> bool {
        self.get(&self.path("/message"))
            .await
            .is_ok_and(|messages| {
                messages
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|m| m["info"]["id"] == id)
            })
    }

    /// Reads a turn to its end. `message` is what its prompt became, `failed` the error of the
    /// request that began it, `started` that OpenCode is known to be at work on it.
    pub async fn drive(
        &self,
        feed: &mut Feed,
        message: Option<&str>,
        mut started: bool,
        mut failed: mpsc::Receiver<String>,
        out: &mpsc::Sender<ProviderEvent>,
        cancel: &mut watch::Receiver<bool>,
    ) {
        let mut interrupted = false;
        let grace = tokio::time::sleep(Duration::from_secs(365 * 24 * 3600));
        tokio::pin!(grace);
        loop {
            let item = tokio::select! {
                item = self.next(feed, Waiting::Turn(message)) => item,
                Some(error) = failed.recv(), if !interrupted => Err(error),
                _ = until_canceled(cancel), if !interrupted => {
                    interrupted = true;
                    grace.as_mut().reset(tokio::time::Instant::now() + CANCEL_GRACE);
                    let directory = self.directory();
                    let path = self.path("/abort");
                    let abort = self.server.http.call("POST", &path, Some(&directory), None);
                    let _ = tokio::time::timeout(ABORT_TIMEOUT, abort).await;
                    continue;
                }
                _ = &mut grace, if interrupted => {
                    let _ = out.send(ProviderEvent::Stream(canceled())).await;
                    return;
                }
            };
            let event = match item {
                Ok(Item::Raw(event)) => event,
                Ok(Item::Emit(event)) => {
                    if out.send(ProviderEvent::Stream(event)).await.is_err() {
                        return;
                    }
                    continue;
                }
                Err(error) => {
                    let end = if interrupted {
                        canceled()
                    } else {
                        json!({ "type": "turn_failed", "provider": PROVIDER, "error": error })
                    };
                    let _ = out.send(ProviderEvent::Stream(end)).await;
                    return;
                }
            };
            started = started
                || self.is_busy(&event)
                || message.is_some_and(|m| event["properties"]["info"]["id"] == m);
            for action in self.translate(feed, &event) {
                match action {
                    Action::Stream(mut e) => {
                        let terminal = crate::agents::provider::is_terminal(&e);
                        // The end of the turn before can come after this one's prompt went out.
                        if terminal && !started && e["type"] != "turn_failed" {
                            let own = match message {
                                Some(message) => self.has_message(message).await,
                                None => false,
                            };
                            if !own && !interrupted {
                                continue;
                            }
                        }
                        if terminal && interrupted {
                            e = canceled();
                        }
                        if out.send(ProviderEvent::Stream(e)).await.is_err() || terminal {
                            return;
                        }
                    }
                    Action::Permission(request) => self.ask(out, request).await,
                }
            }
        }
    }
}

/// `messages` as the events that told them.
fn replay(feed: &mut Feed, messages: &[Value], queue: &mut VecDeque<Item>) {
    for message in messages {
        queue.push_back(raw("message.updated", json!({ "info": message["info"] })));
        for part in message["parts"].as_array().into_iter().flatten() {
            feed.translator.hold(part);
            queue.push_back(raw("message.part.updated", json!({ "part": part })));
        }
    }
}

/// The error the last assistant message ended with.
fn last_error(messages: &[Value]) -> Option<Value> {
    messages
        .iter()
        .rev()
        .find(|m| m["info"]["role"] == "assistant")
        .and_then(|m| m["info"].get("error"))
        .filter(|e| !e.is_null())
        .cloned()
}

pub(super) type FollowedAgents = Arc<Mutex<HashMap<String, Arc<Followed>>>>;

/// Reads a session while no turn does.
pub(super) struct BetweenTurns {
    pub provider_id: String,
    pub sink: mpsc::UnboundedSender<Background>,
    /// Weak, so an agent that closed is not kept.
    pub followed: Weak<Followed>,
    pub agents: FollowedAgents,
    pub running: Arc<Mutex<HashMap<String, Running>>>,
    pub agent_id: String,
}

impl BetweenTurns {
    pub async fn run(self, feed: Arc<tokio::sync::Mutex<Feed>>, mut turns: watch::Receiver<usize>) {
        loop {
            if turns.wait_for(|n| *n == 0).await.map(|_| ()).is_err() {
                return;
            }
            let mut feed = feed.lock().await;
            let item = {
                // Only the wait for a connected stream may hold no session: it can take forever.
                let Some(followed) = self.followed.upgrade() else {
                    return;
                };
                if feed.events.is_none() || !feed.queue.is_empty() {
                    tokio::select! {
                        biased;
                        _ = wanted(&mut turns) => continue,
                        item = followed.next(&mut feed, Waiting::Idle) => item,
                    }
                } else {
                    drop(followed);
                    let events = feed.events.as_mut().expect("checked above");
                    let record = tokio::select! {
                        biased;
                        wanted = wanted(&mut turns) => match wanted {
                            true => continue,
                            false => return,
                        },
                        record = events.recv() => record,
                    };
                    let Some(record) = record else {
                        feed.events = None;
                        continue;
                    };
                    match mapper::unwrap_global(&record) {
                        Some(event) => Ok(Item::Raw(event)),
                        None => continue,
                    }
                }
            };
            let Some(followed) = self.followed.upgrade() else {
                return;
            };
            let Ok(item) = item else {
                // The server is gone; the next prompt starts one.
                let mut agents = self.agents.lock().unwrap();
                if agents
                    .get(&self.agent_id)
                    .is_some_and(|f| Arc::ptr_eq(f, &followed))
                {
                    agents.remove(&self.agent_id);
                }
                return;
            };
            // Messages can change after a run; only its status says that one began.
            if matches!(&item, Item::Raw(event) if followed.is_busy(event)) {
                self.own_turn(&followed, &mut feed, item).await;
                continue;
            }
            for action in followed.idle_actions(&mut feed, item) {
                match action {
                    Action::Stream(event) => {
                        let _ = self.sink.send(Background::Event {
                            agent_id: self.agent_id.clone(),
                            event: stamp(event, &self.provider_id),
                        });
                    }
                    Action::Permission(request) => self.ask(&followed, request).await,
                }
            }
        }
    }

    /// `startAutonomousTurn`: a run OpenCode began.
    async fn own_turn(&self, followed: &Arc<Followed>, feed: &mut Feed, first: Item) {
        feed.translator.next_turn();
        feed.queue.push_front(first);
        let (out, mut cancel) = self.open();
        // The user can add to it like to one of theirs.
        self.running.lock().unwrap().insert(
            self.agent_id.clone(),
            Running {
                http: followed.server.http.clone(),
                session: followed.session.clone(),
                input: followed.input.lock().unwrap().clone(),
            },
        );
        let (_, never) = mpsc::channel(1);
        followed
            .drive(feed, None, true, never, &out, &mut cancel)
            .await;
        self.running.lock().unwrap().remove(&self.agent_id);
    }

    /// Asking the user is a turn of its own, so the chat shows it is waiting.
    async fn ask(&self, followed: &Arc<Followed>, request: Value) {
        if followed.auto_answer(&request).await {
            return;
        }
        let (out, mut canceled) = self.open();
        let Some(answered) = followed.begin_ask(&out, request).await else {
            let _ = out.send(ProviderEvent::Stream(completed())).await;
            return;
        };
        tokio::spawn(async move {
            let _ = answered.await;
            let end = if *canceled.borrow_and_update() {
                super::canceled()
            } else {
                completed()
            };
            let _ = out.send(ProviderEvent::Stream(end)).await;
        });
    }

    /// Opens a turn the manager runs like its own.
    fn open(&self) -> (mpsc::Sender<ProviderEvent>, watch::Receiver<bool>) {
        // Roomy: the manager may have to settle its own turn before it reads this one.
        let (out, events) = mpsc::channel(4096);
        let (cancel, canceled) = watch::channel(false);
        let _ = self.sink.send(Background::Turn {
            agent_id: self.agent_id.clone(),
            events,
            cancel,
        });
        let (out, _) = forward(self.provider_id.clone(), out);
        (out, canceled)
    }
}

fn completed() -> Value {
    json!({ "type": "turn_completed", "provider": PROVIDER })
}

/// Ends when a turn wants the feed; false when the agent closed.
async fn wanted(turns: &mut watch::Receiver<usize>) -> bool {
    turns.wait_for(|n| *n > 0).await.is_ok()
}

/// Keeps `followed` as the agent's session and reads it between turns.
pub(super) fn keep(
    followed: &Arc<Followed>,
    agents: &FollowedAgents,
    running: &Arc<Mutex<HashMap<String, Running>>>,
    sink: mpsc::UnboundedSender<Background>,
    provider_id: &str,
    agent_id: &str,
) {
    agents
        .lock()
        .unwrap()
        .insert(agent_id.to_string(), followed.clone());
    let idle = BetweenTurns {
        provider_id: provider_id.to_string(),
        sink,
        followed: Arc::downgrade(followed),
        agents: agents.clone(),
        running: running.clone(),
        agent_id: agent_id.to_string(),
    };
    tokio::spawn(idle.run(followed.feed.clone(), followed.turns.subscribe()));
}
