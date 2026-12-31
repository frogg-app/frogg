// A worker feed signed as `cargo tauri signer sign` does it, with a key made for the test.
import { createHash, generateKeyPairSync, sign } from "node:crypto";

export const FEED_PATH = "/frogg-app/frogg/releases/download/worker-feed/frogg-worker.json";

export function signer(id = "testtest") {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const raw = publicKey.export({ format: "der", type: "spki" }).subarray(12);
  const base64 = (b: Buffer | string) => Buffer.from(b).toString("base64");
  const head = Buffer.from(`ED${id}`);
  return {
    key: base64(
      `untrusted comment: key\n${base64(Buffer.concat([Buffer.from(`Ed${id}`), raw]))}\n`,
    ),
    sign(text: string, name = "frogg-worker.json"): string {
      const signed = sign(null, createHash("blake2b512").update(text).digest(), privateKey);
      const trusted = `timestamp:1\tfile:${name}`;
      const global = sign(null, Buffer.concat([signed, Buffer.from(trusted)]), privateKey);
      return base64(
        `untrusted comment: sig\n${base64(Buffer.concat([head, signed]))}\ntrusted comment: ${trusted}\n${base64(global)}\n`,
      );
    },
  };
}

export function feedOf(version: string, zip: Buffer, platforms = ["windows-x64"]) {
  const packages = platforms.map((p) => {
    const file = `Frogg-Worker-${version}-${p}.zip`;
    return [
      p,
      {
        file,
        url: `https://github.com/frogg-app/frogg/releases/download/worker-v${version}/${file}`,
        sha256: createHash("sha256").update(zip).digest("hex"),
        bytes: zip.length,
        signature: "c2ln",
      },
    ];
  });
  return { version, packages: Object.fromEntries(packages) };
}
