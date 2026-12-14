import { useEffect, useRef } from "react";

/**
 * Hands text picked in an agent's timeline to that agent's composer. The
 * timeline and composer are siblings in the panel with no shared state for
 * this, and the request is a one-shot command rather than state, so a tiny
 * keyed event channel is enough.
 */
type QuoteReplyListener = (markdown: string) => void;

const listeners = new Map<string, Set<QuoteReplyListener>>();

function channelKey(serverId: string, agentId: string): string {
  return `${serverId}\u0000${agentId}`;
}

/** Returns false when no composer for the agent is mounted to take the quote. */
export function requestQuoteReply(serverId: string, agentId: string, markdown: string): boolean {
  const targets = listeners.get(channelKey(serverId, agentId));
  if (!targets || targets.size === 0) return false;
  for (const listener of targets) listener(markdown);
  return true;
}

export function useQuoteReplyListener(
  serverId: string,
  agentId: string | undefined,
  onQuote: QuoteReplyListener,
): void {
  const onQuoteRef = useRef(onQuote);
  onQuoteRef.current = onQuote;
  useEffect(() => {
    if (!agentId) return;
    const key = channelKey(serverId, agentId);
    const listener: QuoteReplyListener = (markdown) => onQuoteRef.current(markdown);
    const set = listeners.get(key) ?? new Set();
    set.add(listener);
    listeners.set(key, set);
    return () => {
      set.delete(listener);
      if (set.size === 0) listeners.delete(key);
    };
  }, [serverId, agentId]);
}

/**
 * Side chats: the quote is picked before the new draft tab's composer exists,
 * so it waits here until that draft has hydrated and takes it.
 */
const pendingDraftQuotes = new Map<string, string>();

export function queueDraftQuote(serverId: string, draftId: string, markdown: string): void {
  pendingDraftQuotes.set(channelKey(serverId, draftId), markdown);
}

/** Returns the queued quote once, then forgets it. */
export function takeDraftQuote(serverId: string, draftId: string): string | null {
  const key = channelKey(serverId, draftId);
  const markdown = pendingDraftQuotes.get(key) ?? null;
  pendingDraftQuotes.delete(key);
  return markdown;
}
