// frogg-discord-listener: holds a Discord Gateway connection for the frogg.discord plugin and runs a
// command (default `node scripts/discord/discord.mjs dispatch`) when watched channels get new posts,
// joined threads get replies, the bot is @mentioned, or someone answers a `reply --ask` (a button
// click, acked here, or a react on a bot message). Posts and replies are debounced; mentions and answer clicks run at once. One command runs at a time; hits during a run queue one more run. Messages triage
// will see get a 👀 react on receipt, before the debounce.

mod attest;
mod config;
mod debounce;
mod filter;
mod gateway;
mod interaction;
mod mentions;
mod rest;

use debounce::{Batch, Debouncer};
use std::collections::HashMap;
use std::process::ExitCode;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("discord-listener: {}", format!($($t)*)) };
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args = match config::parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let cfg = match config::load(args) {
        Ok(c) => c,
        Err(e) => {
            log!("{e}");
            return ExitCode::from(2);
        }
    };
    log!(
        "watching {} channel(s) for {} allowed user(s); debounce {}s; runs `{}`{}",
        cfg.channels.len(),
        cfg.allowed.len(),
        cfg.debounce.as_secs_f64(),
        cfg.command.join(" "),
        cfg.cwd
            .as_ref()
            .map(|c| format!(" in {}", c.display()))
            .unwrap_or_default()
    );
    if cfg.allowed.is_empty() {
        log!("allowedUserIds is empty: nothing will fire");
    }

    attest::init(cfg.home.clone());
    // Frogg @mentions for users with a verified Discord ID, posted in the first watched channel.
    if let (Some(home), Some(channel)) = (cfg.home.clone(), cfg.channels.iter().min().cloned()) {
        tokio::spawn(mentions::run(home, cfg.token.clone(), channel));
    }
    let (hit_tx, mut hit_rx) = mpsc::unbounded_channel();
    let mut gw = tokio::spawn(gateway::run(
        cfg.token.clone(),
        filter::Filter::new(&cfg),
        hit_tx,
    ));
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<()>();
    let mut deb = Debouncer::new(cfg.debounce, cfg.max_wait);
    let mut running = false;
    // Burst -> (channel, message) holding its 👀, so the next message in the burst can take it over.
    let mut eyes_on: HashMap<String, (String, String)> = HashMap::new();

    let stdin_eof = async {
        if !cfg.exit_on_stdin_eof {
            return std::future::pending().await;
        }
        let mut buf = [0u8; 256];
        let mut stdin = tokio::io::stdin();
        while matches!(stdin.read(&mut buf).await, Ok(n) if n > 0) {}
    };
    tokio::pin!(stdin_eof);
    let far = Instant::now() + Duration::from_secs(86400 * 365);

    loop {
        let due = deb.due().map(Instant::from_std).unwrap_or(far);
        tokio::select! {
            Some(hit) = hit_rx.recv() => {
                log!("{} in {} ({})", hit.trigger.as_str(), hit.channel_id, hit.message_id);
                if hit.triaged {
                    // 👀 on receipt, ahead of the debounce, so the author sees it was seen. It moves
                    // to the latest message of a burst, where triage will put its status.
                    let (c, m) = (hit.channel_id.clone(), hit.message_id.clone());
                    let prev = eyes_on.insert(hit.burst.clone(), (c.clone(), m.clone()));
                    tokio::spawn(rest::react_eyes(cfg.token.clone(), c, m, prev));
                }
                deb.push(hit, std::time::Instant::now());
            }
            _ = tokio::time::sleep_until(due), if !running && deb.due().is_some() => {
                if let Some(batch) = deb.take(std::time::Instant::now()) {
                    running = true;
                    spawn_command(&cfg, batch, done_tx.clone());
                }
            }
            Some(()) = done_rx.recv() => running = false,
            res = &mut gw => {
                let msg = res.unwrap_or_else(|e| format!("gateway task failed: {e}"));
                log!("stopping: {msg}");
                return ExitCode::from(3);
            }
            _ = &mut stdin_eof => { log!("stdin closed; stopping"); return ExitCode::SUCCESS; }
            _ = tokio::signal::ctrl_c() => { log!("interrupted; stopping"); return ExitCode::SUCCESS; }
        }
    }
}

fn spawn_command(cfg: &config::Config, batch: Batch, done: mpsc::UnboundedSender<()>) {
    let mut cmd = tokio::process::Command::new(&cfg.command[0]);
    cmd.args(&cfg.command[1..])
        .stdin(std::process::Stdio::null())
        .env("FROGG_DISCORD_TRIGGER", batch.trigger.as_str())
        .env("FROGG_DISCORD_CHANNEL_IDS", join(&batch, |h| &h.channel_id))
        .env("FROGG_DISCORD_MESSAGE_IDS", join(&batch, |h| &h.message_id));
    if let Some(cwd) = &cfg.cwd {
        cmd.current_dir(cwd);
    }
    let limit = cfg.command_timeout;
    let n = batch.hits.len();
    let trigger = batch.trigger.as_str();
    tokio::spawn(async move {
        let started = Instant::now();
        match cmd.spawn() {
            Err(e) => log!("run failed: {e}"),
            Ok(mut child) => match tokio::time::timeout(limit, child.wait()).await {
                Ok(Ok(s)) => log!(
                    "ran for {trigger} x{n}: {s} in {:.1}s",
                    started.elapsed().as_secs_f64()
                ),
                Ok(Err(e)) => log!("run failed: {e}"),
                Err(_) => {
                    let _ = child.kill().await;
                    log!("run killed after {}s", limit.as_secs());
                }
            },
        }
        let _ = done.send(());
    });
}

fn join(b: &Batch, f: impl Fn(&filter::Hit) -> &String) -> String {
    let mut v: Vec<&str> = b.hits.iter().map(|h| f(h).as_str()).collect();
    v.dedup();
    v.join(",")
}
