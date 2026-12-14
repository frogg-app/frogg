import { existsSync } from "node:fs";

import type { NativeSessionRecord } from "../agent-manager.js";
import type { NativeSessionFile } from "../agent-sdk-types.js";
import type { AgentStorage, StoredAgentRecord } from "../agent-storage.js";

/**
 * Everything on disk an agent's session owns, by kind. The kinds are stable wire ids
 * (`agent.data.list`); add new ones rather than renaming.
 */
export const AGENT_DATA_KINDS = [
  "agent_record",
  "provider_session",
  "upload",
  "workspace_worktree",
  "provider_worktree",
  "chat_memory",
] as const;
export type AgentDataKind = (typeof AGENT_DATA_KINDS)[number];

export interface AgentDataEntry {
  kind: AgentDataKind;
  path: string;
  exists: boolean;
  /** Kind-specific detail: the provider's name for a session file, a worktree's branch. */
  label?: string;
  /** Others hold it too (another conversation's upload, a workspace other agents run in). */
  shared?: boolean;
}

export interface AgentDataManifest {
  agentId: string;
  entries: AgentDataEntry[];
  /** Parts that could not be listed, so the manifest may be incomplete. */
  gaps: string[];
}

export interface AgentDataManifestDependencies {
  agentStorage: Pick<AgentStorage, "get" | "recordPath" | "listByWorkspace">;
  listNativeSessionFiles(record: NativeSessionRecord): Promise<NativeSessionFile[]>;
  uploadsClaimedBy?(
    agentId: string,
  ): Promise<Array<{ uploadId: string; path: string; shared: boolean }>>;
  getWorkspace?(workspaceId: string): Promise<{
    cwd: string;
    worktreeRoot: string | null;
    isFroggOwnedWorktree: boolean;
  } | null>;
  /** The chat memory folders for an agent's cwd; null when the cwd is not a chat's own. */
  findChatMemory?(cwd: string): { directories: string[]; gaps: string[] } | null;
  exists?(target: string): boolean;
}

/**
 * Builds the agent's manifest: its record, its provider session's files, the uploads its
 * conversation sent, its workspace's Frogg-made worktree, the worktrees its provider made, and a
 * chat's memory. Throws only when the agent is unknown; a part that fails is a gap.
 */
export async function buildAgentDataManifest(
  deps: AgentDataManifestDependencies,
  agentId: string,
): Promise<AgentDataManifest> {
  const record = await deps.agentStorage.get(agentId);
  if (!record) throw new Error(`No agent ${agentId} on this daemon.`);
  const exists = deps.exists ?? existsSync;
  const entries: AgentDataEntry[] = [];
  const gaps: string[] = [];
  const attempt = async (what: string, run: () => Promise<void>) => {
    try {
      await run();
    } catch (error) {
      gaps.push(`${what} could not be listed: ${error instanceof Error ? error.message : error}`);
    }
  };

  const recordPath = deps.agentStorage.recordPath(agentId);
  if (recordPath) {
    entries.push({ kind: "agent_record", path: recordPath, exists: exists(recordPath) });
  }

  await attempt("The provider session's files", async () => {
    for (const file of await deps.listNativeSessionFiles(toNativeSessionRecord(record))) {
      entries.push({ kind: "provider_session", path: file.path, exists: true, label: file.label });
    }
  });

  await attempt("Uploads", async () => {
    for (const upload of (await deps.uploadsClaimedBy?.(agentId)) ?? []) {
      entries.push({
        kind: "upload",
        path: upload.path,
        exists: exists(upload.path),
        label: upload.uploadId,
        ...(upload.shared ? { shared: true } : {}),
      });
    }
  });

  if (record.workspaceId && deps.getWorkspace) {
    const workspaceId = record.workspaceId;
    await attempt("The workspace's worktree", async () => {
      const workspace = await deps.getWorkspace!(workspaceId);
      if (!workspace?.isFroggOwnedWorktree) return;
      const worktree = workspace.worktreeRoot ?? workspace.cwd;
      const others = (await deps.agentStorage.listByWorkspace(workspaceId)).filter(
        (other) => other.id !== agentId,
      );
      entries.push({
        kind: "workspace_worktree",
        path: worktree,
        exists: exists(worktree),
        ...(others.length > 0 ? { shared: true } : {}),
      });
    });
  }

  for (const worktree of record.providerWorktrees ?? []) {
    entries.push({
      kind: "provider_worktree",
      path: worktree.path,
      exists: exists(worktree.path),
      ...(worktree.branch ? { label: worktree.branch } : {}),
    });
  }

  await attempt("Chat memory", async () => {
    const memory = deps.findChatMemory?.(record.cwd);
    if (!memory) return;
    gaps.push(...memory.gaps);
    for (const directory of memory.directories) {
      entries.push({ kind: "chat_memory", path: directory, exists: exists(directory) });
    }
  });

  return { agentId, entries, gaps };
}

function toNativeSessionRecord(record: StoredAgentRecord): NativeSessionRecord {
  return {
    id: record.id,
    provider: record.provider,
    cwd: record.cwd,
    persistence: record.persistence,
    providerAccountId: record.config?.providerAccountId,
  };
}
