/**
 * Remembers which Claude tasks are backgrounded shell commands (`Bash` with
 * `run_in_background: true`), so their `<task-notification>` completions can be left out of the
 * timeline. The Shell row already shows the command; a second "task notification" row for every
 * background command doubled the transcript. Subagent and other task notifications are unaffected.
 */
const SHELL_TOOL_NAMES: ReadonlySet<string> = new Set(["Bash", "bash"]);
const BACKGROUND_ID_PATTERN = /running in background with ID:\s*([A-Za-z0-9._-]+)/i;
/** Claude Code announces backgrounded shell commands with this task type. */
const BACKGROUND_SHELL_TASK_TYPE = "local_bash";

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function toolResultText(content: unknown): string {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .map((block) => {
      const text = asRecord(block)?.text;
      return typeof text === "string" ? text : "";
    })
    .join("\n");
}

export class BackgroundShellTracker {
  private readonly toolUseIds = new Set<string>();
  private readonly taskIds = new Set<string>();

  /** Reads tool_use (assistant) and tool_result (user) blocks of one message's content. */
  observeContent(content: unknown): void {
    if (!Array.isArray(content)) return;
    for (const block of content) {
      const record = asRecord(block);
      if (!record) continue;
      if (record.type === "tool_use" && typeof record.id === "string") {
        const name = typeof record.name === "string" ? record.name : "";
        if (SHELL_TOOL_NAMES.has(name) && asRecord(record.input)?.run_in_background === true) {
          this.toolUseIds.add(record.id);
        }
        continue;
      }
      if (
        record.type === "tool_result" &&
        typeof record.tool_use_id === "string" &&
        this.toolUseIds.has(record.tool_use_id)
      ) {
        const match = BACKGROUND_ID_PATTERN.exec(toolResultText(record.content));
        if (match?.[1]) this.taskIds.add(match[1]);
      }
    }
  }

  /** A `system/task_started` message. */
  observeTaskStarted(message: { task_id?: unknown; task_type?: unknown; tool_use_id?: unknown }) {
    if (message.task_type !== BACKGROUND_SHELL_TASK_TYPE) return;
    if (typeof message.task_id === "string") this.taskIds.add(message.task_id);
    if (typeof message.tool_use_id === "string") this.toolUseIds.add(message.tool_use_id);
  }

  isBackgroundShell(ids: { taskId?: string | null; toolUseId?: string | null }): boolean {
    return (
      (ids.toolUseId != null && this.toolUseIds.has(ids.toolUseId)) ||
      (ids.taskId != null && this.taskIds.has(ids.taskId))
    );
  }
}
