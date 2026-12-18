#!/usr/bin/env node
// Parity harness runner (docs/plans/rust-daemon-full-port.md, Phase 0).
//
// Runs the same wire-level daemon-e2e suites once per mode:
//   node                 the Node daemon alone (the baseline)
//   rust                 every client connection goes through the Rust front (frogg-daemond),
//                        which forwards to Node, with FROGG_RS_VALIDATE_PROTOCOL on
//   rust:<flag>          as `rust`, plus one FROGG_RS_NATIVE_<FLAG>=1 (e.g. rust:terminals);
//                        `rust:workspaces+agents` turns on several;
//                        rust:agents also sets FROGG_RS_FAKE_PROVIDERS=1
//
// The suites talk to the daemon only through its WebSocket URL with the test DaemonClient, so
// the Rust modes exercise exactly what a real client sees. Protocol validation warnings from the
// front are collected per mode and fail that mode.
//
// Usage:
//   node scripts/parity/run-parity.mjs [--modes node,rust,rust:terminals] [--front <binary>]
//        [--record <dir>] [--all] [-- <extra vitest args>]
//
// --front defaults to apps/daemon-rs/target/{release,debug}/frogg-daemond. --record sets
// FROGG_RS_RECORD_DIR for the `rust` mode so its sessions are taped for replay.mjs.
// --all runs every non-real, non-local e2e suite instead of the curated conformance list.
// Judging, per test (vitest JSON report):
//   node   fails on any failing test not listed in known-node-failures.json (suites that are
//          already red on the Node daemon; fix them and drop them from the list).
//   rust*  fails on any test that passed under `node` in this run but not under the Rust mode
//          (a parity regression), or on any protocol validation warning. Requires `node` to run
//          first in the same invocation; without it, a rust mode is judged like `node`.
// --write-baseline rewrites known-node-failures.json from this run's `node` results.
// Exit status is non-zero when any mode fails; a summary line per mode is printed last.

import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const serverDir = path.join(root, "packages/server");
const baselineFile = path.join(
  path.dirname(fileURLToPath(import.meta.url)),
  "known-node-failures.json",
);
const ANSI = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, "g");

/** `file > describe > test` -> "passed" | "failed" | "skipped" from a vitest JSON report. */
export function outcomes(report) {
  const out = new Map();
  for (const file of report?.testResults ?? []) {
    const rel = path.relative(serverDir, file.name);
    for (const t of file.assertionResults ?? []) {
      const status = ["passed", "failed"].includes(t.status) ? t.status : "skipped";
      out.set([rel, ...(t.ancestorTitles ?? []), t.title].join(" > "), status);
    }
    // A file that failed to load has no assertions; count it as one failed entry.
    // A file that failed to load, or whose hooks failed so no assertion is marked failed,
    // counts as one failed entry.
    const anyFailed = (file.assertionResults ?? []).some((t) => t.status === "failed");
    if (file.status === "failed" && !anyFailed) out.set(rel, "failed");
  }
  return out;
}

/**
 * New baseline: this run's Node failures, plus earlier entries from suite files this run did
 * not execute (so a conformance-only run does not wipe flag-suite or `--all` entries).
 */
export function mergeBaseline(previous, nodeMap) {
  const ranFiles = new Set([...nodeMap.keys()].map((n) => n.split(" > ")[0]));
  const kept = previous.filter((n) => !ranFiles.has(n.split(" > ")[0]));
  const failing = [...nodeMap].filter(([, s]) => s === "failed").map(([n]) => n);
  return [...new Set([...kept, ...failing])].sort();
}

/** Tests failing in `mode` that the reference accepts as passing. */
export function regressions(mode, reference) {
  const bad = [];
  for (const [name, status] of mode) {
    if (status !== "failed") continue;
    if (reference.kind === "known" && reference.names.has(name)) continue;
    if (reference.kind === "run" && reference.map.get(name) !== "passed") continue;
    bad.push(name);
  }
  return bad;
}

