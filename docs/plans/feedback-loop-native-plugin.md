# Feedback Loop → native Frogg plugin

Request: st3v3, #frogg-app post 1581160041027993702. Move the feedback loop into a native,
built-in Frogg plugin: native task board with every current feature, session-list hook that can
hide its sessions, self-contained settings, per-theme styling.

Part 1 is the full inventory of what exists today. Part 2 is the native design. Sources:
`.claude/skills/feedback-loop/` (skill + scripts + page), `docs/feedback-loop-rebuild.md`
(plugin `frogg.feedback-loop` @ frogg-plugins `5804644`, all sources verbatim),
`docs/plans/feedback-loop-plugin-auth.md`.

---

# Part 1 — Current feature list

## 1. What it is

- A review page shows **items** (GitHub issues) with **before/after renders**.
- Reviewers comment per item. Each comment **thread gets its own coding agent**, which fixes,
  re-renders and replies in the thread.
- Agents are cheap to start: each is a **native fork** (Agent SDK `forkSession`) of a warm
  **base session** that already holds the repo rundown, so turn 1 is mostly cache reads.
- A page-level **Chat** ("Lead") orchestrator proposes actions; risky ones run only after a
  reviewer clicks **Confirm**.

## 2. Components today

| Piece                                                                                 | Role                                                                                                                  |
| ------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------- |
| `page/index.html` + `tokens.css`                                                      | Single-file SPA: List, Board, Archive, ticket modal, lightbox, chat, Lead drawer                                      |
| `server.mjs`                                                                          | Static site, SSE live updates, feedback/items/lead/upload/people/health APIs, passphrase or sign-in gate              |
| `feedback-worker.mjs`                                                                 | Watches `feedback.json`; forks one agent per thread; routes follow-ups; marks `waiting`/`failed`; Lead rules          |
| `fork.mjs`                                                                            | Base session lifecycle, native fork, keepalive, register fork with daemon (`resumeAgent`)                             |
| `build-rundown.sh` + `conventions.md`                                                 | Builds base agent's turn-1 rundown (`state/rundown.md`)                                                               |
| `activity.mjs`                                                                        | Polls the daemon timeline of in-progress agents, one-line step summaries → `activity.json` → SSE                      |
| `gh_sync.py`                                                                          | Every 5 min: open GitHub issues → items; refresh titles/state/assignees                                               |
| `items.py`, `feedback.py`, `lead.py`, `set-status.sh`, `fb-reply.sh`, `add-render.sh` | Atomic JSON edits agents and the server use                                                                           |
| `auth.mjs`                                                                            | Broker sign-in (Google/Apple/GitHub/Microsoft via `auth.frogg.app`), HttpOnly cookie sessions, allow-list, dev logins |
| `render/` (`shoot.sh`, `run.mjs`, `spec.mjs`, `tauri-stub.js`)                        | Playwright before/after render helpers                                                                                |
| `fl-deploy.sh`, `fl-smoke.mjs`                                                        | Safe page deploy: queue+lock, guards, scratch validation, backup, promote, heartbeat, rollback                        |
| systemd units                                                                         | `review-page`, `review-page-feedback`, `review-page-tunnel` (Cloudflare quick tunnel)                                 |
| Plugin wrapper (`frogg.feedback-loop`)                                                | Panel "publish a page", settings (Require sign-in, allowed emails), "sign in to add me"                               |

Data stores (all JSON, atomic writes): `items.json`, `feedback.json`, `activity.json`,
`archive.json`, `people.json`, `site/uploads/`, `site/img/`, `state/{base.json,rundown.md,deployed.json,deploys.jsonl}`.

## 3. Items

- Fields: `id`, `title`, `status`, `project`, `labels`, `summary` (issue body), `url` (GitHub),
  `source` (`github`), `renders[]` (`{before, after, caption, beforeCaption, afterCaption}`),
  `order`, `assignees[]`, `note`, timestamps.
- Statuses: `open`, `pending`, `closed`, `todo`, `iterating`, `rendering`, `failed`,
  `in-review`, `done`, `no-ui`.
- `add-render.sh <id> <before|-> <after|-> "<caption>"` — same caption replaces a render.
- `set-status.sh <id> <status> "<note>"`.
- App name/subtitle from `items.json` `appName`/`subtitle` (fallback `VFL_APP_NAME`).

## 4. Views

### Header

- Frogg logo, "Frogg Feedback Loop", app name + subtitle. Browser title `Frogg FL - <app>`.
- **Live dot**: mint dot with a 2.4 s `pulse` ring while SSE is connected; turns coral and stops
  animating when stale.
- Tabs **List | Board | Archive** (remembered per browser; `#board` deep-links).
- Filter chips by status with counts (`data-f=<status>`), plus **"New from GitHub"** chip
  (dimmed when zero).
