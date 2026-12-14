import { AGENT_MESSAGE_PREFACE } from "@frogg/protocol/agent-message-envelope";
import { toSessionId } from "@frogg/protocol/session-id";

export const PEER_MESSAGE_SUMMARY_MAX_LENGTH = 140;

const ELLIPSIS = "…";
// A sentence ends at . ! ? followed by whitespace or the end of the line, or at a CJK full stop.
const SENTENCE_END = /[.!?](?=\s|$)|[。！？]/u;

function collapseWhitespace(text: string): string {
  return text.replace(/\s+/gu, " ").trim();
}

/**
 * The collapsed one-line preview of a peer message: its first sentence (or first line), with
 * whitespace collapsed, cut at a word boundary to `maxLength` and marked with an ellipsis when
 * anything was dropped. The envelope preface is framing, not message, so it is skipped.
 */
export function summarizePeerMessage(
  body: string,
  maxLength: number = PEER_MESSAGE_SUMMARY_MAX_LENGTH,
): string {
  let text = body.trim();
  if (text.startsWith(AGENT_MESSAGE_PREFACE)) {
    text = text.slice(AGENT_MESSAGE_PREFACE.length).trim();
  }
  if (!text) {
    return "";
  }
  const firstLine = text.split("\n")[0] ?? text;
  const sentenceEnd = firstLine.search(SENTENCE_END);
  const sentence = collapseWhitespace(
    sentenceEnd >= 0 ? firstLine.slice(0, sentenceEnd + 1) : firstLine,
  );
  const droppedRest = sentence.length < collapseWhitespace(text).length;

  if (sentence.length <= maxLength) {
    return droppedRest ? `${sentence.replace(/[.,;:]$/u, "")}${ELLIPSIS}` : sentence;
  }
  const hardCut = sentence.slice(0, maxLength);
  const lastSpace = hardCut.lastIndexOf(" ");
  const cut = lastSpace > maxLength * 0.6 ? hardCut.slice(0, lastSpace) : hardCut;
  return `${cut.replace(/[\s.,;:]+$/u, "")}${ELLIPSIS}`;
}

export interface PeerMessageSender {
  /** The sender's `s_…` session ID, or null when the message did not say who sent it. */
  sessionId: string | null;
  /** The sender's title or harness name; display only. */
  title: string | null;
}

function readString(metadata: Record<string, unknown> | undefined, key: string): string | null {
  const value = metadata?.[key];
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

/**
 * Who sent a `peer_message` row. Daemon envelopes carry the sender's agent ID and title;
 * Claude's own cross-session messages carry `from-session` and `from-name` (mapped to
 * `fromSession` and `from`).
 */
export function readPeerMessageSender(
  metadata: Record<string, unknown> | undefined,
): PeerMessageSender {
  const agentId = readString(metadata, "fromAgentId");
  const sessionId = readString(metadata, "fromSession") ?? (agentId ? toSessionId(agentId) : null);
  const title = readString(metadata, "fromTitle") ?? readString(metadata, "from");
  return { sessionId, title: title && title !== sessionId ? title : null };
}
