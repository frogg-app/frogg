// End-to-end test of client/browser.cjs on one Linux machine: hub, worker and guest, WITHOUT a sandbox,
// with unchanged scripts of several Playwright versions.
// Build first: CARGO_TARGET_DIR=target/dev cargo build --release --features dev-no-sandbox
// Usage: node addon-test.mjs <node_modules with playwright-core> <another>...
//   Their versions must be 1.63 and 1.66, and their browsers in ~/.cache/ms-playwright.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

const programs = path.join(import.meta.dirname, "..", "target", "dev", "release");
const client = path.join(import.meta.dirname, "../../../plugins/workers/client");
const root = mkdtempSync(path.join(os.tmpdir(), "frogg addon-"));
const at = (...p) => path.join(root, ...p);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const PORT = 7986;
const env = {
  ...process.env,
  FROGG_WORKERS_DIR: at("hub"),
  FROGG_WORKER_DIR: at("worker"),
  FROGG_WORKERS_PORT: String(PORT),
  FROGG_WORKERS_CLIENT_PORT: String(PORT + 1),
};
delete env.NODE_OPTIONS;
for (const d of ["hub", "worker", "app/runtime/node_modules", "site/.git", "site/lib"])
  mkdirSync(at(d), { recursive: true });
copyFileSync(path.join(programs, "frogg-worker"), at("app/frogg-worker"));
copyFileSync(path.join(programs, "frogg-worker-guest"), at("app/runtime/frogg-worker-guest"));
symlinkSync(process.execPath, at("app/runtime/node"));
symlinkSync(path.join(os.homedir(), ".cache/ms-playwright"), at("app/runtime/browsers"));
const cores = process.argv.slice(2).map((d) => path.join(path.resolve(d), "playwright-core"));
const versionOf = (d) => JSON.parse(readFileSync(path.join(d, "package.json"), "utf8")).version;
for (const d of cores)
  symlinkSync(
    d,
    at("app/runtime/node_modules", `playwright-core-${versionOf(d).replace(/\.\d+$/, "")}`),
  );

const hub = path.join(programs, "frogg-workers-hub");
const link = spawnSync(hub, ["link", "127.0.0.1"], { env, encoding: "utf8" }).stdout.trim();
writeFileSync(
  at("worker/settings.json"),
  JSON.stringify({ busyCpuPercent: 100, runOnBattery: true, link }),
);
let workers = [];
let log = "";
const start = (program, args) => {
  const child = spawn(program, args, { env, stdio: ["pipe", "pipe", "pipe"], detached: true });
  child.stdout.on("data", (d) => (log += d));
  child.stderr.on("data", (d) => (log += d));
  return child;
};
const hubRun = start(hub, ["serve", "--json"]);
createInterface({ input: hubRun.stdout }).on("line", (l) => {
  const e = JSON.parse(l);
  if (e.event === "workers") workers = e.workers;
});
const worker = start(at("app/frogg-worker"), []);
const until = async (what, ok) => {
  for (let i = 0; !ok(); i++) {
    if (i > 200) throw new Error(`timed out: ${what}\n${log.slice(-3000)}`);
    await wait(100);
  }
};

writeFileSync(at("site/lib/a.js"), 'document.title = "from a file";');
writeFileSync(at("site/.secret"), "secret");
writeFileSync(at("outside.txt"), "outside");
symlinkSync(at("outside.txt"), at("site/way-out.txt"));
mkdirSync(at("site/pages"));
writeFileSync(at("site/pages/index.html"), '<!doctype html><script src="../lib/a.js"></script>');

