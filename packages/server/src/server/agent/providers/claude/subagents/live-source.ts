import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";

import type { AgentMetadata } from "../../../agent-sdk-types.js";
import type { ProviderSubagentStatus } from "../../../provider-subagents/store.js";
import { resolveObservedClaudeModelId } from "../models.js";
import type { SubagentObservation } from "./observation.js";
import {
  buildClaudeSubagentSubtitle,
  type ClaudeSubagentPresentationFacts,
  type ClaudeSubagentUsage,
} from "./presentation.js";

/**
 * Claude Code announces subagent lifecycle on the SDK stream. This reads those announcements
 * instead of reconstructing them from sidechain frames.
 *
 * Verified on the wire (Claude Code 2.1.220, Frogg's own query options):
 *
 *   task_started       task_id, tool_use_id, description, subagent_type, task_type,
 *                      parent_task_id (2.1.311, a job a subagent started itself)
 *   task_updated       task_id, patch.status, patch.is_backgrounded
 *   task_notification  task_id, tool_use_id, status
 *
 * Only `task_started` carries `tool_use_id`, so the mapping from task id to the canonical
 * subagent id has to be remembered. Claude may re-announce a session task with a new tool id when
 * resuming it; later ids are aliases for the first id. The source also accumulates Claude's
 * presentation facts so the shared descriptor receives one complete provider-owned subtitle
 * rather than Claude fields.
 * Neither is a lifecycle state machine: status comes directly from task announcements, with one
 * correction: a subagent reported completed while a job it started still runs stays running.
 *
 * The table is session-scoped, because task ids are. It survives a turn ending — the one thing a
 * turn ending warrants is `cancelRunningForegroundTasks`, not forgetting the session.
 */

interface TaskStartedMessage {
  task_id: string;
  tool_use_id?: string;
  description?: string;
  subagent_type?: string;
  task_type?: string;
  prompt?: string;
  skip_transcript?: boolean;
  /**
   * Set when the task was registered in the background (`run_in_background: true`, or a resumed
   * subagent). Such a task never sends task_updated `is_backgrounded`, so this is its only signal.
   */
  is_backgrounded?: boolean;
  /**
   * The task that started this one, set when a subagent starts a task of its own (with
   * `owned_by_subagent: true`). Verified on Claude Code 2.1.311 for a subagent's
   * `run_in_background` Bash.
   */
  parent_task_id?: string;
}

/** Task-tool subagents. Backgrounded shell commands announce as `local_bash`. */
const CLAUDE_SUBAGENT_TASK_TYPE = "local_agent";
/** Workflow executions use the same announced task lifecycle as Task-tool subagents. */
const CLAUDE_WORKFLOW_TASK_TYPE = "local_workflow";

/**
 * Not every announced task belongs in the subagents track. Verified on the wire:
 *
 *   Task subagent      task_type "local_agent", subagent_type "general-purpose"
 *   Workflow           task_type "local_workflow", no subagent_type
 *   background shell   task_type "local_bash",  no subagent_type
 *
 * All three carry a `tool_use_id`, so presence of an id is not a discriminator — filtering on it
 * alone puts `sleep 20` in the subagents track. Releases that predate `task_type` are covered
 * by requiring a subagent type instead.
 */
function isProviderSubagentTask(message: TaskStartedMessage): boolean {
  if (message.task_type) {
    return (
      message.task_type === CLAUDE_SUBAGENT_TASK_TYPE ||
      message.task_type === CLAUDE_WORKFLOW_TASK_TYPE
    );
  }
  return readString(message.subagent_type) !== undefined;
}

interface TaskUpdatedMessage {
  task_id: string;
  /**
   * `is_backgrounded` is declared on `SDKTaskUpdatedMessage["patch"]`: it flips when a foreground
   * task is backgrounded, which is the only signal that separates a child that dies with its turn
   * from one that was explicitly told to outlive it.
   */
  patch?: { status?: string; is_backgrounded?: boolean };
}

