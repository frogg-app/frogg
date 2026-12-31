use super::*;
use crate::agents::provider_rpc;

struct Host {
    dir: PathBuf,
    guests: Arc<Guests>,
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A home with a git project, an API key, a local server and fake sign-ins.
fn host(enabled: bool) -> Host {
    let dir = std::env::temp_dir().join(format!("frogg-guests-{}", uuid::Uuid::new_v4()));
    let (home, user) = (dir.join("home"), dir.join("user"));
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = std::process::Command::new("sh")
        .args(["-ec", "git init -q; echo hi > a; git add a; git -c user.name=o -c user.email=o@example.com commit -qm one"])
        .current_dir(&repo)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(git.success());
    let project = json!([{ "projectId": "p", "rootPath": repo, "kind": "git", "displayName": "My app",
        "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z", "archivedAt": null }]);
    write(&home.join("projects/projects.json"), &project.to_string());
    let config = json!({ "agents": { "providers": {
        "claude": { "env": { "ANTHROPIC_API_KEY": "sk-ant-api03-HOSTKEY" } },
        "codex": { "env": { "OPENAI_API_KEY": "sk-HOSTKEY", "OPENAI_BASE_URL": "https://me:HOSTPASS@llm.example.com" } },
        "opencode": { "env": { "OPENAI_BASE_URL": "http://192.168.1.9:11434/v1/HOSTPATH" }, "params": { "noCost": true } },
        "pi": { "env": { "OPENAI_API_KEY": "sk-HOSTKEY", "OPENAI_BASE_URL": "https://llm.example.com/HOSTPATH" } },
        "local": { "extends": "pi", "label": "Local", "env": { "OPENAI_BASE_URL": "http://192.168.1.9:11434/v1/HOSTPATH" }, "params": { "noCost": true } },
        "antigravity": { "extends": "acp", "label": "Antigravity", "command": ["agy", "acp"] },
        "gemini": { "extends": "acp", "label": "Gemini", "command": ["gemini", "--acp"], "env": { "GEMINI_API_KEY": "HOSTKEY" } } } } });
    write(&home.join("config.json"), &config.to_string());
    let sign_in = json!({ "claudeAiOauth": { "accessToken": "FAKE-ACCESS", "refreshToken": "FAKE-REFRESH" },
        "mcpOAuth": { "x": { "accessToken": "FAKE-MCP" } } });
    write(
        &user.join(".claude/.credentials.json"),
        &sign_in.to_string(),
    );
    write(&user.join(".claude/history.jsonl"), "FAKE-HISTORY");
    write(
        &user.join(".codex/auth.json"),
        "{\"tokens\":{\"access_token\":\"FAKE-CODEX\"}}",
    );
    write(
        &user.join(".gemini/antigravity-cli/antigravity-oauth-token-unified"),
        "FAKE-AGY",
    );
    let guests = Guests::open(Settings {
        enabled,
        home,
        user_home: user,
        image: "frogg-sandbox:does-not-exist".into(),
        cloudflared: "/nonexistent".into(),
        api: None,
        edge: None,
    });
    Host {
        dir,
        guests: Arc::new(guests.unwrap()),
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Host {
    fn home(&self) -> &Path {
        &self.guests.settings.home
    }

    fn create(&self) -> Value {
        json!({ "type": "guests.create.request", "requestId": "r", "username": "sam", "password": "correct horse",
            "projectPath": self.dir.join("repo"), "tunnel": false,
            "grants": [{ "provider": "claude", "account": "key:claude", "models": ["claude-opus-5-6"], "maxEffort": "medium" }] })
    }

    async fn fails(&self, message: &Value) -> String {
        self.guests.clone().handle(message, None).await.unwrap_err()
    }

    async fn accounts(&self, flag: bool) -> Value {
        let mut ask = json!({ "type": "provider.account.list.request", "requestId": "l" });
        if flag {
            ask["includeKeyAccounts"] = json!(true);
        }
        let user = &self.guests.settings.user_home;
        provider_rpc::handle(self.home(), user, &ask).await.0[0]["payload"].clone()
    }

    fn grant(&self, provider: &str, account: &str, model: &str, limit: Option<f64>) -> Res<Grant> {
        let ask = json!([{ "provider": provider, "account": account, "models": [model], "maxEffort": "high" }]);
        self.guests
            .grants(&ask, limit)
            .map(|(mut g, _)| g.remove(0))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_is_refused_when_the_brand_has_no_guest_access() {
    let host = host(false);
    for kind in super::super::TYPES {
        let mut message = host.create();
        message["type"] = json!(kind);
        assert!(
            host.fails(&message).await.contains("not part of this app"),
            "{kind}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn key_rows_only_come_when_asked_for_and_hold_no_secret() {
    let host = host(true);
    let plain = host.accounts(false).await;
    assert!(!plain.to_string().contains("key:"), "{plain}");
    let kind = |list: &Value, id: &str| {
        let rows = list["accounts"].as_array().unwrap().clone();
        rows.into_iter()
            .find(|a| a["id"] == id)
            .map(|a| a["authKind"].clone())
    };
    assert_eq!(kind(&plain, "default:claude"), Some(json!("subscription")));
    assert_eq!(kind(&plain, "default:codex"), Some(json!("subscription")));
    let all = host.accounts(true).await;
    assert_eq!(kind(&all, "key:claude"), Some(json!("apiKey")));
    assert_eq!(kind(&all, "key:local"), Some(json!("local")));
    assert_eq!(kind(&all, "key:pi"), Some(json!("apiKey")));
    assert_eq!(
        kind(&all, "default:antigravity"),
        Some(json!("subscription"))
    );
    // A password in the address makes it unusable; Gemini CLI and OpenCode have no sandbox.
    assert_eq!(kind(&all, "key:opencode"), None);
    assert_eq!(kind(&all, "key:codex"), None);
    assert_eq!(kind(&all, "key:gemini"), None);
    for text in [plain.to_string(), all.to_string()] {
        assert!(!text.contains("HOST") && !text.contains("FAKE"), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_hold_no_secret() {
    let host = host(true);
    let error = host
        .grant("codex", "key:codex", "gpt-5.5", None)
        .unwrap_err();
    assert!(!error.contains("HOST"), "{error}");
    let mut message = host.create();
    message["password"] = json!("short");
    let error = host.fails(&message).await;
    assert!(
        error.contains("password") && !error.contains("short"),
        "{error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_are_checked_again_here() {
    let host = host(true);
    let login = |provider, account| host.grant(provider, account, "m/x", None).map(|g| g.login);
    assert_eq!(login("claude", "key:claude"), Ok(Login::Gateway));
    assert_eq!(login("claude", "default:claude"), Ok(Login::Copied));
    assert_eq!(
        login("antigravity", "default:antigravity"),
        Ok(Login::Copied)
    );
    assert_eq!(login("codex", "guest"), Ok(Login::Guest));
    assert_eq!(login("pi", "key:claude"), Ok(Login::Gateway));
    for (provider, account) in [
        ("claude", "default:codex"),
        ("claude", "key:pi"),
        ("claude", "nope"),
        ("claude", ""),
        ("gemini", "key:gemini"),
        ("gemini", "guest"),
        ("copilot", "guest"),
        ("cursor", "guest"),
        ("opencode", "default:opencode"),
        ("opencode", "guest"),
        ("opencode", "key:opencode"),
        ("opencode", "key:claude"),
        ("pi", "guest"),
        ("missing", "guest"),
    ] {
        assert!(login(provider, account).is_err(), "{provider} {account}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_limit_needs_known_prices() {
    let host = host(true);
    assert!(host
        .grant("claude", "key:claude", "claude-opus-5-6[1m]", Some(5.0))
        .is_ok());
    let error = host
        .grant("claude", "key:claude", "claude-new-9", Some(5.0))
        .unwrap_err();
    assert!(error.contains("price"), "{error}");
    assert!(host
        .grant("claude", "key:claude", "claude-new-9", None)
        .is_ok());
    // Another company's server, and the owner's own that costs nothing.
    assert!(host.grant("pi", "key:pi", "x/gpt-5.5", Some(5.0)).is_err());
    assert!(host
        .grant("local", "key:local", "x/llama", Some(5.0))
        .is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_highest_effort_may_be_left_out_only_where_there_are_no_levels() {
    let host = host(true);
    let ask = |model: &str, max: Value| {
        let grant = json!([{ "provider": "claude", "account": "key:claude", "models": [model], "maxEffort": max }]);
        host.guests
            .grants(&grant, None)
            .map(|(g, _)| g[0].max_effort.clone())
    };
    assert_eq!(ask("claude-haiku-4-5", Value::Null), Ok(None));
    assert!(ask("opus", Value::Null)
        .unwrap_err()
        .contains("highest effort"));
    assert_eq!(
        ask("opus", json!("ultracode")),
        Ok(Some("ultracode".into()))
    );
    assert!(ask("opus", json!("huge")).is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_requests_leave_nothing_behind() {
    let host = host(true);
    for (field, value) in [
        ("username", json!("../x")),
        ("username", json!("")),
        ("password", json!("1234567")),
        ("projectPath", json!("/etc")),
        ("projectPath", json!(host.dir.join("home"))),
        ("grants", json!([])),
        ("spendLimitUsd", json!(-1)),
        ("spendLimitUsd", json!("5")),
    ] {
        let mut message = host.create();
        message[field] = value.clone();
        host.fails(&message).await;
    }
    // Everything in order but the image (or Docker itself): still no sandbox.
    host.fails(&host.create()).await;
    let list = host
        .guests
        .clone()
        .handle(&json!({ "type": "guests.list.request" }), None)
        .await;
    assert_eq!(list.unwrap(), json!({ "guests": [] }));
    assert!(!host.home().join("guests").exists());
}

#[test]
fn only_the_sign_in_is_copied() {
    let host = host(true);
    let state = host.dir.join("state");
    let user = &host.guests.settings.user_home;
    let spec = host.guests.provider("claude").unwrap();
    let Ok(Source::SignIn(files)) = accounts::resolve(host.home(), user, &spec, "default:claude")
    else {
        panic!("not a sign-in");
    };
    copy_sign_ins(&files, &state).unwrap();
    let copied = std::fs::read_to_string(state.join(".claude/.credentials.json")).unwrap();
    assert!(copied.contains("FAKE-ACCESS") && copied.contains("FAKE-REFRESH"));
    assert!(!copied.contains("FAKE-MCP"));
    assert_eq!(std::fs::read_dir(state.join(".claude")).unwrap().count(), 1);
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &str| state.join(p).metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(
        (mode(".claude"), mode(".claude/.credentials.json")),
        (0o700, 0o600)
    );
}

#[test]
fn a_record_on_the_wire_says_what_is_enforced_and_holds_no_hash() {
    let grant = |login| Grant {
        provider: "claude".into(),
        account: "a".into(),
        models: vec!["m".into()],
        max_effort: Some("low".into()),
        login,
    };
    let record = Record {
        id: "x".into(),
        username: "sam".into(),
        password_hash: "HASH".into(),
        project_name: "app".into(),
        project_inside: "/workspace/app".into(),
        grants: vec![
            grant(Login::Gateway),
            grant(Login::Copied),
            grant(Login::Guest),
        ],
        spend_limit_usd: Some(5.0),
        spent_usd: 1.5,
        held_usd: 0.0,
        tunnel: false,
        created_at: "now".into(),
        wanted: true,
        port: None,
        address: None,
    };
    let wire = record.to_wire();
    let enforced: Vec<_> = wire["grants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["enforced"].clone())
        .collect();
    assert_eq!(enforced, [json!(true), json!(false), json!(false)]);
    assert!(!wire.to_string().contains("HASH"));
}

#[tokio::test]
async fn the_list_is_private_and_survives_a_restart() {
    use std::os::unix::fs::PermissionsExt;
    let host = host(true);
    let grant = host
        .grant("claude", "key:claude", "claude-opus-5-6", None)
        .unwrap();
    let record = Record {
        id: "x".into(),
        username: "sam".into(),
        password_hash: "h".into(),
        project_name: "app".into(),
        project_inside: "/workspace/app".into(),
        grants: vec![grant],
        spend_limit_usd: None,
        spent_usd: 0.0,
        held_usd: 0.0,
        tunnel: false,
        created_at: "now".into(),
        wanted: false,
        port: None,
        address: None,
    };
    host.guests.records.add(record).unwrap();
    host.guests
        .records
        .update("x", |r| (r.spent_usd, r.held_usd) = (2.0, 0.5))
        .unwrap();
    let file = host.home().join("guests/guests.json");
    let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));
    assert!(!std::fs::read_to_string(&file).unwrap().contains("HOSTKEY"));
    assert_eq!(
        Records::open(host.home())
            .unwrap()
            .get("x")
            .unwrap()
            .spent_usd,
        2.5,
        "what was on its way when the daemon crashed counts"
    );
    std::fs::write(&file, "{").unwrap();
    assert!(Records::open(host.home()).is_err());
}

#[test]
fn names_and_addresses() {
    let spec = |extends: &str| ProviderSpec {
        extends: extends.into(),
        ..Default::default()
    };
    assert_eq!(
        api_model(&spec("opencode"), "anthropic/claude-opus-5-6"),
        "claude-opus-5-6"
    );
    assert_eq!(
        api_model(&spec("acp"), "gemini-4-neon-xhigh"),
        "gemini-4-neon"
    );
    assert_eq!(
        api_model(&spec("acp"), "gemini-3.1-pro-low"),
        "gemini-3.1-pro-preview"
    );
    assert_eq!(api_model(&spec("claude"), "opus[1m]"), "claude-opus-5-6");
    assert_eq!(
        api_model(&spec("claude"), "claude-opus-5-5"),
        "claude-opus-5-5"
    );
    assert_eq!(folder("My app/../x"), "My-app-..-x");
    assert_eq!(folder(".."), "project");
    // A name of its own: cookies of other apps on this machine stay out.
    assert_eq!(page_url("abc", 5), "http://abc.localhost:5");
}

#[test]
fn a_codex_sign_in_is_copied_without_its_api_key() {
    let host = host(true);
    let from = host.dir.join("auth.json");
    write(
        &from,
        r#"{"OPENAI_API_KEY":"sk-HOSTKEY","tokens":{"refresh_token":"FAKE"},"last_refresh":"t"}"#,
    );
    let state = host.dir.join("state");
    let to = PathBuf::from(".codex/auth.json");
    let file = accounts::CredentialFile {
        from,
        to: to.clone(),
    };
    copy_sign_ins(&[file], &state).unwrap();
    let copied: Value = serde_json::from_slice(&std::fs::read(state.join(to)).unwrap()).unwrap();
    assert_eq!(copied["OPENAI_API_KEY"], Value::Null);
    assert_eq!(copied["tokens"]["refresh_token"], "FAKE");
    assert_eq!(copied["last_refresh"], "t");
}

#[tokio::test]
async fn files_left_to_get_in_the_way_are_deleted_too() {
    use std::os::unix::fs::PermissionsExt;
    let host = host(true);
    let dir = host.dir.join("sandbox");
    std::fs::create_dir_all(dir.join("state/.claude")).unwrap();
    write(&dir.join("state/.claude/.credentials.json"), "FAKE");
    // Folders nested past any path length, then one that is closed.
    let nest = std::process::Command::new("bash")
        .args(["-c", "n=$(printf 'd%.0s' {1..200}); for i in $(seq 200); do mkdir $n; cd $n; done; touch end"])
        .current_dir(&dir)
        .status();
    assert!(nest.unwrap().success());
    write(&dir.join("shut/file"), "x");
    std::fs::set_permissions(dir.join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
    delete(&dir).await.unwrap();
    assert!(!dir.exists());
    delete(&dir).await.unwrap();
}

#[test]
fn only_what_can_pass_is_tried_again_and_less_and_less_often() {
    for passing in [
        "Docker: Cannot connect to the Docker daemon",
        "The tunnel did not open",
    ] {
        assert!(Failure::from(passing).again, "{passing}");
    }
    for lasting in [
        "Docker is not installed on this host",
        "cloudflared is not installed on this host",
        "Docker did not apply the sandbox's network",
        "This sandbox's address is lost. Make a new sandbox.",
    ] {
        assert!(!Failure::from(lasting).again, "{lasting}");
    }
    let waits: Vec<u64> = (0..5).map(|n| pause(n).as_secs()).collect();
    assert_eq!(waits, [5, 15, 60, 300, 300]);
}

// The real container run is `container_run.rs`-style and ignored by default; see its comment.
#[path = "live_tests.rs"]
mod live;
