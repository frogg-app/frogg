# Discord plugin parity: discord.mjs vs apps/discord-plugin

Compares the Node triage scripts on `origin/main` (`scripts/discord/discord.mjs`, `relay.mjs`,
`relay.test.mjs`, `triage`, `install-service.sh`, `systemd/frogg-discord-triage.{service,timer}`)
with the Rust crate `apps/discord-plugin` (`frogg-discord`) on `frogg-next`. Every row was checked
against the code, not the names. Rust paths are relative to `apps/discord-plugin/src/`.

## Summary

| Status    | Count |
| --------- | ----- |
| present   | 100   |
| missing   | 5     |
| different | 6     |
| **total** | 111   |

The port is close to complete. The gaps all came in with Node changes after the port started
(relay authorship, watchdog, busy-parent guard, superseding asks) plus a few deployment
differences that follow from replacing the timer with a gateway service.

## Matrix

### Commands and flags

| Item                                                                           | Node                                           | Rust (file:fn)                                          | Status    | Notes                                                                                                                                                 |
| ------------------------------------------------------------------------------ | ---------------------------------------------- | ------------------------------------------------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| `pull`                                                                         | `pull()`                                       | read.rs:`Ctx::pull`                                     | present   | Agent-scoped (open posts by `FROGG_AGENT_ID`) or by hand (after cursor). JSON lines, then thread replies with `inThread`, then `type:"answer"` lines. |
| `pull --all`                                                                   | `fetchAfter(null)`                             | read.rs:`Ctx::pull`                                     | present   |                                                                                                                                                       |
| `pull --limit N`                                                               | default 500                                    | read.rs:`Ctx::pull`                                     | present   | Rust ignores non-positive values; Node's `args[indexOf+1]` quirk not reproduced (harmless).                                                           |
| `pull --start`                                                                 | 🤔 on latest of each burst, clear the rest     | read.rs:`Ctx::pull`                                     | present   | Same burst keys (author id / `thread:<root>`).                                                                                                        |
| `thread <msgId>`                                                               | `thread()`                                     | read.rs:`Ctx::thread`                                   | present   | 100 latest, oldest first, summarised.                                                                                                                 |
| `reply <msgId> <text\|->`                                                      | `reply()`                                      | reply.rs:`Ctx::parse_reply_args`, `Ctx::reply`          | present   | `-` reads stdin; "empty reply" error.                                                                                                                 |
| `reply --title T`                                                              | thread name                                    | reply.rs:`Ctx::thread_for`                              | present   | 90-char cap, fallback first line then "frogg triage"; `auto_archive_duration` 10080.                                                                  |
| `reply --done <id>`                                                            | settle item                                    | reply.rs:`Ctx::settle`                                  | present   |                                                                                                                                                       |
| `reply --ask "A\|B\|!C"`                                                       | 2-9 options, `!` = danger                      | cards.rs:`parse_ask`, `ask_rows`; reply.rs:`record_ask` | present   | Recorded in `asks` with `buttons:true`.                                                                                                               |
| `reply --multi`                                                                | dropdown `askm`                                | cards.rs:`ask_rows`                                     | present   |                                                                                                                                                       |
| `reply --status <id>`                                                          | interim reply takes the status                 | reply.rs:`take_over_status`                             | present   |                                                                                                                                                       |
| `reply --card done\|progress\|needs\|error`                                    | Components V2 container                        | card_reply.rs:`post_card`; cards.rs:`card`              | present   |                                                                                                                                                       |
| `reply --field Name=value`                                                     | footer, commit/PR links, URL buttons           | cards.rs:`card`                                         | present   | Same SHA / PR regexes, 5-button cap.                                                                                                                  |
| `reply --image PATH`                                                           | gallery, max 10, cards only                    | card_reply.rs:`post_card`                               | present   | Same `<i>-<sanitized>` names and gallery position.                                                                                                    |
| `reply --session [Label=]id`                                                   | extra deep-link buttons                        | ctx.rs:`session_buttons`                                | present   | "Open in Frogg" for the caller first.                                                                                                                 |
| `react <msgId> <kind> [--in root]`                                             | `react()`                                      | status.rs:`Ctx::react`                                  | present   | Same eight kinds plus `clear`; records `kinds`, `ledger.react`.                                                                                       |
| `mark <msgId> <status> [note]`                                                 | `mark()`                                       | ledger.rs:`Ctx::mark`                                   | present   | Rust also resets `checkedAt`/`checkBacks` (check-back clock, Rust-only).                                                                              |
| `close <msgId>`                                                                | archive thread + owner                         | ledger.rs:`Ctx::close`, `archive_owner`                 | present   |                                                                                                                                                       |
| `ack [msgId]`                                                                  | close caller's open posts; by hand move cursor | ledger.rs:`Ctx::ack`                                    | present   |                                                                                                                                                       |
| `status`                                                                       | dump state                                     | ledger.rs:`Ctx::status`                                 | present   | Key order differs (modelled keys first).                                                                                                              |
| `link [agentId]`                                                               | frogg.app/open URL                             | ctx.rs:`session_link`                                   | present   |                                                                                                                                                       |
| `typing <channel>` (internal)                                                  | 22 × 8 s loop                                  | reply.rs:`typing_loop`                                  | present   |                                                                                                                                                       |
| `dispatch`                                                                     | `dispatch()`                                   | dispatch.rs:`Ctx::dispatch`, `catch_up`                 | present   | Rust holds `dispatch.lock`.                                                                                                                           |
| `dispatch --dry-run`                                                           | print routing, no writes                       | dispatch.rs:`deliver` (dry branch)                      | present   | No lock, migrate, check-back or reap, as in Node.                                                                                                     |
| `triage phase <kind>`                                                          | `react` on current item                        | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage say`                                                                   | progress card + `--status`                     | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage done`                                                                  | done card + `--done`                           | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage ask "A\|B"` / `--ask` / `--multi`                                      | needs card + `--done`                          | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage skip [note]`                                                           | mark skip, clear react                         | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage hold [note]`                                                           | mark in-progress                               | triage.rs:`Ctx::triage`                                 | present   | Rust adds the held-thread check-back on top.                                                                                                          |
| `triage read`                                                                  | `thread(root)`                                 | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage --item <id>`                                                           | pick from `items`                              | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage` flag passthrough (`--card --plain --title --field --session --image`) | `withFlags`                                    | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage` unknown flag rejection                                                | `/^--\w/`                                      | triage.rs:`Ctx::triage`                                 | present   |                                                                                                                                                       |
| `triage` inline local image paths → attachments                                | lifted unless `--plain`                        | triage.rs:`lift_image_paths`                            | different | Rust lifts when a card is set. Differs only for `--plain --card K` (Node: no lift; Rust: lift).                                                       |
| Unknown command → usage, exit 2; error → exit 1                                | `cmds` table                                   | cli.rs:`run`, `exec`                                    | present   | Rust adds `serve` and `config`.                                                                                                                       |
| `scripts/discord/triage` wrapper                                               | `exec node discord.mjs triage`                 | scripts/discord/triage (+ `triage.cmd`)                 | present   | Resolves `FROGG_DISCORD_BIN`, PATH, then local build.                                                                                                 |