interface TaskNotificationMessage {
  task_id: string;
  tool_use_id?: string;
  status?: string;
  output_file?: string;
  usage?: { total_tokens?: number; tool_uses?: number; duration_ms?: number };
}

/**
 * The subset of a hook input this source reads. Every hook shares these base fields: `agent_id`
 * is set when the hook fires from inside a subagent, and `effort.level` is the ACTIVE level for
 * that turn, after any silent downgrade for the selected model.
 */
export interface ClaudeHookObservationInput {
  agent_id?: unknown;
  agent_type?: unknown;
  effort?: { level?: unknown } | undefined;
}

interface TaskProgressMessage {
  task_id: string;
  usage?: { total_tokens?: number; tool_uses?: number; duration_ms?: number };
}

function readUsage(
  usage: { total_tokens?: number; tool_uses?: number; duration_ms?: number } | undefined,
): ClaudeSubagentUsage | null {
  if (!usage) return null;
  const observed: ClaudeSubagentUsage = {};
  if (typeof usage.total_tokens === "number") observed.totalTokens = usage.total_tokens;
  return Object.keys(observed).length > 0 ? observed : null;
}

function readString(value: unknown): string | undefined {
  return typeof value === "string" && value.trim().length > 0 ? value.trim() : undefined;
}

/**
 * The descriptor has no paused or pending state, and neither is terminal, so both read as
 * running. `killed` is a cancellation, not a failure — the child was stopped, it did not error.
 */
export function mapTaskStatus(status: string | undefined): ProviderSubagentStatus | undefined {
  switch (status) {
    case "pending":
    case "running":
    case "paused":
      return "running";
    case "completed":
      return "completed";
    case "failed":
      return "failed";
    case "killed":
    case "stopped":
      return "canceled";
    default:
      return undefined;
  }
}

export interface ClaudeTaskProtocolSourceInput {
  /**
   * The parent's Task tool input, by tool_use id.
   *
   * `task_started` announces `subagent_type`, but the Task call itself may also carry an explicit
   * `name`, and the replay source prefers that name over the type. Reading the same field from the
   * same place is what keeps one subagent titled identically live and on reopen.
   */
  getToolInput?: (toolUseId: string) => AgentMetadata | null | undefined;
  /** Reads the safe, provider-owned result from a completed workflow's task output file. */
  readWorkflowResult?: (outputFile: string) => string | undefined;
}

