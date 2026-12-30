// Stress test of the channel between hub, worker and guest on one Linux machine, WITHOUT a sandbox: many
// browsers at once, a client that stops reading, and a browser server that dies. None of these may
// hold up another browser or end the sandbox.
// Build first: CARGO_TARGET_DIR=target/dev cargo build --release --features dev-no-sandbox
// Usage: node stress-test.mjs <node_modules with playwright-core 1.63 or 1.66> [seconds per part]
//   Its browsers have to be in ~/.cache/ms-playwright.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { createInterface } from "node:readline";

const core = path.join(path.resolve(process.argv[2]), "playwright-core");
const seconds = Number(process.argv[3] ?? 45);
const { chromium } = createRequire(import.meta.url)(core);
const PORT = 7990;
/** Compression makes nothing of repeated text. */
const noise = randomBytes(1_500_000).toString("base64");
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const url = `ws://127.0.0.1:${PORT + 1}/`;
/** Waits for a place while the last browsers are still on their way out. */
async function connect() {
  const launch = JSON.stringify({ channel: "chromium" });
  for (const end = Date.now() + 90_000; ; await wait(200))
    try {
      return await chromium.connect(url, {
        timeout: 90_000,
        headers: { "x-playwright-launch-options": launch },
      });
    } catch (e) {
      if (!/ 503 /.test(e.message) || Date.now() > end) throw e;
    }
}

if (process.argv[4] === "client") {
  // Asks for far more than fits on the way, and is stopped by the parent before it reads it.
  const page = await (await connect()).newPage();
  await page.evaluate((s) => void (window.noise = s), noise);
  for (let i = 0; i < 150; i++) page.evaluate((n) => n + window.noise, i).catch(() => {});
  console.log("streaming");
  await wait(1e9);
}

const programs = path.join(import.meta.dirname, "..", "target", "dev", "release");
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-stress-"));
const at = (...p) => path.join(root, ...p);
const env = {
  ...process.env,
  FROGG_WORKERS_DIR: at("hub"),
  FROGG_WORKER_DIR: at("worker"),
  FROGG_WORKERS_PORT: String(PORT),
  FROGG_WORKERS_CLIENT_PORT: String(PORT + 1),
  FROGG_DEV_CHANNEL_MS: process.env.FROGG_DEV_CHANNEL_MS ?? "3",
};
delete env.NODE_OPTIONS;
for (const d of ["hub", "worker", "app/runtime/node_modules"])
  mkdirSync(at(d), { recursive: true });
copyFileSync(path.join(programs, "frogg-worker"), at("app/frogg-worker"));
copyFileSync(path.join(programs, "frogg-worker-guest"), at("app/runtime/frogg-worker-guest"));
symlinkSync(process.execPath, at("app/runtime/node"));
symlinkSync(path.join(os.homedir(), ".cache/ms-playwright"), at("app/runtime/browsers"));
const version = JSON.parse(readFileSync(path.join(core, "package.json"), "utf8")).version;
symlinkSync(
  core,
  at("app/runtime/node_modules", `playwright-core-${version.replace(/\.\d+$/, "")}`),
);
const hub = path.join(programs, "frogg-workers-hub");
const link = spawnSync(hub, ["link", "127.0.0.1"], { env, encoding: "utf8" }).stdout.trim();
writeFileSync(
  at("worker/settings.json"),
  JSON.stringify({
    busyCpuPercent: 100,
    inUseCpuPercent: 100,
    idleCpuPercent: 100,
    inUseBrowsers: 16,
    idleBrowsers: 16,
    runOnBattery: true,
    link,
  }),
);
let workers = [];
let log = "";
const start = (program, args) => {
  const child = spawn(program, args, { env, stdio: ["pipe", "pipe", "pipe"], detached: true });
  for (const s of [child.stdout, child.stderr]) s.on("data", (d) => (log += d));
  return child;
};
const hubRun = start(hub, ["serve", "--json"]);
createInterface({ input: hubRun.stdout }).on("line", (l) => {
  const e = JSON.parse(l);
  if (e.event === "workers") workers = e.workers;
});
const worker = start(at("app/frogg-worker"), []);
const until = async (what, ok, tries = 200) => {
  for (let i = 0; !ok(); i++) {
    if (i > tries) throw new Error(`timed out: ${what}\n${log.slice(-3000)}`);
    await wait(100);
  }
};
const deaths = () => (log.match(/stopping the sandbox: (?!no work left).*/g) ?? []).join("; ");

