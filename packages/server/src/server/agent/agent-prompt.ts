import type { Logger } from "pino";

import type {
  AgentPermissionRequest,
  AgentPromptInput,
  AgentRunOptions,
  AgentStreamEvent,
} from "./agent-sdk-types.js";
import type { AgentManager, ManagedAgent } from "./agent-manager.js";
import type { AgentStorage } from "./agent-storage.js";
import { ensureAgentLoaded } from "./agent-loading.js";
import { brand } from "@frogg/branding";
import { getParentAgentIdFromLabels } from "@frogg/protocol/agent-labels";
import { formatAgentMessageEnvelope } from "@frogg/protocol/agent-message-envelope";
import type { ActiveTurnBehavior, SteerRefusedBehavior } from "@frogg/protocol/messages";

export type AgentUnarchiveController = Pick<AgentManager, "notifyAgentState" | "unarchiveSnapshot">;

export type AgentRunController = Pick<
  AgentManager,
  | "getAgent"
  | "tryRunOutOfBand"
  | "hasInFlightRun"
  | "replaceAgentRun"
  | "steerAgentRun"
  | "steerOrReplaceActiveTurn"
  | "streamAgent"
  | "subscribe"
>;

export interface StartAgentRunOptions {
  replaceRunning?: boolean;
  activeTurnBehavior?: ActiveTurnBehavior;
  runOptions?: AgentRunOptions;
  /** Ask the provider to deny permissions blocking this steer. */
  clearPendingPermissions?: boolean;
  /**
   * With `activeTurnBehavior: "steer"`, deliver without ever interrupting the running turn: when
   * the turn cannot take the message, wait for it to end or reject. Omit for the older behaviour,
   * where a refused steer replaces the turn.
   */
  whenSteerRefused?: SteerRefusedBehavior;
  /**
   * Ends a `wait` for the turn: the message is then dropped, not delivered. A sender that has
   * gone away, or given up on its request, must not have the message arrive later.
   */
  signal?: AbortSignal;
  /**
   * Run a `!cmd` prompt as a shell command (see shell-escape.ts). Set only for the user's own
   * input from a client allowed to open a terminal; any other prompt starting with `!` is text.
   */
  allowShellEscape?: boolean;
}

/** The running turn could not take the message and the sender asked not to wait. */
export class SteerRefusedError extends Error {
  readonly code = "steer_refused";

  constructor() {
    super(
      "The agent is busy and cannot take a message into its running turn right now (for example a slash command, or the agent is compacting). Try again when its turn ends.",
    );
    this.name = "SteerRefusedError";
  }
}

// The agent manager's own wording for an admission that lost the turn to a newer one.
const TURN_CHANGED_MESSAGE = "Active turn changed before steering could be delivered";
const ACTIVE_RUN_MESSAGE = "already has an active run";

/** Resolves once the agent has no turn in flight, so a message can start a new one. */
function waitUntilNoInFlightRun(
  agentManager: AgentRunController,
  agentId: string,
  signal: AbortSignal | undefined,
): Promise<void> {
  return new Promise((resolve, reject) => {
    let settled = false;
    let unsubscribe: (() => void) | null = null;
    const abort = () => {
      if (settled) return;
      settled = true;
      unsubscribe?.();
      reject(new Error("The sender went away before the message could be delivered"));
    };
    const check = () => {
      if (settled) return;
      const agent = agentManager.getAgent(agentId);
      if (!agent || agent.lifecycle === "closed") {
        settled = true;
        unsubscribe?.();
        reject(new Error("The agent closed before the message could be delivered"));
        return;
      }
      if (!agentManager.hasInFlightRun(agentId)) {
        settled = true;
        unsubscribe?.();
        signal?.removeEventListener("abort", abort);
        resolve();
      }
    };
    if (signal?.aborted) {
      abort();
      return;
    }
    signal?.addEventListener("abort", abort, { once: true });
    unsubscribe = agentManager.subscribe(
      (event) => {
        if (event.type === "agent_state") check();
      },
      { agentId, replayState: false },
    );
    check();
  });
}

