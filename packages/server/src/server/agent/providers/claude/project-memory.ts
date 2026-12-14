import { closeSync, lstatSync, openSync, readdirSync, readSync, realpathSync } from "node:fs";
import path from "node:path";

import { claudeProjectDirSync } from "./project-dir.js";

/**
 * Claude Code's auto-memory for a directory: `<configDir>/projects/<encoded root>/memory/`, where
 * the root is the git repository's main checkout when the directory is in one, else the
 * directory itself. A chat's folder is not in git, so its memory is keyed by the chat's own
 * folder and belongs to the chat. A worktree's memory is keyed by its main repository and shared
 * with every other checkout of it, so nothing here is ever used for a worktree.
 */
export interface ClaudeProjectMemory {
  /** `<configDir>/projects/<slug>/memory`. */
  directory: string;
  /** `<configDir>/projects/<slug>`, removed afterwards when the memory was all it held. */
  projectDir: string;
}

export type ClaudeProjectMemoryProbe =
  | { status: "absent" }
  | {
      status: "present";
      memory: ClaudeProjectMemory;
      /**
       * Another directory whose transcripts share the encoded folder, so the memory may be
       * that directory's as much as this one's; null when only this directory is seen there.
       */
      sharedWith: string | null;
    }
  | { status: "refused"; reason: string };

const TRANSCRIPT_PROBE_BYTES = 256 * 1024;

/**
 * Where Claude keeps memory for `directory` under `configDir`, refusing any path that is not
 * exactly `<configDir>/projects/<slug>/memory` or that goes through a symlink, so a caller can
 * never reach anything but that one folder. Computed on the directory's real path, as Claude
 * does, so call it while the directory still exists.
 */
export function claudeProjectMemoryPath(
  configDir: string,
  directory: string,
): ClaudeProjectMemory | { refused: string } {
  const projectsRoot = path.resolve(configDir, "projects");
  const projectDir = path.resolve(claudeProjectDirSync(directory, { configDir }));
  const slug = path.basename(projectDir);
  if (path.dirname(projectDir) !== projectsRoot || !slug || slug === "." || slug === "..") {
    return { refused: `${projectDir} is not a folder directly under ${projectsRoot}` };
  }
  for (const target of [projectDir, path.join(projectDir, "memory")]) {
    const kind = entryKind(target);
    if (kind !== "absent" && kind !== "directory") {
      return { refused: `${target} is a ${kind}, not a folder` };
    }
  }
  return { directory: path.join(projectDir, "memory"), projectDir };
}

/** Finds `directory`'s memory under `configDir`, and whether another directory shares it. */
export function probeClaudeProjectMemory(
  configDir: string,
  directory: string,
): ClaudeProjectMemoryProbe {
  const memory = claudeProjectMemoryPath(configDir, directory);
  if ("refused" in memory) return { status: "refused", reason: memory.refused };
  if (entryKind(memory.directory) === "absent") return { status: "absent" };
  return {
    status: "present",
    memory,
    sharedWith: otherTranscriptCwd(memory.projectDir, directory),
  };
}

function entryKind(target: string): "absent" | "directory" | "symlink" | "file" {
  try {
    const stat = lstatSync(target);
    if (stat.isSymbolicLink()) return "symlink";
    return stat.isDirectory() ? "directory" : "file";
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return "absent";
    throw error;
  }
}

/**
 * The encoding is lossy (`/a/b-c` and `/a/b/c` share a folder), so the transcripts beside the
 * memory say whose it is: the first `cwd` any of them records that is not `directory`, as
 * written or resolved. A transcript that records no cwd says nothing either way.
 */
function otherTranscriptCwd(projectDir: string, directory: string): string | null {
  const own = new Set([path.resolve(directory)]);
  try {
    own.add(realpathSync(directory));
  } catch {
    // Gone already; the spelling as written is all there is.
  }
  for (const name of readdirSync(projectDir).sort()) {
    if (!name.endsWith(".jsonl")) continue;
    const cwd = firstRecordedCwd(path.join(projectDir, name));
    if (cwd && !own.has(path.resolve(cwd))) return cwd;
  }
  return null;
}

function firstRecordedCwd(file: string): string | null {
  let text: string;
  const fd = openSync(file, "r");
  try {
    const buffer = Buffer.alloc(TRANSCRIPT_PROBE_BYTES);
    text = buffer.subarray(0, readSync(fd, buffer, 0, buffer.length, 0)).toString("utf8");
  } finally {
    closeSync(fd);
  }
  for (const line of text.split("\n")) {
    try {
      const entry = JSON.parse(line) as { cwd?: unknown } | null;
      if (entry && typeof entry.cwd === "string" && entry.cwd) return entry.cwd;
    } catch {
      // A partial last line, or not JSON.
    }
  }
  return null;
}
