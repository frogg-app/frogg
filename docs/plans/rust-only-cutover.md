# Rust-only cutover: replacing the Node worker on `frogg-next-beta`

Swap the Frogg Next daemon from "Rust front + Node worker" to the pure-Rust daemon
(`apps/daemon-rs`, `frogg-daemond --supervise --no-worker`, every `FROGG_RS_NATIVE_*` area on).
This continues [rust-daemon-full-port.md](rust-daemon-full-port.md), cutover steps 3 and 4.
Frogg Next line only; nothing here touches `main`, `stable` or `frogg-next`.

## Status (updated 2026-12-18, landed for 1.8.0-next.2)

- **Default on `frogg-next-beta` and `frogg-next`:** a bare `frogg-daemond --supervise` (what
  `daemon start`, the service units and the daemon bundle run) starts no Node worker. Rollback
  without a reinstall: `FROGG_RS_LEGACY_WORKER=1`, `FROGG_RS_NO_WORKER=0` or `daemon.legacyWorker:
true`; `FROGG_RS_FRONT=0` goes back to the Node supervisor. Missed 1.8.0-next.1 (cut by CI before
  it landed); first ships in 1.8.0-next.2.
- **Packaging:** every launch path goes through `apps/cli/src/commands/daemon/rust-front.ts`, which
  passes a bare `--supervise`, so the binary's default applies everywhere: the bundle's `daemon
start`, the systemd/launchd/Windows service units (they run `daemon start`) and in-app
  self-update. The Frogg Next desktop app (Tauri, `apps/client`) bundles no daemon. Installer
  behaviour on Windows and macOS is verified only by the release CI.
- **Batches A and B done:** native file edits, watching and uploads; `agent.fork_context`,
  `agent.config.apply`, detach, prompt index, provider agent definitions; device management and
  pairing; provider accounts, updates, usage and plugins; in-app daemon update; workspace labels,
  project config, GitHub clone, to-dos, import, directory creation and icons; `fs.directory.zip`;
  archived chat search; `server_info` advertises only what no-worker mode serves.
- **Native Claude:** drives the installed `claude` CLI over stream-json; the default since
  2026-12-26. `FROGG_RS_NATIVE_CLAUDE=0` goes back to the provider sidecar, which is removed once
  this has run on Linux, macOS and Windows hosts (#330).
- **Parity green (curated):** `run-parity.mjs --no-worker --modes node,rust:<every native flag>`
  on 2026-12-18: Node 258/271 (3 known host failures), Rust 224/271 with 0 regressions once the
  slow-client terminal snapshot test is rerun (it failed once under full-run load on a debug
  build and passes alone). `--all` still shows 19 Rust regressions, the known degraded set:
  fake-provider slash commands (7), `createAgent` background/failed initial turn (2),
  unacknowledged cancel (2), `server_info` `desktopManaged` and voice reasons (2), mock rewind,
  worktree auto-archive, local relay ping, mobile stream delivery without heartbeat focus, and
  the same terminal flake. Track these for 1.8; none blocks the default.
- **Allocator deferred to #235:** the soak RSS slope and idle-RSS near misses (glibc arenas;
  mimalloc/jemalloc or `MALLOC_ARENA_MAX`) are not blocking 1.8.
