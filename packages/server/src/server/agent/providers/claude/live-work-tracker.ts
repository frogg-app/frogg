/**
 * Knows whether a Claude Code process still holds work that would die with it: background shells,
 * monitors, subagents and workflows, and the session's scheduled wakeups. An idle process with none
 * of these can be stopped and resumed later without losing anything.
 */
const SCHEDULING_TOOL_NAMES: ReadonlySet<string> = new Set(["CronCreate", "ScheduleWakeup"]);
const ENDED_TASK_STATUSES: ReadonlySet<string> = new Set([
  "completed",
  "failed",
  "killed",
  "stopped",
]);

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

export class ClaudeLiveWorkTracker {
  private readonly taskIds = new Set<string>();
  /**
   * `background_tasks_changed` lists every live task, so once a process has sent one the start and
   * end announcements are ignored. Older releases send only those.
   */
  private reportsTaskList = false;
  private hasScheduledWakeups = false;

  get hasLiveWork(): boolean {
    return this.taskIds.size > 0 || this.hasScheduledWakeups;
  }

  observeMessage(message: unknown): void {
    const record = asRecord(message);
    if (record?.type === "assistant") {
      this.observeAssistantContent(asRecord(record.message)?.content);
    } else if (record?.type === "system") {
      this.observeSystemMessage(record);
    }
  }

  /** A `Stop` hook lists the wakeups still scheduled. Releases that omit the list change nothing. */
  observeStopHook(input: unknown): void {
    const crons = asRecord(input)?.session_crons;
    if (Array.isArray(crons)) this.hasScheduledWakeups = crons.length > 0;
  }

  /** The process is gone, and everything it was running with it. */
  reset(): void {
    this.taskIds.clear();
    this.reportsTaskList = false;
    this.hasScheduledWakeups = false;
  }

  // The next Stop hook corrects this. An interrupted turn never reaches one, so without it a wakeup
  // scheduled during that turn would be missed.
  private observeAssistantContent(content: unknown): void {
    if (!Array.isArray(content)) return;
    for (const item of content) {
      const block = asRecord(item);
      if (block?.type === "tool_use" && SCHEDULING_TOOL_NAMES.has(String(block.name))) {
        this.hasScheduledWakeups = true;
      }
    }
  }

  private observeSystemMessage(message: Record<string, unknown>): void {
    if (message.subtype === "background_tasks_changed" && Array.isArray(message.tasks)) {
      this.reportsTaskList = true;
      this.taskIds.clear();
      for (const item of message.tasks) {
        const task = asRecord(item);
        if (typeof task?.task_id === "string" && task.ambient !== true) {
          this.taskIds.add(task.task_id);
        }
      }
      return;
    }
    if (this.reportsTaskList || typeof message.task_id !== "string") return;
    if (message.subtype === "task_started") {
      if (message.ambient !== true && message.skip_transcript !== true) {
        this.taskIds.add(message.task_id);
      }
    } else if (message.subtype === "task_notification") {
      this.taskIds.delete(message.task_id);
    } else if (message.subtype === "task_updated") {
      const status = asRecord(message.patch)?.status;
      if (typeof status === "string" && ENDED_TASK_STATUSES.has(status)) {
        this.taskIds.delete(message.task_id);
      }
    }
  }
}
