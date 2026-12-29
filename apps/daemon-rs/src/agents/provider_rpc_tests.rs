use super::*;

struct Dirs {
    root: PathBuf,
    home: PathBuf,
    user: PathBuf,
}

impl Dirs {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("frogg-prpc-{}", uuid::Uuid::new_v4()));
        let home = root.join("frogg");
        let user = root.join("user");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(user.join(".claude/skills")).unwrap();
        Dirs { root, home, user }
    }

    async fn rpc(&self, message: Value) -> (Value, bool) {
        let (mut replies, changed) = handle(&self.home, &self.user, &message).await;
        assert_eq!(replies.len(), 1, "{replies:?}");
        (replies.remove(0), changed)
    }

    async fn ok(&self, message: Value) -> Value {
        let (reply, _) = self.rpc(message).await;
        assert_eq!(reply["payload"]["error"], Value::Null, "{reply}");
        reply["payload"].clone()
    }

    fn config(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.home.join("config.json")).unwrap())
            .unwrap()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn account<'a>(payload: &'a Value, name: &str) -> &'a Value {
    payload["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == name)
        .unwrap_or_else(|| panic!("no account {name}: {payload}"))
}

async fn create(d: &Dirs, name: &str) -> String {
    let p = d
        .ok(
            json!({ "type": "provider.account.create.request", "requestId": "c",
            "provider": "claude", "name": name }),
        )
        .await;
    account(&p, name)["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn account_list_has_capabilities_and_implicit_defaults() {
    let d = Dirs::new();
    let (reply, changed) = d
        .rpc(json!({ "type": "provider.account.list.request", "requestId": "r1" }))
        .await;
    assert!(!changed);
    assert_eq!(reply["type"], "provider.account.list.response");
    let p = &reply["payload"];
    assert_eq!(p["requestId"], "r1");
    assert_eq!(p["capabilities"].as_array().unwrap().len(), 7);
    assert_eq!(p["accounts"][0]["id"], "default:claude");
    assert_eq!(p["accounts"][0]["isActive"], true);
    assert_eq!(p["accounts"][1]["id"], "default:codex");
    assert_eq!(p["activeAccountIds"], json!({}));
    assert!(p.get("warnings").is_none());
}

#[tokio::test]
async fn account_create_provisions_links_and_activates_first() {
    let d = Dirs::new();
    let (reply, changed) = d
        .rpc(
            json!({ "type": "provider.account.create.request", "requestId": "r",
            "provider": "claude", "name": "Work", "linkedFolders": ["skills", "bogus"] }),
        )
        .await;
    assert!(changed);
    let p = &reply["payload"];
    let work = account(p, "work");
    assert_eq!(work["linkedFolders"], json!(["skills"]));
    assert_eq!(work["isActive"], true);
    assert_eq!(p["activeAccountIds"]["claude"], work["id"]);
    assert!(d
        .user
        .join(".claude-work/skills")
        .symlink_metadata()
        .is_ok());
    assert_eq!(
        p["warnings"],
        json!(["Ignored unknown linkable folder \"bogus\" for provider \"claude\"."])
    );
    let (dup, changed) = d
        .rpc(
            json!({ "type": "provider.account.create.request", "requestId": "r",
            "provider": "claude", "name": "work" }),
        )
        .await;
    assert!(!changed);
    assert_eq!(
        dup["payload"]["error"],
        "Account \"work\" already exists for provider \"claude\"."
    );
    assert!(dup["payload"]["accounts"].is_array());
    let (bad, _) = d
        .rpc(
            json!({ "type": "provider.account.create.request", "requestId": "r",
            "provider": "pi", "name": "x" }),
        )
        .await;
    assert!(bad["payload"]["error"]
        .as_str()
        .unwrap()
        .starts_with("Provider accounts are disabled for \"pi\"."));
}

#[tokio::test]
async fn account_delete_stored_and_default() {
    let d = Dirs::new();
    let id = create(&d, "work").await;
    let p = d
        .ok(json!({ "type": "provider.account.delete.request", "requestId": "r", "accountId": id }))
        .await;
    assert_eq!(p["activeAccountIds"], json!({}));
    assert!(p["warnings"][0]
        .as_str()
        .unwrap()
        .starts_with("Account removed."));
    let p = d
        .ok(json!({ "type": "provider.account.delete.request", "requestId": "r", "accountId": "default:claude" }))
        .await;
    assert!(!p["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"] == "default:claude"));
    assert_eq!(
        d.config()["providerAccounts"]["claude"]["defaultRemoved"],
        true
    );
    let (r, _) = d
        .rpc(json!({ "type": "provider.account.delete.request", "requestId": "r", "accountId": "nope" }))
        .await;
    assert_eq!(r["payload"]["error"], "Unknown provider account \"nope\".");
}

