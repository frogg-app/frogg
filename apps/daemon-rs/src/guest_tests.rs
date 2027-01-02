//! Guest mode end to end on a real socket: every way in, and what a signed-in guest may do.

use super::connection_tests::{
    ask, hello, send, serve_home_with, session_frame, until, Served, Ws,
};
use super::guest_daemon::tests as guest;
use super::*;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as Tung};

/// The name a tunnel gave the sandbox.
const HOST: &str = "brave-frog.example-tunnel.test";
const LOCAL_TOKEN: &str = "local-token-secret";

/// A guest daemon whose home also holds everything that lets someone in on an ordinary one.
async fn serve() -> Served {
    let home = guest::home();
    let hash = device_rpc::hash_password("daemon-password");
    let config = json!({ "daemon": { "auth": { "password": hash, "claimMode": true },
        "trustLan": true, "trustedProxies": ["127.0.0.1"] } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    std::fs::write(home.join("local-token"), LOCAL_TOKEN).unwrap();
    let owner = json!({ "id": "crd_forged", "sha256": device_store::hash_credential("forged"),
        "createdAt": "t", "name": "x", "role": "owner", "pairedVia": "code" });
    let file = json!({ "version": 2, "principals": [
        { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [], "credentials": [owner] }
    ]});
    std::fs::write(home.join("principals.json"), file.to_string()).unwrap();
    let dist = home.join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(dist.join("index.html"), "<head></head>the app").unwrap();
    serve_home_with(home.clone(), |app| {
        let guest = guest::guest(&home);
        app.auth = daemon_config::AuthStore::new(
            Some(home.clone()),
            daemon_config::load(Some(&home)).unwrap().auth,
        )
        .for_guest();
        app.agents = Some(agents::Hub::load_granted(
            &home,
            Vec::new(),
            Some(guest.grants.clone()),
        ));
        app.web_ui_dist = Some(dist);
        app.guest = Some(guest);
    })
    .await
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn cookies(&self) -> String {
        let lines = self.head.lines();
        let set = lines.filter_map(|l| l.strip_prefix("set-cookie: "));
        let pairs: Vec<_> = set.map(|c| c.split(';').next().unwrap()).collect();
        pairs.join("; ")
    }
}

/// A request as the tunnel passes it on: its own name and https.
async fn http(served: &Served, method: &str, path: &str, headers: &str, body: &str) -> Reply {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(served.addr).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nX-Forwarded-Proto: https\r\n\
         X-Forwarded-For: 203.0.113.7\r\nAccept: text/html\r\nContent-Type: application/json\r\n\
         {headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    Reply {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head: head.to_string(),
        body: body.to_string(),
    }
}

/// A page's socket, from the same origin it was served on.
async fn dial(served: &Served, bearer: &str, extra: &[(&'static str, &str)]) -> Ws {
    let url = format!("ws://{}/ws", served.addr);
    let mut request = url.into_client_request().unwrap();
    let headers = request.headers_mut();
    headers.insert("host", HOST.parse().unwrap());
    headers.insert("origin", format!("https://{HOST}").parse().unwrap());
    if !bearer.is_empty() {
        let protocol = format!("frogg.bearer.{bearer}");
        headers.insert("sec-websocket-protocol", protocol.parse().unwrap());
    }
    for (name, value) in extra {
        headers.insert(*name, value.parse().unwrap());
    }
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

async fn join(served: &Served, bearer: &str) -> (Ws, serde_json::Value) {
    let mut ws = dial(served, bearer, &[]).await;
    send(&mut ws, hello("browser")).await;
    let info = until(&mut ws, |v| {
        v["message"]["payload"]["status"] == "server_info"
    });
    let payload = info.await.unwrap()["message"]["payload"].clone();
    (ws, payload)
}

async fn sign_in(served: &Served) -> (Reply, serde_json::Value) {
    let body = json!({ "username": "anna", "password": "pw-1" }).to_string();
    let reply = http(served, "POST", "/login", "", &body).await;
    assert_eq!(reply.status, 201, "{}", reply.body);
    let device = serde_json::from_str(&reply.body).unwrap();
    (reply, device)
}

#[tokio::test(flavor = "multi_thread")]
async fn one_login_over_one_https_origin_is_all_it_takes() {
    let served = serve().await;
    // The page asks for both, whatever the path; nothing of the app before that.
    for path in ["/", "/chat/1", "/login"] {
        let page = http(&served, "GET", path, "", "").await;
        assert_eq!(page.status, 200);
        assert!(page.body.contains("id=\"username\"") && !page.body.contains("the app"));
    }
    for body in [
        json!({ "username": "anna", "password": "x" }),
        json!({ "username": "bob", "password": "pw-1" }),
        json!({ "username": "anna", "password": "daemon-password" }),
    ] {
        let refused = http(&served, "POST", "/login", "", &body.to_string()).await;
        assert_eq!(refused.status, 401);
        assert!(refused.cookies().is_empty());
    }

    let (reply, device) = sign_in(&served).await;
    assert_eq!(device["deviceName"], "anna");
    assert_eq!(device["role"], "operator");
    assert!(reply.head.contains("Secure") && reply.head.contains("HttpOnly"));
    let cookie = format!("Cookie: {}\r\n", reply.cookies());

    // Straight to the app, which is told to come back to the very same address.
    let app = http(&served, "GET", "/", &cookie, "").await;
    assert!(app.body.contains("the app"), "{}", app.body);
    assert!(app.body.contains(&format!("\"listen\":\"{HOST}:443\"")));
    assert!(app.body.contains("\"useTls\":true"));
    assert!(app.body.contains("\"guest\":true"));

    // And its socket opens on that credential: no pairing, approval or second prompt.
    let credential = device["credential"].as_str().unwrap();
    let (mut ws, info) = join(&served, credential).await;
    assert_eq!(info["callerRole"], "operator");
    assert_eq!(info["device"]["name"], "anna");
    assert_eq!(info["guest"]["username"], "anna");
    assert_eq!(
        info["guest"]["grants"][0],
        json!({ "provider": "claude", "models": ["claude-sonnet-5", "claude-haiku-5"],
            "maxEffort": "medium" })
    );
    assert!(!info.to_string().contains("tok\""));
    let manage = json!("access.manage");
    assert!(!info["permissions"].as_array().unwrap().contains(&manage));
    let ping = ask(&mut ws, json!({ "type": "ping", "requestId": "p" })).await;
    assert_eq!(ping.unwrap()["type"], "pong");
    drop(ws);

    // A later visit: the same browser goes straight in.
    let again = http(&served, "GET", "/", &cookie, "").await;
    assert!(again.body.contains("the app"));
    assert_eq!(
        join(&served, credential).await.1["guest"]["username"],
        "anna"
    );
    let login = http(&served, "GET", "/login", &cookie, "").await;
    assert_eq!(login.status, 303, "signed in already");

    // Removing the device ends both.
    let id = device["credentialId"].as_str().unwrap();
    assert!(served.devices.revoke(id));
    let out = http(&served, "GET", "/", &cookie, "").await;
    assert!(out.body.contains("id=\"username\""));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_other_way_in_and_never_an_owner() {
    let served = serve().await;
    for (method, path, body) in [
        (
            "POST",
            "/api/auth/login",
            json!({ "password": "daemon-password" }),
        ),
        ("POST", "/api/setup/claim", json!({ "claim": true })),
        (
            "POST",
            "/api/setup/claim",
            json!({ "pairingCode": "AAAA-AAAA" }),
        ),
        ("POST", "/api/setup/request", json!({ "deviceName": "x" })),
        ("GET", "/api/setup/request/x", json!({})),
        ("POST", "/api/setup/offer", json!({})),
        ("GET", "/pair?code=x", json!({})),
        ("GET", "/code/x", json!({})),
        ("GET", "/connector/mcp", json!({})),
        (
            "GET",
            "/.well-known/oauth-authorization-server/connector",
            json!({}),
        ),
        ("POST", "/mcp/agents", json!({})),
        ("POST", "/api/terminal-activity", json!({})),
        ("GET", "/public/x", json!({})),
    ] {
        let headers = format!("Authorization: Bearer {LOCAL_TOKEN}\r\n");
        let reply = http(&served, method, path, &headers, &body.to_string()).await;
        assert_eq!(reply.status, 404, "{method} {path}: {}", reply.body);
    }
    // The daemon password, the local token from this machine itself, and nothing at all.
    for bearer in ["daemon-password", LOCAL_TOKEN, "pw-1", ""] {
        let mut ws = dial(&served, bearer, &[]).await;
        assert_eq!(
            until(&mut ws, |_| true).await.unwrap_err().0,
            4401,
            "{bearer}"
        );
    }
    let status = http(&served, "GET", "/api/setup/status", "", "").await;
    assert!(
        !status.body.contains("\"claimed\":false"),
        "{}",
        status.body
    );

    // A device file that says "owner" makes a developer.
    let (mut ws, info) = join(&served, "forged").await;
    assert_eq!(info["callerRole"], "operator");
    assert_eq!(info["device"]["role"], "operator");
    for kind in [
        "auth.pairing_code.create.request",
        "auth.password.set.request",
        "device.set_level.request",
        "set_daemon_config_request",
        "daemon.web_ui.update.request",
        "provider.account.create.request",
        "provider.account.set_active.request",
        "provider.mcp.add.request",
        "shutdown_server_request",
    ] {
        let message = json!({ "type": kind, "requestId": kind, "accountId": "default:claude",
            "deviceId": "crd_forged", "level": "owner" });
        let reply = ask(&mut ws, message).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied", "{kind}: {reply}");
    }
    // Neither does being raised while connected.
    let event = device_rpc::DeviceEvent::Role("crd_forged".into(), auth::Role::Owner);
    let _ = device_rpc::events().send(event);
    let info = until(&mut ws, |v| {
        v["message"]["payload"]["status"] == "server_info"
    });
    assert_eq!(
        info.await.unwrap()["message"]["payload"]["callerRole"],
        "operator"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guest_signs_out_its_own_device_and_no_other() {
    let served = serve().await;
    let (_, one) = sign_in(&served).await;
    let (_, two) = sign_in(&served).await;
    let id = |device: &serde_json::Value| device["credentialId"].as_str().unwrap().to_string();
    let (mut ws, _) = join(&served, one["credential"].as_str().unwrap()).await;
    let list = json!({ "type": "device.list.request", "requestId": "l" });
    let list = ask(&mut ws, list).await.unwrap();
    let devices = list["payload"]["devices"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 1, "{devices:?}");
    assert_eq!(devices[0]["id"], id(&one));
    for (kind, target) in [
        ("device.revoke.request", id(&two)),
        ("device.revoke.request", "crd_forged".into()),
        ("device.revoke.request", String::new()),
        ("device.revoke_all.request", id(&one)),
        ("device.raise.request", id(&one)),
        ("device.request_raise.request", id(&one)),
        ("auth.device.list.request", id(&one)),
        ("auth.device.revoke.request", id(&two)),
    ] {
        let message = json!({ "type": kind, "requestId": "x", "deviceId": target });
        let reply = ask(&mut ws, message).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied", "{kind}: {reply}");
    }
    let revoke = json!({ "type": "device.revoke.request", "requestId": "r", "deviceId": id(&one) });
    send(&mut ws, session_frame(revoke)).await;
    assert!(
        until(&mut ws, |_| false).await.is_err(),
        "its socket closes"
    );
    let mut again = dial(&served, one["credential"].as_str().unwrap(), &[]).await;
    assert_eq!(until(&mut again, |_| true).await.unwrap_err().0, 4401);
    // The other one is still in.
    join(&served, two["credential"].as_str().unwrap()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn terminals_and_commands_are_refused_and_not_offered() {
    let served = serve().await;
    let (_, device) = sign_in(&served).await;
    let (mut ws, info) = join(&served, device["credential"].as_str().unwrap()).await;
    let features = info["features"].as_object().unwrap();
    for name in features.keys() {
        let lower = name.to_lowercase();
        let gone = ["terminal", "shell", "script", "plugin"];
        assert!(!gone.iter().any(|g| lower.contains(g)), "{name}");
    }
    let refused = authz_table::INBOUND.iter().map(|(kind, _, _)| *kind);
    for kind in refused.filter(|kind| guest_daemon::refuses(kind)) {
        let message = json!({ "type": kind, "requestId": kind, "terminalId": "t",
            "command": "sh", "data": "id\n" });
        let reply = ask(&mut ws, message).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied", "{kind}: {reply}");
    }
    // Input as a binary frame, and a frame of input with no request to answer: dropped.
    let input = [
        vec![frames::TerminalOpcode::Input as u8, 0],
        b"id\n".to_vec(),
    ]
    .concat();
    use futures_util::SinkExt;
    ws.send(Tung::Binary(input)).await.unwrap();
    let typed = json!({ "type": "terminal_input", "terminalId": "t", "data": "id\n" });
    send(&mut ws, session_frame(typed)).await;
    // The connection goes on, and the first thing it hears is the answer to this.
    send(&mut ws, json!({ "type": "ping" })).await;
    let next = until(&mut ws, |v| {
        v["type"] == "pong" || v.to_string().contains("terminal")
    });
    assert_eq!(next.await.unwrap()["type"], "pong");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_granted_providers_models_and_efforts() {
    let served = serve().await;
    let (_, device) = sign_in(&served).await;
    let (mut ws, _) = join(&served, device["credential"].as_str().unwrap()).await;
    let create = |config: serde_json::Value| {
        let mut config = config;
        config["cwd"] = json!(served.home);
        json!({ "type": "create_agent_request", "requestId": uuid::Uuid::new_v4().to_string(),
            "config": config })
    };
    for (config, why) in [
        (json!({ "provider": "opencode" }), "not available"),
        (
            json!({ "provider": "claude", "model": "claude-opus-5" }),
            "may not use",
        ),
        (
            json!({ "provider": "claude", "model": "claude-sonnet-5", "thinkingOptionId": "max" }),
            "medium effort",
        ),
        (
            json!({ "provider": "codex", "providerOptions": { "extraArgs": { "x": "y" } } }),
            "launch flags",
        ),
    ] {
        let reply = ask(&mut ws, create(config.clone())).await.unwrap();
        assert_eq!(reply["payload"]["status"], "agent_create_failed", "{reply}");
        let error = reply["payload"]["error"].as_str().unwrap();
        assert!(error.contains(why), "{config}: {error}");
    }
    // Without a model it gets the first one granted, and changes stay within.
    let reply = ask(&mut ws, create(json!({ "provider": "claude" })))
        .await
        .unwrap();
    let agent = &reply["payload"]["agent"];
    assert_eq!(agent["model"], "claude-sonnet-5", "{reply}");
    let id = agent["id"].clone();
    for (kind, key, value, accepted) in [
        (
            "set_agent_model_request",
            "modelId",
            json!("claude-haiku-5"),
            true,
        ),
        (
            "set_agent_model_request",
            "modelId",
            json!("claude-opus-5"),
            false,
        ),
        (
            "set_agent_thinking_request",
            "thinkingOptionId",
            json!("low"),
            true,
        ),
        (
            "set_agent_thinking_request",
            "thinkingOptionId",
            json!("high"),
            false,
        ),
        (
            "set_agent_thinking_request",
            "thinkingOptionId",
            json!(null),
            true,
        ),
    ] {
        let mut message = json!({ "type": kind, "requestId": format!("{kind}{value}"),
            "agentId": id });
        message[key] = value;
        let reply = ask(&mut ws, message.clone()).await.unwrap();
        assert_eq!(reply["payload"]["accepted"], accepted, "{message}: {reply}");
    }
    let apply = json!({ "type": "agent.config.apply.request", "requestId": "a", "agentId": id,
        "config": { "thinkingOptionId": "xhigh" } });
    let reply = ask(&mut ws, apply).await.unwrap();
    assert_eq!(reply["payload"]["accepted"], false, "{reply}");
}
