//! `/ws` connections against a real socket: the hello handshake, revocation and roles.

use super::tests::test_state;
use super::*;

/// A daemon with a device store on a real socket, for connection tests.
pub(super) struct Served {
    pub(super) addr: SocketAddr,
    pub(super) home: std::path::PathBuf,
    pub(super) devices: Arc<device_store::Devices>,
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

const LOCAL_TOKEN: &str = "local-token-secret";

/// Devices are `(id, role)`; the bearer of each is its id. Device events are process-wide, so a
/// test that changes or revokes a device gives it an id no other test uses.
async fn serve_devices(creds: &[(&str, &str)]) -> Served {
    let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let credentials: Vec<_> = creds
        .iter()
        .map(|(id, role)| {
            json!({ "id": id, "sha256": device_store::hash_credential(id), "createdAt": "t",
                "name": id, "role": role, "pairedVia": "code" })
        })
        .collect();
    let file = json!({ "version": 2, "claimedAt": "t", "principals": [
        { "id": "prn_1", "label": "l", "createdAt": "t", "permissions": [], "credentials": credentials }
    ]});
    std::fs::write(home.join("principals.json"), file.to_string()).unwrap();
    std::fs::write(home.join("local-token"), LOCAL_TOKEN).unwrap();
    serve_home(home).await
}

async fn serve_home(home: std::path::PathBuf) -> Served {
    serve_home_with(home, |_| {}).await
}

pub(super) async fn serve_home_with(
    home: std::path::PathBuf,
    set: impl FnOnce(&mut AppState),
) -> Served {
    let devices = Arc::new(device_store::Devices::new(
        &home,
        "test",
        "host",
        "127.0.0.1:0",
    ));
    let mut state = test_state(hostnames::Hostnames::default());
    let app = Arc::get_mut(&mut state).unwrap();
    app.auth = daemon_config::AuthStore::new(
        Some(home.clone()),
        daemon_config::load(Some(&home)).unwrap().auth,
    );
    app.home = Some(home.clone());
    app.devices = Some(devices.clone());
    set(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(state).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Served {
        addr,
        home,
        devices,
    }
}

pub(super) type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message as Tung};

async fn dial(served: &Served, bearer: &str) -> Ws {
    let mut request = format!("ws://{}/ws", served.addr)
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "sec-websocket-protocol",
        format!("frogg.bearer.{bearer}").parse().unwrap(),
    );
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

pub(super) async fn send(ws: &mut Ws, frame: serde_json::Value) {
    let _ = ws.send(Tung::Text(frame.to_string().into())).await;
}

pub(super) fn hello(client_id: &str) -> serde_json::Value {
    json!({ "type": "hello", "clientId": client_id, "clientType": "cli", "protocolVersion": 1 })
}

pub(super) fn session_frame(message: serde_json::Value) -> serde_json::Value {
    json!({ "type": "session", "message": message })
}

/// The next frame `want` accepts; the close code and reason as Err.
pub(super) async fn until(
    ws: &mut Ws,
    want: impl Fn(&serde_json::Value) -> bool,
) -> Result<serde_json::Value, (u16, String)> {
    let wait = async {
        loop {
            match ws.next().await {
                Some(Ok(Tung::Text(text))) => {
                    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if want(&value) {
                        return Ok(value);
                    }
                }
                Some(Ok(Tung::Close(Some(frame)))) => {
                    return Err((frame.code.into(), frame.reason.to_string()))
                }
                Some(Ok(_)) => {}
                _ => return Err((0, "dropped".into())),
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), wait)
        .await
        .expect("no frame in time")
}

/// The daemon's answer to one session request.
pub(super) async fn ask(
    ws: &mut Ws,
    message: serde_json::Value,
) -> Result<serde_json::Value, (u16, String)> {
    let id = message["requestId"].clone();
    send(ws, session_frame(message)).await;
    until(ws, |v| v["message"]["payload"]["requestId"] == id)
        .await
        .map(|v| v["message"].clone())
}

/// Connects and says hello; the `server_info` payload.
async fn join(served: &Served, bearer: &str, client_id: &str) -> (Ws, serde_json::Value) {
    let mut ws = dial(served, bearer).await;
    send(&mut ws, hello(client_id)).await;
    let info = until(&mut ws, |v| {
        v["message"]["payload"]["status"] == "server_info"
    })
    .await
    .unwrap();
    let payload = info["message"]["payload"].clone();
    (ws, payload)
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_but_ping_is_served_before_hello() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let mut ws = dial(&served, "crd_o").await;
    send(&mut ws, json!({ "type": "ping" })).await;
    assert!(until(&mut ws, |v| v["type"] == "pong").await.is_ok());
    let refused = ask(
        &mut ws,
        json!({ "type": "auth.device.list.request", "requestId": "r" }),
    )
    .await;
    let expected = (4002, "Session message before hello".to_string());
    assert_eq!(refused.unwrap_err(), expected);

    let mut ws = dial(&served, "crd_o").await;
    ws.send(Tung::Binary(vec![1, 2, 3].into())).await.unwrap();
    assert_eq!(until(&mut ws, |_| true).await.unwrap_err(), expected);

    let mut ws = dial(&served, "crd_o").await;
    assert_eq!(
        until(&mut ws, |_| true).await.unwrap_err(),
        (4001, "Hello timeout".to_string())
    );

    // After hello the same request is answered, the timer is off, and a second hello closes.
    let (mut ws, _) = join(&served, "crd_o", "c1").await;
    tokio::time::sleep(HELLO_TIMEOUT + std::time::Duration::from_millis(200)).await;
    let list = json!({ "type": "auth.device.list.request", "requestId": "r" });
    assert_eq!(
        ask(&mut ws, list).await.unwrap()["payload"]["error"],
        serde_json::Value::Null
    );
    send(&mut ws, hello("c2")).await;
    assert_eq!(
        until(&mut ws, |_| true).await.unwrap_err(),
        (4002, "Unexpected hello".to_string())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn revoking_a_device_closes_its_sockets_with_and_without_hello() {
    let served = serve_devices(&[("crd_o", "owner"), ("crd_gone", "operator")]).await;
    let (mut owner, _) = join(&served, "crd_o", "owner").await;
    let (mut live, _) = join(&served, "crd_gone", "phone").await;
    let mut silent = dial(&served, "crd_gone").await;
    send(&mut silent, json!({ "type": "ping" })).await;
    until(&mut silent, |v| v["type"] == "pong").await.unwrap();
    let revoke =
        json!({ "type": "auth.device.revoke.request", "requestId": "r", "deviceId": "crd_gone" });
    assert_eq!(
        ask(&mut owner, revoke).await.unwrap()["payload"]["revoked"],
        true
    );
    for ws in [&mut live, &mut silent] {
        assert_eq!(
            until(ws, |_| false).await.unwrap_err(),
            (4401, "Device access revoked".to_string())
        );
    }
    assert!(served.devices.credential("crd_gone").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_cannot_make_itself_an_owner() {
    let served = serve_devices(&[("crd_o", "owner"), ("crd_raised", "viewer")]).await;
    let raise = json!({ "type": "device.set_level.request", "requestId": "r",
        "deviceId": "crd_raised", "level": "owner" });
    // Without a hello the connection is closed, not served as an owner.
    let mut silent = dial(&served, "crd_raised").await;
    assert_eq!(ask(&mut silent, raise.clone()).await.unwrap_err().0, 4002);
    // After hello every owner-only identity request is refused.
    let (mut viewer, _) = join(&served, "crd_raised", "phone").await;
    for kind in [
        "device.set_level",
        "email.config.get",
        "email.config.set",
        "email.config.test",
        "account.access.list",
        "account.access.set",
        "audit.list",
        "profile.update",
    ] {
        let mut message = raise.clone();
        message["type"] = json!(format!("{kind}.request"));
        let reply = ask(&mut viewer, message).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied", "{kind}");
    }
    assert_eq!(
        served.devices.credential("crd_raised").unwrap()["role"],
        "viewer"
    );
    // Reads stay open to it, and an owner may still raise it.
    let list = json!({ "type": "device.list.request", "requestId": "r" });
    let reply = ask(&mut viewer, list).await.unwrap();
    assert_eq!(reply["type"], "device.list.response");
    assert_eq!(reply["payload"]["callerLevel"], "viewer");
    let (mut owner, _) = join(&served, "crd_o", "laptop").await;
    assert_eq!(
        ask(&mut owner, raise).await.unwrap()["payload"]["level"],
        "owner"
    );
}

/// JSON the role check cannot read, such as two `type`s, is answered with an error and never run.
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_gets_nothing_from_a_malformed_request() {
    let served = serve_devices(&[("crd_mo", "owner"), ("crd_mv", "viewer")]).await;
    let (mut viewer, _) = join(&served, "crd_mv", "phone").await;
    let rest = r#""credentialId":"crd_mv","deviceId":"crd_mv","role":"owner","level":"owner"}"#;
    for kind in ["auth.device.set_role.request", "device.set_level.request"] {
        for (envelope, head) in [
            (
                r#""type":"session""#,
                format!(r#""type":"ping","type":"{kind}","requestId":"r","#),
            ),
            (
                r#""type":"session""#,
                format!(r#""type":"{kind}","requestId":1,"#),
            ),
            (
                r#""type":"ping","type":"session""#,
                format!(r#""type":"{kind}","requestId":"r","#),
            ),
        ] {
            let raw = format!(r#"{{{envelope},"message":{{{head}{rest}}}"#);
            assert!(serde_json::from_str::<serde_json::Value>(&raw).is_ok());
            viewer.send(Tung::Text(raw.clone().into())).await.unwrap();
            send(&mut viewer, json!({ "type": "ping" })).await;
            until(&mut viewer, |v| v["type"] == "pong").await.unwrap();
            assert_eq!(
                served.devices.credential("crd_mv").unwrap()["role"],
                "viewer",
                "{raw}"
            );
        }
    }
}

/// `POST /api/setup/offer` with an optional bearer.
async fn offer_status(served: &Served, bearer: Option<&str>) -> StatusCode {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let auth = bearer
        .map(|b| format!("Authorization: Bearer {b}\r\n"))
        .unwrap_or_default();
    let mut stream = tokio::net::TcpStream::connect(served.addr).await.unwrap();
    let request = format!(
        "POST /api/setup/offer HTTP/1.1\r\nHost: localhost\r\n{auth}Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    let code = reply.split(' ').nth(1).unwrap().parse::<u16>().unwrap();
    StatusCode::from_u16(code).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_password_only_daemon_gives_offers_to_owners_only() {
    let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("local-token"), LOCAL_TOKEN).unwrap();
    let hash = device_rpc::hash_password("correct-horse");
    let config = json!({ "daemon": { "auth": { "password": hash } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let served = serve_home(home).await;
    assert_eq!(offer_status(&served, None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        offer_status(&served, Some("wrong")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        offer_status(&served, Some("correct-horse")).await,
        StatusCode::OK
    );
    assert_eq!(
        offer_status(&served, Some(LOCAL_TOKEN)).await,
        StatusCode::OK
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unclaimed_daemon_still_offers_the_first_pairing() {
    let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let served = serve_home(home).await;
    assert_eq!(offer_status(&served, None).await, StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lowered_local_device_keeps_its_role_when_it_reconnects() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let (mut owner, _) = join(&served, "crd_o", "desk").await;
    let (mut first, info) = join(&served, LOCAL_TOKEN, "lap").await;
    assert_eq!(info["device"]["role"], "owner");
    let lap = info["device"]["id"].clone();
    let set_role = |role: &str| {
        json!({ "type": "auth.device.set_role.request", "requestId": "s",
            "credentialId": lap, "role": role })
    };
    let reply = ask(&mut owner, set_role("viewer")).await.unwrap();
    assert_eq!(reply["payload"]["error"], serde_json::Value::Null);

    // Both the live session and the next one are viewers, for requests and broadcasts.
    let (mut again, info) = join(&served, LOCAL_TOKEN, "lap").await;
    assert_eq!(info["callerRole"], "viewer");
    assert_eq!(info["device"]["role"], "viewer");
    let mut raise = set_role("owner");
    raise["requestId"] = json!("r");
    for ws in [&mut first, &mut again] {
        let reply = ask(ws, raise.clone()).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied");
    }
    let _ = daemon_config_store::changes().send(json!({ "marker": served.home }));
    let changed = |v: &serde_json::Value| v.to_string().contains("daemon_config_changed");
    until(&mut owner, changed).await.unwrap();
    for ws in [&mut first, &mut again] {
        send(ws, json!({ "type": "ping" })).await;
        let next = until(ws, |v| v["type"] == "pong" || changed(v)).await;
        assert_eq!(next.unwrap()["type"], "pong");
    }

    // Another client with the same token is still an owner, and raising works.
    let (_other, info) = join(&served, LOCAL_TOKEN, "other").await;
    assert_eq!(info["callerRole"], "owner");
    ask(&mut owner, set_role("owner")).await.unwrap();
    let (_back, info) = join(&served, LOCAL_TOKEN, "lap").await;
    assert_eq!(info["callerRole"], "owner");
}

#[tokio::test(flavor = "multi_thread")]
async fn broadcasts_reach_only_the_roles_they_are_for() {
    let served = serve_devices(&[
        ("crd_o", "owner"),
        ("crd_d", "operator"),
        ("crd_v", "viewer"),
    ])
    .await;
    let mark = served.home.display().to_string();
    let (mut owner, _) = join(&served, "crd_o", "desk").await;
    let (mut developer, _) = join(&served, "crd_d", "lap").await;
    let (mut viewer, _) = join(&served, "crd_v", "phone").await;
    let status = json!({ "type": "status", "payload": { "status": "storage_alert", "m": mark } });
    let run = json!({ "type": "daemon.update.run.progress", "payload": { "m": mark } });
    let prompt = json!({ "type": "project.branches.prompt", "payload": { "m": mark } });
    for (who, ws, wants) in [
        ("owner", &mut owner, [true, true]),
        ("developer", &mut developer, [false, true]),
        ("viewer", &mut viewer, [false, false]),
    ] {
        let _ = daemon_update::events().send(run.clone());
        let ours = |v: &serde_json::Value| v["message"]["payload"]["m"] == mark;
        if wants[0] {
            let got = until(ws, ours).await.unwrap();
            assert_eq!(got["message"], run, "{who}");
        }
        fanout::send(session_frame(status.clone()).to_string());
        if wants[1] {
            let got = until(ws, |v| ours(v) && v["message"] != run).await.unwrap();
            assert_eq!(got["message"], status, "{who}");
        }
        fanout::send(session_frame(prompt.clone()).to_string());
        // What it must not see would have come first.
        let got = until(ws, |v| {
            ours(v) && !(wants[0] && v["message"] == run) && !(wants[1] && v["message"] == status)
        });
        assert_eq!(got.await.unwrap()["message"], prompt, "{who}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_device_list_says_when_a_device_was_last_seen() {
    let served = serve_devices(&[("crd_o", "owner"), ("crd_d", "operator")]).await;
    let (mut owner, _) = join(&served, "crd_o", "desk").await;
    let list = json!({ "type": "auth.device.list.request", "requestId": "l" });
    let reply = ask(&mut owner, list.clone()).await.unwrap();
    assert_eq!(reply["payload"]["devices"][1]["lastSeenAt"], json!(null));
    let (device, _) = join(&served, "crd_d", "phone").await;
    let reply = ask(&mut owner, list.clone()).await.unwrap();
    let hello = reply["payload"]["devices"][1]["lastSeenAt"].clone();
    let at = |v: &serde_json::Value| push::time::parse_iso_ms(v.as_str().unwrap()).unwrap();
    assert!((push::time::parse_iso_ms(&now_iso8601()).unwrap() - at(&hello)).abs() < 60_000);
    // Leaving counts as being seen.
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    drop(device);
    for _ in 0..100 {
        let reply = ask(&mut owner, list.clone()).await.unwrap();
        let device = &reply["payload"]["devices"][1];
        if device["connected"] == false && at(&device["lastSeenAt"]) > at(&hello) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("not stamped when it left");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_message_is_taken_and_a_refused_socket_takes_little() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let (mut owner, _) = join(&served, "crd_o", "desk").await;
    let pad = "x".repeat(20 * 1024 * 1024);
    send(&mut owner, json!({ "type": "ping", "pad": pad })).await;
    until(&mut owner, |v| v["type"] == "pong").await.unwrap();
    // A wrong credential gets its reason.
    let mut stranger = dial(&served, "nobody").await;
    assert_eq!(until(&mut stranger, |_| true).await.unwrap_err().0, 4401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_device_list_stays_claimed_and_only_lets_the_host_in() {
    let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("local-token"), LOCAL_TOKEN).unwrap();
    let broken = r#"{"version":2,"claimedAt":"t","principals":[,]}"#;
    std::fs::write(home.join("principals.json"), broken).unwrap();
    let served = serve_home(home).await;
    assert_eq!(offer_status(&served, None).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        offer_status(&served, Some(LOCAL_TOKEN)).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // The host's own connection works, but changes no device.
    let (mut host, info) = join(&served, LOCAL_TOKEN, "cli").await;
    assert_eq!(info["callerRole"], "owner");
    let code = json!({ "type": "auth.pairing_code.create.request", "requestId": "r" });
    let reply = ask(&mut host, code).await.unwrap();
    assert_eq!(reply["payload"]["code"], serde_json::Value::Null);
    assert_eq!(reply["payload"]["error"], device_store::DAMAGED_MESSAGE);
    let path = served.home.join("principals.json");
    assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_missed_agent_events_is_closed_to_resync() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let hub = agents::Hub::load(&served.home);
    let served = serve_home_with(served.home.clone(), |app| app.agents = Some(hub.clone())).await;
    let (mut ws, _) = join(&served, "crd_o", "a").await;
    let event = |n: usize| json!({ "type": "test_event", "n": n, "pad": "x".repeat(4000) });
    // A backlog within bounds arrives whole.
    for n in 0..100 {
        hub.broadcast(event(n));
    }
    for n in 0..100 {
        let next = until(&mut ws, |v| v["message"]["type"] == "test_event").await;
        assert_eq!(next.unwrap()["message"]["n"], n);
    }
    // More than the feed holds, faster than anyone can read.
    for n in 0..20_000 {
        hub.broadcast(event(n));
    }
    let closed = until(&mut ws, |_| false).await.unwrap_err();
    assert_eq!(closed, (1013, "Client fell behind".to_string()));
}

#[tokio::test(flavor = "multi_thread")]
async fn rewinding_a_long_chat_replays_it_to_older_clients_and_keeps_them_connected() {
    // More rows than the agent event feed holds.
    const ROWS: usize = 5000;
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let (hub, id) = agents::tests::hub_with_long_rewinds(&served.home, ROWS).await;
    let served = serve_home_with(served.home.clone(), |app| app.agents = Some(hub.clone())).await;
    let (mut older, _) = join(&served, "crd_o", "older").await;
    let (mut bystander, _) = join(&served, "crd_o", "bystander").await;
    let mut viewer = dial(&served, "crd_o").await;
    let mut greeting = hello("viewer");
    greeting["capabilities"] = json!({ "timeline_replacement_invalidation": true });
    send(&mut viewer, greeting).await;
    let view = json!({ "type": "agent.timeline.set_subscription.request", "requestId": "v",
        "agentIds": [id] });
    ask(&mut viewer, view).await.unwrap();

    let rewind = json!({ "type": "agent.rewind.request", "requestId": "r", "agentId": id,
        "messageId": "second", "mode": "conversation" });
    let reply = ask(&mut older, rewind).await.expect("not disconnected");
    assert_eq!(reply["payload"]["ok"], true, "{reply}");

    // The replay ends with the last row, and the connection still answers.
    let last = |v: &serde_json::Value| v["message"]["payload"]["seq"] == ROWS;
    until(&mut bystander, last).await.expect("every row");
    let view = json!({ "type": "agent.timeline.set_subscription.request", "requestId": "v",
        "agentIds": [] });
    ask(&mut bystander, view).await.expect("still connected");

    // A client that knows the event is told to fetch, without the rows.
    let told = until(&mut viewer, |v| {
        let kind = &v["message"]["type"];
        assert_ne!(kind, "agent_stream");
        kind == "agent.timeline.replacement"
    });
    assert_eq!(told.await.unwrap()["message"]["payload"]["agentId"], id);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_lowered_device_cannot_type_or_upload_into_what_it_has_open() {
    let served = serve_devices(&[("crd_o", "owner"), ("crd_low", "operator")]).await;
    let home = served.home.clone();
    let served = serve_home_with(home.clone(), |app| {
        app.terminal_registry = Some(terminals::Registry::new(Some(home.clone())));
        app.native_workspaces = true;
        app.files = Some(Arc::new(files::FilesCtx::for_test(&home)));
    })
    .await;
    let (mut owner, _) = join(&served, "crd_o", "desk").await;
    let (mut device, _) = join(&served, "crd_low", "phone").await;
    let create = json!({ "type": "create_terminal_request", "requestId": "t",
        "cwd": home, "workspaceId": "w", "command": "/bin/sh" });
    let made = ask(&mut device, create).await.unwrap();
    let id = made["payload"]["terminal"]["id"].clone();
    let sub = json!({ "type": "subscribe_terminal_request", "requestId": "s", "terminalId": id });
    let slot = ask(&mut device, sub).await.unwrap()["payload"]["slot"]
        .as_u64()
        .unwrap_or_else(|| panic!("no slot: {made}")) as u8;
    let typed = |name: &str| {
        let mut frame = vec![frames::TerminalOpcode::Input as u8, slot];
        frame.extend(format!("touch {}\r", home.join(name).display()).into_bytes());
        Tung::Binary(frame.into())
    };
    let appears = |name: &'static str, ms: u64| {
        let path = home.join(name);
        async move {
            for _ in 0..ms / 50 {
                if path.exists() {
                    return true;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            false
        }
    };
    device.send(typed("before")).await.unwrap();
    assert!(appears("before", 10_000).await);
    let upload = json!({ "type": "file.upload.request", "requestId": "u", "fileName": "a.txt",
        "mimeType": "text/plain", "size": 2, "modifiedAt": "2026-01-01T00:00:00.000Z" });
    send(&mut device, session_frame(upload)).await;
    let part = |op, body: &[u8]| Tung::Binary(files::encode_file_frame(op, "u", body).into());
    let begin = part(files::upload::FILE_BEGIN, br#"{"mime":"text/plain"}"#);
    device.send(begin).await.unwrap();
    assert!(appears("uploads/upload_u/a.txt", 5_000).await);

    let lower = json!({ "type": "auth.device.set_role.request", "requestId": "l",
        "credentialId": "crd_low", "role": "viewer" });
    let reply = ask(&mut owner, lower).await.unwrap();
    assert_eq!(reply["payload"]["error"], serde_json::Value::Null);
    device.send(typed("after")).await.unwrap();
    device
        .send(part(files::upload::FILE_CHUNK, b"hi"))
        .await
        .unwrap();
    device
        .send(part(files::upload::FILE_END, b""))
        .await
        .unwrap();
    // It is told its new role, and neither the typing nor the upload went through.
    let told = until(&mut device, |v| {
        assert_ne!(v["message"]["type"], "file.upload.response");
        v["message"]["payload"]["status"] == "server_info"
    });
    let told = told.await.unwrap();
    assert_eq!(told["message"]["payload"]["callerRole"], "viewer");
    assert_eq!(told["message"]["payload"]["device"]["role"], "viewer");
    assert!(!appears("after", 1_500).await);
    assert!(!home.join("uploads/upload_u").exists());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_cannot_resize_a_terminal_it_opens() {
    let served = serve_devices(&[("crd_o", "operator"), ("crd_v", "viewer")]).await;
    let home = served.home.clone();
    let registry = terminals::Registry::new(Some(home.clone()));
    let shared = registry.clone();
    let served = serve_home_with(home.clone(), |app| {
        app.terminal_registry = Some(shared);
        app.native_workspaces = true;
    })
    .await;
    let (mut desk, _) = join(&served, "crd_o", "desk").await;
    let (mut viewer, _) = join(&served, "crd_v", "phone").await;
    let create = json!({ "type": "create_terminal_request", "requestId": "t",
        "cwd": home, "workspaceId": "w", "command": "/bin/sh" });
    let made = ask(&mut desk, create).await.unwrap();
    let id = made["payload"]["terminal"]["id"].as_str().unwrap();
    let session = registry.session(id).unwrap();
    let before = session.size();
    let open = json!({ "type": "subscribe_terminal_request", "requestId": "s", "terminalId": id,
        "restore": { "mode": "visible-snapshot", "size": { "rows": 11, "cols": 33 } } });
    let seen = ask(&mut viewer, open.clone()).await.unwrap();
    assert!(seen["payload"]["slot"].is_number(), "{seen}");
    assert_eq!(session.size(), before);
    ask(&mut desk, open).await.unwrap();
    assert_eq!(session.size(), (11, 33));
}

/// A device event and a client frame that are both waiting when the connection loop wakes.
/// One thread, so nothing runs between the steps that set this up.
#[test]
fn a_device_event_applies_before_a_frame_that_arrives_with_it() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        use device_rpc::{events, DeviceEvent};
        let served = serve_devices(&[("crd_o", "owner"), ("crd_race", "owner")]).await;
        // Without a home there is no audit trail, which needs more than one thread.
        let served = serve_home_with(served.home.clone(), |app| app.home = None).await;
        let role = |role| events().send(DeviceEvent::Role("crd_race".into(), role));
        let read = json!({ "type": "daemon.get_pairing_offer.request", "requestId": "r" });
        let (mut ws, _) = join(&served, "crd_race", "phone").await;
        for round in 0..30 {
            let _ = role(auth::Role::Owner);
            let allowed = ask(&mut ws, read.clone()).await.unwrap();
            assert_ne!(allowed["payload"]["code"], "access_denied", "{allowed}");
            send(&mut ws, session_frame(read.clone())).await;
            // Lets the socket become readable; this task then runs before the woken loop.
            tokio::task::yield_now().await;
            let _ = role(auth::Role::Viewer);
            let reply = until(&mut ws, |v| v["message"]["payload"]["requestId"] == "r").await;
            let reply = reply.unwrap();
            let code = &reply["message"]["payload"]["code"];
            assert_eq!(code, "access_denied", "round {round}: {reply}");
        }
        for round in 0..30 {
            let (mut ws, _) = join(&served, "crd_race", "phone").await;
            send(&mut ws, session_frame(read.clone())).await;
            tokio::task::yield_now().await;
            let _ = events().send(DeviceEvent::Revoked("crd_race".into()));
            let closed = until(&mut ws, |v| v["message"]["payload"]["requestId"] == "r").await;
            assert_eq!(closed.unwrap_err().0, 4401, "round {round}");
        }
    });
    // Missed events count as waiting, so a lagged connection is closed or revoked first too.
    let (tx, rx) = tokio::sync::broadcast::channel(1);
    let _ = (tx.send(1), tx.send(2));
    assert!(!rx.is_empty());
}

/// A Hub's end of a session with `served`, granted `permissions`.
async fn hub_session(
    served: &Served,
    hub: Arc<agents::Hub>,
    permissions: watch::Receiver<Vec<String>>,
) -> (Ws, watch::Sender<bool>) {
    use tokio_tungstenite::{tungstenite::protocol::Role, MaybeTlsStream, WebSocketStream};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let theirs = tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await;
    let ours = listener.accept().await.unwrap().0;
    let side = |tcp, role| WebSocketStream::from_raw_socket(MaybeTlsStream::Plain(tcp), role, None);
    let (stop, stopped) = watch::channel(false);
    let url = format!("ws://{}/ws", served.addr);
    let archive: hubexec::executions::ArchiveWorkspace =
        Arc::new(|_, _| Box::pin(async { Ok(()) }));
    let ctx = hubexec::link::LinkCtx {
        hub: hub.clone(),
        node: None,
        front: Box::new(move || Some(url.clone())),
    };
    hubexec::link::spawn(
        Arc::new(ctx),
        hubexec::relationship::Attach {
            stream: side(ours, Role::Client).await,
            session_v1: true,
            daemon_id: "d1".into(),
            principal_id: "p1".into(),
            permissions,
            executions: hubexec::executions::Executions::new("d1", hub, archive),
            stop: stopped,
            closed: Box::new(|_| {}),
        },
    );
    (side(theirs.unwrap(), Role::Server).await, stop)
}

/// With no Node, a Hub is served what its grant covers and refused the rest, always with an
/// answer (SVC-14).
#[tokio::test(flavor = "multi_thread")]
async fn a_hub_is_answered_within_its_grant() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let home = served.home.clone();
    let project = std::env::temp_dir().join(format!("frogg-hub-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("note.txt"), "hi").unwrap();
    let hub = agents::Hub::load(&home);
    let served = serve_home_with(home.clone(), |app| {
        app.terminal_registry = Some(terminals::Registry::new(Some(home.clone())));
        app.native_workspaces = true;
        app.files = Some(Arc::new(files::FilesCtx::for_test(&home)));
    })
    .await;
    let grant = |list: &[&str]| list.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    let (granted, permissions) = watch::channel(grant(&["hub.execute", "workspace.read"]));
    let (mut ws, stop) = hub_session(&served, hub, permissions).await;
    send(&mut ws, hello("hub:d1")).await;
    let info = until(&mut ws, |v| {
        v["message"]["payload"]["status"] == "server_info"
    })
    .await;
    let info = info.unwrap()["message"]["payload"].clone();
    assert_eq!(
        info["permissions"],
        json!(["hub.execute", "workspace.read"])
    );
    let before = served.devices.list_credentials().len();

    let validate = json!({ "type": "hub.execution.agent.validate.request", "requestId": "v",
        "provider": "nobody" });
    let reply = ask(&mut ws, validate).await.unwrap();
    assert_eq!(reply["type"], "hub.execution.agent.validate.response");
    assert_eq!(
        reply["payload"],
        json!({ "requestId": "v", "valid": false, "error": null, "issues": [
            { "path": ["provider"], "message": "Provider 'nobody' is not configured" }] })
    );

    let list = json!({ "type": "file_explorer_request", "requestId": "f", "cwd": project,
        "path": ".", "mode": "list" });
    let reply = ask(&mut ws, list).await.unwrap();
    assert_eq!(reply["type"], "file_explorer_response", "{reply}");
    assert!(reply.to_string().contains("note.txt"), "{reply}");

    let create = json!({ "type": "create_terminal_request", "requestId": "t",
        "cwd": home, "workspaceId": "w", "command": "/bin/sh" });
    for request in [
        create.clone(),
        json!({ "type": "device.list.request", "requestId": "d" }),
        json!({ "type": "get_daemon_config_request", "requestId": "c" }),
        json!({ "type": "hub.management.daemon.get_status.request", "requestId": "h" }),
    ] {
        let reply = ask(&mut ws, request).await.unwrap();
        assert_eq!(reply["payload"]["code"], "access_denied", "{reply}");
    }
    let unknown = json!({ "type": "frobnicate.request", "requestId": "u" });
    let reply = ask(&mut ws, unknown).await.unwrap();
    assert_eq!(reply["payload"]["code"], "unknown_schema", "{reply}");

    // More is granted while connected: a terminal, with its input and output.
    granted
        .send(grant(&["workspace.read", "workspace.write"]))
        .unwrap();
    let made = loop {
        let made = ask(&mut ws, create.clone()).await.unwrap();
        if made["type"] == "create_terminal_response" {
            break made;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    let id = made["payload"]["terminal"]["id"].clone();
    let open = json!({ "type": "subscribe_terminal_request", "requestId": "s", "terminalId": id });
    let slot = ask(&mut ws, open).await.unwrap()["payload"]["slot"]
        .as_u64()
        .unwrap() as u8;
    let mut input = vec![frames::TerminalOpcode::Input as u8, slot];
    input.extend_from_slice(b"echo ab$((1+1))cd\n");
    ws.send(Tung::Binary(input.into())).await.unwrap();
    let mut shown = Vec::new();
    let output = async {
        while !String::from_utf8_lossy(&shown).contains("ab2cd") {
            if let Some(Ok(Tung::Binary(bytes))) = ws.next().await {
                shown.extend_from_slice(&bytes[2..]);
            }
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), output)
        .await
        .expect("no terminal output");
    // A Hub is not one of the paired devices.
    assert_eq!(served.devices.list_credentials().len(), before);
    drop(stop);
    let _ = std::fs::remove_dir_all(&project);
}

#[tokio::test]
async fn a_hub_ticket_cannot_be_made_up() {
    let served = serve_devices(&[]).await;
    let mut request = format!("ws://{}/ws", served.addr)
        .into_client_request()
        .unwrap();
    let headers = request.headers_mut();
    headers.insert(proxy::HUB_TICKET_HEADER, "guess".parse().unwrap());
    let refused = tokio_tungstenite::connect_async(request).await.unwrap_err();
    assert!(refused.to_string().contains("403"), "{refused}");
}

/// A client on a Unix socket is on this machine; the port a daemon there keeps for the sessions
/// it dials into itself serves nobody else (TRN-17).
#[cfg(unix)]
#[tokio::test]
async fn a_unix_socket_serves_local_clients() {
    let served = serve_devices(&[]).await;
    let mut state = test_state(hostnames::Hostnames::default());
    let app = Arc::get_mut(&mut state).unwrap();
    let auth = daemon_config::load(Some(&served.home)).unwrap().auth;
    app.auth = daemon_config::AuthStore::new(Some(served.home.clone()), auth);
    let path = served.home.join("f.sock");
    let target = listen::Target::Socket(path.clone());
    let listener = target.bind(false, Default::default()).await.unwrap();
    let app = build_router(state);
    let own = listen::serve_own_dials(app.clone()).await.unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(listen::serve(listener, app, async {
        let _ = stopped.await;
    }));

    let stream = tokio::net::UnixStream::connect(&path).await.unwrap();
    let mut request = "ws://localhost/ws".into_client_request().unwrap();
    let bearer = format!("frogg.bearer.{LOCAL_TOKEN}").parse().unwrap();
    let headers = request.headers_mut();
    headers.insert("sec-websocket-protocol", bearer);
    let (mut ws, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    let text = Tung::Text(hello("cli").to_string().into());
    ws.send(text).await.unwrap();
    let reply = ws.next().await.unwrap().unwrap().into_text().unwrap();
    assert!(reply.contains("server_info"), "{reply}");
    drop(ws);

    let url = format!("ws://{own}/ws");
    let refused = tokio_tungstenite::connect_async(&url).await.unwrap_err();
    assert!(refused.to_string().contains("404"), "{refused}");

    stop.send(()).unwrap();
    let wait = std::time::Duration::from_secs(10);
    tokio::time::timeout(wait, serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!path.exists());
}

/// TRN-19: what cannot be served is answered, with the codes clients match on.
#[tokio::test(flavor = "multi_thread")]
async fn malformed_and_unknown_messages_are_answered() {
    let served = serve_devices(&[("crd_o", "owner")]).await;
    let (mut ws, _) = join(&served, "crd_o", "c").await;
    for garbage in ["not json", "{}", r#"{"type":"session"}"#, r#"{"type":"x"}"#] {
        ws.send(Tung::Text(garbage.into())).await.unwrap();
        let error = until(&mut ws, |v| v["message"]["payload"]["status"] == "error").await;
        let error = error.unwrap()["message"]["payload"]["message"].to_string();
        assert!(error.contains("Invalid message: "), "{garbage}: {error}");
    }
    send(&mut ws, json!({ "type": "x", "requestId": "top" })).await;
    let refused = until(&mut ws, |v| v["message"]["payload"]["requestId"] == "top").await;
    let refused = &refused.unwrap()["message"]["payload"];
    assert_eq!(refused["code"], "invalid_message");
    // Unknown, and known but malformed.
    for message in [
        json!({ "type": "frobnicate.request", "requestId": "u" }),
        json!({ "type": "project.branches.delete.request", "requestId": "m", "ids": [] }),
    ] {
        let reply = ask(&mut ws, message).await.unwrap();
        assert_eq!(reply["type"], "rpc_error");
        assert_eq!(reply["payload"]["code"], "unknown_schema", "{reply}");
    }
}

/// TRN-24: bad agent-tool logins through a trusted proxy count against the client that sent
/// them, and a client that is no trusted proxy cannot name another address.
#[tokio::test(flavor = "multi_thread")]
async fn agent_tool_logins_are_throttled_per_client() {
    async fn call(served: &Served, from: &str) -> u16 {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(served.addr).await.unwrap();
        let request = format!(
            "GET /mcp/agents HTTP/1.1\r\nhost: localhost\r\nauthorization: Bearer wrong\r\n\
             x-forwarded-for: {from}\r\nconnection: close\r\n\r\n"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        reply[9..12].parse().unwrap()
    }
    for trusted in [true, false] {
        let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let proxy = if trusted { "127.0.0.1" } else { "192.0.2.1" };
        let config = json!({ "daemon": { "trustedProxies": [proxy] } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
        let local = home.clone();
        let served = serve_home_with(home, |app| {
            app.local_mcp = Some(Arc::new(mcp::LocalMcp::load(Some(&local))));
        })
        .await;
        let mut last = 0;
        for _ in 0..50 {
            last = call(&served, "203.0.113.7").await;
        }
        assert_eq!(last, 429, "trusted: {trusted}");
        let other = call(&served, "203.0.113.8").await;
        assert_eq!(other, if trusted { 401 } else { 429 }, "trusted: {trusted}");
    }
}

/// TRN-20: every route answers a preflight and carries the CORS headers for an allowed origin,
/// as 1.7; discovery and the connector keep their own.
#[tokio::test(flavor = "multi_thread")]
async fn every_route_sends_cross_origin_headers_to_allowed_origins() {
    async fn call(served: &Served, method: &str, path: &str, extra: &str) -> (u16, Vec<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut socket = tokio::net::TcpStream::connect(served.addr).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: localhost\r\n{extra}connection: close\r\n\r\n"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).await.unwrap();
        let allow = reply
            .to_ascii_lowercase()
            .lines()
            .filter_map(|l| l.strip_prefix("access-control-allow-origin: "))
            .map(str::to_owned)
            .collect();
        (reply[9..12].parse().unwrap(), allow)
    }
    let home = std::env::temp_dir().join(format!("frogg-ws-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let config = json!({ "daemon": { "cors": { "allowedOrigins": ["https://app.example"] } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let served = serve_home(home).await;
    let ours = "origin: https://app.example\r\n";
    let theirs = "origin: https://evil.example\r\n";
    let allowed = vec!["https://app.example".to_string()];
    for path in [
        "/api/status",
        "/api/health",
        "/api/setup/status",
        "/mcp/agents",
    ] {
        let got = call(&served, "OPTIONS", path, ours).await;
        assert_eq!(got, (204, allowed.clone()), "{path}");
        let got = call(&served, "OPTIONS", path, theirs).await;
        assert_eq!(got, (204, vec![]), "{path}");
        assert_eq!(call(&served, "GET", path, ours).await.1, allowed, "{path}");
        assert!(
            call(&served, "GET", path, theirs).await.1.is_empty(),
            "{path}"
        );
    }
    for method in ["GET", "OPTIONS"] {
        let (_, allow) = call(&served, method, "/api/identity", ours).await;
        assert_eq!(allow, ["*"], "{method}");
    }
    // Inside the host check: a foreign Host gets no answer to its preflight.
    let mut socket = tokio::net::TcpStream::connect(served.addr).await.unwrap();
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let request = format!(
        "OPTIONS /api/status HTTP/1.1\r\nhost: evil.example\r\n{ours}connection: close\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 403"), "{reply}");
}