### Discord I/O

| Item                                                   | Node                                                            | Rust (file:fn)                                               | Status  | Notes                                                                     |
| ------------------------------------------------------ | --------------------------------------------------------------- | ------------------------------------------------------------ | ------- | ------------------------------------------------------------------------- |
| 429 retry                                              | 5 retries, `retry_after`+100 ms                                 | discord.rs:`Discord::call`                                   | present |                                                                           |
| Error on non-2xx with body                             | `throw`                                                         | discord.rs:`Discord::call`                                   | present |                                                                           |
| Multipart upload (`payload_json`, `files[i]`)          | FormData                                                        | discord.rs:`Discord::call`                                   | present |                                                                           |
| Paged reads                                            | first run latest 50; else 100/page up to limit                  | discord.rs:`fetch_after`                                     | present |                                                                           |
| Forwarded text (`message_snapshots`)                   | `text()`                                                        | discord.rs:`text`                                            | present |                                                                           |
| Attachment download                                    | `<state>/attachments/<id>/`, sanitize, `.part`, skip failed     | discord.rs:`download`                                        | present |                                                                           |
| Message summary JSON                                   | `summarise()`                                                   | read.rs:`summarise`                                          | present | Same fields.                                                              |
| Thread replies                                         | parallel per tracked thread, allowlist                          | read.rs:`thread_replies`                                     | present |                                                                           |
| Answers: button picks `ask:`/`askm:`                   | `pickedButton`, `answers()`                                     | cards.rs:`picked_button`; read.rs:`answers`, `button_answer` | present |                                                                           |
| Answers: legacy number reacts                          | reaction users lookup                                           | read.rs:`answers`                                            | present |                                                                           |
| Ask expiry                                             | 7 days                                                          | read.rs:`answers`                                            | present |                                                                           |
| Plain chunking                                         | 1900, prefer newline                                            | cards.rs:`chunks`                                            | present |                                                                           |
| Ask buttons layout                                     | 5/row, danger red, labels 80/100                                | cards.rs:`ask_rows`                                          | present |                                                                           |
| Card layout                                            | icon header, label, `<t:R>`, `---` sections, dedent, caps       | cards.rs:`card`, `dedent`, `strip_head`                      | present |                                                                           |
| Progress card edit-in-place                            | PATCH while latest, else DELETE + POST                          | card_reply.rs:`post_card`                                    | present |                                                                           |
| Progress step log                                      | `progressLog` per thread                                        | card_reply.rs:`post_card`                                    | present |                                                                           |
| Plain reply drops open progress card                   | `delete progressCard[tid]`                                      | reply.rs:`post_plain`                                        | present |                                                                           |
| Agent rename on thread create                          | `DISCORD: <topic>` (60)                                         | reply.rs:`rename`; triage.rs:`agent_name`                    | present |                                                                           |
| Status hand-over (`statusOn`)                          | `--status`                                                      | reply.rs:`take_over_status`; status.rs:`react`               | present | Rust logs instead of failing when the holder is gone.                     |
| Settle: asks → "✅ Answered", mark, clear thread burst | `--done` path                                                   | reply.rs:`settle`                                            | present |                                                                           |
| Single status react                                    | add first, then remove others                                   | status.rs:`set_react`                                        | present |                                                                           |
| Card status line follows react                         | `cardStatus`                                                    | status.rs:`card_status`; cards.rs:`restatus`                 | present |                                                                           |
| 👀 seen without downgrade                              | `seen()`                                                        | status.rs:`seen`                                             | present |                                                                           |
| Typing indicator                                       | detached child, `typing-<agent>.json`, stop on next react/reply | ctx.rs:`typing_start`, `typing_stop`, `spawn_detached`       | present | Rust also detaches on Windows.                                            |
| Superseding asks on a typed reply                      | `supersedeAsks`: disable buttons, mark answered                 | —                                                            | missing | Rust leaves stale ask buttons clickable after the user answered in words. |

