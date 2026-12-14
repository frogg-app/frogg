import { useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import type { ChatHistoryContextAttachment } from "@/attachments/types";
import type { AgentScreenAgent } from "@/hooks/use-agent-screen-state-machine";
import { useSessionStore } from "@/stores/session-store";
import type { StreamItem } from "@/types/stream";
import { trimStreamItemsToForkBoundary } from "./fork-preview";

const EMPTY_STREAM_ITEMS: StreamItem[] = [];

export interface ForkPreview {
  /** Stream id the read-only preview renders under; never a real agent id. */
  streamId: string;
  context: AgentScreenAgent;
  items: StreamItem[];
}

/**
 * The forked conversation a fork draft shows before its first message: the
 * source agent's loaded timeline up to the fork boundary. Null when the draft
 * is not a fork or the source history is not loaded on this client.
 */
export function useForkPreview(
  attachment: ChatHistoryContextAttachment | null,
): ForkPreview | null {
  const serverId = attachment?.source.serverId ?? "";
  const agentId = attachment?.source.agentId ?? "";
  const { tail, head, agent } = useSessionStore(
    useShallow((state) => {
      const session = agentId ? state.sessions[serverId] : undefined;
      return {
        tail: session?.agentStreamTail.get(agentId) ?? EMPTY_STREAM_ITEMS,
        head: session?.agentStreamHead.get(agentId) ?? EMPTY_STREAM_ITEMS,
        agent: session?.agents.get(agentId) ?? session?.agentDetails.get(agentId) ?? null,
      };
    }),
  );
  const boundaryCursor = attachment?.source.boundaryCursor ?? null;
  const boundaryMessageId = attachment?.source.boundaryMessageId ?? null;

  return useMemo(() => {
    if (!attachment || !agent) {
      return null;
    }
    const items = trimStreamItemsToForkBoundary(head.length > 0 ? [...tail, ...head] : tail, {
      boundaryCursor,
      boundaryMessageId,
    });
    if (!items || items.length === 0) {
      return null;
    }
    const streamId = `fork-preview:${agentId}`;
    return {
      streamId,
      items,
      context: {
        serverId,
        id: streamId,
        provider: agent.provider,
        status: "idle",
        cwd: agent.cwd ?? "",
        workspaceId: agent.workspaceId,
        projectPlacement: agent.projectPlacement,
      },
    };
  }, [agent, agentId, attachment, boundaryCursor, boundaryMessageId, head, serverId, tail]);
}
