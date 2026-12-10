//! The real binary, as agents and the service run it: env-only configuration, the
//! `scripts/discord/triage` wrapper, the detached typing child and `serve` on a mock gateway.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use common::*;
use serde_json::{json, Value};

const BIN: &str = env!("CARGO_BIN_EXE_frogg-discord");

struct Cli {
    e: Env,
    home: PathBuf,
}

impl Cli {
    async fn new() -> Self {
        let e = env().await;
        let home = e.dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let cfg = json!({
            "allowedUserIds": [PAZ],
            "repo": "/repo/triage",
            "daemon": { "url": e.settings.daemon_url },
            "agent": { "providerAccountId": "acct-paz" },
        });
        std::fs::create_dir_all(e.state_dir()).unwrap();
        std::fs::write(e.state_dir().join("plugin.json"), cfg.to_string()).unwrap();
        Cli { e, home }
    }

    fn cmd(&self, program: &Path, agent: Option<&str>) -> Command {
        let mut c = Command::new(program);
        c.env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.home)
            .env("FROGG_HOME", self.home.join(".frogg"))
            .env("FROGG_DISCORD_STATE_DIR", self.e.state_dir())
            .env("FROGG_DISCORD_SETTINGS", self.home.join("none.json"))
            .env("FROGG_DISCORD_API", &self.e.settings.api_base)
            .env("DISCORD_BOT_TOKEN", "test-token")
            .env("DISCORD_CHANNEL_ID", CHANNEL)
            .env("FROGG_SERVER_ID", "srv-test")
            .env("FROGG_DISCORD_BIN", BIN)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Windows needs these for sockets and temp files.
        for k in ["SYSTEMROOT", "WINDIR", "TEMP", "TMP"] {
            if let Ok(v) = std::env::var(k) {
                c.env(k, v);
            }
        }
        if let Some(a) = agent {
            c.env("FROGG_AGENT_ID", a);
        }
        c
    }

    /// Runs off the test's runtime threads, so the in-process mocks keep serving.
    async fn run(
        &self,
        program: &Path,
        agent: Option<&str>,
        args: &[&str],
        stdin: &str,
    ) -> (i32, String, String) {
        let mut c = self.cmd(program, agent);
        c.args(args);
        let stdin = stdin.to_owned();
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let mut child = c.spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(stdin.as_bytes())
                .unwrap();
            let o = child.wait_with_output().unwrap();
            (
                o.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&o.stdout).into_owned(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            )
        })
        .await
        .unwrap()
    }
}

#[cfg(unix)]
fn wrapper() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/discord/triage")
}

