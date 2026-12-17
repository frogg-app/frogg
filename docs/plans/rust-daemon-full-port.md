# Rust daemon: full port of the TypeScript daemon

Goal: `apps/daemon-rs` reaches feature parity with the TypeScript daemon in `packages/server`
so Node is no longer needed to run a Frogg Next daemon. This continues phases 3–6 of
[rust-rebuild.md](rust-rebuild.md); CI requirements stay in
[rust-switch-ci-contract.md](rust-switch-ci-contract.md). Frogg Next line only (`frogg-next`);
nothing here lands on `main` or `stable`.

## Where things stand

- **TS daemon:** `packages/server/src` is roughly 204k lines of non-test TypeScript. The core
  is `server/websocket-server.ts` (3.7k lines, connection and auth), `server/session.ts`
  (8.4k lines, per-connection RPC dispatch, plus 22 sub-handlers in `server/session/`) and
  `server/agent/agent-manager.ts` (5.7k lines, agent lifecycle).
- **Protocol:** `packages/protocol/src/messages.ts` defines the wire. There are about 83
  distinct `*_request` types, plus push events (agent updates, timeline, terminal and
  checkout streams) and binary frames (`packages/protocol/src/binary-frames`). Rust types are
  generated into `crates/frogg-protocol`. `apps/daemon-rs/src/generated_tests.rs` checks them,
  and `FROGG_RS_VALIDATE_PROTOCOL` turns on runtime validation.
- **Rust daemon:** `apps/daemon-rs/src` is about 5.9k lines. It is the default front on Frogg
  Next (`FROGG_RS_FRONT=0` opts out). It terminates HTTP and WebSocket, supervises the Node
  worker (`supervisor.rs`, `pidlock.rs`, `sdnotify.rs`, `winproc.rs`), and forwards every
  frame it does not answer itself to Node (`proxy.rs`, `http_proxy.rs`). It answers `ping`
  and, when `FROGG_RS_NATIVE_TERMINALS` is set, `create_terminal`/`subscribe_terminal`
  natively (`main.rs` around lines 890–990, `terminals.rs`, `pty.rs`).

## Inventory and Rust status

Status: **done** means Rust serves it without Node, **partial** means some of it is in Rust
or it is still proxied but has a Rust building block, and **missing** means it is Node only.

### Transport, auth, process lifecycle

| Area                                         | TS source                                                                               | Rust                                                             | Status                                            |
| -------------------------------------------- | --------------------------------------------------------------------------------------- | ---------------------------------------------------------------- | ------------------------------------------------- |
| HTTP/WS listener, origin and Host allowlist  | `websocket-server.ts`, `listen-target.ts`, `hostnames.ts`                               | `main.rs`, `hostnames.rs`, `netclass.rs`                         | done                                              |
| Password/bearer auth, rate limit             | `auth.ts`, `auth-rate-limit.ts`, `local-token.ts`                                       | `auth.rs`, `local_token.rs`                                      | partial: no rate limiter in Rust                  |
| Device roles and per-op authorization        | `authorization/*` (`roles.ts`, `operation-permissions.ts`, `admission.ts`)              | `auth.rs` `Role`, `http_routes.rs` `required_role`               | partial: HTTP only; per-RPC table is in Node      |
| Pairing, claim, setup routes                 | `pairing-*.ts`, `claim-*.ts`, `setup-routes.ts`, `device-access-*.ts`, `bootstrap-auth` | `http_routes.rs` lists the routes; handlers proxied              | missing                                           |
| Identity, keypair, server id                 | `identity-route.ts`, `daemon-keypair.ts`, `server-id.ts`                                | proxied                                                          | missing                                           |
| Web UI static serving                        | `web-ui-server.ts`                                                                      | `web_ui.rs`                                                      | done                                              |
| Daemon config file and live reload           | `daemon-config-store.ts`, `persisted-config.ts`, `config.ts`                            | `daemon_config.rs`, `config.rs` (reads auth, origins, hostnames) | partial: `get/set_daemon_config` RPCs are proxied |
| Supervisor, PID lock, restart/shutdown       | `daemon-worker.ts`, `pid-lock.ts`, `supervisor-channel.ts`                              | `supervisor.rs`, `pidlock.rs`, `sdnotify.rs`                     | done (Rust supervises Node)                       |
| Ping/pong, liveness                          | `websocket-server.ts`                                                                   | `main.rs`                                                        | done                                              |
| Hello/session handshake, client capabilities | `session.ts`, `protocol/client-capabilities.ts`                                         | proxied                                                          | missing (blocks every native RPC, see phase 1)    |

### Session RPCs (from `messages.ts`)

