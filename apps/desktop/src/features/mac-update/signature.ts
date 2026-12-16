import { createHash, createPublicKey, verify, type KeyObject } from "node:crypto";
import { createReadStream } from "node:fs";

const SPKI_ED25519 = Buffer.from("302a300506032b6570032100", "hex");

export interface MacUpdateFile {
  url: string;
  sha512: string;
  signature?: string;
}

/** Must stay identical to `macUpdateStatement` in scripts/release/update-signing.mjs. */
export function macUpdateStatement(input: {
  applicationId: string;
  version: string;
  file: string;
  sha512: string;
}): Buffer {
  return Buffer.from(
    ["mac-update-v1", input.applicationId, input.version, input.file, input.sha512, ""].join("\n"),
  );
}

/** A minisign public key, as Tauri writes it: base64 around a comment line and a key line. */
export function parseUpdatePublicKey(value: string): KeyObject {
  const text = value.includes("\n") ? value : Buffer.from(value.trim(), "base64").toString("utf8");
  const payload = Buffer.from(text.trim().split("\n")[1]?.trim() ?? "", "base64");
  if (payload.length !== 42 || payload.subarray(0, 2).toString() !== "Ed") {
    throw new Error("This build's update key is invalid.");
  }
  return createPublicKey({
    key: Buffer.concat([SPKI_ED25519, payload.subarray(10)]),
    format: "der",
    type: "spki",
  });
}

async function sha512File(file: string): Promise<string> {
  const hash = createHash("sha512");
  for await (const chunk of createReadStream(file)) hash.update(chunk as Buffer);
  return hash.digest("base64");
}

/** Throws unless `archive` is a payload the release key signed for this app and version. */
export async function verifyMacUpdate(input: {
  archive: string;
  version: string;
  files: readonly MacUpdateFile[];
  applicationId: string;
  publicKey: string;
}): Promise<void> {
  const publicKey = parseUpdatePublicKey(input.publicKey);
  const sha512 = await sha512File(input.archive);
  const entry = input.files.find((file) => file.sha512 === sha512);
  if (!entry) throw new Error("The downloaded update does not match the release.");
  if (!entry.signature) throw new Error("This update is not signed, so it was not installed.");
  const statement = macUpdateStatement({
    applicationId: input.applicationId,
    version: input.version,
    file: entry.url,
    sha512,
  });
  if (!verify(null, statement, publicKey, Buffer.from(entry.signature, "base64"))) {
    throw new Error("This update's signature is not valid, so it was not installed.");
  }
}
