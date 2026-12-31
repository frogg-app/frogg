import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, test } from "node:test";
import { findTargets, shouldRemove, sweep } from "./builds.mjs";

const TAG = "Signature: 8a477f597d28d172789f06886806bc55\n# Created by cargo.\n";
const HOUR = 3_600_000;
let root;
beforeEach(() => (root = mkdtempSync(join(tmpdir(), "builds-"))));
afterEach(() => rmSync(root, { recursive: true, force: true }));
const target = (path, tag = TAG) => {
  const dir = join(root, path);
  mkdirSync(join(dir, "debug"), { recursive: true });
  writeFileSync(join(dir, "CACHEDIR.TAG"), tag);
  writeFileSync(join(dir, "debug/.cargo-lock"), "");
  return dir;
};
const later = (h) => ({ now: Date.now() + h * HOUR, size: () => 1 });

test("idle a day, or big and quiet for an hour", () => {
  assert.ok(shouldRemove(25 * HOUR, () => 1));
  assert.ok(!shouldRemove(23 * HOUR, () => 1));
  assert.ok(shouldRemove(2 * HOUR, () => 41));
  assert.ok(!shouldRemove(0.5 * HOUR, () => 400));
});
test("finds only folders cargo tagged, not through links", () => {
  const a = target("repo/apps/client/target");
  const b = target("target-dp");
  target("other/cache", "Signature: 8a477f597d28d172789f06886806bc55\n# by a tool\n");
  mkdirSync(join(root, "repo/src/target"), { recursive: true });
  symlinkSync(a, join(root, "link"));
  assert.deepEqual(findTargets(root).sort(), [a, b].sort());
});
test("removes an idle folder and nothing beside it", () => {
  const t = target("repo/target");
  writeFileSync(join(root, "repo/Cargo.toml"), "");
  assert.deepEqual(sweep(root, { ...later(30), dry: true }), [t]);
  assert.ok(existsSync(t));
  assert.deepEqual(sweep(root, later(1)), []);
  assert.deepEqual(sweep(root, later(30)), [t]);
  assert.ok(!existsSync(t) && !existsSync(join(root, ".trash-builds")));
  assert.ok(existsSync(join(root, "repo/Cargo.toml")));
});
test("keeps a folder a build has locked, or a program works in", async () => {
  const locked = target("a/target");
  const used = target("b/target");
  const kids = [
    spawn("flock", [join(locked, "debug/.cargo-lock"), "sh", "-c", "echo; exec sleep 30"], {
      detached: true,
    }),
    spawn("sh", ["-c", "echo; exec sleep 30"], { cwd: used, detached: true }),
  ];
  await Promise.all(kids.map((k) => new Promise((r) => k.stdout.once("data", r))));
  try {
    assert.deepEqual(sweep(root, later(30)), []);
    assert.ok(existsSync(locked) && existsSync(used));
  } finally {
    // The whole group: flock's child holds the lock too.
    for (const k of kids) process.kill(-k.pid);
  }
});