### State and ledger

| Item                                       | Node                                                                                | Rust (file:fn)                      | Status  | Notes                                             |
| ------------------------------------------ | ----------------------------------------------------------------------------------- | ----------------------------------- | ------- | ------------------------------------------------- |
| State dir                                  | `FROGG_DISCORD_STATE_DIR`, else `~/.frogg/discord-triage`                           | config.rs:`default_state_dir`       | present |                                                   |
| Atomic save                                | tmp + rename                                                                        | state.rs:`Store::save`              | present | Rust adds uuid tmp name and Windows rename retry. |
| `state.lock`                               | mkdir lock, 5 s stale, 20 ms poll                                                   | state.rs:`DirLock`, `Store::mutate` | present |                                                   |
| Unmodelled keys kept                       | plain JSON                                                                          | state.rs:`State.extra` (flatten)    | present |                                                   |
| Fresh state shape                          | `{cursor:null, ledger:{}, agent:null}`                                              | state.rs:`State::fresh`             | present |                                                   |
| Ledger statuses                            | done, skip, in-progress, needs-user                                                 | ledger.rs:`mark`                    | present |                                                   |
| Ledger fields                              | threadId, repliedAt, threadCursor, agentId, open, authorId, react, closed, note, at | state.rs:`Ledger`                   | present |                                                   |
| `items` (cap 300) and `current` per agent  | `commit()`                                                                          | dispatch.rs:`commit`                | present |                                                   |
| `FROGG_AGENT_ID` scoping                   | `ME`                                                                                | ctx.rs:`Ctx.me`, `me_key`           | present |                                                   |
| Legacy `sent`/`steered`/`pulled` migration | `migrateSent`                                                                       | dispatch.rs:`migrate_sent`          | present |                                                   |

