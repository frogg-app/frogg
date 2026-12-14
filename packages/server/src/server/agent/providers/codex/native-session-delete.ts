import fs from "node:fs/promises";
import path from "node:path";

/**
 * Where Codex keeps a thread on disk, for deleting it. Every path is relative to one Codex
 * home (`CODEX_HOME`, `~/.codex` by default; each Codex provider account is its own home):
 *
 * - `sessions/YYYY/MM/DD/rollout-<timestamp>-<threadId>.jsonl`, the transcript ("rollout").
 *   A reverted thread adds `rollout-<timestamp>-<threadId>_<rolloutId>.jsonl`, and Codex may
 *   compress any rollout to `.jsonl.zst`.
 * - `archived_sessions/rollout-…`, the same files once the thread is archived.
 * - `session_index.jsonl`, one line per thread name change.
 * - SQLite state and thread-history databases (`state_<n>.sqlite` and siblings, or under the
 *   configured `sqlite_home`), keyed by thread id.
 * - Subagent threads the thread spawned, each with rollouts of its own.
 *
 * Codex's own `thread/delete` app-server request (Codex 0.140.0 and later) removes all of
 * these, refuses while a fork still reads the thread's history, and holds Codex's writer
 * locks while it does. The daemon calls it rather than removing files itself; this module
 * only finds which homes hold the thread and reads the request's errors.
 */

/** Codex thread ids are UUIDs; anything else is refused before Codex is asked to delete it. */
export const CODEX_THREAD_ID_PATTERN =
  /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The first Codex release with `thread/delete`. */
export const CODEX_THREAD_DELETE_MIN_VERSION = "0.140.0";

const ROLLOUT_SUBDIRS = ["sessions", "archived_sessions"] as const;

/** Whether a file name is a rollout of the thread: plain, compressed or reverted. */
export function isCodexRolloutOfThread(fileName: string, threadId: string): boolean {
  const name = fileName.toLowerCase();
  const id = threadId.toLowerCase();
  return (
    name.startsWith("rollout-") &&
    (name.endsWith(`-${id}.jsonl`) || name.endsWith(`-${id}.jsonl.zst`) || name.includes(`-${id}_`))
  );
}

/** Whether a Codex home holds any rollout of the thread, active or archived. */
export async function codexHomeHasThreadRollout(home: string, threadId: string): Promise<boolean> {
  for (const subdir of ROLLOUT_SUBDIRS) {
    let entries: string[];
    try {
      entries = await fs.readdir(path.join(home, subdir), { recursive: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") continue;
      throw error;
    }
    if (entries.some((entry) => isCodexRolloutOfThread(path.basename(entry), threadId))) {
      return true;
    }
  }
  return false;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Codex answers `thread/delete` this way when the home has no rollout or state for the thread. */
export function isCodexThreadNotFoundError(error: unknown, threadId: string): boolean {
  return errorMessage(error).toLowerCase().includes(`thread not found: ${threadId.toLowerCase()}`);
}

/**
 * A Codex older than 0.140.0 does not know the `thread/delete` request; it fails to parse it
 * as "Invalid request: unknown variant `thread/delete`, expected one of …". (Codex's
 * method-not-found code is not used: newer releases also send it for features that need
 * the SQLite state.)
 */
export function isCodexUnknownMethodError(error: unknown): boolean {
  return /unknown variant [`'"]?thread\/delete\b/i.test(errorMessage(error));
}
