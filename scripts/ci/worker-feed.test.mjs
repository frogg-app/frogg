import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { feed } from "./worker-feed.mjs";

const folder = (files) => {
  const dir = mkdtempSync(path.join(os.tmpdir(), "worker-feed-"));
  for (const [name, text] of Object.entries(files)) writeFileSync(path.join(dir, name), text);
  return dir;
};

test("lists each system's package with its checksum, size and signature", () => {
  const dir = folder({
    "Frogg-Worker-0.9.0-windows-x64.zip": "win",
    "Frogg-Worker-0.9.0-windows-x64.zip.sig": "sig-w\n",
    "Frogg-Worker-0.9.0-linux-arm64.zip": "linux",
    "Frogg-Worker-0.9.0-linux-arm64.zip.sig": "sig-l",
  });
  const f = feed("0.9.0", dir, "o/r");
  assert.equal(f.version, "0.9.0");
  assert.deepEqual(Object.keys(f.packages), ["linux-arm64", "windows-x64"]);
  assert.deepEqual(f.packages["windows-x64"], {
    file: "Frogg-Worker-0.9.0-windows-x64.zip",
    url: "https://github.com/o/r/releases/download/worker-v0.9.0/Frogg-Worker-0.9.0-windows-x64.zip",
    sha256: createHash("sha256").update("win").digest("hex"),
    bytes: 3,
    signature: "sig-w",
  });
});

test("refuses another version's package, an unsigned one, and none at all", () => {
  const zip = "Frogg-Worker-0.9.0-windows-x64.zip";
  assert.throws(() => feed("0.9.1", folder({ [zip]: "x", [`${zip}.sig`]: "s" }), "o/r"), /0\.9\.1/);
  assert.throws(() => feed("0.9.0", folder({ [zip]: "x" }), "o/r"), /ENOENT/);
  assert.throws(() => feed("0.9.0", folder({}), "o/r"), /no packages/);
  assert.throws(() => feed("1.8.0-next.56", folder({}), "o/r"), /not a worker version/);
});
