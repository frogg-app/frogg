import { describe, expect, test } from "vitest";

import { ClaudeLiveWorkTracker } from "./live-work-tracker.js";

const system = (subtype: string, fields: object) => ({ type: "system", subtype, ...fields });

describe("ClaudeLiveWorkTracker", () => {
  test("follows the task list and ignores start and end announcements once it has one", () => {
    const tracker = new ClaudeLiveWorkTracker();
    tracker.observeMessage(system("background_tasks_changed", { tasks: [{ task_id: "a" }] }));
    expect(tracker.hasLiveWork).toBe(true);
    tracker.observeMessage(system("background_tasks_changed", { tasks: [] }));
    tracker.observeMessage(system("task_started", { task_id: "a" }));
    expect(tracker.hasLiveWork).toBe(false);
  });

  test("ignores ambient tasks", () => {
    const tracker = new ClaudeLiveWorkTracker();
    tracker.observeMessage(
      system("background_tasks_changed", { tasks: [{ task_id: "a", ambient: true }] }),
    );
    expect(tracker.hasLiveWork).toBe(false);
  });

  test("pairs start and end announcements from releases without a task list", () => {
    const tracker = new ClaudeLiveWorkTracker();
    tracker.observeMessage(system("task_started", { task_id: "a" }));
    tracker.observeMessage(system("task_started", { task_id: "b" }));
    tracker.observeMessage(system("task_notification", { task_id: "a", status: "completed" }));
    expect(tracker.hasLiveWork).toBe(true);
    tracker.observeMessage(system("task_updated", { task_id: "b", patch: { status: "killed" } }));
    expect(tracker.hasLiveWork).toBe(false);
  });

  test("holds scheduled wakeups until a Stop hook reports none left", () => {
    const tracker = new ClaudeLiveWorkTracker();
    tracker.observeMessage({
      type: "assistant",
      message: { content: [{ type: "tool_use", id: "t", name: "CronCreate", input: {} }] },
    });
    expect(tracker.hasLiveWork).toBe(true);
    tracker.observeStopHook({});
    expect(tracker.hasLiveWork).toBe(true);
    tracker.observeStopHook({ session_crons: [{ id: "c" }] });
    expect(tracker.hasLiveWork).toBe(true);
    tracker.observeStopHook({ session_crons: [] });
    expect(tracker.hasLiveWork).toBe(false);
  });
});
