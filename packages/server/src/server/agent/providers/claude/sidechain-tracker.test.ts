import { describe, expect, it } from "vitest";
import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";

import { ClaudeSidechainTracker } from "./sidechain-tracker.js";

describe("ClaudeSidechainTracker", () => {
  it("uses Claude's native agent name for the provider subagent title", () => {
    const tracker = new ClaudeSidechainTracker({
      getToolInput: () => ({
        name: "repo_researcher",
        subagent_type: "Explore",
        description: "Inspect the repository",
      }),
    });

    const events = tracker.handleMessage(
      {
        type: "assistant",
        parent_tool_use_id: "task-1",
        message: { content: [] },
      } as unknown as SDKMessage,
      "task-1",
    );

    expect(events[0]).toEqual({
      type: "provider_subagent",
      provider: "claude",
      event: {
        type: "upsert",
        id: "task-1",
        title: "repo_researcher",
        description: "Inspect the repository",
        status: "running",
        toolCallId: "task-1",
      },
    });
  });

  describe("at the end of the parent's turn", () => {
    function startChildToolCall(tracker: ClaudeSidechainTracker, taskId: string): void {
      tracker.handleMessage(
        {
          type: "assistant",
          parent_tool_use_id: taskId,
          message: {
            content: [{ type: "tool_use", id: `${taskId}-bash`, name: "Bash", input: {} }],
          },
        } as unknown as SDKMessage,
        taskId,
      );
    }

    function completeChildToolCall(tracker: ClaudeSidechainTracker, taskId: string) {
      return tracker
        .handleMessage(
          {
            type: "user",
            parent_tool_use_id: taskId,
            message: {
              content: [{ type: "tool_result", tool_use_id: `${taskId}-bash`, content: "ok" }],
            },
          } as unknown as SDKMessage,
          taskId,
        )
        .flatMap((event) =>
          event.type === "provider_subagent" && event.event.type === "timeline"
            ? [event.event.item]
            : [],
        );
    }

    function createTracker(): ClaudeSidechainTracker {
      return new ClaudeSidechainTracker({
        getToolInput: () => null,
        isDescriptorOwnedElsewhere: () => true,
        outlivesTurn: (id) => id === "background",
      });
    }

    it("keeps a backgrounded child's in-flight tool calls when the turn completes", () => {
      const tracker = createTracker();
      startChildToolCall(tracker, "background");
      startChildToolCall(tracker, "foreground");

      tracker.finishAll("completed");

      expect(completeChildToolCall(tracker, "background")).toEqual([
        expect.objectContaining({ callId: "background-bash", status: "completed" }),
      ]);
      expect(completeChildToolCall(tracker, "foreground")).toEqual([]);
    });

    it("keeps a backgrounded child's in-flight tool calls when the turn is interrupted", () => {
      const tracker = createTracker();
      startChildToolCall(tracker, "background");
      startChildToolCall(tracker, "foreground");

      tracker.clearTurn();

      expect(completeChildToolCall(tracker, "background")).toEqual([
        expect.objectContaining({ callId: "background-bash", status: "completed" }),
      ]);
      expect(completeChildToolCall(tracker, "foreground")).toEqual([]);
    });
  });
});
