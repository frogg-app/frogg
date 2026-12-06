//! Read-only check against a real daemon: hello, fetch_agents, fetch_workspaces, fetch_agent.
//! `cargo run --example daemon_smoke -- [host:port]` (default 127.0.0.1:9999, local token).

use frogg_discord::config::{normalize_daemon_url, Settings, SidecarConfig};
use frogg_discord::daemon::Daemon;

#[tokio::main]
async fn main() {
    let mut cfg = SidecarConfig::default();
    cfg.daemon.url = std::env::args().nth(1);
    let s = Settings::resolve(&cfg);
    let url = normalize_daemon_url(&s.daemon_url);
    let d = Daemon::connect(
        &url,
        s.daemon_credential.as_deref(),
        "discord sidecar smoke",
    )
    .await
    .expect("connect");
    println!("server_id: {:?}", d.server_id);
    let agents = d.fetch_agents().await.expect("fetch_agents");
    let triage = agents
        .iter()
        .filter(|a| frogg_discord::agents::is_triage(a))
        .count();
    println!("agents: {} ({} triage)", agents.len(), triage);
    let ws = d.fetch_workspaces().await.expect("fetch_workspaces");
    println!("workspaces: {}", ws.len());
    if let Some(id) = agents.first().and_then(|a| a["id"].as_str()) {
        let a = d.fetch_agent(id).await.expect("fetch_agent");
        println!(
            "fetch_agent {id}: status {:?}",
            a.and_then(|a| a["status"].as_str().map(str::to_owned))
        );
    }
}
