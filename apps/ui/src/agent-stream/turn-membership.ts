import type { StreamItem } from "@/types/stream";

/**
 * Canonical turn IDs take precedence. Timelines without them retain the legacy
 * user-message boundary rule so old daemons and persisted rows need no rewrite.
 */
export function continuesTurn(previous: StreamItem | null, next: StreamItem | null): boolean {
  if (!previous || !next) return false;
  if (isCleanCut(next)) return false;
  if (previous.turnId !== undefined && next.turnId !== undefined) {
    return previous.turnId === next.turnId;
  }
  return next.kind !== "user_message";
}

/**
 * A visible response can span multiple canonical turns when their prompts are
 * system-injected and therefore absent from the Frogg timeline. A background
 * task notification that opens a new turn is a prompt in its own right, so the
 * reply above it keeps its own footer (copy, branch, clean cut).
 */
export function continuesResponse(previous: StreamItem | null, next: StreamItem | null): boolean {
  if (!previous || !next) return false;
  // A message from another session is always a new prompt. Replayed history
  // has no turn IDs, so only an explicit shared turn keeps it in the response.
  if (isAgentToolNamed(next, "peer_message")) {
    return previous.turnId !== undefined && previous.turnId === next.turnId;
  }
  if (continuesTurn(previous, next)) return true;
  return (
    next.kind !== "user_message" &&
    !isCleanCut(next) &&
    !isAgentToolNamed(next, "task_notification")
  );
}

function isAgentToolNamed(item: StreamItem, name: string): boolean {
  return (
    item.kind === "tool_call" && item.payload.source === "agent" && item.payload.data.name === name
  );
}

/**
 * COMPAT(agentCleanCut): added in v1.6.2. A clean cut ends the conversation
 * above it, so it never belongs to the turn before it: that turn's footer stays
 * above the line.
 */
function isCleanCut(item: StreamItem): boolean {
  return item.kind === "compaction" && item.cleanCut !== undefined;
}

export function isTurnBoundary(previous: StreamItem | null, next: StreamItem | null): boolean {
  return previous !== null && next !== null && !continuesTurn(previous, next);
}

export function isResponseBoundary(previous: StreamItem | null, next: StreamItem | null): boolean {
  return previous !== null && next !== null && !continuesResponse(previous, next);
}

/** Whether `item` begins a new chronological turn after `previous`. */
export function startsNewTurn(item: StreamItem, previous: StreamItem | null): boolean {
  return previous === null || isTurnBoundary(previous, item);
}

export function belongsToTurn(item: StreamItem, turnId: string | null): boolean {
  return turnId !== null && item.turnId === turnId;
}