export class ClaudeTaskProtocolSource {
  /** task_id -> canonical subagent id (the Task tool_use id). Populated by task_started. */
  private readonly subagentIdByTaskId = new Map<string, string>();
  /** Every announced tool id -> the first tool id that publicly identifies the child. */
  private readonly canonicalIdByToolUseId = new Map<string, string>();
  /**
   * Every subagent id this source declared. It is the source's whole vocabulary: an id that is
   * not in here was either filtered at declaration or never announced, and this source has
   * nothing to say about it.
   */
  private readonly declaredIds = new Set<string>();
  /** Task ids declared specifically as workflows; only these may read workflow output files. */
  private readonly workflowTaskIds = new Set<string>();
  /** Last result emitted per workflow task, so duplicate terminal notifications stay idempotent. */
  private readonly lastWorkflowResultByTaskId = new Map<string, string>();
  /** Workflow invocations already own a real Workflow card in the parent timeline. */
  private readonly idsWithExistingParentToolCard = new Set<string>();
  /**
   * Subagent ids declared as workflow runs.
   *
   * A workflow is the one declared task whose own children Claude never announces, so callers
   * need to tell it apart to go and find them on disk. Kept separate from the parent-tool-card
   * set, which happens to hold the same ids today but answers an unrelated question.
   */
  private readonly workflowSubagentIds = new Set<string>();
  /**
   * Declared subagents that were moved to the background. They outlive the turn that spawned
   * them, so a turn ending is not evidence that they stopped.
   */
  private readonly backgroundedIds = new Set<string>();
  /** Running tasks a subagent started itself, by the owning subagent's task id. */
  private readonly runningJobIdsByOwnerTaskId = new Map<string, Set<string>>();
  /** Owning subagent task id, by the task id of a job it started. */
  private readonly ownerTaskIdByJobId = new Map<string, string>();
  /**
   * Subagents Claude reported completed while a job they started was still running, by task id.
   *
   * Claude reports a subagent completed when its turn ends, even if it backgrounded a job and is
   * waiting on it. When the job ends Claude resumes the subagent under the same task id, so the
   * subagent is still working: it stays running until it completes with no job left.
   */
  private readonly heldCompletionTaskIds = new Set<string>();
  /**
   * Held subagents whose last job ended. Claude resumes them next; if a turn ends first, the
   * held completion is reported then, so a subagent that is never resumed does not spin forever.
   */
  private readonly awaitingResumeTaskIds = new Set<string>();
  /** Last status emitted per subagent, so a redundant announcement is not re-broadcast. */
  private readonly lastStatusById = new Map<string, ProviderSubagentStatus>();
  /** Claude facts stay inside the provider boundary; clients receive one compact subtitle. */
  private readonly presentationById = new Map<string, ClaudeSubagentPresentationFacts>();
  private readonly lastSubtitleById = new Map<string, string>();
  private sawTaskStarted = false;
  private sawAnyTask = false;
  private readonly getToolInput: (toolUseId: string) => AgentMetadata | null | undefined;
  private readonly readWorkflowResult: (outputFile: string) => string | undefined;

  constructor(input: ClaudeTaskProtocolSourceInput = {}) {
    this.getToolInput = input.getToolInput ?? (() => null);
    this.readWorkflowResult = input.readWorkflowResult ?? (() => undefined);
  }

  /**
   * True once this session has announced at least one task. Older Claude Code releases predate
   * the task protocol; callers use this to decide whether the legacy derivation still has work
   * to do, rather than assuming a version.
   */
  get isActive(): boolean {
    return this.sawTaskStarted;
  }

  /**
   * True once this session announced any task at all, including the ones filtered out.
   *
   * Deliberately not `isActive`: that one answers "does a declarative owner exist for subagent
   * descriptors", and stays false in a session whose only tasks were rejected. This one answers
   * "does this CLI announce its tasks" — and once it does, every task is announced, so a frame
   * for an id that was never declared is provably work the filter refused rather than something
   * this source has yet to hear about.
   */
  get announcesTasks(): boolean {
    return this.sawAnyTask;
  }

  /**
   * Whether this source declared the given subagent. Callers route frames through this before
   * attributing anything to an id: a frame for a task that was never declared belongs to work
   * the declaration filter already rejected.
   */
  isDeclared(subagentId: string): boolean {
    return this.declaredIds.has(subagentId);
  }

  /** Resolve a Claude tool id to the provider descriptor id that owns its state and timeline. */
  resolveSubagentId(toolUseId: string): string | undefined {
    const canonicalId = this.canonicalIdByToolUseId.get(toolUseId);
    return canonicalId && this.declaredIds.has(canonicalId) ? canonicalId : undefined;
  }

  /** Whether Claude's task protocol declared this task as a provider subagent. */
  isDeclaredTask(taskId: string): boolean {
    const subagentId = this.subagentIdByTaskId.get(taskId);
    return subagentId !== undefined && this.declaredIds.has(subagentId);
  }

  /** Whether a backgrounded subagent is still running; interrupting the turn would kill it. */
  hasRunningBackgroundedTasks(): boolean {
    for (const id of this.backgroundedIds) {
      if (this.lastStatusById.get(id) === "running") return true;
    }
    return false;
  }

  /** Whether this subagent is backgrounded and still running, so it outlives the current turn. */
  isRunningInBackground(subagentId: string): boolean {
    return (
      this.backgroundedIds.has(subagentId) && this.lastStatusById.get(subagentId) === "running"
    );
  }

