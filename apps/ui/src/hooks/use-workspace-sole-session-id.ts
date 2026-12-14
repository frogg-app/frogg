import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import {
  resolveSessionReference,
  type SessionReferenceAgent,
} from "@frogg/protocol/session-reference";
import { useSessionStore, type Agent } from "@/stores/session-store";

/**
 * The `s_…` ID of a workspace's one top-level agent, or null when it has none or several.
 * Uses the same rule as resolving a `w_…` ID, so a session ID is offered exactly when the
 * workspace ID would itself resolve to that one session.
 */
export function workspaceSoleSessionId(
  agents: Iterable<Agent>,
  workspaceId: string,
): string | null {
  const candidates: SessionReferenceAgent[] = [];
  for (const agent of agents) {
    if (agent.workspaceId !== workspaceId) continue;
    candidates.push({
      id: agent.id,
      workspaceId: agent.workspaceId,
      labels: agent.labels,
      archivedAt: agent.archivedAt ? agent.archivedAt.toISOString() : null,
    });
  }
  const resolution = resolveSessionReference(toWorkspaceShortId(workspaceId), candidates);
  return resolution.kind === "match" ? toSessionId(resolution.agentId) : null;
}

export function useWorkspaceSoleSessionId(
  serverId: string | undefined,
  workspaceId: string | undefined,
): string | null {
  return useSessionStore((state) => {
    if (!serverId || !workspaceId) return null;
    const agents = state.sessions[serverId]?.agents;
    return agents ? workspaceSoleSessionId(agents.values(), workspaceId) : null;
  });
}
