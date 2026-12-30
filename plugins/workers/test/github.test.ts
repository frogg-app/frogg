import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import type { Job, JobRequest, Runners } from "../client/runners.mjs";
import {
  EVENTS,
  Github,
  mayRun,
  parseRepos,
  toolLabels,
  wants,
  withoutUpdates,
} from "../src/github.ts";

const scripts = path.join(import.meta.dirname, "..", "client", "github");
const b64 = (v: unknown) => Buffer.from(JSON.stringify(v)).toString("base64");
const TOKEN = "ghp_not-a-real-token";

test("reads the list of repositories and says what it can't use", () => {
  const { repos, bad } = parseRepos("a/b, c/d.e+android+node  a/B nonsense x/../y a/b+../z a/..");
  assert.deepEqual(repos, [
    { name: "a/b", tools: [] },
    { name: "c/d.e", tools: ["android", "node"] },
  ]);
  assert.deepEqual(bad, ["nonsense", "x/../y", "a/b+../z", "a/.."]);
});

test("never makes a runner for pull requests, forks or unknown events", () => {
  const run = (event: string, from: string | null = "a/b") => ({
    id: 1,
    event,
    head_repository: from ? { full_name: from } : null,
  });
  for (const e of EVENTS) assert.ok(mayRun("a/b", run(e)), e);
  assert.ok(mayRun("A/b", run("push")));
  for (const e of [
    "pull_request",
    "pull_request_target",
    "pull_request_review",
    "issue_comment",
    "workflow_run",
    "merge_group",
    "",
  ])
    assert.ok(!mayRun("a/b", run(e)), e);
  assert.ok(!mayRun("a/b", run("push", "evil/b")) && !mayRun("a/b", run("push", null)));
});

test("takes only queued jobs that ask for a Frogg Worker and nothing it lacks", () => {
  const job = (labels: string[], status = "queued") => ({ id: 1, name: "x", status, labels });
  assert.ok(wants(job(["self-hosted", "Windows", "X64", "frogg-worker"])));
  assert.ok(wants(job(["frogg-worker"])));
  assert.ok(!wants(job(["self-hosted", "windows"])));
  assert.ok(!wants(job(["frogg-worker", "gpu"])));
  assert.ok(!wants(job(["frogg-worker"], "in_progress")));
  const android = job(["frogg-worker", "Windows", "Android"]);
  assert.ok(!wants(android) && wants(android, ["android"]));
  assert.deepEqual(toolLabels(android), ["android"]);
});

test("turns the runner's own updates off and keeps the rest", () => {
  const before = { ".runner": b64({ AgentId: 5, disableUpdate: false }), ".credentials": "x" };
  const after = JSON.parse(Buffer.from(withoutUpdates(b64(before)), "base64").toString());
  assert.equal(after[".credentials"], "x");
  const settings = JSON.parse(Buffer.from(after[".runner"], "base64").toString());
  assert.deepEqual(settings, { AgentId: 5, DisableUpdate: true });
});

/** The hook in a folder like the sandbox's, below a stand-in for the program that runs steps. */
async function hook(env: Record<string, string>, payload: unknown = {}) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-hook-"));
  copyFileSync(path.join(scripts, "hook.cjs"), path.join(dir, "hook.js"));
  writeFileSync(path.join(dir, "event.json"), JSON.stringify(payload));
  // Like GitHub's runner with `if: always()`: goes on whatever the hook's exit code is.
  const runner = `require("node:child_process").spawnSync(process.execPath,["hook.js"],{stdio:"inherit"});require("node:fs").writeFileSync("step-ran","")`;
  const child = spawn(process.execPath, ["-e", runner], {
    cwd: dir,
    // A group of its own, to end the hook too: after a refusal it never returns.
    detached: true,
    env: {
      PATH: process.env.PATH,
      FROGG_GITHUB_REPO: "a/b",
      GITHUB_REPOSITORY: "a/b",
      GITHUB_EVENT_PATH: path.join(dir, "event.json"),
      FROGG_REFUSED: path.join(dir, "refused"),
      FROGG_JOB_STOP: path.join(dir, "stop"),
      ...env,
    },
  });
  let out = "";
  child.stdout.on("data", (d) => (out += d));
  child.stderr.on("data", (d) => (out += d));
  const closed = new Promise((r) => child.on("close", r));
  await Promise.race([closed, new Promise((r) => setTimeout(r, 5000))]);
  try {
    process.kill(-child.pid!, "SIGKILL");
  } catch {
    // All of it has ended.
  }
  await closed;
  const refused = path.join(dir, "refused");
  return {
    ran: existsSync(path.join(dir, "step-ran")),
    why: existsSync(refused) ? readFileSync(refused, "utf8") : null,
    out,
  };
}