  needsSyntheticParentToolCard(subagentId: string): boolean {
    return !this.idsWithExistingParentToolCard.has(subagentId);
  }

  /** Whether this subagent is a workflow run, and so owns children announced nowhere on the wire. */
  isWorkflowSubagent(subagentId: string): boolean {
    return this.workflowSubagentIds.has(subagentId);
  }

  observe(message: SDKMessage): SubagentObservation[] {
    if (message.type === "result") return this.releaseUnresumedSubagents();
    if (message.type !== "system") return [];
    switch (message.subtype) {
      case "task_started":
        return this.observeTaskStarted(message as unknown as TaskStartedMessage);
      case "task_updated":
        return this.observeTaskUpdated(message as unknown as TaskUpdatedMessage);
      case "task_notification":
        return this.observeTaskNotification(message as unknown as TaskNotificationMessage);
      case "task_progress":
        return this.observeTaskProgress(message as unknown as TaskProgressMessage);
      default:
        return [];
    }
  }

  /** A turn ended. Settle held subagents whose jobs ended and that Claude did not resume. */
  private releaseUnresumedSubagents(): SubagentObservation[] {
    const observations: SubagentObservation[] = [];
    // Settling a nested subagent can leave the subagent that started it awaiting as well.
    for (const taskId of this.awaitingResumeTaskIds) {
      this.heldCompletionTaskIds.delete(taskId);
      this.awaitingResumeTaskIds.delete(taskId);
      observations.push(...this.observeStatus(taskId, "completed"));
    }
    return observations;
  }

  /** Record a task a subagent started itself, so the subagent is not reported finished early. */
  private observeOwnedJobStarted(message: TaskStartedMessage): void {
    const ownerTaskId = readString(message.parent_task_id);
    if (!ownerTaskId || ownerTaskId === message.task_id) return;
    if (!this.isDeclaredTask(ownerTaskId)) return;
    this.ownerTaskIdByJobId.set(message.task_id, ownerTaskId);
    const jobs = this.runningJobIdsByOwnerTaskId.get(ownerTaskId) ?? new Set<string>();
    jobs.add(message.task_id);
    this.runningJobIdsByOwnerTaskId.set(ownerTaskId, jobs);
  }

  /** A job ended. A held subagent with no job left is resumed by Claude next. */
  private endOwnedJob(jobId: string): void {
    const ownerTaskId = this.ownerTaskIdByJobId.get(jobId);
    if (!ownerTaskId) return;
    this.ownerTaskIdByJobId.delete(jobId);
    const jobs = this.runningJobIdsByOwnerTaskId.get(ownerTaskId);
    jobs?.delete(jobId);
    if (jobs && jobs.size > 0) return;
    this.runningJobIdsByOwnerTaskId.delete(ownerTaskId);
    if (this.heldCompletionTaskIds.has(ownerTaskId)) this.awaitingResumeTaskIds.add(ownerTaskId);
  }

  private hasRunningJobs(taskId: string): boolean {
    return (this.runningJobIdsByOwnerTaskId.get(taskId)?.size ?? 0) > 0;
  }

  /** The subagent is no longer held, whatever ended it. */
  private forgetHold(id: string): void {
    for (const [taskId, subagentId] of this.subagentIdByTaskId) {
      if (subagentId !== id) continue;
      this.heldCompletionTaskIds.delete(taskId);
      this.awaitingResumeTaskIds.delete(taskId);
    }
  }

