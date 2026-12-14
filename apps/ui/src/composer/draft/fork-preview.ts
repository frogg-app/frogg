import { isChatHistoryComposerAttachment } from "@/attachments/chat-history";
import type { ChatHistoryContextAttachment } from "@/attachments/types";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import type { StreamItem, TimelinePosition } from "@/types/stream";

/**
 * Identifies the source turn of a fork: the daemon seeds the new agent's
 * timeline with the source agent's rows up to this boundary.
 */
export type ForkSource = NonNullable<Parameters<DaemonClient["createAgent"]>[0]["forkSource"]>;

export function findChatHistoryAttachment(
  attachments: readonly unknown[] | null | undefined,
): ChatHistoryContextAttachment | null {
  return attachments?.find(isChatHistoryComposerAttachment) ?? null;
}

export function buildForkSource(attachment: ChatHistoryContextAttachment): ForkSource {
  const { agentId, boundaryMessageId, boundaryCursor } = attachment.source;
  return {
    agentId,
    ...(boundaryMessageId ? { boundaryMessageId } : {}),
    ...(boundaryCursor ? { boundaryCursor } : {}),
  };
}

/** `forkSource` request fields, present only when the daemon can seed the timeline. */
export function resolveForkSourceRequest(input: {
  attachment: ChatHistoryContextAttachment | null;
  supportsTimelineSeed: boolean;
}): { forkSource: ForkSource } | Record<string, never> {
  if (!input.attachment || !input.supportsTimelineSeed) {
    return {};
  }
  return { forkSource: buildForkSource(input.attachment) };
}

function itemMessageId(item: StreamItem): string | undefined {
  return "messageId" in item ? item.messageId : undefined;
}

function itemCursor(item: StreamItem): TimelinePosition | undefined {
  return "timelineCursor" in item ? item.timelineCursor : undefined;
}

function trimByCursor(
  items: readonly StreamItem[],
  boundary: TimelinePosition,
): StreamItem[] | null {
  let matched = false;
  for (let index = 0; index < items.length; index += 1) {
    const cursor = itemCursor(items[index]);
    if (!cursor || cursor.epoch !== boundary.epoch) {
      continue;
    }
    if (cursor.seq > boundary.seq) {
      return matched ? items.slice(0, index) : null;
    }
    matched = true;
  }
  return matched ? [...items] : null;
}

function trimByMessageId(items: readonly StreamItem[], messageId: string): StreamItem[] | null {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    if (itemMessageId(items[index]) === messageId) {
      return items.slice(0, index + 1);
    }
  }
  return null;
}

/**
 * The source agent's stream items a fork carries over, ending at the fork
 * boundary. Returns null when the boundary is not among the loaded items, so
 * callers fall back rather than show a misleading partial history.
 */
export function trimStreamItemsToForkBoundary(
  items: readonly StreamItem[],
  source: Pick<ChatHistoryContextAttachment["source"], "boundaryCursor" | "boundaryMessageId">,
): StreamItem[] | null {
  if (items.length === 0) {
    return null;
  }
  if (source.boundaryCursor) {
    const trimmed = trimByCursor(items, source.boundaryCursor);
    if (trimmed) {
      return trimmed;
    }
  }
  if (source.boundaryMessageId) {
    return trimByMessageId(items, source.boundaryMessageId);
  }
  return source.boundaryCursor ? null : [...items];
}