- **Not pure Rust yet.** JS plugins still run as a Node child process from
  `packages/server/dist`, so the bundle keeps the Node runtime and the built server tree. Only
  the worker process is gone. Local speech (STT, TTS, VAD) now runs in-process through the
  sherpa-onnx C API from the `sherpa-onnx-<platform>-<arch>` npm package
  (`voice/native_speech.rs`, #259); the Node speech sidecar is only the fallback when that
  library does not load (unsupported version, no C++ guard in the build, or
  `FROGG_RS_SPEECH_NODE=1`).

The gap table and parity notes below are the 2026-12-18 morning snapshot that the batches
closed; kept for history.

## Gap table

Classes: **blocker** means don't make it the default until fixed. **Degraded** means it can
ship: the feature errors with `unsupported` or is missing, and the rest works. **Drop** means
the feature is retired with the worker.

Request counts come from comparing the 212 request types in `packages/protocol/src/messages.ts`
with the handlers in `apps/daemon-rs/src`. About 85 have no native handler.

| Area                                                                                                                                                                                                                                                                                                | With no worker                                                                                                                                                                                 | Class                                                                               | Effort                            |
| --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------- | --------------------------------- |
| PID lock, local token, `daemon.log`                                                                                                                                                                                                                                                                 | Fixed (`bcbd5c481`)                                                                                                                                                                            | done                                                                                | –                                 |
| `restart_server`, `shutdown_server`, `daemon stop`                                                                                                                                                                                                                                                  | Fixed: re-exec in place, or a graceful stop that releases the lock                                                                                                                             | done                                                                                | –                                 |
| Unanswered requests hang the client                                                                                                                                                                                                                                                                 | Fixed: `unsupported` `rpc_error`                                                                                                                                                               | done                                                                                | –                                 |
| `daemon.get_status` providers                                                                                                                                                                                                                                                                       | Fixed: native availability                                                                                                                                                                     | done                                                                                | –                                 |
| Rollback switch                                                                                                                                                                                                                                                                                     | `FROGG_RS_LEGACY_WORKER=1`, `FROGG_RS_NO_WORKER=0`, `daemon.legacyWorker: true`; also `FROGG_RS_FRONT=0`                                                                                       | done                                                                                | –                                 |
| Claude provider                                                                                                                                                                                                                                                                                     | Node sidecar (`provider-sidecar.js`), found next to the bundled worker                                                                                                                         | ok (needs the Node runtime)                                                         | –                                 |
| Codex, ACP family (Cursor, Copilot, Kimi, Kiro, Trae, generic), Pi/OMP, OpenCode                                                                                                                                                                                                                    | Native                                                                                                                                                                                         | ok                                                                                  | –                                 |
| Provider accounts and updates: `provider.account.*` (10), `provider.update.*`, `provider.usage.list`, `provider.claude_plugins.list`                                                                                                                                                                | `unsupported`                                                                                                                                                                                  | **blocker**: the app's provider accounts and usage screens break                    | M (1–2 days)                      |
| Provider listing extras: `list_available_providers`, `list_provider_modes/features`, `provider_diagnostic` (CLI `provider diagnostic`), `refresh_providers_snapshot`, `agent.provider_definitions.list`, `fetch_recent_provider_sessions`                                                           | `unsupported`; the snapshot and model list are native                                                                                                                                          | **blocker** for refresh and diagnostic; degraded for the rest                       | S–M (½–1 day)                     |
| Agent extras: `agent.config.apply`, `agent.fork_context`                                                                                                                                                                                                                                            | `unsupported`                                                                                                                                                                                  | **blocker**                                                                         | M (1 day)                         |
| Agent extras: `agent.detach`, `agent.timeline.list_prompts`, `close_items`                                                                                                                                                                                                                          | `unsupported`                                                                                                                                                                                  | degraded                                                                            | S each                            |
| File edits: `fs.entry.create/delete/rename/duplicate`, `fs.file.write/subscribe/unsubscribe`, `file.upload`, `fs.directory.zip`                                                                                                                                                                     | `unsupported`; reading and listing are native                                                                                                                                                  | **blocker**: the file explorer's edits and uploads break                            | M (1–2 days)                      |
| Workspace and project: `workspace.label.*` (5), `read/write_project_config`, `project.github.clone`                                                                                                                                                                                                 | `unsupported`                                                                                                                                                                                  | **blocker**                                                                         | M (1 day)                         |
| Workspace and project: `workspace.clear_attention`, `project.icon.*`, `project_icon`, `project.branches.*`, `project.create_directory`, `workspace.github.search_repositories`, `checkout.refresh`, `checkout.ci.watch/unwatch_runs`, `open_in_editor`, `list_available_editors`, `archive.chats.*` | `unsupported`                                                                                                                                                                                  | degraded                                                                            | S–M each                          |
| Daemon admin: `daemon.update` (self-update from the app), `daemon.config.reload`                                                                                                                                                                                                                    | `unsupported`                                                                                                                                                                                  | **blocker** (in-app update is how beta users move on)                               | S for reload (~2 h); M for update |
| Daemon admin: `daemon.storage.*` (7), `daemon.web_ui.*` (4), `daemon.host.get_metrics`, `daemon.dev_daemon.*`, `diagnostics`, `auth.device.set_role`                                                                                                                                                | `unsupported`                                                                                                                                                                                  | degraded                                                                            | S–M                               |
| Voice: OpenAI STT/TTS, dictation, companion                                                                                                                                                                                                                                                         | Native                                                                                                                                                                                         | ok                                                                                  | –                                 |
| Voice: local STT/TTS                                                                                                                                                                                                                                                                                | Native sherpa-onnx C API (`voice/native_speech.rs`); Node sidecar fallback                                                                                                                     | ok                                                                                  | –                                 |
| MCP: agent MCP server, tools, connector                                                                                                                                                                                                                                                             | Native (`mcp/`, `connector/`); `mcp/local.rs` owns the token                                                                                                                                   | ok                                                                                  | –                                 |
| MCP: `FROGG_MCP_PATHNAME`, `FROGG_MCP_SERVER_NAME`; worker flags `--no-mcp`, `--no-inject-mcp`                                                                                                                                                                                                      | Not read; worker flags are logged and ignored                                                                                                                                                  | degraded                                                                            | S                                 |
| Relay E2EE                                                                                                                                                                                                                                                                                          | Native (`relay/`)                                                                                                                                                                              | ok                                                                                  | –                                 |
| Relay: `FROGG_RELAY_UPSTREAM`, `FROGG_LIVE_RELAY_ENDPOINT`, the `--no-relay` worker flag                                                                                                                                                                                                            | Not read; the flag is logged and ignored. Use `daemon.relay.enabled` in config.json                                                                                                            | degraded                                                                            | S                                 |
| Pairing, claim, setup, identity, keypair, server id                                                                                                                                                                                                                                                 | Native (`device_store.rs`, `pairing_qr.rs`, `pair_page.rs`, `hostsvc/`)                                                                                                                        | ok                                                                                  | –                                 |
| Pairing: `FROGG_CLAIM_MODE`, `FROGG_CLAIM_SCOPE`, `FROGG_SERVER_ID` env overrides                                                                                                                                                                                                                   | Not read (config.json keys are)                                                                                                                                                                | degraded                                                                            | S                                 |
| Plugins                                                                                                                                                                                                                                                                                             | Node plugin host (`plugin-host.js`)                                                                                                                                                            | ok (needs the Node runtime)                                                         | –                                 |
| Hub / remote executions, managed scripts, service proxy, auto-archive, idle unload, usage stats, tailscale, skills                                                                                                                                                                                  | Native                                                                                                                                                                                         | ok                                                                                  | –                                 |
| Service proxy env (`FROGG_SERVICE_PROXY_*`), log env (`FROGG_LOG_LEVEL`, `FROGG_LOG_FILE_PATH`), `FROGG_CHILD_OOM_SCORE_ADJ`, `FROGG_WEB_UI_HOST/PORT/DIST_DIR`, `FROGG_TERMINAL_ACTIVITY_URL`                                                                                                      | Not read by Rust (`RUST_LOG`, `FROGG_LOG_ROTATE_*` and `FROGG_RS_WEB_UI_DIST` are)                                                                                                             | degraded                                                                            | S each                            |
| `cleanCut.auto.daemonRestart`                                                                                                                                                                                                                                                                       | Parsed, never triggered (the trigger is `auto-clean-cut.ts`)                                                                                                                                   | degraded                                                                            | S (~2 h)                          |
| Execution service (`FROGG_EXECUTION_SERVICE`, independent unit with `KillMode=process`)                                                                                                                                                                                                             | TS/CLI only; the Rust daemon does not keep agents alive across a daemon restart                                                                                                                | drop for now (Node-only feature; use `FROGG_RS_LEGACY_WORKER=1` hosts that need it) | L                                 |
| CLI `daemon start/stop/status/restart`                                                                                                                                                                                                                                                              | Same launch (`rust-front.ts`); the binary decides worker or not; stop is graceful                                                                                                              | ok                                                                                  | –                                 |
| Service install (systemd, launchd, Windows Run key)                                                                                                                                                                                                                                                 | Units run `<cli> daemon start --foreground`; no change                                                                                                                                         | ok                                                                                  | –                                 |
| CLI self-update                                                                                                                                                                                                                                                                                     | CLI-side; replaces the whole bundle                                                                                                                                                            | ok                                                                                  | –                                 |
| Config and state from an existing Node `FROGG_HOME`                                                                                                                                                                                                                                                 | Same files and layout; Rust runs `backfill-workspace-id` (`store/migrations.rs`) and reads legacy agent records (`agents/legacy.rs`); the CLI still runs the legacy FDE home move before start | ok                                                                                  | –                                 |
| Packaging                                                                                                                                                                                                                                                                                           | The bundle keeps `node/` and `daemon/packages/server/dist` (the sidecars). Dropping the worker _file_ saves nothing worth the risk                                                             | ok as is; a slim bundle (single-file sidecar builds, no worker) is follow-up work   | M                                 |

Parity harness: see "Parity run" below.

### Blocker summary

| Blocker                                                                                                                                                                                                                                                                                                      | Effort                                                                                                                                                                                                                 |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| File edits and uploads (`fs.*`, `file.upload`)                                                                                                                                                                                                                                                               | 1–2 days                                                                                                                                                                                                               |
| Provider accounts, updates and usage (`provider.account.*`, `provider.update.*`, `provider.usage.list`)                                                                                                                                                                                                      | 1–2 days                                                                                                                                                                                                               |
| `daemon.update` (in-app daemon update)                                                                                                                                                                                                                                                                       | ~1 day                                                                                                                                                                                                                 |
| `agent.config.apply`, `agent.fork_context`                                                                                                                                                                                                                                                                   | ~1 day                                                                                                                                                                                                                 |
| Workspace labels, project config, GitHub clone                                                                                                                                                                                                                                                               | ~1 day                                                                                                                                                                                                                 |
| `refresh_providers_snapshot`, `provider_diagnostic`                                                                                                                                                                                                                                                          | ~½ day                                                                                                                                                                                                                 |
| `daemon.config.reload`                                                                                                                                                                                                                                                                                       | ~2 h                                                                                                                                                                                                                   |
| 16 terminals stall (soak R-05). One client stall of 500 ms or more made every stream resnapshot at once (about 8.7 MB of JSON each) and starved the waiting streams. Fixed in `35c70c511`: one resnapshot per connection at a time, with fair queue reservation. Peak 308 MB → 202 MB; rerun R-05 to confirm | done, rerun pending                                                                                                                                                                                                    |
| Soak RSS slope 14 MB/h (target 10 MB/h)                                                                                                                                                                                                                                                                      | near miss. Likely glibc arenas keeping freed snapshot memory: `MALLOC_ARENA_MAX=2` cut the terminal peak 262 → 122 MB. Try mimalloc or jemalloc as `global_allocator`, or set that env in the units (~2 h plus a soak) |
| Idle RSS +24% after soak (target +20%)                                                                                                                                                                                                                                                                       | near miss, same cause and fix                                                                                                                                                                                          |

That is roughly 6–8 engineer-days, or 2–3 days with parallel agents. **Making pure Rust
the default today would regress those features for every beta user.** The staged switch is
safe to _ship as an opt-out_ only after the blockers land. Until then, use it opt-in
(`FROGG_RS_NO_WORKER=1`) on dogfood hosts.

## Direction (2026-12-18): no Node at all, shipped as 1.8

The owner approved removing Node entirely, for both the daemon and the Rust client
(`apps/client`), with the Rust daemon shipping as **1.8.0** (prereleases `1.8.0-next.N`). The
worker escape hatch (`FROGG_RS_LEGACY_WORKER`) is optional from here on: keep it while a bundle
still carries Node, and delete it with the worker. Three Node children remain to remove:

| Child                                                                             | What it does                                                                                                                                                                                                                | Native replacement                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       | Effort                                                                                                                                                                                          |
| --------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude (`provider-sidecar.js`, Agent SDK; about 22k lines in `providers/claude/`) | Spawns the `claude` CLI and speaks its stream-json control protocol: user turns, `canUseTool` permission callbacks, hooks, MCP server config, interrupts, model and mode switches, slash commands, and resume by session id | Drive `claude -p --input-format stream-json --output-format stream-json --verbose` directly from Rust, as `agents/codex` drives the Codex app-server. Port the SDK's control requests (`can_use_tool`, `hook_callback`, `mcp_message`, `interrupt`, `set_permission_mode`, `set_model`). History is already native (`claude_history.rs`). Use the user's installed `claude` binary; the Agent SDK only wraps it. Keep golden tapes of SDK traffic to pin the protocol, since it is not a public contract | **L, 1–2 weeks**: the protocol is about 3 days, then permissions, hooks, sub-agents and image inputs, plus parity on the existing claude tests (the mock/fake ones; real e2e needs credentials) |
| Local speech (`speech-sidecar.js`, `sherpa-onnx-node`)                            | Local STT/TTS and VAD                                                                                                                                                                                                       | `sherpa-onnx` C API through a Rust crate (e.g. `sherpa-rs`), with the same models and `silero_vad.onnx`                                                                                                                                                                                                                                                                                                                                                                                                  | M, 3–5 days, plus per-OS native builds                                                                                                                                                          |
| Plugins (`plugin-host.js`)                                                        | Runs third-party JS plugins                                                                                                                                                                                                 | Embedded JS engine (`rquickjs` or `deno_core`) running the same host API; or v2 plugins as WASM. Either one changes what plugins may import                                                                                                                                                                                                                                                                                                                                                              | L, 1–2 weeks; or drop JS plugins in 1.8 (degraded)                                                                                                                                              |

Once all three land, the bundle drops `node/` and `daemon/packages/server`. The CLI (`apps/cli`)
is still Node, though: `daemon start`, the service units and self-update all run it. A Node-free
install needs either a Rust CLI (the daemon-management subset in `frogg-daemond`: `start`,
`stop`, `status`, `service install`, `update`), or units that exec `bin/frogg-daemond
--supervise` directly. The CLI's other commands can follow later. **Effort M–L.**

Order: the RPC blockers above, then 1.8 with the worker gone but the Node children still
bundled. Then native Claude, then speech, then plugins and the CLI, and only then remove `node/`
from the bundle.

## Swap day, in order

Prerequisite: the benchmark soak re-run is finished and green. If any blocker above is still open,
stop at step 3 (dogfood opt-in) and don't merge the switch.

1. **Freeze.** Make sure nothing else is landing on `frogg-next-beta`. Then
   `git fetch origin && git log --oneline origin/frogg-next-beta -5`.
2. **Back up the dogfood host's state.** For each host that will run the swap:
   `frogg daemon stop`, then `tar czf ~/frogg-home-$(date +%F).tgz -C ~ .frogg` (or the brand's
   `FROGG_HOME`). Then `frogg daemon start`.
3. **Dogfood opt-in, current beta build.** On the dogfood host, set the flag through a unit
   drop-in (`systemctl --user edit frogg-daemon.service`, add `Environment=FROGG_RS_NO_WORKER=1`).
   Then restart _that_ daemon with `systemctl --user restart frogg-daemon`. Only do this on a host
   whose owner has agreed to the restart. Check:
   - `frogg daemon status` shows running, and `daemon.log` has
     `starting without the Node worker`.
   - `ps --ppid <daemon pid>` shows no `frogg Daemon` worker, only sidecars.
   - The app connects and agents list. A new Claude and a new Codex agent each run a turn.
   - A terminal opens. Relay pairing works from the phone.
   - `frogg daemon restart` and the app's restart button both bring it back with the same PID.
4. **Parity gate.** In a clean worktree of `origin/feat/rust-only-default`, run
   `node scripts/parity/run-parity.mjs --no-worker --modes node,rust:<all flags>`. It must show no
   new regressions against the table above. Also run `cargo test -j2` in `apps/daemon-rs`.
5. **Rebase the switch.** Run `git rebase origin/frogg-next-beta` on `feat/rust-only-default`,
   then repeat the `cargo test` and `apps/cli` daemon tests. Push the branch.
6. **Merge (needs the owner's go).** Fast-forward `frogg-next-beta` to the switch commit, with
   `[skip ci]` in the message.
7. **Version 1.8.** Bump to `1.8.0-next.1` as its own commit first (`npm version` flow,
   `version:sync-internal`, `apps/daemon-rs/Cargo.toml`), so CI isn't rerun for a version-only
   change. Merging `frogg-next-beta` into `frogg-next` waits until the final Node 1.7 full build
   from `frogg-next` has finished.
8. **Release (needs the owner's go, out of scope here).** Bump the version first, then cut a
   `-next.N` through the documented flow (`contributing/release-process.mdx`, scope minimal
   unless told otherwise). Watch CI's bundle smoke: the `daemon-bundles.yml` bare `--supervise`
   health check now exercises the workerless path.
9. **After release.** Watch `daemon.log` on dogfood hosts for `unsupported` `rpc_error`s
   (`RUST_LOG=frogg::workerless=debug` names each type), and for crash loops. File each
   `unsupported` type a user hits.

## Rollback

From fastest to slowest. None of them needs a data migration, because the on-disk format is
shared.

1. **Per host, no reinstall:** set `FROGG_RS_LEGACY_WORKER=1` in the service environment
   (`systemctl --user edit frogg-daemon.service`, launchd `EnvironmentVariables`, or the Windows
   user env) and restart the daemon. Alternatively, add `"daemon": { "legacyWorker": true }` to
   `config.json`. Releases up to and including 1.7.3-next.6 refuse a config file that contains
   this key, so remove it before downgrading past those.
2. **Per host, full Node daemon:** set `FROGG_RS_FRONT=0`. The CLI then starts the Node
   supervisor with no Rust front.
3. **Fleet:** revert the switch commit on `frogg-next-beta`. Its only behaviour change is
   `NO_WORKER_DEFAULT`, so the revert is one line. Then ship the next `-next.N`.
4. **Bad build:** reinstall the previous `-next.N` bundle.

Rust and Node must never write the same home at the same time. The PID lock enforces this in
both modes, and a rollback always restarts the daemon instead of adding a second one.

## Migrating an existing Node install

Nothing needs converting. The Rust daemon reads and writes the same `FROGG_HOME` layout:

- **Config:** `config.json` is read by `daemon_config.rs` and `daemon_config_store.rs`. Unknown
  keys are kept. Env overrides that Rust doesn't read yet are listed in the gap table; move any
  you rely on into `config.json`.
- **Agents and timelines:** the native store (`store/`) loads the agent records and timelines the
  Node daemon wrote. Legacy per-agent records are read by `agents/legacy.rs`. Store migrations
  (`backfill-workspace-id`) run once at startup, as they do in Node (`migrations/` records what
  already ran). Interrupted turns are marked on a planned stop and resumed after the restart, as
  before.
- **Workspaces and projects:** `projects/projects.json` and `projects/workspaces.json` are the
  same files. The ghost-workspace migration is native (`workspaces/archive_policy.rs`).
- **Pairing and devices:** the device stores, `daemon-keypair.json`, `server-id` and
  `local-token` are the same files, so paired phones and desktops reconnect without re-pairing.
  The relay keypair is unchanged, so relay pairings survive too.
- **Push tokens, plugin state (`plugins/state.json`), hub relationships
  (`hub-relationship.json`), skills:** the same files.
- **Legacy FDE homes:** the CLI still moves them before start (`prepareFroggHome`), as before.
- **Logs:** the Rust daemon appends its own lines to the same `daemon.log`, rotated by the same
  `FROGG_LOG_ROTATE_SIZE`/`FROGG_LOG_ROTATE_COUNT`. The worker's pino JSON lines stop.

A home that has only ever run the Rust daemon can still be handed back to Node. The Node worker
reads the same files, and `config.json`'s `daemon.legacyWorker` key is accepted by the Node schema
from this change on.

## Verified locally (temp `FROGG_HOME`, ports 47311–47314)

- `--supervise --no-worker`: a second daemon on the same home is refused by the PID lock, and
  `daemon.log` gets the front's lines.
- An unknown request gets an `unsupported` `rpc_error`. `restart_server` re-execs with the same
  PID and health comes back. `shutdown_server` exits and removes `frogg.pid`.
- CLI `daemon start`/`status`/`stop` in the workerless default: there is no worker child, only
  the plugin-host and speech sidecars. `provider ls` lists Claude through the sidecar. `stop` is
  graceful in about 2 s.
- With `FROGG_RS_LEGACY_WORKER=1` the worker comes back (`frogg Daemon` child).
- `cargo test -j2`: 758 passed. `apps/cli` daemon and service tests: 75 passed. Server config
  tests and typecheck pass.

Not verified: real providers (no credentials were used), Windows and macOS (exec-in-place restart
is Unix-only, and Windows spawns a new process and exits), and the release bundle smoke in CI.

## Parity run

Run at `fd5f809d6`: `--no-worker`, with every harness flag on. `FROGG_RS_NATIVE_HOST` is
missing from the harness's `NATIVE_FLAGS`; add it.

- **Conformance and flag suites:** Rust passes 191 of the 237 tests it judges, with 0
  regressions. Node fails 3 permission tests on this host that Rust passes.
- **`--all` (363 tests):** Rust has 20 regressions:
  - Fake providers expose no slash commands (claude, codex and opencode `agent-commands`, 8 tests).
  - In `createAgent`, a background initial prompt reports `idle` instead of `running`, and a
    failed initial turn resolves instead of rejecting.
  - An unacknowledged cancel resolves instead of rejecting (2 tests).
  - `file.upload` times out. Fixed by `ded65346b` (native uploads); passes with and without the worker.
  - `server_info` is missing `capabilities.voice`, `features.daemonSelfUpdate` and
    `desktopManaged`.
  - The native mock has no rewind.
  - The worktree auto-archive on `create_agent` leaves the list empty.
  - Mock reply text differs in one test.
  - The relay ping test is flaky.
- **Probe of all 282 inbound types** (2026-12-18, fake ids, standalone binary): 150 got no
  reply. Superseded by the re-probe below.
- **Re-probe of all 290 inbound types** (2026-12-19, `fix/daemon-rs-unserved-rpcs`,
  `frogg-daemond --supervise --no-worker`, so every native area is on). Each type got a
  schema-valid payload generated from `SessionInboundMessageSchema`, with a real terminal,
  workspace and git checkout (GitHub remote). 238 answered, 13 got no reply and 39 got
  `unsupported`. After checking each one by hand:
  - **Unserved, no Rust handler (27; 24 probed, plus `daemon.dev_daemon.{start,rebuild}` and
    `daemon.service.install`, not sent because they act on the host):**
    - `chat/{create,delete,inspect,list,post,read,wait}` and `loop/{inspect,list,logs,run,stop}`:
      schema-only leftovers from Paseo. Node has no handler (it drops them with no reply) and
      no CLI, MCP tool or client sends them, so there is nothing to port. Remove the schemas
      rather than implement them.
    - ~~`daemon.config.reload.request`~~: ported (`ea0b28521`), no worker only
    - ~~`workspace.github.search_repositories.request`~~: ported (`95e49d0c9`)
    - ~~`list_available_editors_request`, `open_in_editor_request`~~: dead in Node too; answered
      with Node's fixed "moved to the desktop app" error (`0f866cbce`)
    - ~~`daemon.dev_daemon.*`~~: ported (dev-daemon-service.ts), `daemonChannelControl` and
      `devDaemonRebuild` advertised (`3b706537f`)
    - ~~`daemon.web_ui.*`~~: ported (web-ui-server.ts), `webUiControl` advertised when
      workerless (`9c7b2f6d1`)
    - `daemon.service.*`: answered as Node does with no service installer (`0f866cbce`);
      daemon-service-installer.ts still to port.
    - ~~`presence.list_connections.request`~~: ported, `connectedClients` advertised
      (`2aca03c6b`)
  - **Served, but unknown ids fall through to `unsupported` instead of Node's answer (5):**
    `kill_terminal_request`, `terminal.rename.request`, `terminal_input` and
    `unsubscribe_terminal_request` for a
    terminal id this front does not own (Node reports success), and
    `workspace_setup_status_request` for a workspace this front did not set up. Fixed for a
    front with no worker linked (`a104202bd`); with Node linked they still go to Node. The forge RPCs
    (`checkout_pr_*`, `checkout.{forge,github}.*`, `github_search_request`) do the same in a
    checkout with no remote, and are served on a GitHub remote.
  - **Probe artefacts, served (10):** `abort_request`, `audio_played` and `voice_audio_chunk`
    are fire-and-forget (the probe added a `requestId`) and act only in voice mode, like Node.
    `browser.automation.execute.response` is claimed only for a request this front sent.
    `hub.execution.*` arrive over the hub link, not a client session.
    `checkout.discard_changes`, `project.branches.delete` and `daemon.storage.run_cleanup`
    answer once given non-empty arrays.
  - **No reply (13), all by design:** fire-and-forget types (`client_heartbeat`,
    `register_push_token`, `terminal_input`, `dictation_stream_*`, `companion.audio.*`,
    `agent_permission_response` for an unknown agent, `unsubscribe_*`), `file.upload.request`
    (binary follow-up expected) and `subscribe_terminals_request` (answers with a push).
  - `auth.device.*`, `auth.pairing_*`, `auth.password.set`, `auth.settings.*`, `project.add`,
    `project.todo.*`, `project.import.*` and the terminal RPCs (with a real id) are all served now.
  - Fixed on this branch: `diagnostics.request` and `workspace.clear_attention.request` never
    reached the native hub (the raw prefilter wanted "agent" in the frame) though
    `daemonDiagnostics` was advertised (`a5083eb0b`). Ported: `presence.report`,
    `presence.get` and `presence.update`, now advertising `sessionPresence` (`3290e1c27`), and
    `close_items_request` (`c3cd5585b`).
- **`server_info` drift:** re-checked 2026-12-19. Every feature in the 2026-12-18 list
  (`archivedChats`, `fsEntryOps`, `fsEntryDuplicate`, `directoryZip`, `checkoutDiscardChanges`,
  `agentConfigApply`, `agentDetach`, `agentForkContext`, `agentTimelinePromptIndex`,
  `projectCreateDirectory`, `projectCustomIcon`, `projectAdd`, `projectRemove`,
  `projectImport`, `workspaceScriptManagement`, `checkoutRefresh`) is served now. The only drift
  left was `daemonDiagnostics`, fixed above. The unserved gated families (`webUiControl`,
  `daemonChannelControl`, `connectedClients`, `daemonService`) are not advertised.
  `hostsvc/hello.rs` `NOT_SERVED` stays empty.

Revised blocker total, including the probe list: about **3–4 weeks** of single-agent work, or
about 1–1.5 weeks with 3 parallel agents. That is before native Claude (1–2 weeks).