/** Loads a browser until `end`, and returns its longest wait for a tiny answer. */
async function load(end, heavy) {
  let worst = 0;
  while (Date.now() < end) {
    const browser = await connect();
    const page = await browser.newPage();
    await page.setContent("<canvas width=900 height=600></canvas>");
    if (heavy) await page.evaluate((s) => void (window.noise = s), noise);
    const until_ = Math.min(end, Date.now() + 3000 + Math.random() * 4000);
    while (Date.now() < until_) {
      const t = Date.now();
      const tiny = page.evaluate(() => 1).then(() => (worst = Math.max(worst, Date.now() - t)));
      const big = heavy && [
        page.evaluate(() => Math.random() + window.noise),
        page.evaluate((s) => s.length, Math.random() + noise),
        page.screenshot(),
      ];
      await Promise.all([tiny, ...(big || [wait(100)])]);
    }
    // Often in the middle of something, as when a test fails.
    if (heavy)
      for (let i = 0; i < 6; i++) {
        page.evaluate(() => Math.random() + window.noise).catch(() => {});
        page.evaluate((s) => s.length, Math.random() + noise).catch(() => {});
      }
    await browser.close();
  }
  return worst;
}

const results = [];
async function part(name, run) {
  const before = deaths();
  let bad = "";
  const t = Date.now();
  const worst = await run().catch((e) => (bad = e.message.split("\n")[0]));
  const died = deaths().slice(before.length);
  const ok = !bad && !died;
  results.push(ok);
  console.log(
    `${ok ? "ok" : "FAILED"}: ${name}, ${Math.round((Date.now() - t) / 1000)} s, longest wait ${worst} ms ${died}`,
  );
}
let failed = false;
try {
  await until("the worker", () => workers.length > 0);
  spawnSync(hub, ["approve", workers[0].code], { env });
  await until("it to be ready", () => workers[0].slots > 0);

  await part("many browsers at once", async () => {
    const end = Date.now() + seconds * 1000;
    return Math.max(...(await Promise.all(Array.from({ length: 10 }, () => load(end, true)))));
  });
  await part("a client that stops reading", async () => {
    const client = spawn(
      process.execPath,
      [import.meta.filename, ...process.argv.slice(2, 3), "0", "client"],
      { env },
    );
    try {
      await new Promise((r, no) => {
        client.stdout.once("data", r);
        client.once("exit", () => no(new Error("the client ended")));
      });
      await wait(500);
      client.kill("SIGSTOP");
      const worst = await load(Date.now() + Math.max(40, seconds) * 1000, false);
      assert.ok(worst < 5000, `another browser waited ${worst} ms`);
      return worst;
    } finally {
      client.kill("SIGKILL");
    }
  });
  await part("a browser server that dies", async () => {
    const mine = await connect();
    const lost = new Promise((r) => mine.once("disconnected", r));
    const all = spawnSync("pgrep", ["-f", `${root}.*run-server`], {
      encoding: "utf8",
    }).stdout.trim();
    for (const pid of all.split("\n")) process.kill(Number(pid), "SIGKILL");
    await lost;
    const browser = await connect();
    await browser.close();
    return 0;
  });
  failed = results.includes(false);
} catch (e) {
  failed = true;
  console.log(e.stack);
}
if (failed)
  console.log(
    log
      .split("\n")
      .filter((l) => !l.startsWith("{") && !/CPU:/.test(l))
      .slice(-25)
      .join("\n"),
  );
for (const c of [worker, hubRun]) {
  try {
    process.kill(-c.pid, "SIGKILL");
  } catch {}
}
spawnSync("pkill", ["-9", "-f", root]);
await wait(300);
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