### Dispatch and agents

| Item                                                                                                   | Node                                                                               | Rust (file:fn)                                    | Status    | Notes                                                                                                                                                                                                 |
| ------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------- | ------------------------------------------------- | --------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Routing: reply/answer → thread owner                                                                   | `threadJob`                                                                        | route.rs:`route`                                  | present   |                                                                                                                                                                                                       |
| Routing: follow-up joins pending post's agent                                                          | `pending.findLast`                                                                 | route.rs:`route`                                  | present   |                                                                                                                                                                                                       |
| Routing: one new job per author                                                                        | `post:<authorId>`                                                                  | route.rs:`route`                                  | present   |                                                                                                                                                                                                       |
| Context replies (reply to a person) and hold                                                           | `held`                                                                             | route.rs:`route`                                  | present   |                                                                                                                                                                                                       |
| Skip posts already handed to an agent                                                                  | `!ledger.agentId`                                                                  | route.rs:`route`                                  | present   |                                                                                                                                                                                                       |
| Owner status → steer (busy) / wake (idle, archived)                                                    | `agentStatus`, `steer`                                                             | dispatch.rs:`deliver`; agents.rs:`agent_status`   | present   |                                                                                                                                                                                                       |
| Steer failure → spawn new agent                                                                        | `.then(..., false)`                                                                | dispatch.rs:`deliver`                             | present   |                                                                                                                                                                                                       |
| Image steer fallback to text                                                                           | catch + resend                                                                     | agents.rs:`Ctx::steer`                            | present   |                                                                                                                                                                                                       |
| Reacts after delivery (👀 busy, 🤔 otherwise; answered ask cards too)                                  | `answerHeads`                                                                      | dispatch.rs:`deliver`, `all_heads`                | present   |                                                                                                                                                                                                       |
| Commit only after delivery                                                                             | `commit()`                                                                         | dispatch.rs:`commit`                              | present   |                                                                                                                                                                                                       |
| Cursor stops before failed/held post                                                                   | `stop`/`upTo`                                                                      | dispatch.rs:`deliver`                             | present   |                                                                                                                                                                                                       |
| Up to 5 passes; reopened thread forces another                                                         | loop                                                                               | dispatch.rs:`dispatch_locked`, `dispatch_pass`    | present   |                                                                                                                                                                                                       |
| Closed/reopened thread sweep (30-day window)                                                           | `sweepClosed`                                                                      | ledger.rs:`sweep_closed`                          | present   | Also live on THREAD_UPDATE (ledger.rs:`on_thread_update`).                                                                                                                                            |
| Spawn options                                                                                          | claude, opus, low, bypassPermissions, `labels.role`, title `DISCORD: <topic>` (40) | agents.rs:`Ctx::spawn`; config.rs:`AgentSettings` | present   | Configurable in Rust (`agent.*`).                                                                                                                                                                     |
| `paz` provider account                                                                                 | `paz()`                                                                            | config.rs:`Settings::provider_account_id`         | present   | Name or id configurable.                                                                                                                                                                              |
| Shared "Discord triage" workspace, recreate if gone                                                    | `spawn()`                                                                          | agents.rs:`Ctx::spawn`                            | present   |                                                                                                                                                                                                       |
| Reap idle triage agents                                                                                | `reapIdle()`                                                                       | agents.rs:`reap_idle`                             | present   | Base behaviour only; see next row.                                                                                                                                                                    |
| Reap guard: skip agents with a live child (`frogg.parent-agent-id`)                                    | `busyParents`                                                                      | —                                                 | missing   | Rust archives an idle parent whose worker is still running; archiving cascades to the child.                                                                                                          |
| Reap stray triage workspaces                                                                           | `reapWorkspaces`                                                                   | agents.rs:`reap_workspaces`                       | present   |                                                                                                                                                                                                       |
| Archive owner on close (not if busy or self)                                                           | `archiveOwner`                                                                     | ledger.rs:`archive_owner`                         | present   |                                                                                                                                                                                                       |
| Watchdog: silent owner gets a thread note and a wake (`watchdogAt`)                                    | `watchdog()`                                                                       | —                                                 | missing   | Rust's check-back covers held (`in-progress`) items only, not open items whose owner stopped without `triage done`.                                                                                   |
| Prompt text: first head, wake head, HOWTO                                                              | `firstHead`, `WAKE_HEAD`, `HOWTO`                                                  | prompt.rs:`first_prompt`, `wake`                  | present   |                                                                                                                                                                                                       |
| Per-message block (`[post]`, `[context]`, `[reply … in thread]`, files, `HH:MM UTC`)                   | `line()`                                                                           | prompt.rs:`Ctx::line`                             | present   |                                                                                                                                                                                                       |
| Answer lines                                                                                           | `[answer to ask …] X picked N "L"`                                                 | prompt.rs:`render`                                | present   |                                                                                                                                                                                                       |
| Inline images ≤ 4 MB, base64                                                                           | `imagesOf`                                                                         | prompt.rs:`images_of`                             | present   |                                                                                                                                                                                                       |
| Relay authorship: per-author prompts stamped `onBehalfOf` (relay.mjs `whoOf`, `mergeParts`, `prompts`) | `relays()`, `prompts()`, `steer` per prompt                                        | —                                                 | missing   | Rust sends one unstamped prompt (`on_behalf_of: None`); Frogg shows the bridge, not "<author> via Discord". Includes the spawn's follow-up steer of later authors and the answer-author id borrowing. |
| `features.messageOnBehalfOf` detection                                                                 | `relays()`                                                                         | — (daemon.rs keeps `server_info`)                 | missing   | Needed by the row above.                                                                                                                                                                              |
| Daemon client                                                                                          | imports CLI dist (`FROGG_CLI_DIST`), `FROGG_LISTEN`, 30 s                          | daemon.rs:`Daemon`                                | different | Native WebSocket client with device credential, password or local token; 60 s request timeout. By design.                                                                                             |