#[tokio::test]
async fn account_set_active_and_null() {
    let d = Dirs::new();
    create(&d, "a").await;
    let b = create(&d, "b").await;
    let p = d
        .ok(
            json!({ "type": "provider.account.set_active.request", "requestId": "r",
            "provider": "claude", "accountId": b }),
        )
        .await;
    assert_eq!(p["activeAccountIds"]["claude"], json!(b));
    assert_eq!(account(&p, "default")["isActive"], false);
    let p = d
        .ok(
            json!({ "type": "provider.account.set_active.request", "requestId": "r",
            "provider": "claude", "accountId": null }),
        )
        .await;
    assert_eq!(p["activeAccountIds"], json!({}));
    assert_eq!(account(&p, "default")["isActive"], true);
    let (r, _) = d
        .rpc(
            json!({ "type": "provider.account.set_active.request", "requestId": "r",
            "provider": "claude", "accountId": "zz" }),
        )
        .await;
    assert_eq!(
        r["payload"]["error"],
        "Unknown provider account \"zz\" for provider \"claude\"."
    );
}

#[tokio::test]
async fn account_set_enabled_toggles_capability() {
    let d = Dirs::new();
    let p = d
        .ok(
            json!({ "type": "provider.account.set_enabled.request", "requestId": "r",
            "provider": "pi", "enabled": true }),
        )
        .await;
    let pi = p["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["provider"] == "pi")
        .unwrap();
    assert_eq!(pi["enabled"], true);
    assert!(p["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["id"] == "default:pi"));
    let (r, _) = d
        .rpc(
            json!({ "type": "provider.account.set_enabled.request", "requestId": "r",
            "provider": "mock", "enabled": true }),
        )
        .await;
    assert_eq!(
        r["payload"]["error"],
        "Provider \"mock\" does not support accounts."
    );
}

#[tokio::test]
async fn account_rename_materialises_default() {
    let d = Dirs::new();
    let p = d
        .ok(
            json!({ "type": "provider.account.rename.request", "requestId": "r",
            "accountId": "default:claude", "name": "Personal" }),
        )
        .await;
    let a = account(&p, "Personal");
    assert_eq!(a["id"], "default:claude");
    assert_eq!(a["configDir"], json!(d.user.join(".claude")));
    let (r, _) = d
        .rpc(
            json!({ "type": "provider.account.rename.request", "requestId": "r",
            "accountId": "default:claude", "name": "two\nlines" }),
        )
        .await;
    assert!(r["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("is not usable"));
}

#[tokio::test]
async fn account_sign_out_removes_credentials() {
    let d = Dirs::new();
    let id = create(&d, "work").await;
    std::fs::write(d.user.join(".claude-work/.credentials.json"), "{}").unwrap();
    let p = d
        .ok(json!({ "type": "provider.account.sign_out.request", "requestId": "r", "accountId": id }))
        .await;
    assert_eq!(account(&p, "work")["authenticated"], false);
    assert!(!d.user.join(".claude-work/.credentials.json").exists());
    let (r, _) = d
        .rpc(json!({ "type": "provider.account.sign_out.request", "requestId": "r", "accountId": id }))
        .await;
    assert_eq!(
        r["payload"]["error"],
        "Account \"work\" is not signed in to provider \"claude\"."
    );
}

#[tokio::test]
async fn account_names_may_have_spaces() {
    let d = Dirs::new();
    let id = create(&d, "work").await;
    let rename = |name: &str| {
        json!({ "type": "provider.account.rename.request", "requestId": "r",
            "accountId": id, "name": name })
    };
    let p = d.ok(rename("Peter's Work Laptop")).await;
    assert_eq!(account(&p, "Peter's Work Laptop")["id"], id.as_str());
    for bad in ["a\nb", "a\0b"] {
        assert!(d.rpc(rename(bad)).await.0["payload"]["error"].is_string());
    }
}

#[tokio::test]
async fn account_set_allowed_models_dedupes_and_clears() {
    let d = Dirs::new();
    let id = create(&d, "work").await;
    let p = d
        .ok(
            json!({ "type": "provider.account.set_allowed_models.request", "requestId": "r",
            "accountId": id, "allowedModels": [" opus ", "opus", "", "sonnet"] }),
        )
        .await;
    assert_eq!(
        account(&p, "work")["allowedModels"],
        json!(["opus", "sonnet"])
    );
    let p = d
        .ok(
            json!({ "type": "provider.account.set_allowed_models.request", "requestId": "r",
            "accountId": id, "allowedModels": null }),
        )
        .await;
    assert!(account(&p, "work").get("allowedModels").is_none());
}

#[tokio::test]
async fn account_set_preferences_normalises_and_limits() {
    let d = Dirs::new();
    let p = d
        .ok(json!({ "type": "provider.account.set_preferences.request", "requestId": "r",
            "accountId": "default:claude",
            "preferences": { "color": " red ", "systemPrompt": "  ", "launchArgs": [" --x ", " "] } }))
        .await;
    assert_eq!(
        account(&p, "default")["preferences"],
        json!({ "color": "red", "launchArgs": ["--x"] })
    );
    let (r, _) = d
        .rpc(
            json!({ "type": "provider.account.set_preferences.request", "requestId": "r",
            "accountId": "default:claude", "preferences": { "systemPrompt": "x".repeat(20_001) } }),
        )
        .await;
    assert_eq!(
        r["payload"]["error"],
        "System prompt is longer than 20000 characters."
    );
    let p = d
        .ok(
            json!({ "type": "provider.account.set_preferences.request", "requestId": "r",
            "accountId": "default:claude", "preferences": null }),
        )
        .await;
    assert!(account(&p, "default").get("preferences").is_none());
}

#[tokio::test]
async fn account_export_then_import_round_trips_credentials() {
    let src = Dirs::new();
    let id = create(&src, "work").await;
    std::fs::write(src.user.join(".claude-work/.credentials.json"), "secret").unwrap();
    let (reply, changed) = src
        .rpc(
            json!({ "type": "provider.account.export.request", "requestId": "e",
            "provider": "claude", "accountIds": [id] }),
        )
        .await;
    assert!(!changed);
    assert_eq!(reply["type"], "provider.account.export.response");
    let bundle = reply["payload"]["bundle"].clone();
    assert_eq!(bundle["version"], 1);
    assert_eq!(
        bundle["accounts"][0]["credentials"][0]["file"],
        ".credentials.json"
    );
    let (none, _) = src
        .rpc(json!({ "type": "provider.account.export.request", "requestId": "e", "provider": "codex" }))
        .await;
    assert_eq!(
        none["payload"],
        json!({ "requestId": "e", "bundle": null,
        "error": "Provider \"codex\" has no accounts to export." })
    );

    let dst = Dirs::new();
    let (reply, changed) = dst
        .rpc(json!({ "type": "provider.account.import.request", "requestId": "i", "bundle": bundle }))
        .await;
    assert!(changed);
    assert_eq!(reply["payload"]["error"], Value::Null);
    let work = account(&reply["payload"], "work");
    assert_eq!(work["authenticated"], true);
    assert_eq!(work["configDir"], json!(dst.user.join(".claude-work")));
    assert_eq!(
        std::fs::read_to_string(dst.user.join(".claude-work/.credentials.json")).unwrap(),
        "secret"
    );
    let (again, _) = dst
        .rpc(json!({ "type": "provider.account.import.request", "requestId": "i", "bundle": bundle }))
        .await;
    assert!(again["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("already exists"));
}

#[tokio::test]
async fn claude_plugins_list_reads_marketplaces() {
    let d = Dirs::new();
    let plugins = d.user.join(".claude/plugins");
    let market = d.root.join("market");
    std::fs::create_dir_all(market.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(&plugins).unwrap();
    std::fs::write(
        market.join(".claude-plugin/marketplace.json"),
        json!({ "plugins": [{ "name": "lint", "version": "1.2.0", "description": "Lints" }] })
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        plugins.join("known_marketplaces.json"),
        json!({ "claude-plugins-official": { "installLocation": market, "lastUpdated": "t" } })
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        plugins.join("installed_plugins.json"),
        json!({ "plugins": { "lint@claude-plugins-official": [{ "version": "1.1.0", "scope": "user" }] } })
            .to_string(),
    )
    .unwrap();
    let p = d
        .ok(json!({ "type": "provider.claude_plugins.list.request", "requestId": "r" }))
        .await;
    let source = &p["sources"][0];
    assert_eq!(source["accountIds"], json!(["default:claude"]));
    let plugin = &source["plugins"][0];
    assert_eq!(plugin["name"], "lint");
    assert_eq!(plugin["latestVersion"], "1.2.0");
    assert_eq!(plugin["updateDue"], true);
    assert_eq!(plugin["description"], "Lints");
    assert_eq!(source["marketplaces"][0]["name"], "claude-plugins-official");
    assert!(compare_plugin_versions("1.10.0", "1.9.0").is_gt());
}

#[tokio::test]
async fn usage_list_reports_every_provider_unavailable_without_credentials() {
    let d = Dirs::new();
    let (reply, _) = d
        .rpc(json!({ "type": "provider.usage.list.request", "requestId": "u" }))
        .await;
    assert_eq!(reply["type"], "provider.usage.list.response");
    let providers = reply["payload"]["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 8);
    assert_eq!(providers[0]["providerId"], "claude");
    for p in providers {
        assert_eq!(p["status"], "unavailable", "{p}");
        assert_eq!(p["windows"], json!([]));
    }
    assert!(reply["payload"]["fetchedAt"].is_string());
}

#[cfg(unix)]
fn fake_cli(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    crate::workspaces::testutil::write_script(&path, format!("#!/bin/sh\n{body}\n"));
}

fn test_env(d: &Dirs, bin: &Path) -> updates::Env {
    updates::Env {
        path: Some(bin.as_os_str().to_owned()),
        user_home: d.user.clone(),
        // Nothing listens on port 1: the registry read fails without the network.
        registry: "http://127.0.0.1:1".into(),
        cache: false,
        home: d.home.clone(),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn update_check_probes_installed_versions() {
    let d = Dirs::new();
    let bin = d.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake_cli(&bin, "claude", "echo '2.1.3 (Claude Code)'");
    fake_cli(&bin, "pi", "echo 'pi v0.4.0'");
    let reply = updates::snapshot_response(
        "provider.update.check.response",
        &json!("c"),
        &test_env(&d, &bin),
        true,
    )
    .await;
    let p = &reply["payload"];
    assert_eq!(p["error"], Value::Null);
    assert_eq!(p["preferences"]["checkIntervalMinutes"], 720);
    let entry = |id: &str| {
        p["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["provider"] == id)
            .unwrap()
            .clone()
    };
    let claude = entry("claude");
    assert_eq!(claude["installedVersion"], "2.1.3");
    assert_eq!(claude["status"], "up-to-date");
    assert!(
        claude["error"].is_string(),
        "registry error surfaces: {claude}"
    );
    assert_eq!(
        claude["installCommand"],
        "npm install -g @anthropic-ai/claude-code@latest"
    );
    assert_eq!(entry("pi")["status"], "unmanaged");
    assert_eq!(entry("codex")["status"], "not-installed");
    assert_eq!(
        updates::extract_version("version 1.2.3-beta.1 build"),
        Some("1.2.3-beta.1".into())
    );
    // `\b` as in JS: no boundary between `v` and the digits.
    assert_eq!(updates::extract_version("v1.2.3"), None);
}

#[tokio::test]
async fn a_damaged_config_refuses_account_and_preference_changes() {
    let d = Dirs::new();
    let id = create(&d, "work").await;
    let path = d.home.join("config.json");
    let broken = r#"{ "providerAccounts": {}, "daemon": { "listen": "0.0.0.0:1" }, }"#;
    std::fs::write(&path, broken).unwrap();
    for message in [
        json!({ "type": "provider.account.create.request", "provider": "claude", "name": "home" }),
        json!({ "type": "provider.account.rename.request", "accountId": id, "name": "x" }),
        json!({ "type": "provider.account.delete.request", "accountId": id }),
        json!({ "type": "provider.account.set_active.request", "provider": "claude",
            "accountId": null }),
        json!({ "type": "provider.update.set_preferences.request", "autoUpdate": true }),
    ] {
        let mut message = message;
        message["requestId"] = json!("r");
        let (reply, changed) = d.rpc(message.clone()).await;
        let error = reply["payload"]["error"].as_str().unwrap_or_default();
        assert!(error.contains("Invalid JSON"), "{message} {reply}");
        assert!(!changed, "{message}");
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    assert!(!d.user.join(".claude-home").exists());
    // The accounts known before the damage are still listed.
    let list = json!({ "type": "provider.account.list.request", "requestId": "l" });
    account(&d.ok(list).await, "work");
}

#[tokio::test]
async fn update_set_preferences_persists_patch() {
    let d = Dirs::new();
    updates::write_preferences(
        &d.home,
        &json!({ "type": "provider.update.set_preferences.request", "autoUpdate": true,
            "ignoredProviders": ["codex"] }),
    )
    .unwrap();
    let prefs = updates::preferences(&d.home);
    assert_eq!(
        prefs,
        json!({ "checkEnabled": true, "autoUpdate": true, "checkIntervalMinutes": 720,
            "ignoredProviders": ["codex"] })
    );
    assert_eq!(d.config()["providerUpdates"]["autoUpdate"], true);
}

#[cfg(unix)]
#[tokio::test]
async fn update_install_self_updates_and_reports_errors() {
    let d = Dirs::new();
    let bin = d.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let marker = d.root.join("updated");
    fake_cli(
        &bin,
        "codex",
        &format!(
            "if [ \"$1\" = update ]; then touch '{m}'; echo done; exit 0; fi\nif [ -e '{m}' ]; then echo 0.2.0; else echo 0.1.0; fi",
            m = marker.display()
        ),
    );
    let env = test_env(&d, &bin);
    let r = updates::install(&env, "codex").await;
    assert_eq!(
        r,
        json!({ "provider": "codex", "updated": true, "previousVersion": "0.1.0",
            "installedVersion": "0.2.0", "error": null, "output": "done" })
    );
    let r = updates::install(&env, "pi").await;
    assert_eq!(r["updated"], false);
    assert!(r["error"]
        .as_str()
        .unwrap()
        .starts_with("pi is not installed through a channel"));
    let r = updates::install(&env, "nope").await;
    assert_eq!(r["error"], "Unknown provider: nope");
}

/// An npm registry whose packages are all at 0.2.0.
#[cfg(unix)]
async fn registry() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request).await;
            let body = r#"{"dist-tags":{"latest":"0.2.0"}}"#;
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(format!("{head}{body}").as_bytes()).await;
        }
    });
    url
}

#[cfg(unix)]
#[tokio::test]
async fn auto_update_installs_newer_releases_of_what_is_there() {
    let d = Dirs::new();
    let bin = d.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, old) in [
        ("codex", "0.1.0"),
        ("claude", "0.1.0"),
        ("copilot", "0.2.0"),
    ] {
        let marker = d.root.join(name);
        let script = format!(
            "if [ \"$1\" = update ]; then touch '{m}'; exit 0; fi\nif [ -e '{m}' ]; then echo 0.2.0; else echo {old}; fi",
            m = marker.display()
        );
        fake_cli(&bin, name, &script);
    }
    let mut env = test_env(&d, &bin);
    env.registry = registry().await;
    let ignoring = json!({ "ignoredProviders": ["claude"] });
    let done = updates::auto_update(&env, &ignoring).await;
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0]["provider"], "codex");
    assert_eq!(done[0]["installedVersion"], "0.2.0");
    assert!(updates::auto_update(&env, &ignoring).await.is_empty());
}

#[test]
fn auto_update_runs_only_when_asked_to() {
    let due = |check: bool, auto: bool, minutes: Option<u64>| {
        let wanted =
            json!({ "checkEnabled": check, "autoUpdate": auto, "checkIntervalMinutes": 720 });
        let since = minutes.map(|m| std::time::Duration::from_secs(m * 60));
        updates::auto_update_due(&wanted, since)
    };
    assert!(due(true, true, None) && due(true, true, Some(720)));
    assert!(!due(true, true, Some(719)) && !due(true, false, None) && !due(false, true, None));
}

#[test]
fn account_launch_matches_resolve_provider_account_env_by_id() {
    let home = std::env::temp_dir().join(format!("frogg-launch-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let config = json!({ "providerAccounts": {
        "claude": { "accounts": [{ "id": "c1", "provider": "claude", "configDir": "/acct/claude" }] },
        "codex": { "enabled": false, "accounts": [{ "id": "x1", "provider": "codex", "configDir": "/acct/codex" }] },
        "pi": { "accounts": [{ "id": "p1", "provider": "pi", "configDir": "/acct/pi" }] },
    }});
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let launch = |id: &str| account_launch(&home, Path::new("/home/u"), id);

    let claude = launch("c1").unwrap();
    assert_eq!(claude.command, "claude");
    assert_eq!(
        claude.env,
        [("CLAUDE_CONFIG_DIR".to_string(), "/acct/claude".to_string())]
    );
    // The default account signs in even while the provider's accounts are off.
    let codex = launch("default:codex").unwrap();
    assert_eq!(codex.args, ["login"]);
    assert!(codex.env.is_empty());
    for id in ["nope", "default:", "default:nope", "x1", "p1"] {
        assert_eq!(launch(id), None, "{id}");
    }
    std::fs::remove_dir_all(&home).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn account_changes_keep_the_terminal_commands_current() {
    let d = Dirs::new();
    let bin = d.user.join(".local/bin");
    let id = create(&d, "work").await;
    let script = std::fs::read_to_string(bin.join("claude-work")).unwrap();
    let dir = d.user.join(".claude-work");
    assert!(script.contains(&format!("CLAUDE_CONFIG_DIR='{}'", dir.display())));
    d.ok(
        json!({ "type": "provider.account.rename.request", "requestId": "r",
        "accountId": id, "name": "DayJob" }),
    )
    .await;
    assert!(!bin.join("claude-work").exists());
    assert!(bin.join("claude-dayjob").exists());
    std::fs::remove_file(bin.join("claude-dayjob")).unwrap();
    sync_account_aliases(&d.home, &d.user);
    assert!(bin.join("claude-dayjob").exists());
    d.ok(json!({ "type": "provider.account.delete.request", "requestId": "d", "accountId": id }))
        .await;
    assert!(!bin.join("claude-dayjob").exists());
}

#[tokio::test]
async fn account_system_prompt_resolves_like_system_prompt_for() {
    let d = Dirs::new();
    d.ok(
        json!({ "type": "provider.account.set_preferences.request", "requestId": "r",
        "accountId": "default:claude", "preferences": { "systemPrompt": "Be terse." } }),
    )
    .await;
    let get = |id: Option<Option<String>>| account_system_prompt(&d.home, &d.user, "claude", id);
    assert_eq!(get(Some(None)).as_deref(), Some("Be terse."));
    assert_eq!(
        get(Some(Some("default:claude".into()))).as_deref(),
        Some("Be terse.")
    );
    // No active account set: nothing.
    assert_eq!(get(None), None);
    assert_eq!(get(Some(Some("missing".into()))), None);
    assert_eq!(
        account_system_prompt(
            &d.home,
            &d.user,
            "codex",
            Some(Some("default:claude".into()))
        ),
        None
    );
}

#[test]
fn system_prompt_parts_join_in_order() {
    assert_eq!(
        crate::agents::join_system_prompt_parts(&[" daemon ", "", "  ", "account", "connectors\n"]),
        "daemon\n\naccount\n\nconnectors"
    );
}

#[test]
fn an_account_that_cannot_be_used_is_an_error() {
    let d = Dirs::new();
    let write = |enabled: bool| {
        let config = json!({ "providerAccounts": { "copilot": { "enabled": enabled,
            "activeAccountId": "work", "accounts": [{ "id": "work", "name": "Work",
                "provider": "copilot", "configDir": "/acc/work" }] } } });
        std::fs::write(d.home.join("config.json"), config.to_string()).unwrap();
    };
    let get = |provider: &str, id| account_env(Some(&d.home), provider, &id);
    let some = |id: &str| Some(Some(id.to_string()));
    let work = vec![("COPILOT_CONFIG_DIR".to_string(), "/acc/work".to_string())];
    write(true);
    assert_eq!(get("copilot", None), Ok(work.clone()));
    assert_eq!(get("copilot", some("work")), Ok(work));
    assert_eq!(get("copilot", Some(None)), Ok(vec![]));
    assert_eq!(get("copilot", some("default:copilot")), Ok(vec![]));
    assert!(get("copilot", some("gone")).is_err());
    assert!(get("pi", some("work")).is_err());
    assert_eq!(get("pi", None), Ok(vec![]));
    assert_eq!(get("my-acp", None), Ok(vec![]));
    write(false);
    assert_eq!(get("copilot", None), Ok(vec![]));
    assert!(get("copilot", some("work")).is_err());
}

#[tokio::test]
async fn hidden_accounts_stay_out_of_lists_defaults_and_moves() {
    let d = Dirs::new();
    let site = create(&d, "site").await;
    let work = create(&d, "work").await;
    let names = |p: &Value| -> Vec<String> {
        let all = p["accounts"].as_array().unwrap().iter();
        all.filter(|a| a["provider"] == "claude")
            .map(|a| a["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let hide = |id: &str| {
        json!({ "type": "provider.account.set_preferences.request", "requestId": "p",
            "accountId": id, "preferences": { "hidden": true } })
    };
    let p = d.ok(hide(&site)).await;
    assert_eq!(names(&p), ["default", "work"]);
    // It was the active account; new sessions must not start on it.
    assert!(p["activeAccountIds"]["claude"].is_null());

    let list = json!({ "type": "provider.account.list.request", "requestId": "l" });
    assert_eq!(names(&d.ok(list.clone()).await), ["default", "work"]);
    let mut all = list;
    all["includeHidden"] = json!(true);
    let p = d.ok(all).await;
    assert_eq!(names(&p), ["default", "site", "work"]);
    assert_eq!(
        account(&p, "site")["preferences"],
        json!({ "hidden": true })
    );

    // Sessions still run on it.
    let env = account_env(Some(&d.home), "claude", &Some(Some(site.clone())));
    assert!(env.is_ok_and(|e| e.iter().any(|(_, v)| v.ends_with(".claude-site"))));

    let change = |from: &str, to: Option<&str>| {
        check_account_change(&d.home, &d.user, "claude", Some(Some(from)), to)
    };
    assert!(change(&site, Some(&work)).is_err());
    assert!(change(&site, None).is_err());
    assert!(change(&work, Some(&site)).is_err());
    assert!(change(&site, Some(&site)).is_ok());
    assert!(change(&work, None).is_ok());

    let active = |id: &str| {
        json!({ "type": "provider.account.set_active.request", "requestId": "a",
            "provider": "claude", "accountId": id })
    };
    let (reply, _) = d.rpc(active(&site)).await;
    assert!(reply["payload"]["error"].is_string());
    d.ok(active(&work)).await;
    let p = d
        .ok(
            json!({ "type": "provider.account.delete.request", "requestId": "d",
            "accountId": work }),
        )
        .await;
    assert!(p["activeAccountIds"]["claude"].is_null());
    let (reply, _) = d.rpc(hide("default:claude")).await;
    assert!(reply["payload"]["error"].is_string());
}

#[tokio::test]
async fn google_accounts_keep_their_sign_ins_apart() {
    let d = Dirs::new();
    let token = ".gemini/antigravity-cli/antigravity-oauth-token-unified";
    let sign_in = |home: &Path| {
        std::fs::create_dir_all(home.join(token).parent().unwrap()).unwrap();
        std::fs::write(home.join(token), "{}").unwrap();
    };
    std::fs::write(
        d.home.join("config.json"),
        json!({ "providerAccounts": { "antigravity": { "enabled": true }, "gemini": { "enabled": true } } })
            .to_string(),
    )
    .unwrap();
    let mut dirs = Vec::new();
    for provider in ["antigravity", "gemini"] {
        let p = d
            .ok(
                json!({ "type": "provider.account.create.request", "requestId": "c",
                "provider": provider, "name": "work" }),
            )
            .await;
        let list = p["accounts"].as_array().unwrap().clone();
        let a = list
            .iter()
            .find(|a| a["provider"] == provider && a["name"] == "work");
        dirs.push(a.unwrap()["configDir"].as_str().unwrap().to_owned());
    }
    assert_ne!(dirs[0], dirs[1]);
    let signed_in = || async {
        let p = d
            .ok(json!({ "type": "provider.account.list.request", "requestId": "l" }))
            .await;
        let of = |id_default: bool| {
            p["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| {
                    a["provider"] == "antigravity"
                        && (a["id"] == "default:antigravity") == id_default
                })
                .unwrap()["authenticated"]
                == true
        };
        let snap =
            crate::agents::accounts::snapshot_accounts(&d.home, &d.user, "antigravity").unwrap();
        assert_eq!(snap["accounts"][0]["authenticated"], of(true));
        (of(true), of(false))
    };
    assert_eq!(signed_in().await, (false, false));
    sign_in(&d.user);
    assert_eq!(signed_in().await, (true, false));
    sign_in(Path::new(&dirs[0]));
    assert_eq!(signed_in().await, (true, true));
    d.ok(
        json!({ "type": "provider.account.sign_out.request", "requestId": "o",
        "accountId": "default:antigravity" }),
    )
    .await;
    assert_eq!(signed_in().await, (false, true));
}

/// Adding Antigravity goes on to its sign-in, with "Multiple accounts" still off.
#[tokio::test]
async fn a_provider_with_accounts_off_can_still_be_signed_in() {
    let d = Dirs::new();
    let list = |provider: Option<&str>| json!({ "type": "provider.account.list.request", "requestId": "l", "provider": provider });
    let p = d.ok(list(Some("antigravity"))).await;
    assert_eq!(p["accounts"].as_array().unwrap().len(), 1);
    let account = &p["accounts"][0];
    assert_eq!(account["id"], "default:antigravity");
    assert_eq!(account["authenticated"], false);
    // The sign-in terminal starts there.
    assert!(Path::new(account["configDir"].as_str().unwrap()).is_dir());
    let token = d
        .user
        .join(".gemini/antigravity-cli/antigravity-oauth-token-unified");
    std::fs::create_dir_all(token.parent().unwrap()).unwrap();
    std::fs::write(token, "{}").unwrap();
    let p = d.ok(list(Some("antigravity"))).await;
    assert_eq!(p["accounts"][0]["authenticated"], true);
    // The accounts page asks about no provider, and does not list it.
    let p = d.ok(list(None)).await;
    let all = p["accounts"].as_array().unwrap();
    assert!(all.iter().all(|a| a["provider"] != "antigravity"));
}
