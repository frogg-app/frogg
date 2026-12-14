import type { SessionReadMode } from "@/hooks/use-settings/storage";
import type { Agent } from "@/stores/session-store";

interface ShouldClearAgentAttentionInput {
  agentId: string | null | undefined;
  isConnected: boolean;
  requiresAttention: boolean | null | undefined;
  attentionReason?: "finished" | "error" | "permission" | null | undefined;
}

const ATTENTION_REASON_PRIORITY = {
  permission: 0,
  error: 1,
  finished: 2,
} as const;

function getAttentionPriority(reason: Agent["attentionReason"]): number | null {
  if (!reason) {
    return null;
  }
  return ATTENTION_REASON_PRIORITY[reason];
}

export function pickAttentionAgent(agents: Agent[]): string | null {
  let selectedAgentId: string | null = null;
  let selectedPriority = Number.POSITIVE_INFINITY;
  let selectedTimestamp = Number.POSITIVE_INFINITY;

  for (const agent of agents) {
    if (agent.requiresAttention !== true) {
      continue;
    }

    if (agent.parentAgentId) {
      continue;
    }

    const priority = getAttentionPriority(agent.attentionReason);
    if (priority === null) {
      continue;
    }

    const timestamp = agent.attentionTimestamp?.getTime() ?? Number.POSITIVE_INFINITY;
    const isHigherPriority = priority < selectedPriority;
    const isOlderAtSamePriority = priority === selectedPriority && timestamp < selectedTimestamp;
    if (isHigherPriority || isOlderAtSamePriority) {
      selectedAgentId = agent.id;
      selectedPriority = priority;
      selectedTimestamp = timestamp;
    }
  }

  return selectedAgentId;
}

export function shouldClearAgentAttention(input: ShouldClearAgentAttentionInput): boolean {
  const agentId = input.agentId?.trim();
  if (!agentId) {
    return false;
  }
  if (!input.isConnected) {
    return false;
  }
  if (!input.requiresAttention) {
    return false;
  }
  if (input.attentionReason === "permission") {
    return false;
  }
  return true;
}

interface ResolveAutoReadDelayInput {
  mode: SessionReadMode;
  delaySeconds: number;
  isActivelyViewed: boolean;
  /** The agent was marked unread while open, so viewing it must not undo that. */
  isUnreadHeld: boolean;
}

/**
 * How long from now until viewing an agent marks it read, or null when viewing it never will:
 * manual mode, the agent out of view, or a mark-as-unread made while it was in view.
 */
export function resolveAutoReadDelayMs(input: ResolveAutoReadDelayInput): number | null {
  if (input.mode !== "automatic" || !input.isActivelyViewed || input.isUnreadHeld) {
    return null;
  }
  return Math.max(0, input.delaySeconds) * 1000;
}

type ReadStateAgent = Pick<
  Agent,
  | "id"
  | "status"
  | "requiresAttention"
  | "attentionReason"
  | "pendingPermissions"
  | "archivedAt"
  | "parentAgentId"
  | "workspaceId"
  | "lastActivityAt"
>;

/** Whether the user can mark this agent read: it is waiting for review, not for an answer. */
export function canMarkAgentRead(agent: ReadStateAgent): boolean {
  return (
    agent.requiresAttention === true &&
    agent.attentionReason !== "permission" &&
    agent.pendingPermissions.length === 0
  );
}

/**
 * Whether the user can put this agent back into "ready to review". Only a settled agent has a
 * read state to restore; a running, failed or archived one shows something else.
 */
export function canMarkAgentUnread(agent: ReadStateAgent): boolean {
  return (
    agent.requiresAttention !== true &&
    !agent.archivedAt &&
    (agent.status === "idle" || agent.status === "closed")
  );
}

/**
 * The agent a session's "mark as unread" applies to: the session's most recently active
 * top-level agent, the one whose state its row's dot shows.
 */
export function pickWorkspaceUnreadAgentId(
  agents: Iterable<ReadStateAgent>,
  workspaceId: string,
): string | null {
  const inWorkspace = [...agents].filter((agent) => agent.workspaceId === workspaceId);
  const inWorkspaceIds = new Set(inWorkspace.map((agent) => agent.id));
  let selected: ReadStateAgent | null = null;
  for (const agent of inWorkspace) {
    const isWorkspaceRoot = !agent.parentAgentId || !inWorkspaceIds.has(agent.parentAgentId);
    if (!isWorkspaceRoot || !canMarkAgentUnread(agent)) {
      continue;
    }
    if (!selected || agent.lastActivityAt.getTime() > selected.lastActivityAt.getTime()) {
      selected = agent;
    }
  }
  return selected?.id ?? null;
}
