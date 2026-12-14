import { describe, expect, test } from "vitest";

import { mapPeerMessageUserContentToToolCall } from "./peer-message-tool-call.js";

describe("mapPeerMessageUserContentToToolCall", () => {
  test("captures the sender's session ID and name", () => {
    const item = mapPeerMessageUserContentToToolCall({
      messageId: "m1",
      content:
        '<cross-session-message from="agent:abc" from-session="s_A6G9QZBV" from-name="Fix login">\nPlease rebase.\n</cross-session-message>',
    });
    expect(item?.metadata).toEqual({
      synthetic: true,
      source: "claude_cross_session_message",
      from: "Fix login",
      fromSession: "s_A6G9QZBV",
    });
  });

  test("omits fromSession when the envelope has none", () => {
    const item = mapPeerMessageUserContentToToolCall({
      messageId: "m2",
      content: '<cross-session-message from-name="acme-6d">\nHi\n</cross-session-message>',
    });
    expect(item?.metadata).not.toHaveProperty("fromSession");
  });
});
