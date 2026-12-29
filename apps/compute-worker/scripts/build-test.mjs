// End-to-end test of build jobs on one Linux machine: hub, worker and guest, WITHOUT a sandbox.
// Build first: CARGO_TARGET_DIR=target/dev cargo build --release --features dev-no-sandbox
// Usage: node build-test.mjs <runtime folder with node and playwright> [--keep]
// `--keep` leaves hub and worker running afterwards, to try things by hand.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";

const programs = path.join(import.meta.dirname, "..", "target", "dev", "release");
const runtime = path.resolve(process.argv[2]);
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-build-test-"));
const at = (...p) => path.join(root, ...p);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const env = {
  ...process.env,
  FROGG_WORKERS_DIR: process.env.FROGG_WORKERS_DIR ?? at("hub"),
  FROGG_WORKER_DIR: at("worker"),
  FROGG_WORKERS_PORT: "7980",
  FROGG_WORKERS_CLIENT_PORT: "7981",
};
for (const d of ["hub", "worker", "app/runtime"]) mkdirSync(at(d), { recursive: true });
const hub = path.join(programs, "frogg-workers-hub");
copyFileSync(path.join(programs, "frogg-worker"), at("app/frogg-worker"));
for (const f of ["node", "node_modules", "browsers"])
  symlinkSync(path.join(runtime, f), at("app/runtime", f));
copyFileSync(path.join(programs, "frogg-worker-guest"), at("app/runtime/frogg-worker-guest"));
chmodSync(at("app/runtime/frogg-worker-guest"), 0o755);

const settings = {
  busyCpuPercent: 100,
  runOnBattery: true,
  idleCpuPercent: 80,
  inUseCpuPercent: 80,
};
const configure = (more) => {
  const old = existsSync(at("worker/settings.json"))
    ? JSON.parse(readFileSync(at("worker/settings.json"), "utf8"))
    : {};
  writeFileSync(at("worker/settings.json"), JSON.stringify({ ...old, ...settings, ...more }));
};
const link = execFileSync(hub, ["link", "127.0.0.1"], {
  env,
  encoding: "utf8",
}).trim();
configure({ link });

const logs = { hub: "", worker: "" };
const start = (name, program, args) => {
  const child = spawn(program, args, {
    env,
    stdio: ["ignore", "pipe", "pipe"],
    detached: true,
  });
  child.stdout.on("data", (d) => (logs[name] += d));
  child.stderr.on("data", (d) => (logs[name] += d));
  return child;
};
const children = [start("hub", hub, ["serve"]), start("worker", at("app/frogg-worker"), [])];
async function until(what, ok, ms = 15000) {
  const end = Date.now() + ms;
  while (!(await ok())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await wait(100);
  }
}
const begin = (dir, args) => spawn(hub, ["run", "--toolchain", "none", ...args], { cwd: dir, env });
async function run(dir, args) {
  const child = begin(dir, args);
  const r = { out: "", err: "", bytes: 0 };
  child.stdout.on("data", (d) => ((r.bytes += d.length), (r.out += d)));
  child.stderr.on("data", (d) => (r.err += d));
  r.code = await new Promise((done) => child.on("close", done));
  return r;
}
const sh = (script) => ["--", "sh", "-c", script];
function project(name, files) {
  mkdirSync(at(name));
  execFileSync("git", ["init", "-q", at(name)]);
  for (const [f, text] of Object.entries(files)) {
    mkdirSync(path.dirname(at(name, f)), { recursive: true });
    writeFileSync(at(name, f), text);
  }
  return at(name);
}
const alive = (marker) => spawnSync("pgrep", ["-f", marker], { encoding: "utf8" }).stdout.trim();