/**
 * Deliver a message without interrupting: steer it into the running turn, or start a turn with
 * it once none is running. A turn that cannot take it (a slash command, compaction, a provider
 * that cannot steer) is waited out or the message is rejected, as the sender chose.
 */
async function deliverWithoutInterrupting(
  agentManager: AgentRunController,
  agentId: string,
  prompt: AgentPromptInput,
  options: StartAgentRunOptions & { whenSteerRefused: SteerRefusedBehavior },
): Promise<
  | { disposition: "steered" }
  | { disposition: "turn_started"; iterator: AsyncGenerator<AgentStreamEvent> }
> {
  const steerOptions = options.clearPendingPermissions
    ? { ...options.runOptions, clearPendingPermissions: true }
    : options.runOptions;
  for (;;) {
    if (!agentManager.hasInFlightRun(agentId)) {
      try {
        return {
          disposition: "turn_started",
          iterator: agentManager.streamAgent(agentId, prompt, options.runOptions),
        };
      } catch (error) {
        // Another message started a turn first; steer into that one instead.
        if (!(error instanceof Error) || !error.message.includes(ACTIVE_RUN_MESSAGE)) throw error;
        continue;
      }
    }
    let result: Awaited<ReturnType<AgentRunController["steerAgentRun"]>>;
    try {
      result = await agentManager.steerAgentRun(agentId, prompt, steerOptions);
    } catch (error) {
      // The turn ended or was replaced while the steer was admitted; try the new state.
      if (error instanceof Error && error.message === TURN_CHANGED_MESSAGE) continue;
      throw error;
    }
    if (result.status === "accepted") {
      return { disposition: "steered" };
    }
    if (options.whenSteerRefused === "reject") {
      throw new SteerRefusedError();
    }
    await waitUntilNoInFlightRun(agentManager, agentId, options.signal);
  }
}

export type PromptDispatchDisposition = "out_of_band" | "steered" | "turn_started";

async function steerOrReplaceActiveRun(
  agentManager: AgentRunController,
  agentId: string,
  prompt: AgentPromptInput,
  options: StartAgentRunOptions | undefined,
): Promise<
  | { disposition: "steered" }
  | {
      disposition: "turn_started";
      iterator: AsyncGenerator<import("./agent-sdk-types.js").AgentStreamEvent>;
    }
  | null
> {
  if (options?.activeTurnBehavior !== "steer") {
    return null;
  }
  const steerOptions = options.clearPendingPermissions
    ? { ...options.runOptions, clearPendingPermissions: true }
    : options.runOptions;
  const result = await agentManager.steerOrReplaceActiveTurn(agentId, prompt, steerOptions);
  if (result.status === "steered") {
    return { disposition: "steered" };
  }
  if (result.status === "replaced") {
    return { disposition: "turn_started", iterator: result.iterator };
  }
  return null;
}

async function startOrReplaceRun(
  agentManager: AgentRunController,
  agentId: string,
  prompt: AgentPromptInput,
  options: StartAgentRunOptions | undefined,
): Promise<{
  iterator: AsyncGenerator<import("./agent-sdk-types.js").AgentStreamEvent>;
  replaced: boolean;
}> {
  const replaced = Boolean(options?.replaceRunning && agentManager.hasInFlightRun(agentId));
  const iterator = replaced
    ? await agentManager.replaceAgentRun(agentId, prompt, options?.runOptions)
    : agentManager.streamAgent(agentId, prompt, options?.runOptions);
  return { iterator, replaced };
}

