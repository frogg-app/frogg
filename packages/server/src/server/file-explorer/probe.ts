import { promises as fs } from "fs";
import path from "path";
import { runGitCommand } from "../../utils/run-git-command.js";

/** Subfolders past this many in one listing are not probed at all. */
export const PROBE_ENTRY_LIMIT = 200;
/** Repos past this many in one listing get a branch but no changed count (one git process each). */
export const PROBE_GIT_STATUS_LIMIT = 24;
const GIT_STATUS_TIMEOUT_MS = 2_000;

export interface DirectoryProbe {
  childCount?: number;
  git?: { branch: string | null; changed: number | null };
}

/** The branch a repo's HEAD names, or null when detached or unreadable. */
async function readBranch(dir: string): Promise<{ isRepo: boolean; branch: string | null }> {
  const dotGit = path.join(dir, ".git");
  let gitDir = dotGit;
  try {
    const stats = await fs.stat(dotGit);
    if (stats.isFile()) {
      // Worktrees and submodules: ".git" is a file pointing at the real git dir.
      const text = await fs.readFile(dotGit, "utf8");
      const match = /^gitdir:\s*(.+)$/m.exec(text);
      if (!match) return { isRepo: false, branch: null };
      gitDir = path.resolve(dir, match[1].trim());
    } else if (!stats.isDirectory()) {
      return { isRepo: false, branch: null };
    }
  } catch {
    return { isRepo: false, branch: null };
  }
  try {
    const head = (await fs.readFile(path.join(gitDir, "HEAD"), "utf8")).trim();
    const ref = /^ref:\s*refs\/heads\/(.+)$/.exec(head);
    return { isRepo: true, branch: ref ? ref[1] : null };
  } catch {
    return { isRepo: true, branch: null };
  }
}

async function countChanged(dir: string): Promise<number | null> {
  try {
    const { stdout } = await runGitCommand(["status", "--porcelain", "--untracked-files=normal"], {
      cwd: dir,
      timeout: GIT_STATUS_TIMEOUT_MS,
      maxOutputBytes: 1024 * 1024,
    });
    return stdout.split("\n").filter((line) => line.length > 0).length;
  } catch {
    return null;
  }
}

async function countChildren(dir: string): Promise<number | undefined> {
  try {
    return (await fs.readdir(dir)).length;
  } catch {
    return undefined;
  }
}

/**
 * Child counts and git status for a listing's subfolders, keyed by absolute path. Cheap file reads
 * for every folder within PROBE_ENTRY_LIMIT; `git status` only for the first PROBE_GIT_STATUS_LIMIT
 * repos. Failures leave the fields off rather than failing the listing.
 */
export async function probeDirectories(dirs: string[]): Promise<Map<string, DirectoryProbe>> {
  const out = new Map<string, DirectoryProbe>();
  const probed = dirs.slice(0, PROBE_ENTRY_LIMIT);
  const heads = await Promise.all(
    probed.map(async (dir) => {
      const [childCount, head] = await Promise.all([countChildren(dir), readBranch(dir)]);
      return { dir, childCount, head };
    }),
  );
  let statusBudget = PROBE_GIT_STATUS_LIMIT;
  const statusDirs = new Set<string>();
  for (const { dir, head } of heads) {
    if (head.isRepo && statusBudget > 0) {
      statusDirs.add(dir);
      statusBudget -= 1;
    }
  }
  const changed = new Map(
    await Promise.all([...statusDirs].map(async (dir) => [dir, await countChanged(dir)] as const)),
  );
  for (const { dir, childCount, head } of heads) {
    const probe: DirectoryProbe = {};
    if (childCount !== undefined) probe.childCount = childCount;
    if (head.isRepo) probe.git = { branch: head.branch, changed: changed.get(dir) ?? null };
    out.set(dir, probe);
  }
  return out;
}
