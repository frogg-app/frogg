// Which thread replies count as one message. A reply the agent has not answered yet is read together
// with the next one in its thread, so two messages in a row get one answer. No I/O, so it is unit-tested.

const before = (a, b) => BigInt(a) < BigInt(b);

/**
 * Ids of the replies that `replies` (one thread's new [rootId, message] pairs, oldest first) join:
 * earlier replies delivered to the same owner and still unanswered, then all but the last new one.
 * A reply with a status, or with a progress card posted for it, is already being handled and stays
 * separate, as does everything before it.
 */
export function joinedReplies(state, replies, owner) {
  if (!replies.length) return [];
  const [rootId] = replies[0];
  const fresh = replies.map(([, m]) => m.id);
  const thread = Object.entries(state.items ?? {})
    .filter(([id, v]) => v.root === rootId && id !== rootId && before(id, fresh[0]))
    .map(([id, v]) => ({ id, agentId: v.agentId }))
    .sort((a, b) => (before(a.id, b.id) ? -1 : 1));
  const handled = ({ id, agentId }) =>
    agentId !== owner ||
    !!state.asks?.[id] ||
    !!state.ledger?.[id]?.status ||
    !!state.statusOn?.[id];
  const open = thread.slice(thread.findLastIndex(handled) + 1).map((t) => t.id);
  return [...open, ...fresh.slice(0, -1)];
}

/** The line that tells the agent to read the joined replies and this one as a single message. */
export const joinNote = (ids) =>
  `(Continues ${ids.map((id) => `[reply ${id}]`).join(", ")}, not answered yet: read them as one message and give one answer.)`;