async function startWithoutInterrupting(
  agentManager: AgentRunController,
  agentId: string,
  prompt: AgentPromptInput,
  logger: Logger,
  options: StartAgentRunOptions & { whenSteerRefused: SteerRefusedBehavior },
): Promise<{ disposition: PromptDispatchDisposition }> {
  const delivered = await deliverWithoutInterrupting(agentManager, agentId, prompt, options);
  if (delivered.disposition === "steered") {
    return delivered;
  }
  const snapshot = agentManager.getAgent(agentId);
  drainRunInBackground(delivered.iterator, agentId, snapshot?.provider, snapshot, logger);
  return { disposition: "turn_started" };
}

export async function startAgentRun(
  agentManager: AgentRunController,
  agentId: string,
  prompt: AgentPromptInput,
  logger: Logger,
  options?: StartAgentRunOptions,
): Promise<{ disposition: PromptDispatchDisposition }> {
  const snapshot = agentManager.getAgent(agentId);
  logger.trace(
    {
      agentId,
      provider: snapshot?.provider,
      providerSessionId: snapshot?.persistence?.sessionId ?? undefined,
      turnId: snapshot?.activeForegroundTurnId ?? undefined,
      promptType: typeof prompt === "string" ? "string" : "structured",
      hasRunOptions: Boolean(options?.runOptions),
      replaceRunning: Boolean(options?.replaceRunning),
    },
    "agent.session.start_stream.request",
  );
  // Out-of-band commands (e.g. /goal pause) must run WITHOUT canceling an
  // in-flight turn — replaceAgentRun would interrupt the running turn. The
  // intercept lives at this layer so it covers every prompt entrypoint.
  if (
    agentManager.tryRunOutOfBand(agentId, prompt, options?.runOptions, {
      allowShellEscape: options?.allowShellEscape === true,
    })
  ) {
    return { disposition: "out_of_band" };
  }
  if (options?.activeTurnBehavior === "steer" && options.whenSteerRefused) {
    return await startWithoutInterrupting(agentManager, agentId, prompt, logger, {
      ...options,
      whenSteerRefused: options.whenSteerRefused,
    });
  }
  // An explicit interrupt is a real one, the same as stop followed by a send: it also stops
  // background subagents. Messages steer by default (sendPromptToAgent), so this is break-glass.
  const steered = await steerOrReplaceActiveRun(agentManager, agentId, prompt, options);
  if (steered?.disposition === "steered") {
    return steered;
  }
  const { iterator, replaced } = steered
    ? { iterator: steered.iterator, replaced: true }
    : await startOrReplaceRun(agentManager, agentId, prompt, options);
  logger.trace(
    {
      agentId,
      provider: snapshot?.provider,
      providerSessionId: snapshot?.persistence?.sessionId ?? undefined,
      shouldReplace: replaced,
    },
    "agent.session.start_stream.iterator_returned",
  );
  drainRunInBackground(iterator, agentId, snapshot?.provider, snapshot, logger);
  return { disposition: "turn_started" };
}

function drainRunInBackground(
  iterator: AsyncGenerator<AgentStreamEvent>,
  agentId: string,
  provider: string | undefined,
  snapshot: ManagedAgent | null | undefined,
  logger: Logger,
): void {
  void (async () => {
    try {
      for await (const _ of iterator) {
        // Events are broadcast via AgentManager subscribers.
      }
      logger.trace(
        {
          agentId,
          provider,
          providerSessionId: snapshot?.persistence?.sessionId ?? undefined,
        },
        "agent.session.iterator.drained",
      );
    } catch (error) {
      logger.trace(
        {
          agentId,
          provider,
          providerSessionId: snapshot?.persistence?.sessionId ?? undefined,
          err: error,
        },
        "agent.session.iterator.error",
      );
      logger.error({ err: error, agentId }, "Agent stream failed");
    }
  })();
}

/**
 * Clear the archived flag from a stored agent record.
 * Shared across Session (app/WS), MCP, and CLI so every surface that acts on
 * an archived agent unarchives it the same way.
 */
