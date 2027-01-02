// End-to-end test of CI jobs on one Linux machine: hub, worker and guest, WITHOUT a sandbox.
// Build first: CARGO_TARGET_DIR=target/dev cargo build --release --features dev-no-sandbox
// Usage: node ci-test.mjs <runtime folder with node and playwright> [--online]
//   [--programs <folder with an ordinary build> --bare]   the owner's choice of no sandbox, and Frogg's
//   [--old-hub <program>] [--old-worker <folder with frogg-worker and frogg-worker-guest>]
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";
import { Runners } from "../../../plugins/workers/client/runners.mjs";

const option = (name) => {
  const i = process.argv.indexOf(name);
  return i < 0 ? null : process.argv[i + 1];
};
const bare = process.argv.includes("--bare");
const programs =
  option("--programs") ?? path.join(import.meta.dirname, "..", "target", "dev", "release");
const oldHub = option("--old-hub");
const oldWorker = option("--old-worker");
const runtime = path.resolve(process.argv[2]);
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-ci-test-"));
const at = (...p) => path.join(root, ...p);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const PORT = 7982;
const env = {
  ...process.env,
  FROGG_WORKERS_DIR: at("hub"),
  FROGG_WORKER_DIR: at("worker"),
  FROGG_WORKERS_PORT: String(PORT),
  FROGG_WORKERS_CLIENT_PORT: String(PORT + 1),
};
for (const d of ["hub", "worker", "app/runtime", "plugin"]) mkdirSync(at(d), { recursive: true });
const hub = path.resolve(oldHub ?? path.join(programs, "frogg-workers-hub"));
const apps = path.resolve(oldWorker ?? programs);
copyFileSync(path.join(apps, "frogg-worker"), at("app/frogg-worker"));
for (const f of ["node", "node_modules", "browsers"])
  symlinkSync(path.join(runtime, f), at("app/runtime", f));
copyFileSync(path.join(apps, "frogg-worker-guest"), at("app/runtime/frogg-worker-guest"));
chmodSync(at("app/runtime/frogg-worker-guest"), 0o755);

const settings = { busyCpuPercent: 100, runOnBattery: true, keepWarmMinutes: 1 };
const configure = (more) => {
  const file = at("worker/settings.json");
  const old = existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {};
  writeFileSync(file, JSON.stringify({ ...old, ...settings, ...more }));
};
const cli = (...args) => spawnSync(hub, args, { env, encoding: "utf8" });
configure({ link: cli("link", "127.0.0.1").stdout.trim(), noSandbox: bare });

// A tool pack for this system, and a web server that stands for one on the LAN.
mkdirSync(at("tool/bin"), { recursive: true });
writeFileSync(at("tool/bin/frogg-hello"), '#!/bin/sh\necho "hello from the pack, $TOOL_HOME"\n', {
  mode: 0o755,
});
if (!oldHub) {
  const made = cli(
    "tools",
    "add",
    "hello",
    at("tool"),
    "linux",
    "--version",
    "1.0",
    "--path",
    "bin",
    "--env",
    "TOOL_HOME=${tool:hello}",
  );
  assert.equal(made.status, 0, made.stderr);
}
let hits = 0;
const big = Buffer.alloc(30_000_000, "x");
const lan = http.createServer((q, r) => {
  hits++;
  let n = 0;
  q.on("data", (d) => (n += d.length));
  q.on("end", () => r.end(q.url === "/big" ? big : `lan ${q.method} ${q.url} ${n}`));
});
await new Promise((r) => lan.listen(0, "127.0.0.1", r));
const lanPort = lan.address().port;

