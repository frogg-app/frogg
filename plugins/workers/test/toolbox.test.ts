import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { CATALOGUE, type Terms, type Tool } from "../src/catalogue.ts";
import { Toolbox, type ToolState } from "../src/toolbox.ts";
import { licencesText, termsForm, toolForm, toolItems } from "../src/view.ts";

test("every tool is pinned, from an https address, with a licence and names the hub accepts", () => {
  for (const [name, t] of Object.entries(CATALOGUE.windows)) {
    assert.match(name, /^[a-z0-9][a-z0-9_.-]*$/);
    assert.ok(t.parts.length > 0 && t.mb > 0 && t.title && t.what, name);
    for (const u of [t.licence.url, ...t.parts.map((p) => p.url)])
      assert.equal(new URL(u).protocol, "https:", name);
    for (const p of t.parts) assert.match(p.sha, /^[0-9a-f]{64}$/, name);
    if (t.terms) assert.match(t.terms.id, /^[A-Za-z0-9_.-]{1,64}$/);
  }
  // Those whose makers ask for it.
  const asks = Object.entries(CATALOGUE.windows).filter(([, t]) => t.terms);
  assert.deepEqual(
    asks.map(([n]) => n),
    ["android", "dotnet"],
  );
});

const TERMS: Terms = { id: "t-1", title: "Terms", by: "Maker", url: "https://example.com/t" };

/** A stand-in for the hub that writes and deletes what the real one would. */
const HUB = `#!${process.execPath}
const fs = require("node:fs"), path = require("node:path");
const [, , , cmd, name, ...rest] = process.argv;
const os = cmd === "add" ? rest[1] : rest[0];
const dir = path.join(process.env.FROGG_WORKERS_DIR, "tools", os);
fs.mkdirSync(dir, { recursive: true });
const file = path.join(dir, name + ".json");
if (cmd === "remove") fs.rmSync(file);
else fs.writeFileSync(file, JSON.stringify({ version: rest[3], files: fs.readdirSync(rest[0], { recursive: true }) }));
`;

async function rig(broken = false) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-toolbox-"));
  mkdirSync(path.join(dir, "src/top"), { recursive: true });
  writeFileSync(path.join(dir, "src/top/tool.exe"), "tool");
  execFileSync("tar", ["-czf", path.join(dir, "t.tar.gz"), "-C", path.join(dir, "src"), "top"]);
  const file = readFileSync(path.join(dir, "t.tar.gz"));
  let asked = 0;
  const web = http.createServer((_, r) => (asked++, r.end(file)));
  await new Promise<void>((r) => web.listen(0, "127.0.0.1", r));
  const hub = path.join(dir, "hub");
  writeFileSync(hub, HUB);
  chmodSync(hub, 0o755);
  const sha = broken ? "0".repeat(64) : createHash("sha256").update(file).digest("hex");
  const tool: Tool = {
    title: "Tool",
    what: "For tests",
    version: "1",
    licence: { name: "MIT", url: "https://example.com/l" },
    mb: 1,
    parts: [
      {
        url: `http://127.0.0.1:${(web.address() as AddressInfo).port}/t.tar.gz`,
        sha,
        strip: true,
        to: "bin",
      },
    ],
    files: { "licences/ok": "yes" },
    path: ["bin"],
  };
  const data = path.join(dir, "data");
  mkdirSync(data);
  const log: string[] = [];
  const box = new Toolbox({
    dir: data,
    hub,
    catalogue: { free: tool, bound: { ...tool, terms: TERMS } },
    onChange() {},
    log: (m) => log.push(m),
  });
  const settle = async () => {
    const end = Date.now() + 10_000;
    while ((await box.list()).some((t) => t.adding !== undefined)) {
      if (Date.now() > end) throw new Error("timed out");
      await new Promise((r) => setTimeout(r, 20));
    }
  };
  return { box, data, log, settle, asked: () => asked, end: () => web.close() };
}

test("adds and removes a tool, and leaves nothing half made", async () => {
  const r = await rig();
  await r.box.add("free");
  await r.settle();
  const [free] = await r.box.list();
  assert.equal(free.have, "1");
  const made = JSON.parse(readFileSync(path.join(r.data, "tools/windows/free.json"), "utf8"));
  assert.deepEqual(made.files.toSorted(), ["bin", "bin/tool.exe", "licences", "licences/ok"]);
  assert.deepEqual(readdirSync(r.data), ["tools"]);
  await r.box.remove("free");
  assert.equal((await r.box.list())[0].have, null);
  await assert.rejects(r.box.add("../x"), /no such tool/);
  r.end();
});

test("downloads nothing until its terms are accepted, and remembers the answer", async () => {
  const r = await rig();
  await assert.rejects(r.box.add("bound"), /Accept Maker's terms/);
  assert.equal(r.asked(), 0);
  await assert.rejects(r.box.accept("t-0"), /have changed/);
  await r.box.accept("t-1");
  const [a] = await r.box.accepted();
  assert.ok(a.id === "t-1" && a.url === TERMS.url && Date.parse(a.at) > 0);
  await r.box.add("bound");
  await r.settle();
  assert.equal((await r.box.list())[1].have, "1");
  r.end();
});

test("refuses a file that isn't the pinned one and says so", async () => {
  const r = await rig(true);
  await r.box.add("free");
  await r.settle();
  const [free] = await r.box.list();
  assert.ok(free.have === null && free.problem?.includes("not the file it should be"));
  assert.equal(toolItems([free])[0].badge, "Failed");
  assert.equal(toolItems([free])[0].tone, "bad");
  assert.ok(!existsSync(path.join(r.data, "tools")));
  r.end();
});

test("the page never offers to add a tool whose terms are open", async () => {
  const r = await rig();
  const all = await r.box.list();
  const [free, bound] = toolItems(all);
  assert.deepEqual(
    free.actions.map((a) => a.label),
    ["Install"],
  );
  assert.deepEqual(bound.actions, [
    { label: "Accept Maker's terms", method: "tools.accept", params: { terms: "t-1" } },
  ]);
  assert.ok(bound.subtitle.includes("accept Maker's terms"));
  assert.ok(bound.detail.includes(`[${TERMS.title}](${TERMS.url})`));
  assert.equal(toolForm(all).fields[0].default, "free");
  const open = termsForm(r.box.terms(), []);
  assert.deepEqual(open.values, { "t-1": false });
  assert.ok(open.fields[0].description.includes(TERMS.url));
  await r.box.accept("t-1");
  const labels = (t: ToolState) => toolItems([t])[0].actions.map((a) => a.label);
  const now = (await r.box.list())[1];
  assert.deepEqual(labels(now), ["Install"]);
  assert.deepEqual(labels({ ...now, have: "1" }), ["Reinstall", "Remove"]);
  assert.deepEqual(labels({ ...now, have: "0" }), ["Update", "Remove"]);
  assert.deepEqual(labels({ ...now, adding: 5 }), []);
  assert.deepEqual(termsForm(r.box.terms(), await r.box.accepted()).values, { "t-1": true });
  assert.ok(licencesText(all).includes(`(${TERMS.url})`));
  r.end();
});