/** Suites that need no real provider, network or host install. Keep this list green on Node. */
export const CONFORMANCE_SUITES = [
  "src/server/daemon-e2e/agent-basics.e2e.test.ts",
  "src/server/daemon-e2e/persistence.e2e.test.ts",
  "src/server/daemon-e2e/filesystem.e2e.test.ts",
  "src/server/daemon-e2e/file-edits.e2e.test.ts",
  "src/server/daemon-e2e/agent-fork-config.e2e.test.ts",
  "src/server/daemon-e2e/project-labels-config.e2e.test.ts",
  "src/server/daemon-e2e/project-todos.e2e.test.ts",
  "src/server/daemon-e2e/project-import.e2e.test.ts",
  "src/server/daemon-e2e/file-download.e2e.test.ts",
  "src/server/daemon-e2e/terminal.e2e.test.ts",
  "src/server/daemon-e2e/timeline-window.e2e.test.ts",
  "src/server/daemon-e2e/timeline-reconnect-contract.e2e.test.ts",
  "src/server/daemon-e2e/wait-for-idle.e2e.test.ts",
  "src/server/daemon-e2e/models.e2e.test.ts",
  "src/server/daemon-e2e/live-preferences.e2e.test.ts",
  "src/server/daemon-e2e/front-session-channel.e2e.test.ts",
  // Access control: the claim gate, X-Forwarded-For through trusted proxies, 401 bodies.
  "src/server/bootstrap-claim-gate.test.ts",
];

/** Native-path flags the front understands; `rust:<name>` turns on FROGG_RS_NATIVE_<NAME>. */
export const NATIVE_FLAGS = [
  "terminals",
  "workspaces",
  "agents",
  "relay",
  "mcp",
  "push",
  "voice",
  "plugins",
  "server_info",
  "store",
];

/**
 * Flags that only work on top of others: the plugin host's agent bridge speaks the native agent
 * wire, so `rust:plugins` runs with native agents too.
 */
export const FLAG_IMPLIES = { plugins: ["agents"] };

/** A flag and every flag it implies. */
export function flagsFor(flag) {
  return flag ? [flag, ...(FLAG_IMPLIES[flag] ?? [])] : [];
}

/**
 * Extra wire suites for a native flag. Every mode in the run gets them so `node` stays the
 * reference. (worktree-core.posix is an in-process unit test; it rides along as a Node check.)
 */
