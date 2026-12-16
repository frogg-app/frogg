// Shared TS↔Rust relay E2EE vectors. The Rust daemon (apps/daemon-rs/src/relay) checks the
// same fixture, so any byte mismatch between tweetnacl and the Rust port fails one side.
// Regenerate with FROGG_UPDATE_RELAY_VECTORS=1 (only when the TS crypto changes on purpose).
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import nacl from "tweetnacl";
import { describe, expect, it } from "vitest";
import { arrayBufferToBase64 } from "./base64.js";
import { decrypt, deriveSharedKey, exportPublicKey, importPublicKey } from "./crypto.js";
import {
  base64EncryptedWireByteLength,
  maxBase64EncryptedPlaintextByteLength,
} from "./encrypted-channel.js";

const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../apps/daemon-rs/tests/fixtures/relay/e2ee-vectors.json",
);

const hex = (b: Uint8Array) => Buffer.from(b).toString("hex");
const seq = (start: number, n: number) =>
  Uint8Array.from({ length: n }, (_, i) => (start + i * 7) & 0xff);

function build() {
  const daemonSecret = seq(1, 32);
  const clientSecret = seq(101, 32);
  const daemon = nacl.box.keyPair.fromSecretKey(daemonSecret);
  const client = nacl.box.keyPair.fromSecretKey(clientSecret);
  const shared = deriveSharedKey(daemonSecret, client.publicKey);
  expect(hex(deriveSharedKey(clientSecret, daemon.publicKey))).toBe(hex(shared));
  const plaintexts: Array<{ name: string; hex: string }> = [
    { name: "empty", hex: "" },
    { name: "json", hex: hex(new TextEncoder().encode('{"type":"ping","requestId":"r1"}')) },
    { name: "unicode", hex: hex(new TextEncoder().encode("frogg 🐸 ünïcode")) },
    { name: "binary", hex: hex(seq(200, 300)) },
  ];
  const boxes = plaintexts.map((p, i) => {
    const nonce = seq(50 + i, 24);
    const ct = nacl.box.after(Buffer.from(p.hex, "hex"), nonce, shared);
    const bundle = new Uint8Array(24 + ct.length);
    bundle.set(nonce, 0);
    bundle.set(ct, 24);
    return {
      name: p.name,
      hex: p.hex,
      nonce: hex(nonce),
      bundle: hex(bundle),
      bundleBase64: arrayBufferToBase64(bundle.buffer),
    };
  });
  return {
    daemonSecretKey: hex(daemonSecret),
    daemonPublicKey: hex(daemon.publicKey),
    daemonPublicKeyBase64: exportPublicKey(daemon.publicKey),
    clientSecretKey: hex(clientSecret),
    clientPublicKey: hex(client.publicKey),
    clientPublicKeyBase64: exportPublicKey(client.publicKey),
    sharedKey: hex(shared),
    boxes,
    helloText: JSON.stringify({
      type: "e2ee_hello",
      key: exportPublicKey(client.publicKey),
      capabilities: { binaryCiphertext: true },
    }),
    readyTextBinary: JSON.stringify({
      type: "e2ee_ready",
      capabilities: { binaryCiphertext: true },
    }),
    readyTextLegacy: JSON.stringify({ type: "e2ee_ready" }),
    rejectedPublicKeys: [
      { base64: exportPublicKey(new Uint8Array(32)), reason: "Invalid peer public key" },
    ],
    invalidPublicKeyEncodings: [
      "",
      "AAAA",
      `${exportPublicKey(client.publicKey).slice(0, -1)}`,
      " " + exportPublicKey(client.publicKey),
    ],
    wireLengths: [0, 1, 2, 3, 100, 65536].map((n) => ({
      plaintext: n,
      base64Wire: base64EncryptedWireByteLength(n),
      maxPlaintextForWire: maxBase64EncryptedPlaintextByteLength(n + 200),
      wire: n + 200,
    })),
  };
}

describe("relay E2EE TS↔Rust vectors", () => {
  it("matches the shared fixture", () => {
    const built = build();
    if (process.env.FROGG_UPDATE_RELAY_VECTORS === "1" || !existsSync(FIXTURE)) {
      writeFileSync(FIXTURE, `${JSON.stringify(built, null, 2)}\n`);
    }
    expect(JSON.parse(readFileSync(FIXTURE, "utf8"))).toEqual(built);
  });

  it("decrypts every fixture bundle and rejects bad keys", () => {
    const fx = JSON.parse(readFileSync(FIXTURE, "utf8"));
    const shared = Buffer.from(fx.sharedKey, "hex");
    for (const b of fx.boxes) {
      const bundle = Buffer.from(b.bundle, "hex");
      const out = decrypt(
        new Uint8Array(shared),
        bundle.buffer.slice(bundle.byteOffset, bundle.byteOffset + bundle.byteLength),
      );
      expect(hex(new Uint8Array(out))).toBe(b.hex);
    }
    for (const r of fx.rejectedPublicKeys) {
      expect(() =>
        deriveSharedKey(Buffer.from(fx.daemonSecretKey, "hex"), importPublicKey(r.base64)),
      ).toThrow(r.reason);
    }
    for (const bad of fx.invalidPublicKeyEncodings) {
      expect(() => importPublicKey(bad)).toThrow();
    }
  });
});
