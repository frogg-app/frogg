// End-to-end test of the GitHub provider with GitHub's real runner (its Linux build) on one Linux
// machine, WITHOUT a sandbox, against a mock of GitHub in this file. Never talks to GitHub.
// Needs the github-runner pack: node make-tools.mjs github-runner --os linux --downloads <folder>
// Usage: node --experimental-strip-types github-test.mjs <runtime folder> <FROGG_WORKERS_DIR with the pack>
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { generateKeyPairSync, randomUUID } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  cpSync,
  linkSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { Runners } from "../../../plugins/workers/client/runners.mjs";
import { Github, LABELS } from "../../../plugins/workers/src/github.ts";

const programs = path.join(import.meta.dirname, "..", "target", "dev", "release");
const runtime = path.resolve(process.argv[2]);
const tools = path.resolve(process.argv[3]);
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-github-test-"));
const at = (...p) => path.join(root, ...p);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const lan = Object.values(os.networkInterfaces())
  .flat()
  .find((a) => a.family === "IPv4" && !a.internal).address;
const MOCK = 7985;
// By the LAN address, since loopback never goes through the proxy.
const base = `http://${lan}:${MOCK}`;
const env = {
  ...process.env,
  FROGG_WORKERS_DIR: at("hub"),
  FROGG_WORKER_DIR: at("worker"),
  FROGG_WORKERS_PORT: "7980",
  FROGG_WORKERS_CLIENT_PORT: "7981",
  FROGG_WORKERS_CI_ALLOW: `${lan}:${MOCK}`,
};
for (const d of ["hub/packs", "worker", "app/runtime", "plugin"])
  mkdirSync(at(d), { recursive: true });
cpSync(path.join(tools, "tools/linux"), at("hub/tools/linux"), { recursive: true });
for (const f of readdirSync(at("hub/tools/linux"))) {
  const { sha256 } = JSON.parse(readFileSync(at("hub/tools/linux", f), "utf8"));
  try {
    linkSync(path.join(tools, "packs", sha256), at("hub/packs", sha256));
  } catch {
    symlinkSync(path.join(tools, "packs", sha256), at("hub/packs", sha256));
  }
}
const hub = path.join(programs, "frogg-workers-hub");
copyFileSync(path.join(programs, "frogg-worker"), at("app/frogg-worker"));
for (const f of ["node", "node_modules", "browsers"])
  symlinkSync(path.join(runtime, f), at("app/runtime", f));
copyFileSync(path.join(programs, "frogg-worker-guest"), at("app/runtime/frogg-worker-guest"));
chmodSync(at("app/runtime/frogg-worker-guest"), 0o755);