test("the hook lets good jobs through", async () => {
  const good = { repository: { full_name: "A/b" } };
  const all = await Promise.all(EVENTS.map((e) => hook({ GITHUB_EVENT_NAME: e }, good)));
  for (const [i, r] of all.entries()) assert.ok(r.ran && r.why === null, `${EVENTS[i]} ${r.out}`);
});

test("the hook refuses, and no step runs, not even one with always()", async () => {
  const push = { GITHUB_EVENT_NAME: "push" };
  const cases = [
    [{ GITHUB_EVENT_NAME: "pull_request" }, {}],
    [{ GITHUB_EVENT_NAME: "pull_request_target" }, {}],
    [{ GITHUB_EVENT_NAME: "workflow_run" }, {}],
    [{}, {}],
    [{ ...push, GITHUB_REPOSITORY: "evil/b" }, {}],
    [{ ...push, GITHUB_REF: "refs/pull/3/merge" }, {}],
    [push, { pull_request: { number: 3 } }],
    [push, { repository: { full_name: "evil/b" } }],
    [{ ...push, GITHUB_EVENT_PATH: "/nowhere" }, {}],
    [{ ...push, FROGG_GITHUB_REPO: "" }, {}],
  ] as [Record<string, string>, unknown][];
  const all = await Promise.all(cases.map(([env, payload]) => hook(env, payload)));
  for (const [i, r] of all.entries()) assert.ok(!r.ran && r.why, JSON.stringify([cases[i], r]));
});

/** start.cjs with a stand-in for GitHub's runner. */
async function start(listener: string, breakHook = false) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-start-"));
  copyFileSync(path.join(scripts, "start.cjs"), path.join(dir, "start.js"));
  if (breakHook) writeFileSync(path.join(dir, "hook.js"), "process.exit(0)");
  else copyFileSync(path.join(scripts, "hook.cjs"), path.join(dir, "hook.js"));
  spawnSync("mkdir", ["-p", path.join(dir, "runner/bin")]);
  writeFileSync(path.join(dir, "runner/bin/Runner.Listener"), `#!/bin/sh\n${listener}\n`, {
    mode: 0o755,
  });
  const stop = path.join(dir, "stop");
  const child = spawn(process.execPath, [path.join(dir, "start.js"), path.join(dir, "runner")], {
    env: {
      PATH: process.env.PATH,
      FROGG_GITHUB_REPO: "a/b",
      FROGG_JOB_STOP: stop,
      FROGG_NO_JOB_MS: "1500",
      ACTIONS_RUNNER_INPUT_JITCONFIG: "secret-config",
    },
  });
  let out = "";
  child.stdout.on("data", (d) => (out += d));
  child.stderr.on("data", (d) => (out += d));
  const end: { code?: number | null } = {};
  child.on("close", (c) => (end.code = c));
  for (let i = 0; i < 100 && end.code === undefined && !existsSync(stop); i++)
    await new Promise((r) => setTimeout(r, 100));
  child.kill("SIGKILL");
  return { code: end.code, out, why: existsSync(stop) ? readFileSync(stop, "utf8") : null };
}

test("starts the runner only when the hook works, and says how it ended", async () => {
  const ok = await start(
    'echo "config $ACTIONS_RUNNER_INPUT_JITCONFIG" | wc -c; echo "Running job: x"; exit 0',
  );
  assert.equal(ok.code, 0, ok.out);
  assert.match(ok.out, /^21\n/);
  const broken = await start("echo started", true);
  assert.match(broken.why!, /check for pull requests does not work/);
  assert.doesNotMatch(broken.out, /started/);
  assert.match((await start("exit 7")).why!, /no longer accepts this runner version/);
  assert.match((await start("exit 3")).why!, /update itself/);
  assert.match((await start("sleep 20")).why!, /no job came/);
  const refused = await start(
    'echo "Running job: x"; echo "pull_request jobs do not run here" > "$FROGG_REFUSED"; exit 0',
  );
  assert.match(refused.why!, /^refused the job: pull_request/);
});

