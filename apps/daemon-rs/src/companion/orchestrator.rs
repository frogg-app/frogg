//! The conversational brain (`orchestrator.ts`): the rolling window and the tool loop. It
//! owns no audio, no wire format and no persistence beyond the notebook.

use std::sync::Arc;

use tokio::sync::mpsc;

use super::backend::{Abort, Backend, Event, ToolHost, ToolResult, TurnError, TurnInput};
use super::notebook::Store;

const HISTORY_LIMIT: usize = 12;
const HISTORY_CHARACTER_LIMIT: usize = 12_000;
const MESSAGE_CHARACTER_LIMIT: usize = 4000;
/// Bound on tool round-trips inside one turn, so a confused model cannot spin.
const MAX_TOOL_ROUNDS: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum TurnEvent {
    TextDelta(String),
    ToolStarted { name: String, deferred: bool },
    Completed { reply: String, tools: Vec<String> },
}

fn clip(text: &str) -> String {
    text.chars().take(MESSAGE_CHARACTER_LIMIT).collect()
}

pub struct Orchestrator {
    backend: Arc<dyn Backend>,
    tools: Arc<dyn ToolHost>,
    notebook: Arc<Store>,
    instructions: String,
    history: Vec<(String, String)>,
}

impl Orchestrator {
    pub fn new(
        backend: Arc<dyn Backend>,
        tools: Arc<dyn ToolHost>,
        notebook: Arc<Store>,
        instructions: String,
    ) -> Self {
        Self {
            backend,
            tools,
            notebook,
            instructions,
            history: Vec::new(),
        }
    }

    pub fn history(&self) -> &[(String, String)] {
        &self.history
    }

    fn deferred(&self, name: &str) -> Option<bool> {
        self.tools
            .specs()
            .into_iter()
            .find(|s| s.name == name)
            .map(|s| s.deferred)
    }

    /// One turn. `heard` reports what the user actually heard, for an abandoned turn:
    /// the exchange still reaches the history, truncated to what reached a speaker.
    pub async fn turn(
        &mut self,
        text: &str,
        heard: &(dyn Fn() -> String + Send + Sync),
        abort: Arc<Abort>,
        out: &mpsc::UnboundedSender<TurnEvent>,
    ) -> Result<(), TurnError> {
        let notebook = self.notebook.prompt_text().await.unwrap_or_default();
        let preamble = if notebook.is_empty() {
            "Your notebook is empty.".to_string()
        } else {
            format!("Your notebook right now:\n{notebook}")
        };
        let instructions = if self.instructions.is_empty() {
            String::new()
        } else {
            format!("\n{}", self.instructions)
        };
        let backend = self.backend.clone();
        let mut turn = backend.begin_turn(TurnInput {
            text: format!("{preamble}{instructions}\n\nThey said: {text}"),
            history: self.history.clone(),
            abort: abort.clone(),
        });
        let mut invoked: Vec<String> = Vec::new();
        let mut reply = String::new();
        let mut results: Vec<ToolResult> = Vec::new();
        let outcome: Result<bool, TurnError> = async {
            for _ in 0..MAX_TOOL_ROUNDS {
                if abort.aborted() {
                    return Ok(false);
                }
                let (tx, mut rx) = mpsc::unbounded_channel();
                let calls = {
                    let respond = turn.respond(std::mem::take(&mut results), &tx);
                    tokio::pin!(respond);
                    loop {
                        tokio::select! {
                            biased;
                            Some(event) = rx.recv() => self.forward(event, &mut reply, &mut invoked, out),
                            done = &mut respond => break done,
                        }
                    }
                };
                while let Ok(event) = rx.try_recv() {
                    self.forward(event, &mut reply, &mut invoked, out);
                }
                let calls = calls?;
                if calls.is_empty() {
                    break;
                }
                for call in calls {
                    if abort.aborted() {
                        return Ok(false);
                    }
                    if let Some(deferred) = self.deferred(&call.name) {
                        invoked.push(call.name.clone());
                        let _ = out.send(TurnEvent::ToolStarted {
                            name: call.name.clone(),
                            deferred,
                        });
                    }
                    let result = self.tools.invoke(&call.name, call.input.clone()).await;
                    results.push(ToolResult {
                        id: call.id,
                        is_error: result.is_err(),
                        content: result.unwrap_or_else(|e| e),
                    });
                }
            }
            Ok(true)
        }
        .await;
        drop(turn);
        match outcome {
            Ok(true) => {
                self.remember(text, &reply);
                let _ = out.send(TurnEvent::Completed {
                    reply,
                    tools: invoked,
                });
                Ok(())
            }
            Ok(false) => {
                self.remember(text, &heard());
                Ok(())
            }
            Err(error) => {
                self.remember(text, &heard());
                Err(error)
            }
        }
    }