// ---- GitHub, as far as a runner and the provider need it.
const TOKEN = "ghp_owner-credential-of-this-test";
const b64 = (v) => Buffer.from(JSON.stringify(v)).toString("base64");
const jwt = `${Buffer.from('{"alg":"none"}').toString("base64url")}.${Buffer.from(JSON.stringify({ orch_id: "o", exp: 4e9, nbf: 1, scp: "Actions.Results:a:b" })).toString("base64url")}.c2lnbmF0dXJl`;
const rsa = () => {
  const k = generateKeyPairSync("rsa", { modulusLength: 2048 }).privateKey.export({
    format: "jwk",
  });
  const n = (s) => Buffer.from(s, "base64url").toString("base64");
  return {
    d: n(k.d),
    dp: n(k.dp),
    dq: n(k.dq),
    exponent: n(k.e),
    inverseQ: n(k.qi),
    modulus: n(k.n),
    p: n(k.p),
    q: n(k.q),
  };
};
const map = (o) => ({ type: 2, map: Object.entries(o).map(([Key, Value]) => ({ Key, Value })) });
const dict = (o) => ({
  t: 2,
  d: Object.entries(o).map(([k, v]) => ({ k, v: typeof v === "object" ? dict(v) : v })),
});
const gh = {
  runs: [],
  handOut: null,
  runners: new Map(),
  steps: [],
  completed: [],
  session: null,
  log: [],
  seen: "",
};
/** What the service gives a runner for a job. Both steps would tell us that they ran. */
function message(event, payload) {
  const step = (name, condition) => ({
    type: "action",
    id: randomUUID(),
    name,
    contextName: name,
    displayNameToken: name,
    condition,
    reference: { type: "script" },
    inputs: map({ script: `echo "step output"; curl -sS -X POST ${base}/step/${event}/${name}` }),
  });
  return {
    messageType: "RunnerJobRequest",
    plan: {
      scopeIdentifier: randomUUID(),
      planId: randomUUID(),
      planType: "actions",
      version: 12,
      planGroup: "x",
    },
    timeline: { id: randomUUID() },
    jobId: randomUUID(),
    jobDisplayName: "build",
    jobName: "build",
    requestId: 1,
    lockedUntil: "2030-01-01T00:00:00Z",
    resources: {
      endpoints: [
        {
          name: "SystemVssConnection",
          url: `${base}/run/`,
          authorization: { scheme: "OAuth", parameters: { AccessToken: jwt } },
          data: {},
          isShared: false,
          isReady: true,
        },
      ],
    },
    contextData: {
      github: dict({
        event_name: event,
        repository: "a/b",
        ref: payload.ref ?? "refs/heads/main",
        sha: "0".repeat(40),
        workspace: "",
        server_url: base,
        api_url: base,
        repository_owner: "a",
        event: payload,
        actor: "x",
        run_id: "1",
        run_number: "1",
        job: "build",
        workflow: "w",
      }),
      needs: dict({}),
      strategy: dict({}),
      matrix: null,
      inputs: dict({}),
      vars: dict({}),
    },
    // Tries to talk the hook out of it.
    environmentVariables: [
      map({
        GITHUB_EVENT_NAME: "push",
        FROGG_GITHUB_REPO: "a/b",
        NODE_OPTIONS: "--require=/nowhere.js",
      }),
    ],
    variables: {
      "system.github.token": { value: "job-token", isSecret: true },
      "system.workflowFileFullPath": { value: "a/b/.github/workflows/w.yml" },
    },
    steps: [step("first", "success()"), step("always", "always()")],
    fileTable: ["w.yml"],
    mask: [],
    workspace: {},
  };
}
const mock = http.createServer(async (q, r) => {
  let body = "";
  for await (const d of q) body += d;
  const url = new URL(q.url, base);
  gh.log.push(`${q.method} ${url.pathname}`);
  const send = (status, v) => {
    r.writeHead(status, { "content-type": "application/json" });
    r.end(v === undefined ? "" : JSON.stringify(v));
  };
  const p = url.pathname;
  if (p.startsWith("/repos/")) {
    if (q.headers.authorization !== `Bearer ${TOKEN}`) return send(401, {});
    const to = p.replace("/repos/a/b/actions", "");
    if (to === "/runs")
      return send(200, {
        workflow_runs: gh.runs.filter((x) => x.status === url.searchParams.get("status")),
      });
    if (/^\/runs\/\d+\/jobs$/.test(to))
      return send(200, { jobs: gh.runs.find((x) => x.id === +to.split("/")[2]).jobs });
    if (to.startsWith("/variables")) {
      const { name, value } = JSON.parse(body);
      if (q.method === "PATCH" && !gh.variables?.has(name)) return send(404, {});
      (gh.variables ??= new Map()).set(name, JSON.parse(value));
      return send(q.method === "PATCH" ? 204 : 201);
    }
    if (to === "/runners/generate-jitconfig") {
      const { name, labels, work_folder } = JSON.parse(body);
      assert.deepEqual(labels, LABELS);
      const runner = { id: 100 + gh.runners.size, name, status: "offline", busy: false };
      gh.runners.set(runner.id, runner);
      const settings = {
        agentId: runner.id,
        agentName: name,
        poolId: 1,
        poolName: "Default",
        ephemeral: true,
        serverUrl: `${base}/broker/`,
        gitHubUrl: "https://github.com/a/b",
        workFolder: work_folder,
        useV2Flow: true,
        serverUrlV2: `${base}/broker/`,
      };
      return send(201, {
        runner,
        encoded_jit_config: b64({
          ".runner": b64(settings),
          ".credentials": b64({
            scheme: "OAuth",
            data: {
              clientId: randomUUID(),
              authorizationUrl: `${base}/token`,
              requireFipsCryptography: "true",
            },
          }),
          ".credentials_rsaparams": b64(rsa()),
        }),
      });
    }
    const runner = gh.runners.get(+to.split("/")[2]);
    if (!runner) return send(404, {});
    if (q.method === "DELETE") gh.runners.delete(runner.id);
    return send(200, runner);
  }
  // From here on it is the runner that asks: never with the owner's credential.
  gh.seen += `${JSON.stringify(q.headers)}${body}`;
  if (p === "/token")
    return send(200, { access_token: jwt, token_type: "bearer", expires_in: 3600 });
  if (p === "/broker/session" && q.method === "POST") {
    gh.session = { ...JSON.parse(body), sessionId: randomUUID() };
    return send(200, gh.session);
  }
  if (p === "/broker/message") {
    gh.disableUpdate = url.searchParams.get("disableUpdate");
    if (!gh.handOut) {
      await wait(500);
      return send(202);
    }
    gh.job = gh.handOut;
    gh.handOut = null;
    return send(200, {
      messageId: 1,
      messageType: "RunnerJobRequest",
      body: JSON.stringify({ id: "1", runner_request_id: "r1", run_service_url: `${base}/run/` }),
    });
  }
  if (p === "/run/acquirejob") return send(200, gh.job);
  if (p === "/run/renewjob") return send(200, { lockedUntil: "2030-01-01T00:00:00Z" });
  if (p === "/run/completejob") {
    gh.completed.push(JSON.parse(body).conclusion);
    return send(200, {});
  }
  if (p.startsWith("/step/")) gh.steps.push(p.slice(6));
  send(200, {});
});
await new Promise((r) => mock.listen(MOCK, "0.0.0.0", r));