const logs = { hub: "", worker: "" };
const events = { workers: [], ci: { providers: [], jobs: [] } };
const replies = new Map();
const start = (name, program, args, extra = {}) => {
  const child = spawn(program, args, {
    env: { ...env, ...extra },
    stdio: ["pipe", "pipe", "pipe"],
    detached: true,
  });
  child.stdout.on("data", (d) => (logs[name] += d));
  child.stderr.on("data", (d) => (logs[name] += d));
  return child;
};
const hubRun = start("hub", hub, ["serve", "--json"], {
  FROGG_WORKERS_CI_ALLOW: `127.0.0.1:${lanPort}`,
});
createInterface({ input: hubRun.stdout }).on("line", (line) => {
  const e = JSON.parse(line);
  if (e.event === "workers") events.workers = e.workers;
  if (e.event === "ci") events.ci = e;
  if (e.event === "reply") replies.get(e.id)?.(e.error);
});
let next = 1;
const person = async (cmd, code, refusal = null) => {
  const id = next++;
  const answer = new Promise((r) => replies.set(id, r));
  hubRun.stdin.write(`${JSON.stringify({ id, cmd, code })}\n`);
  const said = await answer;
  if (refusal) assert.match(said ?? "", refusal);
  else assert.equal(said, null, `${cmd} ${code}`);
};
let worker = start("worker", at("app/frogg-worker"), []);
async function until(what, ok, ms = 20000) {
  const end = Date.now() + ms;
  while (!(await ok())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await wait(100);
  }
}
const alive = (marker) => spawnSync("pgrep", ["-f", marker], { encoding: "utf8" }).stdout.trim();

const ci = new Runners({
  id: "test",
  name: "Test CI",
  dataDir: at("plugin"),
  workersDir: at("hub"),
});
const other = new Runners({
  id: "other",
  name: "Other CI",
  dataDir: at("plugin2"),
  workersDir: at("hub"),
});
const sh = (script, more = {}) => ({ label: "a/b, test", command: ["sh", "-c", script], ...more });
async function follow(job) {
  const r = { out: "", err: "", states: [] };
  for await (const e of ci.follow(job.id)) {
    if (e.event === "output") r[e.stream === "stdout" ? "out" : "err"] += e.data;
    else if (e.event === "job") r.states.push(e.job.state);
    else Object.assign(r, e.job);
  }
  return r;
}
const run = async (script, more) => follow(await ci.submit(sh(script, more)));
const raw = (method, to, headers, body) =>
  new Promise((resolve, reject) => {
    const q = http.request(
      { host: "127.0.0.1", port: PORT + 1, method, path: to, headers },
      (r) => {
        r.resume();
        r.on("end", () => resolve(r.statusCode));
      },
    );
    q.on("error", reject);
    q.end(body);
  });
const SECRET = "hunter2-very-secret";