### Settings, env and deployment

| Item                                        | Node                                                                  | Rust (file:fn)                                                | Status    | Notes                                                                                                                                  |
| ------------------------------------------- | --------------------------------------------------------------------- | ------------------------------------------------------------- | --------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `DISCORD_BOT_TOKEN`                         | env, else plugin `botToken`                                           | config.rs:`Settings::resolve`                                 | present   | `plugin.json` sits between env and plugin settings.                                                                                    |
| `DISCORD_CHANNEL_ID`                        | env, else plugin `channelId`                                          | config.rs:`Settings::resolve`                                 | present   |                                                                                                                                        |
| `allowedUserIds`                            | plugin settings, comma list                                           | config.rs:`Settings::resolve`, `parse_ids`                    | present   | Also accepts arrays.                                                                                                                   |
| Plugin settings fallback path               | `~/.frogg-beta/plugins/data/frogg.discord/settings.json` only         | config.rs:`plugin_settings_path`                              | different | Rust tries `FROGG_DISCORD_SETTINGS`, `$FROGG_HOME`, `~/.frogg`, then `~/.frogg-beta`. Picks a different file when both homes have one. |
| Agents' cwd                                 | `FROGG_DISCORD_REPO`, else the script's repo root                     | config.rs:`Settings::resolve` (`repo`)                        | different | Rust default is the process cwd. Under systemd that is `$HOME` unless `repo` is set.                                                   |
| `FROGG_SERVER_ID` / `$FROGG_HOME/server-id` | `serverId()`                                                          | config.rs:`Settings::resolve`                                 | present   | Rust also remembers the daemon's `server_info` id.                                                                                     |
| `FROGG_LISTEN`                              | daemon host                                                           | config.rs:`Settings::resolve`                                 | present   | `plugin.json` `daemon.url` wins over it.                                                                                               |
| `FROGG_HOME`                                | server-id path                                                        | config.rs:`frogg_home`                                        | present   | Rust also uses it for `config.json` and `local-token`.                                                                                 |
| `FROGG_CLI_DIST`                            | CLI client location                                                   | —                                                             | different | Not needed: native client. Counted under the daemon client row; listed here for completeness only.                                     |
| Systemd unit + hourly timer                 | oneshot `dispatch`, boot +5 min, hourly, `Persistent`                 | scripts/discord/systemd/frogg-discord-plugin.service; live.rs | different | Replaced by `serve` (gateway, event-driven, `Restart=on-failure`). No interval run.                                                    |
| Triage checkout refresh                     | `ExecStartPre` `git fetch` + `checkout --detach origin/main` each run | —                                                             | different | The service never refreshes `~/.frogg/discord-triage/repo`, so agents read a stale `.claude/agents/discord-triage.md` and wrapper.     |
| `install-service.sh`                        | creates the triage worktree, installs and enables the timer           | scripts/discord/install-plugin.sh                             | present   | Builds, installs the binary and unit, disables the old timer. Does not create the triage worktree (cut-over assumes it exists).        |
| `relay.test.mjs`                            | authorship unit tests                                                 | —                                                             | missing   | Comes with the relay rows; counted there, not separately.                                                                              |