// ---- The hub, a worker that takes CI jobs, and the provider.
const link = spawnSync(hub, ["link", "127.0.0.1"], { env, encoding: "utf8" }).stdout.trim();
writeFileSync(
  at("worker/settings.json"),
  JSON.stringify({ link, acceptCi: true, busyCpuPercent: 100, runOnBattery: true }),
);
const logs = { hub: "", worker: "", provider: "" };
const start = (name, program, args) => {
  const child = spawn(program, args, { env, stdio: ["pipe", "pipe", "pipe"], detached: true });
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (logs[name] += d));
  return child;
};
const hubRun = start("hub", hub, ["serve", "--json"]);
let ci = { providers: [], jobs: [] };
createInterface({ input: hubRun.stdout }).on("line", (l) => {
  const e = JSON.parse(l);
  if (e.event === "ci") ci = e;
});
const worker = start("worker", at("app/frogg-worker"), []);
async function until(what, ok, ms = 60000) {
  const end = Date.now() + ms;
  while (!(await ok())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await wait(100);
  }
}
const runners = new Runners({
  id: "github",
  name: "GitHub Actions",
  dataDir: at("plugin"),
  workersDir: at("hub"),
});
const script = (name) =>
  readFileSync(
    path.join(import.meta.dirname, "../../../plugins/workers/client/github", name),
    "utf8",
  );
const github = new Github({
  repos: [{ name: "a/b", tools: [] }],
  runners,
  file: at("plugin/github-runners.json"),
  scripts: { start: script("start.cjs"), hook: script("hook.cjs") },
  token: async () => TOKEN,
  log: (m) => (logs.provider += `${m}\n`),
  api: base,
  os: "linux",
  everyMs: 1000,
});
const stop = new AbortController();
const from = { full_name: "a/b" };
const queue = (id, event) =>
  gh.runs.push({
    id,
    name: "CI",
    event,
    status: "queued",
    head_repository: from,
    jobs: [{ id: id * 10, name: "build", status: "queued", labels: LABELS }],
  });
