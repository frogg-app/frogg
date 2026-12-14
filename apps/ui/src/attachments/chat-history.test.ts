import { describe, expect, it } from "vitest";
import type { AgentAttachment } from "@frogg/protocol/messages";
import {
  isChatHistoryComposerAttachment,
  isChatHistoryTextAttachment,
  withoutChatHistoryTextAttachments,
} from "./chat-history";

const chatHistory: AgentAttachment = {
  type: "text",
  mimeType: "text/plain",
  contextKind: "chat_history",
  title: "Chat history",
  text: "Previous chat.",
};
const note: AgentAttachment = {
  type: "text",
  mimeType: "text/plain",
  title: "Notes",
  text: "Keep this.",
};

describe("chat history attachments", () => {
  it("drops fork context from the attachments a user message renders", () => {
    expect(isChatHistoryTextAttachment(chatHistory)).toBe(true);
    expect(isChatHistoryTextAttachment(note)).toBe(false);
    expect(withoutChatHistoryTextAttachments([chatHistory, note])).toEqual([note]);
  });

  it("hides only the composer fork context pill", () => {
    expect(
      isChatHistoryComposerAttachment({
        kind: "chat_history",
        id: "chat_history:draft-1",
        attachment: chatHistory,
        source: { serverId: "local", agentId: "agent-1" },
      }),
    ).toBe(true);
    expect(isChatHistoryComposerAttachment({ kind: "browser_element" })).toBe(false);
    expect(isChatHistoryComposerAttachment(null)).toBe(false);
  });
});
