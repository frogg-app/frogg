import { realpath } from "node:fs/promises";
import path from "node:path";

import { runGitCommand } from "../../../utils/run-git-command.js";
import type { AgentStorage, ProviderWorktreeRecord, StoredAgentRecord } from "../agent-storage.js";

/**
 * Worktrees a provider makes inside a session (Claude Code's Agent-tool isolation and
 * `EnterWorktree`, through `scripts/dev/claude-worktree.sh`) are tied to no workspace, so the
 * daemon only knows they belong to an agent when they are registered against it. This is the
 * API other code uses to read and change those registrations.
 */

const GIT_TIMEOUT_MS = 15_000;

export type ProviderWorktreeStorage = Pick<
  AgentStorage,
  "get" | "list" | "addProviderWorktree" | "removeProviderWorktree"
>;

/** Who registers: the agent id from the agent's environment, or the provider's session id. */
export interface WorktreeRegistrant {
  agentId?: string;
  providerSessionId?: string;
}

export interface RegisteredWorktree {
  agentId: string;
  /** The agent is not archived, so its worktrees are still in use. */
  live: boolean;
  worktree: ProviderWorktreeRecord;
}

/** The agent's registered worktrees; empty for an unknown agent. */
export async function listAgentWorktrees(
  storage: Pick<AgentStorage, "get">,
  agentId: string,
): Promise<ProviderWorktreeRecord[]> {
  return (await storage.get(agentId))?.providerWorktrees ?? [];
}

/** Every registration on the daemon, for the worktree inventory. */
export async function listRegisteredWorktrees(
  storage: Pick<AgentStorage, "list">,
): Promise<RegisteredWorktree[]> {
  const registered: RegisteredWorktree[] = [];
  for (const record of await storage.list()) {
    for (const worktree of record.providerWorktrees ?? []) {
      registered.push({ agentId: record.id, live: !record.archivedAt, worktree });
    }
  }
  return registered;
}

/**
 * The agent a registration is for. An agent id wins; otherwise the agent whose provider session
 * matches, preferring one that is not archived, then the most recently updated. Throws when
 * neither names an agent.
 */
export async function resolveWorktreeAgent(
  storage: Pick<AgentStorage, "get" | "list">,
  registrant: WorktreeRegistrant,
): Promise<StoredAgentRecord> {
  const agentId = registrant.agentId?.trim();
  if (agentId) {
    const record = await storage.get(agentId);
    if (!record) throw new Error(`No agent ${agentId} on this daemon.`);
    return record;
  }
  const sessionId = registrant.providerSessionId?.trim();
  if (!sessionId) {
    throw new Error("An agent id or a provider session id is required.");
  }
  const matches = (await storage.list()).filter(
    (record) =>
      record.persistence?.sessionId === sessionId ||
      record.persistence?.nativeHandle === sessionId ||
      record.runtimeInfo?.sessionId === sessionId,
  );
  matches.sort(
    (a, b) =>
      Number(Boolean(a.archivedAt)) - Number(Boolean(b.archivedAt)) ||
      b.updatedAt.localeCompare(a.updatedAt),
  );
  const match = matches[0];
  if (!match) throw new Error(`No agent has provider session ${sessionId}.`);
  return match;
}

/** Registers the worktree at `worktreePath` against the agent; it must be a git worktree. */
export async function registerProviderWorktree(
  storage: ProviderWorktreeStorage,
  input: WorktreeRegistrant & { path: string; now?: () => Date },
): Promise<{ agentId: string; worktree: ProviderWorktreeRecord }> {
  const record = await resolveWorktreeAgent(storage, input);
  const described = await describeWorktree(input.path);
  const worktree: ProviderWorktreeRecord = {
    ...described,
    createdAt: (input.now?.() ?? new Date()).toISOString(),
    ...(input.providerSessionId?.trim()
      ? { providerSessionId: input.providerSessionId.trim() }
      : {}),
  };
  await storage.addProviderWorktree(record.id, worktree);
  return { agentId: record.id, worktree };
}

/**
 * Drops the registration of `worktreePath` from the agent. The directory may already be gone,
 * so both its real path and its path as given are matched.
 */
export async function unregisterProviderWorktree(
  storage: ProviderWorktreeStorage,
  input: WorktreeRegistrant & { path: string },
): Promise<{ agentId: string; removed: boolean }> {
  const record = await resolveWorktreeAgent(storage, input);
  const spellings = new Set([path.resolve(input.path), await canonicalPath(input.path)]);
  let removed = false;
  for (const spelling of spellings) {
    if (await storage.removeProviderWorktree(record.id, spelling)) removed = true;
  }
  return { agentId: record.id, removed };
}

/** The worktree's real path, branch (null when detached) and main repository root. */
export async function describeWorktree(
  worktreePath: string,
): Promise<Pick<ProviderWorktreeRecord, "path" | "branch" | "repoRoot">> {
  const resolved = await canonicalPath(worktreePath);
  const result = await runGitCommand(
    ["rev-parse", "--path-format=absolute", "--git-common-dir", "--abbrev-ref", "HEAD"],
    { cwd: resolved, timeout: GIT_TIMEOUT_MS },
  ).catch(() => null);
  const [commonDir, head] = result?.stdout.trim().split("\n") ?? [];
  if (!commonDir || !head) {
    throw new Error(`${worktreePath} is not a git worktree.`);
  }
  return {
    path: resolved,
    branch: head === "HEAD" ? null : head,
    repoRoot: path.basename(commonDir) === ".git" ? path.dirname(commonDir) : commonDir,
  };
}

async function canonicalPath(value: string): Promise<string> {
  const resolved = path.resolve(value);
  return realpath(resolved).catch(() => resolved);
}
