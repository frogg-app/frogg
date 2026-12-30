import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import type { Runners, Worker } from "../client/runners.mjs";
import { EVENTS, freeState, Github } from "../src/github.ts";

const script = path.join(import.meta.dirname, "../../../.github/actions/frogg-worker-or/pick.sh");
const pick = (state: string, tools = "node android", event = "push") => {
  const env = {
    ...process.env,
    GITHUB_EVENT_NAME: event,
    STATE: state,
    TOOLS: tools,
    OTHERWISE: "ubuntu-latest",
  };
  const out = execFileSync("bash", [script], { env, encoding: "utf8", stdio: "pipe" });
  const [, runner, worker] = /^runner=(.*)\nworker=(.*)\n$/.exec(out) ?? [];
  return { runner: JSON.parse(runner), worker: worker === "true" };
};
const pc = { os: "windows", arch: "x64", state: "free" } as Worker;
pc.tools = ["node", "android", "github-runner"].map((name) => ({ name })) as Worker["tools"];

test("a job goes to a free worker with its tools, and to GitHub otherwise", () => {
  const free = JSON.stringify(freeState([pc], Date.now()));
  assert.deepEqual(pick(free), {
    runner: ["self-hosted", "windows", "x64", "frogg-worker", "node", "android"],
    worker: true,
  });
  assert.equal(pick(free, "").worker, true);
  const github = { runner: "ubuntu-latest", worker: false };
  for (const event of EVENTS) assert.equal(pick(free, "node", event).worker, true, event);
  assert.deepEqual(pick(free, "node", "pull_request"), github, "workers refuse those");
  assert.deepEqual(pick(free, "node rust"), github, "a tool is missing");
  const old = JSON.stringify(freeState([pc], Date.now() - 11 * 60_000));
  assert.deepEqual(pick(old), github, "the host is gone");
  assert.deepEqual(pick(JSON.stringify(freeState([], Date.now()))), github, "nothing is free");
  for (const bad of ["", "{", "null", "[]", '{"until":"9e99","tools":[]}', '{"until":9e99}'])
    assert.deepEqual(pick(bad), github, bad);
});

test("tells the repository when a worker comes and goes, and not every time it looks", async (t) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "fallback-"));
  const told: { method?: string; until: number }[] = [];
  let made = false;
  const server = http.createServer(async (q, s) => {
    let body = "";
    for await (const part of q) body += part;
    if (!q.url?.includes("/variables")) return s.end(JSON.stringify({ workflow_runs: [] }));
    if (q.method === "PATCH" && !made) return s.writeHead(404).end("{}");
    made = true;
    told.push({ method: q.method, until: JSON.parse(JSON.parse(body).value).until });
    s.writeHead(q.method === "POST" ? 201 : 204).end();
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  let workers = [pc];
  const github = new Github({
    repos: [{ name: "a/b", tools: [] }],
    runners: {
      register: async () => "allowed",
      workers: async () => workers,
      jobs: async () => [],
    } as unknown as Runners,
    file: path.join(dir, "made.json"),
    scripts: { start: "", hook: "" },
    token: async () => "t",
    log: () => {},
    api: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
  });
  t.after(() => {
    server.close();
    server.closeAllConnections();
    rmSync(dir, { recursive: true });
  });
  const { signal } = new AbortController();
  const look = () => (github as unknown as { look(s: AbortSignal): Promise<string> }).look(signal);
  assert.equal(await look(), "");
  assert.equal(await look(), "");
  assert.equal(told.length, 1, "nothing changed");
  assert.equal(told[0].method, "POST");
  assert.ok(told[0].until > Date.now() / 1000);
  workers = [{ ...pc, state: "off" }];
  await look();
  assert.equal(told.length, 2);
  assert.deepEqual(told[1], { method: "PATCH", until: 0 });
});
