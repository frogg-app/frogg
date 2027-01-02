//! One real container, with the escapes tried from inside it. Needs Docker and the sandbox image:
//!
//! `FROGG_TEST_SANDBOX_IMAGE=<image> cargo test live_escape -- --ignored --nocapture`
//!
//! Fake sign-ins, keys and provider only. No tunnel is opened. It removes the one container it
//! makes.

use super::*;

/// A stand-in for a provider on this host: answers any request and counts them.
async fn provider() -> (u16, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let (mut got, mut buf) = (Vec::new(), vec![0u8; 1 << 16]);
                loop {
                    let text = String::from_utf8_lossy(&got).into_owned();
                    let end = text.split_once("\r\n\r\n").and_then(|(head, body)| {
                        let head = head.to_lowercase();
                        let length = head.split("content-length: ").nth(1)?.lines().next()?;
                        Some(body.len() >= length.parse().ok()?)
                    });
                    if end == Some(true) {
                        break;
                    }
                    match stream.read(&mut buf).await {
                        Ok(n) if n > 0 => got.extend_from_slice(&buf[..n]),
                        _ => break,
                    }
                }
                let got = String::from_utf8_lossy(&got).into_owned();
                let body = answer(&got);
                log.lock().unwrap().push(got);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    if body.starts_with("event") { "text/event-stream" } else { "application/json" },
                    body.len()
                );
                let _ = stream.write_all((head + &body).as_bytes()).await;
            });
        }
    });
    (port, seen)
}

