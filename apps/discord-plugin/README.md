# frogg-discord (frogg-discord plugin)

One binary that replaces `scripts/discord/discord.mjs`, its systemd timer, and the backend behind
`scripts/discord/triage`. It is event-driven: it holds a Discord gateway session and routes each
message as it arrives. Nothing runs on an interval. It is a Frogg client: it talks to the daemon over the WebSocket
protocol in `packages/protocol` (which the Node daemon and `apps/daemon-rs` both speak), so it runs
against either. Builds on Linux, macOS and Windows (rustls with bundled roots; no OpenSSL).

## What it does

- **Routing**: a thread reply or an ask click goes to the agent that owns the thread: steered into
  its turn if it is working, a new turn if idle, resumed if archived. New posts, and threads with no
  live owner, get a new triage agent (`createAgent` with `labels.role=discord-triage`,
  `providerAccountId`, `modeId`, and the shared "Discord triage" `workspaceId`). State commits only
  after delivery. Afterwards it archives idle triage agents and stray triage workspaces.
- **Events** (under `serve`): see [Gateway](#gateway). Each MESSAGE_CREATE, ask click and
  THREAD_UPDATE is handled as it arrives.
- **Catch-up** (on every gateway connect or resume, "Catch up now" in the UI, and `frogg-discord
dispatch` by hand): reads #frogg-app after the ledger cursor plus every tracked thread and open
  ask, routes them, and sweeps threads closed or reopened while the service was down. It is the only
  REST read of messages.
- **Held-thread check-backs**: an item put on hold (`triage hold`, status `in-progress`) wakes its
  owning triage agent every 20 minutes without an update (under `serve` on a timer set to the
  next due check-back; also at the end of every catch-up), asking it to check the delegated work and
  post `triage say --item <id>` (or `done`). The clock (`checkedAt`, `checkBacks` on the ledger
  entry) lives in `state.json`, so it survives the triage session shutting down. A busy owner is
  skipped; nudges stop after 36 (12 hours). Any new status (`mark`, `hold`, `done`) resets it.
- **Triage CLI** (`frogg-discord triage …`, run by agents through `scripts/discord/triage`): `phase`,
  `say`, `done`, `ask`, `skip`, `hold`, `read`, with `--item`, `--card`, `--plain`, `--title`,
  `--field`, `--session`, `--image`, `--ask`, `--multi`. The lower-level verbs are all there too:
  `pull`, `thread`, `reply`, `react`, `mark`, `ack`, `close`, `status`, `link`, `typing`.
- **Service** (`frogg-discord serve`): the gateway session and its dispatch worker, plus a local web
  UI (default `http://127.0.0.1:7464/`) for the bot token, channel, allowlist, agent settings and
  daemon pairing. `--offline` serves the UI only.

Run `frogg-discord` with no arguments for the full usage.

## Gateway

`serve` connects to the Discord gateway (v10, JSON) and identifies with three intents:

- `GUILDS`: THREAD_UPDATE, so a thread archived in Discord closes its ledger entry and archives
  its agent, and a reopened one is tracked again.
- `GUILD_MESSAGES`: MESSAGE_CREATE for root posts in the channel and replies in its threads.
- `MESSAGE_CONTENT`: the text of those messages. **This intent is privileged.** Switch on
  "Message Content Intent" for the bot (developer portal → the application → Bot → Privileged
  Gateway Intents). Without it Discord closes the session with 4014; the service stops, logs why and
  shows it in the UI. Fix it in the portal, then press "Catch up now".

It heartbeats with zombie detection, resumes after a drop (Discord replays what it missed), honours
op 7 (reconnect) and op 9 (invalid session), re-identifies on 4007/4009, and backs off up to a
minute between attempts. A bad token (4004) is fatal until the settings change. Saving a new token
or channel in the UI reconnects.

Only the configured channel and its threads count. Messages and clicks anywhere else are neither
delivered nor acked, so another client sharing the bot (the plugin listener, a test sidecar) keeps
its own channel. Threads are matched by the parents the session sees (GUILD_CREATE, THREAD_CREATE,
THREAD_UPDATE, THREAD_LIST_SYNC), an interaction's own `channel.parent_id`, or the ledger.

Every connect or resume runs one catch-up, so nothing posted while the service was down is lost.
Ask clicks (INTERACTION_CREATE) are acked at once with a deferred update. The pick is then written
onto the card (the picked button turns green with `ask:<i>:<username>`, the others are disabled,
the status line reads 👀 Seen), and the answer is routed like a reply. A click from someone off the
allowlist gets a private note and the ask stays open.

Events are delivered one batch at a time. A delivery that fails (daemon down, provider error) stays
queued and is retried with backoff, from 5 s up to 5 min. The channel cursor never passes an
undelivered post, so a restart's catch-up finds it. A reply in a thread the agent hasn't replied in
yet, or one that is closed, waits up to an hour for the thread to be tracked or reopened. Gateway
dial override for tests: `FROGG_DISCORD_GATEWAY`.

## State and settings

- **State dir:** `FROGG_DISCORD_STATE_DIR`, else `~/.frogg/discord-triage` (discord.mjs's default).
  `state.json` keeps discord.mjs's format and lock (`state.lock`, mkdir-based, broken after 5 s), and
  carries keys it does not model through untouched, so the plugin takes over an existing state dir
  in place. Attachments and `typing-<agent>.json` live there too, as before. `dispatch.lock` keeps the
  service's event runs, its catch-up and a hand-run `dispatch` from delivering the same messages
  twice.
- **Settings:** `<state dir>/plugin.json` (or `FROGG_DISCORD_CONFIG`), written by the web UI with
  mode 0600. Every key falls back to the environment and then the frogg.discord plugin's
  `settings.json` (`FROGG_DISCORD_SETTINGS`, else `$FROGG_HOME`, `~/.frogg`, `~/.frogg-beta`
  `/plugins/data/frogg.discord/settings.json`; discord.mjs read only `~/.frogg-beta`, so with both
  homes present the plugin reads `~/.frogg`'s). `frogg-discord config` shows the file in use as
  `pluginSettings`. `DISCORD_BOT_TOKEN` and `DISCORD_CHANNEL_ID` win, as
  they did for discord.mjs.
- **Daemon:** `plugin.json` `daemon.url`, else `FROGG_LISTEN`, else `127.0.0.1:9999`. Credential: a
  paired device credential, else `FROGG_PASSWORD`, else the loopback daemon's `$FROGG_HOME/local-token`.
- **Agents:** provider `claude`, model `opus`, thinking `low`, mode `bypassPermissions`, on the provider
  account named `paz` in `$FROGG_HOME/config.json` (or a configured account id). Their cwd is
  `FROGG_DISCORD_REPO`, else `plugin.json` `repo`, else `~/.frogg/discord-triage/repo` if it exists, else the
  current directory.
- **Session links:** server id from `FROGG_SERVER_ID`, `$FROGG_HOME/server-id`, or the one the service
  remembers from the daemon's `server_info`.

## Web UI and pairing

Loopback requests are trusted. Anything else needs the UI key (`?key=…`, generated on first start
and printed in the log), so binding `uiListen` to `0.0.0.0:7464` is safe on a shared host. The bot
token and the daemon credential are write-only: the UI never sends them back.

Pairing makes the plugin its own device on the daemon:

- **Use the local token:** a daemon on this machine (the default).
- **Pairing code:** `POST /api/setup/claim` with the code from Frogg's "Add device".
- **Password:** logs in once (`POST /api/auth/login`); only the minted device credential is kept.
- **Ask the owner:** `POST /api/setup/request`; the UI shows the match code and stores the credential
  once the owner approves in Frogg.

## Tests

`cargo test` runs against a mocked Discord API and gateway and a mocked daemon (tests/common), with
temp state dirs only. `tests/gateway.rs` covers identify, heartbeats, resume, op 7, zombie connections
and close codes. `tests/events.rs` covers event delivery, retries, waiting replies, ask clicks and
thread updates. `tests/cli.rs` runs `serve` end to end on the mock gateway. `cargo run --example daemon_smoke -- [host:port]` is a read-only check against a real
daemon (hello, `fetch_agents`, `fetch_workspaces`, `fetch_agent`).

## Differences from discord.mjs

- Event-driven: a gateway session replaces the timer and the plugin listener's `dispatch` trigger.
  The thread sweep runs on THREAD_UPDATE (and in the catch-up), not on a timer. Ask clicks are acked
  with a deferred update and the pick is then written onto the card. The listener acked with
  UPDATE_MESSAGE, which did both in one call.
- `dispatch` holds `dispatch.lock` for the run (discord.mjs had no guard; the timer and the listener
  could overlap).
- Clearing a status that sat on a since-deleted progress card no longer fails the reply that was
  already posted; it is logged.
- `fetch_agents` pages through every agent rather than reading the first page only.
- `state.json` key order: modelled keys first, then the rest (JSON readers don't care).

## Cut-over (deliberate, by a human)

The live triage runs `node scripts/discord/discord.mjs` from the detached `origin/main` checkout at
`~/.frogg/discord-triage/repo`. It is driven by `frogg-discord-triage.timer` and by the frogg.discord
plugin's listener, which holds its own gateway session. Cutting over stops all of that; do it when
nobody is mid-thread.

0. In the developer portal, check that "Message Content Intent" is on for the bot (Bot → Privileged
   Gateway Intents). The plugin listener already asks for it, so it is most likely on already.
1. Build and install the binary: `cargo build --release --locked --manifest-path
apps/discord-plugin/Cargo.toml` from a `frogg-next` checkout that has this crate, then
   `install -m 0755 apps/discord-plugin/target/release/frogg-discord ~/.local/bin/`.
2. Check it reads the live setup without writing: `frogg-discord config` and `frogg-discord dispatch
--dry-run` (prints the routing, changes nothing).
3. Point the agents' wrapper at the binary. The triage checkout tracks `origin/main`, which has no
   Rust, so land a shell-only change on `main` (no Rust): replace `scripts/discord/triage` with this
   branch's version (and add `triage.cmd`), change the `node scripts/discord/discord.mjs` line in
   `.claude/agents/discord-triage.md` to `frogg-discord`, and delete `discord.mjs`,
   `install-service.sh` and `systemd/frogg-discord-triage.*`. Then `git -C
~/.frogg/discord-triage/repo fetch origin main && git -C ~/.frogg/discord-triage/repo checkout
--detach origin/main`.
4. Stop the old timer and start the service: `systemctl --user disable --now
frogg-discord-triage.timer`, copy `scripts/discord/systemd/frogg-discord-plugin.service` to
   `~/.config/systemd/user/`, `systemctl --user daemon-reload && systemctl --user enable --now
frogg-discord-plugin.service` (`scripts/discord/install-plugin.sh` does steps 1 and 4, and
   replaces a `frogg-discord-sidecar.service` from the earlier sidecar build; an existing
   `sidecar.json` is moved to `plugin.json` on first run).
5. Turn off the plugin listener's trigger. Clear the frogg.discord plugin's `listenerCommand`, or
   stop its listener. The service now gets the same events itself. Overlap is safe: whichever client
   acks a click first owns it, and `dispatch.lock` serializes the runs. It is just redundant.
6. Open `http://127.0.0.1:7464/`. Gateway should read "connected as <bot>", and the first run is the
   catch-up. Use "Test connection" for the daemon.

Rollback: `systemctl --user disable --now frogg-discord-plugin.service`, `systemctl --user enable
--now frogg-discord-triage.timer`, restore the old `listenerCommand` and wrapper. The state dir is
shared and compatible both ways.

## Follow-up (not in this crate)

A thin frogg.discord plugin per line that installs the right binary for the platform, runs and
supervises `frogg-discord serve`, links its settings page, and passes its settings through. That
retires the systemd unit and makes macOS and Windows hosts first-class.

The crate's side of that contract is in place: `serve --exit-on-stdin-eof` exits when the
supervisor's stdin pipe closes (so it never outlives a killed host), and `serve` exits 2 for bad
arguments or an unbindable UI address (wait for a settings change) and 1 otherwise (restart with
backoff), matching what frogg.discord's listener supervisor already expects.