export const FLAG_SUITES = {
  // Remote (OpenAI-compatible) dictation against a local fake; never a real provider.
  voice: [
    "src/server/daemon-e2e/dictation-openai.e2e.test.ts",
    "src/server/daemon-e2e/voice-mode-fake.e2e.test.ts",
  ],
  agents: [
    "src/server/daemon-e2e/agent-operations.e2e.test.ts",
    "src/server/daemon-e2e/agent-rpc-durability.e2e.test.ts",
    // The Claude connector (OAuth, MCP, owner RPCs) is native with the hub (connector/).
    "src/server/daemon-e2e/claude-connector.e2e.test.ts",
    // The Companion runs in the front with the hub (companion/), against a fake Messages API.
    "src/server/daemon-e2e/companion-fake.e2e.test.ts",
    "src/server/daemon-e2e/agent-refresh-rehydrates-timeline.e2e.test.ts",
    "src/server/daemon-e2e/daemon-restart-resume.e2e.test.ts",
    // Hub relationships and executions against a local fake Hub (apps/daemon-rs/src/hubexec).
    "src/server/daemon-e2e/hub-relationship.e2e.test.ts",
    "src/server/daemon-e2e/mode-switch-propagation.e2e.test.ts",
    "src/server/daemon-e2e/orchestration.e2e.test.ts",
    "src/server/daemon-e2e/permissions-claude.e2e.test.ts",
    "src/server/daemon-e2e/permissions-codex.e2e.test.ts",
    "src/server/daemon-e2e/skills.e2e.test.ts",
    // Legacy git create options and worktree setup in the agent's timeline.
    "src/server/daemon-e2e/git-operations.e2e.test.ts",
    // The workspace side of a native create: Node's agent-workspace route, auto-archive.
    "src/server/daemon-e2e/agent-workspace-provision.e2e.test.ts",
    "src/server/daemon-e2e/import-agent-workspace.e2e.test.ts",
  ],
  // An in-process fake relay (never a hosted one). Crypto byte parity is checked separately by
  // packages/relay/src/rust-e2ee-vectors.test.ts and the daemon-rs relay unit tests.
  relay: ["src/server/daemon-e2e/relay-local.e2e.test.ts"],
  // agent-mcp and mcp-parity drive Node's endpoint in-process (the Node reference for tool
  // behaviour); agent-mcp-endpoint goes over the wire through the front.
  // A local stand-in for Expo (FROGG_EXPO_PUSH_URL); the policy vectors are a unit test.
  push: ["src/server/daemon-e2e/push-delivery.e2e.test.ts"],
  // A dev-linked local plugin; the front runs it in its JS plugin host (plugin-host.ts).
  plugins: [
    "src/server/daemon-e2e/plugins-wire.e2e.test.ts",
    "src/server/daemon-e2e/plugins-bridges.e2e.test.ts",
  ],
  mcp: [
    "src/server/daemon-e2e/agent-mcp-endpoint.e2e.test.ts",
    "src/server/agent/agent-mcp.e2e.test.ts",
    "src/server/agent/mcp-parity.e2e.test.ts",
    // A fake browser automation host behind the browser_* tools (Rust broker under the flag).
    "src/server/daemon-e2e/browser-tools-mcp.e2e.test.ts",
    // Provider and workspace tools and the create_agent placements the front answers.
    "src/server/agent/mcp-native-tools.e2e.test.ts",
  ],
  workspaces: [
    "src/server/daemon-e2e/checkout-streams-graph.e2e.test.ts",
    "src/server/daemon-e2e/git-operations.e2e.test.ts",
    "src/server/daemon-e2e/checkout-diff-subscription.e2e.test.ts",
    "src/server/daemon-e2e/checkout-pr-merge.e2e.test.ts",
    "src/server/daemon-e2e/checkout-ship.e2e.test.ts",
    "src/server/daemon-e2e/workspace-scripts.e2e.test.ts",
    "src/server/workspace-archive-record-scoped.e2e.test.ts",
    "src/server/workspace-create-errors.e2e.test.ts",
    "src/server/workspace-create-worktree-source.e2e.test.ts",
    "src/server/workspace-same-cwd-isolation.e2e.test.ts",
    "src/server/worktree-core.posix.test.ts",
  ],
};

/**
 * Tests that drive Node's in-process agent manager (`ctx.daemon.daemon.agentManager`) rather than
 * the wire. With a flag that moves that state into Rust they cannot observe it, so they are not
 * judged in that mode. Keyed by flag; each entry is `file > test title`.
 */
export const IN_PROCESS_ONLY = {
  agents: [
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > canonical tail limit does not widen to full history once boundary is resolved",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > timeline fetch returns one projected in-progress tool call instead of lifecycle deltas",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > canonical after fetch returns only committed rows after the cursor",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > projected after fetch returns the full projected tool item for a new lifecycle update",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > reset timeline fetch reports older history when the reset slice starts after window min",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > tail fetch does not re-fetch full plain chat history",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > after fetch does not re-fetch full plain chat history",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > projected after limit returns 100 projected entries with their canonical coverage",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > projected empty after fetch preserves older history availability",
    "src/server/daemon-e2e/timeline-window.e2e.test.ts > daemon E2E - timeline window > before fetch does not re-fetch full plain chat history",
    "src/server/daemon-e2e/timeline-reconnect-contract.e2e.test.ts > reconnect catches up committed rows without replaying a provisional seed",
    "src/server/daemon-e2e/timeline-reconnect-contract.e2e.test.ts > reconnect with no new committed rows resumes from future live provisional updates only",
    "src/server/daemon-e2e/wait-for-idle.e2e.test.ts > waitForFinish resolves first idle edge even if a new run starts immediately after",
    // Reads the agent's timeline length from Node's agent manager around a commit.
    "src/server/daemon-e2e/checkout-ship.e2e.test.ts > daemon checkout ship loop > runs the full checkout ship loop via checkout RPCs",
  ],
};

/**
 * Tests that read the in-process Node daemon's objects directly. With `--no-worker` that daemon
 * serves nothing, so what they read is not what the front did; they are not judged there.
 * Anything a client can observe over the wire or HTTP stays judged. `file > test title`, or the
 * bare file when its setup hook reads the object and no test runs.
 */
