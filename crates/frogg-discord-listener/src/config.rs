// Settings: the frogg.discord plugin's settings.json plus listener flags. Pure parsing lives here so
// it can be tested; reading files and the environment happens in `load`.

use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DEFAULT_COMMAND: &[&str] = &["node", "scripts/discord/discord.mjs", "dispatch"];
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_secs(20);
pub const DEFAULT_MAX_WAIT: Duration = Duration::from_secs(90);
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct Config {
    pub token: String,
    /// Only messages from this guild count (the plugin binds to one server). None: any guild.
    pub guild_id: Option<String>,
    /// Channels whose new top-level posts fire (debounced). Threads under them count as replies.
    pub channels: HashSet<String>,
    /// Discord users whose messages fire. Empty denies everyone, as in the plugin.
    pub allowed: HashSet<String>,
    pub command: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub debounce: Duration,
    pub max_wait: Duration,
    pub command_timeout: Duration,
    pub exit_on_stdin_eof: bool,
    /// The Frogg home the settings came from (`<home>/plugins/data/frogg.discord/…`), where
    /// identity attestations go. None: attestations are off.
    pub home: Option<PathBuf>,
}

/// Splits a comma/space/semicolon/newline list and keeps valid snowflakes (also unwraps <@id>, <#id>).
pub fn parse_ids(v: Option<&Value>) -> HashSet<String> {
    let Some(s) = v.and_then(Value::as_str) else {
        return HashSet::new();
    };
    s.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .map(|p| {
            p.trim()
                .trim_start_matches("<@!")
                .trim_start_matches("<@")
                .trim_start_matches("<#")
                .trim_end_matches('>')
        })
        .filter(|p| (17..=20).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}

/// Splits a command line on whitespace, honouring double quotes. Good enough for a configured
/// command; no shell is involved, so nothing is expanded.
pub fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

fn str_of<'a>(s: &'a Value, k: &str) -> Option<&'a str> {
    s.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn secs(s: &Value, k: &str) -> Option<Duration> {
    let v = s.get(k)?;
    let n = v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())?;
    (n >= 0.0).then(|| Duration::from_secs_f64(n))
}

#[derive(Debug, Default)]
pub struct Args {
    pub settings: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub debounce: Option<Duration>,
    pub command: Vec<String>,
    pub exit_on_stdin_eof: bool,
}

pub const USAGE: &str = "usage: frogg-discord-listener [--settings FILE] [--cwd DIR] [--debounce SECS] \
[--exit-on-stdin-eof] [-- COMMAND ARGS...]
  Token: DISCORD_BOT_TOKEN, else botToken in the frogg.discord settings.json.
  Settings: --settings, FROGG_DISCORD_SETTINGS, else <FROGG_HOME or ~/.frogg>/plugins/data/frogg.discord/settings.json
  (falls back to ~/.frogg-beta). Keys read: botToken, guildId, channelId, allowedUserIds, listenChannelIds,
  listenerCommand, listenerCwd, listenerDebounceSeconds, listenerMaxWaitSeconds.";

pub fn parse_args(argv: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.into_iter();
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--settings" => a.settings = Some(val("--settings")?.into()),
            "--cwd" => a.cwd = Some(val("--cwd")?.into()),
            "--debounce" => {
                let v = val("--debounce")?;
                let n: f64 = v.parse().map_err(|_| format!("bad --debounce {v}"))?;
                a.debounce = Some(Duration::from_secs_f64(n.max(0.0)));
            }
            "--exit-on-stdin-eof" => a.exit_on_stdin_eof = true,
            "--" => {
                a.command = it.collect();
                break;
            }
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(a)
}