export async function unarchiveAgentState(
  _agentStorage: AgentStorage,
  agentManager: AgentUnarchiveController,
  agentId: string,
  updates?: { workspaceId?: string; labels?: Record<string, string | null> },
): Promise<boolean> {
  const unarchived = await agentManager.unarchiveSnapshot(agentId, updates);
  if (!unarchived) return false;
  agentManager.notifyAgentState(agentId);
  return true;
}

/**
 * Wrap a body in <frogg-system>…</frogg-system> so the receiving agent
 * recognizes the prompt as system-injected context — not a user turn.
 * Used by chat mentions, schedule fires, and notify-on-finish.
 */
export function formatSystemNotificationPrompt(reason: string): string {
  return `<frogg-system>\n${reason}\n</frogg-system>`;
}

const SYSTEM_ENVELOPE_PATTERN = /^<frogg-system>\n[\s\S]*\n<\/frogg-system>$/;

export function isSystemInjectedEnvelope(text: string): boolean {
  return SYSTEM_ENVELOPE_PATTERN.test(text);
}

export interface SendPromptToAgentParams {
  agentManager: AgentManager;
  agentStorage: AgentStorage;
  agentId: string;
  /** Prompt to dispatch to the provider (may include image blocks or wrapped text). */
  prompt: AgentPromptInput;
  messageId?: string;
  /** Defaults to `steer`: a message joins the running turn instead of cutting it short. */
  activeTurnBehavior?: ActiveTurnBehavior;
  /** See {@link StartAgentRunOptions.whenSteerRefused}. Defaults to `wait` for a steer. */
  whenSteerRefused?: SteerRefusedBehavior;
  /** See {@link StartAgentRunOptions.signal}. */
  signal?: AbortSignal;
  runOptions?: AgentRunOptions;
  /** Optional mode to set on the agent before the run starts. */
  sessionMode?: string;
  /**
   * Default true. When false, archived agents are skipped instead of being
   * unarchived. Use false for system-injected prompts (chat mentions,
   * schedule fires, notify-on-finish).
   */
  unarchive?: boolean;
  /**
   * See {@link StartAgentRunOptions.clearPendingPermissions}. Ignored when `senderAgentId` is
   * set: only the user may answer the user's pending question or approval.
   */
  clearPendingPermissions?: boolean;
  /** See {@link StartAgentRunOptions.allowShellEscape}. Ignored when `senderAgentId` is set. */
  allowShellEscape?: boolean;
  /**
   * The agent that sent this prompt, when another agent sent it. The prompt is then framed as
   * that agent's message (see agent-message-envelope.ts) and never reaches the model as user
   * text. Omit only for the user's own input and daemon-authored prompts.
   */
  senderAgentId?: string;
  logger: Logger;
}

export interface StartCreatedAgentInitialPromptParams {
  agentManager: AgentManager;
  agentId: string;
  snapshot?: ManagedAgent;
  prompt: AgentPromptInput | null;
  runOptions?: AgentRunOptions;
  logger: Logger;
}

/**
 * Outer bound on a run reaching "started" after dispatch.
 *
 * This wraps provider startup, so it MUST stay larger than the slowest provider's own
 * startup budget — otherwise it aborts a start the provider was still allowed to be
 * working on, and the provider's budget can never apply. OpenCode is the slowest today:
 * up to 30s for the server to boot (OPENCODE_SERVER_STARTUP_TIMEOUT_MS) and then a
 * session.create on the same budget, so this is deliberately set well above 30s.
 *
 * Not derived from the provider constant on purpose: this module is provider-agnostic
 * and must not depend on a specific provider's internals.
 */
const AGENT_RUN_START_TIMEOUT_MS = 60_000;

export async function waitForAgentRunStartWithTimeout(
  agentManager: AgentManager,
  agentId: string,
): Promise<void> {
  const provider = agentManager.getAgent(agentId)?.provider ?? "provider";
  const startAbort = new AbortController();
  const startTimeout = setTimeout(
    () =>
      startAbort.abort(
        new Error(
          `${provider} run did not start within ${AGENT_RUN_START_TIMEOUT_MS / 1000} seconds (phase: run start)`,
        ),
      ),
    AGENT_RUN_START_TIMEOUT_MS,
  );

  try {
    await agentManager.waitForAgentRunStart(agentId, { signal: startAbort.signal });
  } finally {
    clearTimeout(startTimeout);
  }
}

