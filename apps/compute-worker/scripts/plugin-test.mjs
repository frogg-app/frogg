// Runs the built plugin with a stand-in for Frogg and a real hub: approvals by notice, form and button,
// getting Frogg Worker for other computers, and a host the hub isn't built for.
// Build both first (see ci-test.mjs, and `npm run build` in plugins/workers). Never talks to GitHub:
// a stand-in answers for its API.
// Usage: node plugin-test.mjs [folder made by plugins/workers/scripts/package.sh] [the pinned worker zip]
// Without the zip, a wrong one is offered and has to be refused.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  copyFileSync,
  cpSync,
  createReadStream,
  mkdirSync,
  mkdtempSync,
  rmSync,
} from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { Runners } from "../../../plugins/workers/client/runners.mjs";

const plugin = path.join(import.meta.dirname, "../../../plugins/workers");
const root = mkdtempSync(path.join(os.tmpdir(), "frogg-plugin-test-"));
const at = (...p) => path.join(root, ...p);
const [packaged, zip] = process.argv.slice(2);
const bin = `plugin/${packaged ? "assets/" : ""}bin/${process.platform}-${process.arch}`;
for (const d of [bin, "data/frogg.workers", "data/other"]) mkdirSync(at(d), { recursive: true });
if (packaged) cpSync(packaged, at("plugin"), { recursive: true });
else {
  for (const d of ["dist", "client"])
    cpSync(path.join(plugin, d), at("plugin", d), { recursive: true });
  copyFileSync(
    path.join(import.meta.dirname, "../target/dev/release/frogg-workers-hub"),
    at(bin, "frogg-workers-hub"),
  );
}
// As after an install that dropped it.
chmodSync(at(bin, "frogg-workers-hub"), 0o644);

// Stands in for GitHub, which must not be asked before a person does.
let asked = 0;
const release = http.createServer((_, r) => {
  if (zip) createReadStream(zip).pipe(r);
  else r.end("not the worker");
});
await new Promise((r) => release.listen(0, "127.0.0.1", r));
const realFetch = globalThis.fetch;
const github = [];
globalThis.fetch = async (url, options) => {
  if (String(url).startsWith("https://api.github.com/")) {
    github.push(new URL(url).pathname);
    return Response.json({ permissions: { admin: true }, workflow_runs: [], runners: [] });
  }
  if (!String(url).startsWith("https://github.com/frogg-app/frogg/releases/"))
    return realFetch(url, options);
  asked++;
  return realFetch(`http://127.0.0.1:${release.address().port}/`, options);
};

// One of the host's projects, with workflows and a GitHub remote.
mkdirSync(at("app/.github/workflows"), { recursive: true });
execFileSync("git", ["init", "-q", at("app")]);
execFileSync("git", ["-C", at("app"), "remote", "add", "origin", "git@github.com:me/app.git"]);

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
const contextFor = (dataDir) => ({
  plugin: { version: "0.4.0", dataDir },
  host: { features: ["ui.notices"] },
  signal: stop.signal,
  log: { info: say, warn: say, error: say, debug: say },
  settings: {
    get: async (k) => settings.get(k),
    set: async (k, v) => set(k, v),
    onChange: (f) => listeners.push(f),
  },
  workspaces: { listProjects: async () => [{ rootPath: at("app") }] },
  rpc: { handle: (m, f) => handlers.set(m, f) },
  ui: {
    setNotice: (id, n) => (n ? notices.set(id, n) : notices.delete(id)),
    setBadge() {},
    refreshPanel() {},
    notify: (m) => toasts.push(m),
  },
});
await activate(contextFor(at("data/frogg.workers")));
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
  // The repository of a project is offered, and one press sets GitHub up.
  await call("ci.remove", { code: "github" });
  const rows = async () => (await call("panel.ci.render")).items;
  set("githubRepos", "");
  await until("the offer", async () => (await rows()).some((i) => i.id === "repo:me/app"));
  assert.ok(!notices.has("repo:me/app"), "no worker takes CI jobs");
  const repo = "me/app";
  await assert.rejects(
    async () => call("ci.repo-add", { repo }, { agentId: "a" }),
    /Only a person/,
  );
  await assert.rejects(async () => call("ci.repo-add", { repo: "me/other" }), /isn't one of/);
  await call("ci.repo-add", { repo });
  assert.equal(settings.get("githubRepos"), repo);
  await until("GitHub to be allowed", async () =>
    (await rows()).some((i) => i.id === "github" && i.badge === "Allowed"),
  );
  assert.ok(!(await rows()).some((i) => i.id === "repo:me/app"));
  assert.ok(github.includes("/repos/me/app"));
  set("ciAllow", "jenkins.lan:8080 what");
  await until("the warning", () => toasts.some((t) => /Not usable: what/.test(t)));
  assert.ok(!log.join().includes("not-a-token"));

  const worker = async () => (await call("panel.download.render")).items[0];
  assert.equal((await worker()).actions[0].method, "worker.get");
  await assert.rejects(async () => call("worker.get", {}, { agentId: "a" }), /Only a person/);
  assert.equal(asked, 0);
  await call("worker.get");
  await until("the worker", async () => !/Downloading/.test((await worker()).badge), 120000);
  const row = await worker();
  if (zip) {
    const { pathname } = new URL(row.url);
    const served = await realFetch(`http://127.0.0.1:7980${pathname}`);
    const sha = createHash("sha256");
    for await (const chunk of served.body) sha.update(chunk);
    assert.ok(row.detail.includes(sha.digest("hex")), "the hub serves the pinned file");
  } else assert.match(row.subtitle, /not the file it should be/);
  assert.equal(asked, 1);

  // Without a hub for this system.
  rmSync(at(bin, "frogg-workers-hub"));
  const real = Object.getOwnPropertyDescriptor(process, "arch");
  Object.defineProperty(process, "arch", { ...real, value: "arm64" });
  mkdirSync(at("data/arm"));
  await activate(contextFor(at("data/arm")));
  Object.defineProperty(process, "arch", real);
  const why = /Frogg Workers needs a Linux x64 host, and this one is linux-arm64/;
  for (const p of ["workers", "ci", "download"])
    assert.match((await call(`panel.${p}.render`)).emptyText, why, p);
  assert.match((await call("panel.add.render")).markdown, why);
  assert.match((await call("workers.status")).message, why);
  await assert.rejects(async () => call("tools.add", { name: "node" }), why);
  console.log("ok: the plugin asks, and only a person answers");
} catch (e) {
  failed = true;
  console.log(`FAILED: ${e.stack}\n${log.join("\n")}`);
}
stop.abort();
await new Promise((r) => setTimeout(r, 500));
rmSync(root, { recursive: true, force: true });
process.exit(failed ? 1 : 0);
