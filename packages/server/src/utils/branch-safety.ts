import path from "node:path";

import { parseWorktreeList } from "./worktree-porcelain.js";
import { runGitCommand } from "./run-git-command.js";

/**
 * The one test of whether removing something loses commits, shared by session delete, agent
 * delete and the stale worktree sweep: a commit is safe while another branch, tag or
 * remote-tracking ref reaches it. Change it here and it changes everywhere.
 */

function requireSafeBranchName(branch: string): void {
  // A leading dash would be read as a git option, not a branch name.
  if (!branch || branch.startsWith("-")) {
    throw new Error(`Refusing to touch branch with unsafe name "${branch}".`);
  }
}

async function countCommitsNoOtherRefHas(
  cwd: string,
  tip: string,
  excludeBranch: string | null,
): Promise<number> {
  // --exclude before --branches takes the name without refs/heads/. Branch names cannot hold
  // glob characters, so the name matches only itself.
  const { stdout } = await runGitCommand(
    [
      "rev-list",
      "--count",
      tip,
      "--not",
      ...(excludeBranch ? [`--exclude=${excludeBranch}`] : []),
      "--branches",
      "--tags",
      "--remotes",
    ],
    { cwd },
  );
  const count = Number.parseInt(stdout.trim(), 10);
  if (!Number.isFinite(count)) {
    throw new Error(`git rev-list returned "${stdout.trim()}" for ${tip}`);
  }
  return count;
}

/**
 * Commits reachable from the branch and from no other branch, tag or remote-tracking ref:
 * exactly the commits `git branch -D` would leave unreachable.
 */
export async function countBranchOnlyCommits(repoRoot: string, branch: string): Promise<number> {
  requireSafeBranchName(branch);
  return countCommitsNoOtherRefHas(repoRoot, `refs/heads/${branch}`, branch);
}

/**
 * Commits a worktree's detached HEAD reaches that no branch, tag or remote-tracking ref does:
 * exactly the commits removing the worktree would leave unreachable.
 */
export async function countDetachedHeadOnlyCommits(worktreePath: string): Promise<number> {
  return countCommitsNoOtherRefHas(worktreePath, "HEAD", null);
}

/**
 * Deletes a local branch even when it is not merged; the user asked for it explicitly. A
 * worktree whose folder is already gone (an archived one) can still be registered with git,
 * which then refuses the delete as "checked out", so stale registrations are pruned first.
 * Pruning only drops registrations whose folder no longer exists.
 */
export async function deleteLocalBranch(repoRoot: string, branch: string): Promise<void> {
  requireSafeBranchName(branch);
  await runGitCommand(["worktree", "prune"], { cwd: repoRoot });
  await runGitCommand(["branch", "-D", branch], { cwd: repoRoot });
}

/** A session that can come back from a branch: a Frogg worktree session, archived or not. */
export interface BranchSessionRef {
  workspaceId: string;
  branch: string | null;
  mainRepoRoot: string | null;
  archived: boolean;
}

/**
 * What still uses a branch, in words for a person; empty when deleting it pulls the rug from
 * under nothing. A use is a checkout in any of the repository's worktrees, the main one
 * included, or a session that is on it or can be restored from it. Worktrees and sessions the
 * same delete removes are ignored. Throws when git cannot list the worktrees.
 */
export async function findBranchUsers(input: {
  repoRoot: string;
  branch: string;
  sessions: readonly BranchSessionRef[];
  ignoreWorktreePaths?: readonly string[];
  ignoreWorkspaceIds?: readonly string[];
}): Promise<string[]> {
  requireSafeBranchName(input.branch);
  const ignoredPaths = new Set((input.ignoreWorktreePaths ?? []).map((p) => path.resolve(p)));
  const ignoredSessions = new Set(input.ignoreWorkspaceIds ?? []);
  const { stdout } = await runGitCommand(["worktree", "list", "--porcelain"], {
    cwd: input.repoRoot,
  });
  const users: string[] = [];
  for (const worktree of parseWorktreeList(stdout)) {
    if (worktree.prunable || worktree.branch !== input.branch) continue;
    if (ignoredPaths.has(path.resolve(worktree.path))) continue;
    users.push(`the checkout at ${worktree.path}`);
  }
  const repoRoot = path.resolve(input.repoRoot);
  for (const session of input.sessions) {
    if (ignoredSessions.has(session.workspaceId)) continue;
    if (session.branch !== input.branch || !session.mainRepoRoot) continue;
    if (path.resolve(session.mainRepoRoot) !== repoRoot) continue;
    users.push(
      session.archived
        ? `archived session ${session.workspaceId}, which is restored from it`
        : `session ${session.workspaceId}`,
    );
  }
  return [...new Set(users)];
}
