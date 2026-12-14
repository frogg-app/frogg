import { describe, expect, it } from "vitest";
import { formatAgentMessageEnvelope } from "@frogg/protocol/agent-message-envelope";
import type { AgentTimelineRow } from "./agent-timeline-store-types.js";
import { buildTimelinePromptIndex } from "./timeline-prompt-index.js";

describe("buildTimelinePromptIndex", () => {
  it("indexes every canonical user prompt with a stable timeline position", () => {
    const rows: AgentTimelineRow[] = [
      {
        seq: 3,
        timestamp: "2026-01-01T00:00:00.000Z",
        item: { type: "user_message", text: "  First\n\n   prompt  " },
      },
      {
        seq: 4,
        timestamp: "2026-01-01T00:00:01.000Z",
        item: { type: "assistant_message", text: "response" },
      },
      {
        seq: 8,
        timestamp: "2026-01-01T00:00:02.000Z",
        item: { type: "user_message", text: "Second prompt" },
      },
    ];

    expect(buildTimelinePromptIndex("epoch-1", rows)).toEqual({
      epoch: "epoch-1",
      prompts: [
        { seq: 3, timestamp: "2026-01-01T00:00:00.000Z", preview: "First prompt" },
        { seq: 8, timestamp: "2026-01-01T00:00:02.000Z", preview: "Second prompt" },
      ],
    });
  });

  it("bounds previews without indexing assistant rows", () => {
    const rows: AgentTimelineRow[] = [
      {
        seq: 1,
        timestamp: "2026-01-01T00:00:00.000Z",
        item: { type: "user_message", text: "x".repeat(200) },
      },
      {
        seq: 2,
        timestamp: "2026-01-01T00:00:01.000Z",
        item: { type: "assistant_message", text: "ignored" },
      },
    ];

    const result = buildTimelinePromptIndex("epoch-1", rows);

    expect(result.prompts).toHaveLength(1);
    expect(result.prompts[0]?.preview).toHaveLength(120);
    expect(result.prompts[0]?.preview.endsWith("…")).toBe(true);
  });

  it("indexes a message from another session, but not other tool calls", () => {
    const toolCall = (seq: number, name: string): AgentTimelineRow => ({
      seq,
      timestamp: "2026-01-01T00:00:00.000Z",
      item: {
        type: "tool_call",
        callId: `call-${seq}`,
        name,
        status: "completed",
        error: null,
        detail: { type: "plain_text", label: "Message from acme-6d", text: "Check the build." },
      },
    });

    const result = buildTimelinePromptIndex("epoch-1", [
      toolCall(1, "peer_message"),
      toolCall(2, "task_notification"),
    ]);

    expect(result.prompts).toEqual([
      {
        seq: 1,
        timestamp: "2026-01-01T00:00:00.000Z",
        preview: "Message from acme-6d: Check the build.",
      },
    ]);
  });

  it("labels a message from another agent by its sender, not as the user's", () => {
    const text = formatAgentMessageEnvelope({
      sender: { agentId: "5a1d0933-a26f-43ff-bcda-9662f82262fc", title: "Orchestrator" },
      body: "Status?",
      cliName: "acme",
    });

    const result = buildTimelinePromptIndex("epoch-1", [
      { seq: 1, timestamp: "2026-01-01T00:00:00.000Z", item: { type: "user_message", text } },
    ]);

    expect(result.prompts[0]?.preview).toBe("Message from Orchestrator (5a1d093): Status?");
  });
});