/**
 * Full send-prompt orchestration: (optional unarchive) → load → (optional
 * mode change) → start run.
 *
 * Every surface that sends a prompt to an agent (Session/WS, MCP, CLI-through-MCP,
 * chat mentions, notify-on-finish) MUST go through this so behavior can never
 * drift between them.
 *
 * When `unarchive` is false and the agent is archived, the call is a silent
 * no-op (returns the normal turn-start disposition) — the agent is not run.
 */
/**
 * Frame `prompt` as a message from another agent. Images and attachments follow the framed
 * text unchanged.
 */
export async function frameAgentMessagePrompt(params: {
  prompt: AgentPromptInput;
  senderAgentId: string;
  agentStorage: Pick<AgentStorage, "get">;
  /** The message interrupts the receiver's running turn; see AGENT_MESSAGE_INTERRUPT_NOTICE. */
  interruptedTurn?: boolean;
}): Promise<AgentPromptInput> {
  const senderAgentId = params.senderAgentId.trim();
  if (!senderAgentId) {
    throw new Error("The sending agent's ID is empty");
  }
  // The sender may live on another daemon, so an unknown ID is still framed, without a title.
  const title = (await params.agentStorage.get(senderAgentId))?.title ?? null;
  const sender = { agentId: senderAgentId, title };
  const interruptedTurn = params.interruptedTurn === true;
  if (typeof params.prompt === "string") {
    return formatAgentMessageEnvelope({
      sender,
      body: params.prompt,
      cliName: brand.cliName,
      interruptedTurn,
    });
  }
  const text = params.prompt.flatMap((block) =>
    block.type === "text" && !("mimeType" in block) ? [block.text] : [],
  );
  const rest = params.prompt.filter((block) => !(block.type === "text" && !("mimeType" in block)));
  return [
    {
      type: "text",
      text: formatAgentMessageEnvelope({
        sender,
        body: text.join("\n"),
        cliName: brand.cliName,
        interruptedTurn,
      }),
    },
    ...rest,
  ];
}

export async function sendPromptToAgent(
  params: SendPromptToAgentParams,
): Promise<{ disposition: PromptDispatchDisposition }> {
  const unarchive = params.unarchive ?? true;
  const activeTurnBehavior = params.activeTurnBehavior ?? "steer";
  const whenSteerRefused =
    activeTurnBehavior === "steer" ? (params.whenSteerRefused ?? "wait") : undefined;

  const record = await params.agentStorage.get(params.agentId);
  if (record?.archivedAt) {
    if (!unarchive) {
      return { disposition: "turn_started" };
    }
    await unarchiveAgentState(params.agentStorage, params.agentManager, params.agentId);
  }

  await ensureAgentLoaded(params.agentId, {
    agentManager: params.agentManager,
    agentStorage: params.agentStorage,
    logger: params.logger,
  });

  if (params.sessionMode) {
    await params.agentManager.setAgentMode(params.agentId, params.sessionMode);
  }

  // Framed after loading, so whether the message cuts a running turn short is known.
  const prompt =
    params.senderAgentId === undefined
      ? params.prompt
      : await frameAgentMessagePrompt({
          prompt: params.prompt,
          senderAgentId: params.senderAgentId,
          agentStorage: params.agentStorage,
          interruptedTurn:
            activeTurnBehavior === "interrupt" &&
            params.agentManager.hasInFlightRun(params.agentId),
        });

  const runOptions = params.messageId
    ? { ...params.runOptions, clientMessageId: params.messageId }
    : params.runOptions;

  return await startAgentRun(params.agentManager, params.agentId, prompt, params.logger, {
    replaceRunning: true,
    activeTurnBehavior,
    ...(whenSteerRefused ? { whenSteerRefused } : {}),
    ...(params.signal ? { signal: params.signal } : {}),
    clearPendingPermissions:
      params.senderAgentId === undefined ? params.clearPendingPermissions : false,
    allowShellEscape: params.senderAgentId === undefined && params.allowShellEscape === true,
    runOptions,
  });
}