#[tokio::test(flavor = "multi_thread")]
async fn dispatch_then_the_triage_wrapper_answers() {
    let c = Cli::new().await;
    let post = c.e.d().say(CHANNEL, PAZ, "Hello from Discord");
    c.e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));

    let (code, out, err) = c.run(Path::new(BIN), None, &["dispatch"], "").await;
    assert_eq!(code, 0, "{err}");
    // A second pass finds nothing, as discord.mjs reports it.
    assert_eq!(out.trim(), "spawned agent-1 (post:501)\nnothing new");
    assert_eq!(
        c.e.dm().of_type("create_agent_request")[0]["config"]["providerAccountId"],
        "acct-paz"
    );

    #[cfg(unix)]
    {
        let (code, out, err) = c
            .run(
                &wrapper(),
                Some("agent-1"),
                &["done", "--field", "Branch=feat/x", "-"],
                "Hi!\nAll good.",
            )
            .await;
        assert_eq!(code, 0, "{err}");
        assert_eq!(out.trim(), post);
        let m = c.e.d().channels[&post].messages.last().unwrap().clone();
        let head = m["components"][0]["components"][0]["content"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(head.starts_with("### ✅ Hi!"));
        assert_eq!(c.e.state()["ledger"][&post]["status"], "done");
    }

    let (code, out, _) = c.run(Path::new(BIN), None, &["status"], "").await;
    assert_eq!(code, 0);
    let s: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(s["ledger"][&post]["agentId"], "agent-1");

    let (code, out, _) = c.run(Path::new(BIN), Some("agent-1"), &["link"], "").await;
    assert_eq!(
        (code, out.trim()),
        (0, "https://frogg.app/open/h/srv-test/agent/agent-1")
    );

    let (code, _, err) = c.run(Path::new(BIN), None, &["bogus"], "").await;
    assert_eq!(code, 2);
    assert!(err.contains("triage <phase|say|done|ask|skip|hold|read>"));
    let (code, _, err) = c
        .run(
            Path::new(BIN),
            Some("agent-1"),
            &["triage", "phase", "nope"],
            "",
        )
        .await;
    assert_eq!(code, 1);
    assert!(err.starts_with("react must be one of"));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn writing_keeps_a_typing_child_until_the_next_react() {
    let c = Cli::new().await;
    let post = c.e.d().say(CHANNEL, PAZ, "type please");
    let (code, _, err) = c
        .run(Path::new(BIN), None, &["react", &post, "writing"], "")
        .await;
    assert_eq!(code, 0, "{err}");
    let f = c.e.state_dir().join("typing-cli.json");
    let t: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    let pid = t["pid"].as_u64().unwrap() as i32;
    assert!(pid > 0);
    for _ in 0..40 {
        if !c
            .e
            .d()
            .calls_to("POST", &format!("/channels/{CHANNEL}/typing"))
            .is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!c
        .e
        .d()
        .calls_to("POST", &format!("/channels/{CHANNEL}/typing"))
        .is_empty());
    let (code, _, _) = c
        .run(Path::new(BIN), None, &["react", &post, "done"], "")
        .await;
    assert_eq!(code, 0);
    assert!(!f.exists());
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Reaped or gone: signal 0 fails once the child has exited.
    let alive = Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .map(|s| s.contains(") Z "))
        .unwrap_or(true);
    assert!(!alive || zombie, "typing child still running");
    assert_eq!(c.e.d().my_reacts(CHANNEL, &post), vec!["✅"]);
}

/// The service's `/api/state` once it has recorded `runs` runs.
async fn after_runs(http: &reqwest::Client, url: &str, runs: u64) -> Value {
    let mut state = Value::Null;
    for _ in 0..150 {
        if let Ok(r) = http.get(format!("{url}/api/state")).send().await {
            state = r.json().await.unwrap();
            if state["status"]["runs"].as_u64().unwrap_or(0) >= runs {
                return state;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("never reached {runs} runs: {state}");
}

/// GETs of the channel's message list: only the catch-up reads it.
fn channel_reads(e: &Env) -> usize {
    let list = format!("/channels/{CHANNEL}/messages");
    e.d()
        .calls_to("GET", &list)
        .iter()
        .filter(|(p, _)| *p == list)
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_dispatches_gateway_events_and_serves_the_ui() {
    let c = Cli::new().await;
    let mut gw = gateway().await;
    let first =
        c.e.d()
            .say(CHANNEL, PAZ, "posted while the service was down");
    c.e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut cmd = c.cmd(Path::new(BIN), None);
    cmd.env("FROGG_DISCORD_GATEWAY", &gw.url);
    cmd.args(["serve", "--listen", &format!("127.0.0.1:{port}")]);
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let http = reqwest::Client::new();
    let url = format!("http://127.0.0.1:{port}");

    // Connect: identify with the three intents; READY runs the one catch-up.
    let mut conn = gw.accept().await;
    conn.hello(30_000);
    let id = conn.next().await;
    assert_eq!(id["op"], 2);
    assert_eq!(id["d"]["token"], "test-token");
    assert_eq!(id["d"]["intents"], 33281);
    conn.ready(1, "sess-1", &gw.url);
    let state = after_runs(&http, &url, 1).await;
    assert_eq!(
        state["status"]["lastReport"],
        json!(["spawned agent-1 (post:501)", "nothing new"]),
        "{state}"
    );
    assert_eq!(state["status"]["gateway"], "connected as FroggBot");
    assert_eq!(state["effective"]["channelId"], CHANNEL);
    assert!(state["effective"].get("pollSeconds").is_none());
    let cfg: Value = serde_json::from_str(
        &std::fs::read_to_string(c.e.state_dir().join("plugin.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg["daemon"]["serverId"], "srv-test");
    assert!(cfg["uiKey"].as_str().is_some_and(|k| k.len() >= 16));
    let reads = channel_reads(&c.e);
    assert!(reads >= 1);

    // A new post is delivered as it arrives, with no REST read: it joins the busy agent-1.
    let second = c.e.d().say(CHANNEL, PAZ, "And another thing");
    let m = c.e.d().get(CHANNEL, &second);
    conn.dispatch(2, "MESSAGE_CREATE", m);
    let state = after_runs(&http, &url, 2).await;
    assert_eq!(
        state["status"]["lastReport"],
        json!([format!("steered agent-1 (thread:{first})")])
    );
    assert_eq!(c.e.state()["ledger"][&second]["agentId"], "agent-1");

    // The agent replies and asks; paz clicks an answer.
    for a in [
        &["triage", "say", "--item", &first, "Looking"][..],
        &["triage", "ask", "--item", &first, "Ship|Hold", "Which?"],
    ] {
        let (code, _, err) = c.run(Path::new(BIN), Some("agent-1"), a, "").await;
        assert_eq!(code, 0, "{err}");
    }
    let s = c.e.state();
    let ask_id = s["asks"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let card = c.e.d().get(&first, &ask_id);
    conn.dispatch(
        3,
        "INTERACTION_CREATE",
        json!({
            "id": "int-1", "token": "int-token", "type": 3, "channel_id": first,
            "data": { "custom_id": "ask:0", "component_type": 2 },
            "member": { "user": { "id": PAZ, "username": "paz" } },
            "message": card,
        }),
    );
    let state = after_runs(&http, &url, 3).await;
    assert_eq!(
        c.e.d()
            .calls_to("POST", "/interactions/int-1/int-token/callback")[0]
            .1,
        json!({ "type": 6 })
    );
    assert_eq!(
        state["status"]["lastReport"],
        json!([format!("steered agent-1 (thread:{first})")])
    );
    assert_eq!(c.e.state()["asks"][&ask_id]["answered"], true);

    // Another channel's click and message (the live listener's #frogg-app, say) are left alone:
    // no ack, no run. A thread of the channel the ledger doesn't know yet still counts.
    conn.dispatch(
        5,
        "INTERACTION_CREATE",
        json!({
            "id": "int-other", "token": "int-other-token", "type": 3, "channel_id": "777",
            "channel": { "id": "777", "parent_id": "42" },
            "data": { "custom_id": "ask:0", "component_type": 2 },
            "member": { "user": { "id": PAZ, "username": "paz" } },
            "message": c.e.d().get(&first, &ask_id),
        }),
    );
    let mut other = msg("880", "777", PAZ, "not for triage");
    other["guild_id"] = json!("42");
    conn.dispatch(6, "MESSAGE_CREATE", other);
    conn.dispatch(
        7,
        "THREAD_CREATE",
        json!({ "id": "881", "parent_id": "777", "type": 11 }),
    );
    conn.dispatch(
        8,
        "MESSAGE_CREATE",
        msg("882", "881", PAZ, "in a foreign thread"),
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(c
        .e
        .d()
        .calls_to("POST", "/interactions/int-other/")
        .is_empty());
    assert_eq!(
        after_runs(&http, &url, 3).await["status"]["runs"],
        3,
        "nothing ran"
    );

    // Someone archives the thread in Discord.
    c.e.d().channel(&first).archived = true;
    conn.dispatch(
        9,
        "THREAD_UPDATE",
        json!({ "id": first, "parent_id": CHANNEL, "type": 11, "thread_metadata": { "archived": true } }),
    );
    let state = after_runs(&http, &url, 4).await;
    assert_eq!(
        state["status"]["lastReport"],
        json!([format!("closed {first}")])
    );
    assert_eq!(c.e.state()["ledger"][&first]["closed"], true);
    assert_eq!(channel_reads(&c.e), reads, "events needed no channel read");

    // Discord asks for a reconnect: the session resumes and catches up once.
    conn.send(json!({ "op": 7, "d": null }));
    let mut conn2 = gw.accept().await;
    conn2.hello(30_000);
    let resume = conn2.next().await;
    assert_eq!(resume["op"], 6);
    assert_eq!(resume["d"]["session_id"], "sess-1");
    assert_eq!(resume["d"]["seq"], 9);
    conn2.dispatch(10, "RESUMED", json!({}));
    let state = after_runs(&http, &url, 5).await;
    assert_eq!(state["status"]["lastReport"], json!(["nothing new"]));
    assert_eq!(channel_reads(&c.e), reads + 1);

    // "Catch up now" runs another catch-up.
    http.post(format!("{url}/api/dispatch"))
        .send()
        .await
        .unwrap();
    after_runs(&http, &url, 6).await;
    assert_eq!(channel_reads(&c.e), reads + 2);
    assert_eq!(c.e.dm().of_type("create_agent_request").len(), 1);
    let _ = child.kill();
    let _ = child.wait();
}

/// Supervision contract for the frogg.discord plugin (#188): stdin EOF ends `serve`, and a UI
/// address that can't be bound is a config failure (exit 2, don't restart).
#[test]
fn serve_supervision_exits() {
    let dir = tempfile::tempdir().unwrap();
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = busy.local_addr().unwrap().to_string();
    let out = Command::new(BIN)
        .args(["serve", "--offline", "--listen", &taken])
        .env("FROGG_DISCORD_STATE_DIR", dir.path())
        .env("HOME", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("web UI"));

    let mut child = Command::new(BIN)
        .args([
            "serve",
            "--offline",
            "--listen",
            "127.0.0.1:0",
            "--exit-on-stdin-eof",
        ])
        .env("FROGG_DISCORD_STATE_DIR", dir.path())
        .env("HOME", dir.path())
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "serve exited while stdin was open"
    );
    drop(child.stdin.take());
    let start = std::time::Instant::now();
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            assert_eq!(s.code(), Some(0));
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "serve outlived stdin"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_checks_back_on_held_threads_with_no_events() {
    let c = Cli::new().await;
    let gw = gateway().await;
    c.e.dm().agent("agent-1", "idle");
    c.e.write_state(&json!({
        "cursor": null,
        "ledger": {
            "900": { "status": "in-progress", "at": "2020-01-01T00:00:00.000Z", "agentId": "agent-1" },
            "901": { "status": "in-progress", "at": "2099-01-01T00:00:00.000Z", "agentId": "agent-1" }
        },
        "agent": null,
    }));
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut cmd = c.cmd(Path::new(BIN), None);
    // The gateway never says hello: the check-back fires on its own deadline.
    cmd.env("FROGG_DISCORD_GATEWAY", &gw.url);
    cmd.args(["serve", "--listen", &format!("127.0.0.1:{port}")]);
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = cmd.spawn().unwrap();
    let state = after_runs(
        &reqwest::Client::new(),
        &format!("http://127.0.0.1:{port}"),
        1,
    )
    .await;
    assert_eq!(
        state["status"]["lastReport"],
        json!(["checked back agent-1 (900)"])
    );
    let steers = c.e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert!(steers[0]["text"]
        .as_str()
        .unwrap()
        .contains("triage say --item 900"));
    assert_eq!(c.e.state()["ledger"]["900"]["checkBacks"], 1);
    assert_eq!(channel_reads(&c.e), 0, "no catch-up without a session");
    let _ = child.kill();
    let _ = child.wait();
}
