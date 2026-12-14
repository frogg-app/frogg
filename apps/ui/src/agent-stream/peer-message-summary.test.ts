import { describe, expect, it } from "vitest";
import { AGENT_MESSAGE_PREFACE } from "@frogg/protocol/agent-message-envelope";
import { toSessionId } from "@frogg/protocol/session-id";
import { readPeerMessageSender, summarizePeerMessage } from "./peer-message-summary";

describe("summarizePeerMessage", () => {
  it("returns a single short sentence unchanged", () => {
    expect(summarizePeerMessage("Build is green.")).toBe("Build is green.");
  });

  it("keeps the first sentence and marks the rest as dropped", () => {
    expect(summarizePeerMessage("Build is green. I also fixed the lint errors.")).toBe(
      "Build is green…",
    );
  });

  it("stops at the first line break", () => {
    expect(summarizePeerMessage("Status update\n\n- one\n- two")).toBe("Status update…");
  });

  it("does not split on dots inside words or versions", () => {
    expect(summarizePeerMessage("Bumped to v1.2.3 in package.json")).toBe(
      "Bumped to v1.2.3 in package.json",
    );
  });

  it("cuts a long sentence at a word boundary with an ellipsis", () => {
    const body = `${"word ".repeat(60)}end.`;
    expect(summarizePeerMessage(body, 40)).toBe(`${"word ".repeat(8).trim()}…`);
  });

  it("hard-cuts a long run with no spaces", () => {
    expect(summarizePeerMessage("x".repeat(50), 10)).toBe(`${"x".repeat(10)}…`);
  });

  it("skips the envelope preface", () => {
    expect(summarizePeerMessage(`${AGENT_MESSAGE_PREFACE}\n\nPlease rebase.`)).toBe(
      "Please rebase.",
    );
  });

  it("handles CJK sentence ends and empty bodies", () => {
    expect(summarizePeerMessage("完了しました。次へ進みます。")).toBe("完了しました。…");
    expect(summarizePeerMessage("   ")).toBe("");
  });
});

describe("readPeerMessageSender", () => {
  it("derives the session ID from a daemon envelope's agent ID", () => {
    const agentId = "6116741a-0000-4000-8000-000000000000";
    expect(readPeerMessageSender({ fromAgentId: agentId, fromTitle: "Fix login" })).toEqual({
      sessionId: toSessionId(agentId),
      title: "Fix login",
    });
  });

  it("uses Claude's from-session and from-name", () => {
    expect(readPeerMessageSender({ fromSession: "s_A6G9QZBV", from: "reviewer" })).toEqual({
      sessionId: "s_A6G9QZBV",
      title: "reviewer",
    });
  });

  it("returns nulls when the sender is unknown", () => {
    expect(readPeerMessageSender(undefined)).toEqual({ sessionId: null, title: null });
  });
});