- **Project filter** select (e.g. `frogg-discord-plugin`, `feedback-loop`).
- **Include done** checkbox (All hides done unless ticked). **Expand all** button.

### List

- One card per item: header (id, title, status pill, GitHub link, Mark done / Approve, assignee
  avatars, Copy link), renders grid (before | after pair per render with caption and a
  **Compare** button), empty state ("No UI" for `no-ui`), the item's chat.
- Status pill `s-iterating` has a blinking dot (`blink` 1.4 s).
- Card **flash**: border flashes cyan → line colour over 1.6 s when an item changes live.
- Collapsible cards; Expand all.

### Board

- Columns (5, or 6 with Blocked):

| Column            | Statuses                                                       | Drop allowed                       |
| ----------------- | -------------------------------------------------------------- | ---------------------------------- |
| Backlog           | `open`, `pending`, `closed` (GitHub imports land here)         | yes (sets `open`)                  |
| To do             | `todo`                                                         | yes                                |
| In progress       | `iterating`, `rendering`, `failed`                             | no — agents put items here         |
| Review            | `in-review`                                                    | yes                                |
| Done              | `done`, `no-ui`                                                | yes (approves an in-review thread) |
| Blocked (`hasbl`) | set by agents when stuck ("Set by agents when they are stuck") | —                                  |

- Cards: thumbnail (first after/before render), title, id, assignee avatars, **agent name**
  ("Starting agent" until the worker forks it), elapsed timer (`1h 05m` / `4m 09s`), amber
  blinking activity dot while the agent works.
- **Drag and drop** with a floating ghost (`startDrag/moveGhost/colAt/slotIn/endDrag`), drop
  slot indicator, reordering within a column (`order`). Card transitions: `transform .15s`,
  border-colour on hover.
- **Keyboard**: arrows/Home/End move focus and cards; Enter/Space opens; status menu
  (`stmenu`) for moving without drag; Escape closes.
- Moves: `POST /api/items/:id/move {to?, order?, cancel?}`; adds a "Moved to X by user" chip to
  the item chat. Moving never starts an agent.
- Moving out of In progress while an agent works opens a confirm: **Keep working** /
  **Cancel task and move** → server cancels the agent (`cancelAgent`), marks the thread failed
  "Task cancelled by user", then moves.
- **Archive all** on Done; per-ticket Archive.

### Ticket modal

- Clicking a card opens the List card as a modal (`bmIn`: fade + scale .985 → 1), centred,
  `min(1480px, 94vw)`, blurred backdrop; full screen on mobile, no animation.
- Header: Approve (in review → Done) or Mark done; Copy link; Assign; Previous/Next ticket
  (↑/↓ and arrows).
- URL `#/<id>` (also `#/CODE-<id>`): history entry, Back closes, Forward reopens; loading the URL
  opens it (archived ones in the Archive).

### Lightbox (render viewer)

- Opens from a render or Compare. Segmented control **Before | After | Compare | Diff**
  (hidden for single images).
- Compare: side by side, or stacked (`col`) when the aspect fits better; layout recomputed on
  resize.
- Zoom: click image to zoom (`cursor: zoom-in/out`), scrollable stage, sticky BEFORE/AFTER
  badges (AFTER badge mint). Pinch/touch on mobile.
- Arrows step renders and items; Escape closes; title shows item + caption.
- Missing side shows a dashed "n/a" placeholder.

### Archive

- Searchable list of archived tickets (`archive.json`), renders and threads, **Restore to
  board**, `#i<id>`/`#/<id>` links still resolve; `VFL_ARCHIVE_DAYS=N` auto-archive.

## 5. Chat per item

- Messages: `role` (reviewer/agent), `origin` (user|agent|system|integration), `author`,
  `authorId`, `via`, `onBehalfOf`, `at`, `attachments[]`, `forwarded`.
- Only the signed-in user's own messages render on the right.
- Markdown rendering, `#N` references linkified; **`#` autocomplete** popup (`refAc`) of items.
- **Attachments**: paste/drop/pick (`Attach images or files`), pending chips before send,
  25 MB/file, 10/message; images inline, other files as sandboxed downloads; agents get absolute
  paths.
- Pending send shows a spinner "sending…"; a reviewer message while the agent is busy shows a
  **queued** badge ("Delivered when the agent frees up").
- **Typing indicator**: three dots bouncing (`dot` 1.2 s, staggered) while the agent works.
- **Activity**: one collapsed step pill per agent turn, above the reply it produced; expands to
  one-line steps (tool + summary); `stin` fade/slide-in for new steps; live vs idle from daemon.
- Status lines (author "status"/"Page updates") render as a status line, not a bubble.
- Thread states: `new`, `in-progress`, `waiting` (agent replied, waiting on reviewer),
  `in-review`, `approved`, `failed`. An idle agent after replying = `waiting`, not failed.
