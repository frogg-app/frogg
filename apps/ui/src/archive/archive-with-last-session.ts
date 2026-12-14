/**
 * Archiving a workspace's last live session archives the workspace too, so it doesn't linger
 * as an empty "ghost" holding its worktree. Matches Frogg Next; the
 * `archiveWorkspaceWithLastSession` setting turns it off.
 *
 * Self-contained: `useArchiveAgent` calls `findLastLiveWorkspace` before the archive and
 * `archiveWorkspaceAfterLastSession` after it succeeds.
 */
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { useSessionStore } from "@/stores/session-store";
import { archiveWorkspaceOptimistically } from "@/workspace/workspace-archive";

interface SessionLike {
  id: string;
  workspaceId?: string;
  archivedAt?: Date | null;
}

/** The agent's workspace id when no other live session shares it; null otherwise. */
export function lastLiveWorkspaceId(agents: Iterable<SessionLike>, agentId: string): string | null {
  const list = [...agents];
  const workspaceId = list.find((agent) => agent.id === agentId)?.workspaceId;
  if (!workspaceId) return null;
  const othersLive = list.some(
    (agent) => agent.id !== agentId && !agent.archivedAt && agent.workspaceId === workspaceId,
  );
  return othersLive ? null : workspaceId;
}

export function findLastLiveWorkspace(input: { serverId: string; agentId: string }): string | null {
  const agents = useSessionStore.getState().sessions[input.serverId]?.agents;
  return agents ? lastLiveWorkspaceId(agents.values(), input.agentId) : null;
}

type ArchiveClient = Pick<DaemonClient, "archiveWorkspace" | "inspectWorkspaceArchive">;

/**
 * Archives the workspace after its last session was archived. Never loses work silently: the
 * workspace stays when the daemon says removing its folder would lose work, or can't say
 * (no `workspaceArchiveInspect`). Failures only cost disk, so they are logged, not shown.
 */
export async function archiveWorkspaceAfterLastSession(input: {
  client: ArchiveClient;
  serverId: string;
  workspaceId: string;
  canInspect: boolean;
}): Promise<boolean> {
  try {
    if (!input.canInspect) return false;
    const inspected = await input.client.inspectWorkspaceArchive({
      workspaceId: input.workspaceId,
    });
    if (inspected.error || (inspected.directory?.reasons.length ?? 0) > 0) return false;
    await archiveWorkspaceOptimistically({
      client: input.client,
      workspace: { serverId: input.serverId, workspaceId: input.workspaceId },
    });
    return true;
  } catch (error) {
    console.warn("[archive] archiving the workspace after its last session failed", error);
    return false;
  }
}