export async function startCreatedAgentInitialPrompt(
  params: StartCreatedAgentInitialPromptParams,
): Promise<ManagedAgent> {
  const currentSnapshot = params.agentManager.getAgent(params.agentId) ?? params.snapshot ?? null;
  if (!currentSnapshot) {
    throw new Error(`Agent ${params.agentId} not found`);
  }

  if (params.prompt === null) {
    return currentSnapshot;
  }

  const dispatchResult = await startAgentRun(
    params.agentManager,
    params.agentId,
    params.prompt,
    params.logger,
    {
      runOptions: params.runOptions,
    },
  );

  if (dispatchResult.disposition === "turn_started") {
    await waitForAgentRunStartWithTimeout(params.agentManager, params.agentId);
  }

  const refreshedSnapshot = params.agentManager.getAgent(params.agentId) ?? params.snapshot ?? null;
  if (!refreshedSnapshot) {
    throw new Error(`Agent ${params.agentId} not found`);
  }
  return refreshedSnapshot;
}

export interface SetupFinishNotificationParams {
  agentManager: AgentManager;
  agentStorage: AgentStorage;
  childAgentId: string;
  callerAgentId: string;
  requireParentOwnership?: boolean;
  logger: Logger;
}

type FinishNotificationReason = "finished" | "errored" | "needs permission" | "was closed";

const FINISH_NOTIFICATION_MESSAGE_LIMIT = 4000;

interface FinishNotificationBodyInput {
  childAgentId: string;
  title: string;
  reason: FinishNotificationReason;
  lastAssistantMessage: string | null;
  permissionRequest?: AgentPermissionRequest;
}

function formatFinishNotificationBody(params: FinishNotificationBodyInput): string {
  const statusLine = `Agent ${params.childAgentId} (${params.title}) ${params.reason}.`;
  const sections = [statusLine];
  if (params.reason === "needs permission" && params.permissionRequest) {
    sections.push(
      "Respond with `respond_to_permission` using the `agentId` and `requestId` below.",
      `<permission-request>\n${JSON.stringify(
        {
          agentId: params.childAgentId,
          requestId: params.permissionRequest.id,
          request: params.permissionRequest,
        },
        null,
        2,
      )}\n</permission-request>`,
    );
  }
  let lastAssistantMessage = params.lastAssistantMessage?.trim();
  if (lastAssistantMessage) {
    if (lastAssistantMessage.length > FINISH_NOTIFICATION_MESSAGE_LIMIT) {
      const omitted = lastAssistantMessage.length - FINISH_NOTIFICATION_MESSAGE_LIMIT;
      lastAssistantMessage = `${lastAssistantMessage.slice(0, FINISH_NOTIFICATION_MESSAGE_LIMIT)}\n[truncated ${omitted} chars; use get_agent_activity for the full response]`;
    }
    sections.push(`<agent-response>\n${lastAssistantMessage}\n</agent-response>`);
  }
  return sections.join("\n\n");
}

interface NotifySafelyOptions {
  terminal?: boolean;
  permissionRequest?: AgentPermissionRequest;
}

