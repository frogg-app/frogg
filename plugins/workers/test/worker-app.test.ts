import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import {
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
import { test, type TestContext } from "node:test";
import { downloadItems } from "../src/view.ts";
import { Offer, WORKER_APP } from "../src/worker-app.ts";

const NAME = "Frogg-Worker-2-windows-x64.zip";
const ZIP = Buffer.alloc(300_000, "worker");

async function rig(t: TestContext, broken = false) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-offer-"));
  const at = (...p: string[]) => path.join(dir, ...p);
  mkdirSync(at("data"));
  let asked = 0;
  let status = 200;
  let hold: Promise<void> | null = null;
  const web = http.createServer(async (q, r) => {
    // GitHub answers with a redirect to where the file is.
    if (q.url !== "/file") return r.writeHead(302, { location: "/file" }).end();
    asked++;
    r.writeHead(status);
    r.write(ZIP.subarray(0, 150_000));
    await hold;
    r.end(ZIP.subarray(150_000));
  });
  await new Promise<void>((r) => web.listen(0, "127.0.0.1", r));
  t.after(() => (web.closeAllConnections(), web.close()));
  const open = () =>
    Offer.open({
      bundled: at("downloads"),
      dataDir: at("data"),
      pluginVersion: "9.0.0",
      app: {
        version: "2.0.0",
        url: `http://127.0.0.1:${(web.address() as AddressInfo).port}/v2/${NAME}`,
        sha: broken ? "0".repeat(64) : createHash("sha256").update(ZIP).digest("hex"),
        bytes: ZIP.length,
      },
      onChange() {},
      log() {},
    });
  const until = async (ok: () => Promise<boolean>) => {
    const end = Date.now() + 10_000;
    while (!(await ok())) {
      if (Date.now() > end) throw new Error("timed out");
      await new Promise((r) => setTimeout(r, 10));
    }
  };
  return {
    at,
    open,
    until,
    asked: () => asked,
    answer: (s: number) => (status = s),
    wait: (p: Promise<void>) => (hold = p),
  };
}

test("the worker is pinned to a release of Frogg's own", () => {
  assert.match(
    WORKER_APP.url,
    /^https:\/\/github\.com\/frogg-app\/frogg\/releases\/download\/v([^/]+)\/Frogg-Worker-\1-windows-x64\.zip$/,
  );
  assert.match(WORKER_APP.sha, /^[0-9a-f]{64}$/);
  assert.ok(WORKER_APP.bytes > 1e8);
});

test("gets the worker only when asked, once, shows how far it is, and keeps it", async (t) => {
  const r = await rig(t);
  let go = () => {};
  r.wait(new Promise((done) => (go = done)));
  const offer = await r.open();
  const [row] = downloadItems("http://h:1", await offer.state());
  assert.equal(row.actions?.[0].method, "worker.get");
  assert.ok(!row.url && row.subtitle.includes("2.0.0"));
  assert.deepEqual([r.asked(), readdirSync(r.at("data"))], [0, []]);

  await Promise.all([offer.get(), offer.get()]);
  await r.until(async () => (await offer.state()).getting === 50);
  const [busy] = downloadItems("http://h:1", await offer.state());
  assert.deepEqual([busy.badge, busy.actions], ["Downloading, 50%", []]);
  assert.deepEqual(readdirSync(offer.dir), [], "nothing is offered before it was checked");
  go();
  await r.until(async () => (await offer.state()).getting === null);
  assert.equal(r.asked(), 1);
  assert.deepEqual(readFileSync(path.join(offer.dir, NAME)), ZIP);
  assert.deepEqual(readdirSync(r.at("data")), ["downloads"]);
  const [done] = downloadItems("http://h:1", await offer.state());
  assert.equal(done.url, `http://h:1/download/${NAME}`);
  assert.equal(done.title, "Download for Windows");
  assert.match(done.subtitle, /2\.0\.0/);
  assert.match(done.detail ?? "", /SHA-256/);

  const again = await r.open();
  assert.equal((await again.state()).missing, null);
  await again.get();
  assert.equal(r.asked(), 1);
});

test("refuses another file, says why, and can try again", async (t) => {
  const r = await rig(t, true);
  const offer = await r.open();
  for (const [status, why] of [
    [404, /answered 404/],
    [200, /not the file it should be/],
  ] as const) {
    r.answer(status);
    await offer.get();
    await r.until(async () => (await offer.state()).getting === null);
    const [row] = downloadItems("", await offer.state());
    assert.match(row.subtitle, why);
    assert.deepEqual([row.badge, row.actions?.[0].label], ["Failed", "Try again"]);
    assert.deepEqual([readdirSync(offer.dir), readdirSync(r.at("data"))], [[], ["downloads"]]);
  }
});

test("removes the worker an earlier plugin got", async (t) => {
  const r = await rig(t);
  mkdirSync(r.at("data/downloads"));
  writeFileSync(r.at("data/downloads/Frogg-Worker-1-windows-x64.zip"), "old");
  const offer = await r.open();
  assert.deepEqual(readdirSync(r.at("data/downloads")), []);
  assert.ok((await offer.state()).missing);
});

test("a zip that came with the plugin is used as it is", async (t) => {
  const r = await rig(t);
  mkdirSync(r.at("downloads"));
  writeFileSync(r.at("downloads/frogg-worker-windows-x64.zip"), "zip");
  const offer = await r.open();
  assert.equal(offer.dir, r.at("downloads"));
  await offer.get();
  const [row] = downloadItems("http://h:1", await offer.state());
  assert.equal(row.url, "http://h:1/download/frogg-worker-windows-x64.zip");
  assert.match(row.subtitle, /9\.0\.0/);
  assert.equal(r.asked(), 0);
  assert.ok(!existsSync(r.at("data/downloads")));
});

test("stops with the plugin and leaves nothing half done", async (t) => {
  const r = await rig(t);
  r.wait(new Promise(() => {}));
  const offer = await r.open();
  await offer.get();
  await r.until(async () => (await offer.state()).getting === 50);
  offer.stop();
  await r.until(async () => readdirSync(r.at("data")).join() === "downloads");
  assert.deepEqual(readdirSync(offer.dir), []);
});
