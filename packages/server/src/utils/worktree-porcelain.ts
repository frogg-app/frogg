import path from "node:path";

/** One entry of `git worktree list --porcelain`. */
export interface RawWorktree {
  path: string;
  head: string | null;
  branch: string | null;
  locked: boolean;
  prunable: boolean;
}

export function parseWorktreeList(stdout: string): RawWorktree[] {
  const worktrees: RawWorktree[] = [];
  for (const block of stdout.split(/\n\s*\n/)) {
    const lines = block.split("\n").filter(Boolean);
    const first = lines[0];
    if (!first?.startsWith("worktree ")) continue;
    const entry: RawWorktree = {
      path: path.resolve(first.slice("worktree ".length)),
      head: null,
      branch: null,
      locked: false,
      prunable: false,
    };
    for (const line of lines.slice(1)) {
      if (line.startsWith("HEAD ")) entry.head = line.slice(5);
      else if (line.startsWith("branch "))
        entry.branch = line.slice(7).replace(/^refs\/heads\//, "");
      else if (line === "locked" || line.startsWith("locked ")) entry.locked = true;
      else if (line === "prunable" || line.startsWith("prunable ")) entry.prunable = true;
      else if (line === "bare") entry.prunable = false;
    }
    worktrees.push(entry);
  }
  return worktrees;
}