| Group                   | Requests                                                                                                                                                                      | TS handler                                                                         | Status                                                                                                            |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------- |
| Terminals               | `create/kill/list/capture/subscribe/unsubscribe_terminal(s)`                                                                                                                  | `terminal/`, `session.ts`                                                          | partial: create and subscribe native behind a flag; list, kill and capture proxied                                |
| Agents: read            | `fetch_agents`, `fetch_agent`, `fetch_agent_timeline`, `fetch_agent_history`, `wait_for_finish`                                                                               | `session/agent-lifecycle`, `agent/agent-projections.ts`, `agent-timeline-store.ts` | missing                                                                                                           |
| Agents: write           | `create/resume/refresh/import/update/archive/delete/cancel_agent`, `send_agent_message`, `abort`, `agent_permission`, `set_agent_mode/model/thinking/feature`                 | `session/agent-config`, `agent/agent-manager.ts`, `agent/create-agent/`            | missing                                                                                                           |
| Providers               | `list_available_providers`, `list_provider_models/modes/features`, `get/refresh_providers_snapshot`, `provider_diagnostic`, `fetch_recent_provider_sessions`, `list_commands` | `session/provider`, `agent/provider-registry.ts`, `provider-snapshot-manager.ts`   | missing                                                                                                           |
| Workspaces and projects | `fetch_workspaces`, `open_project`, `archive_workspace`, `workspace_setup_status`, `start_workspace_script`, `read/write_project_config`, `project_icon`, `close_items`       | `workspace-registry*.ts`, `session/workspace-*`, `workspace-archive-service.ts`    | missing                                                                                                           |
| Worktrees               | `create_frogg_worktree`, `frogg_worktree_list/archive`, `validate_branch`, `branch_suggestions`                                                                               | `worktree-core.ts`, `worktree-bootstrap.ts`, `frogg-worktree-service.ts`           | missing                                                                                                           |
| Checkout/git            | `checkout_status/commit/push/pull/merge/merge_from_base/switch_branch`, `stash_*`, `subscribe/unsubscribe_checkout_diff`                                                      | `checkout/`, `checkout-diff-manager.ts`, `workspace-git-service.ts`                | missing                                                                                                           |
| Forge                   | `checkout_pr_create/merge/status`, `pull_request_timeline`, `github_search`, `forge_change`                                                                                   | `checkout/`, `session/ci-runs`                                                     | missing                                                                                                           |
| Files                   | `file_explorer`, `file_download_token`, `directory_suggestions`, uploads                                                                                                      | `file-explorer/`, `file-download/`, `file-upload/`                                 | partial: `/api/files/download` route exists in `http_routes.rs`, handler proxied; text search native in `search/` |
| Editors                 | `list_available_editors`, `open_in_editor`                                                                                                                                    | `session/files`                                                                    | missing                                                                                                           |
| Daemon control          | `restart_server`, `shutdown_server`, `get/set_daemon_config`                                                                                                                  | `session/daemon`                                                                   | partial: supervisor handles the `frogg:shutdown` path; RPCs proxied                                               |

### Subsystems with no Rust code yet

| Area                                         | TS source                                                                                                                                                                                                                                                   | Notes                                                                                                                   |
| -------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------- |
| Agent lifecycle and run state                | `agent/agent-manager.ts`, `agent-run-state.ts`, `agent-response-loop.ts`, `continuation-queue`, `interrupted-turns.ts`, `usage-limit-auto-resume.ts`, `clean-cut.ts`, `rewind/`                                                                             | Largest behavioural surface                                                                                             |
| Timeline store and streaming                 | `agent-timeline-store.ts`, `agent-stream-coalescer.ts`, `timeline-projection.ts`, `selective-timeline-delivery`                                                                                                                                             | Hot path for the client                                                                                                 |
| Providers                                    | `agent/providers/`: Claude (`claude/`, JS Agent SDK), Codex app-server (`codex-app-server-agent.ts`), OpenCode (`opencode-agent.ts`, server manager), ACP family (`generic-acp-agent.ts`, Cursor, Copilot, Kimi, Kiro, Trae), `pi/`, `omp/`, mock providers | Codex, ACP and OpenCode are JSON-RPC/HTTP over child processes and port directly; Claude needs a sidecar or stream-json |
| Provider accounts                            | `provider-accounts/`, `agent/provider-launch-config.ts`                                                                                                                                                                                                     | Env precedence rules have dedicated tests                                                                               |
| Persistence                                  | `agent/agent-storage.ts`, `workspace-registry.ts`, `workspace-script-runtime-store.ts`, `atomic-file.ts`, `migrations/`, `persistence-hooks.ts`                                                                                                             | JSON files under `FROGG_HOME`; Rust must read and write the same layout                                                 |
| Permissions                                  | `agent/permission-response.ts`, `voice-permission-policy.ts`, `access-policy.ts`, `security-posture.ts`                                                                                                                                                     | Tied to each provider's approval protocol                                                                               |
| MCP                                          | `agent/mcp-server.ts`, `mcp-shared.ts`, `runtime-mcp-config.ts`, `connector/connector-mcp-server.ts`, `browser-tools/`                                                                                                                                      | Frogg's own MCP server given to agents, plus connector MCP                                                              |
| Relay                                        | `relay-runtime.ts`, `relay-transport.ts`, `websocket/encrypted-relay-socket.ts`, `packages/relay` (E2EE)                                                                                                                                                    | Crypto must match `packages/relay/src/e2ee.ts` byte for byte                                                            |
| Voice and speech                             | `speech/`, `dictation/`, `companion/`, `notifications/` (TTS), `agent/stt-manager.ts`, `tts-manager.ts`                                                                                                                                                     | Local/remote STT/TTS backends, turn detection                                                                           |
| Plugins                                      | `plugins/` (`runtime.ts`, `runtime-v2.ts`, `plugin-service.ts`, `signing.ts`, `tar.ts`)                                                                                                                                                                     | Plugins are JS; the runtime needs a JS host (see risks)                                                                 |
| Push and notifications                       | `push/`, `agent-attention-policy.ts`                                                                                                                                                                                                                        |                                                                                                                         |
| Hub / remote executions                      | `hub/`                                                                                                                                                                                                                                                      | Daemon-to-daemon relationships                                                                                          |
| Managed processes, scripts, ports            | `managed-processes/`, `workspace-service-port-*.ts`, `script-proxy.ts`, `service-proxy.ts`, `script-health-monitor.ts`                                                                                                                                      | Rust already proxies HTTP (`http_proxy.rs`)                                                                             |
| Auto-archive, usage stats, tailscale, skills | `auto-archive-*`, `usage-stats/`, `tailscale/`, `skills/`                                                                                                                                                                                                   | Small, port late                                                                                                        |

### CLI-facing surface