/// Builds the config from parsed settings JSON, CLI args and an env token. Pure.
pub fn build(settings: &Value, args: Args, env_token: Option<String>) -> Result<Config, String> {
    let token = env_token
        .filter(|t| !t.trim().is_empty())
        .or_else(|| str_of(settings, "botToken").map(str::to_owned))
        .ok_or("no bot token: set DISCORD_BOT_TOKEN or botToken in the frogg.discord settings")?;
    let mut channels = parse_ids(settings.get("listenChannelIds"));
    channels.extend(parse_ids(settings.get("channelId")));
    if channels.is_empty() {
        return Err(
            "no channel: set channelId (or listenChannelIds) in the frogg.discord settings".into(),
        );
    }
    let command = if !args.command.is_empty() {
        args.command
    } else if let Some(c) = str_of(settings, "listenerCommand") {
        split_command(c)
    } else {
        DEFAULT_COMMAND.iter().map(|s| s.to_string()).collect()
    };
    let debounce = args
        .debounce
        .or_else(|| secs(settings, "listenerDebounceSeconds"))
        .unwrap_or(DEFAULT_DEBOUNCE);
    let max_wait = secs(settings, "listenerMaxWaitSeconds")
        .unwrap_or(DEFAULT_MAX_WAIT)
        .max(debounce);
    Ok(Config {
        token: token.trim().to_owned(),
        guild_id: str_of(settings, "guildId").map(str::to_owned),
        channels,
        allowed: parse_ids(settings.get("allowedUserIds")),
        command,
        cwd: args
            .cwd
            .or_else(|| str_of(settings, "listenerCwd").map(PathBuf::from)),
        debounce,
        max_wait,
        command_timeout: DEFAULT_COMMAND_TIMEOUT,
        exit_on_stdin_eof: args.exit_on_stdin_eof,
        home: None,
    })
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn settings_candidates() -> Vec<PathBuf> {
    let rel = Path::new("plugins/data/frogg.discord/settings.json");
    let mut c = Vec::new();
    if let Some(h) = std::env::var_os("FROGG_HOME") {
        c.push(PathBuf::from(h).join(rel));
    }
    if let Some(h) = home() {
        c.push(h.join(".frogg").join(rel));
        c.push(h.join(".frogg-beta").join(rel));
    }
    c
}

pub fn load(args: Args) -> Result<Config, String> {
    let path = args
        .settings
        .clone()
        .or_else(|| std::env::var_os("FROGG_DISCORD_SETTINGS").map(PathBuf::from))
        .or_else(|| settings_candidates().into_iter().find(|p| p.is_file()));
    let settings = match &path {
        Some(p) => {
            let raw =
                std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
            serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", p.display()))?
        }
        None => Value::Object(Default::default()),
    };
    let mut cfg = build(&settings, args, std::env::var("DISCORD_BOT_TOKEN").ok())?;
    // <home>/plugins/data/frogg.discord/settings.json → <home>; else FROGG_HOME.
    cfg.home = path
        .as_deref()
        .filter(|p| p.ends_with("plugins/data/frogg.discord/settings.json"))
        .and_then(|p| p.ancestors().nth(4))
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("FROGG_HOME").map(PathBuf::from));
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_parse_like_the_plugin() {
        let ids = parse_ids(Some(&json!(
            "1210919926731116574, <@134506741583839232>;bad 12"
        )));
        assert_eq!(ids.len(), 2);
        assert!(ids.contains("134506741583839232"));
        assert!(parse_ids(Some(&json!(5))).is_empty());
    }

    #[test]
    fn command_split_honours_quotes() {
        assert_eq!(
            split_command(r#"node "a b.mjs"  dispatch"#),
            vec!["node", "a b.mjs", "dispatch"]
        );
        assert_eq!(split_command(r#"x """#), vec!["x", ""]);
    }

    #[test]
    fn build_defaults_and_precedence() {
        let s = json!({"botToken": " t ", "channelId": "1544712881411461131", "allowedUserIds": "",
                       "listenerCommand": "systemctl --user start x.service", "listenerDebounceSeconds": "5"});
        let c = build(&s, Args::default(), None).unwrap();
        assert_eq!(c.token, "t");
        assert_eq!(c.command, vec!["systemctl", "--user", "start", "x.service"]);
        assert_eq!(c.debounce, Duration::from_secs(5));
        assert_eq!(c.max_wait, DEFAULT_MAX_WAIT);
        assert!(c.allowed.is_empty());

        let args = Args {
            command: vec!["echo".into()],
            debounce: Some(Duration::ZERO),
            ..Default::default()
        };
        let c = build(&s, args, Some("env".into())).unwrap();
        assert_eq!(c.token, "env");
        assert_eq!(c.command, vec!["echo"]);
        assert_eq!(c.debounce, Duration::ZERO);
    }

    #[test]
    fn build_requires_token_and_channel() {
        assert!(build(
            &json!({"channelId": "1544712881411461131"}),
            Args::default(),
            None
        )
        .is_err());
        assert!(build(&json!({"botToken": "t"}), Args::default(), None).is_err());
    }

    #[test]
    fn args_parse() {
        let a = parse_args(["--cwd", "/r", "--debounce", "3", "--", "node", "x"].map(String::from))
            .unwrap();
        assert_eq!(a.cwd.unwrap(), PathBuf::from("/r"));
        assert_eq!(a.command, vec!["node", "x"]);
        assert!(parse_args(["--nope".to_string()]).is_err());
    }
}
