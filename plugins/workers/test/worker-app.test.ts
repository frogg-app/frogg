import assert from "node:assert/strict";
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
import { Offer } from "../src/worker-app.ts";
import { FEED_PATH, feedOf, signer } from "./feed-kit.ts";

const NAME = "Frogg-Worker-2.0.0-windows-x64.zip";
const ZIP = Buffer.alloc(300_000, "worker");

async function rig(t: TestContext, broken = false) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-offer-"));
  const at = (...p: string[]) => path.join(dir, ...p);
  mkdirSync(at("data"));
  let asked = 0;
  let status = 200;
  let hold: Promise<void> | null = null;
  const me = signer();
  let feed = "";
  const publish = (version: string, platforms?: string[]) =>
    (feed = JSON.stringify(feedOf(version, broken ? Buffer.alloc(ZIP.length) : ZIP, platforms)));
  publish("2.0.0");
  const web = http.createServer(async (q, r) => {
    if (q.url === FEED_PATH) return r.end(feed);
    if (q.url === `${FEED_PATH}.sig`) return r.end(me.sign(feed));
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
  const { port } = web.address() as AddressInfo;
  const real = globalThis.fetch;
  t.mock.method(globalThis, "fetch", (url: string, o?: RequestInit) =>
    real(url.replace("https://github.com", `http://127.0.0.1:${port}`), o),
  );
  const open = async () => {
    const offer = await Offer.open({
      bundled: at("downloads"),
      dataDir: at("data"),
      pluginVersion: "9.0.0",
      key: me.key,
      onChange() {},
      log() {},
    });
    await offer.feed.check();
    return offer;
  };
  const until = async (ok: () => Promise<boolean>) => {
    const end = Date.now() + 10_000;
    while (!(await ok())) {
      if (Date.now() > end) throw new Error("timed out");
      await new Promise((r) => setTimeout(r, 10));
    }
  };
  return {
    at,
    publish,
    open,
    until,
    asked: () => asked,
    answer: (s: number) => (status = s),
    wait: (p: Promise<void>) => (hold = p),
  };
}

test("gets the worker only when asked, once, shows how far it is, and keeps it", async (t) => {
  const r = await rig(t);
  let go = () => {};
  r.wait(new Promise((done) => (go = done)));
  const offer = await r.open();
  const [row] = downloadItems("http://h:1", await offer.state());
  assert.equal(row.actions?.[0].method, "worker.get");
  assert.ok(!row.url && row.subtitle.includes("2.0.0"));
  assert.deepEqual([r.asked(), readdirSync(r.at("data"))], [0, ["worker-feed.json"]]);

  await Promise.all([offer.get("windows-x64"), offer.get("windows-x64")]);
  await r.until(async () => (await offer.state()).missing[0]?.getting === 50);
  const [busy] = downloadItems("http://h:1", await offer.state());
  assert.deepEqual([busy.badge, busy.actions], ["Downloading, 50%", []]);
  assert.deepEqual(readdirSync(offer.dir), [], "nothing is offered before it was checked");
  go();
  await r.until(async () => (await offer.state()).missing[0]?.getting == null);
  assert.equal(r.asked(), 1);
  assert.deepEqual(readFileSync(path.join(offer.dir, NAME)), ZIP);
  assert.deepEqual(readdirSync(r.at("data")), ["downloads", "worker-feed.json"]);
  const [done] = downloadItems("http://h:1", await offer.state());
  assert.equal(done.url, `http://h:1/download/${NAME}`);
  assert.equal(done.title, "Download for Windows");
  assert.match(done.subtitle, /2\.0\.0/);
  assert.match(done.detail ?? "", /SHA-256/);

  const again = await r.open();
  assert.deepEqual((await again.state()).missing, []);
  await again.get("windows-x64");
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
    await offer.get("windows-x64");
    await r.until(async () => (await offer.state()).missing[0]?.getting == null);
    const [row] = downloadItems("", await offer.state());
    assert.match(row.subtitle, why);
    assert.deepEqual([row.badge, row.actions?.[0].label], ["Failed", "Try again"]);
    assert.deepEqual(
      [readdirSync(offer.dir), readdirSync(r.at("data"))],
      [[], ["downloads", "worker-feed.json"]],
    );
  }
});

test("removes the worker an earlier plugin got", async (t) => {
  const r = await rig(t);
  mkdirSync(r.at("data/downloads"));
  writeFileSync(r.at("data/downloads/Frogg-Worker-1.8.0-next.52-windows-x64.zip"), "old");
  const offer = await r.open();
  assert.deepEqual(readdirSync(r.at("data/downloads")), []);
  assert.equal((await offer.state()).missing.length, 1);
});

test("a zip that came with the plugin is used as it is", async (t) => {
  const r = await rig(t);
  mkdirSync(r.at("downloads"));
  writeFileSync(r.at("downloads/frogg-worker-windows-x64.zip"), "zip");
  const offer = await r.open();
  assert.equal(offer.dir, r.at("downloads"));
  await offer.get("windows-x64");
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
  await offer.get("windows-x64");
  await r.until(async () => (await offer.state()).missing[0]?.getting === 50);
  offer.stop();
  await r.until(async () => readdirSync(r.at("data")).join() === "downloads,worker-feed.json");
  assert.deepEqual(readdirSync(offer.dir), []);
});

test("a newer version waits for a person, and the older zip is offered until then", async (t) => {
  const r = await rig(t);
  const offer = await r.open();
  await offer.get("windows-x64");
  await r.until(async () => (await offer.state()).downloads.length === 1);
  r.publish("2.1.0", ["windows-x64", "linux-x64"]);
  // Also after a restart.
  const later = await r.open();
  assert.equal(later.version, "2.1.0");
  const rows = downloadItems("", await later.state());
  assert.deepEqual(
    rows.map((row) => row.title),
    ["Download for Windows", "Get Frogg Worker for Windows", "Get Frogg Worker for Linux"],
  );
  assert.match(rows[0].subtitle, /2\.0\.0/);
  assert.match(rows[1].subtitle, /2\.1\.0/);
  assert.deepEqual(rows[2].actions?.[0].params, { platform: "linux-x64" });
  assert.equal(r.asked(), 1);
  await later.get("linux-x64");
  await r.until(async () => (await later.state()).missing.length === 1);
  assert.equal(readdirSync(later.dir).length, 2, "another system's zip stays");
  await later.get("windows-x64");
  await r.until(async () => (await later.state()).downloads.every((d) => d.version === "2.1.0"));
  assert.deepEqual(readdirSync(later.dir), [
    "Frogg-Worker-2.1.0-linux-x64.zip",
    "Frogg-Worker-2.1.0-windows-x64.zip",
  ]);
  await assert.rejects(later.get("beos-x64"), /no Frogg Worker for that system/);
});