`apps/cli/src/commands` (`agent`, `daemon`, `hub`, `permissions`, `plugins`, `project`,
`provider`, `script`, `terminal`, `trigger`, `workspace`, `worktree`, `onboard`) talks to the
daemon over the same WebSocket RPCs, so the CLI moves with the RPC groups above. The Rust binary's
own CLI (`apps/daemon-rs/src/cli.rs`) only handles `--supervise`, `--node`, `--worker` and
`--version`. `daemon start/status/stop` work through the front (rust-rebuild.md, phase 2
results). The pair page is native (`frogg-daemond --pair-page`, `pair_page.rs`); onboarding is a
Node CLI client whose pairing step still needs `server_info` and the claim-offer store from the worker.

## Phases

Each phase ships on `-next.N` behind a per-area env flag (`FROGG_RS_NATIVE_<AREA>=1`). The
flag flips to default-on once its parity suite passes, and is removed one release after
that. Until a phase is default-on, the Node worker keeps handling that area through `proxy.rs`.

### Phase 0: parity harness (S)

- Build a wire-level conformance runner. It drives the existing `daemon-e2e/*.e2e.test.ts`
  suites against a daemon URL rather than the in-process server, using the client in
  `packages/client`. Run the same suite against Node only, and against Rust with each
  `FROGG_RS_NATIVE_*` flag on.
- Add record/replay: a proxy tap in `proxy.rs` writes request/response/event triples for each
  session to JSONL, and a replayer diffs Rust answers against them, ignoring ids and timestamps.
- Make `FROGG_RS_VALIDATE_PROTOCOL` mandatory in CI so every native frame is
  schema-validated against `frogg-protocol`.
- **Exit:** the harness runs in `rust-daemon.yml` on Linux, with the Node-only baseline green.

### Phase 1: session layer in Rust (M)

- Port hello/session state, client capabilities, and the per-RPC authorization table
  (`authorization/operation-permissions.ts`). Mirror the TS exhaustiveness test as a Rust test
  over the generated request enum.
- Decision (open in rust-rebuild.md): Rust owns the session and forwards un-ported RPCs to
  Node over an internal channel carrying the session context. That replaces today's raw
  frame proxy.
- Default-on native terminals (list/kill/capture too) and the auth rate limiter.
  - **Landed:** `terminals.rs` keeps one terminal registry per daemon; terminals outlive
    connections and several clients can stream one. Create, subscribe, unsubscribe, input,
    kill, capture and rename are native for Rust-created terminals, and list and
    `terminals_changed` merge Node's terminals with Rust's. Snapshots are `TerminalState`
    JSON, restore frames, titles, exits, input-mode replay, size ownership, overflow
    catch-up and scrollback capture match the Node stack, and terminals of archived
    workspaces are killed. Default on since `rust:terminals` parity passed;
    `FROGG_RS_NATIVE_TERMINALS=0` hands terminals back to Node. Node keeps the terminals
    it creates (workspace scripts, provider sign-in) and every id it issued.
