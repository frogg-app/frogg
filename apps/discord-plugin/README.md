# frogg-discord (frogg-discord plugin)

One binary that replaces `scripts/discord/discord.mjs`, its hourly systemd timer, and the backend
behind `scripts/discord/triage`. It is a Frogg client: it talks to the daemon over the WebSocket
protocol in `packages/protocol` (which the Node daemon and `apps/daemon-rs` both speak), so it runs
against either. Builds on Linux, macOS and Windows (rustls with bundled roots; no OpenSSL).

## What it does

- **Dispatch** (`frogg-discord dispatch`, and every `pollSeconds` under `serve`): reads #frogg-app
  after the cursor plus every tracked thread and open ask, and routes them. A thread reply or an ask
  click goes to the agent that owns the thread: steered into its turn if it is working, a new turn
  if idle, resumed if archived. New posts, and threads with no live owner, get a new triage agent
  (`createAgent` with `labels.role=discord-triage`, `providerAccountId`, `modeId`, and the shared
  "Discord triage" `workspaceId`). State commits only after delivery. Afterwards it archives closed
  threads' agents (the sweep), idle triage agents, and stray triage workspaces.
- **Held-thread check-backs**: an item put on hold (`triage hold`, status `in-progress`) wakes its
  owning triage agent every 20 minutes without an update, asking it to check the delegated work and
  post `triage say --item <id>` (or `done`). The clock (`checkedAt`, `checkBacks` on the ledger
  entry) lives in `state.json`, so it survives the triage session shutting down. A busy owner is
  skipped; nudges stop after 36 (12 hours). Any new status (`mark`, `hold`, `done`) resets it.
- **Triage CLI** (`frogg-discord triage …`, run by agents through `scripts/discord/triage`): `phase`,
  `say`, `done`, `ask`, `skip`, `hold`, `read`, with `--item`, `--card`, `--plain`, `--title`,
  `--field`, `--session`, `--image`, `--ask`, `--multi`. The lower-level verbs are all there too:
  `pull`, `thread`, `reply`, `react`, `mark`, `ack`, `close`, `status`, `link`, `typing`.
- **Service** (`frogg-discord serve`): the poll loop plus a local web UI (default
  `http://127.0.0.1:7464/`) for the bot token, channel, allowlist, agent settings and daemon pairing.

Run `frogg-discord` with no arguments for the full usage.

## State and settings

- **State dir:** `FROGG_DISCORD_STATE_DIR`, else `~/.frogg/discord-triage` (discord.mjs's default).
  `state.json` keeps discord.mjs's format and lock (`state.lock`, mkdir-based, broken after 5 s), and
  carries keys it does not model through untouched, so the plugin takes over an existing state dir
  in place. Attachments and `typing-<agent>.json` live there too, as before. `dispatch.lock` keeps the
  service's loop and a listener-run `dispatch` from delivering the same messages twice.
- **Settings:** `<state dir>/plugin.json` (or `FROGG_DISCORD_CONFIG`), written by the web UI with
  mode 0600. Every key falls back to the environment and then the frogg.discord plugin's
  `settings.json` (`FROGG_DISCORD_SETTINGS`, else `$FROGG_HOME`, `~/.frogg`, `~/.frogg-beta`
  `/plugins/data/frogg.discord/settings.json`). `DISCORD_BOT_TOKEN` and `DISCORD_CHANNEL_ID` win, as
  they did for discord.mjs.
- **Daemon:** `plugin.json` `daemon.url`, else `FROGG_LISTEN`, else `127.0.0.1:9999`. Credential: a
  paired device credential, else `FROGG_PASSWORD`, else the loopback daemon's `$FROGG_HOME/local-token`.
- **Agents:** provider `claude`, model `opus`, thinking `low`, mode `bypassPermissions`, on the provider
  account named `paz` in `$FROGG_HOME/config.json` (or a configured account id). Their cwd is
  `FROGG_DISCORD_REPO`, else `plugin.json` `repo`, else the current directory.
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

`cargo test` runs against a mocked Discord API and a mocked daemon (tests/common), with temp state
dirs only. `cargo run --example daemon_smoke -- [host:port]` is a read-only check against a real
daemon (hello, `fetch_agents`, `fetch_workspaces`, `fetch_agent`).

## Differences from discord.mjs

- `dispatch` holds `dispatch.lock` for the run (discord.mjs had no guard; the timer and the listener
  could overlap).
- Clearing a status that sat on a since-deleted progress card no longer fails the reply that was
  already posted; it is logged.
- `fetch_agents` pages through every agent rather than reading the first page only.
- `state.json` key order: modelled keys first, then the rest (JSON readers don't care).

## Cut-over (deliberate, by a human)

The live triage runs `node scripts/discord/discord.mjs` from the detached `origin/main` checkout at
`~/.frogg/discord-triage/repo`, by `frogg-discord-triage.timer` and the frogg.discord plugin's
listener. Cutting over stops that; do it when nobody is mid-thread.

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
5. Repoint the listener: in the frogg.discord plugin settings set `listenerCommand` to
   `frogg-discord dispatch` (it ran `node scripts/discord/discord.mjs dispatch`).
6. Open `http://127.0.0.1:7464/`: status shows the channel, the token source and the last run; use
   "Test connection" for the daemon.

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