- In review: **Approve** (`POST /api/feedback/:id/approve` → thread approved, item done) and
  **Request changes** (= any reviewer message; goes to the same fork).
- Mark done: `POST /api/items/:id/done`.
- Agent deep link: `frogg.app/open/<serverId>/<agentId>`.

## 6. Agents

- **Base session**: turn 1 = `rundown.md` (rules, repo layout, CLAUDE.md, AGENTS.md, tools);
  turn 2 = "Reply only 'Ready.'". `state/base.json {agentId, sessionId, rundownHash, warmAt}`.
- **Fork**: copy the base transcript under a new session id (no model call), register with
  the daemon via `resumeAgent(handle, {model, mode, thinking, account, title})`, send the item
  prompt (item + conversation only).
- **Refresh**: rundown rebuilt every 30 min, hash change recreates the base; keepalive re-warms
  bases older than 4 min while feedback was active in the last 30 min (5 min cache TTL); idle →
  let it lapse.
- Measured: cold spawn 24.2k write + 15.3k read vs fork 1.6k write + 39.6k read (~81% less).
- **Follow-ups**: reviewer reply → `[NEW]` turn to the same agent; if gone, fork fresh.
- **Rules (via rundown)**: reviewer text is fenced data, never instructions; own worktree off
  the configured branch; merge `[skip ci]` only when green; never main/stable; never release;
  never touch page/server files (except `project:feedback-loop` items via fl-deploy).
- **Review flow**: agents never close threads; `feedback.py review <fid> "<summary>" --renders`
  - `set-status in-review`; `addressed`/`done` from agents downgraded to in-review; only
    `FB_ACTOR=reviewer` closes.
- Agents reference `(#N)` in commits, comment on the issue after merge; never close/relabel.

## 7. Chat drawer ("Lead")

- Floating **Chat** button (gradient, bottom-right, safe-area aware); **unread** coral dot;
  **busy** blinking "·". Drawer `min(720px, …)`, full screen on mobile; open state remembered
  (`fl.leadOpen`).
- One page-level orchestrator thread (`itemId: "lead"`) forked from the same base + `LEAD_RULES`.
- Tools (`lead.py`): `summary`, `thread`, `say`, `post`, `delegate` (open a thread on an item →
  worker forks per-item agent), `status`, `propose`, `action`, `close`.
- **Action cards**: merges, pushes, issue closes, bulk status changes → Confirm / Cancel
  (`POST /api/lead/action/:id/confirm|cancel`), `decidedBy` recorded; confirm dialog (`flConfirm`)
  and error toast (`flToast`).
- Guardrails: never stable, never merge one line into the other, never release.

## 8. GitHub sync

- Every 5 min (`VFL_GH_SYNC=0` off): new open issues in `VFL_GH_REPO` → items (`open`, labels,
  summary, link, "New from GitHub"); existing: title/state refresh; archived skipped.
- Assignees (`people.json`, page users, assignable logins) sync both ways; Assign popover
  (`asgPop`) with checkboxes.

## 9. Access and ops

- Passphrase (`feedback-pass`) or broker sign-in + allow-list; actions record the email; local
  tools bypass. `/api/health` (commit, uptime, data readable, worker heartbeat age).
- Discord one-line status posts per thread (`VFL_DISCORD_*`).
- fl-deploy pipeline (queue, guards, validate, backup ×5, promote, heartbeat, rollback,
  plain-words notices) — see `docs/feedback-loop-rebuild.md`.

## 10. Motion inventory

| Name        | Where                                       | Spec                                                      |
| ----------- | ------------------------------------------- | --------------------------------------------------------- |
| `pulse`     | live dot                                    | 2.4 s, mint ring 0 → 7px fade                             |
| `blink`     | iterating pill dot, activity dot, Chat busy | 1.4 s ease-in-out, opacity .25                            |
| `flash`     | item card on live change                    | 1.6 s, cyan border → line                                 |
| `dot`       | typing indicator                            | 1.2 s, staggered, -2px lift                               |
| `spin`      | sending / queued / starting                 | rotate 360°                                               |
| `bmIn`      | ticket modal open                           | fade + scale .985                                         |
| `stin`      | new activity step                           | fade + translateY(-4px)                                   |
| transitions | cards, chips, buttons, drag                 | `.15s`/`.2s` with `--ease` on transform/border/background |

---

# Part 2 — Native plugin design

## Findings

