import { existsSync, linkSync, readFileSync, rmSync } from "node:fs";
import path from "node:path";
import { z } from "zod";
import type pino from "pino";

import {
  generateKeyPair,
  exportPublicKey,
  exportSecretKey,
  importPublicKey,
  importSecretKey,
  type KeyPair,
} from "@frogg/relay/e2ee";
import { ensurePrivateFile, writePrivateFileAtomicSync } from "./private-files.js";

const KeyPairSchema = z.object({
  v: z.literal(2),
  publicKeyB64: z.string().min(1),
  secretKeyB64: z.string().min(1),
});

type StoredKeyPair = z.infer<typeof KeyPairSchema>;

const KEYPAIR_FILENAME = "daemon-keypair.json";

export interface DaemonKeyPairBundle {
  keyPair: KeyPair;
  publicKeyB64: string;
}

/**
 * Publishes a new keypair only if none exists: a private temp file hard-linked into place, so
 * the write is atomic and a concurrent creator's key is never overwritten. An unreadable file
 * that already exists is replaced atomically, as before.
 */
function publishKeyPairFile(
  filePath: string,
  contents: string,
  replaceUnreadable: boolean,
): boolean {
  if (replaceUnreadable) {
    writePrivateFileAtomicSync(filePath, contents);
    return true;
  }
  const tmpPath = `${filePath}.${process.pid}.${Date.now()}.tmp`;
  writePrivateFileAtomicSync(tmpPath, contents);
  try {
    linkSync(tmpPath, filePath);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EEXIST") return false;
    throw error;
  } finally {
    rmSync(tmpPath, { force: true });
  }
}

export async function loadOrCreateDaemonKeyPair(
  froggHome: string,
  logger?: pino.Logger,
): Promise<DaemonKeyPairBundle> {
  const log = logger?.child({ module: "daemon-keypair" });
  const filePath = path.join(froggHome, KEYPAIR_FILENAME);

  const existed = existsSync(filePath);
  if (existed) {
    try {
      ensurePrivateFile(filePath);
      const raw = readFileSync(filePath, "utf8");
      const parsed = KeyPairSchema.parse(JSON.parse(raw));

      const publicKey = importPublicKey(parsed.publicKeyB64);
      const secretKey = importSecretKey(parsed.secretKeyB64);
      const publicKeyB64 = exportPublicKey(publicKey);

      log?.info({ filePath }, "Loaded daemon keypair");
      return { keyPair: { publicKey, secretKey }, publicKeyB64 };
    } catch (error) {
      log?.warn({ err: error, filePath }, "Failed to load daemon keypair, regenerating");
    }
  }

  const keyPair = generateKeyPair();
  const publicKeyB64 = exportPublicKey(keyPair.publicKey);
  const secretKeyB64 = exportSecretKey(keyPair.secretKey);

  const payload: StoredKeyPair = {
    v: 2,
    publicKeyB64,
    secretKeyB64,
  };

  if (!publishKeyPairFile(filePath, JSON.stringify(payload, null, 2) + "\n", existed)) {
    // The Rust front (or another process) created it first: use that key, never replace it.
    log?.info({ filePath }, "Daemon keypair created concurrently; loading it");
    return await loadOrCreateDaemonKeyPair(froggHome, logger);
  }
  log?.info({ filePath }, "Saved daemon keypair");

  return { keyPair, publicKeyB64 };
}