const steps = {
  "the API lets in only programs that know the token": async () => {
    const file = at("hub/api.json");
    assert.equal(statSync(file).mode & 0o777, 0o600);
    const { token } = JSON.parse(readFileSync(file, "utf8"));
    const good = { authorization: `Bearer ${token}` };
    assert.equal(await raw("GET", "/api/v1", good), 200);
    assert.equal(await raw("GET", "/api/v1", {}), 401);
    assert.equal(await raw("GET", "/api/v1", { authorization: "Bearer x" }), 401);
    assert.equal(await raw("GET", "/api/v1", { ...good, origin: "http://127.0.0.1:7983" }), 403);
    assert.equal(await raw("GET", "/api/v1", { ...good, host: "evil.test" }), 403);
    assert.equal(await raw("GET", "/api/v1/workers", good), 403);
    assert.equal(
      await raw("POST", "/api/v1/providers", { ...good, "content-type": "text/plain" }, "{}"),
      415,
    );
  },
  "a provider can do nothing until a person allows it": async () => {
    assert.equal(await ci.register(), "waiting");
    await assert.rejects(ci.submit(sh("true")), { status: 403 });
    await assert.rejects(ci.workers(), { status: 403 });
    await until("it to be shown", () => events.ci.providers.some((p) => p.id === "test"));
    await person("provider-allow", "test");
    assert.equal(await ci.register(), "allowed");
  },
  "refuses while CI is off, which is the default": async () => {
    const [w] = await ci.workers();
    assert.equal(w.state, "off");
    assert.deepEqual(w.labels, ["linux", "x64", "frogg-worker"]);
    assert.deepEqual(w.tools, [{ name: "hello", version: "1.0" }]);
    const job = await ci.submit(sh("true"));
    await wait(1500);
    assert.equal((await ci.job(job.id)).state, "queued");
    assert.equal((await ci.cancel(job.id)).reason, "cancelled");
    configure({ acceptBuilds: true });
    await wait(6000);
    assert.equal((await ci.workers())[0].state, "off", "compiling is another switch");
    configure({ acceptBuilds: false, acceptCi: true });
    await until("CI on", async () => (await ci.workers())[0].state === "free");
  },
  "runs a job: output, exit code, tools, files, variables, states": async () => {
    const r = await run('frogg-hello; cat in/x; echo "$A-$S" | wc -c; echo oops >&2; pwd; exit 7', {
      tools: ["hello"],
      files: [{ path: "in/x", data: Buffer.from("file\n").toString("base64") }],
      env: { A: "a" },
      secretEnv: { S: SECRET },
    });
    assert.equal(r.reason, "exited", JSON.stringify(r));
    assert.equal(r.exitCode, 7);
    assert.match(
      r.out,
      new RegExp(
        `^hello from the pack, .*/work/t/hello\\nfile\\n${SECRET.length + 3}\\n.*/work/w\\n$`,
      ),
    );
    assert.equal(r.err, "oops\n");
    assert.ok(r.states.includes("running"));
  },
  "wipes the sandbox after each job": async () => {
    await run("echo left > left; echo left > $HOME/left; sleep 98771 & sleep 0.2");
    await until("its processes to be gone", () => !alive("sleep 98771"), 3000);
    await until("its folder to be gone", () => !existsSync(at("worker/work")), 3000);
    const r = await run("ls; ls $HOME; ls ..");
    assert.doesNotMatch(r.out, /left/);
  },
  "reaches the internet through the proxy, but no private address": async () => {
    const get = (url, more = "") => `curl -sS -m 20 ${more} ${url}; echo " [$?]"; `;
    const own = Object.values(os.networkInterfaces())
      .flat()
      .find((a) => a.family === "IPv4" && !a.internal);
    const r = await run(
      get(`http://127.0.0.1:${lanPort}/allowed`, '--noproxy ""') +
        get(`http://127.0.0.1:${lanPort}/post`, '--noproxy "" -d abc') +
        get(`http://127.0.0.1:${lanPort}/tunnel`, '--noproxy "" -p') +
        get(`http://localhost:${lanPort}/other-name`, '--noproxy ""') +
        get(`http://127.0.0.1:${PORT + 1}/api/v1`, '--noproxy ""') +
        get(`http://[::ffff:127.0.0.1]:${lanPort}/`, '--noproxy ""') +
        get(`http://${own?.address ?? "10.0.0.1"}:22/`, '--noproxy ""') +
        get("http://169.254.169.254/latest/meta-data/", '--noproxy ""') +
        "env | grep -i proxy | sort",
    );
    const lines = r.out.split("\n");
    assert.match(lines[0], /^lan GET \/allowed 0 \[0\]/);
    assert.match(lines[1], /^lan POST \/post 3 \[0\]/);
    assert.match(lines[2], /^lan GET \/tunnel 0 \[0\]/);
    assert.equal((r.out.match(/is on a private network/g) ?? []).length, 5, r.out + r.err);
    assert.equal(hits, 3);
    for (const v of [
      "HTTPS_PROXY",
      "https_proxy",
      "npm_config_https_proxy",
      "CARGO_HTTP_PROXY",
      "JAVA_TOOL_OPTIONS=-Dhttp.proxyHost",
    ])
      assert.ok(r.out.includes(v), v);
    if (process.argv.includes("--online")) {
      const web = await run(
        get("https://example.com/", "-o /dev/null -w '%{http_code}'") +
          get("http://localtest.me/", ""),
      );
      assert.match(web.out, /^200 \[0\]/, web.err);
      assert.match(web.out, /private network|not found/);
    }
  },
  "a job without a network reaches nothing, not even what is allowed": async () => {
    const before = hits;
    const r = await run(
      `curl -sS -m 20 --noproxy "" http://127.0.0.1:${lanPort}/allowed; curl -sS -m 20 --noproxy "" -p http://example.com/`,
      { network: false },
    );
    assert.equal(
      (r.out + r.err).match(/this job has no network|CONNECT tunnel failed/g)?.length,
      2,
    );
    assert.equal(hits, before);
  },
  "carries much data through the proxy": async () => {
    const one = `curl -sS --noproxy "" http://127.0.0.1:${lanPort}/big | wc -c`;
    const t = Date.now();
    const r = await run(
      `${one} & ${one} & ${one} & ${one} & wait; head -c 9000000 /dev/zero | curl -sS --noproxy "" -T - http://127.0.0.1:${lanPort}/up`,
    );
    assert.equal(r.out, `${`${big.length}\n`.repeat(4)}lan PUT /up 9000000`);
    console.log(`   129 MB in ${Date.now() - t} ms`);
  },
  "other jobs have no proxy, and don't run beside a CI job": async () => {
    configure({ acceptBuilds: true });
    const build = (...args) => {
      const child = spawn(hub, ["run", "--toolchain", "none", ...args], {
        cwd: at("project"),
        env,
      });
      const out = { text: "" };
      for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (out.text += d));
      return new Promise((done) => child.on("close", (code) => done({ code, text: out.text })));
    };
    mkdirSync(at("project"));
    spawnSync("git", ["init", "-q", at("project")]);
    await until("builds on", async () => (await build("--check")).code === 0);
    const b = await build("--", "sh", "-c", "env | grep -i proxy; echo done");
    assert.equal(b.text.replace(/^\[frogg.*\n/gm, ""), "done\n");
    const job = await ci.submit(sh("sleep 5"));
    await until("the job to run", async () => (await ci.job(job.id)).state === "running");
    assert.equal((await ci.workers())[0].state, "busy");
    assert.equal((await build("--check")).code, 75);
    assert.equal(await raw("GET", "/", {}), 503);
    await until("the hub to know", () => events.workers[0].why === "running a CI job");
    assert.equal(events.workers[0].slots, 0);
    // Queued behind it.
    const second = await run("echo second");
    assert.equal(second.out, "second\n");
    assert.equal((await ci.job(job.id)).reason, "exited");
    assert.equal((await build("--", "true")).code, 0);
    configure({ acceptBuilds: false });
  },
  "a browser still works, and a CI job waits for it to close": async () => {
    const { createRequire } = await import("node:module");
    const { chromium } = createRequire(path.join(runtime, "node_modules/x.js"))("playwright-core");
    await until("a free browser", () => events.workers[0].slots > 0);
    const browser = await chromium.connect(`ws://127.0.0.1:${PORT + 1}/`, {
      exposeNetwork: "<loopback>",
      headers: { "x-playwright-launch-options": JSON.stringify({ channel: "chromium" }) },
    });
    const page = await browser.newPage();
    await page.goto(`http://localhost:${lanPort}/page`);
    assert.match(await page.textContent("body"), /lan GET \/page/);
    const job = await ci.submit(sh("echo after"));
    await wait(1500);
    assert.equal((await ci.job(job.id)).state, "queued");
    assert.equal(await page.evaluate("1+1"), 2);
    await browser.close();
    assert.equal((await follow(job)).out, "after\n");
  },
  "cancels, and stops at the time limit": async () => {
    let job = await ci.submit(sh("sleep 98772 & sleep 98772"));
    await until("the command to start", () => alive("sleep 98772"));
    await ci.cancel(job.id);
    assert.equal((await follow(job)).reason, "cancelled");
    await until("the command to be gone", () => !alive("sleep 98772"), 5000);
    job = await ci.submit(sh("echo started; sleep 98773", { timeLimitMinutes: 1 }));
    const t = Date.now();
    const r = await follow(job);
    assert.equal(r.reason, "time-limit");
    assert.ok(Date.now() - t > 55000 && Date.now() - t < 75000);
    await until("the command to be gone", () => !alive("sleep 98773"), 5000);
  },
  "a job can end itself with all it started": async () => {
    const r = await run('echo "not for here" > "$FROGG_JOB_STOP"; sleep 98774; echo never');
    assert.equal(r.reason, "stopped-by-job");
    assert.equal(r.detail, "not for here");
    assert.doesNotMatch(r.out, /never/);
  },
  "providers can't see or touch each other's jobs": async () => {
    await other.register();
    await until("it to be shown", () => events.ci.providers.length === 2);
    await person("provider-allow", "other");
    const job = await ci.submit(sh("sleep 3"));
    await assert.rejects(other.job(job.id), { status: 404 });
    await assert.rejects(other.cancel(job.id), { status: 404 });
    assert.deepEqual(await other.jobs(), []);
    await person("provider-block", "test");
    await assert.rejects(ci.job(job.id), { status: 403 });
    await until(
      "its job to end",
      () => events.ci.jobs.find((j) => j.id === job.id).reason === "cancelled",
    );
    await person("provider-allow", "test");
  },
  "ends the job when the owner turns CI off or pauses": async () => {
    await until("a free worker", async () => (await ci.workers())[0].state === "free");
    let job = await ci.submit(sh("sleep 98775"));
    await until("the command to start", () => alive("sleep 98775"));
    configure({ acceptCi: false });
    let r = await follow(job);
    assert.equal(r.reason, "worker-stopped");
    assert.match(r.detail, /turned off/);
    await until("the command to be gone", () => !alive("sleep 98775"), 5000);
    configure({ acceptCi: true });
    await until("CI on", async () => (await ci.workers())[0].state === "free");
    job = await ci.submit(sh("sleep 98776"));
    await until("the command to start", () => alive("sleep 98776"));
    worker.stdin.write("p\n");
    r = await follow(job);
    assert.equal(r.reason, "worker-stopped");
    assert.match(r.detail, /paused by the owner/);
    await until("the command to be gone", () => !alive("sleep 98776"), 5000);
    assert.equal((await ci.workers())[0].state, "paused");
    worker.stdin.write("p\n");
    await until("a free worker", async () => (await ci.workers())[0].state === "free");
  },
  "the worker refuses by itself when the hub's news is old": async () => {
    configure({ acceptCi: false });
    const job = await ci.submit(sh("true"));
    await until("the refusal", () => /refused a CI job: CI jobs are turned off/.test(logs.worker));
    // It never ran, so it waits for a computer that takes it.
    await until("it to wait again", async () => (await ci.job(job.id)).state === "queued");
    await ci.cancel(job.id);
  },
  "no secret reached a log or a file": async () => {
    assert.match(logs.worker, /CI job started: a\/b, test/);
    const read = (dir) =>
      readdirSync(dir, { withFileTypes: true, recursive: true })
        .filter((f) => f.isFile() && !f.parentPath.includes("packs"))
        .map((f) => readFileSync(path.join(f.parentPath, f.name), "latin1"));
    for (const text of [logs.hub, logs.worker, ...read(at("hub")), ...read(at("worker"))])
      assert.ok(!text.includes(SECRET));
    assert.ok(!logs.worker.includes("sleep 9877"), "commands may hold secrets too");
  },
};
/** An ordinary build, whose owner turned the sandbox off. */
const choice = {
  "a job without the sandbox keeps the control group and its limits": async () => {
    configure({ acceptCi: true });
    await until("CI on", async () => (await ci.workers())[0].state === "free");
    const r = await run(
      "pwd; g=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); echo $g; cat $g/memory.max $g/cpu.max",
    );
    const [folder, group, memory, cpu] = r.out.split("\n");
    assert.equal(folder, at("worker/work/w"));
    assert.match(group, /frogg-worker-sandbox\.scope$/);
    assert.match(memory, /^\d+$/);
    assert.match(cpu, /^\d+ /);
  },
  "Frogg turns the sandbox on, and off only once the owner allows it": async () => {
    const { code } = events.workers[0];
    const sandboxed = (is) => () =>
      events.workers[0]?.unsandboxed === !is && events.workers[0].sandbox?.known;
    await person("sandbox-on", code);
    await until("the sandbox", sandboxed(true));
    // Some systems don't let Bubblewrap make one. Then no job may run, rather than without it.
    const works = spawnSync(at("app/frogg-worker"), ["--check"], { env }).status === 0;
    if (works) {
      const inside = await run("pwd");
      assert.equal(inside.out, "/work/w\n", JSON.stringify(inside));
    } else {
      console.log("skipped: a job in the sandbox, which this system can't start");
      await until("the worker to refuse", () => /sandbox can/.test(events.workers[0].why));
      assert.equal((await ci.workers())[0].state, "paused");
    }
    await person("sandbox-off", code, /owner has to allow/);
    configure({ remoteSandbox: true });
    await until("the permission", () => events.workers[0].sandbox.mayTurnOff);
    await person("sandbox-off", code);
    await until("no sandbox", sandboxed(false));
    assert.equal((await run("pwd")).out, `${at("worker/work/w")}\n`);
  },
  "what a crashed worker left running goes when it starts again": async () => {
    await ci.submit(sh("sleep 98790"));
    await until("the command", () => alive("sleep 98790"));
    worker.kill("SIGKILL");
    await wait(500);
    worker = start("worker", at("app/frogg-worker"), []);
    await until("the command to be gone", () => !alive("sleep 98790"));
  },
};
/** Old and new programs together: CI is off, all else as before. */
const mixed = {
  "an old side never gets a message it doesn't know": async () => {
    configure({ acceptCi: true, acceptBuilds: true });
    mkdirSync(at("project"));
    spawnSync("git", ["init", "-q", at("project")]);
    await until("builds on", () => events.workers[0]?.builds);
    const r = spawnSync(hub, ["run", "--toolchain", "none", "--", "echo", "built"], {
      cwd: at("project"),
      env,
      encoding: "utf8",
    });
    assert.equal(r.stdout, "built\n", r.stderr);
    if (!oldHub) {
      await ci.register();
      await until("it to be shown", () => events.ci.providers.length === 1);
      await person("provider-allow", "test");
      assert.equal((await ci.workers())[0].state, "off");
      const job = await ci.submit(sh("true"));
      await wait(2000);
      assert.equal((await ci.job(job.id)).state, "queued");
    }
    await wait(12000);
    assert.equal(logs.worker.match(/approved, ready/g).length, 1, "it stayed connected");
  },
};

let picked = steps;
if (oldHub || oldWorker) picked = mixed;
else if (bare) picked = { ...steps, ...choice };

let failed = false;
try {
  await until("the worker's code", () => /code \S+/.test(logs.worker));
  assert.equal(cli("approve", logs.worker.match(/code (\S+)/)[1]).status, 0);
  await until("approval", () => /approved, ready/.test(logs.worker));
  for (const [name, step] of Object.entries(picked)) {
    const t = Date.now();
    await step();
    console.log(`ok: ${name} (${Date.now() - t} ms)`);
  }
} catch (e) {
  failed = true;
  console.log(
    `FAILED: ${e.stack}\n--- worker\n${logs.worker.slice(-4000)}\n--- hub\n${logs.hub.slice(-4000)}`,
  );
}
for (const c of [hubRun, worker]) c.kill("SIGTERM");
lan.close();
lan.closeAllConnections();
await wait(1500);
// Without a sandbox, the browser server outlives its worker.
spawnSync("pkill", ["-f", `^${root}/`]);
if (bare) spawnSync("systemctl", ["--user", "stop", "frogg-worker-sandbox.scope"]);
await wait(500);
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