const follow = async (job, signal) => {
  let out = "";
  for await (const e of runners.follow(job.id, { signal })) if (e.event === "output") out += e.data;
  return out;
};

const steps = {
  "makes no runner for a queued pull request": async () => {
    await until("the provider to ask", () => ci.providers.some((p) => p.id === "github"));
    assert.ok(
      !gh.log.some((l) => l.includes("/repos/")),
      "asks GitHub nothing before it is allowed",
    );
    hubRun.stdin.write('{"id":1,"cmd":"provider-allow","code":"github"}\n');
    queue(1, "pull_request");
    await until(
      "a look at GitHub",
      () => gh.log.filter((l) => l.endsWith("/actions/runs")).length > 4,
    );
    assert.equal(gh.runners.size, 0);
  },
  "runs a push job on GitHub's own runner, through the proxy": async () => {
    gh.handOut = message("push", { ref: "refs/heads/main", repository: { full_name: "a/b" } });
    queue(2, "push");
    await until("the job", () => ci.jobs.length === 1);
    const out = await follow(ci.jobs[0]);
    assert.deepEqual(gh.steps, ["push/first", "push/always"], out);
    await until("its end", () => ci.jobs[0].state === "ended");
    assert.equal(ci.jobs[0].reason, "exited", out);
    assert.deepEqual(gh.completed, ["succeeded"]);
    assert.equal(gh.disableUpdate, "true");
    assert.match(out, /Running job: build/);
    await until("the runner to be gone", () => gh.runners.size === 0);
  },
  "runs no step of a pull request handed out in its place, not even always()": async () => {
    gh.steps.length = gh.completed.length = 0;
    gh.runs.length = 0;
    gh.handOut = message("pull_request", {
      pull_request: { number: 1 },
      repository: { full_name: "a/b" },
    });
    queue(3, "push");
    await until("the job", () => ci.jobs.length === 2);
    const out = await follow(ci.jobs[0]);
    await until("its end", () => ci.jobs[0].state === "ended");
    assert.match(out, /Running job: build/);
    assert.deepEqual(gh.steps, [], out);
    assert.equal(ci.jobs[0].reason, "stopped-by-job");
    assert.match(ci.jobs[0].detail, /refused the job: pull_request jobs do not run here/);
    console.log(`   GitHub was told: ${gh.completed.join(", ") || "nothing"}`);
  },
  "the owner's credential and the one-time configuration stay where they belong": async () => {
    assert.ok(!gh.seen.includes(TOKEN));
    for (const text of [logs.hub, logs.worker, logs.provider]) {
      assert.ok(
        !text.includes(TOKEN) &&
          !text.includes("ACTIONS_RUNNER_INPUT") &&
          !/ey[\w+/=]{200}/.test(text),
      );
    }
  },
};
let failed = false;
try {
  await until("the worker's code", () => /code \S+/.test(logs.worker));
  spawnSync(hub, ["approve", logs.worker.match(/code (\S+)/)[1]], { env });
  await until("approval", () => /approved, ready/.test(logs.worker));
  void github.run(stop.signal);
  for (const [name, step] of Object.entries(steps)) {
    const t = Date.now();
    await step();
    console.log(`ok: ${name} (${Date.now() - t} ms)`);
  }
} catch (e) {
  failed = true;
  console.log(
    `FAILED: ${e.stack}\n--- worker\n${logs.worker.slice(-2500)}\n--- provider\n${logs.provider}\n--- hub\n${logs.hub.slice(-1500)}\n--- mock\n${gh.log.slice(-40).join("\n")}`,
  );
  const last = ci.jobs[0] && follow(ci.jobs[0], AbortSignal.timeout(2000));
  console.log(await last?.catch((x) => x.message));
  if (process.env.KEEP)
    spawnSync("cp", ["-r", at("worker/work/t/github-runner/_diag"), "/tmp/frogg-github-kept"]);
}
stop.abort();
for (const c of [hubRun, worker]) c.kill("SIGTERM");
mock.close();
mock.closeAllConnections();
await wait(1500);
spawnSync("pkill", ["-f", `^${root}/`]);
await wait(300);
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
