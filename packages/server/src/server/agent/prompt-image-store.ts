import { createHash } from "node:crypto";
import * as fs from "node:fs";
import path from "node:path";

import type { UserMessageImage } from "./agent-sdk-types.js";

/**
 * Durable copies of the images a user sent in a prompt, so the conversation still shows them
 * after a reload, reconnect or daemon restart. Files are named by a hash of their bytes, so
 * the same image sent twice (or replayed from a provider transcript) is stored once. Clients
 * fetch them through the ordinary file read RPC by absolute path, the same way they fetch
 * provider image outputs; timeline items only carry the reference.
 */
export const PROMPT_IMAGE_DIR_NAME = "prompt-images";

const DIR_MODE = 0o700;
const FILE_MODE = 0o600;

let configuredDir: string | null = null;

/** Called once at daemon start. Until then (and in unit tests) images are not persisted. */
export function configurePromptImageStore(froggHome: string | null): void {
  configuredDir = froggHome ? path.join(froggHome, PROMPT_IMAGE_DIR_NAME) : null;
}

const EXTENSIONS: Record<string, string> = {
  "image/jpeg": "jpg",
  "image/png": "png",
  "image/webp": "webp",
  "image/gif": "gif",
  "image/bmp": "bmp",
  "image/tiff": "tiff",
};

function normalize(image: { data: string; mimeType: string }): { data: string; mimeType: string } {
  const match = /^data:([^;]+);base64,(.*)$/s.exec(image.data);
  return match ? { mimeType: match[1]!, data: match[2]! } : image;
}

/**
 * Writes each image into `dir` (default: the configured store) and returns references to the
 * stored files. An image that cannot be stored is left out rather than failing the prompt.
 */
export function persistPromptImages(
  images: ReadonlyArray<{ data: string; mimeType: string }>,
  dir: string | null = configuredDir,
): UserMessageImage[] {
  if (!dir || images.length === 0) {
    return [];
  }
  const stored: UserMessageImage[] = [];
  for (const image of images) {
    try {
      const { data, mimeType } = normalize(image);
      const bytes = Buffer.from(data, "base64");
      if (bytes.byteLength === 0) continue;
      const hash = createHash("sha256").update(bytes).digest("hex");
      const filePath = path.join(dir, `${hash}.${EXTENSIONS[mimeType] ?? "bin"}`);
      if (!fs.existsSync(filePath)) {
        fs.mkdirSync(dir, { recursive: true, mode: DIR_MODE });
        const tempPath = `${filePath}.${process.pid}.tmp`;
        fs.writeFileSync(tempPath, bytes, { mode: FILE_MODE });
        fs.renameSync(tempPath, filePath);
      }
      stored.push({ path: filePath, mimeType });
    } catch {
      // Best effort: the prompt itself has already reached the provider.
    }
  }
  return stored;
}

export function promptImagesOf(
  prompt: string | ReadonlyArray<{ type: string; data?: unknown; mimeType?: unknown }>,
): Array<{ data: string; mimeType: string }> {
  if (typeof prompt === "string") return [];
  return prompt.flatMap((block) =>
    block.type === "image" && typeof block.data === "string" && typeof block.mimeType === "string"
      ? [{ data: block.data, mimeType: block.mimeType }]
      : [],
  );
}
