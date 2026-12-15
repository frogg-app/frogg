import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, mkdir, readFile, writeFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { brotliDecompressSync, gunzipSync } from "node:zlib";
import { packageDaemonWebUi, packageRustClientWebUi } from "./build-daemon-web-ui.mjs";

test("packages a shared export with intact assets and valid compressed representations", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "frogg-web-package-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, "source");
  const target = join(root, "target");
  await mkdir(join(source, "assets"), { recursive: true });
  await mkdir(target);
  await writeFile(join(source, "index.html"), "<html>Current UI</html>");
  await writeFile(join(source, "assets", "app.js"), "console.log('current UI');");
  const binary = Buffer.from([0, 1, 2, 255]);
  await writeFile(join(source, "assets", "icon.png"), binary);
  await writeFile(join(target, "stale.js"), "old");
  const sizes = await packageDaemonWebUi(source, target);
  for (const file of ["index.html", "assets/app.js"]) {
    const original = await readFile(join(source, file));
    assert.deepEqual(await readFile(join(target, file)), original);
    assert.deepEqual(gunzipSync(await readFile(join(target, `${file}.gz`))), original);
    assert.deepEqual(brotliDecompressSync(await readFile(join(target, `${file}.br`))), original);
  }
  assert.deepEqual(await readFile(join(target, "assets/icon.png")), binary);
  await assert.rejects(readFile(join(target, "stale.js")), { code: "ENOENT" });
  assert.equal(sizes.raw, 23 + 26 + binary.length);
});

test("rejects a missing or incomplete shared export before removing the previous package", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "frogg-web-missing-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, "source");
  const target = join(root, "target");
  await mkdir(target);
  await writeFile(join(target, "index.html"), "Previous UI");
  await assert.rejects(packageDaemonWebUi(source, target), /export not found/);
  await mkdir(source);
  await assert.rejects(packageDaemonWebUi(source, target), { code: "ENOENT" });
  assert.equal(await readFile(join(target, "index.html"), "utf8"), "Previous UI");
});

test("a shared web export must match the selected brand before replacing daemon assets", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "frogg-web-brand-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, "source");
  const target = join(root, "target");
  await mkdir(source);
  await mkdir(target);
  await writeFile(join(source, "index.html"), "New UI");
  await writeFile(join(target, "index.html"), "Previous UI");
  await writeFile(join(source, "brand-build.json"), JSON.stringify({ configFingerprint: "other" }));
  await assert.rejects(
    packageDaemonWebUi(source, target, "selected"),
    /stale or different branding/,
  );
  assert.equal(await readFile(join(target, "index.html"), "utf8"), "Previous UI");
  await writeFile(
    join(source, "brand-build.json"),
    JSON.stringify({ configFingerprint: "selected" }),
  );
  await packageDaemonWebUi(source, target, "selected");
  assert.equal(await readFile(join(target, "index.html"), "utf8"), "New UI");
});

test("packages the Rust client's Trunk dist with the brand stamp and compressed wasm", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "frogg-web-rust-"));
  t.after(() => rm(root, { recursive: true, force: true }));
  const source = join(root, "dist");
  const target = join(root, "target");
  await mkdir(source, { recursive: true });
  await writeFile(join(source, "index.html"), "<html>Rust client</html>");
  const wasm = Buffer.from([0, 97, 115, 109, 1, 0, 0, 0]);
  await writeFile(join(source, "frogg-ui_bg.wasm"), wasm);
  await packageRustClientWebUi(source, target, "selected");
  assert.deepEqual(brotliDecompressSync(await readFile(join(target, "frogg-ui_bg.wasm.br"))), wasm);
  const stamp = JSON.parse(await readFile(join(target, "brand-build.json"), "utf8"));
  assert.equal(stamp.configFingerprint, "selected");
  await assert.rejects(packageRustClientWebUi(join(root, "missing"), target), /Rust client build/);
});