    fn forward(
        &self,
        event: Event,
        reply: &mut String,
        invoked: &mut Vec<String>,
        out: &mpsc::UnboundedSender<TurnEvent>,
    ) {
        match event {
            Event::TextDelta(text) => {
                reply.push_str(&text);
                let _ = out.send(TurnEvent::TextDelta(text));
            }
            Event::ToolStarted(name) => {
                if let Some(deferred) = self.deferred(&name) {
                    invoked.push(name.clone());
                    let _ = out.send(TurnEvent::ToolStarted { name, deferred });
                }
            }
        }
    }

    /// The last assistant line becomes what the user actually heard.
    pub fn reconcile_last_reply(&mut self, text: &str) {
        if self.history.last().is_some_and(|(r, _)| r == "assistant") {
            self.history.pop();
        }
        if !text.is_empty() {
            self.history.push(("assistant".into(), clip(text)));
        }
    }

    fn remember(&mut self, user: &str, reply: &str) {
        self.history.push(("user".into(), clip(user)));
        if !reply.is_empty() {
            self.history.push(("assistant".into(), clip(reply)));
        }
        if self.history.len() > HISTORY_LIMIT {
            let excess = self.history.len() - HISTORY_LIMIT;
            self.history.drain(..excess);
        }
        let mut characters: usize = self.history.iter().map(|(_, t)| t.chars().count()).sum();
        while characters > HISTORY_CHARACTER_LIMIT {
            let (_, t) = self.history.remove(0);
            characters -= t.chars().count();
        }
        if self.history.first().is_some_and(|(r, _)| r == "assistant") {
            self.history.remove(0);
        }
    }
}