export function setupFinishNotification(params: SetupFinishNotificationParams): void {
  const {
    agentManager,
    agentStorage,
    childAgentId,
    callerAgentId,
    requireParentOwnership = false,
    logger,
  } = params;
  let hasSeenRunning = false;
  let stopped = false;
  const notifiedPermissionRequestIds = new Set<string>();
  let unsubscribe: (() => void) | null = null;
  let notificationQueue = Promise.resolve();

  function stop(): void {
    if (stopped) return;
    stopped = true;
    unsubscribe?.();
  }

  async function notify(
    reason: FinishNotificationReason,
    permissionRequest?: AgentPermissionRequest,
  ): Promise<void> {
    const callerRecord = await agentStorage.get(callerAgentId);
    if (callerRecord?.archivedAt) {
      return;
    }

    const record = await agentStorage.get(childAgentId);
    if (requireParentOwnership && getParentAgentIdFromLabels(record?.labels) !== callerAgentId) {
      return;
    }
    const title = record?.title ?? childAgentId;
    const lastAssistantMessage = await agentManager.getLastAssistantMessage(childAgentId);
    const body = formatFinishNotificationBody({
      childAgentId,
      title,
      reason,
      lastAssistantMessage,
      permissionRequest,
    });

    await sendPromptToAgent({
      agentManager,
      agentStorage,
      agentId: callerAgentId,
      prompt: formatSystemNotificationPrompt(body),
      activeTurnBehavior: "steer",
      unarchive: false,
      logger,
    });
  }

  function notifySafely(reason: FinishNotificationReason, options: NotifySafelyOptions = {}): void {
    if (stopped) return;
    if (options.terminal ?? true) stop();
    notificationQueue = notificationQueue
      .then(() => notify(reason, options.permissionRequest))
      .catch((error) => {
        logger.error(
          { err: error, childAgentId, callerAgentId, reason },
          "Failed to notify caller agent",
        );
      });
  }

  unsubscribe = agentManager.subscribe(
    (event) => {
      if (stopped) {
        return;
      }

      if (event.type === "agent_state") {
        for (const requestId of notifiedPermissionRequestIds) {
          if (!event.agent.pendingPermissions.has(requestId)) {
            notifiedPermissionRequestIds.delete(requestId);
          }
        }
        if (event.agent.lifecycle === "running") {
          if (event.agent.pendingPermissions.size === 0) {
            hasSeenRunning = true;
          }
          return;
        }
        if (event.agent.lifecycle === "error") {
          notifySafely("errored");
          return;
        }
        if (event.agent.lifecycle === "idle" && hasSeenRunning) {
          notifySafely("finished");
          return;
        }
        if (event.agent.lifecycle === "closed") {
          notifySafely("was closed");
          return;
        }
        return;
      }

      if (event.type === "timeline_replacement") {
        return;
      }

      if (event.event.type === "permission_requested") {
        // A permission pause is an intermediate checkpoint. Forget the run
        // observed before it so an idle state during follow-up startup cannot
        // masquerade as the final completion.
        hasSeenRunning = false;
        if (!notifiedPermissionRequestIds.has(event.event.request.id)) {
          notifiedPermissionRequestIds.add(event.event.request.id);
          notifySafely("needs permission", {
            terminal: false,
            permissionRequest: event.event.request,
          });
        }
        return;
      }

      if (event.event.type === "permission_resolved") {
        notifiedPermissionRequestIds.delete(event.event.requestId);
        const childAgent = agentManager.getAgent(childAgentId);
        if (childAgent?.pendingPermissions.size === 0) {
          hasSeenRunning = childAgent.lifecycle === "running";
        }
      }
    },
    { agentId: childAgentId, replayState: false },
  );

  // Check if the child is already running (catches the case where
  // the lifecycle flipped before our subscribe call was processed).
  // Do NOT treat an immediate "idle" as "finished" — the agent may
  // not have started yet (streamAgent sets a pending run before
  // transitioning to "running").
  const childSnapshot = agentManager.getAgent(childAgentId);
  if (!childSnapshot || childSnapshot.lifecycle === "closed") {
    stop();
    return;
  }
  if (childSnapshot.lifecycle === "running") {
    hasSeenRunning = true;
  } else if (childSnapshot.lifecycle === "error") {
    notifySafely("errored");
  }
}
