import { createPrivateKey, createPublicKey, scryptSync, sign, verify } from "node:crypto";

/**
 * macOS update signatures. Apple's updater only replaces an app signed with an Apple
 * certificate, so the desktop app installs updates itself and trusts this Ed25519 signature,
 * made with the minisign key that Tauri's updater uses (TAURI_SIGNING_PRIVATE_KEY).
 *
 * The signed statement must stay identical to `macUpdateStatement` in
 * apps/desktop/src/features/mac-update/signature.ts.
 */
export function macUpdateStatement({ applicationId, version, file, sha512 }) {
  return Buffer.from(["mac-update-v1", applicationId, version, file, sha512, ""].join("\n"));
}

const PKCS8_ED25519 = Buffer.from("302e020100300506032b657004220420", "hex");
const SPKI_ED25519 = Buffer.from("302a300506032b6570032100", "hex");

/** Minisign files are a comment line and a base64 line; Tauri wraps the pair in base64 again. */
function minisignPayload(value) {
  const text = value.includes("\n") ? value : Buffer.from(value.trim(), "base64").toString("utf8");
  const line = text.trim().split("\n")[1];
  if (!line) throw new Error("Invalid minisign key");
  return Buffer.from(line.trim(), "base64");
}

export function parseUpdatePublicKey(value) {
  const payload = minisignPayload(value);
  if (payload.length !== 42 || payload.subarray(0, 2).toString() !== "Ed")
    throw new Error("Invalid minisign public key");
  return createPublicKey({
    key: Buffer.concat([SPKI_ED25519, payload.subarray(10)]),
    format: "der",
    type: "spki",
  });
}

/** libsodium's pickparams, which minisign uses to turn its stored limits into scrypt costs. */
function scryptCosts(opsLimit, memLimit) {
  const ops = Math.max(opsLimit, 32768);
  const r = 8;
  const memoryBound = ops >= memLimit / 32;
  const maxN = memoryBound ? memLimit / (r * 128) : ops / (r * 4);
  let log2 = 1;
  while (log2 < 63 && 2 ** log2 <= maxN / 2) log2 += 1;
  const N = 2 ** log2;
  const p = memoryBound ? Math.floor(Math.min(ops / 4 / N, 0x3fffffff) / r) : 1;
  return { N, r, p };
}

export function parseUpdatePrivateKey(value, password = "") {
  const payload = minisignPayload(value);
  if (payload.length !== 158 || payload.subarray(0, 2).toString() !== "Ed")
    throw new Error("Invalid minisign private key");
  const kdf = payload.subarray(2, 4);
  const secret = Buffer.from(payload.subarray(54));
  if (kdf.toString() === "Sc") {
    const costs = scryptCosts(
      Number(payload.readBigUInt64LE(38)),
      Number(payload.readBigUInt64LE(46)),
    );
    const stream = scryptSync(password, payload.subarray(6, 38), secret.length, {
      ...costs,
      maxmem: 256 * costs.N * costs.r * costs.p + 1024 * 1024,
    });
    for (let index = 0; index < secret.length; index += 1) secret[index] ^= stream[index];
  } else if (kdf.some((byte) => byte !== 0)) {
    throw new Error("Unsupported minisign key derivation");
  }
  // secret: key id (8), Ed25519 seed (32), public key (32), checksum (32).
  const privateKey = createPrivateKey({
    key: Buffer.concat([PKCS8_ED25519, secret.subarray(8, 40)]),
    format: "der",
    type: "pkcs8",
  });
  const derived = createPublicKey(privateKey).export({ format: "der", type: "spki" });
  if (!derived.subarray(SPKI_ED25519.length).equals(secret.subarray(40, 72)))
    throw new Error("Could not unlock the update signing key: wrong password or damaged key");
  return privateKey;
}

/**
 * The signer for this brand's macOS payloads, or null when the brand has no updater key. A brand
 * that declares a key must sign: its installed apps refuse an unsigned update.
 */
export function createMacUpdateSigner({ brand, privateKey, password }) {
  const declared = brand.distribution?.updaterPublicKey;
  if (!declared) return null;
  if (!privateKey?.trim())
    throw new Error(
      "distribution.updaterPublicKey is set, so macOS updates need TAURI_SIGNING_PRIVATE_KEY",
    );
  const publicKey = parseUpdatePublicKey(declared);
  const key = parseUpdatePrivateKey(privateKey, password);
  return (entry) => {
    const statement = macUpdateStatement({ applicationId: brand.applicationId, ...entry });
    const signature = sign(null, statement, key);
    if (!verify(null, statement, publicKey, signature))
      throw new Error("TAURI_SIGNING_PRIVATE_KEY does not match distribution.updaterPublicKey");
    return signature.toString("base64");
  };
}
