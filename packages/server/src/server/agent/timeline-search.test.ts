import { describe, expect, it } from "vitest";
import type { AgentTimelineRow } from "./agent-timeline-store-types.js";
import { searchTimelineRows } from "./timeline-search.js";

const row = (seq: number, item: AgentTimelineRow["item"]): AgentTimelineRow => ({
  seq,
  timestamp: "2026-01-01T00:00:00.000Z",
  item,
});

const toolCall = (seq: number, name: string, text: string): AgentTimelineRow =>
  row(seq, {
    type: "tool_call",
    callId: `call-${seq}`,
    name,
    status: "completed",
    error: null,
    detail: { type: "plain_text", label: "Message from acme-6d", text },
  });

describe("searchTimelineRows", () => {
  it("finds prompts and replies case-insensitively, counting every occurrence", () => {
    const result = searchTimelineRows(
      "epoch-1",
      [
        row(1, { type: "user_message", text: "Fix the Parser" }),
        row(2, { type: "assistant_message", text: "parser fixed; the parser tests pass" }),
        row(3, { type: "user_message", text: "thanks" }),
      ],
      "PARSER",
    );

    expect(result).toEqual({
      epoch: "epoch-1",
      matches: [
        { seqStart: 1, seqEnd: 1, occurrences: 1 },
        { seqStart: 2, seqEnd: 2, occurrences: 2 },
      ],
    });
  });

  it("matches a phrase split across streamed assistant chunks, as one entry", () => {
    const result = searchTimelineRows(
      "epoch-1",
      [
        row(1, { type: "user_message", text: "go" }),
        row(2, { type: "assistant_message", text: "the quick br" }),
        row(3, { type: "assistant_message", text: "own fox" }),
      ],
      "brown fox",
    );

    expect(result.matches).toEqual([{ seqStart: 2, seqEnd: 3, occurrences: 1 }]);
  });

  it("searches messages from other sessions but not collapsed reasoning or tool output", () => {
    const result = searchTimelineRows(
      "epoch-1",
      [
        row(1, { type: "reasoning", text: "check the build first" }),
        toolCall(2, "peer_message", "Check the build."),
        toolCall(3, "task_notification", "build done"),
      ],
      "build",
    );

    expect(result.matches).toEqual([{ seqStart: 2, seqEnd: 2, occurrences: 1 }]);
  });

  it("refuses an empty query instead of answering that nothing matched", () => {
    expect(() => searchTimelineRows("epoch-1", [], "  ")).toThrow("Search query is empty");
  });
});