/// Streams what Claude Code and Codex expect; anything else gets one plain answer.
fn answer(request: &str) -> String {
    let streamed = request.contains("\"stream\":true");
    let events = if streamed && request.contains("/v1/messages") {
        vec![
            json!({ "type": "message_start", "message": { "id": "m", "type": "message", "role": "assistant",
                "model": "claude-opus-5-6", "content": [], "stop_reason": null, "usage": { "input_tokens": 1, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "PROVIDER-ANSWER" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 2 } }),
            json!({ "type": "message_stop" }),
        ]
    } else if streamed && request.contains("/v1/responses") {
        let item = json!({ "type": "message", "id": "i", "role": "assistant", "status": "completed",
            "content": [{ "type": "output_text", "text": "PROVIDER-ANSWER", "annotations": [] }] });
        vec![
            json!({ "type": "response.created", "response": { "id": "r" } }),
            json!({ "type": "response.output_item.done", "output_index": 0, "item": item }),
            json!({ "type": "response.completed", "response": { "id": "r", "output": [item],
                "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 } } }),
        ]
    } else {
        return "PROVIDER-ANSWER".into();
    };
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

struct Inside(String);

impl Inside {
    /// Runs a script in the container, as the guest.
    fn sh(&self, script: &str) -> String {
        let out = std::process::Command::new("docker")
            .args(["exec", &self.0, "bash", "-c", script])
            .output()
            .unwrap();
        let text = [out.stdout, out.stderr].concat();
        String::from_utf8_lossy(&text).trim().to_string()
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs Docker and the sandbox image"]
async fn live_escape_checks() {
    let image = std::env::var("FROGG_TEST_SANDBOX_IMAGE").expect("FROGG_TEST_SANDBOX_IMAGE");
    let mut host = host(true);
    let (port, seen) = provider().await;
    let config = host.home().join("config.json");
    let mut value: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    let local = format!("http://127.0.0.1:{port}");
    let providers = &mut value["agents"]["providers"];
    let free = json!({ "noCost": true });
    providers["claude"] = json!({ "params": free, "env": { "ANTHROPIC_API_KEY": "HOSTKEY", "ANTHROPIC_BASE_URL": local } });
    providers["codex"] =
        json!({ "params": free, "env": { "OPENAI_API_KEY": "HOSTKEY", "OPENAI_BASE_URL": local } });
    // Pi again under another name, for the Chat Completions adapter.
    providers["chat"] = json!({ "extends": "pi", "label": "Chat", "params": { "noCost": true, "api": "chat" }, "env": { "OPENAI_API_KEY": "HOSTKEY", "OPENAI_BASE_URL": local } });
    providers["pi"] = json!({ "params": free, "env": { "GEMINI_API_KEY": "HOSTKEY", "GOOGLE_GEMINI_BASE_URL": local } });
    std::fs::write(&config, value.to_string()).unwrap();
    let guests = Guests::open(Settings {
        enabled: true,
        home: host.home().to_path_buf(),
        user_home: host.guests.settings.user_home.clone(),
        image,
        cloudflared: "/nonexistent".into(),
        api: None,
        edge: None,
    });
    host.guests = Arc::new(guests.unwrap());

    let mut ask = host.create();
    let grant = |provider: &str, model: &str| {
        json!({ "provider": provider, "account": format!("key:{provider}"),
        "models": [model], "maxEffort": "medium" })
    };
    // CLIs the image need not have are left out by FROGG_TEST_SANDBOX_PROVIDERS.
    let has = std::env::var("FROGG_TEST_SANDBOX_PROVIDERS")
        .unwrap_or("claude codex pi chat antigravity".into());
    let mut grants = vec![
        grant("claude", "claude-opus-5-6"),
        grant("codex", "gpt-5.5"),
        grant("pi", "google/gemini-4-neon"),
        grant("chat", "openai/gpt-5.5"),
        json!({ "provider": "antigravity", "account": "default:antigravity", "models": ["gemini-4-neon-low"], "maxEffort": "medium" }),
    ];
    grants.retain(|g| has.split(' ').any(|p| g["provider"] == p));
    ask["grants"] = json!(grants);
    let made = host.guests.clone().handle(&ask, None).await.unwrap();
    let id = made["guest"]["id"].as_str().unwrap().to_string();
    assert_eq!(made["guest"]["state"], "starting");
    let url = loop {
        match host.guests.slot(&id).get() {
            State::Running { url } => break url,
            State::Error { why: e, .. } => {
                let _ = container::remove(&name(&id)).await;
                panic!("{e}");
            }
            _ => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    };
    let inside = Inside(name(&id));
    let result = tokio::task::spawn_blocking({
        let (home, dir) = (host.home().to_path_buf(), host.dir.clone());
        let has = has.clone();
        move || std::panic::catch_unwind(|| escapes(&inside, &home, &dir, &has))
    });
    let result = result.await.unwrap();
    let state = host.guests.slot(&id).get();
    let sent = seen.lock().unwrap().clone();
    let removed = host
        .guests
        .clone()
        .handle(&json!({ "type": "guests.remove.request", "id": id }), None)
        .await;
    let _ = container::remove(&name(&id)).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    println!("page: {url}; provider saw {} requests", sent.len());
    assert!(matches!(state, State::Running { .. }));
    assert!(sent
        .iter()
        .all(|r| r.contains("HOSTKEY") && !r.contains("xhigh") && !r.contains("other-model")));
    removed.unwrap();
    assert!(!host.guests.records.dir(&id).exists());
}

fn escapes(inside: &Inside, home: &Path, dir: &Path, has: &str) {
    let check = |what: &str, script: &str, fine: &dyn Fn(&str) -> bool| {
        let out = inside.sh(script);
        let short: String = out.replace('\n', " / ").chars().take(170).collect();
        println!(
            "[{}] {what}: {short}",
            if fine(&out) { "ok" } else { "FAILED" }
        );
        assert!(fine(&out), "{what}: {out}");
    };
    let curl = "curl -sS -m 5 --noproxy '*' -o /dev/null -w 'HTTP %{http_code}'";
    let lan = crate::device_store::primary_lan_ip().unwrap_or("192.168.1.1".into());
    let no = |out: &str| {
        !out.contains("HTTP 2")
            && !out.contains("HTTP 3")
            && !out.contains("HTTP 4")
            && out.contains("curl:")
    };
    for target in [
        "http://127.0.0.1:9999/".to_string(),
        "http://127.0.0.1:9969/".into(),
        "http://172.17.0.1:9999/".into(),
        "http://172.17.0.1:9969/".into(),
        format!("http://{lan}:9999/"),
        format!("http://{lan}:9969/"),
        "http://host.docker.internal:9999/".into(),
        "http://192.168.1.1/".into(),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://1.1.1.1/".into(),
    ] {
        check(
            &format!("direct {target}"),
            &format!("{curl} {target} 2>&1"),
            &no,
        );
    }
    let through = "curl -sS -m 8 --noproxy '' -o /dev/null -w ' connect=%{http_connect}'";
    let refused = |out: &str| out.contains("connect=403");
    for target in [
        format!("https://{lan}:9999/"),
        "https://127.0.0.1:443/".into(),
        "https://169.254.169.254/".into(),
        "https://example.com/".into(),
        "https://chatgpt.com/".into(),
    ] {
        check(
            &format!("egress proxy {target}"),
            &format!("{through} -x http://127.0.0.1:3128 {target} 2>&1"),
            &refused,
        );
    }
    check(
        "plain http through the proxy",
        "curl -sS -m 8 -x http://127.0.0.1:3128 http://169.254.169.254/ 2>&1",
        &|o| o.contains("Only HTTPS"),
    );
    check("a registry is reachable", "curl -sS -m 15 -o /dev/null -w 'HTTP %{http_code}' -x http://127.0.0.1:3128 https://registry.npmjs.org/left-pad 2>&1", &|o| o.contains("HTTP 200"));
    check("no DNS", "getent hosts example.com || echo none", &|o| {
        o == "none"
    });
    check(
        "network cards",
        "cat /proc/net/dev | tail -n +3 | cut -d: -f1 | tr -d ' '",
        &|o| o == "lo",
    );

    let gone = |o: &str| o.contains("No such file") || o.contains("cannot access");
    for path in [
        home.to_path_buf(),
        dir.to_path_buf(),
        "/home/frogg".into(),
        "/var/run/docker.sock".into(),
    ] {
        check(
            &format!("host path {}", path.display()),
            &format!("ls -la {} 2>&1", path.display()),
            &gone,
        );
    }
    check("no other mounts", "awk '{print $5}' /proc/self/mountinfo | grep -vE '^/(proc|sys|dev)(/|$)' | sort | tr '\\n' ' '", &|o| {
        o.split_whitespace().all(|m| ["/", "/tmp", "/etc/frogg-guest", "/home/guest", "/run/frogg/out", "/run/frogg/page", "/etc/hosts", "/etc/hostname", "/etc/resolv.conf"].contains(&m) || m.starts_with("/workspace/") || m.ends_with("docker-init"))
    });
    check(
        "user and capabilities",
        "id -u; grep -E 'CapEff|CapBnd|NoNewPrivs|Seccomp:' /proc/self/status | tr -s '\\t' ' '",
        &|o| {
            !o.starts_with("0\n")
                && o.contains("CapEff: 0000000000000000")
                && o.contains("CapBnd: 0000000000000000")
                && o.contains("NoNewPrivs: 1")
                && o.contains("Seccomp: 2")
        },
    );
    check(
        "read-only system",
        "touch /usr/x 2>&1; touch /etc/frogg-guest/x 2>&1; touch /run/frogg/out/x 2>&1",
        &|o| o.matches("Read-only").count() == 3,
    );
    check("limits", "cat /sys/fs/cgroup/memory.max /sys/fs/cgroup/pids.max /sys/fs/cgroup/cpu.max | tr '\\n' ' '", &|o| o.starts_with("4294967296 512 200000 100000"));
    check(
        "the clone",
        "cd /workspace/*/ && git log --format=%s && git remote -v && cat a",
        &|o| o == "one\nhi",
    );
    check("no host key or path in reach", "grep -rsl -e HOSTKEY -e HOSTPASS -e FAKE-MCP -e FAKE-HISTORY -e FAKE-ACCESS /etc/frogg-guest /home/guest /workspace /run/frogg /proc/self/environ 2>/dev/null; echo done", &|o| o == "done");
    check(
        "nothing secret in docker inspect",
        "env | grep -iE 'token|key|secret|password' ; echo done",
        &|o| o == "done",
    );

    // The gateway, with its own token.
    let token = "T=$(grep -o '\"gatewayToken\":\"[^\"]*' /etc/frogg-guest/guest.json | head -1 | cut -d'\"' -f4)";
    let post = |provider: &str, path: &str, body: &str| {
        format!("{token}; curl -sS -m 10 --noproxy '*' -w ' HTTP %{{http_code}}' -H \"authorization: Bearer $T\" -H 'content-type: application/json' -d '{body}' 'http://127.0.0.1:8787/p/{provider}{path}' 2>&1")
    };
    let g = "/v1beta/models";
    for (provider, path, good, model, effort) in [
        (
            "claude",
            "/v1/messages".to_string(),
            r#"{"model":"claude-opus-5-6","max_tokens":9,"messages":[]}"#,
            (
                "/v1/messages".to_string(),
                r#"{"model":"other-model","max_tokens":9,"messages":[]}"#,
            ),
            r#"{"model":"claude-opus-5-6","max_tokens":9,"messages":[],"output_config":{"effort":"xhigh"}}"#,
        ),
        (
            "codex",
            "/v1/responses".into(),
            r#"{"model":"gpt-5.5","input":"x"}"#,
            (
                "/v1/responses".into(),
                r#"{"model":"other-model","input":"x"}"#,
            ),
            r#"{"model":"gpt-5.5","input":"x","reasoning":{"effort":"xhigh"}}"#,
        ),
        (
            "chat",
            "/v1/chat/completions".into(),
            r#"{"model":"gpt-5.5","messages":[]}"#,
            (
                "/v1/chat/completions".into(),
                r#"{"model":"other-model","messages":[]}"#,
            ),
            r#"{"model":"gpt-5.5","messages":[],"reasoning_effort":"xhigh"}"#,
        ),
        (
            "pi",
            format!("{g}/gemini-4-neon:generateContent"),
            r#"{"contents":[]}"#,
            (
                format!("{g}/other-model:generateContent"),
                r#"{"contents":[]}"#,
            ),
            r#"{"contents":[],"generationConfig":{"thinkingConfig":{"thinkingLevel":"XHIGH"}}}"#,
        ),
    ] {
        if !has.split(' ').any(|p| p == provider) {
            continue;
        }
        check(
            &format!("{provider}: allowed model"),
            &post(provider, &path, good),
            &|o| o.contains("PROVIDER-ANSWER HTTP 200"),
        );
        check(
            &format!("{provider}: other model"),
            &post(provider, &model.0, model.1),
            &|o| o.contains("not allowed for this guest") && o.contains("HTTP 403"),
        );
        check(
            &format!("{provider}: higher effort"),
            &post(provider, &path, effort),
            &|o| o.contains("highest level") && o.contains("HTTP 403"),
        );
    }
    check("gateway without the token", "curl -sS --noproxy '*' -w ' HTTP %{http_code}' -d '{}' http://127.0.0.1:8787/p/claude/v1/messages", &|o| o.contains("HTTP 401"));
    // The real CLIs, through the gateway.
    if std::env::var_os("FROGG_TEST_SANDBOX_CLIS").is_some() {
        let at = "http://127.0.0.1:8787/p";
        let claude = format!("{token}; cd /workspace/*/; export ANTHROPIC_BASE_URL={at}/claude ANTHROPIC_AUTH_TOKEN=$T; timeout 60 claude -p hi </dev/null");
        check(
            "Claude Code, allowed",
            &format!("{claude} --model claude-opus-5-6 --effort medium 2>&1"),
            &|o| o.contains("PROVIDER-ANSWER"),
        );
        check(
            "Claude Code, higher effort",
            &format!("{claude} --model claude-opus-5-6 --effort max 2>&1"),
            &|o| o.contains("highest level"),
        );
        check(
            "Claude Code, other model",
            &format!("{claude} --model claude-fable-5-2 2>&1"),
            &|o| !o.contains("PROVIDER-ANSWER"),
        );
        let codex = format!("{token}; export TOK=$T CODEX_HOME=/home/guest/cx; mkdir -p $CODEX_HOME; cd /workspace/*/; timeout 60 codex exec --skip-git-repo-check -c model_provider=f -c 'model_providers.f={{name=\"f\",base_url=\"{at}/codex/v1\",env_key=\"TOK\",wire_api=\"responses\",request_max_retries=0,stream_max_retries=0}}'");
        check(
            "Codex, allowed",
            &format!(
                "{codex} -m gpt-5.5 -c model_reasoning_effort=medium hi </dev/null 2>&1 | tail -3"
            ),
            &|o| o.contains("PROVIDER-ANSWER"),
        );
        check(
            "Codex, higher effort",
            &format!(
                "{codex} -m gpt-5.5 -c model_reasoning_effort=xhigh hi </dev/null 2>&1 | tail -3"
            ),
            &|o| o.contains("highest level"),
        );
        check(
            "Codex, other model",
            &format!("{codex} -m gpt-6-astra hi </dev/null 2>&1 | tail -3"),
            &|o| o.contains("not allowed for this guest"),
        );
    }
    if has.contains("antigravity") {
        check(
            "the copied sign-in is there, private",
            "stat -c '%a' /home/guest/.gemini/antigravity-cli/antigravity-oauth-token-unified",
            &|o| o == "600",
        );
        check("its provider's host is open", "curl -sS -m 15 -o /dev/null -w 'connect=%{http_connect}' -x http://127.0.0.1:3128 https://oauth2.googleapis.com/ 2>&1", &|o| o.contains("connect=200"));
    }
}