- **Session channel (landed):** the front shares a per-daemon secret with the worker
  (`front-channel.ts`; supervised: generated, fixed upstream: `FROGG_RS_CHANNEL_SECRET`).
  Sockets it dials carry the secret, how it authenticated the client and a connection id
  (`x-frogg-front-conn`); Node takes the front's authorization as final. Over loopback HTTP
  the front reads live state (`/internal/front/daemon-config`, `security`), runs session reads
  in the named socket's Node session (`/internal/front/session-request`: the session's own
  role, client capabilities and client id; the reply comes back over HTTP), and runs the claim
  and pairing-request store steps (`/internal/front/device-access`). Served by the front this
  way: `get_daemon_config`, `fetch_agents`, `fetch_agent`, `fetch_agent_timeline`,
  `fetch_agent_history`, `fetch_workspaces` (non-subscribing; subscribing variants stay on the
  socket so updates can't overtake the reply), owner `/api/setup/status`, `/api/setup/claim`,
  `/api/setup/request[/:pollId]`, `/api/auth/login` (the front checks the password; Node
  mints) and `/api/setup/offer` (the front gates and renders the QR; Node issues the offer).
  Browser callers get Node's CORS answer via `/internal/front/cors`. Still on Node:
  `/api/identity/proof` (daemon key, phase 5). Download tokens are Rust-owned (`downloads.rs`).
  The front resolves callers exactly as `access-policy.ts` does (X-Forwarded-For walked
  through `trustedProxies`, a forwarded loopback is public, no locality trust: every caller
  needs a device, the local token or the password), and `bootstrap-claim-gate` runs in parity.
- **Parity:** `session.lifecycle-boundary`, `websocket-server.*` origin, liveness and
  relay-reconnect tests run over the wire. `authorization/index.test.ts` gets a Rust twin.
  The parity harness runs the channel (`front-session-channel.e2e.test.ts` is in the suite).

### Phase 2: persistence and read paths (M)

- A Rust store crate that reads and writes the `FROGG_HOME` layout: agent records, timelines,
  workspace registry, script runtime store and daemon config. Writes are atomic, matching
  `atomic-file.ts`. Port `migrations/` as idempotent startup steps.
- Native: `fetch_agents/agent/agent_timeline/agent_history`, `fetch_workspaces`,
  `file_explorer`, `directory_suggestions`, `file_download_token` and `/api/files/download`,
  `get_daemon_config`, identity, pairing, claim and setup routes.
- Node stays the only writer for agent state. Rust reads it and watches for changes, so there
  is no split-brain while lifecycle remains in Node.
- **Parity:** replay recorded sessions. Run `agent-timeline-store.test.ts` and
  `timeline-projection.test.ts` fixtures as golden files against the Rust store. Run
  `pairing-*`, `claim-*` and `device-access-routes` tests over HTTP.
- **Progress:** `apps/daemon-rs/src/store/` reads agent records, the project and workspace
  registries, writes atomically like `atomic-file.ts`, follows Node's writes by fingerprint,
  and ports the timeline window and the workspace-id backfill (plan-only unless Rust owns
  state). Timeline goldens in `tests/fixtures/store/timeline` are checked against the TS store
  by `scripts/verify-timeline-goldens.ts`. `FROGG_RS_NATIVE_STORE=1` loads the store and
  plans migrations at startup. The live-state reads (agents, workspaces, daemon config) and
  the claim and pairing routes are served over the phase 1 session channel, since Node builds
  them from in-memory state a disk-only answer would diverge from.

### Phase 3: workspaces, worktrees, git, scripts (L)

- Workspace registry writes, reconciliation, worktree create/bootstrap/archive, checkout
  RPCs, diff subscriptions, stash, forge/PR (shell out to `git`/`gh` like TS does), managed
  processes, script runtime, port allocator, and service/script proxy.
- **Parity:** `git-operations`, `checkout-*`, `workspace-*` e2e (including
  `workspace-same-cwd-isolation`, `workspace-create-*`), and `worktree-core.posix` fixtures
  over the wire. Diff the on-disk registry after each run.
- **Status:** native under `FROGG_RS_NATIVE_WORKSPACES=1` (`apps/daemon-rs/src/workspaces/`):
  stash, checkout status/commit/push/pull/merge/merge-from-base/switch/rename/discard,
  commits list and commit file diff, branch validation and suggestions, diff subscriptions
  (polled fingerprint, highlighted with the Rust client's lexer), `frogg_worktree_list`,
  and GitHub forge RPCs (PR create/status/merge/auto-merge, timeline, checks, CI runs and
  logs, search). After each native mutation the front sends Node an internal
  `checkout_refresh_request` and drops its reply, so Node's git cache, forge state and
  workspace updates stay current.
- **Registry single writer:** under the same flag the front is the only writer of
  `projects/projects.json` and `projects/workspaces.json` (`workspaces/registry.rs`). Node's
  `FileBackedRegistry` keeps deciding the mutations it still owns, but hands each committed
  change (record upserts and removes, never the whole file) to an outbox
  (`workspace-registry-delegate.ts`) that the front long-polls at `/internal/front/registry`,
  applies under its lock and acknowledges at `/internal/front/registry-ack`. Before the front's
  first poll (worker startup: legacy bootstrap, reconciliation) changes are write-behind and
  resolve at once; after it, a mutation resolves on the front's ack. Native mutations drain
  Node's queue first, write, then post `/internal/front/registry-changed`; Node reloads its
  cache, diffs it and publishes the changes as registry mutations, so every subscribed session
  sends the same `workspace_update`s as after its own write, before the RPC reply.
  - Native on top of it: `workspace.title.set` and `workspace.pin.set`
    (`workspaces/metadata.rs`).
  - Native terminals inside a set-up Frogg worktree get its runtime env
    (`FROGG_WORKTREE_PATH`/`PORT`, source checkout, branch) from `<gitdir>/frogg/worktree.json`
    (`workspaces/runtime_env.rs`), Node's `registerCwdEnv`.
  - Native too: projects (`workspaces/projects.rs`: `open_project_request`, `project.add`,
    `project.rename`, `project.remove`, and `project.list`, with
    `findOrCreateProjectForDirectory`/`findOrCreateWorkspaceForDirectory` ported); archive
    (`workspaces/archive.rs`, `archive_disk.rs`, `archive_bundle.rs`:
    `frogg_worktree_archive_request`, `archive_workspace_request`, a native agent's
    auto-archived worktree, archive bundles in `session.zip`, snapshot ref, build-output prune,
    checkout safety and removal, teardown commands); `workspace.archive.list/apply` and
    `workspace.recovery.inspect` (`archive_view.rs`); reconciliation (`reconcile.rs`: a full
    pass at startup and every five minutes, a metadata pass when a project root's `.git`
    changes, polled every two seconds instead of `fs.watch`). Node's reconciliation only
    forwards project updates (`startObserving`) and drops a workspace's script runtime when a
    reload shows it archived.
  - Project descriptors are built in the front (`icons.rs`: the icon search and revision of
    `project-icon.ts`/`readProjectIconSnapshot`). `project.list` with `sync` answers from the
    front's project sequence (`project_sync.rs`), which also stamps every `project.update`
    Node publishes on its way to a client that synced. The archive policy (`archive_policy.rs`:
    the one-time ghost migration, auto-shelve ten minutes after start and every six hours)
    runs in the front; Node skips it under the flag. Unarchiving through `open_project`
    re-reads the PR's merge state (native `checkout_pr_status`).
  - Node runtime state these use is reached over `/internal/front/workspace-runtime`
    (`Session.answerFrontWorkspaceRuntime`): descriptors (built in the requester's session),
    the "archiving" marker on every session, setup stop, Node terminals, Node-owned agents
    (archive, records and timelines for the bundle, purge, archived-record removal; native
    agents go through the Rust agent manager, native terminals through `terminals.rs`), the
    git snapshot and forge cache, and the reconciliation fan-out. Node writes nothing there.
  - Worktree create and setup: `create_frogg_worktree_request`, `workspace.create` (directory,
    chat and worktree sources) and `workspace_setup_status_request` for workspaces the front set
    up (`workspaces/create.rs`, `worktree_create.rs`, `provision.rs`, `setup.rs`). The front runs
    `git worktree add` (branch-off, checkout-branch, change-request checkout: GitHub through
    `gh api graphql`, GitLab through `glab mr view`, Gitea/Forgejo/Codeberg through `tea`
    with the fork facts from the pulls API), writes `worktree.json`, seeds frogg.json, writes the project/workspace records,
    rolls back on failure and runs the frogg.json setup commands as child processes with
    streamed `workspace_setup_progress` to the creating connection. Node keeps building
    descriptors: after the write the front posts `registry-changed` (with
    `expectsInitialAgent`, so a first-agent workspace publishes as running) and asks
    `/internal/front/workspace-runtime` (op `describe-created`, `describeFrontCreatedWorkspace`)
    for the descriptor the reply carries; Node also warms git data and syncs its git observer
    there, and the front has it emit the workspace after setup (`emit-workspaces`). Archive
    stops a running native setup. With `FROGG_RS_NATIVE_AGENTS` on too the front builds
    these descriptors itself (below) and the `describe`/`describe-created` ops go unused.
  - Workspace directory (`workspaces/directory.rs`, `git_runtime.rs`), with both
    `FROGG_RS_NATIVE_WORKSPACES` and `FROGG_RS_NATIVE_AGENTS`: workspace descriptors,
    `fetch_workspaces` (filters, sort, cursors, and the sequenced `sync` read) and
    `workspace_update` subscriptions are the front's. Status buckets and `statusEnteredAt`
    come from the native agent manager (root agents, same-workspace descendants, running
    provider subagents) and, while terminals are Node's, Node's terminal activity (op
    `terminal-activity`); scripts from the scripts service's published payloads; the archiving
    marker and the `expectsInitialAgent` running hint live in the front. The git and forge
    runtime (`gitRuntime`, `githubRuntime`, `diffStat` via the `getCheckoutShortstat` port,
    `forge`) is a polled snapshot: a 1 s fingerprint of HEAD, index, reflog and refs, a full
    re-read every 10 s and after native git RPCs, the change request every 20 s while one is
    open, else every 2 min. Triggers mark workspaces dirty (registry writes and Node's
    outbox, agent events, script publishes, git changes, archiving); a full pass also runs
    every 3 s. Differences: no fs watcher, so a worktree edit shows within 10 s rather than
    about 1 s, and Node terminal activity within 3 s.
  - Native agents' workspaces: with `FROGG_RS_NATIVE_WORKSPACES` on, `create_agent_request`
    provisioning (`worktree` targets, explicit/caller workspace, directory workspace, parent
    label) runs in `create::provision_for_agent` instead of `/internal/front/agent-workspace`
    (which stays for auto-archive's `archive-worktree` and for agents without the flag).
  - Branch auto-naming and first-agent titles (`workspaces/auto_name.rs`) go through the
    native agent manager's structured generation when `FROGG_RS_NATIVE_AGENTS` is on. Without
    it the front hands the naming to Node's `WorkspaceAutoName` in the describe call.
  - `workspace.recovery.restore` (`workspaces/recovery.rs`): recreates a shelved worktree on
    its branch at its old slug, applies the archive snapshot, unarchives the record and
    project, and runs frogg.json setup natively. Archived sessions come back through the
    native agent manager when `FROGG_RS_NATIVE_AGENTS` is on, otherwise through Node's
    `recovered` runtime op, which also publishes the recovered workspace (Node builds the
    descriptors). The restore keeps the recorded change-request URL, like `open_project`.
    Still in Node (their registry writes go through the front):
  - Change-request checkout on a remote no forge resolves (not claimed). Setup snapshots of Node's own runs stay
    with Node, so the status request is only claimed for runs the front owns.
  - The `worktree.terminals` bootstrap and setup timeline items of Node agents
    (`runAsyncWorktreeBootstrap`, phase 4); native agents use the workspace setup path, as
    Node's front provisioning did.
  - Workspace descriptors, `fetch_workspaces` and `workspace_update` when
    `FROGG_RS_NATIVE_AGENTS` is off: their status comes from Node's agent manager.
  - Commits and PRs without a message/title when `FROGG_RS_NATIVE_AGENTS` is off. With it
    on, `workspaces/git_metadata.rs` writes the text through the native agent manager
    (`agents/structured.rs`: `agents.metadataGeneration.providers`, then the cheap default
    models, two schema retries, the TS fallback text) and the request takes the native
    commit/PR path. Differences: each retry is a fresh one-shot turn, and the focused
    agent's model is not a candidate (the front does not track client focus).
  - `github_search_request` on a non-GitHub or unresolved checkout (Node runs its GitHub
    service there whatever the forge); it is native on GitHub checkouts.
  - Hosts whose forge probe has not landed yet (the first request for a new host).
  - Now native too (rustls HTTPS client): Jenkins CI listing; GitLab (gitlab.com and probed
    self-hosted) search, timeline, check details, MR create, MR status, merge and
    auto-merge via `glab`; Gitea, Codeberg and probed self-hosted Gitea/Forgejo (told apart
    by the authenticated `tea api -i /api/forgejo/v1/version` probe) search, timeline, PR
    create, PR status, merge, auto-merge refusal and check details via `tea`; GitHub
    Enterprise and ssh aliases of github.com (every `gh` call carries `GH_HOST` for a GHES
    host); no-remote search/timeline replies; non-GitHub CI listing and job-log refusals.
- **Scripts status:** native under `FROGG_RS_NATIVE_WORKSPACES` with native terminals
  (`apps/daemon-rs/src/scripts/`; parity suite `workspace-scripts.e2e.test.ts`). The front is
  the single owner of script state: scripts run in its terminal registry (clients attach by id),
  and it keeps the runtime store, port plans, proxy route table and health (`service.rs`).
  - Native: `workspace.script.list/start/stop`, `start_workspace_script_request` (`rpc.rs`); the
    native agent MCP tools `list/start/stop_workspace_script`; the service proxy for
    `*.localhost` and public service hosts (`proxy.rs`: loopback or any daemon credential, 401
    otherwise, 404 for a service-shaped host with no route, upgrades spliced); TCP health probes
    every 3s; plain scripts are marked stopped from an OSC 633;D the front appends to the command
    (the Rust terminals have no shell integration), services when their terminal exits.
  - Node keeps no script state (`front-workspace-scripts.ts`). The front pushes each workspace's
    payload to `/internal/front/script-status`; Node caches it for the workspace descriptors it
    still builds (laid over its config-only projection) and broadcasts `script_status_update`.
    Node-side callers queue operations the front long-polls at `/internal/front/scripts-ops`:
    Node's agent MCP tools (when `FROGG_RS_NATIVE_MCP` is off), branch changes Node's git
    observer detects (the front re-routes), and archive teardown (stop the workspace's scripts,
    free its ports). The front reads the advertised port, public base URL, bind host and global
    service ports from `/internal/front/scripts-config`.
  - Rust API for worktree bootstrap: `scripts::service::global()` then
    `Scripts::launch(workspace_id, script_name)` (terminal id), `Scripts::stop_workspace`, and
    `Scripts::publish(workspace_id)` after a batch.
  - Still Node: bootstrap's auto-started scripts while worktree create/bootstrap is Node's (they
    go through Node's local runtime, not the front). Managed helper processes belong to
    providers (phase 4).

### Phase 4: agent lifecycle and providers (XL)

- Port `agent-manager`, run state, response loop, continuation queue, interrupted turns,
  usage-limit resume, rewind, clean-cut, timeline append/coalescing, permissions and
  provider accounts. Rust becomes the single writer for agent state (switch the store owner
  from phase 2 at once, never per agent).
- Providers, in order: mock (for tests), Codex app-server, ACP family, OpenCode, Pi/OMP,
  then Claude. Claude starts as a small Node sidecar wrapping the Agent SDK, as decided in
  rust-rebuild.md. A direct stream-json driver is a later, separately measured swap.
- **Parity:** `daemon-e2e` agent suites (`agent-basics`, `agent-operations`,
  `agent-rpc-durability`, `daemon-restart-resume`, `permissions-claude/codex`,
  `mode-switch-propagation`, `models`, `orchestration`) against mock providers in CI. The
  `*.real.e2e` provider suites run on a scheduled job with real credentials. Restart
  cross-over test: create agents under Node, restart under Rust, resume, and the reverse.
- **Progress (done):** `apps/daemon-rs/src/agents/` owns agent lifecycle under
  `FROGG_RS_NATIVE_AGENTS=1`. Rust is the single writer: it answers create, resume, send, fetch
  (agents, agent, history, timeline), wait-for-finish, cancel, delete, archive, timeline
  subscription, permission responses, mode/model/thinking switches, update, clear-attention,
  rewind, clean cut, auto-resume cancel, account transfer, `list_commands_request` and the
  provider-subagent list/timeline requests, and writes every agent record; Node's
  `AgentStorage` skips its disk writes under the same flag. Ported: run state, the response
  loop, timeline append with projected coalescing, interrupt and the continuation queue,
  permissions, restore-as-closed, resume with history rehydration, rewind, clean cut (summary
  model chosen like Node: configured, cheapest known, destination; subagents cut breadth
  first), usage-limit auto-resume, provider accounts, prompt images (saved under
  `prompt-images`), per-agent MCP servers with the daemon's `frogg` server and a per-agent
  bearer (settings from `/internal/front/mcp`), provider close on delete/archive, the
  `ProviderSubagentStore`, `autoArchive`, and config.json `agents.providers` (overrides and
  derived ids). New agents get their workspace or worktree from the front's workspace
  provisioning when `FROGG_RS_NATIVE_WORKSPACES` is on (`workspaces/create.rs`), else from Node
  (`/internal/front/agent-workspace`).
  Providers (trait in `agents/provider.rs`): Codex app-server (`codex/`), ACP (Copilot,
  Cursor, custom `extends: "acp"`), OpenCode (`opencode/`), Pi and OMP (`pi.rs`), and Claude
  through the Node sidecar `agent/provider-sidecar.js`, which ships next to the worker in the
  daemon bundle and builds its client through the TS provider registry. Each takes images,
  MCP servers, slash commands, models, close and its config spec. Codex steers running
  turns (`turn/steer`), runs `/goal` (0.128.0+), fast mode and conversation rewind (thread
  fork/rollback), and leaves its plan approval card open on the idle agent as a deferred
  permission whose approval patches `featureValues` and starts the implementation turn;
  `set_agent_feature_request` and snapshot `features` are native. Codex, Claude, OpenCode
  (another `prompt_async`) and Pi/OMP (the `steer` command) steer running turns. A provider's
  `load_history` may also yield `provider_subagent` events, which the manager restores into its
  subagent store without broadcasting: OMP replays finished `task` children (and theirs) from
  the session files next to the parent, and OpenCode rediscovers child and grandchild sessions
  with a status snapshot and replayed transcripts. OpenCode keeps a session's children across
  turns, re-snapshots their status at each turn start, and sends their presentation subtitle
  (agent, model, variant, tokens). None of the real
  providers has run against real credentials; that check is left for a live run.

  Since: steering mid-turn (all providers that support it; the rest interrupt and queue),
  Codex goals, fast mode, rewind and deferred plan approval, OMP sub-agent history replay,
  OpenCode sub-agents across turns, legacy `git`/`worktreeName` create options on both
  workspace owners, and real-worktree coverage (`agent-workspace-provision.e2e`). Parity:
  `rust:agents` and `rust:workspaces+agents` green. Open with Node-owned workspaces only
  (agents flag alone): Node's workspace descriptors do not see the hub's agent status.

### Phase 5: MCP, relay, push, voice (L)

- Frogg MCP server (`agent/mcp-server.ts`), connector MCP, and the browser-tools broker.
- Relay: port `relay-transport`/`relay-runtime` and the E2EE in `packages/relay/src/e2ee.ts`.
  Use `dist-handshake-parity.test.ts` as the template for a TS-to-Rust handshake vector
  test.
- Push service and attention policy.
- **Status (push):** native under `FROGG_RS_NATIVE_PUSH=1` (`apps/daemon-rs/src/push/`): the
  token store (`push-tokens.json`, same format and 48 h lease), `register_push_token`,
  `push.unregister.request`, heartbeat presence, the attention policy and notification text
  (shared vectors in `tests/fixtures/push/`), Expo delivery and revocation. Native agents
  raise attention from the hub, and the front sends the in-app notice. While Node runs agents
  and terminals, its outbox (`/internal/front/push`) carries undecided attention events and
  storage alerts; that path goes when Node no longer raises attention. Spoken alerts and the
  plugin `onAttention` hook stay in Node, so native-agent notices carry no audio.
- **Status (relay):** native under `FROGG_RS_NATIVE_RELAY=1` (`apps/daemon-rs/src/relay/`):
  the front resolves relay config itself (launch flags, `FROGG_RELAY_*`, `daemon.relay.*` in
  config.json, re-read every 2 s), owns `daemon-keypair.json`, and runs with or without Node.
  Decrypted sessions dial Node when it is up, else the front's own `/ws`, where the hello's
  credential decides the role. Host-settings relay changes still go through Node's config
  store, which persists them to config.json. Connector HTTP over the control socket needs Node
  (502 without it) unless native agents own the connector (see Status (connector)).
- **Status (MCP):** native under `FROGG_RS_NATIVE_MCP=1` (`apps/daemon-rs/src/mcp/`):
  initialize, tools/list, terminal, to-do and browser tools. With `FROGG_RS_NATIVE_AGENTS` also
  the agent tools (create_agent in every form) and the provider tools (list_providers,
  list_models, inspect_provider) from the hub's providers (`Hub::provider_snapshot`:
  availability is the launch binary on PATH, labels from the manifest). inspect_provider stays
  Node's for providers without native draft features (all real ones; the fakes have them).
  With `FROGG_RS_NATIVE_WORKSPACES` also the workspace tools (create, list, archive, rename),
  and MCP-created agents are provisioned by the front, which runs worktree setup and reports it
  as a `frogg_worktree_setup` tool call in the agent's timeline. Without native workspaces,
  branch-off with a slug apart from its branch (or neither) still goes to Node. Rust lists
  `cursor`, which Node's registry lacks. Worktree terminal bootstrap is not run for MCP agents.
- **Status (connector):** native with `FROGG_RS_NATIVE_AGENTS=1` (`apps/daemon-rs/src/connector/`):
  the OAuth broker and `connector.json` (Node's file and format, round-trip tested), the local
  `/connector/*` and `/.well-known/<kind>/connector` routes, relay-tunnelled `http_request`
  frames (native relay answers them itself; Node's relay transport hands them to the front at
  `/internal/front/connector-relay`), the `daemon.connector.*` owner RPCs, and the connector
  MCP endpoint (JSON-mode transport; `initialize`/`tools/list` from `connector/tools.json`,
  generated by `connector-tools-fixture.test.ts`). Catalog tools run through the agent MCP tool
  bodies over the hub, falling back to Node's tool host for what is not native; to-dos go
  through the native to-do store. Node builds no `ConnectorService` under the flag
  (`connector/connector-front.ts`). Parity: `claude-connector.e2e` in `FLAG_SUITES.agents`.
- Voice: dictation stream manager, STT/TTS managers, speech providers, companion, spoken
  alerts. Remote backends are HTTP and port directly. Local models may stay a sidecar.
- **Parity:** `agent-mcp.e2e`, `mcp-parity.e2e`, `live-relay.real.e2e`, relay crypto
  vectors, `voice-roundtrip.e2e` and `voice-local-agent.e2e` over the wire.

**Voice status (`FROGG_RS_NATIVE_VOICE=1`, parity mode `rust:voice`).** The front reads
speech settings from `config.json` and the env itself (`voice/config.rs`, Node's
precedence). Native: dictation streams (OpenAI-compatible STT over HTTP, or local models),
voice mode when agents are native too (`set_voice_mode`, `voice_audio_chunk`,
`audio_played`, `abort_request`: VAD, STT, spoken input to the Rust hub, `speak` tool
calls or the final reply synthesized as `audio_output`), and `notification.audio` from the
shared `tts-cache`. Local models run in the speech sidecar
(`speech/providers/local/speech-sidecar.ts`, JSON-RPC on stdio), which Rust spawns on first
use and restarts after it exits; it is found next to the worker or through
`FROGG_RS_SPEECH_SIDECAR` (with `FROGG_RS_NODE`). Still Node: voice mode for Node-owned
agents, buffered `voice_audio_chunk` transcription outside voice mode, spoken-alert
synthesis (Node raises attention notifications), local model downloads, and the Companion.
Suites: `dictation-openai.e2e`, `voice-mode-fake.e2e` (fake speech API and fake sidecar).

### Phase 6: plugins, hub, remaining surface (M)

- Plugins: keep a JS plugin host process (`plugins/runtime-v2.ts`) spawned by Rust over a
  stdio RPC. Port signing, tar extraction, settings and state stores in Rust.
- Hub executions and relationships, auto-archive, usage stats, tailscale, skills, onboarding
  and pair-page CLI.
- **Exit:** with `FROGG_RS_FRONT=1` and no `--worker`, the full conformance suite passes, and
  the only Node processes are the Claude sidecar and the plugin host.
- **Progress:** `FROGG_RS_NATIVE_PLUGINS=1` (parity mode `rust:plugins`, green): the front
  spawns `plugins/plugin-host.ts` (PluginService plus PluginsSession) at boot, sends it every
  `plugins.*` request over newline JSON-RPC on stdio, broadcasts `plugins.changed`/`notify`/
  `event`, restarts it after a crash and stops it on shutdown; Node leaves its PluginService
  unstarted. `apps/daemon-rs/src/plugins/` ports `signing.ts`, `tar.ts` (byte-identical ustar
  stream), `settings-store.ts` and `state-store.ts` against Node-made vectors.
  `daemon-e2e/plugins-wire.e2e.test.ts` covers dev link, RPC, settings, contributions and
  unlink. `FROGG_RS_NATIVE_HOST=1`: usage statistics run in `hostsvc/usage_stats.rs`;
  `hostsvc/tailscale.rs` is ported but Node still builds `server_info`.
  Hub relationships and executions ride `FROGG_RS_NATIVE_AGENTS` (`apps/daemon-rs/src/hubexec/`):
  the front answers `hub.management.daemon.*`, owns `hub-relationship.json` (same v2 format,
  legacy v1 migrated, invalid files quarantined), enrolls over HTTP, opens the Hub socket with
  retries, and answers `hub.execution.agent.create`/`control` through the native agents hub
  (agents carry Node's `owner` record field). The rest of the Hub's session goes to Node on an
  upstream marked `x-frogg-front-via: hub`, which Node attaches as the Hub's external socket with
  the relationship's principal and permissions, so `server_info`, hello rules, scoped broadcasts
  and `hub.execution.agent.validate` (provider catalog) stay Node's. Node does not start its own
  relationship controller under the flag. `daemon-e2e/hub-relationship.e2e.test.ts` covers it.
- **Also native (phase 6):** plugin host bridges (agents, speech, workspaces, to-dos, attention,
  companion unlock via `features.report`); `server_info` Tailscale facts
  (`FROGG_RS_NATIVE_SERVER_INFO`); skills (catalog, `daemon.skills.*`, launch policy in native
  Claude and Codex launches); idle sweep (`agents/idle.rs`) and auto-archive on merge
  (`workspaces/merge_archive.rs`, off the front's git snapshot poller, native workspaces plus
  agents); pairing page (`pair_page.rs`, `/code/:code`, `frogg-daemond --pair-page`); connector
  (`connector/`) and Companion (`companion/`) under native agents. Onboarding is a Node CLI
  client; everything it calls is native except the pairing offer (below).
- **Exit run:** all native flags with a worker: green (217/228, 0 regressions). Without a worker
  (`run-parity.mjs --no-worker`): the front answers `hello` with a native `server_info`
  (`hostsvc/hello.rs`); 131/231 passed, 51 failed. Still dropped without a worker:
  provider catalog (`list_provider_models`, `get_providers_snapshot`, `import_agent`), files and
  daemon config (native only under `FROGG_RS_NATIVE_STORE`, not in the parity flag list), voice
  (`set_voice_mode`, dictation, notification audio need the live channel), checkout status,
  presence (`client_heartbeat`), the pairing offer and device registration, security posture.
  Several failures are tests that read Node's in-process state and need an in-process-only
  list for no-worker mode.

## Cutover and rollback

1. **Shadow (per phase):** the flag is on in dev and dogfood daemons, off by default.
   Recorded-session diffs are reviewed before default-on.
2. **Default-on (per phase):** ships in a `-next.N`. `FROGG_RS_NATIVE_<AREA>=0` returns that
   area to Node with no data migration, because the on-disk format is shared and unchanged.
3. **Node optional:** after phase 6, the daemon bundle still ships the Node worker for one
   release, started only if `FROGG_RS_LEGACY_WORKER=1`.
4. **Node removed:** the bundle drops the worker and `packages/server` stops being a
   daemon dependency. That needs an explicit owner decision, and a rollback means installing
   the previous `-next.N`.

- Any schema change to the on-disk state carries a version field and a down-migration until
  step 4, so a rollback to an older Node worker can read the files.
- The one-daemon rule holds throughout: same port, home and service unit, and never two
  writers.
- Promotion to `main`/`stable` is out of scope. It follows the 2.0 promotion and needs an
  explicit instruction.

## Risks

- **Split-brain writes:** two processes mutating agent or workspace state. Mitigation:
  single-writer ownership per store, switched whole per phase (phase 2 read-only, phase 4
  owner switch).
- **Behavioural parity:** about 204k lines of TS encode edge cases. Wire-level tests are the
  contract. Unit tests that cannot run over the wire get Rust twins or golden fixtures.
- **Claude SDK and plugins are JavaScript:** a Node sidecar and plugin host stay in the
  process tree, so the memory win is partial. Watch the OOM history (no `MemoryMax` on the
  unit) and give sidecars their own OOM scores (`child-oom-score.ts`).
- **Protocol drift:** two implementations of `messages.ts`. Mitigation: generated types, a
  drift check on every protocol change, and runtime validation in CI.
- **Relay crypto:** any byte mismatch breaks paired mobile clients silently. Mitigation:
  shared test vectors before default-on.
- **Windows/macOS:** PTY, process-tree kill, named pipes and file locking differ. Every
  phase's parity suite must run on all three OS runners before default-on, not just Linux.
- **Scope creep:** the phases are large. Keep each phase's flag small enough to flip
  independently, and do not start phase 4 until phases 1–3 are default-on.
