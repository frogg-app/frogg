import { existsSync, lstatSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { parseReferencesFile, type ReferenceState } from "../file-upload/upload-references.js";
import type { PathRewrite } from "./paths.js";

/** Kept by the daemon's UploadReferenceStore (`file-upload/upload-references.ts`). */
export const UPLOAD_REFERENCES_FILE = "upload-references.json";

export interface UploadEntry {
  id: string;
  dir: string;
  bytes: number;
}

function treeBytes(target: string): number {
  const stat = lstatSync(target);
  if (!stat.isDirectory()) return stat.size;
  return readdirSync(target).reduce((sum, name) => sum + treeBytes(path.join(target, name)), 0);
}

/** Every upload under `<home>/uploads/<id>/`, with its size. */
export function listUploads(home: string): Map<string, UploadEntry> {
  const root = path.join(home, "uploads");
  const uploads = new Map<string, UploadEntry>();
  if (!existsSync(root)) return uploads;
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const dir = path.join(root, entry.name);
    uploads.set(entry.name, { id: entry.name, dir, bytes: treeBytes(dir) });
  }
  return uploads;
}

/**
 * The home's upload references, read with the store's own parser, or null when the home has
 * none yet (its daemon has not started tracking). A file the store cannot read is a problem
 * that stops the migration: the store itself never trusts or rewrites such a file.
 */
export function readUploadReferences(home: string, problems: string[]): ReferenceState | null {
  const file = path.join(home, UPLOAD_REFERENCES_FILE);
  if (!existsSync(file)) return null;
  try {
    return parseReferencesFile(JSON.parse(readFileSync(file, "utf8")));
  } catch (error) {
    problems.push(`${file} is unreadable (${(error as Error).message})`);
    return null;
  }
}

/**
 * Point a transcript's upload paths at their new home. Uploads reach a provider only as a
 * `Path: <home>/uploads/<id>/<file>` line in the prompt, so the transcript is the one place that
 * names them. JSON escapes backslashes, so a Windows path appears doubled in the file.
 */
export function rewriteUploadPaths(text: string, rewrites: readonly PathRewrite[]): string {
  let result = text;
  for (const { from, to } of rewrites) {
    for (const [plain, replacement] of [
      [from + path.sep, to + path.sep],
      [JSON.stringify(from + path.sep).slice(1, -1), JSON.stringify(to + path.sep).slice(1, -1)],
    ]) {
      result = result.split(plain).join(replacement);
    }
  }
  return result;
}
