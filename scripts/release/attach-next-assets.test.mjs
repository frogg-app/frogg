import assert from "node:assert/strict";
import test from "node:test";
import {
  STAGING_PREFIX,
  checksumsFromAssets,
  replaceSharedAsset,
  sharedFilesCurrent,
} from "./attach-next-assets.mjs";

const digest = (c) => `sha256:${c.repeat(64)}`;

test("the checksum list covers every Frogg Next asset of the version on the release", () => {
  const assets = [
    { name: "Frogg-Next-1.0.0-next.2-windows-x64.exe", digest: digest("b") },
    { name: "Frogg-Next-1.0.0-next.2-linux-x64.AppImage", digest: digest("a") },
    { name: "Frogg-Next-1.0.0-next.2-SHA256SUMS", digest: digest("c") },
    {
      name: "frogg-next-daemon-1.0.0-next.2-linux-x64.tar.gz",
      digest: digest("d"),
    },
    { name: "frogg-next-latest.json", digest: digest("e") },
  ];
  assert.equal(
    checksumsFromAssets(assets, "1.0.0-next.2"),
    `${"a".repeat(64)}  Frogg-Next-1.0.0-next.2-linux-x64.AppImage\n` +
      `${"b".repeat(64)}  Frogg-Next-1.0.0-next.2-windows-x64.exe\n`,
  );
  assert.equal(
    checksumsFromAssets([{ name: "Frogg-Next-1.0.0-next.2-mac-arm64.dmg" }], "1.0.0-next.2"),
    null,
  );
});

test("shared files are rewritten until they match the release", () => {
  const feed = {
    version: "1",
    pub_date: "x",
    platforms: { "linux-x86_64": { url: "u" } },
  };
  const later = { ...feed, pub_date: "y" };
  assert.equal(
    sharedFilesCurrent({
      feed,
      currentFeed: later,
      sums: "s",
      currentSums: "s",
    }),
    true,
  );
  assert.equal(
    sharedFilesCurrent({
      feed,
      currentFeed: { platforms: {} },
      sums: "s",
      currentSums: "s",
    }),
    false,
  );
  assert.equal(
    sharedFilesCurrent({
      feed,
      currentFeed: feed,
      sums: "s2",
      currentSums: "s",
    }),
    false,
  );
  assert.equal(
    sharedFilesCurrent({
      feed: null,
      currentFeed: null,
      sums: "",
      currentSums: "",
    }),
    true,
  );
});

function fakeRelease(initial) {
  let nextId = 100;
  const assets = initial.map((name, i) => ({ id: i + 1, name }));
  const log = [];
  const api = {
    assets,
    log,
    list: () => assets.map((asset) => ({ ...asset })),
    uploadAs: (_file, name) => {
      log.push(`upload ${name}`);
      assets.push({ id: nextId++, name });
    },
    remove: (id) => {
      const at = assets.findIndex((asset) => asset.id === id);
      log.push(`remove ${assets[at].name}`);
      assets.splice(at, 1);
    },
    rename: (id, name) => {
      if (assets.some((asset) => asset.name === name)) throw new Error("422 already_exists");
      const asset = assets.find((entry) => entry.id === id);
      log.push(`rename ${asset.name} -> ${name}`);
      asset.name = name;
    },
  };
  return api;
}

test("a shared file is uploaded under a staging name before the old copy goes", () => {
  const api = fakeRelease(["frogg-next-latest.json", "Frogg-Next-1-x.AppImage"]);
  replaceSharedAsset(api, "/tmp/x/frogg-next-latest.json", "t1");
  assert.deepEqual(api.log, [
    `upload ${STAGING_PREFIX}t1-frogg-next-latest.json`,
    "remove frogg-next-latest.json",
    `rename ${STAGING_PREFIX}t1-frogg-next-latest.json -> frogg-next-latest.json`,
  ]);
  assert.deepEqual(api.assets.map((asset) => asset.name).sort(), [
    "Frogg-Next-1-x.AppImage",
    "frogg-next-latest.json",
  ]);
});

test("a rename that loses to a parallel uploader replaces that copy again", () => {
  const api = fakeRelease([]);
  const rename = api.rename;
  let raced = false;
  api.rename = (id, name) => {
    if (!raced) {
      raced = true;
      api.assets.push({ id: 999, name });
    }
    rename(id, name);
  };
  replaceSharedAsset(api, "/tmp/frogg-next-latest.json", "t2");
  assert.deepEqual(
    api.assets.map((asset) => asset.name),
    ["frogg-next-latest.json"],
  );
  assert.notEqual(api.assets[0].id, 999);
});

test("a shared file a parallel job already deleted does not fail the replace", () => {
  const api = fakeRelease(["frogg-next-latest.json"]);
  const remove = api.remove;
  api.remove = (id) => {
    // Another attach job deleted it between our list and our delete.
    api.assets.splice(
      api.assets.findIndex((asset) => asset.id === id),
      1,
    );
    api.remove = remove;
    throw new Error("HTTP 404: Not Found");
  };
  replaceSharedAsset(api, "/tmp/frogg-next-latest.json", "t3");
  assert.deepEqual(
    api.assets.map((asset) => asset.name),
    ["frogg-next-latest.json"],
  );
});

test("staged copies are left out of the checksum list", () => {
  const assets = [
    { name: "Frogg-Next-1.0.0-next.2-linux-x64.AppImage", digest: digest("a") },
    {
      name: `${STAGING_PREFIX}ab-Frogg-Next-1.0.0-next.2-SHA256SUMS`,
      digest: digest("c"),
    },
  ];
  assert.equal(
    checksumsFromAssets(assets, "1.0.0-next.2"),
    `${"a".repeat(64)}  Frogg-Next-1.0.0-next.2-linux-x64.AppImage\n`,
  );
});