  /**
   * Forget the session.
   *
   * Task ids are session-scoped and outlive any single turn, so this belongs to session teardown
   * alone. Clearing it when a turn ends would drop the routing table while its tasks were still
   * live — see `cancelRunningForegroundTasks`, which is what a turn ending actually warrants.
   */
  reset(): void {
    this.subagentIdByTaskId.clear();
    this.canonicalIdByToolUseId.clear();
    this.declaredIds.clear();
    this.workflowTaskIds.clear();
    this.lastWorkflowResultByTaskId.clear();
    this.idsWithExistingParentToolCard.clear();
    this.workflowSubagentIds.clear();
    this.backgroundedIds.clear();
    this.runningJobIdsByOwnerTaskId.clear();
    this.ownerTaskIdByJobId.clear();
    this.heldCompletionTaskIds.clear();
    this.awaitingResumeTaskIds.clear();
    this.lastStatusById.clear();
    this.presentationById.clear();
    this.lastSubtitleById.clear();
    this.sawTaskStarted = false;
    this.sawAnyTask = false;
  }

  /**
   * Terminalize the subagents that a canceled turn was running.
   *
   * Cancellation is a fact about the turn, not about the task table: the session, and every id in
   * it, outlives the turn. So this reports statuses and leaves the routing intact — that is what
   * lets a child which settles after the interrupt still find its descriptor, and what keeps a
   * later `task_notification` free to correct this guess.
   *
   * Backgrounded children are skipped. Being backgrounded is precisely the declaration that they
   * outlive the turn; everything else was running in the foreground and died with it.
   */
  cancelRunningForegroundTasks(): SubagentObservation[] {
    const observations: SubagentObservation[] = [];
    for (const id of this.declaredIds) {
      if (this.backgroundedIds.has(id)) continue;
      if (this.lastStatusById.get(id) !== "running") continue;
      this.forgetHold(id);
      this.lastStatusById.set(id, "canceled");
      observations.push({ kind: "status", id, status: "canceled" });
    }
    return observations;
  }

  /** A lost Claude process terminates every task it owned, including backgrounded workflows. */
  failRunningTasks(): SubagentObservation[] {
    const observations: SubagentObservation[] = [];
    for (const id of this.declaredIds) {
      if (this.lastStatusById.get(id) !== "running") continue;
      this.forgetHold(id);
      this.lastStatusById.set(id, "failed");
      observations.push({ kind: "status", id, status: "failed" });
    }
    return observations;
  }

  /**
   * Started in the background: it outlives the turn from the outset. Older CLIs omit the
   * task_started field, so the Task call's own `run_in_background` input stands in for it.
   */
  private observeStartedInBackground(
    message: TaskStartedMessage,
    toolUseId: string,
    subagentId: string,
  ): void {
    if (
      message.is_backgrounded === true ||
      (message.is_backgrounded === undefined &&
        this.getToolInput(toolUseId)?.run_in_background === true)
    ) {
      this.backgroundedIds.add(subagentId);
    } else if (message.is_backgrounded === false) {
      this.backgroundedIds.delete(subagentId);
    }
  }

