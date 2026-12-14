import { rmdir } from "node:fs/promises";
import { dirname, join, resolve, sep } from "node:path";

import { projectDirNameFromCwd } from "../../agent/agent-storage.js";

/**
 * The folders a workspace delete may leave empty behind it: the per-cwd folder under
 * `<home>/agents/` that held its conversations' records, and, for a Frogg-owned worktree, the
 * per-project folder under the worktrees root that held its folder. Each is removed only when
 * empty, so another workspace's records or worktrees keep theirs.
 */
export function leftoverFolders(input: {
  agentsRoot: string;
  agentCwds: readonly string[];
  worktreesBaseRoot: string;
  worktreePath: string | null;
}): string[] {
  const folders = new Set<string>();
  const agentsRoot = resolve(input.agentsRoot);
  for (const cwd of input.agentCwds) {
    folders.add(join(agentsRoot, projectDirNameFromCwd(cwd)));
  }
  if (input.worktreePath) {
    const base = resolve(input.worktreesBaseRoot);
    const parent = dirname(resolve(input.worktreePath));
    // Only `<worktrees root>/<project>/`, never the root itself or anything outside it.
    if (dirname(parent) === base && parent.startsWith(base + sep)) folders.add(parent);
  }
  return [...folders];
}

/**
 * Removes each folder that is empty; a missing or non-empty one is left as it is. Returns a
 * message for each folder that could not be removed for any other reason.
 */
export async function removeEmptyFolders(folders: readonly string[]): Promise<string[]> {
  const failures: string[] = [];
  for (const folder of folders) {
    try {
      await rmdir(folder);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ENOENT" || code === "ENOTEMPTY" || code === "EEXIST") continue;
      failures.push(
        `Could not remove the empty folder ${folder}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
  return failures;
}
