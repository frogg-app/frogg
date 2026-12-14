import { describe, expect, test } from "vitest";

import { BackgroundShellTracker } from "./background-shell-tracker.js";

describe("BackgroundShellTracker", () => {
  test("recognises a backgrounded Bash by tool-use id and announced task id", () => {
    const tracker = new BackgroundShellTracker();
    tracker.observeContent([
      {
        type: "tool_use",
        id: "bg",
        name: "Bash",
        input: { command: "x", run_in_background: true },
      },
      { type: "tool_use", id: "fg", name: "Bash", input: { command: "y" } },
      { type: "tool_use", id: "task", name: "Task", input: { run_in_background: true } },
    ]);
    tracker.observeContent([
      {
        type: "tool_result",
        tool_use_id: "bg",
        content: [{ type: "text", text: "Command running in background with ID: b1" }],
      },
    ]);
    expect(tracker.isBackgroundShell({ toolUseId: "bg" })).toBe(true);
    expect(tracker.isBackgroundShell({ taskId: "b1" })).toBe(true);
    expect(tracker.isBackgroundShell({ toolUseId: "fg" })).toBe(false);
    expect(tracker.isBackgroundShell({ toolUseId: "task" })).toBe(false);
    expect(tracker.isBackgroundShell({ taskId: null, toolUseId: null })).toBe(false);
  });

  test("learns live tasks from task_started local_bash only", () => {
    const tracker = new BackgroundShellTracker();
    tracker.observeTaskStarted({ task_id: "b2", task_type: "local_bash", tool_use_id: "t2" });
    tracker.observeTaskStarted({ task_id: "a3", task_type: "local_agent", tool_use_id: "t3" });
    expect(tracker.isBackgroundShell({ taskId: "b2" })).toBe(true);
    expect(tracker.isBackgroundShell({ toolUseId: "t2" })).toBe(true);
    expect(tracker.isBackgroundShell({ taskId: "a3", toolUseId: "t3" })).toBe(false);
  });
});