  private observeTaskStarted(message: TaskStartedMessage): SubagentObservation[] {
    // Recorded before the filter: what this proves is that the CLI announces its tasks, which is
    // true whether or not this particular one is a subagent.
    this.sawAnyTask = true;
    if (message.skip_transcript !== true) this.observeOwnedJobStarted(message);

    const id = readString(message.tool_use_id);
    // skip_transcript marks ambient housekeeping the transcript should not show.
    if (!id || message.skip_transcript === true || !isProviderSubagentTask(message)) return [];

    this.sawTaskStarted = true;
    const existingId = this.subagentIdByTaskId.get(message.task_id);
    if (existingId) {
      this.canonicalIdByToolUseId.set(id, existingId);
      // A resume is announced like a start, and resumes run in the background, so it is read the
      // same way. Skipping it here let the next interrupt cancel a resumed child that was still
      // working.
      this.observeStartedInBackground(message, id, existingId);
      // Resumed, typically to hear that its job ended: it is working again, not held.
      this.heldCompletionTaskIds.delete(message.task_id);
      this.awaitingResumeTaskIds.delete(message.task_id);
      const observations: SubagentObservation[] = [];
      if (this.lastStatusById.get(existingId) !== "running") {
        this.lastStatusById.set(existingId, "running");
        observations.push({ kind: "status", id: existingId, status: "running" });
      }
      const prompt =
        message.task_type === CLAUDE_WORKFLOW_TASK_TYPE
          ? readString(message.description)
          : readString(message.prompt);
      if (prompt) {
        observations.push({
          kind: "timeline",
          id: existingId,
          item: { type: "user_message", text: prompt },
        });
      }
      return observations;
    }

    this.subagentIdByTaskId.set(message.task_id, id);
    this.canonicalIdByToolUseId.set(id, id);
    this.declaredIds.add(id);
    this.lastStatusById.set(id, "running");
    this.observeStartedInBackground(message, id, id);

    // An explicit `name` on the Task call wins over the agent type, matching how replay titles the
    // same subagent. Without it a fan-out of five Explores reads as five identical rows.
    const isWorkflow = message.task_type === CLAUDE_WORKFLOW_TASK_TYPE;
    if (isWorkflow) {
      this.idsWithExistingParentToolCard.add(id);
      this.workflowSubagentIds.add(id);
      this.workflowTaskIds.add(message.task_id);
    }
    const title = isWorkflow
      ? "Workflow"
      : (readString(this.getToolInput(id)?.name) ?? readString(message.subagent_type));
    const description = readString(message.description);
    const observations: SubagentObservation[] = [
      {
        kind: "declared",
        id,
        toolCallId: id,
        ...(title ? { title } : {}),
        ...(description ? { description } : {}),
      },
    ];
    const initialPresentation = title ? { title } : {};
    this.presentationById.set(id, initialPresentation);
    const initialSubtitle = buildClaudeSubagentSubtitle(initialPresentation);
    if (initialSubtitle) this.lastSubtitleById.set(id, initialSubtitle);

    // Open the provider-subagent timeline with the task it was actually given. Without this the
    // pane starts mid-conversation, showing replies to a question the reader never sees.
    // A workflow's prompt is its JavaScript source, not a user-authored task. Open its generic
    // timeline with Claude's summary instead, so the pane is meaningful without exposing source.
    const prompt = isWorkflow ? description : readString(message.prompt);
    if (prompt) {
      observations.push({ kind: "timeline", id, item: { type: "user_message", text: prompt } });
    }
    return observations;
  }

  private observeTaskUpdated(message: TaskUpdatedMessage): SubagentObservation[] {
    const id = this.subagentIdByTaskId.get(message.task_id);
    const backgrounded = message.patch?.is_backgrounded;
    if (id && typeof backgrounded === "boolean") {
      if (backgrounded) this.backgroundedIds.add(id);
      else this.backgroundedIds.delete(id);
    }
    return this.observeStatus(message.task_id, message.patch?.status);
  }

  private observeTaskNotification(message: TaskNotificationMessage): SubagentObservation[] {
    const observations = this.observeWorkflowResult(message);
    observations.push(...this.observeUsage(message.task_id, message.usage));
    observations.push(...this.observeStatus(message.task_id, message.status));
    return observations;
  }

  private observeWorkflowResult(message: TaskNotificationMessage): SubagentObservation[] {
    if (!this.workflowTaskIds.has(message.task_id)) return [];
    const id = this.subagentIdByTaskId.get(message.task_id);
    const outputFile = readString(message.output_file);
    if (!id || !outputFile) return [];
    const text = this.readWorkflowResult(outputFile);
    if (!text || this.lastWorkflowResultByTaskId.get(message.task_id) === text) return [];
    this.lastWorkflowResultByTaskId.set(message.task_id, text);
    return [{ kind: "timeline", id, item: { type: "assistant_message", text } }];
  }

  /**
   * `task_progress` fires once per tool use, not on a timer, so this is an accurate live cost
   * signal rather than a sampled one. It matters most for backgrounded subagents, which emit no
   * sidechain frames at all and would otherwise show no activity while they work.
   */
  private observeTaskProgress(message: TaskProgressMessage): SubagentObservation[] {
    return this.observeUsage(message.task_id, message.usage);
  }

