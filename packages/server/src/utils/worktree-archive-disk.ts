import { readdir, rm, stat } from "fs/promises";
import { tmpdir } from "os";
import { join } from "path";
import { runGitCommand } from "./run-git-command.js";

/**
 * Directory names that hold regenerable build output. Removing them from an
 * archived worktree is lossless: frogg.json setup rebuilds them on restore.
 */
export const BUILD_OUTPUT_DIR_NAMES: ReadonlySet<string> = new Set([
  "node_modules",
  "target",
  "dist",
  "build",
  ".next",
  ".expo",
  ".turbo",
  ".gradle",
  ".cache",
]);

const SKIP_DIR_NAMES = new Set([".git"]);
const MAX_WALK_DEPTH = 6;

/** Ref that holds the uncommitted state of an archived worktree. */
export function archiveSnapshotRef(workspaceId: string): string {
  const safe = workspaceId.replace(/[^A-Za-z0-9._-]/g, "_");
  return `refs/frogg/archive/${safe}`;
}

/** True when a porcelain path sits inside a build-output directory. */
export function isBuildOutputPath(path: string): boolean {
  return path
    .replace(/\/+$/, "")
    .split("/")
    .some((segment) => BUILD_OUTPUT_DIR_NAMES.has(segment));
}

/**
 * Parse `git status --porcelain` output and report whether anything other than
 * untracked build output is present. Tracked changes always count.
 */
export function hasRealChanges(porcelain: string): boolean {
  for (const raw of porcelain.split("\n")) {
    if (raw.trim().length === 0) continue;
    const code = raw.slice(0, 2);
    const path = raw.slice(3);
    if (code !== "??") return true;
    if (!isBuildOutputPath(path)) return true;
  }
  return false;
}

/** Find build-output directories under a worktree, never descending into them. */
export async function findBuildOutputDirs(root: string): Promise<string[]> {
  const found: string[] = [];
  async function walk(dir: string, depth: number): Promise<void> {
    if (depth > MAX_WALK_DEPTH) return;
    let entries;
    try {
      entries = await readdir(dir, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      if (!entry.isDirectory() || entry.isSymbolicLink()) continue;
      if (SKIP_DIR_NAMES.has(entry.name)) continue;
      const full = join(dir, entry.name);
      if (BUILD_OUTPUT_DIR_NAMES.has(entry.name)) {
        found.push(full);
        continue;
      }
      await walk(full, depth + 1);
    }
  }
  await walk(root, 0);
  return found;
}

/**
 * Only remove directories git ignores. A tracked `build/` or `dist/` folder is
 * source, not output, so it stays.
 */
async function filterIgnored(root: string, dirs: string[]): Promise<string[]> {
  if (dirs.length === 0) return [];
  const relative = dirs.map((dir) => dir.slice(root.length + 1));
  const result = await runGitCommand(["check-ignore", "--", ...relative], {
    cwd: root,
    acceptExitCodes: [0, 1],
    timeout: 30_000,
  }).catch(() => null);
  if (!result) return [];
  const ignored = new Set(
    result.stdout
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean),
  );
  return dirs.filter((_, index) => ignored.has(relative[index]!));
}

export interface PruneResult {
  removed: string[];
  failed: string[];
}

/** Remove ignored build output from a worktree. Leaves source and git state alone. */
export async function pruneBuildOutput(worktreePath: string): Promise<PruneResult> {
  const exists = await stat(worktreePath).catch(() => null);
  if (!exists?.isDirectory()) return { removed: [], failed: [] };
  const candidates = await findBuildOutputDirs(worktreePath);
  const targets = await filterIgnored(worktreePath, candidates);
  const removed: string[] = [];
  const failed: string[] = [];
  for (const target of targets) {
    try {
      await rm(target, { recursive: true, force: true, maxRetries: 3 });
      removed.push(target);
    } catch {
      failed.push(target);
    }
  }
  return { removed, failed };
}

/**
 * Commit the worktree's uncommitted state (index plus untracked, non-ignored
 * files) to `refs/frogg/archive/<id>` without touching the working tree or
 * the branch. Returns the snapshot commit, or null when the tree is clean.
 */
export async function snapshotWorktree(
  worktreePath: string,
  workspaceId: string,
): Promise<string | null> {
  const status = await runGitCommand(["status", "--porcelain", "--untracked-files=normal"], {
    cwd: worktreePath,
    timeout: 60_000,
  });
  if (!hasRealChanges(status.stdout)) return null;
  // `git stash create` skips untracked files, so build the commit with a
  // throwaway index instead.
  const indexFile = join(tmpdir(), `frogg-archive-index-${process.pid}-${Date.now()}`);
  const envOverlay = { GIT_INDEX_FILE: indexFile };
  try {
    const head = await runGitCommand(["rev-parse", "--verify", "HEAD"], {
      cwd: worktreePath,
      timeout: 30_000,
    }).catch(() => null);
    if (head) {
      await runGitCommand(["read-tree", "HEAD"], {
        cwd: worktreePath,
        envOverlay,
        timeout: 60_000,
      });
    }
    await runGitCommand(["add", "-A", "--", "."], {
      cwd: worktreePath,
      envOverlay,
      timeout: 120_000,
    });
    const tree = (
      await runGitCommand(["write-tree"], { cwd: worktreePath, envOverlay, timeout: 60_000 })
    ).stdout.trim();
    const args = ["commit-tree", tree, "-m", `frogg archive snapshot ${workspaceId}`];
    if (head) args.splice(2, 0, "-p", head.stdout.trim());
    const commit = (
      await runGitCommand(args, { cwd: worktreePath, timeout: 30_000 })
    ).stdout.trim();
    await runGitCommand(["update-ref", archiveSnapshotRef(workspaceId), commit], {
      cwd: worktreePath,
      timeout: 30_000,
    });
    return commit;
  } finally {
    await rm(indexFile, { force: true });
  }
}

/** Re-apply an archive snapshot onto a freshly recreated worktree. */
export async function applyArchiveSnapshot(
  worktreePath: string,
  workspaceId: string,
): Promise<boolean> {
  const ref = archiveSnapshotRef(workspaceId);
  const exists = await runGitCommand(["rev-parse", "--verify", "--quiet", ref], {
    cwd: worktreePath,
    acceptExitCodes: [0, 1],
    timeout: 30_000,
  }).catch(() => null);
  if (!exists || exists.exitCode !== 0) return false;
  // Restore files from the snapshot without moving HEAD; the index stays at HEAD.
  await runGitCommand(["restore", "--source", ref, "--worktree", "--", "."], {
    cwd: worktreePath,
    timeout: 120_000,
  });
  return true;
}

export async function deleteArchiveSnapshot(repoRoot: string, workspaceId: string): Promise<void> {
  await runGitCommand(["update-ref", "-d", archiveSnapshotRef(workspaceId)], {
    cwd: repoRoot,
    acceptExitCodes: [0, 1],
    timeout: 30_000,
  }).catch(() => undefined);
}
