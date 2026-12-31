import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test, type TestContext } from "node:test";
import { checkSignature, Feed, FEED, KEY, parseFeed } from "../src/worker-feed.ts";
import { feedOf, signer } from "./feed-kit.ts";

const ZIP = Buffer.from("zip");
const text = (version: string, platforms?: string[]) =>
  JSON.stringify(feedOf(version, ZIP, platforms));

function rig(t: TestContext) {
  const dataDir = mkdtempSync(path.join(os.tmpdir(), "frogg-feed-"));
  const me = signer();
  let web: Record<string, string> | null = {};
  let asked = 0;
  t.mock.method(globalThis, "fetch", async (url: string) => {
    asked++;
    if (!web) return new Response("", { status: 503 });
    return new Response(web[url] ?? "", { status: url in web ? 200 : 404 });
  });
  let changes = 0;
  return {
    me,
    file: path.join(dataDir, "worker-feed.json"),
    publish: (body: string, sig = me.sign(body)) => (web = { [FEED]: body, [`${FEED}.sig`]: sig }),
    offline: () => (web = null),
    asked: () => asked,
    changes: () => changes,
    open: () => Feed.open({ dataDir, key: me.key, onChange: () => changes++, log() {} }),
  };
}

test("the key is the one that signs the app's updates", () => {
  const conf = new URL("../../../apps/client/src-tauri/tauri.conf.json", import.meta.url);
  assert.equal(KEY, JSON.parse(readFileSync(conf, "utf8")).plugins.updater.pubkey);
});

test("takes a good feed with all its systems, and remembers it for when it is offline", async (t) => {
  const r = rig(t);
  r.publish(text("0.8.3", ["windows-x64", "linux-x64", "macos-arm64"]));
  const feed = await r.open();
  assert.deepEqual([feed.release, r.asked()], [null, 0]);
  await feed.check();
  assert.equal(feed.release?.version, "0.8.3");
  assert.deepEqual(
    feed.release?.packages.map((p) => p.platform),
    ["windows-x64", "linux-x64", "macos-arm64"],
  );
  await feed.check();
  assert.equal(r.changes(), 1, "the same feed again is no news");

  r.offline();
  const later = await r.open();
  assert.deepEqual(later.release, feed.release);
  await later.check();
  assert.equal(later.release?.version, "0.8.3");
  assert.match(later.problem ?? "", /answered 503/);
});

test("someone looking makes it check, but not at every refresh", async (t) => {
  const r = rig(t);
  r.publish(text("0.8.3"));
  const feed = await r.open();
  feed.look();
  await feed.check();
  feed.look();
  assert.equal(r.asked(), 2, "the feed and its signature");
});

test("refuses a feed that was changed, or signed otherwise", async (t) => {
  const r = rig(t);
  const good = text("0.8.3");
  for (const [body, sig, why] of [
    [good.replace("0.8.3", "0.8.4"), r.me.sign(good), /signature doesn't fit/],
    [good, r.me.sign(good, "Frogg-Worker-0.8.3-windows-x64.zip"), /another file name/],
    [good, signer("otherkey").sign(good), /another key/],
    [good, signer().sign(good), /signature doesn't fit/],
    [good, "", /no signature/],
    [good + " ".repeat(300_000), r.me.sign(good), /too big/],
  ] as const) {
    r.publish(body, sig);
    const feed = await r.open();
    await feed.check();
    assert.equal(feed.release, null);
    assert.match(feed.problem ?? "", why);
  }
  const renamed = Buffer.from(r.me.sign(good, "other.json"), "base64")
    .toString()
    .replace("file:other.json", "file:frogg-worker.json");
  assert.throws(
    () => checkSignature(good, Buffer.from(renamed).toString("base64"), undefined, r.me.key),
    /file name was changed/,
  );
  assert.ok(!existsSync(r.file));
});

test("never goes back to an older version, also after a restart", async (t) => {
  const r = rig(t);
  r.publish(text("0.10.0"));
  await (await r.open()).check();
  r.publish(text("0.9.9"));
  const feed = await r.open();
  await feed.check();
  assert.equal(feed.release?.version, "0.10.0");
  assert.match(feed.problem ?? "", /older than 0\.10\.0/);
  r.publish(text("0.10.1"));
  await feed.check();
  assert.deepEqual([feed.release?.version, feed.problem], ["0.10.1", null]);
});

test("a remembered feed that was changed doesn't count", async (t) => {
  const r = rig(t);
  r.publish(text("0.8.3"));
  await (await r.open()).check();
  writeFileSync(r.file, readFileSync(r.file, "utf8").replaceAll("0.8.3", "9.9.9"));
  assert.equal((await r.open()).release, null);
});

test("reads only what releases look like", () => {
  const change = (over: object) => {
    const feed = feedOf("1.2.3", ZIP);
    Object.assign(feed.packages["windows-x64"], over);
    return JSON.stringify(feed);
  };
  assert.equal(parseFeed(change({})).version, "1.2.3");
  for (const bad of [
    "null",
    "{}",
    text("1.2.3-next.4"),
    text("1.2.3", []),
    text("1.2.3", ["../x-y"]),
    change({ file: "Frogg-Worker-1.2.4-windows-x64.zip" }),
    change({ url: "https://example.com/Frogg-Worker-1.2.3-windows-x64.zip" }),
    change({ sha256: "12" }),
    change({ bytes: 0 }),
    change({ bytes: 1.5 }),
    change({ bytes: 1e12 }),
  ])
    assert.throws(() => parseFeed(bad), /not as expected/, bad);
});