/** An ordinary script, with nothing in it about workers. */
const script = (core, launch) => `
const { chromium } = require(${JSON.stringify(core)});
const http = require("node:http");
(async () => {
  const web = http.createServer((q, r) => r.end("<title>from localhost</title>")).listen(0, "127.0.0.1");
  await new Promise((r) => web.on("listening", r));
  const b = await chromium.launch(${launch});
  const p = await b.newPage();
  await p.goto("http://127.0.0.1:" + web.address().port);
  const out = { local: await p.title() };
  await p.goto(${JSON.stringify(`file://${at("site/pages/index.html").replaceAll(" ", "%20")}`)});
  out.file = await p.title();
  out.at = p.url();
  if (out.at.startsWith("http")) {
    const get = (to) => p.evaluate((u) => fetch(u).then((r) => r.status), new URL(to, out.at).href);
    out.hidden = await get("../.secret");
    out.link = await get("../way-out.txt");
    out.up = await get("..%2f..%2foutside.txt");
  }
  out.shot = (await p.screenshot()).length;
  out.gl = await p.evaluate(() => {
    const g = document.createElement("canvas").getContext("webgl");
    const e = g && g.getExtension("WEBGL_debug_renderer_info");
    return g ? g.getParameter(e ? e.UNMASKED_RENDERER_WEBGL : g.RENDERER) : "none";
  });
  await b.close();
  web.close();
  console.log(JSON.stringify(out));
})().catch((e) => { console.error(e); process.exit(1); });`;
const run = (name, text, more = {}) =>
  new Promise((resolve) => {
    writeFileSync(at(name), text);
    const child = spawn(process.execPath, [at(name)], {
      env: {
        ...env,
        NODE_OPTIONS: `--require="${path.join(client, "browser.cjs")}"`,
        FROGG_BROWSER_URL: `ws://127.0.0.1:${PORT + 1}/`,
        ...more,
      },
    });
    const r = { out: "", err: "" };
    child.stdout.on("data", (d) => (r.out += d));
    child.stderr.on("data", (d) => (r.err += d));
    child.on("close", (code) => resolve({ ...r, code }));
  });
const software = '["--use-gl=angle","--use-angle=swiftshader","--enable-unsafe-swiftshader"]';

try {
  await until("the worker connects", () => workers.length > 0);
  hubRun.stdin.write(`${JSON.stringify({ id: 1, cmd: "approve", code: workers[0].code })}\n`);
  await until("the worker is ready", () => workers[0]?.slots >= 2);
  for (const core of cores) {
    const v = versionOf(core);
    const own = createPath(core);
    for (const [what, launch] of [
      ["plain", "{}"],
      ["its own Chromium", `{ executablePath: ${JSON.stringify(own)}, args: ${software} }`],
    ]) {
      const r = await run(`s-${v}-${what[0]}.cjs`, script(core, launch));
      assert.equal(r.code, 0, r.err + log.slice(-2000));
      assert.match(r.err, /runs on a Frogg Worker/, `${v} ${what}`);
      const o = JSON.parse(r.out);
      assert.equal(o.local, "from localhost");
      assert.equal(o.file, "from a file");
      assert.deepEqual([o.hidden, o.link, o.up], [404, 404, 404]);
      assert.ok(o.shot > 500);
      console.log(`ok: Playwright ${v}, ${what}: on the worker (${o.gl})`);
    }
  }
  const one = cores.at(-1);
  for (const [what, launch, more, says] of [
    ["another program", '{ executablePath: "/opt/mine/chrome" }', {}, /executablePath/],
    ["an extension", '{ args: ["--load-extension=/x"] }', {}, /--load-extension/],
    ["turned off", "{}", { FROGG_BROWSER: "local" }, /^$/],
    ["no hub", "{}", { FROGG_BROWSER_URL: "ws://127.0.0.1:1/" }, /isn't running/],
  ]) {
    const r = await run(`l-${what[3]}.cjs`, script(one, launch), more);
    assert.match(r.err.split("\n")[0], says, `${what}: ${r.err}`);
    if (what !== "another program") assert.ok(JSON.parse(r.out).at.startsWith("file:"), what);
    console.log(`ok: ${what}: stays here`);
  }
  // A version no worker has is refused before a sandbox starts.
  const old = await fetch(`http://127.0.0.1:${PORT + 1}/`, {
    headers: { "user-agent": "Playwright/1.58.2" },
  });
  assert.equal(old.status, 428);
  console.log("ok: a version no worker has");
} finally {
  for (const c of [worker, hubRun])
    try {
      process.kill(-c.pid, "SIGKILL");
    } catch {}
  spawnSync("pkill", ["-f", at("app/runtime")]);
  rmSync(root, { recursive: true, force: true });
}

function createPath(core) {
  const { browsers } = JSON.parse(readFileSync(path.join(core, "browsers.json"), "utf8"));
  const { revision } = browsers.find((b) => b.name === "chromium");
  return path.join(
    os.homedir(),
    ".cache/ms-playwright",
    `chromium-${revision}`,
    "chrome-linux64/chrome",
  );
}
