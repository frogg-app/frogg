import { displayQuotedTitle } from "@/utils/quoted-title";
import type { AgentSnapshotPayload } from "@frogg/protocol/messages";
import type { AgentPermissionRequest } from "@frogg/protocol/agent-types";
import { getParentAgentIdFromLabels } from "@frogg/protocol/agent-labels";
import type { ActiveTurnIdentity } from "@/timeline/turn-liveness";
import type { Agent } from "@/stores/session-store";

function normalizeActiveTurn(
  snapshot: AgentSnapshotPayload,
  lastUserMessageAt: Date | null,
): ActiveTurnIdentity | null {
  if (snapshot.activeTurn === null) return null;
  if (snapshot.activeTurn) {
    return {
      turnId: snapshot.activeTurn.turnId,
      startedAt: snapshot.activeTurn.startedAt ? new Date(snapshot.activeTurn.startedAt) : null,
    };
  }
  return snapshot.status === "running" ? { turnId: null, startedAt: lastUserMessageAt } : null;
}

function projectActiveTurn(agent: Agent): Pick<AgentSnapshotPayload, "activeTurn"> {
  if (agent.activeTurn === null) return { activeTurn: null };
  if (agent.activeTurn.turnId === null) return {};
  return {
    activeTurn: {
      turnId: agent.activeTurn.turnId,
      startedAt: agent.activeTurn.startedAt?.toISOString() ?? null,
    },
  };
}

export function derivePendingPermissionKey(
  agentId: string,
  request: AgentPermissionRequest,
): string {
  const fallbackId =
    request.id ||
    (typeof request.metadata?.id === "string" ? request.metadata.id : undefined) ||
    request.name ||
    request.title ||
    `${request.kind}:${JSON.stringify(request.input ?? request.metadata ?? {})}`;

  return `${agentId}:${fallbackId}`;
}

export function projectAgentSnapshot(agent: Agent): AgentSnapshotPayload {
  return {
    id: agent.id,
    provider: agent.provider,
    cwd: agent.cwd,
    ...(agent.workspaceId ? { workspaceId: agent.workspaceId } : {}),
    model: agent.model,
    ...(agent.features ? { features: agent.features } : {}),
    thinkingOptionId: agent.thinkingOptionId ?? null,
    ...(agent.providerAccountId !== undefined
      ? { providerAccountId: agent.providerAccountId }
      : {}),
    createdAt: agent.createdAt.toISOString(),
    updatedAt: agent.updatedAt.toISOString(),
    lastUserMessageAt: agent.lastUserMessageAt?.toISOString() ?? null,
    status: agent.status,
    ...projectActiveTurn(agent),
    capabilities: agent.capabilities,
    currentModeId: agent.currentModeId,
    availableModes: agent.availableModes,
    pendingPermissions: agent.pendingPermissions,
    persistence: agent.persistence,
    ...(agent.runtimeInfo ? { runtimeInfo: agent.runtimeInfo } : {}),
    ...(agent.lastUsage ? { lastUsage: agent.lastUsage } : {}),
    ...(agent.usageTotals ? { usageTotals: agent.usageTotals } : {}),
    ...(agent.lastUsageAt ? { lastUsageAt: agent.lastUsageAt.toISOString() } : {}),
    ...(agent.lastError ? { lastError: agent.lastError } : {}),
    title: agent.title,
    labels: agent.labels,
    requiresAttention: agent.requiresAttention ?? false,
    attentionReason: agent.attentionReason ?? null,
    attentionTimestamp: agent.attentionTimestamp?.toISOString() ?? null,
    ...(agent.autoResume
      ? {
          autoResume: {
            resumeAt: agent.autoResume.resumeAt.toISOString(),
            resetsAt: agent.autoResume.resetsAt?.toISOString() ?? null,
            detectedAt: agent.autoResume.detectedAt.toISOString(),
          },
        }
      : {}),
    ...(agent.sessionNotices && agent.sessionNotices.length > 0
      ? { sessionNotices: agent.sessionNotices }
      : {}),
    archivedAt: agent.archivedAt?.toISOString() ?? null,
  };
}

export function normalizeAgentSnapshot(snapshot: AgentSnapshotPayload, serverId: string) {
  const createdAt = new Date(snapshot.createdAt);
  const updatedAt = new Date(snapshot.updatedAt);
  const lastUserMessageAt = snapshot.lastUserMessageAt
    ? new Date(snapshot.lastUserMessageAt)
    : null;
  const attentionTimestamp = snapshot.attentionTimestamp
    ? new Date(snapshot.attentionTimestamp)
    : null;
  const archivedAt = snapshot.archivedAt ? new Date(snapshot.archivedAt) : null;
  const parentAgentId = getParentAgentIdFromLabels(snapshot.labels);
  // COMPAT(agentTurnIdentity): added in v0.2.6, remove after 2027-01-31 once daemon floor >= v0.2.6.
  // Old daemons expose only status. Normalize that legacy signal once so the rest
  // of the app consumes one activity shape.
  const activeTurn = normalizeActiveTurn(snapshot, lastUserMessageAt);

  return {
    serverId,
    id: snapshot.id,
    provider: snapshot.provider,
    status: snapshot.status,
    activeTurn,
    createdAt,
    updatedAt,
    lastUserMessageAt,
    lastActivityAt: updatedAt,
    capabilities: snapshot.capabilities,
    currentModeId: snapshot.currentModeId,
    availableModes: snapshot.availableModes ?? [],
    pendingPermissions: snapshot.pendingPermissions ?? [],
    persistence: snapshot.persistence ?? null,
    runtimeInfo: snapshot.runtimeInfo,
    lastUsage: snapshot.lastUsage,
    usageTotals: snapshot.usageTotals,
    lastUsageAt: snapshot.lastUsageAt ? new Date(snapshot.lastUsageAt) : null,
    lastError: snapshot.lastError ?? null,
    title: displayQuotedTitle(snapshot.title ?? null),
    cwd: snapshot.cwd,
    workspaceId: snapshot.workspaceId,
    model: snapshot.model ?? null,
    features: snapshot.features,
    thinkingOptionId: snapshot.thinkingOptionId ?? null,
    // Deliberately not coalesced: `undefined` means "the provider's active
    // account", which is distinct from the explicit `null` Default pick.
    providerAccountId: snapshot.providerAccountId,
    requiresAttention: snapshot.requiresAttention ?? false,
    attentionReason: snapshot.attentionReason ?? null,
    attentionTimestamp,
    autoResume: snapshot.autoResume
      ? {
          resumeAt: new Date(snapshot.autoResume.resumeAt),
          resetsAt: snapshot.autoResume.resetsAt ? new Date(snapshot.autoResume.resetsAt) : null,
          detectedAt: new Date(snapshot.autoResume.detectedAt),
        }
      : null,
    // COMPAT(sessionNotices): older daemons omit the field.
    sessionNotices: snapshot.sessionNotices ?? [],
    archivedAt,
    parentAgentId,
    labels: snapshot.labels,
  };
}
