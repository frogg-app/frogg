import {
  describeAgentMessageSender,
  parseAgentMessageEnvelope,
} from "@frogg/protocol/agent-message-envelope";

import type { AgentTimelineRow } from "./agent-timeline-store-types.js";

const PROMPT_PREVIEW_MAX_LENGTH = 120;

export interface TimelinePromptIndexEntry {
  seq: number;
  timestamp: string;
  preview: string;
}

export interface TimelinePromptIndex {
  epoch: string;
  prompts: TimelinePromptIndexEntry[];
}

function promptPreview(text: string): string {
  const collapsed = text.replace(/\s+/g, " ").trim();
  if (collapsed.length <= PROMPT_PREVIEW_MAX_LENGTH) {
    return collapsed;
  }
  return `${collapsed.slice(0, PROMPT_PREVIEW_MAX_LENGTH - 1)}…`;
}

/**
 * The text that opened a turn: a user prompt, a message from another agent
 * (agent-message-envelope.ts), or a message from another session (`peer_message`, see
 * providers/claude/peer-message-tool-call.ts).
 */
function promptText(item: AgentTimelineRow["item"]): string | null {
  if (item.type === "user_message") {
    const agentMessage = parseAgentMessageEnvelope(item.text);
    return agentMessage
      ? `${describeAgentMessageSender(agentMessage.sender)}: ${agentMessage.body}`
      : item.text;
  }
  if (
    item.type === "tool_call" &&
    item.name === "peer_message" &&
    item.detail.type === "plain_text"
  ) {
    const parts = [item.detail.label, item.detail.text].filter(Boolean);
    return parts.length > 0 ? parts.join(": ") : null;
  }
  return null;
}

export function buildTimelinePromptIndex(
  epoch: string,
  rows: readonly AgentTimelineRow[],
): TimelinePromptIndex {
  return {
    epoch,
    prompts: rows.flatMap((row) => {
      const text = promptText(row.item);
      return text === null
        ? []
        : [{ seq: row.seq, timestamp: row.timestamp, preview: promptPreview(text) }];
    }),
  };
}