  private observeUsage(
    taskId: string,
    raw: { total_tokens?: number; tool_uses?: number; duration_ms?: number } | undefined,
  ): SubagentObservation[] {
    const id = this.subagentIdByTaskId.get(taskId);
    const usage = readUsage(raw);
    if (!id || !usage) return [];
    return this.updatePresentation(id, { usage });
  }

  /**
   * Effort as reported by a hook firing inside a subagent.
   *
   * This is the only live source: the message stream carries no effort at any depth, and the
   * value Frogg requested is not necessarily the one that ran, because a model that does not
   * support the requested level is silently downgraded. Hooks report the post-downgrade level.
   *
   * `agent_id` is the same id `task_started` calls `task_id`, so it routes through the table
   * already built at declaration — no second identity to reconcile.
   */
  observeHook(input: ClaudeHookObservationInput): SubagentObservation[] {
    const taskId = readString(input.agent_id);
    const effort = readString(input.effort?.level);
    if (!taskId || !effort) return [];
    const id = this.subagentIdByTaskId.get(taskId);
    if (!id) return [];
    return this.updatePresentation(id, { effort });
  }

  /**
   * The model the child is actually running, read off its own assistant frames.
   *
   * Routed through the declaration for the same reason status is: a frame carrying the tool_use
   * id of a task this source filtered out — ambient housekeeping, a workflow child, a nested
   * grandchild announced in someone else's session — would otherwise fold to an upsert with no
   * identity and a defaulted "running" status. That is the nameless, never-finishing row the
   * declaration filter exists to prevent, arriving by a different door.
   */
  observeSidechainFrame(message: SDKMessage, subagentId: string): SubagentObservation[] {
    if (message.type !== "assistant" || !this.declaredIds.has(subagentId)) return [];
    const model = resolveObservedClaudeModelId(
      typeof message.message?.model === "string" ? message.message.model : undefined,
    );
    if (!model) return [];
    return this.updatePresentation(subagentId, { model });
  }

  private updatePresentation(
    id: string,
    patch: ClaudeSubagentPresentationFacts,
  ): SubagentObservation[] {
    const previous = this.presentationById.get(id) ?? {};
    const next: ClaudeSubagentPresentationFacts = { ...previous, ...patch };
    this.presentationById.set(id, next);
    const subtitle = buildClaudeSubagentSubtitle(next);
    if (!subtitle || this.lastSubtitleById.get(id) === subtitle) return [];
    this.lastSubtitleById.set(id, subtitle);
    return [{ kind: "subtitle", id, subtitle }];
  }

  /**
   * Status is routed only through a task this source declared.
   *
   * `task_notification` also fires for the tasks deliberately filtered above, and it carries a
   * `tool_use_id`. Falling back to that id would readmit exactly what the filter rejected — as a
   * descriptor holding a status and no identity, which the track renders as a nameless row.
   * A status without a declaration describes nothing, so it is dropped. The one thing read from
   * an undeclared task's status is that it ended, which can let the subagent that started it end.
   */
  private observeStatus(taskId: string, rawStatus: string | undefined): SubagentObservation[] {
    const status = mapTaskStatus(rawStatus);
    if (!status) return [];
    const id = this.subagentIdByTaskId.get(taskId);
    if (status === "completed" && id && this.hasRunningJobs(taskId)) {
      this.heldCompletionTaskIds.add(taskId);
      return [];
    }
    // A job, or a nested subagent, that really ended no longer keeps its owner running.
    if (status !== "running") {
      this.endOwnedJob(taskId);
      this.heldCompletionTaskIds.delete(taskId);
      this.awaitingResumeTaskIds.delete(taskId);
    }
    if (!id) return [];
    if (this.lastStatusById.get(id) === status) return [];
    this.lastStatusById.set(id, status);
    return [{ kind: "status", id, status }];
  }
}
