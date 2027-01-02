import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";

/** Shown as provider sub-agents, which are counted as such. */
const SUBAGENT_TASK_TYPES = new Set(["local_agent", "local_workflow"]);

/** The task frames' fields this reads; CLI releases differ in which they send. */
interface TaskFrame {
  subtype?: string;
  task_id?: string;
  task_type?: string;
  subagent_type?: string;
  is_backgrounded?: boolean;
  skip_transcript?: boolean;
  patch?: { status?: string; is_backgrounded?: boolean };
  tasks?: Array<{ task_id: string; task_type?: string; ambient?: boolean }>;
}

/**
 * Counts the background shells and monitors of a live Claude process, so the daemon knows the
 * agent is still at work after its turn. The Rust provider does the same (`claude_tasks.rs`).
 *
 * `background_tasks_changed` lists every live task, so an end that is never announced cannot
 * leave one counted for ever. CLIs from before it only send a frame about each task.
 */
export class ClaudeBackgroundTasks {
  /** When each was first seen running, by task id. */
  private running = new Map<string, number>();
  private readonly ambient = new Set<string>();
  private readonly subagents = new Set<string>();
  private listed = false;
  private reported = 0;
  private reportedSince: number | null = null;

  /** `since`: when the oldest one still running started, in ms. */
  constructor(private readonly onChange: (count: number, since: number | null) => void) {}

  observe(message: SDKMessage): void {
    if (message.type !== "system") return;
    const frame = message as TaskFrame;
    if (frame.subtype === "background_tasks_changed") {
      this.listed = true;
      const before = this.running;
      this.running = new Map(
        (frame.tasks ?? [])
          .filter((task) => !task.ambient && !SUBAGENT_TASK_TYPES.has(task.task_type ?? ""))
          .map((task) => [task.task_id, before.get(task.task_id) ?? Date.now()]),
      );
    } else if (frame.task_id) {
      this.observeTask(frame.task_id, frame);
    }
    this.report();
  }

  /** The process is gone, and what ran in it. */
  reset(): void {
    this.running.clear();
    this.ambient.clear();
    this.subagents.clear();
    this.listed = false;
    this.report();
  }

  private observeTask(id: string, frame: TaskFrame): void {
    if (frame.subtype === "task_started") {
      if (frame.skip_transcript) this.ambient.add(id);
      const isSubagent = frame.task_type
        ? SUBAGENT_TASK_TYPES.has(frame.task_type)
        : Boolean(frame.subagent_type);
      if (isSubagent) this.subagents.add(id);
    }
    if (this.listed || this.subagents.has(id)) return;
    const status = frame.patch?.status;
    const ended =
      frame.subtype === "task_notification" ||
      (status !== undefined && !["pending", "running", "paused"].includes(status));
    const backgrounded = frame.is_backgrounded ?? frame.patch?.is_backgrounded;
    if (ended || backgrounded === false) this.running.delete(id);
    else if (backgrounded && !this.running.has(id)) this.running.set(id, Date.now());
  }

  private report(): void {
    const starts = [...this.running].filter(([id]) => !this.ambient.has(id)).map(([, at]) => at);
    const count = starts.length;
    const since = count > 0 ? Math.min(...starts) : null;
    if (count === this.reported && since === this.reportedSince) return;
    this.reported = count;
    this.reportedSince = since;
    this.onChange(count, since);
  }
}
