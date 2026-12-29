// Prints the values for WORKER_APP in src/worker-app.ts, after checking the release's worker as the
// desktop app does (apps/client/src-tauri/src/worker_install.rs): signed by the updater's key, under
// exactly this file name. Downloads about 600 MB, or reads the zip and its .sig from a folder.
// Usage: node scripts/pin-worker.mjs <release, such as 1.8.0-next.49> [folder]
import assert from "node:assert/strict";
import { createHash, createPublicKey, verify } from "node:crypto";
import { createReadStream, readFileSync } from "node:fs";
import path from "node:path";
import { Readable } from "node:stream";

const [release, folder] = process.argv.slice(2);
assert.match(release ?? "", /^\d+\.\d+\.\d+(-[\w.]+)?$/, "name a release, such as 1.8.0-next.49");
const name = `Frogg-Worker-${release}-windows-x64.zip`;
const url = `https://github.com/frogg-app/frogg/releases/download/v${release}/${name}`;
const open = async (suffix) => {
  if (folder) return createReadStream(path.join(folder, name + suffix));
  const r = await fetch(url + suffix);
  assert.ok(r.ok, `${name}${suffix}: ${r.status}`);
  return Readable.fromWeb(r.body);
};
const repo = path.join(import.meta.dirname, "../../..");
const decode = (text) => Buffer.from(text, "base64").toString().split("\n");
const read = (line) => Buffer.from(line, "base64");

const conf = JSON.parse(readFileSync(path.join(repo, "apps/client/src-tauri/tauri.conf.json")));
const key = read(decode(conf.plugins.updater.pubkey)[1]);
const publicKey = createPublicKey({
  key: Buffer.concat([Buffer.from("302a300506032b6570032100", "hex"), key.subarray(10)]),
  format: "der",
  type: "spki",
});
const [, line, comment, global] = decode(
  Buffer.concat(await (await open(".sig")).toArray()).toString(),
);
const signature = read(line);
assert.equal(signature.subarray(0, 2).toString(), "ED", "an unknown kind of signature");
assert.ok(signature.subarray(2, 10).equals(key.subarray(2, 10)), "signed with another key");

const sha = createHash("sha256");
const blake = createHash("blake2b512");
let bytes = 0;
for await (const chunk of await open("")) {
  sha.update(chunk);
  blake.update(chunk);
  bytes += chunk.length;
}
const signed = signature.subarray(10);
assert.ok(verify(null, blake.digest(), publicKey, signed), "the signature doesn't fit the file");
const trusted = comment.replace("trusted comment: ", "");
assert.ok(
  verify(null, Buffer.concat([signed, Buffer.from(trusted)]), publicKey, read(global)),
  "the signed file name was changed",
);
const names = trusted.split("\t").filter((f) => f.startsWith("file:"));
assert.deepEqual(names, [`file:${name}`], "signed under another name");

console.log(`The signature is good. RELEASE = "${release}"
sha: "${sha.digest("hex")}",
bytes: ${bytes},
version: the one in apps/compute-worker/Cargo.toml at tag v${release}`);
