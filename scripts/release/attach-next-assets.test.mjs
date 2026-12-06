import assert from "node:assert/strict";
import test from "node:test";
import { checksumsFromAssets, sharedFilesCurrent } from "./attach-next-assets.mjs";

const digest = (c) => `sha256:${c.repeat(64)}`;

test("the checksum list covers every Frogg Next asset of the version on the release", () => {
  const assets = [
    { name: "Frogg-Next-1.0.0-next.2-windows-x64.exe", digest: digest("b") },
    { name: "Frogg-Next-1.0.0-next.2-linux-x64.AppImage", digest: digest("a") },
    { name: "Frogg-Next-1.0.0-next.2-SHA256SUMS", digest: digest("c") },
    { name: "frogg-next-daemon-1.0.0-next.2-linux-x64.tar.gz", digest: digest("d") },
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
  const feed = { version: "1", pub_date: "x", platforms: { "linux-x86_64": { url: "u" } } };
  const later = { ...feed, pub_date: "y" };
  assert.equal(sharedFilesCurrent({ feed, currentFeed: later, sums: "s", currentSums: "s" }), true);
  assert.equal(
    sharedFilesCurrent({ feed, currentFeed: { platforms: {} }, sums: "s", currentSums: "s" }),
    false,
  );
  assert.equal(
    sharedFilesCurrent({ feed, currentFeed: feed, sums: "s2", currentSums: "s" }),
    false,
  );
  assert.equal(
    sharedFilesCurrent({ feed: null, currentFeed: null, sums: "", currentSums: "" }),
    true,
  );
});
