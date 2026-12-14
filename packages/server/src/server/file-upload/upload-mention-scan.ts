import { readdir, readFile } from "node:fs/promises";
import { join, relative } from "node:path";

/** One place an upload id was found: in a provider session, or somewhere no session maps to. */
export interface UploadMention {
  uploadId: string;
  /** The provider session the mention belongs to; null when the file maps to none. */
  sessionId: string | null;
}

export interface UploadMentionScanResult {
  mentions: UploadMention[];
  /**
   * What could not be read. Any error makes the scan incomplete, and an incomplete scan cannot
   * show that an upload is unused: nothing may be deleted on its word.
   */
  errors: string[];
}

export interface TextStoreScan {
  roots: readonly string[];
  /** "scan" to search a file's text; "unreadable" for one whose text cannot be searched. */
  classify: (filePath: string) => "scan" | "unreadable";
  /** The provider session a file belongs to, from its path relative to its root. */
  sessionIdOf: (relativePath: string) => string | null;
}

/**
 * Searches every file under the roots for the upload ids, as raw text: a mention is the id
 * itself, which survives JSON escaping of the surrounding path. A root that does not exist
 * holds nothing; any other read failure is reported as an error.
 */
export async function scanTextStores(
  uploadIds: readonly string[],
  stores: readonly TextStoreScan[],
): Promise<UploadMentionScanResult> {
  const result: UploadMentionScanResult = { mentions: [], errors: [] };
  if (uploadIds.length === 0) return result;
  for (const store of stores) {
    for (const root of store.roots) {
      for (const filePath of await listFiles(root, result.errors)) {
        await scanFile(filePath, root, store, uploadIds, result);
      }
    }
  }
  return result;
}

async function scanFile(
  filePath: string,
  root: string,
  store: TextStoreScan,
  uploadIds: readonly string[],
  result: UploadMentionScanResult,
): Promise<void> {
  if (store.classify(filePath) === "unreadable") {
    result.errors.push(`Cannot search ${filePath}: not plain text`);
    return;
  }
  let text: string;
  try {
    text = await readFile(filePath, "utf8");
  } catch (error) {
    result.errors.push(`Cannot read ${filePath}: ${errorText(error)}`);
    return;
  }
  const sessionId = store.sessionIdOf(relative(root, filePath));
  for (const uploadId of uploadIds) {
    if (text.includes(uploadId)) result.mentions.push({ uploadId, sessionId });
  }
}

async function listFiles(root: string, errors: string[]): Promise<string[]> {
  const files: string[] = [];
  const walk = async (dir: string): Promise<void> => {
    let entries;
    try {
      entries = await readdir(dir, { withFileTypes: true });
    } catch (error) {
      if (dir === root && (error as NodeJS.ErrnoException).code === "ENOENT") return;
      errors.push(`Cannot list ${dir}: ${errorText(error)}`);
      return;
    }
    for (const entry of entries) {
      const entryPath = join(dir, entry.name);
      if (entry.isDirectory()) await walk(entryPath);
      else if (entry.isFile()) files.push(entryPath);
    }
  };
  await walk(root);
  return files;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