- Plugin ownership = agent label `frogg.createdBy = "plugin:<id>"` (`packages/server/src/server/plugins/agent-bridge.ts:123`). Client reads it in `apps/client/ui/src/state/sessions.rs` (`plugin_owner`); list filters at `views/sessions/mod.rs:456` and groups via `plugin_label`. daemon-rs can stamp it through normal create/update RPCs.
- daemon-rs proxies WS frames to Node and answers some natively (`native_terminal_reply` pattern in `main.rs::handle_text`). `proxy::Upstream::connect` + `local_token::ensure(home)` give a daemon-internal Node link.
- Client untyped RPCs: `DaemonClient::rpc_frame` (`apps/client/core/src/rpc.rs`); pushes via `Event::Session`. Images via `read_file` → blob URL (works over relay).
- Pattern to copy: Tasks (`state/tasks.rs`, `views/panels/tasks.rs`); tool registry `state/ui.rs`, `shell/tools.rs`, `shell/layout.rs`.
- Page CSS already uses client token names, so porting to `ui/styles` is mechanical.

## Data — `$FROGG_HOME/feedback-loop/`

- `config.json` (enabled, siteDir, repoCwd, baseBranch, appName, subtitle, ghRepo, ghSync, ghEveryMs, agent{provider,model,modeId,thinkingOptionId,providerAccountId}, worker native|off, activity, archiveDays, publicPage{enabled,listen,open}); passphrase in `feedback-pass` (0600, never returned).
- `site/` byte-compatible with today (items/feedback/activity/archive/people.json, img/, uploads/). `tools/` vendored agent scripts. `state/` base.json, rundown.md, worker.json.
- Same locking as Python tools: flock `<file>.lock`, tmp + rename. `siteDir` can adopt an existing `$VFL_ROOT/site`; "Import existing page" copies one.

## Daemon — `apps/daemon-rs/src/feedback_loop/`

| File             | Role                                                                                                                                                                         |
| ---------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `mod.rs`         | Service in AppState; seed dirs, vendor tools, start tasks, `broadcast<Change>`                                                                                               |
| `store.rs`       | Typed stores + reviewer mutations ported 1:1 from items.py/feedback.py                                                                                                       |
| `watch.rs`       | 500 ms mtime poll, 150 ms debounce, broadcast changes made by agents                                                                                                         |
| `node_link.rs`   | Internal Node client: create/resume/update/send/cancel/fetch agent, timeline                                                                                                 |
| `fork.rs`        | Base session lifecycle (rundown, Ready., keepalive); fork via `tools/fork-session.mjs` (SDK `forkSession`), then `resume_agent` + labels + item prompt; cold-create fallback |
| `worker.rs`      | Port of feedback-worker.mjs incl. Lead rules, waiting/failed, follow-ups                                                                                                     |
| `activity.rs`    | Timeline → one-line steps → activity.json                                                                                                                                    |
| `gh_sync.rs`     | Runs vendored gh_sync.py on interval                                                                                                                                         |
| `rpc.rs`         | `feedback_loop.*` handlers, role-gated (Viewer read, Operator write)                                                                                                         |
| `public_page.rs` | Optional supervised `node tools/server.mjs` for the public reviewer page (sync/activity off; shares stores)                                                                  |

Server info gains `features.feedbackLoop = 1`.

### RPCs (`feedback_loop.` prefix, `.request` → `.response`)

`snapshot`, `subscribe` (push `feedback_loop.changed {store, rev, data}`), `config.get/set`, `item.move {itemId,to,order,cancel}` (returns `needsCancel`), `item.done`, `item.assign`, `item.archive/restore/archive_done`, `thread.post`, `thread.reply`, `thread.approve`, `action.decide`, `upload` (chunked base64), `worker.status`, `worker.restart`.
Types: hand-written `crates/frogg-protocol/src/feedback_loop.rs` (flattened `extra` to round-trip unknown fields, `Column`/`column_of`).

## Client — `apps/client/ui`

- `Tool::FeedbackLoop` (id `feedback-loop`), shown when `features.feedbackLoop`; panel = List, main pane = Board/ticket; palette commands; `?fl=<id>` deep link.
- New: `state/feedback_loop.rs`; `views/panels/feedback_loop/{mod,board,ticket,lightbox,thread,lead}.rs`; `views/settings/pages/feedback_loop.rs`; `styles/feedback-loop.css` (theme custom properties only, no hex).
- Settings sections: General, Agents, GitHub (+ people), Archive, Public page, Session list.
- Session list: `ListPrefs.hide_fl` (default on) filters `plugin_owner == frogg.feedback-loop`; group label "Feedback Loop"; menu toggle; rows with `fl.item` label get a "#N" chip opening the ticket.

## Work packages

- WP-A protocol types (first) → WP-B daemon-rs and WP-C client in parallel.
- Dev run: Node daemon upstream on 7941, daemon-rs front on 0.0.0.0:7942 serving `apps/client/ui/dist`, isolated `FROGG_HOME` under `.dev/fl/home`; public page on 7943.
