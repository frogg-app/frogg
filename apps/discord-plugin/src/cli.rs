//! Command line: discord.mjs's verbs plus `serve`.

use crate::args::take_flag;
use crate::config::{config_path, default_state_dir, lane_dir, PluginConfig, Settings, LANE_ENV};
use crate::ctx::Ctx;
use crate::state::Store;

pub const USAGE: &str = "\
frogg-discord: Discord triage for #frogg-app. Read posts, reply in per-message threads, track what's handled.

  serve [--listen ADDR] [--offline] [--exit-on-stdin-eof]
                                          the long-lived plugin: holds a Discord gateway session and routes
                                          each post, reply, ask click and thread close as it happens (one
                                          catch-up from the cursor on connect), plus a local web UI (default 127.0.0.1:7464) for
                                          the token, channel, allowlist, agent settings and daemon pairing.
                                          --offline serves the UI only. --exit-on-stdin-eof exits when
                                          stdin closes, so a supervising host never leaves it orphaned.
                                          Exit 2: bad arguments or the UI address can't be bound (don't
                                          restart until settings change); 1: other failure
  dispatch [--dry-run]                    catch up by hand: read from the cursor and route; a thread reply or answer click goes to the agent
                                          that owns the thread (steered if busy, woken if idle or archived);
                                          new posts, and threads with no live owner, get a new agent
  triage <phase|say|done|ask|skip|hold|read> [--item id]
                                          agent-facing: acts on the caller's current item
                                          (scripts/discord/triage wraps this). say/done/ask take --card K,
                                          --plain, --title T, --field Name=value, --session [Label=]id,
                                          --image PATH; ask takes \"A|B|!C\" (or --ask) and --multi
  pull [--all] [--limit N] [--start]      recovery view: open posts, then undelivered thread replies, as JSON lines
  thread <msgId>                          messages in the thread hanging off <msgId>
  reply <msgId> [--title T] [--done id] [--ask \"A|B|!C\"] [--multi] [--status id]
        [--card done|progress|needs|error] [--field N=v]... [--image PATH]... [--session [L=]id]... <text|->
                                          reply in <msgId>'s thread (created as T if missing); \"-\" reads stdin
  react <msgId> <eyes|queued|thinking|reading|investigating|working|writing|done|error|clear> [--in <rootId>]
                                          set the bot's single status react; writing also shows typing
  mark <msgId> <done|skip|in-progress|needs-user> [note]
  close <msgId>                           archive <msgId>'s thread (and its idle agent)
  ack [msgId]                             close the caller's open posts (by hand: also move the cursor)
  status                                  cursor + ledger
  link [agentId]                          https://frogg.app/open/h/<serverId>/agent/<id> for a session
  config                                  the resolved settings (token redacted)

Env: DISCORD_BOT_TOKEN, DISCORD_CHANNEL_ID, FROGG_DISCORD_STATE_DIR (default $FROGG_HOME/discord-triage),
FROGG_DISCORD_CONFIG (default <state dir>/plugin.json), FROGG_DISCORD_SETTINGS (plugin settings),
FROGG_DISCORD_REPO, FROGG_LISTEN, FROGG_PASSWORD, FROGG_HOME, FROGG_SERVER_ID, FROGG_AGENT_ID.";

pub fn context() -> Ctx {
    let dir = default_state_dir();
    let cfg = PluginConfig::load(&config_path(&dir)).unwrap_or_else(|e| {
        eprintln!("config: {e}");
        PluginConfig::default()
    });
    let settings = Settings::resolve(&cfg);
    let (settings, dir) = narrow_to_lane(settings, dir, std::env::var(LANE_ENV).ok().as_deref());
    Ctx::new(
        settings,
        Store::new(dir),
        std::env::var("FROGG_AGENT_ID").ok(),
    )
}

/// A triage agent's calls act in the lane (channel) it was spawned for: that server's bot, the
/// channel, its project's repo and the lane's own state. Unknown or primary lanes: unchanged.
pub fn narrow_to_lane(
    settings: Settings,
    dir: std::path::PathBuf,
    lane: Option<&str>,
) -> (Settings, std::path::PathBuf) {
    match lane.and_then(|c| settings.lane(c)).cloned() {
        Some(l) => (settings.for_lane(&l), lane_dir(&dir, &l)),
        None => (settings, dir),
    }
}

pub async fn run(args: Vec<String>) -> i32 {
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    let rest = rest.to_vec();
    if cmd == "serve" {
        let mut rest = rest;
        let listen = take_flag(&mut rest, "--listen");
        let offline = crate::args::take_switch(&mut rest, "--offline");
        if crate::args::take_switch(&mut rest, "--exit-on-stdin-eof") {
            tokio::spawn(crate::serve::exit_on_stdin_eof());
        }
        if !rest.is_empty() {
            eprintln!("serve: unexpected {rest:?}\n{USAGE}");
            return 2;
        }
        let dir = default_state_dir();
        let app = crate::serve::App::new(dir.clone(), config_path(&dir));
        return match crate::serve::serve(app, listen, offline).await {
            Ok(()) => 0,
            Err(crate::serve::ServeError::Config(e)) => {
                eprintln!("{e}");
                2
            }
            Err(crate::serve::ServeError::Other(e)) => {
                eprintln!("{e}");
                1
            }
        };
    }
    let ctx = context();
    match exec(&ctx, cmd, rest).await {
        Ok(true) => 0,
        Ok(false) => {
            eprintln!("{USAGE}");
            2
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Runs one verb; `Ok(false)` for an unknown one.
pub async fn exec(ctx: &Ctx, cmd: &str, mut rest: Vec<String>) -> Result<bool, String> {
    let arg = |i: usize| rest.get(i).cloned().unwrap_or_default();
    match cmd {
        "triage" => ctx.triage(rest).await?,
        "pull" => ctx.pull(rest).await?,
        "thread" => ctx.thread(&arg(0)).await?,
        "reply" => {
            let o = ctx.parse_reply_args(rest)?;
            ctx.reply(o).await?;
        }
        "typing" => ctx.typing_loop(&arg(0)).await,
        "react" => {
            let root = take_flag(&mut rest, "--in");
            let (id, kind) = (
                rest.first().cloned().unwrap_or_default(),
                rest.get(1).cloned().unwrap_or_default(),
            );
            ctx.react(&id, &kind, root).await?
        }
        "mark" => {
            let note = Some(rest.iter().skip(2).cloned().collect::<Vec<_>>().join(" "))
                .filter(|n| !n.is_empty());
            ctx.mark(&arg(0), &arg(1), note)?
        }
        "ack" => ctx.ack(rest.first().map(String::as_str))?,
        "close" => ctx.close(&arg(0)).await?,
        "status" => ctx.status()?,
        "link" => ctx.println(ctx.session_link(rest.first().map(String::as_str))?),
        "dispatch" => {
            ctx.dispatch(rest.iter().any(|a| a == "--dry-run")).await?;
        }
        "config" => {
            let s = &ctx.settings;
            ctx.println(
                serde_json::to_string_pretty(&serde_json::json!({
                    "botToken": if s.token.is_some() { "set" } else { "missing" },
                    "channelId": s.channel_id,
                    "allowedUserIds": s.allowed,
                    "repo": s.repo,
                    "daemonUrl": s.daemon_url,
                    "daemonCredential": if s.daemon_credential.is_some() { "set" } else { "none" },
                    "serverId": s.server_id,
                    "providerAccountId": s.provider_account_id(),
                    "stateDir": ctx.store.dir,
                    "uiListen": s.ui_listen,
                    "repoRefresh": s.repo_refresh,
                }))
                .unwrap(),
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}