export const NO_WORKER_SKIP = [
  // beforeAll reads Node's MCP capability token (agentManager.getMcpAuthToken); the tests then
  // compare tool results with agentManager.getAgent, agentManager.listAgents and agentStorage.
  "src/server/agent/mcp-parity.e2e.test.ts",
  // beforeAll authenticates with Node's MCP capability token (agentManager.getMcpAuthToken).
  "src/server/agent/mcp-native-tools.e2e.test.ts",
  // The claim page is the in-process daemon's own web-UI port, so its offer token is in that
  // daemon's claim-offer store, not the front's. The second test covers the same claim through
  // the front's `/api/setup/offer`.
  "src/server/bootstrap-claim-gate.test.ts > first-run claim gate > serves the claim page to every visitor until claimed, then the app",
  // Waits on Node's terminalManager.listDirectories() for the worktree terminal bootstrap.
  "src/server/daemon-e2e/git-operations.e2e.test.ts > archiving a worktree shuts down its terminals but leaves the worktree on disk",
];

/**
 * Tests that need a provider not yet native under the flag (real provider code, e.g. Claude's
 * on-disk session reader). Not judged in that mode until the provider lands; drop entries as
 * they port.
 */
export const PENDING_PORT = {
  agents: [],
};

function parseArgs(argv) {
  const opts = {
    modes: ["node", "rust"],
    front: null,
    record: null,
    all: false,
    writeBaseline: false,
    extra: [],
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--") {
      opts.extra = argv.slice(i + 1);
      break;
    } else if (arg === "--modes") opts.modes = argv[++i].split(",").filter(Boolean);
    else if (arg === "--front") opts.front = path.resolve(argv[++i]);
    else if (arg === "--record") opts.record = path.resolve(argv[++i]);
    else if (arg === "--all") opts.all = true;
    else if (arg === "--write-baseline") opts.writeBaseline = true;
    else if (arg === "--no-worker") opts.noWorker = true;
    else if (arg === "--native-all") opts.modes.push(...NATIVE_FLAGS.map((f) => `rust:${f}`));
    else throw new Error(`unknown argument ${arg}`);
  }
  return opts;
}

function findFront(explicit) {
  if (explicit) return explicit;
  for (const profile of ["release", "debug"]) {
    const candidate = path.join(root, "apps/daemon-rs/target", profile, "frogg-daemond");
    if (existsSync(candidate)) return candidate;
  }
  return null;
}

export function modeEnv(mode, { front, protocolLog, record, noWorker }) {
  if (mode === "node") return { FROGG_TEST_RS_FRONT: "" };
  const [kind, flag] = mode.split(":");
  if (kind !== "rust") throw new Error(`unknown mode ${mode}`);
  if (!front) throw new Error("no frogg-daemond binary; build apps/daemon-rs or pass --front");
  const env = {
    FROGG_TEST_RS_FRONT: front,
    FROGG_TEST_RS_PROTOCOL_LOG: protocolLog,
    FROGG_RS_VALIDATE_PROTOCOL: "1",
  };
  if (flag) {
    // `rust:a+b` turns on several flags at once.
    const flags = flag.split("+").flatMap((f) => {
      if (!NATIVE_FLAGS.includes(f)) throw new Error(`unknown native flag ${f}`);
      return flagsFor(f);
    });
    for (const f of flags) env[`FROGG_RS_NATIVE_${f.toUpperCase()}`] = "1";
    // The suites inject TS fake providers into Node; with Rust owning agents, the front serves
    // the same fakes itself (apps/daemon-rs/src/agents/mock.rs).
    if (flags.includes("agents")) env.FROGG_RS_FAKE_PROVIDERS = "1";
  }
  if (record && !flag) env.FROGG_RS_RECORD_DIR = record;
  if (noWorker) env.FROGG_TEST_RS_NO_WORKER = "1";
  return env;
}