/// `invokeCompanionTool` for a name the catalog does not have.
pub fn unknown_tool(name: &str) -> String {
    format!("Unknown tool {name}")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::companion::backend::{BoxFut, ToolCall, ToolOutcome, ToolSpec, Turn};
    use serde_json::json;
    use serde_json::Value;
    use std::sync::Mutex;

    /// One scripted response: deltas, then either tool calls or the end, or an error.
    #[derive(Clone, Default)]
    pub struct Round {
        pub deltas: Vec<&'static str>,
        pub calls: Vec<ToolCall>,
        pub error: Option<TurnError>,
        /// Abort the turn after the deltas, as a barge-in would.
        pub abort_after: bool,
    }

    /// Records each request (text, history, results) and plays the rounds in order.
    #[derive(Default)]
    pub struct FakeBackend {
        pub rounds: Mutex<Vec<Round>>,
        pub requests: Mutex<Vec<(String, Vec<(String, String)>, Vec<ToolResult>)>>,
    }

    struct FakeTurn<'a> {
        backend: &'a FakeBackend,
        text: String,
        history: Vec<(String, String)>,
        abort: Arc<Abort>,
    }

    impl Turn for FakeTurn<'_> {
        fn respond<'a>(
            &'a mut self,
            results: Vec<ToolResult>,
            events: &'a mpsc::UnboundedSender<Event>,
        ) -> BoxFut<'a, Result<Vec<ToolCall>, TurnError>> {
            Box::pin(async move {
                self.backend.requests.lock().unwrap().push((
                    self.text.clone(),
                    self.history.clone(),
                    results,
                ));
                let round = {
                    let mut rounds = self.backend.rounds.lock().unwrap();
                    if rounds.is_empty() {
                        Round::default()
                    } else {
                        rounds.remove(0)
                    }
                };
                for d in round.deltas {
                    let _ = events.send(Event::TextDelta(d.to_string()));
                }
                if round.abort_after {
                    self.abort.abort();
                }
                match round.error {
                    Some(e) => Err(e),
                    None => Ok(round.calls),
                }
            })
        }
    }

    impl Backend for FakeBackend {
        fn kind(&self) -> &'static str {
            "api"
        }
        fn warm(&self) -> BoxFut<'_, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn begin_turn(&self, input: TurnInput) -> Box<dyn Turn + '_> {
            Box::new(FakeTurn {
                backend: self,
                text: input.text,
                history: input.history,
                abort: input.abort,
            })
        }
        fn close(&self) -> BoxFut<'_, ()> {
            Box::pin(async {})
        }
    }

    /// `get_agent_status` (records calls) and the deferred `think`.
    #[derive(Default)]
    pub struct EchoTools {
        pub calls: Mutex<Vec<Value>>,
    }

    impl ToolHost for EchoTools {
        fn specs(&self) -> Vec<ToolSpec> {
            ["get_agent_status", "think"]
                .iter()
                .map(|n| ToolSpec {
                    name: n.to_string(),
                    description: "test".into(),
                    deferred: *n == "think",
                    input_schema: json!({ "type": "object" }),
                })
                .collect()
        }
        fn invoke<'a>(&'a self, name: &'a str, input: Value) -> BoxFut<'a, ToolOutcome> {
            Box::pin(async move {
                if name == "think" {
                    return Ok(r#"{"status":"started","jobId":"job-1"}"#.to_string());
                }
                if name != "get_agent_status" {
                    return Err(unknown_tool(name));
                }
                if input
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
                {
                    return Err("agentId: Too small: expected string to have >=1 characters".into());
                }
                self.calls.lock().unwrap().push(input);
                Ok(r#"{"status":"running"}"#.into())
            })
        }
    }

    pub fn store() -> Arc<Store> {
        let dir = std::env::temp_dir().join(format!("companion-orch-{}", uuid::Uuid::new_v4()));
        Arc::new(Store::new(&dir))
    }

    fn setup(rounds: Vec<Round>) -> (Arc<FakeBackend>, Arc<EchoTools>, Orchestrator) {
        let backend = Arc::new(FakeBackend::default());
        *backend.rounds.lock().unwrap() = rounds;
        let tools = Arc::new(EchoTools::default());
        let o = Orchestrator::new(backend.clone(), tools.clone(), store(), String::new());
        (backend, tools, o)
    }

    async fn run(
        o: &mut Orchestrator,
        text: &str,
        heard: &'static str,
    ) -> (Vec<TurnEvent>, Result<(), TurnError>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let result = o
            .turn(text, &move || heard.to_string(), Abort::new(), &tx)
            .await;
        drop(tx);
        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            events.push(e);
        }
        (events, result)
    }

    fn call(name: &str, input: Value) -> ToolCall {
        ToolCall {
            id: "toolu_1".into(),
            name: name.into(),
            input,
        }
    }

    #[tokio::test]
    async fn streams_deltas_then_completes() {
        let (_, _, mut o) = setup(vec![Round {
            deltas: vec!["Three agents ", "are running."],
            ..Round::default()
        }]);
        let (events, result) = run(&mut o, "how many?", "").await;
        result.unwrap();
        assert_eq!(
            events,
            vec![
                TurnEvent::TextDelta("Three agents ".into()),
                TurnEvent::TextDelta("are running.".into()),
                TurnEvent::Completed {
                    reply: "Three agents are running.".into(),
                    tools: vec![]
                },
            ]
        );
    }

    #[tokio::test]
    async fn runs_a_tool_round_and_feeds_the_result_back() {
        let (backend, tools, mut o) = setup(vec![
            Round {
                deltas: vec!["Checking. "],
                calls: vec![call("get_agent_status", json!({ "agentId": "agent-7" }))],
                ..Round::default()
            },
            Round {
                deltas: vec!["It is running."],
                ..Round::default()
            },
        ]);
        let (events, _) = run(&mut o, "status?", "").await;
        assert_eq!(
            *tools.calls.lock().unwrap(),
            vec![json!({ "agentId": "agent-7" })]
        );
        assert_eq!(
            events[1],
            TurnEvent::ToolStarted {
                name: "get_agent_status".into(),
                deferred: false
            }
        );
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].2,
            vec![ToolResult {
                id: "toolu_1".into(),
                content: r#"{"status":"running"}"#.into(),
                is_error: false
            }]
        );
        assert!(matches!(&events[3], TurnEvent::Completed { reply, tools }
            if reply == "Checking. It is running." && tools == &vec!["get_agent_status".to_string()]));
    }

    #[tokio::test]
    async fn a_failing_tool_goes_back_to_the_model_as_an_error() {
        let (backend, _, mut o) = setup(vec![
            Round {
                calls: vec![call("get_agent_status", json!({ "agentId": "" }))],
                ..Round::default()
            },
            Round::default(),
        ]);
        run(&mut o, "x", "").await.1.unwrap();
        let requests = backend.requests.lock().unwrap();
        assert_eq!(
            requests[1].2[0],
            ToolResult {
                id: "toolu_1".into(),
                content: "agentId: Too small: expected string to have >=1 characters".into(),
                is_error: true
            }
        );
    }

    #[tokio::test]
    async fn notebook_rides_the_user_turn_and_history_keeps_the_raw_text() {
        let (backend, _, mut o) = setup(vec![
            Round {
                deltas: vec!["Hi."],
                ..Round::default()
            },
            Round::default(),
        ]);
        run(&mut o, "hello", "").await.1.unwrap();
        run(&mut o, "again", "").await.1.unwrap();
        let requests = backend.requests.lock().unwrap();
        assert_eq!(requests[0].0, "Your notebook is empty.\n\nThey said: hello");
        assert_eq!(
            requests[1].1,
            vec![
                ("user".into(), "hello".into()),
                ("assistant".into(), "Hi.".into())
            ]
        );
    }

    #[tokio::test]
    async fn an_abandoned_turn_remembers_what_was_heard() {
        let (backend, _, mut o) = setup(vec![
            Round {
                deltas: vec!["The first sentence. The second one"],
                calls: vec![call("get_agent_status", json!({ "agentId": "a" }))],
                abort_after: true,
                ..Round::default()
            },
            Round::default(),
        ]);
        let (events, result) = run(&mut o, "tell me", "The first sentence.").await;
        result.unwrap();
        assert!(!events
            .iter()
            .any(|e| matches!(e, TurnEvent::Completed { .. })));
        run(&mut o, "next", "").await.1.unwrap();
        assert_eq!(
            backend.requests.lock().unwrap()[1].1,
            vec![
                ("user".into(), "tell me".into()),
                ("assistant".into(), "The first sentence.".into())
            ]
        );
    }

    #[tokio::test]
    async fn turn_errors_surface_with_their_reason() {
        let (_, _, mut o) = setup(vec![Round {
            error: Some(TurnError::new("rate_limit", "slow down", Some(429))),
            ..Round::default()
        }]);
        let (_, result) = run(&mut o, "x", "").await;
        let error = result.unwrap_err();
        assert_eq!((error.reason, error.status), ("rate_limit", Some(429)));
        assert_eq!(o.history(), &[("user".to_string(), "x".to_string())]);
    }

    #[tokio::test]
    async fn deferred_tools_announce_themselves_and_rounds_are_bounded() {
        let looping = Round {
            calls: vec![call("think", json!({ "question": "q", "label": "l" }))],
            ..Round::default()
        };
        let (backend, _, mut o) = setup(vec![looping.clone(); 6]);
        let (events, _) = run(&mut o, "think hard", "").await;
        assert_eq!(backend.requests.lock().unwrap().len(), MAX_TOOL_ROUNDS);
        assert!(events.contains(&TurnEvent::ToolStarted {
            name: "think".into(),
            deferred: true
        }));
    }

    #[test]
    fn history_window_is_bounded() {
        let (_, _, mut o) = setup(vec![]);
        for i in 0..10 {
            o.remember(&format!("u{i}"), &format!("a{i}"));
        }
        assert_eq!(o.history.len(), HISTORY_LIMIT);
        assert_eq!(o.history[0].0, "user");
        o.remember(&"x".repeat(5000), &"y".repeat(5000));
        let total: usize = o.history.iter().map(|(_, t)| t.chars().count()).sum();
        assert!(total <= HISTORY_CHARACTER_LIMIT);
        assert_eq!(o.history[0].0, "user");
        o.reconcile_last_reply("heard");
        assert_eq!(o.history.last().unwrap().1, "heard");
    }
}