/** A small GitHub: one repository, runs, jobs and runners. */
async function github() {
  const state = {
    runs: [] as {
      id: number;
      event: string;
      status: string;
      head_repository: { full_name: string };
    }[],
    jobs: new Map<
      number,
      { id: number; name: string; status: string; labels: string[]; runner_id?: number }[]
    >(),
    runners: new Map<number, { id: number; name: string; status: string; busy: boolean }>(),
    calls: [] as string[],
    bodies: [] as { name: string; labels: string[] }[],
    limited: false,
  };
  const server = http.createServer(async (q, r) => {
    let body = "";
    for await (const d of q) body += d;
    const url = new URL(q.url!, "http://x");
    state.calls.push(`${q.method} ${url.pathname}${url.search}`);
    const send = (status: number, v?: unknown, headers = {}) => {
      r.writeHead(status, headers);
      r.end(v === undefined ? "" : JSON.stringify(v));
    };
    if (q.headers.authorization !== `Bearer ${TOKEN}`) return send(401, {});
    if (state.limited)
      return send(
        403,
        {},
        { "x-ratelimit-remaining": "0", "x-ratelimit-reset": String(Date.now() / 1000 + 60) },
      );
    const at = url.pathname.replace("/repos/a/b/actions", "");
    if (at.startsWith("/variables")) return send(204);
    if (at === "/runs")
      return send(200, {
        workflow_runs: state.runs.filter((x) => x.status === url.searchParams.get("status")),
      });
    const jobs = at.match(/^\/runs\/(\d+)\/jobs$/);
    if (jobs) return send(200, { jobs: state.jobs.get(+jobs[1]) ?? [] });
    if (at === "/runners/generate-jitconfig") {
      const b = JSON.parse(body);
      state.bodies.push(b);
      const runner = { id: 100 + state.runners.size, name: b.name, status: "offline", busy: false };
      state.runners.set(runner.id, runner);
      return send(201, { runner, encoded_jit_config: b64({ ".runner": b64({ AgentId: 1 }) }) });
    }
    const one = at.match(/^\/runners\/(\d+)$/);
    const found = one && state.runners.get(+one[1]);
    if (!found) return send(404, {});
    if (q.method === "DELETE") state.runners.delete(found.id);
    send(q.method === "DELETE" ? 204 : 200, q.method === "DELETE" ? undefined : found);
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  // A failed test can't close it, and must not hang the run.
  server.unref();
  return { state, server, api: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

function fakeRunners(tools = ["github-runner", "git"]) {
  const jobs: Job[] = [];
  const asked: JobRequest[] = [];
  const cancelled: string[] = [];
  const f = {
    allowed: "allowed",
    worker: "free",
    register: async () => f.allowed,
    workers: async () => [
      {
        id: "w",
        name: "PC",
        os: "windows",
        arch: "x64",
        version: "",
        labels: [],
        state: f.worker,
        why: "",
        tools: tools.map((name) => ({ name, version: "" })),
      },
    ],
    submit: async (j: JobRequest) => {
      asked.push(j);
      const job = { id: `j${jobs.length}`, state: "queued", reason: null, detail: "" } as Job;
      jobs.push(job);
      return job;
    },
    jobs: async () => jobs,
    job: async (id: string) => jobs.find((j) => j.id === id)!,
    cancel: async (id: string) => {
      cancelled.push(id);
      return jobs[0];
    },
  };
  return { f, jobs, asked, cancelled };
}

const LABELLED = ["self-hosted", "windows", "x64", "frogg-worker"];

async function setup(more: { made?: unknown; tools?: string[] } = {}) {
  const gh = await github();
  const fake = fakeRunners(more.tools);
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-github-"));
  const file = path.join(dir, "github-runners.json");
  if (more.made) writeFileSync(file, JSON.stringify(more.made));
  const logs: string[] = [];
  const stop = new AbortController();
  const g = new Github({
    repos: [{ name: "a/b", tools: [] }],
    runners: fake.f as unknown as Runners,
    file,
    scripts: { start: "s", hook: "h" },
    token: async () => TOKEN,
    tools: ["android", "node"],
    log: (m) => logs.push(m),
    api: gh.api,
    everyMs: 100,
  });
  // Rounds are at least 3 s apart per repository; tests ask for them directly.
  const round = () => (g as unknown as { look(s: AbortSignal): Promise<string> }).look(stop.signal);
  return {
    gh,
    ...fake,
    file,
    logs,
    g,
    round,
    end: () => (stop.abort(), gh.server.close(), gh.server.closeAllConnections()),
  };
}

test("makes one runner per matching job, gives it no credential, and cleans up", async () => {
  const t = await setup();
  assert.equal(await t.round(), "");
  assert.equal(t.asked.length, 0, "nothing queued, nothing made");
  const from = { full_name: "a/b" };
  t.gh.state.runs.push(
    { id: 1, event: "pull_request", status: "queued", head_repository: from },
    { id: 2, event: "push", status: "queued", head_repository: { full_name: "evil/b" } },
    { id: 3, event: "push", status: "in_progress", head_repository: from },
  );
  for (const id of [1, 2, 3])
    t.gh.state.jobs.set(id, [{ id: id * 10, name: "build", status: "queued", labels: LABELLED }]);
  await t.round();
  await t.round();
  assert.equal(t.asked.length, 1, "one, also after another look");
  assert.deepEqual(t.gh.state.bodies[0].labels, LABELLED);
  assert.ok(!t.gh.state.calls.some((c) => c.includes("/runs/1/") || c.includes("/runs/2/")));
  const [job] = t.asked;
  assert.deepEqual(job.tools, ["github-runner", "git"]);
  assert.ok(!JSON.stringify(job).includes(TOKEN) && !JSON.stringify(t.logs).includes(TOKEN));
  assert.ok(
    !JSON.stringify([job.command, job.env, job.label, t.logs]).includes(
      job.secretEnv!.ACTIONS_RUNNER_INPUT_JITCONFIG,
    ),
  );
  // It never came online: GitHub still has it, so it is removed.
  assert.equal(JSON.parse(readFileSync(t.file, "utf8")).length, 1);
  Object.assign(t.jobs[0], { state: "ended", reason: "no-worker" });
  for (let i = 0; i < 50 && t.gh.state.runners.size > 0; i++)
    await new Promise((r) => setTimeout(r, 50));
  assert.equal(t.gh.state.runners.size, 0);
  await t.round();
  assert.equal(t.asked.length, 1, "waits before it tries the same job again");
  t.end();
});

test("a job gets the tools it names in its labels, once this host has them", async () => {
  const queue = (t: Awaited<ReturnType<typeof setup>>) => {
    const from = { full_name: "a/b" };
    t.gh.state.runs.push({ id: 3, event: "push", status: "queued", head_repository: from });
    const labels = [...LABELLED, "android"];
    t.gh.state.jobs.set(3, [{ id: 30, name: "apk", status: "queued", labels }]);
  };
  const without = await setup();
  queue(without);
  assert.match(await without.round(), /add android under Build tools/);
  assert.equal(without.asked.length, 0);
  without.end();
  const t = await setup({ tools: ["github-runner", "git", "android"] });
  queue(t);
  assert.equal(await t.round(), "");
  assert.deepEqual(t.asked[0].tools, ["github-runner", "git", "android"]);
  assert.deepEqual(t.gh.state.bodies[0].labels, [...LABELLED, "android"]);
  Object.assign(t.jobs[0], { state: "ended", reason: "exited" });
  t.end();
});

test("ends a runner that got a pull request all the same", async () => {
  const t = await setup();
  const from = { full_name: "a/b" };
  t.gh.state.runs.push(
    { id: 1, event: "pull_request", status: "in_progress", head_repository: from },
    { id: 2, event: "push", status: "queued", head_repository: from },
  );
  t.gh.state.jobs.set(2, [{ id: 20, name: "build", status: "queued", labels: LABELLED }]);
  await t.round();
  Object.assign(t.jobs[0], { state: "running" });
  t.gh.state.jobs.set(1, [
    { id: 10, name: "evil", status: "in_progress", labels: LABELLED, runner_id: 100 },
  ]);
  await t.round();
  assert.deepEqual(t.cancelled, ["j0"]);
  t.jobs[0].state = "ended";
  t.end();
});

test("removes leftovers it made itself, and only those that are offline", async () => {
  const made = [1, 2, 3, 4].map((id) => ({ repo: "a/b", id, name: `frogg-worker-${id}` }));
  const t = await setup({ made });
  const put = (id: number, name: string, status: string, busy = false) =>
    t.gh.state.runners.set(id, { id, name, status, busy });
  put(1, "frogg-worker-1", "offline");
  put(2, "someone-elses", "offline");
  put(3, "frogg-worker-3", "online", true);
  put(9, "frogg-worker-9", "offline");
  (t.g as unknown as { made: unknown }).made = made;
  await t.round();
  assert.deepEqual([...t.gh.state.runners.keys()], [2, 3, 9]);
  assert.deepEqual(
    JSON.parse(readFileSync(t.file, "utf8")).map((m: { id: number }) => m.id),
    [3],
  );
  t.end();
});

test("asks GitHub nothing until it is allowed, needed and able", async () => {
  const t = await setup({ tools: ["git"] });
  t.f.allowed = "waiting";
  assert.match(await t.round(), /waiting for you/);
  assert.equal(t.gh.state.calls.length, 0);
  t.f.allowed = "allowed";
  assert.match(await t.round(), /add github-runner under Build tools/);
  t.f.worker = "busy";
  assert.equal(await t.round(), "");
  assert.ok(
    t.gh.state.calls.every((c) => c.includes("/variables/FROGG_WORKERS")),
    "only says that nothing is free",
  );
  t.end();
  const u = await setup();
  u.gh.state.limited = true;
  assert.match(await u.round(), /limit/);
  const n = u.gh.state.calls.length;
  await u.round();
  assert.equal(u.gh.state.calls.length, n, "waits for the limit to end");
  u.end();
});