Count notes: the `FROGG_CLI_DIST` and `relay.test.mjs` rows are cross-references and are not counted;
the totals above cover the other 111 rows.

### Rust-only (not in Node)

Gateway session with resume and zombie detection (gateway.rs), event carry and retry backoff
(events.rs, live.rs), click acks and pick recording (click.rs, replaces the plugin listener),
channel scoping (scope.rs), held-thread check-backs (checkback.rs), `dispatch.lock`, web UI and
daemon pairing (serve.rs), `config` verb, Windows support.

## Missing items — implementation order

1. **Reap busy-parent guard** (S). agents.rs:`reap_idle`: build the set of `labels["frogg.parent-agent-id"]` from non-archived running/initializing agents in the same `fetch_agents` result and skip those ids.
2. **Watchdog for silent owners** (M). New `watchdog.rs`: after each catch-up and each event delivery, for ledger entries `open && !status && !closed && !watchdogAt && agentId`, skip running owners and busy parents, set `watchdogAt` in `extra`, post the `-#` note via `reply`, then `steer` the wake prompt. Share the busy-parent helper from item 1.
3. **Supersede open asks on a typed reply** (S). dispatch.rs:`deliver`: before `commit`, for asks with `buttons && !answered` whose root has a reply in the job and no pick, PATCH the message with every non-link button and select disabled, then mark `answered`.
4. **Relay authorship (`onBehalfOf`)** (M). New `relay.rs` porting `whoOf`, `onBehalfOf` (64/80-char clips), `merge_parts`, `prompts`; prompt.rs returns parts (`who`, lines, images) instead of one string; `deliver` and `spawn` send one prompt per author run (spawn steers the rest, logging failures); `daemon.rs` exposes `features.messageOnBehalfOf` from `server_info`; port the six `relay.test.mjs` cases as unit tests.
5. **Triage checkout refresh** (S). Before a spawn (throttled, for example once per catch-up), run `git -C <repo> fetch -q origin <branch>` and `checkout -q --detach origin/<branch>` when `repo.refresh` is set. Alternatively an `ExecStartPre` pair in `frogg-discord-plugin.service` plus a periodic restart; the in-process option keeps it fresh without restarts.
6. **Default agents' cwd** (S). config.rs:`Settings::resolve`: when neither env nor `repo` is set, use `~/.frogg/discord-triage/repo` if it exists, then the process cwd.
7. **Plugin settings path order** (S). Keep the listener's order but log the chosen path in `config`, and document the change from `~/.frogg-beta`. No code change beyond the log line.
8. **Inline image lift with `--plain --card`** (S). triage.rs: lift only when `!plain`, matching Node.