const steps = {
  "refuses while builds are off, which is the default": async () => {
    const r = await run(one, sh("echo hi"));
    assert.equal(r.code, 75, r.err);
    assert.match(r.err, /no computer takes builds/);
    assert.equal(JSON.parse(readFileSync(at("worker/settings.json"), "utf8")).acceptBuilds, false);
  },
  "runs a command: output, exit code, only the files asked for": async () => {
    configure({ acceptBuilds: true });
    await until("builds on", async () => (await run(one, ["--check"])).code === 0, 20000);
    const script =
      "cat src/a.txt; echo oops >&2; mkdir -p out; echo made > out/x; echo no > out2; exit 7";
    const r = await run(one, ["--out", "out", ...sh(script)]);
    assert.equal(r.code, 7, r.err);
    assert.equal(r.out, "first\n");
    assert.match(r.err, /oops/);
    assert.equal(readFileSync(path.join(one, "out/x"), "utf8"), "made\n");
    assert.ok(!existsSync(path.join(one, "out2")));
  },
  "sends no secrets or ignored files, and says so": async () => {
    const r = await run(one, sh("find . -type f | sort"));
    assert.equal(r.out, "./.gitignore\n./out/x\n./out2\n./src/a.txt\n");
    assert.match(r.err, /may hold secrets: \.env/);
  },
  "keeps the cache between builds and sends only changes": async () => {
    writeFileSync(path.join(one, "src/b.txt"), "second");
    let r = await run(one, sh("ls src out2"));
    assert.match(r.out, /b\.txt/);
    assert.match(r.err, /sent 1 of/);
    rmSync(path.join(one, "src/b.txt"));
    r = await run(one, sh("ls src out2"));
    assert.doesNotMatch(r.out, /b\.txt/);
    assert.match(r.out, /out2/);
  },
  "gives another project a clean sandbox": async () => {
    const r = await run(two, sh("ls; ls ../.."));
    assert.equal(r.code, 0, r.err);
    assert.match(logs.worker, /another project/);
    assert.doesNotMatch(r.out, /out2/);
  },
  "refuses output over the limit": async () => {
    const r = await run(two, [
      "--out",
      "big",
      "--max-out",
      "1",
      ...sh("head -c 3000000 /dev/zero > big"),
    ]);
    assert.equal(r.code, 74, r.err);
    assert.ok(!existsSync(path.join(two, "big")));
    assert.equal((await run(two, ["--out", "none", ...sh("true")])).code, 74);
  },
  "does not mix much output with the end": async () => {
    const r = await run(two, sh("head -c 20000000 /dev/zero; exit 3"));
    assert.equal(r.code, 3);
    assert.equal(r.bytes, 20000000);
  },
  "cancels on Ctrl+C and when killed, and takes the next job": async () => {
    for (const signal of ["SIGINT", "SIGKILL"]) {
      const c = begin(two, sh("sleep 98765 & sleep 98765"));
      const ended = new Promise((r) => c.on("exit", (code) => r(code)));
      await until("the command to start", () => alive("sleep 98765"));
      assert.equal((await run(one, ["--check"])).code, 75, "only one build at a time");
      c.kill(signal);
      assert.equal(await ended, signal === "SIGINT" ? 130 : null);
      await until("the command to be gone", () => !alive("sleep 98765"), 5000);
      assert.equal((await run(two, sh("true"))).code, 0);
    }
  },
  "stops a build when the owner turns builds off, and refuses at once": async () => {
    const c = begin(two, sh("sleep 98766"));
    const ended = new Promise((r) => c.on("exit", (code) => r(code)));
    await until("the command to start", () => alive("sleep 98766"));
    configure({ acceptBuilds: false });
    // Before the worker has told the hub anything.
    assert.equal(await ended, 75);
    await until("the command to be gone", () => !alive("sleep 98766"), 5000);
    configure({ acceptBuilds: true });
    await until("builds on", async () => (await run(two, ["--check"])).code === 0, 20000);
    configure({ acceptBuilds: false });
    const r = await run(two, sh("true"));
    assert.equal(r.code, 75);
    assert.match(r.err, /builds are turned off on this PC|no computer takes builds/);
    assert.match(logs.worker, /refused a build: builds are turned off/);
  },
};

const one = project("one", {
  "src/a.txt": "first\n",
  ".env": "TOKEN=x",
  ".gitignore": "ignored\n",
  ignored: "x",
});
const two = project("two", { "x.txt": "x" });
let failed = false;
try {
  await until("the worker's code", () => /code \S+/.test(logs.worker));
  execFileSync(hub, ["approve", logs.worker.match(/code (\S+)/)[1]], { env });
  await until("approval", () => /approved, ready/.test(logs.worker));
  for (const [name, step] of Object.entries(steps)) {
    const t = Date.now();
    await step();
    console.log(`ok: ${name} (${Date.now() - t} ms)`);
  }
} catch (e) {
  failed = true;
  console.log(`FAILED: ${e.stack}\n--- worker\n${logs.worker}\n--- hub\n${logs.hub}`);
}
if (process.argv.includes("--keep") && !failed) {
  configure({ acceptBuilds: true });
  console.log(`running in ${root}; stop with Ctrl+C`);
  await new Promise((r) => ["SIGINT", "SIGTERM"].forEach((s) => process.on(s, r)));
}
for (const c of children) c.kill("SIGTERM");
await wait(1500);
if (process.argv.includes("--keep")) console.log(logs.worker);
// Without a sandbox, the browser server outlives its worker.
spawnSync("pkill", ["-f", `^${root}/`]);
await wait(500);
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