/** Tests not judged under a mode's flags; `rust:a+b` skips every flag's. */
export function skippedTests(flagName, { noWorker = false } = {}) {
  const byFlag = (flagName ?? "")
    .split("+")
    .flatMap(flagsFor)
    .flatMap((f) => (IN_PROCESS_ONLY[f] ?? []).concat(PENDING_PORT[f] ?? []));
  return noWorker ? byFlag.concat(NO_WORKER_SKIP) : byFlag;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  const front = findFront(opts.front);
  const suites = opts.all
    ? ["e2e.test.ts", "--exclude", "**/*.real.e2e.test.ts", "--exclude", "**/*.local.e2e.test.ts"]
    : [
        ...CONFORMANCE_SUITES,
        ...opts.modes.flatMap((m) =>
          (m.split(":")[1] ?? "").split("+").flatMap((f) => FLAG_SUITES[f] ?? []),
        ),
      ];
  const scratch = mkdtempSync(path.join(os.tmpdir(), "frogg-parity-"));
  const results = [];
  const previous = existsSync(baselineFile) ? JSON.parse(readFileSync(baselineFile, "utf8")) : [];
  const known = new Set(opts.writeBaseline ? [] : previous);
  let nodeMap = null;
  for (const mode of opts.modes) {
    const protocolLog = path.join(scratch, `${mode.replace(":", "-")}.protocol.log`);
    const env = {
      ...process.env,
      ...modeEnv(mode, { front, protocolLog, record: opts.record, noWorker: opts.noWorker }),
    };
    // Clear inherited native flags so each mode turns on exactly its own.
    for (const key of Object.keys(env)) {
      if (key.startsWith("FROGG_RS_NATIVE_") && !(key in modeEnv(mode, { front, protocolLog })))
        delete env[key];
    }
    console.log(`\n=== parity: ${mode} ===`);
    const reportFile = path.join(scratch, `${mode.replace(":", "-")}.json`);
    spawnSync(
      "npx",
      [
        "vitest",
        "run",
        "--maxWorkers=1",
        "--reporter=default",
        "--reporter=json",
        `--outputFile.json=${reportFile}`,
        ...suites,
        ...opts.extra,
      ],
      { cwd: serverDir, env, stdio: "inherit" },
    );
    const map = existsSync(reportFile)
      ? outcomes(JSON.parse(readFileSync(reportFile, "utf8")))
      : new Map();
    if (mode === "node") nodeMap = map;
    const warnings = existsSync(protocolLog)
      ? readFileSync(protocolLog, "utf8")
          .split("\n")
          .filter(Boolean)
          .map((l) => l.replace(ANSI, ""))
      : [];
    const reference =
      mode !== "node" && nodeMap ? { kind: "run", map: nodeMap } : { kind: "known", names: known };
    const flagName = mode.split(":")[1];
    for (const name of skippedTests(flagName, { noWorker: opts.noWorker && mode !== "node" }))
      map.delete(name);
    const bad =
      map.size === 0 ? ["<no test results: vitest did not run>"] : regressions(map, reference);
    const ok = bad.length === 0 && warnings.length === 0;
    const passed = [...map.values()].filter((s) => s === "passed").length;
    const failed = [...map.values()].filter((s) => s === "failed").length;
    results.push({ mode, ok, bad, warnings, passed, failed, total: map.size });
    for (const name of bad) console.log(`  regression: ${name}`);
    if (warnings.length) {
      console.log(`protocol validation: ${warnings.length} warning(s) in ${mode}`);
      for (const line of warnings.slice(0, 20)) console.log(`  ${line}`);
    }
  }
  if (opts.writeBaseline && nodeMap) {
    const failing = mergeBaseline(previous, nodeMap);
    writeFileSync(baselineFile, `${JSON.stringify(failing, null, 2)}\n`);
    console.log(
      `wrote ${failing.length} known Node failures to ${path.relative(root, baselineFile)}`,
    );
  }
  rmSync(scratch, { recursive: true, force: true });
  console.log("\n=== parity summary ===");
  for (const r of results) {
    console.log(
      `${r.ok ? "PASS" : "FAIL"} ${r.mode}  passed=${r.passed}/${
        r.total
      }  failed=${r.failed} skipped=${r.total - r.passed - r.failed}  regressions=${r.bad.length}  protocol-warnings=${r.warnings.length}`,
    );
  }
  process.exit(results.every((r) => r.ok) ? 0 : 1);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) main();