The daemon client and the timer-to-service rows are deliberate and need no work.

## Config proposal

Extend the existing `plugin.json` (`PluginConfig` in config.rs; `FROGG_DISCORD_CONFIG` or
`<state dir>/plugin.json`). It stays JSON, so the web UI keeps writing it and nothing new is
parsed. Every key is optional; an absent key falls back as today (env, then the frogg.discord
plugin settings, then the default shown). New sections use the same `camelCase`,
`#[serde(default)]`, `skip_serializing_if = "Option::is_none"` pattern, and the UI only writes
keys the user changed.

Env overrides follow one rule: `FROGG_DISCORD_<SECTION>_<KEY>` in upper snake case (for example
`FROGG_DISCORD_CHECKBACK_EVERY_MINS`). The existing names stay as they are (`DISCORD_BOT_TOKEN`,
`DISCORD_CHANNEL_ID`, `FROGG_DISCORD_REPO`, `FROGG_LISTEN`, `FROGG_PASSWORD`,
`FROGG_DISCORD_UI_LISTEN`, `FROGG_SERVER_ID`). Precedence per key: env, `plugin.json`, plugin
settings, default.

Full example with the defaults (existing keys first, new sections after):

```json
{
  "botToken": "set-in-the-ui",
  "channelId": "123456789012345678",
  "allowedUserIds": ["111111111111111111"],
  "repo": "~/.frogg/discord-triage/repo",
  "uiListen": "127.0.0.1:7464",
  "uiKey": "generated-on-first-start",
  "daemon": {
    "url": "127.0.0.1:9999",
    "credential": "set-by-pairing",
    "deviceName": "<host> frogg-discord plugin",
    "serverId": "remembered-from-server-info"
  },
  "agent": {
    "provider": "claude",
    "model": "opus",
    "thinkingOptionId": "low",
    "modeId": "bypassPermissions",
    "providerAccountId": null,
    "providerAccountName": "paz",
    "namePrefix": "DISCORD: ",
    "workspaceTitle": "Discord triage"
  },
  "repoRefresh": {
    "enabled": false,
    "branch": "main"
  },
  "relay": {
    "onBehalfOf": true
  },
  "reap": {
    "idleAgents": true,
    "strayWorkspaces": true
  },
  "watchdog": {
    "enabled": true
  },
  "checkBack": {
    "everyMins": 20,
    "maxChecks": 36
  },
  "asks": {
    "expireDays": 7
  },
  "attachments": {
    "inlineImageMaxBytes": 4000000
  },
  "retry": {
    "minSecs": 5,
    "maxSecs": 300
  }
}
```

Notes:

- `relay.onBehalfOf` is still gated on the daemon's `features.messageOnBehalfOf`; `false` forces the
  single unstamped prompt.
- `checkBack`, `asks`, `attachments` and `retry` turn today's constants (checkback.rs `EVERY_MINS`,
  `MAX_CHECKS`; read.rs week; prompt.rs 4 MB; live.rs `RETRY_MIN`/`RETRY_MAX`) into settings. Values
  out of range are clamped and logged, never fatal.
- Secrets (`botToken`, `daemon.credential`) stay write-only in the UI and the file stays mode 0600.

## Beyond parity

- **Slash commands**: `/triage status`, `/triage close`, `/triage reassign` in the channel, so a
  human can steer without the CLI.
- **Per-thread model choice**: a `[model:fable]` tag or a button on the first card picks the
  agent's model or effort for that thread.
- **Digest card**: a pinned, edited-in-place card listing open, held and needs-user items with
  links, refreshed after each delivery.
- **Rate-limit buckets**: honour `X-RateLimit-*` headers per route instead of only reacting to
  429s, so react bursts never stall.
- **Metrics endpoint**: `/api/metrics` in the UI (deliveries, retries, spawn and steer counts,
  gateway reconnects) for the Frogg plugin page.
- **Multi-channel**: `channels: []` with per-channel repo and agent settings, one gateway
  session.
- **Attachment retention**: prune `attachments/<id>/` for closed threads past an age.
