/**
 * What the sidecar starts `claude` with, for the launch settings both Claude providers share
 * (apps/daemon-rs/tests/fixtures/claude-launch). cases.json is written by hand, requests.json is
 * what the daemon asks the sidecar for (written by claude_launch_tests.rs), and launches.json is
 * written here; the daemon's native provider has to start Claude the same way.
 *
 * After changing cases.json, from the repository root:
 *   (cd apps/daemon-rs && FROGG_WRITE_CLAUDE_LAUNCHES=1 cargo test claude_launch)
 *   (cd packages/server && FROGG_WRITE_CLAUDE_LAUNCHES=1 npx vitest run src/server/agent/provider-sidecar.launch.test.ts)
 */
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { PassThrough } from "node:stream";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { runProviderSidecar } from "./provider-sidecar.js";

vi.mock("@frogg/branding", async (original) => {
  const actual = await original<typeof import("@frogg/branding")>();
  return { ...actual, brand: { ...actual.brand, envPrefix: "FROGG_NEXT_" } };
});

const FIXTURES = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/daemon-rs/tests/fixtures/claude-launch",
);
const readJson = (file: string) => JSON.parse(readFileSync(path.join(FIXTURES, file), "utf8"));

interface LaunchCase {
  name: string;
  env?: Record<string, string>;
  disallowedTools?: string[];
}

/** A `claude` that writes down how it was started once it is sent a message. */
const FAKE_CLAUDE = `
const { writeFileSync } = require("node:fs");
let init;
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
  const frame = JSON.parse(line);
  if (frame.type === "control_request") {
    if (frame.request.subtype === "initialize") init = frame.request;
    const models = [
      { value: "claude-opus-9", displayName: "Opus 9", supportsFastMode: true },
      { value: "claude-haiku-9", displayName: "Haiku 9" },
    ];
    const response = { subtype: "success", request_id: frame.request_id, response: { models } };
    process.stdout.write(JSON.stringify({ type: "control_response", response }) + "\\n");
  } else if (frame.type === "user") {
    const { argv, env } = process;
    writeFileSync(process.env.LAUNCH_LOG, JSON.stringify({ args: argv.slice(2), env, init }));
  }
});
`;

const ENV = [
  "CLAUDE_CODE_ENTRYPOINT",
  "CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING",
  "FROGG_AGENT_ID",
  "FROGG_AGENT_CWD",
];

let home: string;
beforeEach(() => {
  home = mkdtempSync(path.join(tmpdir(), "sidecar-launch-"));
  vi.stubEnv("FROGG_HOME", undefined);
  vi.stubEnv("FROGG_NEXT_HOME", home);
  vi.stubEnv("CLAUDE_CONFIG_DIR", path.join(home, "claude"));
  vi.stubEnv("CLAUDE_CODE_ENTRYPOINT", undefined);
});
afterEach(() => {
  vi.unstubAllEnvs();
  rmSync(home, { recursive: true, force: true });
});

async function launch(item: LaunchCase, request: Record<string, unknown>) {
  const script = path.join(home, "claude.cjs");
  const log = path.join(home, "launch.json");
  writeFileSync(script, FAKE_CLAUDE);
  rmSync(log, { force: true });
  const claude = {
    command: [process.execPath, script],
    env: { LAUNCH_LOG: log },
    ...(item.disallowedTools ? { disallowedTools: item.disallowedTools } : {}),
  };
  writeFileSync(
    path.join(home, "config.json"),
    JSON.stringify({ agents: { providers: { claude } } }),
  );
  const input = new PassThrough();
  const errors: string[] = [];
  const replies = new Set<number>();
  void runProviderSidecar("claude", {
    input,
    output: (line) => {
      const frame = JSON.parse(line) as { id?: number; error?: { message: string } };
      if (frame.id !== undefined) replies.add(frame.id);
      if (frame.error) errors.push(frame.error.message);
    },
    onClose: () => undefined,
  });
  const call = (id: number, method: string, params: unknown) =>
    input.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  call(1, "session.open", request);
  await vi.waitFor(() => expect(replies.has(1)).toBe(true), { timeout: 15_000, interval: 20 });
  if (errors.length > 0) throw new Error(`${item.name}: ${errors.join("; ")}`);
  call(2, "session.turn", { agentId: request.agentId, prompt: "hi" });
  await vi.waitFor(
    () => {
      if (errors.length > 0) throw new Error(`${item.name}: ${errors.join("; ")}`);
      expect(existsSync(log)).toBe(true);
      JSON.parse(readFileSync(log, "utf8"));
    },
    { timeout: 15_000, interval: 20 },
  );
  const started = JSON.parse(readFileSync(log, "utf8")) as {
    args: string[];
    env: Record<string, string>;
    init: Record<string, unknown>;
  };
  call(3, "session.close", { agentId: request.agentId });
  input.end();
  const names = [...ENV, ...Object.keys(item.env ?? {})];
  const env = Object.fromEntries(
    names.toSorted().flatMap((name) => (name in started.env ? [[name, started.env[name]]] : [])),
  );
  return { args: started.args, env, initialize: started.init };
}

test("the sidecar starts Claude as launches.json says", async () => {
  const cases = readJson("cases.json") as LaunchCase[];
  const requests = readJson("requests.json") as Record<string, Record<string, unknown>>;
  const launches: Record<string, unknown> = {};
  for (const item of cases) {
    launches[item.name] = await launch(item, requests[item.name]!);
  }
  if (process.env.FROGG_WRITE_CLAUDE_LAUNCHES === "1") {
    writeFileSync(path.join(FIXTURES, "launches.json"), `${JSON.stringify(launches, null, 2)}\n`);
  }
  expect(launches).toEqual(readJson("launches.json"));
}, 120_000);
