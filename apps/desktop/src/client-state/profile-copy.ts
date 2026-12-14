import { cpSync } from "node:fs";
import path from "node:path";

/** Files a running Chromium holds locked, which never belong in a copy. */
const SKIPPED_FILES = new Set(["LOCK"]);
const IN_USE_CODES = new Set(["EBUSY", "EPERM", "EACCES"]);

/**
 * Copies a profile's `Local Storage` folder, leaving out LevelDB's `LOCK` file. A running app
 * holds that file locked (on Windows, nothing else can read or replace it), and the copy's own
 * session creates a fresh one when it opens the copy.
 */
export function copyLocalStorage(source: string, target: string): void {
  cpSync(source, target, {
    recursive: true,
    filter: (from) => !SKIPPED_FILES.has(path.basename(from)),
  });
}

/**
 * What to tell the user when the copy fails. A file of the source that cannot be read usually
 * means the other app is still running and holds it.
 */
export function describeCopyError(error: unknown, source: string, otherAppName: string): string {
  const failure = error as NodeJS.ErrnoException;
  const message = failure?.message ?? String(error);
  const code = typeof failure?.code === "string" ? failure.code : null;
  const onSource =
    typeof failure?.path === "string"
      ? path.resolve(failure.path).startsWith(path.resolve(source))
      : message.includes(source);
  if (code && IN_USE_CODES.has(code) && onSource) {
    return (
      `Could not copy ${source}: a file in it is in use (${code}). ` +
      `${otherAppName} may still be running; close it and try again`
    );
  }
  return `Could not copy ${source}: ${message}`;
}
