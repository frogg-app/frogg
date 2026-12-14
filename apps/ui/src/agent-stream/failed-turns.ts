import type { StreamItem } from "@/types/stream";

export interface FailedUserTurn {
  /**
   * The provider never acknowledged the prompt, so it has no record of it: the prompt can
   * be dismissed from the timeline, at any position, without touching the conversation.
   */
  unrecorded: boolean;
  /** Rewinding deletes the prompt and everything after it, so only a trailing run of
   * failed prompts can be rewound away; earlier recorded failures just render. */
  retractable: boolean;
}

/**
 * Prompts whose turn failed without any reply, keyed by the user message's stream id.
 * A prompt counts as failed when every assistant message before the next prompt is a
 * failure report — one real reply means the turn produced something worth keeping.
 */
export function computeFailedUserTurns(items: readonly StreamItem[]): Map<string, FailedUserTurn> {
  const map = new Map<string, FailedUserTurn>();
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    if (item?.kind !== "user_message") continue;
    const turn = summarizeTurn(items, i + 1);
    if (turn.sawFailure && !turn.sawReply) {
      map.set(item.id, { unrecorded: turn.unrecorded, retractable: false });
    }
  }
  let trailing = true;
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const item = items[i];
    if (item?.kind !== "user_message") continue;
    const turn = map.get(item.id);
    if (!turn) {
      trailing = false;
    } else if (trailing) {
      map.set(item.id, { ...turn, retractable: true });
    }
  }
  return map;
}

function summarizeTurn(items: readonly StreamItem[], start: number) {
  let sawFailure = false;
  let sawReply = false;
  let unrecorded = true;
  for (let j = start; j < items.length; j += 1) {
    const next = items[j];
    if (next?.kind === "user_message") break;
    if (next?.kind !== "assistant_message") continue;
    if (!next.failure) {
      sawReply = true;
      continue;
    }
    sawFailure = true;
    if (!next.failure.unrecorded) unrecorded = false;
  }
  return { sawFailure, sawReply, unrecorded };
}
