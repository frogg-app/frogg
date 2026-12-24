import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";
import { describe, expect, test } from "vitest";

import { ClaudeBackgroundTasks } from "./background-tasks.js";

function tracker() {
  const counts: number[] = [];
  const tasks = new ClaudeBackgroundTasks((count) => counts.push(count));
  const observe = (frame: Record<string, unknown>) =>
    tasks.observe({ type: "system", ...frame } as unknown as SDKMessage);
  return { counts, tasks, observe };
}

describe("ClaudeBackgroundTasks", () => {
  test("follows the full list, whatever the frames about each task say", () => {
    const { counts, observe } = tracker();
    const list = (...tasks: Array<[string, string]>) =>
      observe({
        subtype: "background_tasks_changed",
        tasks: tasks.map(([task_id, task_type]) => ({ task_id, task_type, description: "d" })),
      });
    list(["b1", "local_bash"], ["m1", "monitor"], ["t1", "local_agent"]);
    observe({
      subtype: "task_started",
      task_id: "b2",
      task_type: "local_bash",
      is_backgrounded: true,
    });
    expect(counts).toEqual([2]);
    // Housekeeping is announced after the list that has it.
    list(["b1", "local_bash"], ["h1", "local_bash"]);
    observe({
      subtype: "task_started",
      task_id: "h1",
      task_type: "local_bash",
      skip_transcript: true,
    });
    list();
    expect(counts).toEqual([2, 1, 0]);
  });

  test("counts one by one for a CLI that sends no list", () => {
    const { counts, tasks, observe } = tracker();
    observe({ subtype: "task_started", task_id: "b1", task_type: "local_bash" });
    observe({ subtype: "task_started", task_id: "t1", task_type: "local_agent" });
    observe({ subtype: "task_updated", task_id: "t1", patch: { is_backgrounded: true } });
    expect(counts).toEqual([]);
    observe({ subtype: "task_updated", task_id: "b1", patch: { is_backgrounded: true } });
    observe({
      subtype: "task_started",
      task_id: "b2",
      task_type: "local_bash",
      is_backgrounded: true,
    });
    observe({ subtype: "task_notification", task_id: "b1", status: "completed" });
    expect(counts).toEqual([1, 2, 1]);
    tasks.reset();
    expect(counts).toEqual([1, 2, 1, 0]);
  });
});
