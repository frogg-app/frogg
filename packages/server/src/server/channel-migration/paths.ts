import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  lstatSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
} from "node:fs";
import path from "node:path";
import { claudeProjectDirSync } from "../agent/providers/claude/project-dir.js";

export interface PathRewrite {
  from: string;
  to: string;
}

function rewriteString(value: string, rewrites: readonly PathRewrite[]): string {
  for (const { from, to } of rewrites) {
    if (value === from) return to;
    if (value.startsWith(from + path.sep)) return to + value.slice(from.length);
  }
  return value;
}

/**
 * Rewrite every string in a record that is, or lies under, a moved directory. Records hold
 * absolute paths in many fields (cwd, worktreeRoot, persistence metadata, prompts), so the walk
 * covers all of them rather than a list that drifts as fields are added.
 */
export function rewritePaths(value: unknown, rewrites: readonly PathRewrite[]): unknown {
  if (typeof value === "string") return rewriteString(value, rewrites);
  if (Array.isArray(value)) return value.map((item) => rewritePaths(item, rewrites));
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value).map(([key, item]) => [key, rewritePaths(item, rewrites)]),
    );
  }
  return value;
}

/** The first moved directory a record still refers to, or null. */
export function findStaleReference(
  value: unknown,
  rewrites: readonly PathRewrite[],
): string | null {
  if (typeof value === "string") {
    const stale = rewrites.find(({ from }) => value === from || value.startsWith(from + path.sep));
    return stale ? value : null;
  }
  if (!value || typeof value !== "object") return null;
  const items = Array.isArray(value) ? value : Object.values(value);
  for (const item of items) {
    const found = findStaleReference(item, rewrites);
    if (found) return found;
  }
  return null;
}

/** Claude keeps a session as `<configDir>/projects/<encoded cwd>/<sessionId>.jsonl`. */
export function claudeTranscriptPath(cwd: string, sessionId: string, configDir: string): string {
  return path.join(claudeProjectDirSync(cwd, { configDir }), `${sessionId}.jsonl`);
}

/** The session's transcript under its cwd, as written or through symlinks, or null. */
export function findClaudeTranscript(
  cwd: string,
  sessionId: string,
  configDir: string,
): string | null {
  const candidates = [cwd];
  try {
    const real = realpathSync(cwd);
    if (real !== cwd) candidates.push(real);
  } catch {
    // The directory is gone; the recorded spelling is all there is.
  }
  for (const candidate of candidates) {
    const transcript = claudeTranscriptPath(candidate, sessionId, configDir);
    if (existsSync(transcript)) return transcript;
  }
  return null;
}

/**
 * A digest of a file or directory tree: relative paths, file bytes, symlink targets and the
 * executable bit. Two trees with the same digest hold the same content.
 */
export function digestTree(root: string): string {
  const hash = createHash("sha256");
  const visit = (relative: string): void => {
    const absolute = path.join(root, relative);
    const stat = lstatSync(absolute);
    if (stat.isSymbolicLink()) {
      hash.update(`L ${relative} ${readlinkSync(absolute)}\n`);
    } else if (stat.isDirectory()) {
      hash.update(`D ${relative}\n`);
      for (const name of readdirSync(absolute).sort()) visit(path.join(relative, name));
    } else {
      hash.update(`F ${relative} ${stat.mode & 0o111 ? "x" : "-"} `);
      hash.update(readFileSync(absolute));
      hash.update("\n");
    }
  };
  visit("");
  return hash.digest("hex");
}

export function git(cwd: string, args: string[]): string {
  return execFileSync("git", ["-C", cwd, ...args], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
}

export interface WorktreeState {
  head: string;
  status: string;
}

/** What must be identical before and after a worktree moves. */
export function readWorktreeState(worktree: string): WorktreeState {
  return {
    head: git(worktree, ["rev-parse", "HEAD"]).trim(),
    status: createHash("sha256")
      .update(git(worktree, ["status", "--porcelain=v1", "-z", "--untracked-files=all"]))
      .digest("hex"),
  };
}

/** The worktree paths the repository a worktree belongs to has registered. */
export function listRegisteredWorktrees(worktree: string): string[] {
  const commonDir = git(worktree, [
    "rev-parse",
    "--path-format=absolute",
    "--git-common-dir",
  ]).trim();
  return git(commonDir, ["worktree", "list", "--porcelain"])
    .split("\n")
    .filter((line) => line.startsWith("worktree "))
    .map((line) => path.resolve(line.slice("worktree ".length)));
}
