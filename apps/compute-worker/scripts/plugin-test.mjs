// Runs the built plugin with a stand-in for Frogg and a real hub: approvals by notice, form and button.
// Build both first (see ci-test.mjs, and `npm run build` in plugins/workers). Never talks to GitHub: the
// provider isn't allowed here, so it asks nothing.
// Usage: node plugin-test.mjs
import assert from "node:assert/strict";
import { chmodSync, copyFileSync, cpSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { Runners } from "../../../plugins/workers/client/runners.mjs";

const plugin = path.join(import.meta.dirname, "../../../plugins/workers");
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-plugin-test-"));
const at = (...p) => path.join(root, ...p);
const bin = `plugin/bin/${process.platform}-${process.arch}`;
for (const d of [bin, "data/frogg.workers", "data/other"]) mkdirSync(at(d), { recursive: true });
for (const d of ["dist", "client"])
  cpSync(path.join(plugin, d), at("plugin", d), { recursive: true });
copyFileSync(
  path.join(import.meta.dirname, "../target/dev/release/frogg-workers-hub"),
  at(bin, "frogg-workers-hub"),
);
chmodSync(at(bin, "frogg-workers-hub"), 0o755);

const settings = new Map([
  ["port", 7980],
  ["clientPort", 7981],
  ["githubToken", "not-a-token"],
]);
const listeners = [];
const handlers = new Map();
const notices = new Map();
const toasts = [];
const stop = new AbortController();
const log = [];
const say = (m) => log.push(m);
const { default: activate } = await import(pathToFileURL(at("plugin/dist/daemon.js")));
await activate({
  plugin: { version: "0.4.0", dataDir: at("data/frogg.workers") },
  host: { features: ["ui.notices"] },
  signal: stop.signal,
  log: { info: say, warn: say, error: say, debug: say },
  settings: { get: async (k) => settings.get(k), onChange: (f) => listeners.push(f) },
  rpc: { handle: (m, f) => handlers.set(m, f) },
  ui: {
    setNotice: (id, n) => (n ? notices.set(id, n) : notices.delete(id)),
    setBadge() {},
    refreshPanel() {},
    notify: (m) => toasts.push(m),
  },
});
const call = async (method, params, context = {}) => handlers.get(method)(params, context);
const set = (k, v) => (settings.set(k, v), listeners.forEach((f) => f(k)));
async function until(what, ok, ms = 10000) {
  const end = Date.now() + ms;
  while (!(await ok())) {
    if (Date.now() > end) throw new Error(`timed out: ${what}\n${log.join("\n")}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}
let failed = false;
try {
  // Found beside its own data folder, as another plugin would.
  const other = new Runners({ id: "other", name: "Other CI", dataDir: at("data/other") });
  let state;
  await until("the hub", async () => (state = await other.register().catch(() => null)));
  assert.equal(state, "waiting");
  await until("the notice", () => notices.has("ci:other"));
  assert.equal((await call("panel.ci.render")).items[0].badge, "Waiting for you");

  const form = await call("panel.ci-answer.render");
  assert.equal(form.fields[0].default, "other");
  const values = { provider: "other", answer: "allow" };
  await assert.rejects(
    async () => call("panel.ci-answer.submit", { values }, { agentId: "a" }),
    /Only a person/,
  );
  await assert.rejects(
    async () => call("ci.allow", { code: "other" }, { agentId: "a" }),
    /Only a person/,
  );
  assert.equal(await other.register(), "waiting");
  await call("panel.ci-answer.submit", { values });
  assert.equal(await other.register(), "allowed");
  await until("the notice to go", () => !notices.has("ci:other"));

  set("githubRepos", "a/b nonsense");
  await until("GitHub's provider", () => notices.has("ci:github"));
  await call("ci.block", { code: "github" });
  await until("it to be blocked", async () =>
    (await call("panel.ci.render")).items.some((i) => i.id === "github" && i.badge === "Blocked"),
  );
  assert.match(
    (await call("panel.ci.render")).items.find((i) => i.id === "github").subtitle,
    /not a repository: nonsense/,
  );
  set("ciAllow", "jenkins.lan:8080 what");
  await until("the warning", () => toasts.some((t) => /Not usable: what/.test(t)));
  assert.ok(!log.join().includes("not-a-token"));
  console.log("ok: the plugin asks, and only a person answers");
} catch (e) {
  failed = true;
  console.log(`FAILED: ${e.stack}\n${log.join("\n")}`);
}
stop.abort();
await new Promise((r) => setTimeout(r, 500));
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
