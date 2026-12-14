import { useCallback, useMemo } from "react";
import { useToast } from "@/contexts/toast-context";
import { i18n } from "@/localisation/i18next";
import { useHostFeature } from "@/runtime/host-features";
import { useSessionStore } from "@/stores/session-store";
import {
  canMarkAgentRead,
  canMarkAgentUnread,
  pickWorkspaceUnreadAgentId,
} from "@/utils/agent-attention";
import { toErrorMessage } from "@/utils/error-messages";

/**
 * Mark as read and mark as unread, the way a mail client offers them. Each is undefined when it
 * does not apply, so a menu or shortcut can show exactly the one that does.
 */
export interface SessionReadActions {
  onMarkAsRead?: () => void;
  onMarkAsUnread?: () => void;
}

function requireClient(serverId: string) {
  const client = useSessionStore.getState().sessions[serverId]?.client;
  if (!client) {
    throw new Error(i18n.t("workspace.terminal.hostDisconnected"));
  }
  return client;
}

export async function markAgentRead(serverId: string, agentId: string): Promise<void> {
  await requireClient(serverId).clearAgentAttention(agentId);
}

export async function markWorkspaceRead(serverId: string, workspaceId: string): Promise<void> {
  await requireClient(serverId).clearWorkspaceAttention(workspaceId);
}

export async function markAgentUnread(serverId: string, agentId: string): Promise<void> {
  await requireClient(serverId).markAgentUnread(agentId);
}

function useReportingCallback(action: (() => Promise<void>) | null): (() => void) | undefined {
  const toast = useToast();
  const run = useCallback(() => {
    if (!action) {
      return;
    }
    void action().catch((error: unknown) => {
      toast.error(toErrorMessage(error));
    });
  }, [action, toast]);
  return action ? run : undefined;
}

export function useAgentReadActions({
  serverId,
  agentId,
}: {
  serverId: string;
  agentId: string;
}): SessionReadActions {
  const canMarkUnreadOnHost = useHostFeature(serverId, "agentMarkUnread");
  const readState = useSessionStore((state) => {
    const agent = state.sessions[serverId]?.agents.get(agentId);
    if (!agent) {
      return null;
    }
    if (canMarkAgentRead(agent)) {
      return "read";
    }
    return canMarkAgentUnread(agent) ? "unread" : null;
  });
  const markRead = useMemo(
    () => (readState === "read" ? () => markAgentRead(serverId, agentId) : null),
    [agentId, readState, serverId],
  );
  const markUnread = useMemo(
    () =>
      readState === "unread" && canMarkUnreadOnHost
        ? () => markAgentUnread(serverId, agentId)
        : null,
    [agentId, canMarkUnreadOnHost, readState, serverId],
  );
  const onMarkAsRead = useReportingCallback(markRead);
  const onMarkAsUnread = useReportingCallback(markUnread);
  return useMemo(() => ({ onMarkAsRead, onMarkAsUnread }), [onMarkAsRead, onMarkAsUnread]);
}

/**
 * A session row's read actions. Mark as read clears every agent in the session that is waiting
 * for review; mark as unread puts back the agent whose state the row's dot shows.
 */
export function useWorkspaceReadActions({
  serverId,
  workspaceId,
}: {
  serverId: string;
  workspaceId: string;
}): SessionReadActions {
  const canMarkUnreadOnHost = useHostFeature(serverId, "agentMarkUnread");
  const status = useSessionStore(
    (state) => state.sessions[serverId]?.workspaces.get(workspaceId)?.status ?? null,
  );
  const unreadAgentId = useSessionStore((state) => {
    const agents = state.sessions[serverId]?.agents;
    return agents ? pickWorkspaceUnreadAgentId(agents.values(), workspaceId) : null;
  });
  const markRead = useMemo(
    () =>
      status === "attention" || status === "failed"
        ? () => markWorkspaceRead(serverId, workspaceId)
        : null,
    [serverId, status, workspaceId],
  );
  const markUnread = useMemo(
    () =>
      status === "done" && canMarkUnreadOnHost && unreadAgentId
        ? () => markAgentUnread(serverId, unreadAgentId)
        : null,
    [canMarkUnreadOnHost, serverId, status, unreadAgentId],
  );
  const onMarkAsRead = useReportingCallback(markRead);
  const onMarkAsUnread = useReportingCallback(markUnread);
  return useMemo(() => ({ onMarkAsRead, onMarkAsUnread }), [onMarkAsRead, onMarkAsUnread]);
}
