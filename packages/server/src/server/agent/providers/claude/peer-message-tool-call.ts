import { createHash } from "node:crypto";

import type { AgentTimelineItem } from "../../agent-sdk-types.js";

type PeerMessageToolCallItem = Extract<AgentTimelineItem, { type: "tool_call" }>;

const CROSS_SESSION_MESSAGE_PATTERN =
  /<cross-session-message\b([^>]*)>\s*([\s\S]*?)\s*<\/cross-session-message>/i;
const FROM_NAME_PATTERN = /\bfrom-name="([^"]*)"/i;
const FROM_PATTERN = /\bfrom="([^"]*)"/i;
const FROM_SESSION_PATTERN = /\bfrom-session="(s_[0-9A-Za-z]+)"/i;

function readUserText(content: unknown): string | null {
  if (typeof content === "string") {
    return content;
  }
  if (!Array.isArray(content)) {
    return null;
  }
  const parts = content.flatMap((block) =>
    block && typeof block === "object" && typeof (block as { text?: unknown }).text === "string"
      ? [(block as { text: string }).text]
      : [],
  );
  return parts.length > 0 ? parts.join("\n\n") : null;
}

/**
 * Claude Code delivers a message from another Claude session as a meta user
 * record wrapped in `<cross-session-message>`. Meta records are hidden, but this
 * one starts a new piece of work, so it is surfaced as a row: the reply above it
 * then keeps its own footer (copy, branch, clean cut).
 */
export function mapPeerMessageUserContentToToolCall(input: {
  content: unknown;
  messageId?: string | null;
}): PeerMessageToolCallItem | null {
  const text = readUserText(input.content);
  const match = text?.match(CROSS_SESSION_MESSAGE_PATTERN);
  if (!match) {
    return null;
  }
  const attributes = match[1] ?? "";
  const body = match[2]?.trim() ?? "";
  const sender =
    attributes.match(FROM_NAME_PATTERN)?.[1]?.trim() ||
    attributes.match(FROM_PATTERN)?.[1]?.trim() ||
    null;
  const fromSession = attributes.match(FROM_SESSION_PATTERN)?.[1]?.trim() || null;
  const idSource = input.messageId ?? createHash("sha1").update(match[0]).digest("hex");

  return {
    type: "tool_call",
    callId: `peer_message_${idSource}`,
    name: "peer_message",
    detail: {
      type: "plain_text",
      label: sender ? `Message from ${sender}` : "Message from another session",
      icon: "bot",
      ...(body ? { text: body } : {}),
    },
    metadata: {
      synthetic: true,
      source: "claude_cross_session_message",
      ...(sender ? { from: sender } : {}),
      // The sender's `s_…` ID, which the client shows as a session link.
      ...(fromSession ? { fromSession } : {}),
    },
    status: "completed",
    error: null,
  };
}
