# frogg-discord-listener

Discord Gateway listener owned by the `frogg.discord` plugin. It holds one Gateway connection and
runs a command when something needs triage, replacing polling. Cross-platform (Windows, macOS,
Linux); rustls with bundled roots, so no OpenSSL or system cert store.

## Fires on

| Event        | Condition                                                                                         | Timing    |
| ------------ | ------------------------------------------------------------------------------------------------- | --------- |
| New post     | Top-level message in `channelId` or `listenChannelIds` (not a reply to another person)            | Debounced |
| Thread reply | Message in a thread the bot created, joined or posted in, or any thread under a watched channel   | Debounced |
| Answer click | An `ask:<i>` button click on a `reply --ask` ask, or a react on a bot message in triage's threads | Immediate |
| Mention      | The bot @mentioned anywhere in `guildId`                                                          | Immediate |

Only messages from `allowedUserIds` count (empty means nobody, as in the plugin). Bots, webhooks,
system messages and other servers are ignored. Debounce: each post or reply pushes the run out by
`listenerDebounceSeconds` (default 20), capped at 90 seconds after the first. One command runs at
a time; hits during a run queue one more. A run is killed after 10 minutes.

On receipt, before the debounce, the listener reacts 👀 on any message triage will see (posts,
thread replies, and mentions in the triage channel or its threads), so the author sees at once that
it was seen. `discord.mjs` replaces it with 🤔 / ✅ as the agent works. Mentions elsewhere get no react.
A burst (one author's posts in a row, or replies in one thread) carries one 👀, on its latest message:
each new message takes it over from the previous one.

## Ask buttons

`reply --ask` posts one button per option with custom_id `ask:<i>`. Clicks arrive as
`INTERACTION_CREATE` (no intent needed) and are acked within Discord's 3 seconds:

- From `allowedUserIds`: `UPDATE_MESSAGE` disables every ask button, turns the picked one green (no
  emoji), and rewrites its custom_id to `ask:<i>:<username>`. That edit is the record: `discord.mjs`
  reads the picked button off the message. Then triage wakes as for a `reaction`.
- From anyone else: a private note, and the ask stays open.

## Command

Default `node scripts/discord/discord.mjs dispatch`, run in `listenerCwd` (or `--cwd`), no shell.
The command gets `FROGG_DISCORD_TRIGGER` (`post`, `thread`, `reaction` or `mention`), `FROGG_DISCORD_CHANNEL_IDS`
and `FROGG_DISCORD_MESSAGE_IDS`. `dispatch` re-checks Discord and skips when a triage agent is
already running (a `mention` or `reaction` steers that agent instead), so extra runs are cheap. It only looks at the triage channel and its tracked
threads, so a mention elsewhere wakes it but triage won't see that message yet.

## Running

```
frogg-discord-listener [--settings FILE] [--cwd DIR] [--debounce SECS] [--exit-on-stdin-eof] [-- COMMAND...]
```

- Token: `DISCORD_BOT_TOKEN`, else `botToken` in the settings file. Never logged.
- Settings: `--settings`, `FROGG_DISCORD_SETTINGS`, else
  `$FROGG_HOME|~/.frogg|~/.frogg-beta/plugins/data/frogg.discord/settings.json`.
- Exit codes: 2 bad config, 3 Discord refused the session (bad token, intents). The plugin does
  not restart on these until settings change; anything else restarts with backoff.
- Intents: Guilds, Guild Messages, Message Content. If Message Content isn't enabled for the bot
  (close 4014) it reconnects without it; mentions and ids still work.
- Reconnects: resumes on drops, zombie heartbeats and op 7; re-identifies on invalid session,
  4007 and 4009; backoff up to 60 seconds.

The `frogg.discord` plugin starts it when **Run the triage listener** is on, passing the token in
the environment and its settings in `listener.json` in the plugin data dir, and stops it with the
Discord connection. `--exit-on-stdin-eof` makes it exit if the host dies.

## Why tokio-tungstenite, not twilight

The listener needs a handful of opcodes and three event types. tokio-tungstenite and serde_json
are already in `apps/daemon-rs`, keep the binary small, and cross-compile cleanly. twilight-gateway
would add its model crates, a second TLS/zlib setup and a larger update surface for no gain here.

## Develop

`cargo test` (filter, debounce, config, REST and close-code tests). `cargo test -- --ignored live_eyes`
with `DISCORD_BOT_TOKEN`, `LIVE_CHANNEL` and `LIVE_MESSAGE` adds a real 👀. `cargo run -- --settings FILE -- echo fired`
connects for real.
