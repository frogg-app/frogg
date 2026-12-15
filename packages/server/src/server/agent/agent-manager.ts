import { persistPromptImages, promptImagesOf } from "./prompt-image-store.js";
import { resolveAgentCliEnv } from "./agent-cli-env.js";
import { AgentTurnFailedError } from "./provider-account-failure.js";
import { addTurnUsage } from "./usage-totals.js";
import { randomUUID } from "node:crypto";
import {
  emitShellEscapeRefusal,
  parseShellEscape,
  prependShellContext,
  shellEscape,
  shellEscapeRefusal,
} from "./shell-escape.js";
import type { SkillLaunchPolicy } from "../skills/catalog.js";
import { withBrandEnvAliases } from "../frogg-env.js";
import { resolve } from "node:path";
import { stat } from "node:fs/promises";
import {
  AGENT_LIFECYCLE_STATUSES,
  type AgentLifecycleStatus,
} from "@frogg/protocol/agent-lifecycle";
import {
  getParentAgentIdFromLabels,
  hasOpenAgentTab,
  isDelegatedAgent,
  isOpenAgentTabLabel,
  FORKED_FROM_AGENT_ID_LABEL,
  PARENT_AGENT_ID_LABEL,
} from "@frogg/protocol/agent-labels";
import { toSessionId } from "@frogg/protocol/session-id";
import type { Logger } from "pino";
import type { ProviderOptions, ToolPolicy } from "@frogg/protocol/agent-types";
import type { AgentSessionNotice } from "@frogg/protocol/messages";
import { z } from "zod";
import type { TerminalManager } from "../../terminal/terminal-manager.js";

import {
  getAgentStreamEventTurnId,
  type AgentCapabilityFlags,
  type AgentClient,
  type AgentCreateSessionOptions,
  type AgentResumeSessionOptions,
  type AgentFeature,
  type AgentLaunchContext,
  type AgentSlashCommand,
  type AgentMode,
  type AgentPermissionRequest,
  type AgentPermissionResponse,
  type AgentPermissionResult,
  type AgentPersistenceHandle,
  type DeleteNativeSessionInput,
  type DeleteNativeSessionResult,
  type NativeSessionFile,
  type NativeUploadScanResult,
  type AgentProviderNotice,
  type AgentPromptInput,
  type AgentProvider,
  type AgentRunOptions,
  type AgentSteerOptions,
  type AgentRunResult,
  type AgentSession,
  type AgentSessionConfig,
  type SteerResult,
  type AgentStreamEvent,
  type AgentMessageFailure,
  type AgentTimelineItem,
  type UserMessageImage,
  type AgentUsage,
  type AgentUsageTotals,
  type CleanCutMarker,
  type AgentRuntimeInfo,
  type ImportedTimelineEntry,
  type ImportableProviderSession,
  type ListImportableSessionsOptions,
} from "./agent-sdk-types.js";
import { buildArchivedAgentRecord, type ArchivedStoredAgentRecord } from "./agent-archive.js";
import type { StoredAgentRecord, AgentStorage } from "./agent-storage.js";
import type { UploadReferenceStore } from "../file-upload/upload-references.js";
import type { AgentOwner } from "./agent-owner.js";
import {
  InMemoryAgentTimelineStore,
  type SeedAgentTimelineOptions,
} from "./agent-timeline-store.js";
import type {
  AgentTimelineFetchOptions,
  AgentTimelineFetchResult,
  AgentTimelineRow,
  AgentTimelineStore,
} from "./agent-timeline-store-types.js";
import {
  AGENT_STREAM_COALESCE_DEFAULT_WINDOW_MS,
  AgentStreamCoalescer,
} from "./agent-stream-coalescer.js";
import { limitAgentTimelineItemContent } from "./agent-timeline-content.js";
import {
  AgentRunState,
  type ForegroundTurnWaiter,
  type PendingForegroundRun,
} from "./agent-run-state.js";
import { invokeRewindCapability, type RewindMode } from "./rewind/rewind.js";
import { selectForkFirstExcludedUserRow } from "./activity-curator.js";
import { isSystemInjectedEnvelope } from "./agent-prompt.js";
import { stripInternalFroggMcpServer, withRuntimeFroggMcpServer } from "./runtime-mcp-config.js";
import { applyChatLaunchConfig, isChatCwd, sanitizeChatSessionConfig } from "./chat-profile.js";
import { resolveCreateAgentTitles, stripTitleQuoteMarkers } from "./create-agent-title.js";
import {
  cleanCutMarkerFromMetadata,
  parseCleanCutPreamble,
  prependCleanCutSummary,
} from "./clean-cut.js";
import type { FroggToolCatalogFactory } from "./tools/types.js";
import {
  ProviderSubagentStore,
  type ProviderSubagentDescriptor,
  type ProviderSubagentStoreEvent,
} from "./provider-subagents/store.js";

const RELOAD_SESSION_CLOSE_TIMEOUT_MS = 3_000;
const INTERRUPT_SESSION_TIMEOUT_MS = 2_000;
const STORED_AGENT_CAPABILITIES: AgentCapabilityFlags = {
  supportsStreaming: false,
  supportsSessionPersistence: true,
  supportsDynamicModes: false,
  supportsMcpServers: false,
  supportsReasoningStream: false,
  supportsToolInvocations: true,
  supportsRewindConversation: false,
  supportsRewindFiles: false,
  supportsRewindBoth: false,
};

type TimeoutResult = "completed" | "timed_out";

/** The parts of a stored agent that locate its provider session. */
export interface NativeSessionRecord {
  id: string;
  provider: AgentProvider;
  cwd: string;
  persistence?: AgentPersistenceHandle | null;
  providerAccountId?: string | null;
}

function promptCarriesUploads(prompt: AgentPromptInput): boolean {
  return typeof prompt !== "string" && prompt.some((block) => block.type === "uploaded_file");
}

function submittedPromptText(prompt: AgentPromptInput): string {
  if (typeof prompt === "string") {
    return prompt;
  }
  return prompt
    .flatMap((block) => (block.type === "text" && !("mimeType" in block) ? [block.text] : []))
    .join("\n")
    .trim();
}

export class AgentManagerShuttingDownError extends Error {
  constructor() {
    super("Agent manager is shutting down");
    this.name = "AgentManagerShuttingDownError";
  }
}

export interface AgentBranchTarget {
  workspaceId?: string;
  /** Overrides the provider's fork title ("<title> (fork)"). */
  title?: string;
  modeId?: string;
  labels?: Record<string, string>;
  /** Extra launch environment for the branch, like `run --env`. */
  env?: Record<string, string>;
  /** Refuse to branch while the source is running or waiting on a permission. */
  requireIdle?: boolean;
}

export class AgentBranchUnsupportedError extends Error {
  constructor(provider: AgentProvider) {
    super(`Provider '${provider}' cannot branch a conversation natively`);
    this.name = "AgentBranchUnsupportedError";
  }
}

export class AgentBranchBusyError extends Error {
  constructor(agentId: string, reason: "running" | "permission") {
    super(
      reason === "permission"
        ? `Agent ${agentId} is waiting on a permission prompt; fork it once it is idle`
        : `Agent ${agentId} is running; fork it once it is idle`,
    );
    this.name = "AgentBranchBusyError";
  }
}

export class AgentRunCancellationError extends Error {
  constructor(agentId: string, action: "reload" | "replace" | "rewind" | "stop") {
    super(
      `Cannot ${action} agent ${agentId} because its active run cancellation was not acknowledged`,
    );
    this.name = "AgentRunCancellationError";
  }
}

export type AgentRunCancellationResult =
  | { status: "not_running" }
  | { status: "settled" }
  | { status: "refused" };

interface PreparedSessionConfig {
  storedConfig: AgentSessionConfig;
  launchConfig: AgentSessionConfig;
}

interface NormalizeConfigOptions {
  resolveDefaultModel?: boolean;
  env?: Record<string, string>;
}

interface TimeoutOptions {
  operation: Promise<void>;
  timeoutMs: number;
  onLateError?: (error: unknown) => void;
}

function formatProviderList(providers: readonly string[]): string {
  return providers.length > 0 ? providers.join(", ") : "none";
}

function buildStoredAgentConfig(record: StoredAgentRecord): AgentSessionConfig {
  const config: AgentSessionConfig = {
    provider: record.provider,
    cwd: record.cwd,
  };
  if (!record.config) {
    return config;
  }
  if (record.config.modeId != null) config.modeId = record.config.modeId;
  if (record.config.model != null) config.model = record.config.model;
  if (record.config.thinkingOptionId != null) {
    config.thinkingOptionId = record.config.thinkingOptionId;
  }
  // COMPAT(perAgentProviderAccounts): `null` is meaningful (explicit provider
  // default), so this restores undefined-vs-null rather than truthiness.
  if (record.config.providerAccountId !== undefined) {
    config.providerAccountId = record.config.providerAccountId;
  }
  if (record.config.featureValues != null) {
    config.featureValues = record.config.featureValues;
  }
  if (record.config.providerOptions != null) {
    config.providerOptions = record.config.providerOptions;
  }
  if (record.config.toolPolicy != null) config.toolPolicy = record.config.toolPolicy;
  if (record.config.systemPrompt != null) {
    config.systemPrompt = record.config.systemPrompt;
  }
  if (record.config.mcpServers != null) config.mcpServers = record.config.mcpServers;
  return stripInternalFroggMcpServer(config);
}

export { AGENT_LIFECYCLE_STATUSES, type AgentLifecycleStatus };
export type {
  AgentTimelineCursor,
  AgentTimelineFetchDirection,
  AgentTimelineFetchOptions,
  AgentTimelineFetchResult,
  AgentTimelineRow,
  AgentTimelineWindow,
} from "./agent-timeline-store-types.js";

export type AgentManagerEvent =
  | { type: "agent_state"; agent: ManagedAgent }
  | { type: "provider_subagent"; event: ProviderSubagentStoreEvent }
  | { type: "timeline_replacement"; agentId: string; epoch: string }
  | {
      type: "agent_stream";
      agentId: string;
      event: AgentStreamEvent;
      seq?: number;
      epoch?: string;
      timestamp?: string;
    };

export type AgentSubscriber = (event: AgentManagerEvent) => void;

export interface SubscribeOptions {
  agentId?: string;
  replayState?: boolean;
}

interface HydrateTimelineOptions {
  force?: boolean;
  broadcast?: boolean | (() => boolean);
  broadcastTimeline?: boolean;
}

export type ImportablePersistedAgentQueryOptions = ListImportableSessionsOptions & {
  /**
   * When set, only providers in this set are scanned, in addition to the
   * built-in importable allowlist + enabled + non-derived rules.
   */
  providerFilter?: Set<string>;
};

export interface ManagedImportableProviderSession extends ImportableProviderSession {
  provider: AgentProvider;
}

export type AgentAttentionCallback = (params: {
  agentId: string;
  provider: AgentProvider;
  reason: "finished" | "error" | "permission";
}) => void;

export type AgentArchivedCallback = (agentId: string) => Promise<void> | void;

export interface ProviderAvailability {
  provider: AgentProvider;
  available: boolean;
  error: string | null;
}

interface AgentManagerRescueTimeouts {
  reloadSessionCloseMs?: number;
  interruptSessionMs?: number;
}

interface ProviderEnabledFlag {
  enabled: boolean;
  derivedFromProviderId?: string | null;
  validateOptions?: (options: ProviderOptions | undefined) => ProviderOptions | undefined;
  applyOptions?: (
    config: AgentSessionConfig,
    options: ProviderOptions | undefined,
  ) => AgentSessionConfig;
  applyToolPolicy?: (
    config: AgentSessionConfig,
    toolPolicy: ToolPolicy | undefined,
  ) => AgentSessionConfig;
}
type ProviderEnabledMap = Partial<Record<AgentProvider, ProviderEnabledFlag>>;
type ProviderClientMap = Partial<Record<AgentProvider, AgentClient>>;

export interface CreateAgentOptions {
  labels?: Record<string, string>;
  initialPrompt?: string;
  env?: Record<string, string>;
  persistSession?: boolean;
  initialTitle?: string | null;
  // undefined is an explicit decision: the agent never appears in the sidebar.
  workspaceId: string | undefined;
  owner?: AgentOwner;
  /** Pre-built rows (seq from 1) seeded into the timeline before any prompt runs. */
  timelineRows?: AgentTimelineRow[];
}

export interface AgentManagerOptions {
  clients?: ProviderClientMap;
  /**
   * COMPAT(perAgentProviderAccounts): resolves the env overlay for the provider
   * sign-in account an agent was launched with. Supplied by the provider
   * snapshot manager, which has already removed any key the user pinned in
   * `agents.providers.<id>.env` so config.json still wins.
   */
  resolveAgentProviderAccountEnv?: (
    provider: string,
    accountId: string | null | undefined,
  ) => {
    env: Record<string, string>;
    unknownAccountId?: string;
    resolvedAccountId?: string | null;
  };
  /**
   * COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
   * The models the agent's provider account permits, or undefined for no
   * restriction. Enforced on every create and resume, so a model an account
   * lost access to cannot be resumed into.
   */
  resolveProviderAccountAllowedModels?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string[] | undefined;
  /**
   * COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19.
   * The system prompt the agent's provider account appends after the daemon's.
   */
  resolveProviderAccountSystemPrompt?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string | undefined;
  /**
   * COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
   * The config directory an account's provider process reads, so a transfer can
   * put the conversation where the account it moves to will look for it.
   */
  resolveProviderAccountConfigDir?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string | undefined;
  /** COMPAT(agentDelete): every config directory the provider's accounts use. */
  listProviderAccountConfigDirs?: (provider: string) => string[];
  providerDefinitions?: ProviderEnabledMap;
  idFactory?: () => string;
  registry?: AgentStorage;
  onAgentAttention?: AgentAttentionCallback;
  onWorkspaceStateMayHaveChanged?: (params: { cwd: string }) => void;
  /** A turn ended or a tool call that can touch files completed; recompute worktree git state. */
  onWorkspaceFilesMayHaveChanged?: (params: { cwd: string }) => void;
  durableTimelineStore?: AgentTimelineStore;
  terminalManager?: TerminalManager | null;
  mcpBaseUrl?: string;
  mcpAuthToken?: string;
  /** Root of the chat directories; agents inside it launch with the chat profile. */
  chatsRoot?: string;
  /** Which agents sent each upload, so deleting a conversation can remove its own uploads. */
  uploadReferences?: UploadReferenceStore;
  froggToolsEnabled?: boolean;
  /** The host's current skill choices, read at every launch. */
  resolveSkillLaunchPolicy?: () => SkillLaunchPolicy;
  froggToolCatalogFactory?: FroggToolCatalogFactory;
  appendSystemPrompt?: string;
  /** Built-in context added to every non-chat agent ahead of `appendSystemPrompt`. */
  builtInSystemPrompt?: string;
  /** Extra context for a non-chat agent launching in `cwd`, read at every launch. */
  resolveWorkspaceSystemPrompt?: (cwd: string) => string | null;
  agentStreamCoalesceWindowMs?: number;
  rescueTimeouts?: AgentManagerRescueTimeouts;
  beforeSteerUnavailableFallback?: (input: {
    agentId: string;
    expectedTurnId: string;
  }) => Promise<void>;
  logger: Logger;
}

export type ActiveTurnSteerDispatchResult =
  | { status: "inactive" | "steered" }
  | { status: "replaced"; iterator: AsyncGenerator<AgentStreamEvent> };

function stripSteerOptions(options?: AgentSteerOptions): AgentRunOptions | undefined {
  if (!options) return undefined;
  const { clearPendingPermissions: _, ...runOptions } = options;
  return runOptions;
}

export interface WaitForAgentOptions {
  signal?: AbortSignal;
  waitForActive?: boolean;
}

export interface WaitForAgentResult {
  status: AgentLifecycleStatus;
  permission: AgentPermissionRequest | null;
  lastMessage: string | null;
}

export interface WaitForAgentStartOptions {
  signal?: AbortSignal;
}

type AttentionState =
  | { requiresAttention: false }
  | {
      requiresAttention: true;
      attentionReason: "finished" | "error" | "permission";
      attentionTimestamp: Date;
    };

function resolveInitialAttention(input: AttentionState | undefined): AttentionState {
  if (input == null || !input.requiresAttention) {
    return { requiresAttention: false };
  }
  return {
    requiresAttention: true,
    attentionReason: input.attentionReason,
    attentionTimestamp: new Date(input.attentionTimestamp),
  };
}

interface StreamEventFlags {
  shouldDispatchEvent: boolean;
  shouldNotifyWaiters: boolean;
}

type ActiveTurnTerminalDisposition = "closed_current" | "stale" | "untracked";

interface HandleStreamEventOptions {
  fromHistory?: boolean;
}

export interface AgentAutoResumeState {
  resumeAt: Date;
  resetsAt: Date | null;
  detectedAt: Date;
}

interface ManagedAgentBase {
  id: string;
  provider: AgentProvider;
  cwd: string;
  /**
   * Workspace this agent belongs to, stamped at creation. Independent of cwd:
   * cwd answers "where does it run", workspaceId answers "which workspace owns it".
   * Null/undefined for legacy agents created before ownership stamping.
   */
  workspaceId?: string;
  owner?: AgentOwner;
  capabilities: AgentCapabilityFlags;
  config: AgentSessionConfig;
  runtimeInfo?: AgentRuntimeInfo;
  createdAt: Date;
  updatedAt: Date;
  availableModes: AgentMode[];
  features?: AgentFeature[];
  currentModeId: string | null;
  pendingPermissions: Map<string, AgentPermissionRequest>;
  bufferedPermissionResolutions: Map<
    string,
    Extract<AgentStreamEvent, { type: "permission_resolved" }>
  >;
  inFlightPermissionResponses: Set<string>;
  pendingReplacement: boolean;
  persistence: AgentPersistenceHandle | null;
  historyPrimed: boolean;
  lastUserMessageAt: Date | null;
  activeTurnId: string | null;
  activeTurnStartedAt: Date | null;
  lastUsage?: AgentUsage;
  /** Usage summed over every completed turn; see AgentUsageTotals. */
  usageTotals?: AgentUsageTotals;
  /**
   * COMPAT(lastUsageAt): added in v1.5.44. When the provider last reported
   * usage — the last time the context actually went to the model. Persisted so
   * cache-expiry warnings survive a daemon restart.
   */
  lastUsageAt?: Date | null;
  lastError?: string;
  attention: AttentionState;
  /** A resume prompt queued for after the provider's usage limit resets; see usage-limit-auto-resume. */
  autoResume?: AgentAutoResumeState | null;
  /** Active structured session notices (e.g. unavailable MCP servers), keyed by notice id. */
  sessionNotices?: Map<string, AgentSessionNotice>;
  foregroundTurnWaiters: Set<ForegroundTurnWaiter>;
  finalizedForegroundTurnIds: Set<string>;
  unsubscribeSession: (() => void) | null;
  /**
   * Internal agents are hidden from listings and don't trigger notifications.
   */
  internal?: boolean;
  /**
   * User-defined labels for categorizing agents (e.g., { surface: "workspace" }).
   */
  labels: Record<string, string>;
}

export type IdleReloadStatus = "reloaded" | "queued" | "failed" | "skipped";

export interface IdleReloadResult {
  agentId: string;
  status: IdleReloadStatus;
  error?: string;
}

interface PendingIdleReload {
  promise: Promise<IdleReloadResult>;
  resolve: (result: IdleReloadResult) => void;
}

type ManagedAgentWithSession = ManagedAgentBase & {
  session: AgentSession;
};

type ManagedAgentInitializing = ManagedAgentWithSession & {
  lifecycle: "initializing";
  activeForegroundTurnId: null;
};

type ManagedAgentIdle = ManagedAgentWithSession & {
  lifecycle: "idle";
  activeForegroundTurnId: null;
};

type ManagedAgentRunning = ManagedAgentWithSession & {
  lifecycle: "running";
  activeForegroundTurnId: string | null;
};

type ManagedAgentError = ManagedAgentWithSession & {
  lifecycle: "error";
  activeForegroundTurnId: null;
  lastError: string;
};

type ManagedAgentClosed = ManagedAgentBase & {
  lifecycle: "closed";
  session: null;
  activeForegroundTurnId: null;
};

export type ManagedAgent =
  | ManagedAgentInitializing
  | ManagedAgentIdle
  | ManagedAgentRunning
  | ManagedAgentError
  | ManagedAgentClosed;

export interface AgentMetricsSnapshot {
  total: number;
  subscriptionCount: number;
  byLifecycle: Record<string, number>;
  withActiveForegroundTurn: number;
  timelineStats: {
    totalItems: number;
    maxItemsPerAgent: number;
  };
}

type ActiveManagedAgent =
  | ManagedAgentInitializing
  | ManagedAgentIdle
  | ManagedAgentRunning
  | ManagedAgentError;

type LiveManagedAgent = ActiveManagedAgent;
type AgentLabelPatch = Record<string, string | null>;

function attachManagedTurnIdentity(
  agent: ActiveManagedAgent,
  event: AgentStreamEvent,
  fromHistory: boolean,
): { event: AgentStreamEvent; turnId: string | undefined } {
  const existingTurnId = getAgentStreamEventTurnId(event);
  if (fromHistory || existingTurnId !== undefined) {
    return { event, turnId: existingTurnId };
  }
  switch (event.type) {
    case "turn_started": {
      const turnId =
        agent.activeForegroundTurnId ?? agent.activeTurnId ?? `autonomous-${randomUUID()}`;
      return { event: { ...event, turnId }, turnId };
    }
    case "turn_completed":
    case "turn_failed":
    case "turn_canceled": {
      const turnId = agent.activeForegroundTurnId ?? agent.activeTurnId ?? undefined;
      return turnId ? { event: { ...event, turnId }, turnId } : { event, turnId };
    }
    case "timeline": {
      // Live provider items belong to the foreground turn that owns their dispatch.
      // Provider history deliberately keeps absent IDs because it has no daemon turn identity.
      const turnId = agent.activeForegroundTurnId ?? agent.activeTurnId ?? undefined;
      return turnId ? { event: { ...event, turnId }, turnId } : { event, turnId };
    }
    default:
      return { event, turnId: undefined };
  }
}

function limitAgentStreamEventContent(event: AgentStreamEvent): AgentStreamEvent {
  return event.type === "timeline"
    ? { ...event, item: limitAgentTimelineItemContent(event.item) }
    : event;
}

interface WriteLabelsResult {
  record: StoredAgentRecord | null;
  live: boolean;
}

interface AgentMetadataPatch {
  title?: string;
  labels?: AgentLabelPatch;
}

const SYSTEM_ERROR_PREFIX = "[System Error]";

function attachPersistenceCwd(
  handle: AgentPersistenceHandle | null,
  cwd: string,
): AgentPersistenceHandle | null {
  if (!handle) {
    return null;
  }
  return {
    ...handle,
    metadata: {
      ...handle.metadata,
      cwd,
    },
  };
}

interface SubscriptionRecord {
  callback: AgentSubscriber;
  agentId: string | null;
}

interface SteerEventBarrier {
  events: AgentStreamEvent[];
}

const BUSY_STATUSES: Set<AgentLifecycleStatus> = new Set(["initializing", "running"]);
const AgentIdSchema = z.guid();

function isAgentBusy(status: AgentLifecycleStatus): boolean {
  return BUSY_STATUSES.has(status);
}

function isTurnTerminalEvent(event: AgentStreamEvent): boolean {
  return (
    event.type === "turn_completed" ||
    event.type === "turn_failed" ||
    event.type === "turn_canceled"
  );
}

function abortMessage(reason: unknown, fallbackMessage: string): string {
  if (typeof reason === "string") return reason;
  if (reason instanceof Error) return reason.message;
  return fallbackMessage;
}

function createAbortError(signal: AbortSignal | undefined, fallbackMessage: string): Error {
  const message = abortMessage(signal?.reason, fallbackMessage);
  return Object.assign(new Error(message), { name: "AbortError" });
}

function validateAgentId(agentId: string, source: string): string {
  const result = AgentIdSchema.safeParse(agentId);
  if (!result.success) {
    throw new Error(`${source}: agentId must be a UUID`);
  }
  return result.data;
}

function applyLabelPatch(
  labels: Record<string, string>,
  patch: AgentLabelPatch,
): Record<string, string> {
  const nextLabels = { ...labels };
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) {
      delete nextLabels[key];
    } else {
      nextLabels[key] = value;
    }
  }
  return nextLabels;
}

function buildExplicitTimelineSeedForRegister(
  now: Date,
  options:
    | {
        timeline?: AgentTimelineItem[];
        timelineRows?: AgentTimelineRow[];
        timelineNextSeq?: number;
        createdAt?: Date;
        updatedAt?: Date;
      }
    | undefined,
): SeedAgentTimelineOptions | null {
  const hasTimeline = Boolean(options?.timeline?.length);
  const hasTimelineRows = Boolean(options?.timelineRows?.length);
  const hasTimelineNextSeq = options?.timelineNextSeq !== undefined;
  if (!hasTimeline && !hasTimelineRows && !hasTimelineNextSeq) {
    return null;
  }
  return {
    items: options?.timeline,
    rows: options?.timelineRows,
    nextSeq: options?.timelineNextSeq,
    timestamp: (options?.updatedAt ?? options?.createdAt ?? now).toISOString(),
  };
}

type TimelineStreamEvent = Extract<AgentStreamEvent, { type: "timeline" }>;

/** How many clean cuts back a timeline is rebuilt; a guard against a looping chain. */
const MAX_CLEAN_CUT_CHAIN = 50;

async function collectSessionHistory(session: AgentSession): Promise<{
  timelineEvents: TimelineStreamEvent[];
  providerSubagentEvents: Extract<AgentStreamEvent, { type: "provider_subagent" }>[];
}> {
  const timelineEvents: TimelineStreamEvent[] = [];
  const providerSubagentEvents: Extract<AgentStreamEvent, { type: "provider_subagent" }>[] = [];
  for await (const rawEvent of session.streamHistory()) {
    const event = limitAgentStreamEventContent(rawEvent);
    if (event.type === "timeline") {
      if (event.item.type === "user_message" && isSystemInjectedEnvelope(event.item.text)) {
        continue;
      }
      timelineEvents.push(event);
    } else if (event.type === "provider_subagent") {
      providerSubagentEvents.push(event);
    }
  }
  return { timelineEvents, providerSubagentEvents };
}

/**
 * Strips the clean cut preamble from a conversation's first user message and
 * returns the cut it described, when there was one.
 */
function stripCleanCutPreamble(events: readonly TimelineStreamEvent[]): {
  events: TimelineStreamEvent[];
  marker: CleanCutMarker | null;
} {
  const index = events.findIndex((event) => event.item.type === "user_message");
  const first = index >= 0 ? events[index] : undefined;
  if (!first || first.item.type !== "user_message") return { events: [...events], marker: null };
  const parsed = parseCleanCutPreamble(first.item.text);
  if (!parsed) return { events: [...events], marker: null };
  const next = [...events];
  next[index] = { ...first, item: { ...first.item, text: parsed.userText } };
  const marker = parsed.metadata
    ? cleanCutMarkerFromMetadata(parsed.metadata, parsed.summary)
    : { summary: parsed.summary };
  return { events: next, marker };
}

function buildImportedTimelineRows(entries: readonly ImportedTimelineEntry[]): AgentTimelineRow[] {
  const rows: AgentTimelineRow[] = [];
  for (const entry of entries) {
    if (entry.item.type === "user_message" && isSystemInjectedEnvelope(entry.item.text)) {
      continue;
    }
    rows.push({
      seq: rows.length + 1,
      timestamp: entry.timestamp ?? new Date().toISOString(),
      item: limitAgentTimelineItemContent(entry.item),
    });
  }
  return rows;
}

function resolveImportedAgentTitle(
  config: AgentSessionConfig,
  timelineRows: readonly AgentTimelineRow[],
): string | null {
  const initialPrompt = getFirstUserMessageTextFromRows(timelineRows);
  if (!initialPrompt) {
    return null;
  }
  const { explicitTitle, provisionalTitle } = resolveCreateAgentTitles({
    configTitle: config.title,
    initialPrompt,
  });
  return explicitTitle ?? provisionalTitle ?? null;
}

function getFirstUserMessageTextFromRows(rows: readonly AgentTimelineRow[]): string | null {
  for (const row of rows) {
    const item = row.item;
    if (item.type !== "user_message") {
      continue;
    }
    const text = item.text.trim();
    if (text) {
      return text;
    }
  }
  return null;
}

function shouldDetachFromArchivedParent(
  parent: StoredAgentRecord,
  child: StoredAgentRecord,
): boolean {
  const isCrossWorkspace =
    parent.workspaceId !== undefined &&
    child.workspaceId !== undefined &&
    parent.workspaceId !== child.workspaceId;
  return isCrossWorkspace || hasOpenAgentTab(child.labels);
}

function detachedAgentLabelPatch(labels: Record<string, string>): AgentLabelPatch {
  const patch: AgentLabelPatch = { [PARENT_AGENT_ID_LABEL]: null };
  for (const label of Object.keys(labels)) {
    if (isOpenAgentTabLabel(label)) {
      patch[label] = null;
    }
  }
  return patch;
}

export class AgentManager {
  private readonly clients = new Map<AgentProvider, AgentClient>();
  private readonly resolveProviderAccountAllowedModels?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string[] | undefined;
  private readonly resolveAgentProviderAccountEnv?: (
    provider: string,
    accountId: string | null | undefined,
  ) => {
    env: Record<string, string>;
    unknownAccountId?: string;
    resolvedAccountId?: string | null;
  };
  private readonly providerEnabled = new Map<AgentProvider, boolean>();
  private readonly providerDefinitions = new Map<AgentProvider, ProviderEnabledFlag>();
  private readonly agents = new Map<string, LiveManagedAgent>();
  /** Output of `!cmd` runs not yet handed to the model; it rides along with the next turn. */
  private readonly pendingShellContext = new Map<string, string[]>();
  private readonly timelineStore = new InMemoryAgentTimelineStore();
  private readonly providerSubagents = new ProviderSubagentStore();
  private readonly agentsAwaitingInitialSnapshotPersist = new Set<string>();
  private readonly sessionEventTails = new Map<string, Promise<void>>();
  private readonly steerEventBarriers = new Map<string, SteerEventBarrier>();
  private readonly foregroundMutationTails = new Map<string, Promise<void>>();
  private readonly runs = new AgentRunState((agentId) => {
    if (this.pendingIdleReloads.has(agentId)) {
      queueMicrotask(() => this.checkPendingIdleReload(agentId));
    }
  });
  /** Agents flagged to reload at their next idle point; see requestReloadWhenIdle. */
  private readonly pendingIdleReloads = new Map<string, PendingIdleReload>();
  private readonly idleReloadsInProgress = new Set<string>();
  private readonly subscribers = new Set<SubscriptionRecord>();
  private readonly idFactory: () => string;
  private readonly registry?: AgentStorage;
  private readonly durableTimelineStore?: AgentTimelineStore;
  private readonly previousStatuses = new Map<string, AgentLifecycleStatus>();
  private readonly backgroundTasks = new Set<Promise<void>>();
  private readonly agentRegistrationTasks = new Set<Promise<void>>();
  private readonly inFlightAgentCloses = new Map<string, Promise<void>>();
  private readonly lifecycleMutationTails = new Map<string, Promise<void>>();
  private readonly agentStreamCoalescer: AgentStreamCoalescer;
  private mcpBaseUrl: string | null;
  private readonly mcpAuthToken: string | null;
  private readonly chatsRoot: string | undefined;
  private readonly uploadReferences: UploadReferenceStore | undefined;
  private froggToolsEnabled = true;
  private resolveSkillLaunchPolicy?: () => SkillLaunchPolicy;
  private froggToolCatalogFactory: FroggToolCatalogFactory | null = null;
  private appendSystemPrompt: string;
  private readonly builtInSystemPrompt: string;
  private readonly resolveWorkspaceSystemPrompt: AgentManagerOptions["resolveWorkspaceSystemPrompt"];
  private readonly resolveProviderAccountSystemPrompt?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string | undefined;
  private readonly resolveProviderAccountConfigDir?: (
    provider: string,
    accountId: string | null | undefined,
  ) => string | undefined;
  private readonly listProviderAccountConfigDirs?: (provider: string) => string[];
  private onAgentAttention?: AgentAttentionCallback;
  private onAgentArchived?: AgentArchivedCallback;
  private onWorkspaceStateMayHaveChanged?: (params: { cwd: string }) => void;
  private onWorkspaceFilesMayHaveChanged?: (params: { cwd: string }) => void;
  private logger: Logger;
  private readonly rescueTimeouts: Required<AgentManagerRescueTimeouts>;
  private readonly beforeSteerUnavailableFallback?: AgentManagerOptions["beforeSteerUnavailableFallback"];
  private acceptingAgentRegistrations = true;

  constructor(options: AgentManagerOptions) {
    this.idFactory = options?.idFactory ?? (() => randomUUID());
    this.registry = options?.registry;
    this.durableTimelineStore = options?.durableTimelineStore;
    this.onAgentAttention = options?.onAgentAttention;
    this.onWorkspaceStateMayHaveChanged = options?.onWorkspaceStateMayHaveChanged;
    this.onWorkspaceFilesMayHaveChanged = options?.onWorkspaceFilesMayHaveChanged;
    this.mcpBaseUrl = options?.mcpBaseUrl ?? null;
    this.mcpAuthToken = options?.mcpAuthToken ?? null;
    this.chatsRoot = options.chatsRoot;
    this.uploadReferences = options.uploadReferences;
    this.configureFroggTools(options);
    this.appendSystemPrompt = options.appendSystemPrompt ?? "";
    this.builtInSystemPrompt = options.builtInSystemPrompt ?? "";
    this.resolveWorkspaceSystemPrompt = options.resolveWorkspaceSystemPrompt;
    this.resolveProviderAccountSystemPrompt = options.resolveProviderAccountSystemPrompt;
    this.resolveProviderAccountConfigDir = options.resolveProviderAccountConfigDir;
    this.listProviderAccountConfigDirs = options.listProviderAccountConfigDirs;
    this.logger = options.logger.child({
      module: "agent",
      component: "agent-manager",
    });
    this.rescueTimeouts = {
      reloadSessionCloseMs:
        options.rescueTimeouts?.reloadSessionCloseMs ?? RELOAD_SESSION_CLOSE_TIMEOUT_MS,
      interruptSessionMs:
        options.rescueTimeouts?.interruptSessionMs ?? INTERRUPT_SESSION_TIMEOUT_MS,
    };
    this.beforeSteerUnavailableFallback = options.beforeSteerUnavailableFallback;
    this.resolveAgentProviderAccountEnv = options.resolveAgentProviderAccountEnv;
    this.resolveProviderAccountAllowedModels = options.resolveProviderAccountAllowedModels;
    this.agentStreamCoalescer = new AgentStreamCoalescer({
      windowMs: options.agentStreamCoalesceWindowMs ?? AGENT_STREAM_COALESCE_DEFAULT_WINDOW_MS,
      timers: { setTimeout, clearTimeout },
      onFlush: ({ agentId, item, provider, turnId }) => {
        const event = this.recordAndDispatchTimelineItem(agentId, item, provider, turnId);
        this.notifyForegroundTurnWaiters(agentId, event);
      },
    });
    this.updateProviderRegistry({
      providerDefinitions: options.providerDefinitions ?? {},
      clients: options.clients ?? {},
    });
  }

  private configureFroggTools(options: AgentManagerOptions): void {
    this.froggToolsEnabled = options.froggToolsEnabled ?? true;
    this.resolveSkillLaunchPolicy = options.resolveSkillLaunchPolicy;
    this.froggToolCatalogFactory = options.froggToolCatalogFactory ?? null;
  }

  registerClient(provider: AgentProvider, client: AgentClient): void {
    this.clients.set(provider, client);
  }

  updateProviderRegistry(input: {
    providerDefinitions: ProviderEnabledMap;
    clients: ProviderClientMap;
  }): void {
    this.providerEnabled.clear();
    this.providerDefinitions.clear();
    for (const [provider, definition] of Object.entries(input.providerDefinitions)) {
      if (definition) {
        this.providerEnabled.set(provider, definition.enabled);
        this.providerDefinitions.set(provider, definition);
      }
    }

    this.clients.clear();
    for (const [provider, client] of Object.entries(input.clients)) {
      if (client) {
        this.clients.set(provider, client);
      }
    }
  }

  getRegisteredProviderIds(): AgentProvider[] {
    return Array.from(this.clients.keys());
  }

  setAgentAttentionCallback(callback: AgentAttentionCallback): void {
    this.onAgentAttention = callback;
  }

  setAgentArchivedCallback(callback: AgentArchivedCallback): void {
    this.onAgentArchived = callback;
  }

  setMcpBaseUrl(url: string | null): void {
    this.mcpBaseUrl = url;
  }

  hasPendingAgentRegistrations(): boolean {
    return this.agentRegistrationTasks.size > 0;
  }

  prepareForShutdown(): void {
    this.acceptingAgentRegistrations = false;
  }

  setFroggToolsEnabled(enabled: boolean): void {
    this.froggToolsEnabled = enabled;
  }

  setFroggToolCatalogFactory(factory: FroggToolCatalogFactory | null): void {
    this.froggToolCatalogFactory = factory;
  }

  /**
   * Capability token the daemon's own MCP clients must present to the Agent MCP
   * endpoint when a daemon password is configured. Read by the per-client
   * session to authenticate its own MCP connection. Stays in the daemon — never
   * sent to remote clients.
   */
  getMcpAuthToken(): string | null {
    return this.mcpAuthToken;
  }

  setAppendSystemPrompt(prompt: string | null | undefined): void {
    this.appendSystemPrompt = prompt ?? "";
  }

  public getMetricsSnapshot(): AgentMetricsSnapshot {
    const byLifecycle: Record<string, number> = {};
    let withActiveForegroundTurn = 0;
    let totalItems = 0;
    let maxItemsPerAgent = 0;

    for (const agent of this.agents.values()) {
      byLifecycle[agent.lifecycle] = (byLifecycle[agent.lifecycle] ?? 0) + 1;

      if (agent.activeForegroundTurnId !== null) {
        withActiveForegroundTurn++;
      }

      if (!this.timelineStore.has(agent.id)) {
        continue;
      }

      const len = this.timelineStore.getItems(agent.id).length;
      totalItems += len;
      if (len > maxItemsPerAgent) {
        maxItemsPerAgent = len;
      }
    }

    return {
      total: this.agents.size,
      subscriptionCount: this.subscribers.size,
      byLifecycle,
      withActiveForegroundTurn,
      timelineStats: {
        totalItems,
        maxItemsPerAgent,
      },
    };
  }

  private touchUpdatedAt(agent: ManagedAgent): Date {
    const nowMs = Date.now();
    const previousMs = agent.updatedAt.getTime();
    const nextMs = nowMs > previousMs ? nowMs : previousMs + 1;
    const next = new Date(nextMs);
    agent.updatedAt = next;
    return next;
  }

  private nextStoredUpdatedAt(record: StoredAgentRecord): string {
    const previousMs = Date.parse(record.updatedAt);
    const nowMs = Date.now();
    const nextMs = nowMs > previousMs ? nowMs : previousMs + 1;
    return new Date(nextMs).toISOString();
  }

  hasInFlightRun(agentId: string): boolean {
    const agent = this.agents.get(agentId);
    if (!agent) {
      return false;
    }

    return (
      agent.lifecycle === "running" ||
      Boolean(agent.activeForegroundTurnId) ||
      this.runs.hasRun(agentId)
    );
  }

  subscribe(callback: AgentSubscriber, options?: SubscribeOptions): () => void {
    const targetAgentId =
      options?.agentId == null ? null : validateAgentId(options.agentId, "subscribe");
    const record: SubscriptionRecord = {
      callback,
      agentId: targetAgentId,
    };
    this.subscribers.add(record);

    if (options?.replayState !== false) {
      if (record.agentId) {
        const agent = this.agents.get(record.agentId);
        if (agent) {
          callback({
            type: "agent_state",
            agent: { ...agent },
          });
        }
      } else {
        // For global subscribers, skip internal agents during replay
        for (const agent of this.agents.values()) {
          if (agent.internal) {
            continue;
          }
          callback({
            type: "agent_state",
            agent: { ...agent },
          });
        }
      }
    }

    return () => {
      this.subscribers.delete(record);
    };
  }

  subscriptionCount(): number {
    return this.subscribers.size;
  }

  listAgents(): ManagedAgent[] {
    return Array.from(this.agents.values())
      .filter((agent) => !agent.internal)
      .map((agent) => Object.assign({}, agent));
  }

  async listImportableSessions(
    options?: ImportablePersistedAgentQueryOptions,
  ): Promise<ManagedImportableProviderSession[]> {
    const providerEntries = Array.from(this.clients.entries()).filter(
      ([provider, client]) =>
        client.capabilities.supportsSessionListing &&
        !!client.listImportableSessions &&
        this.isProviderImportable(provider, options?.providerFilter),
    );
    const sessionLists = await Promise.all(
      providerEntries.map(async ([provider, client]) => {
        try {
          return (
            await client.listImportableSessions!({
              limit: options?.limit,
              cwd: options?.cwd,
            })
          ).map((session) => Object.assign(session, { provider }));
        } catch (error) {
          this.logger.warn(
            { err: error, provider },
            "Failed to list importable sessions for provider",
          );
          return [];
        }
      }),
    );
    const sessions: ManagedImportableProviderSession[] = sessionLists.flat();

    const limit = options?.limit ?? 20;
    return sessions
      .sort((a, b) => b.lastActivityAt.getTime() - a.lastActivityAt.getTime())
      .slice(0, limit);
  }

  private isProviderImportable(
    provider: AgentProvider,
    providerFilter: Set<string> | undefined,
  ): boolean {
    if (this.providerEnabled.get(provider) === false) {
      return false;
    }
    if (providerFilter && !providerFilter.has(provider)) {
      return false;
    }
    return true;
  }

  async listProviderAvailability(): Promise<ProviderAvailability[]> {
    return Promise.all(
      Array.from(this.clients.keys()).map((provider) => this.getProviderAvailability(provider)),
    );
  }

  async getProviderAvailability(provider: AgentProvider): Promise<ProviderAvailability> {
    const client = this.clients.get(provider);
    if (!client) {
      return {
        provider,
        available: false,
        error: `No client registered for provider '${provider}'`,
      };
    }

    try {
      const available = await client.isAvailable();
      return {
        provider,
        available,
        error: null,
      };
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      this.logger.warn({ err: error, provider }, "Failed to check provider availability");
      return {
        provider,
        available: false,
        error: message,
      };
    }
  }

  async listDraftCommands(config: AgentSessionConfig): Promise<AgentSlashCommand[]> {
    const normalizedConfig = await this.normalizeConfig(config, {
      resolveDefaultModel: false,
    });
    const client = this.requireClient(normalizedConfig.provider);
    if (!normalizedConfig.model) {
      return [];
    }
    const available = await client.isAvailable();
    if (!available) {
      throw new Error(
        `Provider '${normalizedConfig.provider}' is not available. Please ensure the CLI is installed.`,
      );
    }

    if (client.listCommands) {
      return await client.listCommands(normalizedConfig);
    }

    const session = await client.createSession(normalizedConfig);
    try {
      if (!session.listCommands) {
        throw new Error(
          `Provider '${normalizedConfig.provider}' does not support listing commands`,
        );
      }
      return await session.listCommands();
    } finally {
      try {
        await session.close();
      } catch (error) {
        this.logger.warn(
          { err: error, provider: normalizedConfig.provider },
          "Failed to close draft command listing session",
        );
      }
    }
  }

  async listDraftFeatures(config: AgentSessionConfig): Promise<AgentFeature[]> {
    const normalizedConfig = await this.normalizeConfig(config, {
      resolveDefaultModel: false,
    });
    const client = this.requireClient(normalizedConfig.provider);
    if (!normalizedConfig.model && !client.listFeatures) {
      return [];
    }
    const available = await client.isAvailable();
    if (!available) {
      throw new Error(
        `Provider '${normalizedConfig.provider}' is not available. Please ensure the CLI is installed.`,
      );
    }

    if (client.listFeatures) {
      return await client.listFeatures(normalizedConfig);
    }

    const session = await client.createSession(normalizedConfig);
    try {
      return session.features ?? [];
    } finally {
      try {
        await session.close();
      } catch (error) {
        this.logger.warn(
          { err: error, provider: normalizedConfig.provider },
          "Failed to close draft feature listing session",
        );
      }
    }
  }

  getAgent(id: string): ManagedAgent | null {
    const agent = this.agents.get(id);
    return agent ? { ...agent } : null;
  }

  async waitForAgentClose(agentId: string): Promise<void> {
    await this.inFlightAgentCloses?.get(agentId)?.catch(() => undefined);
  }

  getTimeline(id: string): AgentTimelineItem[] {
    this.requireAgent(id);
    return this.timelineStore.getItems(id);
  }

  /**
   * The committed rows the daemon still holds for an agent, loaded or not. Empty when it holds
   * none (an agent that was never loaded this run, with no durable store).
   */
  async readRetainedTimelineRows(id: string): Promise<AgentTimelineRow[]> {
    if (this.durableTimelineStore) {
      return await this.durableTimelineStore.getCommittedRows(id);
    }
    return this.timelineStore.has(id) ? this.timelineStore.getRows(id) : [];
  }

  async getTimelineRows(id: string): Promise<AgentTimelineRow[]> {
    this.requireAgent(id);
    if (this.durableTimelineStore) {
      return await this.durableTimelineStore.getCommittedRows(id);
    }
    return this.timelineStore.getRows(id);
  }

  fetchTimeline(id: string, options?: AgentTimelineFetchOptions): AgentTimelineFetchResult {
    this.requireAgent(id);
    return this.timelineStore.fetch(id, options);
  }

  listProviderSubagents(parentAgentId: string): ProviderSubagentDescriptor[] {
    this.requirePublicAgent(parentAgentId);
    return this.providerSubagents.list(parentAgentId);
  }

  listProviderSubagentActivity(): ProviderSubagentDescriptor[] {
    const publicParentIds = new Set(
      Array.from(this.agents.values())
        .filter((agent) => !agent.internal)
        .map((agent) => agent.id),
    );
    return this.providerSubagents
      .listAll()
      .filter((subagent) => publicParentIds.has(subagent.parentAgentId));
  }

  getProviderSubagent(
    parentAgentId: string,
    subagentId: string,
  ): ProviderSubagentDescriptor | null {
    this.requirePublicAgent(parentAgentId);
    return this.providerSubagents.get(parentAgentId, subagentId);
  }

  fetchProviderSubagentTimeline(
    parentAgentId: string,
    subagentId: string,
    options?: AgentTimelineFetchOptions,
  ): AgentTimelineFetchResult {
    this.requirePublicAgent(parentAgentId);
    return this.providerSubagents.fetchTimeline(parentAgentId, subagentId, options);
  }

  createAgent(
    config: AgentSessionConfig,
    agentId: string | undefined,
    options: CreateAgentOptions,
  ): Promise<ManagedAgent> {
    return this.trackAgentRegistrationOperation(this.createAgentInternal(config, agentId, options));
  }

  private async createAgentInternal(
    config: AgentSessionConfig,
    agentId: string | undefined,
    options: CreateAgentOptions,
  ): Promise<ManagedAgent> {
    this.assertAcceptingAgentRegistrations();
    const resolvedAgentId = validateAgentId(agentId ?? this.idFactory(), "createAgent");
    await this.deleteAgentState(resolvedAgentId);
    const { storedConfig, launchConfig } = await this.prepareSessionConfig(
      config,
      resolvedAgentId,
      options?.env,
    );
    this.requireEnabledProvider(storedConfig.provider);
    const client = await this.requireAvailableClient({
      provider: storedConfig.provider,
    });
    const launchContext = await this.buildLaunchContext(
      resolvedAgentId,
      client,
      storedConfig,
      options?.env,
    );
    const providerLaunchConfig = this.resolveProviderLaunchConfig(launchConfig, launchContext);
    const createOptions = this.buildCreateSessionOptions(options);
    const session = await client.createSession(providerLaunchConfig, launchContext, createOptions);
    await this.requireExternalMcpSupport(session, storedConfig);
    return this.registerSession(session, storedConfig, resolvedAgentId, {
      labels: options.labels,
      initialTitle: options.initialTitle,
      workspaceId: options.workspaceId,
      owner: options.owner,
      historyPrimed: true,
      ...(options.timelineRows?.length
        ? {
            timelineRows: options.timelineRows,
            timelineNextSeq: options.timelineRows.length + 1,
          }
        : {}),
    });
  }

  private buildCreateSessionOptions(options?: {
    persistSession?: boolean;
  }): AgentCreateSessionOptions | undefined {
    return options?.persistSession === undefined
      ? undefined
      : { persistSession: options.persistSession };
  }

  // Reconstruct an agent from provider persistence. Callers should explicitly
  // hydrate timeline history after resume.
  resumeAgentFromPersistence(
    handle: AgentPersistenceHandle,
    overrides?: Partial<AgentSessionConfig>,
    agentId?: string,
    options?: {
      createdAt?: Date;
      updatedAt?: Date;
      lastUserMessageAt?: Date | null;
      labels?: Record<string, string>;
      workspaceId?: string;
      owner?: AgentOwner;
      env?: Record<string, string>;
      lastUsage?: AgentUsage;
      lastUsageAt?: Date | null;
      usageTotals?: AgentUsageTotals;
    },
    resumeOptions?: AgentResumeSessionOptions,
  ): Promise<ManagedAgent> {
    return this.trackAgentRegistrationOperation(
      this.resumeAgentFromPersistenceInternal(handle, overrides, agentId, options, resumeOptions),
    );
  }

  private async resumeAgentFromPersistenceInternal(
    handle: AgentPersistenceHandle,
    overrides?: Partial<AgentSessionConfig>,
    agentId?: string,
    options?: {
      createdAt?: Date;
      updatedAt?: Date;
      lastUserMessageAt?: Date | null;
      labels?: Record<string, string>;
      workspaceId?: string;
      owner?: AgentOwner;
      env?: Record<string, string>;
      lastUsage?: AgentUsage;
      lastUsageAt?: Date | null;
      usageTotals?: AgentUsageTotals;
    },
    resumeOptions?: AgentResumeSessionOptions,
  ): Promise<ManagedAgent> {
    this.assertAcceptingAgentRegistrations();
    const resolvedAgentId = validateAgentId(
      agentId ?? this.idFactory(),
      "resumeAgentFromPersistence",
    );
    const metadata = (handle.metadata ?? {}) as Partial<AgentSessionConfig>;
    const mergedConfig = {
      ...metadata,
      ...overrides,
      provider: handle.provider,
    } as AgentSessionConfig;
    const { env, ...registerOptions } = options ?? {};
    const { storedConfig, launchConfig } = await this.prepareSessionConfig(
      mergedConfig,
      resolvedAgentId,
      env,
    );

    const client = this.requireClient(handle.provider);
    const available = await client.isAvailable();
    if (!available) {
      throw new Error(
        `Provider '${handle.provider}' is not available. Please ensure the CLI is installed.`,
      );
    }
    const launchContext = await this.buildLaunchContext(resolvedAgentId, client, storedConfig, env);
    const providerLaunchConfig = this.resolveProviderLaunchConfig(launchConfig, launchContext);
    const session = await client.resumeSession(
      handle,
      providerLaunchConfig,
      launchContext,
      resumeOptions,
    );
    await this.requireExternalMcpSupport(session, storedConfig);
    return this.registerSession(session, storedConfig, resolvedAgentId, {
      ...registerOptions,
      persistence: handle,
    });
  }

  importProviderSession(input: {
    provider: AgentProvider;
    providerHandleId: string;
    cwd: string;
    workspaceId: string;
    labels?: Record<string, string>;
  }): Promise<ManagedAgent> {
    return this.trackAgentRegistrationOperation(this.importProviderSessionInternal(input));
  }

  private async importProviderSessionInternal(input: {
    provider: AgentProvider;
    providerHandleId: string;
    cwd: string;
    workspaceId: string;
    labels?: Record<string, string>;
  }): Promise<ManagedAgent> {
    this.assertAcceptingAgentRegistrations();
    const resolvedAgentId = validateAgentId(this.idFactory(), "importProviderSession");
    this.requireEnabledProvider(input.provider);

    const client = await this.requireAvailableClient({
      provider: input.provider,
    });
    if (!client.importSession) {
      throw new Error(`Provider '${input.provider}' does not support importing sessions`);
    }

    const { storedConfig, launchConfig } = await this.prepareSessionConfig(
      {
        provider: input.provider,
        cwd: input.cwd,
      },
      resolvedAgentId,
    );
    const launchContext = await this.buildLaunchContext(resolvedAgentId, client, storedConfig);
    const providerLaunchConfig = this.resolveProviderLaunchConfig(launchConfig, launchContext);
    const imported = await client.importSession(
      {
        providerHandleId: input.providerHandleId,
        cwd: input.cwd,
      },
      { config: providerLaunchConfig, storedConfig, launchContext },
    );
    let handedToRegistration = false;
    try {
      const importedConfig = await this.normalizeConfig(
        stripInternalFroggMcpServer(imported.config),
      );
      const timelineRows = buildImportedTimelineRows(imported.timeline);
      const initialTitle = resolveImportedAgentTitle(importedConfig, timelineRows);

      handedToRegistration = true;
      const agent = await this.registerSession(imported.session, importedConfig, resolvedAgentId, {
        labels: input.labels,
        workspaceId: input.workspaceId,
        timelineRows,
        timelineNextSeq: timelineRows.length + 1,
        persistence: imported.persistence,
        historyPrimed: true,
        initialTitle,
        publishWhenReady: true,
      });
      for (const event of imported.providerSubagentEvents ?? []) {
        const update = this.providerSubagents.apply(agent.id, event.provider, event.event);
        this.dispatch({ type: "provider_subagent", event: update });
      }
      return agent;
    } finally {
      if (!handedToRegistration) {
        await this.closeUnregisteredSession(imported.session);
      }
    }
  }

  /**
   * COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
   *
   * Moves a live agent onto another of its provider's accounts, conversation and
   * all: the provider's transcript is copied into the target account's config
   * directory and the session is reloaded against it, so the agent keeps its
   * timeline, its labels and its place in the workspace.
   *
   * `accountId` is two-valued, unlike the config field it writes: `null` is the
   * provider's implicit default account and a string names a stored one. There
   * is no "leave it alone" — that is not calling this.
   *
   * The reload is what rebinds the provider process to the new sign-in, because
   * the account only enters the picture as a launch-time env overlay. The
   * transcript has to be in place first: a resume that cannot find its history
   * would quietly come back as an empty conversation.
   */
  async transferAgentProviderAccount(
    agentId: string,
    accountId: string | null,
  ): Promise<ManagedAgent> {
    const existing = this.requireSessionAgent(agentId);
    const provider = existing.config.provider;
    if (existing.config.providerAccountId === accountId) {
      return existing;
    }

    const client = this.requireClient(provider);
    if (!client.relocateNativeSession) {
      throw new Error(
        `Conversations cannot be moved between "${provider}" accounts: the provider has no way to carry its history across.`,
      );
    }
    const handle = existing.persistence;
    if (!handle) {
      throw new Error("This agent has no provider session yet, so there is nothing to move.");
    }
    const cwd = existing.config.cwd;
    if (!cwd) {
      throw new Error("This agent has no working directory, so its history cannot be located.");
    }

    const fromConfigDir = this.resolveProviderAccountConfigDir?.(
      provider,
      existing.config.providerAccountId,
    );
    const toConfigDir = this.resolveProviderAccountConfigDir?.(provider, accountId);
    if (!fromConfigDir || !toConfigDir) {
      throw new Error(`Provider accounts are not enabled for "${provider}".`);
    }

    if (fromConfigDir !== toConfigDir) {
      await client.relocateNativeSession({
        handle,
        cwd,
        fromConfigDir,
        toConfigDir,
      });
    }

    this.logger.info(
      { agentId, provider, fromConfigDir, toConfigDir, accountId },
      "Transferring agent to another provider account",
    );
    return this.reloadAgentSession(agentId, { providerAccountId: accountId });
  }

  /**
   * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
   *
   * Ends the agent's provider conversation and starts a new, empty one in its
   * place, optionally on another provider, account or model. The Frogg timeline
   * is kept, so the user still sees the old conversation; the provider does not.
   * Priming the new conversation is the caller's job (see `clean-cut.ts`).
   *
   * Moving provider drops the old mode, thinking option and feature values:
   * their ids belong to the provider that defined them. The new provider's
   * defaults apply unless the overrides name replacements.
   */
  startFreshAgentSession(
    agentId: string,
    overrides: Partial<AgentSessionConfig>,
  ): Promise<ManagedAgent> {
    const existing = this.requireSessionAgent(agentId);
    const provider = overrides.provider ?? existing.config.provider;
    const crossProvider = provider !== existing.config.provider;
    const resolved: Partial<AgentSessionConfig> = {
      ...(crossProvider
        ? {
            modeId: undefined,
            model: undefined,
            thinkingOptionId: undefined,
            featureValues: undefined,
            providerAccountId: undefined,
          }
        : {}),
      ...overrides,
      provider,
    };
    return this.trackAgentRegistrationOperation(
      this.reloadAgentSessionInternal(agentId, resolved, { freshSession: true }),
    );
  }

  /**
   * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
   *
   * The summary a clean cut left for the next user message, or null once a user
   * message has followed it. Read from the timeline rather than held in memory
   * so a daemon restart between the cut and the next message keeps it.
   */
  /**
   * The clean cut whose summary still has to reach the provider (no user
   * message since it), with the transcripts of the conversations earlier cuts
   * ended, oldest first.
   */
  getPendingCleanCut(
    agentId: string,
  ): { marker: CleanCutMarker; earlierTranscriptPaths: string[] } | null {
    const items = this.timelineStore.getItems(agentId);
    let pending: CleanCutMarker | null = null;
    let pendingIndex = -1;
    for (let index = items.length - 1; index >= 0; index -= 1) {
      const item = items[index];
      if (item.type === "user_message") {
        return null;
      }
      if (item.type === "compaction" && item.cleanCut) {
        pending = item.cleanCut;
        pendingIndex = index;
        break;
      }
    }
    if (!pending) return null;
    const earlierTranscriptPaths: string[] = [];
    for (const item of items.slice(0, pendingIndex)) {
      const path = item.type === "compaction" ? item.cleanCut?.previousTranscriptPath : undefined;
      if (path) earlierTranscriptPaths.push(path);
    }
    return { marker: pending, earlierTranscriptPaths };
  }

  /**
   * Records a clean cut: in the timeline, and on the agent's stored record so
   * the conversations it ended can be put back after a restart.
   */
  async recordCleanCut(agentId: string, marker: CleanCutMarker): Promise<void> {
    await this.appendTimelineItem(agentId, {
      type: "compaction",
      status: "completed",
      trigger: "manual",
      cleanCut: marker,
    });
    try {
      await this.registry?.appendCleanCut(agentId, marker);
    } catch (error) {
      this.logger.warn(
        { err: error, agentId },
        "Failed to store the clean cut on the agent record",
      );
    }
  }

  // Hot-reload an active agent session with config overrides. By default the
  // in-memory timeline is preserved (used for voice-mode toggles and similar
  // config swaps). When `rehydrateFromDisk` is set, the timeline is wiped so a
  // new epoch is minted and provider history is re-streamed — this is what the
  // user-facing "Reload agent" action wants when the on-disk session was
  // mutated outside Frogg.
  reloadAgentSession(
    agentId: string,
    overrides?: Partial<AgentSessionConfig>,
    options?: { rehydrateFromDisk?: boolean },
  ): Promise<ManagedAgent> {
    const reload = this.trackAgentRegistrationOperation(
      this.reloadAgentSessionInternal(agentId, overrides, options),
    );
    // An explicit reload supersedes a queued "when idle" reload.
    const pending = this.pendingIdleReloads.get(agentId);
    if (pending && !this.idleReloadsInProgress.has(agentId)) {
      this.pendingIdleReloads.delete(agentId);
      reload.then(
        () => pending.resolve({ agentId, status: "reloaded" }),
        (error) =>
          pending.resolve({
            agentId,
            status: "failed",
            error: getIdleReloadError(error),
          }),
      );
    }
    return reload;
  }

  /**
   * Reload agents only when it is safe: an idle agent reloads now; a busy one
   * (in-flight run, pending permission, running provider subagents) is flagged
   * and reloads on its next transition to idle. Never cancels a run. Repeat
   * requests are idempotent. The queue is in memory only.
   *
   * Resolves once each agent has either reloaded, failed, been skipped, or been
   * queued; `completions` resolves per agent when its reload has really run.
   */
  async requestReloadWhenIdle(agentIds?: readonly string[]): Promise<{
    results: IdleReloadResult[];
    completions: Promise<IdleReloadResult>[];
  }> {
    const ids = agentIds
      ? Array.from(new Set(agentIds))
      : Array.from(this.agents.values())
          .filter((agent) => !agent.internal)
          .map((agent) => agent.id);
    const immediate: Promise<IdleReloadResult>[] = [];
    const completions: Promise<IdleReloadResult>[] = [];
    for (const agentId of ids) {
      const agent = this.agents.get(agentId);
      if (!agent || !isReloadableLifecycle(agent.lifecycle) || agent.internal) {
        immediate.push(Promise.resolve({ agentId, status: "skipped" }));
        continue;
      }
      if (this.registry) {
        const record = await this.registry.get(agentId).catch(() => null);
        if (record?.archivedAt) {
          immediate.push(Promise.resolve({ agentId, status: "skipped" }));
          continue;
        }
      }
      const existing = this.pendingIdleReloads.get(agentId);
      if (existing) {
        completions.push(existing.promise);
        immediate.push(Promise.resolve({ agentId, status: "queued" }));
        continue;
      }
      if (this.isSafeToReload(agentId)) {
        const done = this.executeIdleReload(agentId);
        completions.push(done);
        immediate.push(done);
        continue;
      }
      let resolvePending!: (result: IdleReloadResult) => void;
      const promise = new Promise<IdleReloadResult>((r) => {
        resolvePending = r;
      });
      this.pendingIdleReloads.set(agentId, {
        promise,
        resolve: resolvePending,
      });
      this.logger.info({ agentId }, "agent.manager.reload_when_idle.queued");
      completions.push(promise);
      immediate.push(Promise.resolve({ agentId, status: "queued" }));
    }
    return { results: await Promise.all(immediate), completions };
  }

  hasPendingIdleReload(agentId: string): boolean {
    return this.pendingIdleReloads.has(agentId);
  }

  private isSafeToReload(agentId: string): boolean {
    const agent = this.agents.get(agentId);
    if (!agent || (agent.lifecycle !== "idle" && agent.lifecycle !== "error")) {
      return false;
    }
    if (this.hasInFlightRun(agentId) || agent.pendingReplacement) {
      return false;
    }
    if (agent.pendingPermissions.size > 0) {
      return false;
    }
    return !this.providerSubagents.list(agentId).some((subagent) => subagent.status === "running");
  }

  private checkPendingIdleReload(agentId: string): void {
    const pending = this.pendingIdleReloads.get(agentId);
    if (!pending || this.idleReloadsInProgress.has(agentId)) {
      return;
    }
    const agent = this.agents.get(agentId);
    if (!agent || !isReloadableLifecycle(agent.lifecycle)) {
      this.pendingIdleReloads.delete(agentId);
      this.logger.info({ agentId }, "agent.manager.reload_when_idle.dropped");
      pending.resolve({ agentId, status: "skipped" });
      return;
    }
    if (!this.isSafeToReload(agentId)) {
      return;
    }
    this.pendingIdleReloads.delete(agentId);
    void this.executeIdleReload(agentId).then(pending.resolve);
  }

  // Callers check isSafeToReload synchronously right before this; the internal
  // reload re-checks hasInFlightRun synchronously before any await, so no run
  // can start in between and be cancelled.
  private async executeIdleReload(agentId: string): Promise<IdleReloadResult> {
    this.idleReloadsInProgress.add(agentId);
    try {
      if (!this.isSafeToReload(agentId)) {
        throw new Error("Agent became busy before its reload could run");
      }
      await this.reloadAgentSession(agentId);
      this.logger.info({ agentId }, "agent.manager.reload_when_idle.reloaded");
      return { agentId, status: "reloaded" };
    } catch (error) {
      this.logger.warn({ agentId, err: error }, "agent.manager.reload_when_idle.failed");
      return { agentId, status: "failed", error: getIdleReloadError(error) };
    } finally {
      this.idleReloadsInProgress.delete(agentId);
    }
  }

  private async reloadAgentSessionInternal(
    agentId: string,
    overrides?: Partial<AgentSessionConfig>,
    options?: { rehydrateFromDisk?: boolean; freshSession?: boolean },
  ): Promise<ManagedAgent> {
    this.assertAcceptingAgentRegistrations();
    let existing = this.requireSessionAgent(agentId);
    if (this.hasInFlightRun(agentId)) {
      await this.cancelAgentRunBefore(agentId, "reload");
      existing = this.requireSessionAgent(agentId);
    }
    const rehydrateFromDisk = options?.rehydrateFromDisk ?? false;
    const preservedHistoryPrimed = existing.historyPrimed;
    const {
      handle,
      provider,
      lastUsage: preservedLastUsage,
      lastUsageAt: preservedLastUsageAt,
    } = resolveReloadSource(existing, overrides, options?.freshSession ?? false);
    const preservedLastError = existing.lastError;
    const preservedAttention = existing.attention;
    const client = this.requireClient(provider);
    const refreshConfig = {
      ...existing.config,
      ...overrides,
      provider,
    } as AgentSessionConfig;
    const { storedConfig, launchConfig } = await this.prepareSessionConfig(refreshConfig, agentId);
    const launchContext = await this.buildLaunchContext(agentId, client, storedConfig);
    const providerLaunchConfig = this.resolveProviderLaunchConfig(launchConfig, launchContext);
    this.assertAcceptingAgentRegistrations();
    // Same provider, same capabilities: refuse an MCP config the live session
    // cannot honour before anything is closed.
    if (
      provider === existing.provider &&
      Object.keys(storedConfig.mcpServers ?? {}).length > 0 &&
      existing.session?.capabilities.supportsMcpServers !== true
    ) {
      throw new Error(`Provider '${storedConfig.provider}' does not support MCP servers`);
    }

    // Close the old session before starting the new one: both resume the same
    // provider session, and two live writers corrupt its transcript.
    this.cancelRunningProviderSubagents(agentId);
    const closedExisting = this.prepareAgentForClosure(existing, "agent reloaded");
    try {
      await this.persistSnapshot(closedExisting);
    } finally {
      await this.closeReloadedSession(existing.session, agentId);
    }

    const registration = {
      labels: existing.labels,
      workspaceId: existing.workspaceId,
      owner: existing.owner,
      createdAt: existing.createdAt,
      updatedAt: existing.updatedAt,
      lastUserMessageAt: existing.lastUserMessageAt,
      historyPrimed: rehydrateFromDisk ? false : preservedHistoryPrimed,
      lastUsage: preservedLastUsage,
      lastUsageAt: preservedLastUsageAt,
      usageTotals: existing.usageTotals,
      lastError: preservedLastError,
      attention: preservedAttention,
    };

    let session: AgentSession;
    try {
      session = handle
        ? await client.resumeSession(handle, providerLaunchConfig, launchContext)
        : await client.createSession(providerLaunchConfig, launchContext);
      await this.requireExternalMcpSupport(session, storedConfig);
    } catch (error) {
      await this.restoreAfterFailedReload(existing, agentId, registration);
      throw error;
    }

    let handedToRegistration = false;
    try {
      this.assertAcceptingAgentRegistrations();
      if (rehydrateFromDisk) {
        // Wipe the in-memory timeline so registerSession mints a new epoch and
        // hydrateTimelineFromProvider re-streams the freshly read provider history.
        this.timelineStore.delete(agentId);
        for (const event of this.providerSubagents.deleteParent(agentId)) {
          this.dispatch({ type: "provider_subagent", event });
        }
      }

      // Preserve existing labels and timeline during reload.
      handedToRegistration = true;
      return this.registerSession(session, storedConfig, agentId, registration);
    } finally {
      if (!handedToRegistration) {
        await this.closeUnregisteredSession(session);
      }
    }
  }

  /**
   * The old session is already closed when a reload's new session fails, so
   * bring the agent back on its previous config rather than leave it dead.
   */
  private async restoreAfterFailedReload(
    existing: ManagedAgent,
    agentId: string,
    registration: Parameters<AgentManager["registerSession"]>[3],
  ): Promise<void> {
    try {
      const client = this.requireClient(existing.persistence?.provider ?? existing.provider);
      const { storedConfig, launchConfig } = await this.prepareSessionConfig(
        existing.config as AgentSessionConfig,
        agentId,
      );
      const launchContext = await this.buildLaunchContext(agentId, client, storedConfig);
      const launch = this.resolveProviderLaunchConfig(launchConfig, launchContext);
      const session = existing.persistence
        ? await client.resumeSession(existing.persistence, launch, launchContext)
        : await client.createSession(launch, launchContext);
      this.registerSession(session, storedConfig, agentId, registration);
    } catch (error) {
      this.logger.warn({ err: error, agentId }, "Could not restore agent after a failed reload");
    }
  }

  private async closeReloadedSession(session: AgentSession, agentId: string): Promise<void> {
    try {
      const result = await this.waitWithTimeout({
        operation: session.close(),
        timeoutMs: this.rescueTimeouts.reloadSessionCloseMs,
        onLateError: (error) => {
          this.logger.warn(
            { err: error, agentId },
            "Previous session close failed after refresh timeout",
          );
        },
      });

      if (result === "timed_out") {
        this.logger.warn(
          { agentId, timeoutMs: this.rescueTimeouts.reloadSessionCloseMs },
          "Timed out closing previous session during refresh",
        );
      }
    } catch (error) {
      this.logger.warn({ err: error, agentId }, "Failed to close previous session during refresh");
    }
  }

  private async waitWithTimeout(options: TimeoutOptions): Promise<TimeoutResult> {
    let didTimeOut = false;
    let timer: NodeJS.Timeout | null = null;
    const operation = options.operation
      .then((): TimeoutResult => "completed")
      .catch((error) => {
        if (didTimeOut) {
          options.onLateError?.(error);
          return "timed_out" as const;
        }
        throw error;
      });

    try {
      return await Promise.race([
        operation,
        new Promise<TimeoutResult>((resolvePromise) => {
          timer = setTimeout(() => {
            didTimeOut = true;
            resolvePromise("timed_out");
          }, options.timeoutMs);
        }),
      ]);
    } finally {
      if (timer) {
        clearTimeout(timer);
      }
    }
  }

  closeAgent(agentId: string): Promise<void> {
    const existing = this.inFlightAgentCloses.get(agentId);
    if (existing) {
      return existing;
    }

    const close = this.closeAgentRuntime(agentId);
    this.inFlightAgentCloses.set(agentId, close);
    const clearClose = () => {
      if (this.inFlightAgentCloses.get(agentId) === close) {
        this.inFlightAgentCloses.delete(agentId);
      }
    };
    void close.then(clearClose, clearClose);
    return close;
  }

  private async closeAgentRuntime(agentId: string): Promise<void> {
    const agent = this.requireAgent(agentId);
    this.logger.trace(
      {
        agentId,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: agent.activeForegroundTurnId ?? undefined,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        pendingPermissions: agent.pendingPermissions.size,
      },
      "agent.manager.close.start",
    );
    await this.drainSessionEvents(agentId);
    this.cancelRunningProviderSubagents(agentId);
    const closedAgent = this.prepareAgentForClosure(agent, "agent closed");
    let closeError: unknown;
    try {
      await agent.session.close();
    } catch (error) {
      closeError = error;
    }

    let persistError: unknown;
    try {
      await this.persistSnapshot(closedAgent);
    } catch (error) {
      persistError = error;
    }
    this.emitClosedAgent(closedAgent, { persist: false });
    this.logger.trace(
      {
        agentId,
        provider: closedAgent.provider,
        sessionId: closedAgent.persistence?.sessionId ?? undefined,
      },
      "agent.manager.close.complete",
    );

    if (closeError !== undefined) {
      throw closeError;
    }
    if (persistError !== undefined) {
      throw persistError;
    }
  }

  private cancelRunningProviderSubagents(parentAgentId: string): void {
    for (const subagent of this.providerSubagents.list(parentAgentId)) {
      if (subagent.status !== "running") {
        continue;
      }
      const event = this.providerSubagents.apply(parentAgentId, subagent.provider, {
        type: "upsert",
        id: subagent.id,
        status: "canceled",
      });
      this.dispatch({ type: "provider_subagent", event });
    }
  }

  async archiveAgent(agentId: string): Promise<{ archivedAt: string }> {
    return this.runLifecycleMutation(agentId, () => this.archiveAgentUnlocked(agentId));
  }

  private async archiveAgentUnlocked(agentId: string): Promise<{ archivedAt: string }> {
    const agent = this.requireAgent(agentId);
    if (!this.registry) {
      throw new Error("Agent storage is not configured");
    }

    await this.registry.applySnapshot(agent, {
      internal: agent.internal,
    });
    const stored = await this.registry.get(agentId);
    if (!stored) {
      throw new Error(`Agent ${agentId} not found in storage after snapshot`);
    }

    const { archivedAt } = await this.markRecordArchived(stored);
    agent.updatedAt = new Date(archivedAt);
    await this.closeAgent(agentId);
    this.discardRetainedAgentState(agentId);

    await this.cascadeArchiveChildren(agentId);

    return { archivedAt };
  }

  // Children created via the MCP `create_agent` tool carry the parent-agent-id
  // label pointing back at the caller. Archiving the parent cascades to those
  // children so subagent fleets don't outlive their orchestrator. Detached
  // handoff agents omit this label, so they stand outside the cascade.
  private async cascadeArchiveChildren(parentAgentId: string): Promise<void> {
    const registry = this.registry;
    if (!registry) {
      return;
    }
    const records = await registry.list();
    const parent = records.find((record) => record.id === parentAgentId);
    if (!parent) {
      throw new Error(`Archived parent ${parentAgentId} not found in storage`);
    }
    for (const record of records) {
      if (record.archivedAt) {
        continue;
      }
      if (record.labels?.[PARENT_AGENT_ID_LABEL] !== parentAgentId) {
        continue;
      }
      const child = await registry.get(record.id);
      if (!child || child.archivedAt || child.labels?.[PARENT_AGENT_ID_LABEL] !== parentAgentId) {
        continue;
      }
      await this.runLifecycleMutation(child.id, async () => {
        const currentChild = await registry.get(child.id);
        if (
          !currentChild ||
          currentChild.archivedAt ||
          currentChild.labels?.[PARENT_AGENT_ID_LABEL] !== parentAgentId
        ) {
          return;
        }
        if (shouldDetachFromArchivedParent(parent, currentChild)) {
          await this.detachAgentUnlocked(currentChild.id);
        } else if (this.agents.has(currentChild.id)) {
          await this.archiveAgentUnlocked(currentChild.id);
        } else {
          await this.archiveSnapshot(currentChild.id, new Date().toISOString());
        }
      });
    }
  }

  private async markRecordArchived(record: StoredAgentRecord): Promise<ArchivedStoredAgentRecord> {
    const registry = this.requireRegistry();
    const archivedAt = new Date().toISOString();
    const archivedRecord = buildArchivedAgentRecord(record, {
      archivedAt,
      updatedAt: archivedAt,
    });

    await registry.upsert(archivedRecord);

    await this.syncNativeArchiveState(record.provider, record.persistence, "archive");

    if (this.agents.has(record.id)) {
      this.notifyAgentState(record.id);
    } else if (!archivedRecord.internal) {
      this.dispatchArchivedStoredAgent(archivedRecord);
    }

    await this.fireAgentArchived(record.id);

    return archivedRecord;
  }

  private async fireAgentArchived(agentId: string): Promise<void> {
    const callback = this.onAgentArchived;
    if (!callback) {
      return;
    }
    try {
      await callback(agentId);
    } catch (error) {
      this.logger.warn({ err: error, agentId }, "onAgentArchived callback failed");
    }
  }

  private dispatchArchivedStoredAgent(record: StoredAgentRecord): void {
    const updatedAt = new Date(record.updatedAt);
    this.dispatch({
      type: "agent_state",
      agent: {
        id: record.id,
        provider: record.provider,
        cwd: record.cwd,
        workspaceId: record.workspaceId,
        owner: record.owner,
        session: null,
        capabilities: STORED_AGENT_CAPABILITIES,
        config: buildStoredAgentConfig(record),
        runtimeInfo: undefined,
        lifecycle: "closed",
        createdAt: new Date(record.createdAt),
        updatedAt,
        availableModes: [],
        features: record.features,
        currentModeId: record.lastModeId ?? null,
        pendingPermissions: new Map(),
        bufferedPermissionResolutions: new Map(),
        inFlightPermissionResponses: new Set(),
        pendingReplacement: false,
        activeForegroundTurnId: null,
        activeTurnId: null,
        activeTurnStartedAt: null,
        foregroundTurnWaiters: new Set(),
        finalizedForegroundTurnIds: new Set(),
        unsubscribeSession: null,
        persistence: record.persistence ?? null,
        historyPrimed: true,
        lastUserMessageAt: record.lastUserMessageAt ? new Date(record.lastUserMessageAt) : null,
        // COMPAT(persistedAgentUsage): added in v1.5.10. A stored agent keeps
        // the usage its last turn reported, so opening it after a daemon
        // restart still shows what the conversation costs.
        lastUsage: record.lastUsage,
        lastUsageAt: record.lastUsageAt ? new Date(record.lastUsageAt) : null,
        usageTotals: record.usageTotals,
        lastError: record.lastError ?? undefined,
        attention: { requiresAttention: false },
        internal: record.internal,
        labels: record.labels,
      },
    });
  }

  async setAgentMode(agentId: string, modeId: string): Promise<AgentProviderNotice | null> {
    const agent = this.requireSessionAgent(agentId);
    const notice = (await agent.session.setMode(modeId)) ?? null;
    await this.drainSessionEvents(agentId);
    const currentMode = (await agent.session.getCurrentMode()) ?? modeId;
    agent.config.modeId = currentMode ?? undefined;
    agent.currentModeId = currentMode;
    // Update runtimeInfo to reflect the new mode
    if (agent.runtimeInfo) {
      agent.runtimeInfo = { ...agent.runtimeInfo, modeId: currentMode };
    }
    this.touchUpdatedAt(agent);
    this.emitState(agent);
    return notice;
  }

  async setAgentModel(agentId: string, modelId: string | null): Promise<void> {
    const agent = this.requireSessionAgent(agentId);
    const normalizedModelId =
      typeof modelId === "string" && modelId.trim().length > 0 ? modelId : null;

    if (agent.session.setModel) {
      await agent.session.setModel(normalizedModelId);
    }
    await this.drainSessionEvents(agentId);

    agent.config.model = normalizedModelId ?? undefined;
    if (agent.runtimeInfo) {
      agent.runtimeInfo = { ...agent.runtimeInfo, model: normalizedModelId };
    }
    this.touchUpdatedAt(agent);
    this.emitState(agent);
  }

  async setAgentThinkingOption(
    agentId: string,
    thinkingOptionId: string | null,
  ): Promise<AgentProviderNotice | null> {
    const agent = this.requireSessionAgent(agentId);
    const normalizedThinkingOptionId =
      typeof thinkingOptionId === "string" && thinkingOptionId.trim().length > 0
        ? thinkingOptionId
        : null;

    let notice: AgentProviderNotice | null = null;
    if (agent.session.setThinkingOption) {
      notice = (await agent.session.setThinkingOption(normalizedThinkingOptionId)) ?? null;
    }
    await this.drainSessionEvents(agentId);

    agent.config.thinkingOptionId = normalizedThinkingOptionId ?? undefined;
    if (agent.runtimeInfo) {
      agent.runtimeInfo = {
        ...agent.runtimeInfo,
        thinkingOptionId: normalizedThinkingOptionId,
      };
    }
    this.touchUpdatedAt(agent);
    this.emitState(agent);
    return notice;
  }

  async setAgentFeature(agentId: string, featureId: string, value: unknown): Promise<void> {
    const agent = this.requireAgent(agentId);

    if (!agent.session.setFeature) {
      throw new Error("Agent session does not support setting features");
    }

    await agent.session.setFeature(featureId, value);
    await this.drainSessionEvents(agentId);
    agent.config.featureValues = {
      ...agent.config.featureValues,
      [featureId]: value,
    };
    this.touchUpdatedAt(agent);
    this.emitState(agent);
  }

  async setTitle(agentId: string, title: string): Promise<void> {
    const agent = this.requireAgent(agentId);
    const normalizedTitle = stripTitleQuoteMarkers(title);
    if (!normalizedTitle) {
      return;
    }
    if (
      this.agentsAwaitingInitialSnapshotPersist.has(agent.id) &&
      this.registry &&
      (await this.registry.get(agent.id)) === null
    ) {
      return;
    }
    this.touchUpdatedAt(agent);
    await this.persistSnapshot(agent, { title: normalizedTitle });
    this.emitState(agent, { persist: false });
  }

  async setLabels(agentId: string, labels: Record<string, string>): Promise<void> {
    await this.runLifecycleMutation(agentId, async () => {
      const agent = this.requireAgent(agentId);
      await this.writeLabels(agent.id, labels);
    });
  }

  private async writeLabels(agentId: string, patch: AgentLabelPatch): Promise<WriteLabelsResult> {
    const liveAgent = this.agents.get(agentId);
    if (liveAgent) {
      liveAgent.labels = applyLabelPatch(liveAgent.labels, patch);
      this.touchUpdatedAt(liveAgent);
      await this.persistSnapshot(liveAgent);
      this.emitState(liveAgent, { persist: false });
      const record = this.registry ? await this.registry.get(agentId) : null;
      return { record, live: true };
    }

    const nextRecord = await this.writeStoredMetadata(agentId, {
      labels: patch,
    });
    return { record: nextRecord, live: false };
  }

  private async writeStoredMetadata(
    agentId: string,
    patch: AgentMetadataPatch,
  ): Promise<StoredAgentRecord> {
    const registry = this.requireRegistry();
    const record = await registry.get(agentId);
    if (!record) {
      throw new Error(`Agent not found: ${agentId}`);
    }

    const nextRecord = {
      ...record,
      ...(patch.title ? { title: patch.title } : {}),
      ...(patch.labels ? { labels: applyLabelPatch(record.labels, patch.labels) } : {}),
      updatedAt: this.nextStoredUpdatedAt(record),
    };
    await registry.upsert(nextRecord);
    return nextRecord;
  }

  async detachAgent(agentId: string): Promise<{
    record: StoredAgentRecord;
    live: boolean;
    previousParentAgentId: string | null;
  }> {
    return this.runLifecycleMutation(agentId, () => this.detachAgentUnlocked(agentId));
  }

  private async detachAgentUnlocked(agentId: string): Promise<{
    record: StoredAgentRecord;
    live: boolean;
    previousParentAgentId: string | null;
  }> {
    const registry = this.requireRegistry();
    const liveAgent = this.agents.get(agentId);
    if (liveAgent) {
      const previousParentAgentId = getParentAgentIdFromLabels(liveAgent.labels);
      if (!previousParentAgentId) {
        await this.persistSnapshot(liveAgent);
        const record = await registry.get(agentId);
        if (!record) {
          throw new Error(`Agent not found in storage after detach: ${agentId}`);
        }
        return { record, live: true, previousParentAgentId: null };
      }

      const { record } = await this.writeLabels(agentId, detachedAgentLabelPatch(liveAgent.labels));
      if (!record) {
        throw new Error(`Agent not found in storage after detach: ${agentId}`);
      }
      return { record, live: true, previousParentAgentId };
    }

    const record = await registry.get(agentId);
    if (!record) {
      throw new Error(`Agent not found: ${agentId}`);
    }
    const previousParentAgentId = getParentAgentIdFromLabels(record.labels);
    if (!previousParentAgentId) {
      return { record, live: false, previousParentAgentId: null };
    }

    const result = await this.writeLabels(agentId, detachedAgentLabelPatch(record.labels));
    if (!result.record) {
      throw new Error(`Agent not found in storage after detach: ${agentId}`);
    }
    return { record: result.record, live: false, previousParentAgentId };
  }

  /** Publishes (or clears) the queued usage-limit resume shown on the agent's snapshot. */
  setAgentAutoResume(agentId: string, autoResume: AgentAutoResumeState | null): boolean {
    const agent = this.agents.get(agentId);
    if (!agent || agent.internal) return false;
    if (!agent.autoResume && !autoResume) return false;
    agent.autoResume = autoResume;
    this.emitState(agent);
    return true;
  }

  notifyAgentState(agentId: string): void {
    const agent = this.agents.get(agentId);
    if (!agent || agent.internal) {
      return;
    }
    this.touchUpdatedAt(agent);
    this.emitState(agent);
  }

  async clearAgentAttention(agentId: string): Promise<void> {
    const agent = this.requireAgent(agentId);
    if (agent.attention.requiresAttention) {
      agent.attention = { requiresAttention: false };
      await this.persistSnapshot(agent);
      this.emitState(agent, { persist: false });
    }
  }

  /**
   * Puts an agent back into "ready to review", the way mark as unread works in a mail client.
   * It is a user's own action, so unlike an agent finishing it sends no notification.
   */
  async markAgentUnread(agentId: string): Promise<void> {
    const agent = this.requireAgent(agentId);
    if (agent.internal) {
      throw new Error(`Agent ${agentId} is internal and has no read state`);
    }
    if (agent.attention.requiresAttention) {
      return;
    }
    // Only a settled agent has a read state to restore. A running one would be left marked
    // "finished" through its run, which then raises no finish (or failure) of its own. A closed
    // agent is loaded before it gets here, so idle is the one settled state.
    if (agent.lifecycle !== "idle" || agent.pendingPermissions.size > 0) {
      throw new Error(
        `Agent ${agentId} is ${agent.lifecycle}; only a settled agent can be marked unread`,
      );
    }
    agent.attention = {
      requiresAttention: true,
      attentionReason: "finished",
      attentionTimestamp: new Date(),
    };
    await this.persistSnapshot(agent);
    this.emitState(agent, { persist: false });
  }

  async archiveSnapshot(agentId: string, archivedAt: string): Promise<StoredAgentRecord> {
    const registry = this.requireRegistry();
    const liveAgent = this.getAgent(agentId);
    if (liveAgent) {
      await this.persistSnapshot(liveAgent, {
        internal: liveAgent.internal,
      });
    }

    const record = await registry.get(agentId);
    if (!record) {
      throw new Error(`Agent not found: ${agentId}`);
    }

    const nextRecord = buildArchivedAgentRecord(record, { archivedAt });
    await registry.upsert(nextRecord);

    await this.syncNativeArchiveState(record.provider, record.persistence, "archive");

    if (this.agents.has(agentId)) {
      this.notifyAgentState(agentId);
    } else if (!nextRecord.internal) {
      this.dispatchArchivedStoredAgent(nextRecord);
    }

    // Archive listeners may read the retained timeline, so it is dropped after them.
    await this.fireAgentArchived(agentId);
    if (!this.agents.has(agentId)) {
      this.discardRetainedAgentState(agentId);
    }
    await this.cascadeArchiveChildren(agentId);

    return nextRecord;
  }

  async unarchiveSnapshot(
    agentId: string,
    updates?: { workspaceId?: string; labels?: AgentLabelPatch },
  ): Promise<boolean> {
    const registry = this.requireRegistry();
    const record = await registry.get(agentId);
    if (!record || !record.archivedAt) {
      return false;
    }

    await this.syncNativeArchiveState(record.provider, record.persistence, "restore");

    await registry.upsert({
      ...record,
      ...(updates?.workspaceId ? { workspaceId: updates.workspaceId } : {}),
      ...(updates?.labels ? { labels: applyLabelPatch(record.labels, updates.labels) } : {}),
      archivedAt: null,
      updatedAt: new Date().toISOString(),
    });

    if (this.getAgent(agentId)) {
      this.notifyAgentState(agentId);
    }
    return true;
  }

  async unarchiveSnapshotByHandle(handle: AgentPersistenceHandle): Promise<void> {
    const registry = this.requireRegistry();
    const records = await registry.list();
    const matched = records.find(
      (record) =>
        record.persistence?.provider === handle.provider &&
        record.persistence?.sessionId === handle.sessionId,
    );
    if (!matched) {
      return;
    }

    await this.unarchiveSnapshot(matched.id);
  }

  async updateAgentMetadata(
    agentId: string,
    updates: {
      title?: string;
      labels?: Record<string, string>;
    },
  ): Promise<void> {
    await this.runLifecycleMutation(agentId, () =>
      this.updateAgentMetadataUnlocked(agentId, updates),
    );
  }

  private async updateAgentMetadataUnlocked(
    agentId: string,
    updates: {
      title?: string;
      labels?: Record<string, string>;
    },
  ): Promise<void> {
    const liveAgent = this.getAgent(agentId);
    if (liveAgent) {
      if (updates.title) {
        await this.setTitle(agentId, updates.title);
      }
      if (updates.labels) {
        await this.writeLabels(agentId, updates.labels);
      }
      return;
    }

    await this.writeStoredMetadata(agentId, updates);
  }

  private async runLifecycleMutation<T>(agentId: string, mutation: () => Promise<T>): Promise<T> {
    // Parent cascade classifies a child inside the same lane used by open-tab
    // label writes, so a received ownership update cannot be overtaken.
    const previous = this.lifecycleMutationTails.get(agentId) ?? Promise.resolve();
    const result = previous.catch(() => undefined).then(mutation);
    const tail = result.then(
      () => undefined,
      () => undefined,
    );
    this.lifecycleMutationTails.set(agentId, tail);
    void tail.finally(() => {
      if (this.lifecycleMutationTails.get(agentId) === tail) {
        this.lifecycleMutationTails.delete(agentId);
      }
    });
    return result;
  }

  async runAgent(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentRunOptions,
  ): Promise<AgentRunResult> {
    const events = this.streamAgent(agentId, prompt, options);
    const timeline: AgentTimelineItem[] = [];
    let finalText = "";
    let usage: AgentUsage | undefined;
    let canceled = false;
    let accountFailure: AgentRunResult["accountFailure"];

    for await (const event of events) {
      if (event.type === "timeline") {
        timeline.push(event.item);
      } else if (event.type === "turn_completed") {
        usage = event.usage;
        // The provider answered with an account problem rather than a reply.
        if (event.accountError || event.usageLimit) {
          accountFailure = {
            ...(event.accountError ? { code: event.accountError } : {}),
            ...(event.usageLimit ? { usageLimit: event.usageLimit } : {}),
          };
        }
      } else if (event.type === "turn_failed") {
        throw new AgentTurnFailedError(this.formatTurnFailedMessage(event), {
          ...(event.code ? { code: event.code } : {}),
          ...(event.usageLimit ? { usageLimit: event.usageLimit } : {}),
        });
      } else if (event.type === "turn_canceled") {
        canceled = true;
      }
    }

    finalText = this.getLastAssistantMessageFromTimeline(timeline) ?? "";

    const agent = this.requireAgent(agentId);
    const sessionId = agent.persistence?.sessionId;
    if (!sessionId) {
      throw new Error(`Agent ${agentId} has no persistence.sessionId after run completed`);
    }
    return {
      sessionId,
      finalText,
      usage,
      timeline,
      canceled,
      ...(accountFailure ? { accountFailure } : {}),
    };
  }

  /**
   * Try to run a prompt out-of-band — i.e. without allocating a foreground turn
   * and without canceling any active turn. Returns true when the session
   * accepted the prompt as a side-effect command (e.g. /goal pause). Events
   * emitted by the handler flow through dispatchStream so they persist and
   * broadcast like normal timeline events.
   *
   * A `!cmd` prompt runs as a shell command only with `allowShellEscape`, which callers set for
   * the user's own input from a client that may open a terminal; see shell-escape.ts.
   */
  tryRunOutOfBand(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentRunOptions,
    outOfBand?: { allowShellEscape?: boolean },
  ): boolean {
    const agent = this.requireSessionAgent(agentId);
    const shellCommand = outOfBand?.allowShellEscape ? parseShellEscape(prompt) : null;
    const handler = shellCommand
      ? this.shellEscapeHandler(agent, shellCommand)
      : agent.session.tryHandleOutOfBand?.(prompt);
    if (!handler) {
      return false;
    }
    if (options?.clientMessageId) {
      this.recordSubmittedPrompt(agent, prompt, options.clientMessageId);
      this.emitState(agent);
    }
    const dispatch = (event: AgentStreamEvent): void => {
      // Persist timeline items so they show up in fetchAgentTimeline; broadcast
      // for live subscribers. Other event types are broadcast only.
      if (event.type === "timeline") {
        this.touchUpdatedAt(agent);
        const row = this.recordTimeline(agent.id, event.item);
        this.dispatchStream(agent.id, event, {
          seq: row.seq,
          epoch: this.timelineStore.getEpoch(agent.id),
          timestamp: row.timestamp,
        });
        return;
      }
      this.dispatchStream(agent.id, event, {
        timestamp: new Date().toISOString(),
      });
    };
    void (async () => {
      try {
        await this.recordPromptUploads(agentId, prompt);
        await handler.run({ emit: dispatch });
      } catch (error) {
        const text = error instanceof Error ? error.message : "Out-of-band command failed";
        dispatch({
          type: "timeline",
          provider: agent.provider,
          item: { type: "assistant_message", text: `[Error] ${text}` },
        });
      }
    })();
    return true;
  }

  /** `!cmd`: runs on the daemon for every provider, since none takes Claude Code's bash mode. */
  private shellEscapeHandler(
    agent: ActiveManagedAgent,
    command: string,
  ): {
    run: (ctx: { emit: (event: AgentStreamEvent) => void }) => Promise<void>;
  } {
    const refusal = shellEscapeRefusal({
      modeId: agent.currentModeId,
      chat: isChatCwd(this.chatsRoot, agent.cwd),
    });
    return {
      run: async ({ emit }) => {
        if (refusal) {
          emitShellEscapeRefusal(
            { command, cwd: agent.cwd, provider: agent.provider, emit },
            refusal,
          );
          return;
        }
        const context = await shellEscape({
          command,
          cwd: agent.cwd,
          provider: agent.provider,
          emit,
        });
        const pending = this.pendingShellContext.get(agent.id) ?? [];
        this.pendingShellContext.set(agent.id, [...pending, context]);
      },
    };
  }

  /** The prompt with any pending `!cmd` output ahead of it; the output is then handed over. */
  private takeShellContext(agentId: string, prompt: AgentPromptInput): AgentPromptInput {
    const pending = this.pendingShellContext.get(agentId);
    if (!pending?.length) return prompt;
    this.pendingShellContext.delete(agentId);
    return prependShellContext(prompt, pending);
  }

  async appendTimelineItem(
    agentId: string,
    item: AgentTimelineItem,
  ): Promise<{ seq: number; epoch: string }> {
    const agent = this.requireAgent(agentId);
    item = limitAgentTimelineItemContent(item);
    this.touchUpdatedAt(agent);
    const row = this.recordTimeline(agentId, item);
    this.dispatchStream(
      agentId,
      {
        type: "timeline",
        item,
        provider: agent.provider,
      },
      {
        seq: row.seq,
        epoch: this.timelineStore.getEpoch(agentId),
        timestamp: row.timestamp,
      },
    );
    await this.persistSnapshot(agent);
    return { seq: row.seq, epoch: this.timelineStore.getEpoch(agentId) };
  }

  async emitLiveTimelineItem(agentId: string, item: AgentTimelineItem): Promise<void> {
    const agent = this.requireAgent(agentId);
    this.touchUpdatedAt(agent);
    this.dispatchStream(agentId, {
      type: "timeline",
      item,
      provider: agent.provider,
    });
  }

  private async startPendingForegroundTurn(params: {
    agent: ActiveManagedAgent;
    agentId: string;
    pendingRun: PendingForegroundRun;
    prompt: AgentPromptInput;
    options?: AgentRunOptions;
  }): Promise<string> {
    const { agent, agentId, pendingRun, prompt, options } = params;
    try {
      const claim = this.recordPromptUploads(agentId, prompt);
      if (claim) await claim;
      const result = await agent.session.startTurn(this.takeShellContext(agentId, prompt), options);
      if (pendingRun.settled) {
        throw new Error(`Agent ${agentId} run was canceled before its turn started`);
      }
      return result.turnId;
    } catch (error) {
      if (pendingRun.settled) {
        throw error;
      }
      agent.pendingReplacement = false;
      const errorMsg = error instanceof Error ? error.message : "Failed to start turn";
      pendingRun.start = { status: "failed", error: errorMsg };
      await this.handleStreamEvent(agent, {
        type: "turn_failed",
        provider: agent.provider,
        error: errorMsg,
      });
      this.finalizeForegroundTurn(agent);
      this.runs.settleForegroundRun(agentId, pendingRun.token);
      throw error;
    }
  }

  streamAgent(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentRunOptions,
  ): AsyncGenerator<AgentStreamEvent> {
    const existingAgent = this.requireSessionAgent(agentId);
    this.logger.trace(
      {
        agentId,
        provider: existingAgent.provider,
        sessionId: existingAgent.persistence?.sessionId ?? undefined,
        turnId: existingAgent.activeForegroundTurnId ?? undefined,
        lifecycle: existingAgent.lifecycle,
        activeForegroundTurnId: existingAgent.activeForegroundTurnId,
        hasTrackedRun: this.runs.hasRun(agentId),
        promptType: typeof prompt === "string" ? "string" : "structured",
        hasRunOptions: Boolean(options),
      },
      "agent.manager.stream.request",
    );
    if (existingAgent.activeForegroundTurnId || this.runs.hasRun(agentId)) {
      this.logger.trace(
        {
          agentId,
          provider: existingAgent.provider,
          sessionId: existingAgent.persistence?.sessionId ?? undefined,
          turnId: existingAgent.activeForegroundTurnId ?? undefined,
          lifecycle: existingAgent.lifecycle,
          hasTrackedRun: this.runs.hasRun(agentId),
        },
        "agent.manager.stream.reject",
      );
      throw new Error(`Agent ${agentId} already has an active run`);
    }

    const agent = existingAgent;
    const isReplacement = agent.pendingReplacement;
    agent.lastError = undefined;

    const pendingRun = this.runs.createPendingRun(agentId);
    // The provider sees the clean-cut summary ahead of the message; the
    // timeline records only what the user wrote.
    const pendingCleanCut = this.getPendingCleanCut(agentId);
    const providerPrompt = pendingCleanCut
      ? prependCleanCutSummary(prompt, pendingCleanCut.marker, {
          agentId,
          earlierTranscriptPaths: pendingCleanCut.earlierTranscriptPaths,
        })
      : prompt;

    const streamForwarder = async function* streamForwarder(this: AgentManager) {
      let turnId: string;
      let turnStream: ReturnType<AgentRunState["createTurnStream"]> | null = null;
      turnId = await this.startPendingForegroundTurn({
        agent,
        agentId,
        pendingRun,
        prompt: providerPrompt,
        options,
      });

      if (isReplacement) {
        agent.pendingReplacement = false;
      }
      const turnStartedAt = new Date();
      pendingRun.start = { status: "started", turnId };
      agent.activeForegroundTurnId = turnId;
      this.openActiveTurn(agent, turnId, turnStartedAt);
      agent.lifecycle = "running";
      this.touchUpdatedAt(agent);
      // AgentManager owns the accepted-turn boundary. Publish liveness before the canonical
      // prompt so clients can retire optimistic activity without painting an idle frame.
      // The provider's duplicate start for this turn is suppressed at the ingestion boundary.
      this.dispatchStream(
        agent.id,
        { type: "turn_started", provider: agent.provider, turnId },
        { timestamp: turnStartedAt.toISOString() },
      );
      const stagedSubmittedPromptEcho = options?.clientMessageId
        ? pendingRun.stagedEvents.find(
            (event): event is Extract<AgentStreamEvent, { type: "timeline" }> =>
              event.type === "timeline" &&
              event.item.type === "user_message" &&
              event.item.clientMessageId === options.clientMessageId,
          )
        : undefined;
      if (options?.clientMessageId) {
        this.recordSubmittedPrompt(agent, prompt, options.clientMessageId, {
          messageId: options.clientMessageId,
          turnId,
          providerMessageId:
            stagedSubmittedPromptEcho?.item.type === "user_message"
              ? stagedSubmittedPromptEcho.item.messageId
              : undefined,
          providerEchoed: stagedSubmittedPromptEcho !== undefined,
        });
      }
      for (const stagedEvent of pendingRun.stagedEvents.splice(0)) {
        const isAcceptedTurnStart =
          stagedEvent.type === "turn_started" && getAgentStreamEventTurnId(stagedEvent) === turnId;
        if (isAcceptedTurnStart || stagedEvent === stagedSubmittedPromptEcho) {
          continue;
        }
        this.enqueueSessionEvent(agent.id, stagedEvent);
      }
      this.emitState(agent);
      this.logger.trace(
        {
          agentId,
          provider: agent.provider,
          sessionId: agent.persistence?.sessionId ?? undefined,
          turnId,
          lifecycle: agent.lifecycle,
          activeForegroundTurnId: agent.activeForegroundTurnId,
        },
        "agent.manager.stream.start",
      );

      turnStream = this.runs.createTurnStream(turnId);
      this.runs.addWaiter(agent, turnStream.waiter);

      try {
        const acceptedTurnStartedEvent: AgentStreamEvent = {
          type: "turn_started",
          provider: agent.provider,
          turnId,
        };
        yield acceptedTurnStartedEvent;
        for await (const event of turnStream.events(isTurnTerminalEvent)) {
          yield event;
        }
      } finally {
        if (turnStream) {
          this.runs.deleteWaiter(agent, turnStream.waiter);
        }
        this.runs.settleForegroundRun(agentId, pendingRun.token);
        if (!agent.activeForegroundTurnId) {
          await this.refreshRuntimeInfo(agent);
        }
      }
    }.call(this);

    return streamForwarder;
  }

  private finalizeForegroundTurn(agent: ActiveManagedAgent, turnId?: string): void {
    const mutableAgent = agent;
    if (turnId) {
      this.runs.rememberFinalizedTurn(mutableAgent, turnId);
    }
    mutableAgent.activeForegroundTurnId = null;
    this.applyActiveTurnTerminal(mutableAgent, turnId);
    const terminalError = mutableAgent.lastError;
    const shouldHoldBusyForReplacement = mutableAgent.pendingReplacement && !terminalError;
    let nextLifecycle: "running" | "error" | "idle";
    if (shouldHoldBusyForReplacement) {
      nextLifecycle = "running";
    } else if (terminalError) {
      nextLifecycle = "error";
    } else {
      nextLifecycle = "idle";
    }
    mutableAgent.lifecycle = nextLifecycle;
    const persistenceHandle =
      mutableAgent.session.describePersistence() ??
      (mutableAgent.runtimeInfo?.sessionId
        ? {
            provider: mutableAgent.provider,
            sessionId: mutableAgent.runtimeInfo.sessionId,
          }
        : null);
    if (persistenceHandle) {
      mutableAgent.persistence = attachPersistenceCwd(persistenceHandle, mutableAgent.cwd);
    }
    this.logger.trace(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: mutableAgent.persistence?.sessionId ?? undefined,
        turnId,
        lifecycle: mutableAgent.lifecycle,
        terminalError,
        pendingReplacement: mutableAgent.pendingReplacement,
      },
      "agent.manager.finalize",
    );
    if (!shouldHoldBusyForReplacement) {
      this.touchUpdatedAt(mutableAgent);
      this.emitState(mutableAgent);
    }
  }

  private openActiveTurn(agent: ActiveManagedAgent, turnId: string, startedAt: Date): void {
    agent.activeTurnId = turnId;
    agent.activeTurnStartedAt = startedAt;
  }

  private applyActiveTurnTerminal(
    agent: ActiveManagedAgent,
    turnId?: string,
    fromHistory = false,
  ): ActiveTurnTerminalDisposition {
    if (fromHistory) return "stale";
    if (!agent.activeTurnId) return "untracked";
    if (turnId && agent.activeTurnId !== turnId) return "stale";
    agent.activeTurnId = null;
    agent.activeTurnStartedAt = null;
    return "closed_current";
  }

  async replaceAgentRun(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentRunOptions,
  ): Promise<AsyncGenerator<AgentStreamEvent>> {
    const snapshot = this.requireAgent(agentId);
    if (
      snapshot.lifecycle !== "running" &&
      !snapshot.activeForegroundTurnId &&
      !this.runs.hasRun(agentId)
    ) {
      return this.streamAgent(agentId, prompt, options);
    }

    const agent = this.requireSessionAgent(agentId);
    agent.pendingReplacement = true;
    agent.lifecycle = "running";
    this.touchUpdatedAt(agent);
    this.emitState(agent);

    try {
      await this.cancelAgentRunBefore(agentId, "replace");
      return this.streamAgent(agentId, prompt, options);
    } catch (error) {
      const latest = this.agents.get(agentId);
      if (latest) {
        latest.pendingReplacement = false;
      }
      throw error;
    }
  }

  async steerAgentRun(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentSteerOptions,
  ): Promise<SteerResult> {
    const agent = this.requireSessionAgent(agentId);
    const expectedTurnId = agent.activeForegroundTurnId ?? agent.activeTurnId;
    if (!expectedTurnId || !agent.session.steerActiveTurn) {
      return { status: "unavailable" };
    }
    const result = await this.runSteerAdmission(agent, expectedTurnId, async () => {
      const claim = this.recordPromptUploads(agentId, prompt);
      if (claim) await claim;
      const admission = await agent.session.steerActiveTurn!(prompt, {
        ...options,
        expectedTurnId,
      });
      if (admission.status === "accepted") {
        await this.recordAcceptedSteer(agent, prompt, options?.clientMessageId, expectedTurnId);
      }
      return admission;
    });
    // An unavailable answer is only safe to fall back from while this admission
    // still owns the active turn. Never let an A admission replace a later B.
    if (result.status === "unavailable" && agent.activeTurnId !== expectedTurnId) {
      throw new Error("Active turn changed before steering could be delivered");
    }
    return result;
  }

  async steerOrReplaceActiveTurn(
    agentId: string,
    prompt: AgentPromptInput,
    options?: AgentSteerOptions,
  ): Promise<ActiveTurnSteerDispatchResult> {
    const agent = this.requireSessionAgent(agentId);
    const expectedTurnId = agent.activeForegroundTurnId ?? agent.activeTurnId;
    if (!expectedTurnId) {
      return { status: "inactive" };
    }

    const result = agent.session.steerActiveTurn
      ? await this.runSteerAdmission(agent, expectedTurnId, async () => {
          const claim = this.recordPromptUploads(agentId, prompt);
          if (claim) await claim;
          const admission = await agent.session.steerActiveTurn!(prompt, {
            ...options,
            expectedTurnId,
          });
          if (admission.status === "accepted") {
            await this.recordAcceptedSteer(agent, prompt, options?.clientMessageId, expectedTurnId);
          }
          return admission;
        })
      : { status: "unavailable" as const };
    if (result.status === "accepted") {
      return { status: "steered" };
    }

    // Providers without autonomous steering keep their existing dispatch behavior. The shared
    // admission may recognize the turn, but only an accepted steer can own it without replacement.
    if (agent.activeForegroundTurnId === null && agent.activeTurnId === expectedTurnId) {
      return { status: "inactive" };
    }

    await this.beforeSteerUnavailableFallback?.({ agentId, expectedTurnId });
    this.assertSteerAdmissionOwnsTurn(agent, expectedTurnId);
    return {
      status: "replaced",
      iterator: await this.replaceAdmittedForegroundTurn(
        agent,
        expectedTurnId,
        prompt,
        stripSteerOptions(options),
      ),
    };
  }

  private assertSteerAdmissionOwnsTurn(agent: ActiveManagedAgent, expectedTurnId: string): void {
    if (agent.activeTurnId !== expectedTurnId) {
      throw new Error("Active turn changed before steering could be delivered");
    }
  }

  private async runSteerAdmission<T>(
    agent: ActiveManagedAgent,
    expectedTurnId: string,
    operation: () => Promise<T>,
  ): Promise<T> {
    return this.runForegroundMutation(agent.id, async () => {
      await this.drainSessionEvents(agent.id);
      this.agentStreamCoalescer.flushFor(agent.id);
      this.assertSteerAdmissionOwnsTurn(agent, expectedTurnId);
      const barrier: SteerEventBarrier = { events: [] };
      this.steerEventBarriers.set(agent.id, barrier);
      try {
        return await operation();
      } finally {
        if (this.steerEventBarriers.get(agent.id) === barrier) {
          this.steerEventBarriers.delete(agent.id);
        }
        for (const event of barrier.events) {
          this.enqueueSessionEvent(agent.id, event);
        }
        await this.drainSessionEvents(agent.id);
      }
    });
  }

  private async runForegroundMutation<T>(agentId: string, operation: () => Promise<T>): Promise<T> {
    const previous = this.foregroundMutationTails.get(agentId) ?? Promise.resolve();
    const run = previous.catch(() => undefined).then(operation);
    const tail = run.then(
      () => undefined,
      () => undefined,
    );
    this.foregroundMutationTails.set(agentId, tail);
    try {
      return await run;
    } finally {
      if (this.foregroundMutationTails.get(agentId) === tail) {
        this.foregroundMutationTails.delete(agentId);
      }
    }
  }

  private async replaceAdmittedForegroundTurn(
    agent: ActiveManagedAgent,
    expectedTurnId: string,
    prompt: AgentPromptInput,
    options?: AgentRunOptions,
  ): Promise<AsyncGenerator<AgentStreamEvent>> {
    this.assertSteerAdmissionOwnsTurn(agent, expectedTurnId);
    agent.pendingReplacement = true;
    agent.lifecycle = "running";
    this.touchUpdatedAt(agent);
    this.emitState(agent);

    try {
      await this.cancelAgentRunBefore(agent.id, "replace");
      return this.streamAgent(agent.id, prompt, options);
    } catch (error) {
      const latest = this.agents.get(agent.id);
      if (latest) {
        latest.pendingReplacement = false;
      }
      throw error;
    }
  }

  private async recordAcceptedSteer(
    agent: ActiveManagedAgent,
    prompt: AgentPromptInput,
    clientMessageId: string | undefined,
    expectedTurnId: string,
  ): Promise<void> {
    if (!clientMessageId) {
      return;
    }
    this.recordSubmittedPrompt(agent, prompt, clientMessageId, {
      messageId: clientMessageId,
      turnId: expectedTurnId,
    });
    this.emitState(agent);
  }

  async waitForAgentRunStart(agentId: string, options?: WaitForAgentStartOptions): Promise<void> {
    const snapshot = this.getAgent(agentId);
    if (!snapshot) {
      throw new Error(`Agent ${agentId} not found`);
    }

    const pendingRun = this.runs.getPendingRun(agentId);
    if (
      (snapshot.lifecycle === "running" || pendingRun?.start.status === "started") &&
      !snapshot.pendingReplacement
    ) {
      return;
    }

    if (!snapshot.activeForegroundTurnId && !pendingRun && !snapshot.pendingReplacement) {
      throw new Error(`Agent ${agentId} has no pending run`);
    }

    if (options?.signal?.aborted) {
      throw createAbortError(options.signal, "wait_for_agent_start aborted");
    }

    await new Promise<void>((resolvePromise, reject) => {
      if (options?.signal?.aborted) {
        reject(createAbortError(options.signal, "wait_for_agent_start aborted"));
        return;
      }

      let unsubscribe: (() => void) | null = null;
      let abortHandler: (() => void) | null = null;

      const cleanup = () => {
        if (unsubscribe) {
          try {
            unsubscribe();
          } catch {
            // ignore cleanup errors
          }
          unsubscribe = null;
        }
        if (abortHandler && options?.signal) {
          try {
            options.signal.removeEventListener("abort", abortHandler);
          } catch {
            // ignore cleanup errors
          }
          abortHandler = null;
        }
      };

      const finishOk = () => {
        cleanup();
        resolvePromise();
      };

      const finishErr = (error: unknown) => {
        cleanup();
        reject(error);
      };

      if (options?.signal) {
        abortHandler = () =>
          finishErr(createAbortError(options.signal, "wait_for_agent_start aborted"));
        options.signal.addEventListener("abort", abortHandler, { once: true });
      }

      const checkCurrentState = () => {
        const current = this.getAgent(agentId);
        if (!current) {
          finishErr(new Error(`Agent ${agentId} not found`));
          return true;
        }

        const currentPendingRun = this.runs.getPendingRun(agentId);
        if (
          (current.lifecycle === "running" || currentPendingRun?.start.status === "started") &&
          !current.pendingReplacement
        ) {
          finishOk();
          return true;
        }

        if (currentPendingRun?.start.status === "failed") {
          finishErr(new Error(currentPendingRun.start.error));
          return true;
        }

        if (current.lifecycle === "error" && !currentPendingRun) {
          finishErr(new Error(current.lastError ?? `Agent ${agentId} failed to start`));
          return true;
        }

        if (!currentPendingRun && !current.activeForegroundTurnId && !current.pendingReplacement) {
          finishErr(new Error(`Agent ${agentId} run finished before starting`));
          return true;
        }

        return false;
      };

      unsubscribe = this.subscribe(
        (event) => {
          if (event.type !== "agent_state" || event.agent.id !== agentId) {
            return;
          }
          checkCurrentState();
        },
        { agentId, replayState: false },
      );

      checkCurrentState();
    });
  }

  async respondToPermission(
    agentId: string,
    requestId: string,
    response: AgentPermissionResponse,
  ): Promise<AgentPermissionResult | void> {
    const agent = this.requireAgent(agentId);
    agent.inFlightPermissionResponses.add(requestId);

    try {
      const result = await agent.session.respondToPermission(requestId, response);
      agent.pendingPermissions.delete(requestId);

      try {
        await this.refreshSessionState(agent);
      } catch {
        // Ignore refresh errors - state sync after permission approval is best effort.
      }

      this.touchUpdatedAt(agent);
      await this.persistSnapshot(agent);
      this.emitState(agent);

      const bufferedResolution = agent.bufferedPermissionResolutions.get(requestId);
      if (bufferedResolution) {
        agent.bufferedPermissionResolutions.delete(requestId);
        this.dispatchStream(agent.id, bufferedResolution, {
          timestamp: new Date().toISOString(),
        });
      }

      return result;
    } finally {
      agent.inFlightPermissionResponses.delete(requestId);
      agent.bufferedPermissionResolutions.delete(requestId);
    }
  }

  async cancelAgentRun(agentId: string): Promise<AgentRunCancellationResult> {
    return this.runForegroundMutation(agentId, () => this.cancelAgentRunNow(agentId));
  }

  private async cancelAgentRunNow(agentId: string): Promise<AgentRunCancellationResult> {
    const agent = this.requireSessionAgent(agentId);
    const run =
      this.runs.getRun(agentId) ??
      (agent.lifecycle === "running" ? this.runs.trackAutonomousRun(agentId, null) : null);
    if (!run) {
      return { status: "not_running" };
    }

    const interruptAcknowledged = await this.interruptSession(agent.session, agentId);
    const settlement = await this.waitWithTimeout({
      operation: run.settledPromise,
      timeoutMs: interruptAcknowledged
        ? INTERRUPT_SESSION_TIMEOUT_MS
        : this.rescueTimeouts.interruptSessionMs,
    });

    if (!interruptAcknowledged) {
      return { status: settlement === "completed" ? "settled" : "refused" };
    }

    const runTurnId = this.runs.getTurnId(agentId);
    if (settlement === "timed_out" && runTurnId) {
      this.logger.warn(
        { agentId, turnId: runTurnId, kind: run.kind },
        "cancelAgentRun: acknowledged turn still active after timeout, force-canceling",
      );
      await this.dispatchSessionEvent(agent, {
        type: "turn_canceled",
        provider: agent.provider,
        reason: "interrupted",
        turnId: runTurnId,
      });
      await run.settledPromise;
    } else if (settlement === "timed_out" && run.kind === "foreground") {
      this.logger.warn(
        { agentId, kind: run.kind },
        "cancelAgentRun: acknowledged pending turn still active after timeout, clearing it",
      );
      this.runs.settleForegroundRun(agentId, run.token);
      if (!agent.pendingReplacement) {
        agent.lifecycle = "idle";
        this.touchUpdatedAt(agent);
        this.emitState(agent);
      }
    } else if (settlement === "timed_out" && run.kind === "autonomous") {
      this.logger.warn(
        { agentId, kind: run.kind },
        "cancelAgentRun: acknowledged turn still active after timeout, force-canceling",
      );
      await this.dispatchSessionEvent(agent, {
        type: "turn_canceled",
        provider: agent.provider,
        reason: "interrupted",
      });
    }

    if (agent.pendingPermissions.size > 0) {
      this.resolvePendingPermissionsForAgent(agent, agent.provider, undefined, "Interrupted");
      this.touchUpdatedAt(agent);
      this.emitState(agent);
    }
    return { status: "settled" };
  }

  private async cancelAgentRunBefore(
    agentId: string,
    action: "reload" | "replace" | "rewind",
  ): Promise<void> {
    const result = await this.cancelAgentRun(agentId);
    if (result.status === "refused") {
      throw new AgentRunCancellationError(agentId, action);
    }
  }

  private async interruptSession(session: AgentSession, agentId: string): Promise<boolean> {
    try {
      const result = await this.waitWithTimeout({
        operation: session.interrupt(),
        timeoutMs: this.rescueTimeouts.interruptSessionMs,
        onLateError: (error) => {
          this.logger.warn(
            { err: error, agentId },
            "Session interrupt failed after timeout during cancel",
          );
        },
      });

      if (result === "timed_out") {
        this.logger.warn(
          { agentId, timeoutMs: this.rescueTimeouts.interruptSessionMs },
          "Timed out interrupting session during cancel",
        );
        return false;
      }
      return true;
    } catch (error) {
      this.logger.error({ err: error, agentId }, "Failed to interrupt session");
      return false;
    }
  }

  getPendingPermissions(agentId: string): AgentPermissionRequest[] {
    const agent = this.requireSessionAgent(agentId);
    return Array.from(agent.pendingPermissions.values());
  }

  private peekPendingPermission(agent: ManagedAgent): AgentPermissionRequest | null {
    const iterator = agent.pendingPermissions.values().next();
    return iterator.done ? null : iterator.value;
  }

  /**
   * Hydrates the runtime timeline from provider history. No-ops if already hydrated.
   */
  async hydrateTimelineFromProvider(
    agentId: string,
    options?: HydrateTimelineOptions,
  ): Promise<void> {
    const agent = this.requireSessionAgent(agentId);
    await this.hydrateTimelineFromLegacyProviderHistory(agent, options);
  }

  async rewind(agentId: string, messageId: string, mode: RewindMode): Promise<void> {
    const agent = this.requireSessionAgent(agentId);
    const submittedRow = this.timelineStore
      .getRows(agentId)
      .find(
        (row) =>
          row.item.type === "user_message" &&
          row.item.messageId === messageId &&
          row.item.clientMessageId === messageId,
      );
    if (submittedRow && !submittedRow.providerMessageId) {
      throw new Error("Cannot rewind before the provider acknowledges the submitted prompt");
    }
    const providerMessageId = submittedRow?.providerMessageId ?? messageId;

    if (this.hasInFlightRun(agentId)) {
      await this.cancelAgentRunBefore(agentId, "rewind");
    }

    const lock = this.runs.createPendingRun(agentId);
    try {
      this.logger.info(
        { agentId, provider: agent.provider, messageId, mode },
        "agent.rewind.start",
      );
      await invokeRewindCapability(agent.session, {
        messageId: providerMessageId,
        mode,
      });
      if (mode !== "files") {
        await this.hydrateTimelineFromProvider(agentId, {
          force: true,
          broadcast: true,
          broadcastTimeline: false,
        });
        this.dispatch({
          type: "timeline_replacement",
          agentId,
          epoch: this.timelineStore.getEpoch(agentId),
        });
      }
      await this.refreshRuntimeInfo(agent);
      await this.persistSnapshot(agent);
      this.logger.info(
        { agentId, provider: agent.provider, messageId, mode },
        "agent.rewind.complete",
      );
    } catch (error) {
      this.logger.warn(
        { err: error, agentId, provider: agent.provider, messageId, mode },
        "agent.rewind.failed",
      );
      throw error;
    } finally {
      this.runs.settleForegroundRun(agentId, lock.token);
    }
  }

  /**
   * Removes a submitted prompt the provider never acknowledged, together with the failure
   * reports that answered it. The provider has nothing to rewind for such a prompt, so this
   * only edits the daemon's timeline; a prompt the provider recorded must be rewound.
   */
  async dismissFailedPrompt(agentId: string, messageId: string): Promise<void> {
    this.requireSessionAgent(agentId);
    if (this.hasInFlightRun(agentId)) {
      throw new Error("Cannot dismiss a prompt while a turn is running");
    }
    const rows = this.timelineStore.getRows(agentId);
    const index = rows.findIndex(
      (row) =>
        row.item.type === "user_message" &&
        row.item.messageId === messageId &&
        row.item.clientMessageId === messageId,
    );
    const promptRow = rows[index];
    if (!promptRow) {
      throw new Error("Prompt not found");
    }
    if (promptRow.providerEchoed || promptRow.providerMessageId) {
      throw new Error("The provider has a record of this prompt; rewind it instead");
    }
    const replies: AgentTimelineRow[] = [];
    for (const row of rows.slice(index + 1)) {
      if (row.item.type === "user_message") break;
      replies.push(row);
    }
    const onlyFailures =
      replies.length > 0 &&
      replies.every((row) => row.item.type === "assistant_message" && row.item.failure);
    if (!onlyFailures) {
      throw new Error("Only a prompt whose turn failed without a reply can be dismissed");
    }

    const removed = new Set([promptRow.seq, ...replies.map((row) => row.seq)]);
    this.agentStreamCoalescer.flushAndDiscard(agentId);
    const remaining = this.timelineStore.removeRows(agentId, removed);
    await this.deleteCommittedTimeline(agentId);
    if (remaining.length > 0) await this.durableTimelineStore?.bulkInsert(agentId, remaining);
    this.logger.info(
      { agentId, messageId, removed: removed.size },
      "agent.failed_prompt.dismissed",
    );
    this.dispatch({
      type: "timeline_replacement",
      agentId,
      epoch: this.timelineStore.getEpoch(agentId),
    });
  }

  /**
   * Branches an agent into a new one through the provider's native fork: the new
   * agent resumes a copy of the source conversation that ends at the boundary, so
   * its history is the provider's own, not a summary. The source is left untouched.
   */
  async branchAgent(
    agentId: string,
    boundary: {
      boundaryCursor?: { epoch: string; seq: number };
      boundaryMessageId?: string;
    },
    target?: AgentBranchTarget,
  ): Promise<ManagedAgent> {
    const agent = this.requireSessionAgent(agentId);
    if (!agent.session.forkConversation) {
      throw new AgentBranchUnsupportedError(agent.provider);
    }
    if (target?.requireIdle) {
      assertIdleForBranch(agent);
    }
    const beforeMessageId = this.resolveBranchBeforeMessageId(agentId, boundary);

    this.logger.info({ agentId, provider: agent.provider, beforeMessageId }, "agent.branch.start");
    const sourceTitle = (await this.registry?.get(agentId))?.title ?? agent.config.title ?? null;
    // The branch's history includes the source's uploads, so it claims them too, durably,
    // before it exists. If a later step fails the stray claim only keeps files: safe.
    const branchedAgentId = this.idFactory();
    await this.uploadReferences?.copyReferences(agentId, branchedAgentId);
    const handle = await agent.session.forkConversation({
      beforeMessageId,
      title: sourceTitle,
    });
    const forkTitle =
      target?.title ?? (typeof handle.metadata?.title === "string" ? handle.metadata.title : null);
    const branched = await this.resumeAgentFromPersistence(
      { ...handle, provider: agent.provider },
      stripInternalFroggMcpServer({
        ...agent.config,
        title: forkTitle ?? agent.config.title,
        ...(target?.modeId ? { modeId: target.modeId } : {}),
      }),
      branchedAgentId,
      {
        workspaceId: target?.workspaceId ?? agent.workspaceId,
        owner: agent.owner,
        labels: { ...target?.labels, [FORKED_FROM_AGENT_ID_LABEL]: agentId },
        ...(target?.env ? { env: target.env } : {}),
      },
    );
    await this.hydrateTimelineFromProvider(branched.id);
    if (forkTitle) {
      await this.setTitle(branched.id, forkTitle);
    }
    this.logger.info(
      { agentId, branchedAgentId: branched.id, provider: agent.provider },
      "agent.branch.complete",
    );
    return branched;
  }

  /**
   * The provider message a branch is cut before: the first user message the boundary
   * excludes, or null to copy the whole conversation.
   */
  private resolveBranchBeforeMessageId(
    agentId: string,
    boundary: {
      boundaryCursor?: { epoch: string; seq: number };
      boundaryMessageId?: string;
    },
  ): string | null {
    const excludedRow = selectForkFirstExcludedUserRow({
      rows: this.timelineStore.getRows(agentId),
      cursorBoundary: boundary.boundaryCursor
        ? {
            timelineEpoch: this.timelineStore.getEpoch(agentId),
            cursor: boundary.boundaryCursor,
          }
        : null,
      boundaryMessageId: boundary.boundaryMessageId,
    });
    if (excludedRow?.item.type !== "user_message") {
      return null;
    }
    if (
      !excludedRow.providerMessageId &&
      excludedRow.item.messageId === excludedRow.item.clientMessageId
    ) {
      throw new Error("Cannot branch before the provider acknowledges the next prompt");
    }
    return excludedRow.providerMessageId ?? excludedRow.item.messageId ?? null;
  }

  async deleteAgentState(agentId: string): Promise<void> {
    this.discardRetainedAgentState(agentId);
    await this.deleteCommittedTimeline(agentId);
  }

  async deleteCommittedTimeline(agentId: string): Promise<void> {
    await this.durableTimelineStore?.deleteAgent(agentId);
  }

  async getLastAssistantMessage(agentId: string): Promise<string | null> {
    const agent = this.agents.get(agentId);
    if (!agent) {
      return null;
    }

    return await this.getLastAssistantMessageFromStores(agentId);
  }

  private getLastAssistantMessageFromTimeline(
    timeline: readonly AgentTimelineItem[],
  ): string | null {
    return this.getLastAssistantMessageSegmentFromTimeline(timeline)?.text ?? null;
  }

  private getLastAssistantMessageSegmentFromTimeline(
    timeline: readonly AgentTimelineItem[],
  ): { text: string; startsAtBeginning: boolean } | null {
    // Collect the last contiguous assistant messages (Claude streams chunks)
    const chunks: string[] = [];
    let startsAtBeginning = false;
    for (let i = timeline.length - 1; i >= 0; i--) {
      const item = timeline[i];
      if (item.type !== "assistant_message") {
        if (chunks.length) {
          break;
        }
        continue;
      }
      chunks.push(item.text);
      startsAtBeginning = i === 0;
    }

    if (!chunks.length) {
      return null;
    }

    return {
      text: chunks.toReversed().join(""),
      startsAtBeginning,
    };
  }

  private async getLastAssistantMessageFromStores(agentId: string): Promise<string | null> {
    const liveTimeline = this.timelineStore.getItems(agentId);
    const liveSegment = this.getLastAssistantMessageSegmentFromTimeline(liveTimeline);
    if (!this.durableTimelineStore) {
      return liveSegment?.text ?? null;
    }
    if (!liveSegment) {
      return await this.durableTimelineStore.getLastAssistantMessage(agentId);
    }
    if (!liveSegment.startsAtBeginning) {
      return liveSegment.text;
    }
    const lastDurableItem = await this.durableTimelineStore.getLastItem(agentId);
    if (lastDurableItem?.type !== "assistant_message") {
      return liveSegment.text;
    }
    const durableMessage = await this.durableTimelineStore.getLastAssistantMessage(agentId);
    return durableMessage ? `${durableMessage}${liveSegment.text}` : liveSegment.text;
  }

  private async getLastItemFromStores(agentId: string): Promise<AgentTimelineItem | null> {
    const lastLiveItem = this.timelineStore.getLastItem(agentId);
    return lastLiveItem ?? (await this.durableTimelineStore?.getLastItem(agentId)) ?? null;
  }

  async waitForAgentEvent(
    agentId: string,
    options?: WaitForAgentOptions,
  ): Promise<WaitForAgentResult> {
    const snapshot = this.getAgent(agentId);
    if (!snapshot) {
      throw new Error(`Agent ${agentId} not found`);
    }

    const pendingForegroundRun = this.runs.getPendingRun(agentId);
    const hasForegroundTurn =
      Boolean(snapshot.activeForegroundTurnId) || Boolean(pendingForegroundRun);

    const immediatePermission = this.peekPendingPermission(snapshot);
    if (immediatePermission) {
      return {
        status: snapshot.lifecycle,
        permission: immediatePermission,
        lastMessage: await this.getLastAssistantMessage(agentId),
      };
    }

    const initialStatus = snapshot.lifecycle;
    const initialBusy = isAgentBusy(initialStatus) || hasForegroundTurn;
    const waitForActive = options?.waitForActive ?? false;
    if (!waitForActive && !initialBusy) {
      return {
        status: initialStatus,
        permission: null,
        lastMessage: await this.getLastAssistantMessage(agentId),
      };
    }
    if (waitForActive && !initialBusy && !hasForegroundTurn) {
      return {
        status: initialStatus,
        permission: null,
        lastMessage: await this.getLastAssistantMessage(agentId),
      };
    }

    if (options?.signal?.aborted) {
      throw createAbortError(options.signal, "wait_for_agent aborted");
    }

    return await new Promise<WaitForAgentResult>((resolvePromise, reject) => {
      // Bug #1 Fix: Check abort signal AGAIN inside Promise constructor
      // to avoid race condition between pre-Promise check and abort listener registration
      if (options?.signal?.aborted) {
        reject(createAbortError(options.signal, "wait_for_agent aborted"));
        return;
      }

      let currentStatus: AgentLifecycleStatus = initialStatus;
      let hasStarted =
        isAgentBusy(initialStatus) ||
        Boolean(snapshot.activeForegroundTurnId) ||
        pendingForegroundRun?.start.status === "started";
      let terminalStatusOverride: AgentLifecycleStatus | null = null;
      let finished = false;

      // Bug #3 Fix: Declare unsubscribe and abortHandler upfront so cleanup can reference them
      let unsubscribe: (() => void) | null = null;
      let abortHandler: (() => void) | null = null;

      const cleanup = () => {
        // Clean up subscription
        if (unsubscribe) {
          try {
            unsubscribe();
          } catch {
            // ignore cleanup errors
          }
          unsubscribe = null;
        }

        // Clean up abort listener
        if (abortHandler && options?.signal) {
          try {
            options.signal.removeEventListener("abort", abortHandler);
          } catch {
            // ignore cleanup errors
          }
          abortHandler = null;
        }
      };

      const finish = (permission: AgentPermissionRequest | null) => {
        if (finished) {
          return;
        }
        finished = true;
        cleanup();
        void this.getLastAssistantMessage(agentId)
          .then((lastMessage) => {
            resolvePromise({
              status: currentStatus,
              permission,
              lastMessage,
            });
            return;
          })
          .catch(reject);
      };

      // Bug #3 Fix: Set up abort handler BEFORE subscription
      // to ensure cleanup handlers exist before callback can fire
      if (options?.signal) {
        abortHandler = () => {
          cleanup();
          reject(createAbortError(options.signal, "wait_for_agent aborted"));
        };
        options.signal.addEventListener("abort", abortHandler, { once: true });
      }

      // Bug #3 Fix: Now subscribe with cleanup handlers already in place
      // This prevents race condition if callback fires synchronously with replayState: true
      unsubscribe = this.subscribe(
        (event) => {
          if (event.type === "agent_state") {
            currentStatus = event.agent.lifecycle;
            const pending = this.peekPendingPermission(event.agent);
            if (pending) {
              finish(pending);
              return;
            }
            if (isAgentBusy(event.agent.lifecycle)) {
              hasStarted = true;
              return;
            }
            if (!waitForActive || hasStarted) {
              if (terminalStatusOverride) {
                currentStatus = terminalStatusOverride;
              }
              finish(null);
            }
            return;
          }

          if (event.type === "agent_stream") {
            if (event.event.type === "permission_requested") {
              finish(event.event.request);
              return;
            }
            if (event.event.type === "turn_failed") {
              hasStarted = true;
              terminalStatusOverride = "error";
              return;
            }
            if (event.event.type === "turn_completed") {
              hasStarted = true;
            }
            if (event.event.type === "turn_canceled") {
              hasStarted = true;
            }
          }
        },
        { agentId, replayState: true },
      );
    });
  }

  private async registerSession(
    session: AgentSession,
    config: AgentSessionConfig,
    agentId: string,
    options?: {
      createdAt?: Date;
      updatedAt?: Date;
      lastUserMessageAt?: Date | null;
      labels?: Record<string, string>;
      timeline?: AgentTimelineItem[];
      timelineRows?: AgentTimelineRow[];
      timelineNextSeq?: number;
      persistence?: AgentPersistenceHandle;
      historyPrimed?: boolean;
      lastUsage?: AgentUsage;
      lastUsageAt?: Date | null;
      usageTotals?: AgentUsageTotals;
      lastError?: string;
      attention?: AttentionState;
      initialTitle?: string | null;
      publishWhenReady?: boolean;
      workspaceId?: string;
      owner?: AgentOwner;
    },
  ): Promise<ManagedAgent> {
    let registered = false;
    try {
      this.assertAcceptingAgentRegistrations();
      const resolvedAgentId = validateAgentId(agentId, "registerSession");
      if (this.agents.has(resolvedAgentId)) {
        throw new Error(`Agent with id ${resolvedAgentId} already exists`);
      }
      const initialPersistedTitle = await this.resolveInitialPersistedTitle(
        resolvedAgentId,
        config,
        options?.initialTitle ?? null,
      );

      const now = new Date();
      const { durableTimelineHasRows } = await this.initializeAgentTimelineForRegister({
        agentId: resolvedAgentId,
        now,
        options,
      });

      const managed = this.buildManagedAgentForRegister({
        resolvedAgentId,
        session,
        config,
        now,
        durableTimelineHasRows,
        options,
      });

      this.assertAcceptingAgentRegistrations();
      this.agents.set(resolvedAgentId, managed);
      registered = true;
      // Initialize previousStatus to track transitions
      this.previousStatuses.set(resolvedAgentId, managed.lifecycle);
      await this.refreshRuntimeInfo(managed, { emit: false });
      this.assertAgentRegistrationActive(managed);
      await this.persistSnapshot(managed, {
        title: initialPersistedTitle,
      });
      this.assertAgentRegistrationActive(managed);
      if (!options?.publishWhenReady) {
        this.emitState(managed, { persist: false });
      }

      await this.refreshSessionState(managed, { emit: false });
      this.assertAgentRegistrationActive(managed);
      managed.lifecycle = "idle";
      this.touchUpdatedAt(managed);
      await this.persistSnapshot(managed);
      this.assertAgentRegistrationActive(managed);
      this.emitState(managed, { persist: false });
      this.subscribeToSession(managed);
      return { ...managed };
    } catch (error) {
      if (!registered) {
        await this.closeUnregisteredSession(session);
      }
      throw error;
    }
  }

  private assertAcceptingAgentRegistrations(): void {
    if (!this.acceptingAgentRegistrations) {
      throw new AgentManagerShuttingDownError();
    }
  }

  private assertAgentRegistrationActive(agent: ActiveManagedAgent): void {
    if (!this.acceptingAgentRegistrations || this.agents.get(agent.id) !== agent) {
      throw new AgentManagerShuttingDownError();
    }
  }

  private async closeUnregisteredSession(session: AgentSession): Promise<void> {
    try {
      await session.close();
    } catch (error) {
      this.logger.warn({ err: error }, "Failed to close unregistered agent session");
    }
  }

  private async requireExternalMcpSupport(
    session: AgentSession,
    storedConfig: AgentSessionConfig,
  ): Promise<void> {
    if (
      Object.keys(storedConfig.mcpServers ?? {}).length === 0 ||
      session.capabilities.supportsMcpServers === true
    ) {
      return;
    }
    await this.closeUnregisteredSession(session);
    throw new Error(`Provider '${storedConfig.provider}' does not support MCP servers`);
  }

  private async initializeAgentTimelineForRegister(params: {
    agentId: string;
    now: Date;
    options:
      | {
          timeline?: AgentTimelineItem[];
          timelineRows?: AgentTimelineRow[];
          timelineNextSeq?: number;
          persistence?: AgentPersistenceHandle;
          createdAt?: Date;
          updatedAt?: Date;
        }
      | undefined;
  }): Promise<{ durableTimelineHasRows: boolean }> {
    const { agentId, now, options } = params;
    const timelineAlreadyPrimed = this.timelineStore.has(agentId);
    const explicitTimelineSeed = buildExplicitTimelineSeedForRegister(now, options);
    const shouldSeedFromDurable =
      !explicitTimelineSeed && !this.timelineStore.has(agentId) && this.durableTimelineStore;
    const durableTimelineSeed = shouldSeedFromDurable
      ? await this.loadCommittedTimelineSeed(agentId, now)
      : null;
    const durableTimelineHasRows =
      timelineAlreadyPrimed ||
      (durableTimelineSeed != null && (durableTimelineSeed.nextSeq ?? 1) > 1);
    const timelineSeed = explicitTimelineSeed ?? durableTimelineSeed;
    if (timelineSeed || !this.timelineStore.has(agentId)) {
      this.timelineStore.initialize(agentId, timelineSeed ?? { timestamp: now.toISOString() });
    }
    if (options?.timelineRows?.length) {
      this.enqueueDurableTimelineBulkInsert(agentId, options.timelineRows);
    }
    return { durableTimelineHasRows };
  }

  private buildManagedAgentForRegister(params: {
    resolvedAgentId: string;
    session: AgentSession;
    config: AgentSessionConfig;
    now: Date;
    durableTimelineHasRows: boolean;
    options:
      | {
          createdAt?: Date;
          updatedAt?: Date;
          lastUserMessageAt?: Date | null;
          labels?: Record<string, string>;
          historyPrimed?: boolean;
          lastUsage?: AgentUsage;
          lastUsageAt?: Date | null;
          usageTotals?: AgentUsageTotals;
          lastError?: string;
          attention?: AttentionState;
          persistence?: AgentPersistenceHandle;
          workspaceId?: string;
          owner?: AgentOwner;
        }
      | undefined;
  }): ActiveManagedAgent {
    const { resolvedAgentId, session, config, now, durableTimelineHasRows, options } = params;
    return {
      id: resolvedAgentId,
      provider: config.provider,
      cwd: config.cwd,
      workspaceId: options?.workspaceId,
      owner: options?.owner,
      session,
      capabilities: session.capabilities,
      config,
      runtimeInfo: undefined,
      lifecycle: "initializing",
      createdAt: options?.createdAt ?? now,
      updatedAt: options?.updatedAt ?? now,
      availableModes: [],
      currentModeId: null,
      pendingPermissions: new Map<string, AgentPermissionRequest>(),
      bufferedPermissionResolutions: new Map(),
      inFlightPermissionResponses: new Set(),
      pendingReplacement: false,
      activeForegroundTurnId: null,
      activeTurnId: null,
      activeTurnStartedAt: null,
      foregroundTurnWaiters: new Set<ForegroundTurnWaiter>(),
      finalizedForegroundTurnIds: new Set<string>(),
      unsubscribeSession: null,
      persistence: attachPersistenceCwd(
        options?.persistence ?? session.describePersistence(),
        config.cwd,
      ),
      historyPrimed: options?.historyPrimed ?? durableTimelineHasRows,
      lastUserMessageAt: options?.lastUserMessageAt ?? null,
      lastUsage: options?.lastUsage,
      lastUsageAt: options?.lastUsageAt,
      usageTotals: options?.usageTotals,
      lastError: options?.lastError,
      attention: resolveInitialAttention(options?.attention),
      internal: config.internal ?? false,
      labels: options?.labels ?? {},
    } as ActiveManagedAgent;
  }

  private async loadCommittedTimelineSeed(
    agentId: string,
    now: Date,
  ): Promise<SeedAgentTimelineOptions> {
    if (!this.durableTimelineStore) {
      return { timestamp: now.toISOString() };
    }
    return {
      nextSeq: (await this.durableTimelineStore.getLatestCommittedSeq(agentId)) + 1,
      timestamp: now.toISOString(),
    };
  }

  private prepareAgentForClosure(
    agent: LiveManagedAgent,
    cancelReason: string,
  ): ManagedAgentClosed {
    this.agentStreamCoalescer.flushAndDiscard(agent.id);
    this.agents.delete(agent.id);
    this.previousStatuses.delete(agent.id);
    if (agent.unsubscribeSession) {
      agent.unsubscribeSession();
      agent.unsubscribeSession = null;
    }
    this.runs.cancelWaiters(agent, (turnId) => ({
      type: "turn_canceled",
      provider: agent.provider,
      reason: cancelReason,
      turnId,
    }));
    this.runs.clearAgentRun(agent.id);
    return {
      ...agent,
      lifecycle: "closed",
      session: null,
      activeForegroundTurnId: null,
      activeTurnId: null,
      activeTurnStartedAt: null,
      pendingPermissions: new Map(),
      bufferedPermissionResolutions: new Map(),
      inFlightPermissionResponses: new Set(),
      pendingReplacement: false,
      foregroundTurnWaiters: new Set(),
      finalizedForegroundTurnIds: new Set(),
      unsubscribeSession: null,
    };
  }

  private discardRetainedAgentState(agentId: string): void {
    this.timelineStore.delete(agentId);
    for (const event of this.providerSubagents.deleteParent(agentId)) {
      this.dispatch({ type: "provider_subagent", event });
    }
  }

  private emitClosedAgent(agent: ManagedAgentClosed, options?: { persist?: boolean }): void {
    this.emitState(agent, options);
  }
  private subscribeToSession(agent: ActiveManagedAgent): void {
    if (agent.unsubscribeSession) {
      return;
    }
    const agentId = agent.id;
    const unsubscribe = agent.session.subscribe((event: AgentStreamEvent) => {
      this.enqueueSessionEvent(agentId, event);
    });
    agent.unsubscribeSession = unsubscribe;
  }

  private enqueueSessionEvent(agentId: string, event: AgentStreamEvent): void {
    this.logger.trace(
      {
        agentId,
        provider: event.provider,
        sessionId: this.agents.get(agentId)?.persistence?.sessionId ?? undefined,
        turnId: getAgentStreamEventTurnId(event),
        event,
      },
      "agent.manager.enqueue",
    );
    const steerBarrier = this.steerEventBarriers.get(agentId);
    if (steerBarrier) {
      steerBarrier.events.push(event);
      return;
    }
    const pendingRun = this.runs.getPendingRun(agentId);
    if (pendingRun?.start.status === "pending") {
      pendingRun.stagedEvents.push(event);
      return;
    }
    const previous = this.sessionEventTails.get(agentId) ?? Promise.resolve();
    const next = previous
      .catch(() => undefined)
      .then(async () => {
        const current = this.agents.get(agentId);
        if (!current) {
          return;
        }
        if (current.session == null) {
          return;
        }
        this.logger.trace(
          {
            agentId,
            provider: event.provider,
            sessionId: current.persistence?.sessionId ?? undefined,
            turnId: getAgentStreamEventTurnId(event),
            event,
          },
          "agent.manager.dequeue",
        );
        await this.dispatchSessionEvent(current, event);
        return;
      })
      .catch((err) => {
        this.logger.error(
          { err, agentId, eventType: event.type },
          "Failed to process session event",
        );
      });

    this.sessionEventTails.set(agentId, next);
    this.trackBackgroundTask(next);
    void next.finally(() => {
      if (this.sessionEventTails.get(agentId) === next) {
        this.sessionEventTails.delete(agentId);
      }
    });
  }

  /**
   * Provider mutations may synchronously emit config events that are processed through the
   * asynchronous session queue. Apply those events before committing the mutation's explicit
   * manager state so call order remains authoritative.
   */
  private async drainSessionEvents(agentId: string): Promise<void> {
    while (true) {
      const tail = this.sessionEventTails.get(agentId);
      if (!tail) {
        return;
      }
      await tail;
      if (this.sessionEventTails.get(agentId) === tail) {
        return;
      }
    }
  }

  private async dispatchSessionEvent(
    agent: ActiveManagedAgent,
    event: AgentStreamEvent,
  ): Promise<void> {
    if (event.type === "provider_subagent") {
      const update = this.providerSubagents.apply(agent.id, event.provider, event.event);
      this.dispatch({ type: "provider_subagent", event: update });
      return;
    }
    const turnId = getAgentStreamEventTurnId(event);
    const matchingWaiters = this.runs.getMatchingWaiters(agent, turnId);
    this.logger.trace(
      {
        agentId: agent.id,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        matchingWaiterCount: matchingWaiters.length,
        event,
      },
      "agent.manager.dispatch_session_event",
    );

    const shouldNotifyWaiters = await this.handleStreamEvent(agent, event);

    if (!shouldNotifyWaiters) {
      return;
    }

    this.runs.notifyWaiters(matchingWaiters, event, {
      terminal: isTurnTerminalEvent(event),
    });
    this.logger.trace(
      {
        agentId: agent.id,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        notifiedWaiterCount: matchingWaiters.length,
        terminal: isTurnTerminalEvent(event),
        event,
      },
      "agent.manager.notify_waiters",
    );
  }

  private async resolveInitialPersistedTitle(
    agentId: string,
    config: AgentSessionConfig,
    fallbackTitle: string | null,
  ): Promise<string | null> {
    const existing = await this.registry?.get(agentId);
    if (existing) {
      return existing.title ?? null;
    }
    const explicitTitle =
      typeof config.title === "string" && config.title.trim().length > 0
        ? config.title.trim()
        : null;
    return explicitTitle ?? fallbackTitle;
  }

  private async persistSnapshot(
    agent: ManagedAgent,
    options?: { title?: string | null; internal?: boolean },
  ): Promise<void> {
    if (!this.registry) {
      return;
    }
    // Don't persist internal agents - they're ephemeral system tasks
    if (agent.internal) {
      return;
    }
    await this.registry.applySnapshot(agent, options);
  }

  private requireRegistry(): AgentStorage {
    if (!this.registry) {
      throw new Error("Agent storage unavailable");
    }
    return this.registry;
  }

  private async refreshSessionState(
    agent: ActiveManagedAgent,
    options?: { emit?: boolean },
  ): Promise<void> {
    try {
      const modes = await agent.session.getAvailableModes();
      agent.availableModes = modes;
    } catch {
      agent.availableModes = [];
    }

    try {
      agent.currentModeId = await agent.session.getCurrentMode();
    } catch {
      agent.currentModeId = null;
    }

    try {
      const pending = agent.session.getPendingPermissions();
      agent.pendingPermissions = new Map(pending.map((request) => [request.id, request]));
    } catch {
      agent.pendingPermissions.clear();
    }

    this.syncFeaturesFromSession(agent);
    await this.refreshRuntimeInfo(agent, options);
  }

  private async refreshRuntimeInfo(
    agent: ActiveManagedAgent,
    options?: { emit?: boolean },
  ): Promise<void> {
    try {
      const newInfo = await agent.session.getRuntimeInfo();
      const changed =
        newInfo.model !== agent.runtimeInfo?.model ||
        newInfo.thinkingOptionId !== agent.runtimeInfo?.thinkingOptionId ||
        newInfo.sessionId !== agent.runtimeInfo?.sessionId ||
        newInfo.modeId !== agent.runtimeInfo?.modeId;
      agent.runtimeInfo = newInfo;
      if (!agent.persistence && newInfo.sessionId) {
        agent.persistence = attachPersistenceCwd(
          { provider: agent.provider, sessionId: newInfo.sessionId },
          agent.cwd,
        );
      }
      // Emit state if runtimeInfo changed so clients get the updated model
      if (changed && options?.emit !== false) {
        this.emitState(agent);
      }
    } catch {
      // Keep existing runtimeInfo if refresh fails.
    }
  }

  private async hydrateTimelineFromLegacyProviderHistory(
    agent: ActiveManagedAgent,
    options?: HydrateTimelineOptions,
  ): Promise<void> {
    if (agent.historyPrimed && !options?.force) {
      return;
    }

    const broadcast = options?.broadcast ?? false;
    const broadcastTimeline = options?.broadcastTimeline ?? broadcast;

    if (options?.force) {
      await this.forceHydrateTimelineFromLegacyProviderHistory(
        agent,
        typeof broadcast === "function" ? broadcast() : broadcast,
        typeof broadcastTimeline === "function" ? broadcastTimeline() : broadcastTimeline,
      );
      return;
    }

    await this.primeTimelineFromLegacyProviderHistory(agent, broadcast);
  }

  /**
   * Puts the conversations earlier clean cuts ended back in front of this one:
   * each cut's marker, preceded by the history of the provider session it
   * ended. The chain comes from the agent's stored record, else from the
   * metadata the cut wrote into the first message of each conversation. The
   * first user message after each cut loses its summary preamble, so the
   * timeline shows what the user wrote.
   */
  private async expandCleanCutHistory(
    agent: ActiveManagedAgent,
    current: TimelineStreamEvent[],
  ): Promise<TimelineStreamEvent[]> {
    let stored: CleanCutMarker[] = [];
    if (this.registry) {
      const record = await this.registry.get(agent.id).catch(() => null);
      stored = (record?.cleanCuts ?? []) as CleanCutMarker[];
    }
    const segments: TimelineStreamEvent[][] = [];
    const visited = new Set<string>();
    const currentSessionId = agent.persistence?.sessionId ?? agent.session.id;
    if (currentSessionId) visited.add(currentSessionId);
    let events = current;
    let storedIndex = stored.length - 1;
    for (let depth = 0; depth < MAX_CLEAN_CUT_CHAIN; depth += 1) {
      const { events: stripped, marker: parsed } = stripCleanCutPreamble(events);
      segments.unshift(stripped);
      const marker = storedIndex >= 0 ? stored[storedIndex--] : parsed;
      if (!marker) break;
      segments.unshift([
        {
          type: "timeline",
          provider: marker.provider ?? agent.provider,
          item: {
            type: "compaction",
            status: "completed",
            trigger: "manual",
            cleanCut: marker,
          },
          ...(marker.cutAt ? { timestamp: marker.cutAt } : {}),
        },
      ]);
      const sessionId = marker.previousSessionId;
      if (!sessionId || visited.has(sessionId)) break;
      visited.add(sessionId);
      const earlier = await this.loadEndedSessionHistory(
        agent,
        marker.previousProvider ?? agent.provider,
        sessionId,
      );
      if (!earlier) break;
      events = earlier;
    }
    return segments.flat();
  }

  /** Reads the history of a provider session a clean cut ended, without resuming it for work. */
  private async loadEndedSessionHistory(
    agent: ActiveManagedAgent,
    provider: AgentProvider,
    sessionId: string,
  ): Promise<TimelineStreamEvent[] | null> {
    let session: AgentSession | null = null;
    try {
      const client = this.requireClient(provider);
      const config = { ...agent.config, provider } as AgentSessionConfig;
      const launchContext = await this.buildLaunchContext(agent.id, client, config);
      session = await client.resumeSession(
        { provider, sessionId, nativeHandle: sessionId },
        this.resolveProviderLaunchConfig(config, launchContext),
        launchContext,
        { purpose: "history" },
      );
      return (await collectSessionHistory(session)).timelineEvents;
    } catch (error) {
      this.logger.warn(
        { err: error, agentId: agent.id, provider, sessionId },
        "Could not read the conversation an earlier clean cut ended",
      );
      return null;
    } finally {
      await session?.close().catch(() => undefined);
    }
  }

  private async forceHydrateTimelineFromLegacyProviderHistory(
    agent: ActiveManagedAgent,
    broadcast: boolean,
    broadcastTimeline: boolean,
  ): Promise<void> {
    const collected = await collectSessionHistory(agent.session);
    const providerSubagentEvents = collected.providerSubagentEvents;
    const historyEvents = await this.expandCleanCutHistory(agent, collected.timelineEvents);

    this.agentStreamCoalescer.flushAndDiscard(agent.id);
    await this.deleteCommittedTimeline(agent.id);
    this.timelineStore.delete(agent.id);
    this.timelineStore.initialize(agent.id, {
      timestamp: new Date().toISOString(),
    });
    agent.historyPrimed = true;

    for (const event of this.providerSubagents.deleteParent(agent.id)) {
      if (broadcast) {
        this.dispatch({ type: "provider_subagent", event });
      }
    }
    for (const event of providerSubagentEvents) {
      const update = this.providerSubagents.apply(agent.id, event.provider, event.event);
      if (broadcast) {
        this.dispatch({ type: "provider_subagent", event: update });
      }
    }
    for (const event of historyEvents) {
      const row = this.recordTimeline(
        agent.id,
        event.item,
        event.timestamp ? { timestamp: event.timestamp } : undefined,
      );
      if (broadcastTimeline) {
        this.dispatchStream(agent.id, event, {
          seq: row.seq,
          epoch: this.timelineStore.getEpoch(agent.id),
          timestamp: row.timestamp,
        });
      }
    }
    this.touchUpdatedAt(agent);
    this.emitState(agent);
  }

  private async primeTimelineFromLegacyProviderHistory(
    agent: ActiveManagedAgent,
    broadcast: boolean | (() => boolean),
  ): Promise<void> {
    const deferredBroadcast = typeof broadcast === "function";
    const timelineEvents: Array<{
      event: Extract<AgentStreamEvent, { type: "timeline" }>;
      row: AgentTimelineRow;
    }> = [];
    const providerSubagentEvents: AgentManagerEvent[] = [];
    agent.historyPrimed = false;
    try {
      const collected = await collectSessionHistory(agent.session);
      for (const event of collected.providerSubagentEvents) {
        const update = this.providerSubagents.apply(agent.id, event.provider, event.event);
        const managerEvent: AgentManagerEvent = {
          type: "provider_subagent",
          event: update,
        };
        if (deferredBroadcast) {
          providerSubagentEvents.push(managerEvent);
        } else if (broadcast) {
          this.dispatch(managerEvent);
        }
      }
      const historyEvents = await this.expandCleanCutHistory(agent, collected.timelineEvents);
      for (const event of historyEvents) {
        const row = this.recordTimeline(
          agent.id,
          event.item,
          event.timestamp ? { timestamp: event.timestamp } : undefined,
        );
        if (deferredBroadcast) {
          timelineEvents.push({ event, row });
        } else if (broadcast) {
          this.dispatchStream(agent.id, event, {
            seq: row.seq,
            epoch: this.timelineStore.getEpoch(agent.id),
            timestamp: row.timestamp,
          });
        }
      }
    } catch (error) {
      this.logger.warn({ err: error, agentId: agent.id }, "Failed to hydrate provider history");
      throw error;
    }
    agent.historyPrimed = true;

    if (typeof broadcast !== "function" || !broadcast()) {
      return;
    }
    for (const event of providerSubagentEvents) {
      this.dispatch(event);
    }
    for (const { event, row } of timelineEvents) {
      this.dispatchStream(agent.id, event, {
        seq: row.seq,
        epoch: this.timelineStore.getEpoch(agent.id),
        timestamp: row.timestamp,
      });
    }
  }

  private notifyForegroundTurnWaiters(agentId: string, event: AgentStreamEvent): void {
    const turnId = getAgentStreamEventTurnId(event);
    if (turnId == null) {
      return;
    }

    const agent = this.agents.get(agentId);
    if (!agent) {
      return;
    }

    this.runs.notifyAgentWaiters(agent, event);
    this.logger.trace(
      {
        agentId,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        event,
      },
      "agent.manager.notify_waiters.coalesced",
    );
  }

  private async handleStreamEvent(
    agent: ActiveManagedAgent,
    event: AgentStreamEvent,
    options?: HandleStreamEventOptions,
  ): Promise<boolean> {
    event = limitAgentStreamEventContent(event);
    const identified = attachManagedTurnIdentity(agent, event, options?.fromHistory === true);
    event = identified.event;
    const eventTurnId = identified.turnId;
    const isForegroundEvent = agent.activeForegroundTurnId === eventTurnId;
    this.traceHandleStreamEventStart(agent, event, eventTurnId, isForegroundEvent);
    if (
      eventTurnId &&
      isTurnTerminalEvent(event) &&
      this.runs.hasFinalizedTurn(agent, eventTurnId)
    ) {
      return false;
    }

    // Only update timestamp for live events, not history replay
    if (!options?.fromHistory) {
      this.touchUpdatedAt(agent);
      if (this.agentStreamCoalescer.handle(agent.id, event)) {
        this.traceCoalescerBuffered(agent, event, eventTurnId);
        return false;
      }
      this.agentStreamCoalescer.flushFor(agent.id);
    }

    let terminalDisposition: ActiveTurnTerminalDisposition = "untracked";
    if (isTurnTerminalEvent(event)) {
      terminalDisposition = this.applyActiveTurnTerminal(
        agent,
        eventTurnId,
        options?.fromHistory === true,
      );
    }

    const flags: StreamEventFlags = {
      shouldDispatchEvent: true,
      shouldNotifyWaiters: true,
    };

    const dispatchPromise = this.dispatchStreamEventByType({
      agent,
      event,
      options,
      isForegroundEvent,
      eventTurnId,
      terminalDisposition,
      flags,
    });
    if (dispatchPromise) {
      await dispatchPromise;
    }

    if (!options?.fromHistory) {
      if (isTurnTerminalEvent(event)) {
        this.onWorkspaceFilesMayHaveChanged?.({ cwd: agent.cwd });
        this.runs.settleTerminalRun(agent.id, eventTurnId);
        if (isForegroundEvent) {
          this.finalizeForegroundTurn(agent, eventTurnId);
        }
      }

      if (flags.shouldDispatchEvent) {
        this.dispatchStream(agent.id, event, {
          timestamp: new Date().toISOString(),
        });
      }
    }

    this.traceHandleStreamEventEnd(agent, event, eventTurnId, flags);

    return flags.shouldNotifyWaiters;
  }

  private traceHandleStreamEventStart(
    agent: ActiveManagedAgent,
    event: AgentStreamEvent,
    turnId: string | undefined,
    isForegroundEvent: boolean,
  ): void {
    this.logger.trace(
      {
        agentId: agent.id,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        isForegroundEvent,
        event,
      },
      "agent.manager.handle_stream_event.start",
    );
  }

  private traceCoalescerBuffered(
    agent: ActiveManagedAgent,
    event: AgentStreamEvent,
    turnId: string | undefined,
  ): void {
    this.logger.trace(
      {
        agentId: agent.id,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        event,
      },
      "agent.manager.coalescer.buffer",
    );
  }

  private traceHandleStreamEventEnd(
    agent: ActiveManagedAgent,
    event: AgentStreamEvent,
    turnId: string | undefined,
    flags: StreamEventFlags,
  ): void {
    this.logger.trace(
      {
        agentId: agent.id,
        provider: event.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        shouldDispatchEvent: flags.shouldDispatchEvent,
        shouldNotifyWaiters: flags.shouldNotifyWaiters,
        event,
      },
      "agent.manager.handle_stream_event.end",
    );
  }

  private dispatchStreamEventByType(params: {
    agent: ActiveManagedAgent;
    event: AgentStreamEvent;
    options: HandleStreamEventOptions | undefined;
    isForegroundEvent: boolean;
    eventTurnId: string | undefined;
    terminalDisposition: ActiveTurnTerminalDisposition;
    flags: StreamEventFlags;
  }): Promise<void> | undefined {
    const { agent, event, options, isForegroundEvent, eventTurnId, terminalDisposition, flags } =
      params;
    switch (event.type) {
      case "thread_started":
        this.onStreamThreadStarted(agent);
        return undefined;
      case "usage_updated":
        this.onStreamUsageUpdated(agent, event, options);
        return undefined;
      case "session_notice":
        // Kept on the agent so late-attaching clients get it from the snapshot; the event is
        // still dispatched so clients without session_notices receive the legacy text live.
        agent.sessionNotices ??= new Map();
        agent.sessionNotices.set(event.notice.id, event.notice);
        this.emitState(agent);
        return undefined;
      case "mode_changed":
        agent.currentModeId = event.currentModeId;
        agent.availableModes = event.availableModes;
        if (agent.runtimeInfo) {
          agent.runtimeInfo = {
            ...agent.runtimeInfo,
            modeId: event.currentModeId,
          };
        }
        flags.shouldDispatchEvent = false;
        this.emitState(agent);
        return undefined;
      case "model_changed":
        agent.runtimeInfo = event.runtimeInfo;
        if (!agent.persistence && event.runtimeInfo.sessionId) {
          agent.persistence = attachPersistenceCwd(
            {
              provider: agent.provider,
              sessionId: event.runtimeInfo.sessionId,
            },
            agent.cwd,
          );
        }
        agent.currentModeId = event.runtimeInfo.modeId ?? agent.currentModeId;
        flags.shouldDispatchEvent = false;
        this.emitState(agent);
        return undefined;
      case "thinking_option_changed":
        agent.config.thinkingOptionId = event.thinkingOptionId ?? undefined;
        if (agent.runtimeInfo) {
          agent.runtimeInfo = {
            ...agent.runtimeInfo,
            thinkingOptionId: event.thinkingOptionId,
          };
        }
        flags.shouldDispatchEvent = false;
        this.emitState(agent);
        return undefined;
      case "timeline":
        return this.onStreamTimelineEvent({ agent, event, options, flags });
      case "turn_completed":
        this.onStreamTurnCompleted({
          agent,
          event,
          eventTurnId,
          isForegroundEvent,
          terminalDisposition,
        });
        return undefined;
      case "turn_failed":
        return this.onStreamTurnFailed({
          agent,
          event,
          eventTurnId,
          isForegroundEvent,
          terminalDisposition,
          options,
        });
      case "turn_canceled":
        this.onStreamTurnCanceled({
          agent,
          event,
          eventTurnId,
          isForegroundEvent,
          terminalDisposition,
          options,
        });
        return undefined;
      case "turn_started":
        this.onStreamTurnStarted({
          agent,
          eventTurnId,
          isForegroundEvent,
          flags,
        });
        return undefined;
      case "permission_requested":
        this.onStreamPermissionRequested(agent, event);
        return undefined;
      case "permission_resolved":
        this.onStreamPermissionResolved({ agent, event, options, flags });
        return undefined;
      default:
        return undefined;
    }
  }

  private onStreamThreadStarted(agent: ActiveManagedAgent): void {
    const previousSessionId = agent.persistence?.sessionId ?? null;
    const handle = agent.session.describePersistence();
    if (handle) {
      agent.persistence = attachPersistenceCwd(handle, agent.cwd);
      if (agent.persistence?.sessionId !== previousSessionId) {
        this.emitState(agent);
      }
    }
    void this.refreshRuntimeInfo(agent);
  }

  private async onStreamTimelineEvent(params: {
    agent: ActiveManagedAgent;
    event: Extract<AgentStreamEvent, { type: "timeline" }>;
    options: { fromHistory?: boolean } | undefined;
    flags: StreamEventFlags;
  }): Promise<void> {
    const { agent, event, options, flags } = params;

    if (event.item.type === "user_message" && isSystemInjectedEnvelope(event.item.text)) {
      flags.shouldDispatchEvent = false;
      flags.shouldNotifyWaiters = false;
      return;
    }

    if (
      event.item.type === "user_message" &&
      event.item.clientMessageId &&
      this.reconcileSubmittedPromptEcho(agent, event.item, event.turnId)
    ) {
      flags.shouldDispatchEvent = false;
      flags.shouldNotifyWaiters = false;
      return;
    }

    if (options?.fromHistory) {
      this.recordTimeline(
        agent.id,
        event.item,
        event.timestamp ? { timestamp: event.timestamp } : undefined,
      );
      flags.shouldDispatchEvent = false;
      flags.shouldNotifyWaiters = false;
      return;
    }

    this.recordAndDispatchTimelineItem(agent.id, event.item, event.provider, event.turnId);
    if (event.item.type === "user_message") {
      agent.lastUserMessageAt = new Date();
      this.emitState(agent);
    }
    flags.shouldDispatchEvent = false;
    flags.shouldNotifyWaiters = true;
  }

  private onStreamUsageUpdated(
    agent: ActiveManagedAgent,
    event: Extract<AgentStreamEvent, { type: "usage_updated" }>,
    options: HandleStreamEventOptions | undefined,
  ): void {
    // Replayed history is not a fresh send; it must not restart the cache clock,
    // nor replace the stored usage of the last real turn with an older or
    // partial figure (a replay may report no context size).
    if (options?.fromHistory) {
      agent.lastUsage = agent.lastUsage ? { ...event.usage, ...agent.lastUsage } : event.usage;
    } else {
      agent.lastUsage = event.usage;
      agent.lastUsageAt = new Date();
    }
    this.emitState(agent);
  }

  private onStreamTurnCompleted(params: {
    agent: ActiveManagedAgent;
    event: Extract<AgentStreamEvent, { type: "turn_completed" }>;
    eventTurnId: string | undefined;
    isForegroundEvent: boolean;
    terminalDisposition: ActiveTurnTerminalDisposition;
  }): void {
    const { agent, event, eventTurnId, isForegroundEvent, terminalDisposition } = params;
    this.logger.trace(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: eventTurnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
      },
      "agent.manager.turn.completed",
    );
    if (terminalDisposition === "stale") return;
    if (event.usage) {
      agent.lastUsage = { ...agent.lastUsage, ...event.usage };
    }
    agent.usageTotals = addTurnUsage(agent.usageTotals, event.usage);
    // A completed turn used the prompt cache whether or not it reported
    // figures, so the cache clock restarts here either way.
    agent.lastUsageAt = new Date();
    this.logger.info(
      {
        agentId: agent.id,
        provider: agent.provider,
        turnId: eventTurnId,
        lastUsageAt: agent.lastUsageAt.toISOString(),
        contextWindowUsedTokens: agent.lastUsage?.contextWindowUsedTokens,
        contextWindowMaxTokens: agent.lastUsage?.contextWindowMaxTokens,
        inputTokens: agent.lastUsage?.inputTokens,
        cachedInputTokens: agent.lastUsage?.cachedInputTokens,
      },
      "agent.manager.turn.usage",
    );
    // If no usage on turn_completed, keep lastUsage as-is so context window
    // data accumulated during streaming isn't lost when the provider omits
    // it from the completion event.
    agent.lastError = undefined;
    if (
      !isForegroundEvent &&
      !agent.activeForegroundTurnId &&
      agent.lifecycle !== "idle" &&
      !agent.pendingReplacement
    ) {
      (agent as ActiveManagedAgent).lifecycle = "idle";
      this.emitState(agent);
    }
    void this.refreshRuntimeInfo(agent);
  }

  private async onStreamTurnFailed(params: {
    agent: ActiveManagedAgent;
    event: Extract<AgentStreamEvent, { type: "turn_failed" }>;
    eventTurnId: string | undefined;
    isForegroundEvent: boolean;
    terminalDisposition: ActiveTurnTerminalDisposition;
    options: { fromHistory?: boolean } | undefined;
  }): Promise<void> {
    const { agent, event, eventTurnId, isForegroundEvent, terminalDisposition, options } = params;
    this.logger.warn(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: eventTurnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        eventTurnId,
        error: event.error,
        code: event.code,
        diagnostic: event.diagnostic,
      },
      "handleStreamEvent: turn_failed",
    );
    if (terminalDisposition === "stale") return;
    if (!isForegroundEvent && !agent.activeForegroundTurnId) {
      agent.lifecycle = "error";
    }
    agent.lastError = event.error;
    await this.appendSystemErrorTimelineMessage(
      agent,
      event.provider,
      this.formatTurnFailedMessage(event),
      options,
      {
        kind: "turn",
        ...(event.code ? { code: event.code } : {}),
        ...(this.isLatestPromptUnacknowledged(agent.id) ? { unrecorded: true } : {}),
      },
    );
    this.resolvePendingPermissionsForAgent(agent, event.provider, options, "Turn failed");
    if (!isForegroundEvent && !agent.activeForegroundTurnId) {
      this.emitState(agent);
    }
  }

  private onStreamTurnCanceled(params: {
    agent: ActiveManagedAgent;
    event: Extract<AgentStreamEvent, { type: "turn_canceled" }>;
    eventTurnId: string | undefined;
    isForegroundEvent: boolean;
    terminalDisposition: ActiveTurnTerminalDisposition;
    options:
      | {
          fromHistory?: boolean;
        }
      | undefined;
  }): void {
    const { agent, event, eventTurnId, isForegroundEvent, terminalDisposition, options } = params;
    this.logger.trace(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: eventTurnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        eventTurnId,
      },
      "agent.manager.turn.canceled",
    );
    if (terminalDisposition === "stale") return;
    if (!isForegroundEvent && !agent.activeForegroundTurnId && !agent.pendingReplacement) {
      agent.lifecycle = "idle";
    }
    agent.lastError = undefined;
    this.resolvePendingPermissionsForAgent(agent, event.provider, options, "Interrupted");
    if (!isForegroundEvent && !agent.activeForegroundTurnId) {
      this.emitState(agent);
    }
  }

  private onStreamTurnStarted(params: {
    agent: ActiveManagedAgent;
    eventTurnId: string | undefined;
    isForegroundEvent: boolean;
    flags: StreamEventFlags;
  }): void {
    const { agent, eventTurnId, isForegroundEvent, flags } = params;
    this.logger.trace(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: eventTurnId,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
      },
      "agent.manager.turn.started",
    );
    if (isForegroundEvent) {
      flags.shouldDispatchEvent = false;
      flags.shouldNotifyWaiters = false;
      return;
    }
    if (agent.activeForegroundTurnId) {
      flags.shouldDispatchEvent = false;
      flags.shouldNotifyWaiters = false;
      return;
    }
    this.runs.trackAutonomousRun(agent.id, eventTurnId ?? null);
    if (eventTurnId) {
      this.openActiveTurn(agent, eventTurnId, new Date());
    }
    agent.lifecycle = "running";
    this.emitState(agent);
  }

  private onStreamPermissionRequested(
    agent: ActiveManagedAgent,
    event: Extract<AgentStreamEvent, { type: "permission_requested" }>,
  ): void {
    const hadPendingPermissions = agent.pendingPermissions.size > 0;
    agent.pendingPermissions.set(event.request.id, event.request);
    if (!hadPendingPermissions && !agent.internal) {
      this.broadcastAgentAttention(agent, "permission");
    }
    this.emitState(agent);
  }

  private onStreamPermissionResolved(params: {
    agent: ActiveManagedAgent;
    event: Extract<AgentStreamEvent, { type: "permission_resolved" }>;
    options: { fromHistory?: boolean } | undefined;
    flags: StreamEventFlags;
  }): void {
    const { agent, event, options, flags } = params;
    agent.pendingPermissions.delete(event.requestId);
    if (!options?.fromHistory && agent.inFlightPermissionResponses.has(event.requestId)) {
      agent.bufferedPermissionResolutions.set(event.requestId, event);
      flags.shouldDispatchEvent = false;
      return;
    }
    this.emitState(agent);
  }

  private resolvePendingPermissionsForAgent(
    agent: ActiveManagedAgent,
    provider: AgentProvider,
    options: { fromHistory?: boolean } | undefined,
    message: string,
  ): void {
    for (const [requestId] of agent.pendingPermissions) {
      agent.pendingPermissions.delete(requestId);
      if (!options?.fromHistory) {
        this.dispatchStream(agent.id, {
          type: "permission_resolved",
          provider,
          requestId,
          resolution: { behavior: "deny", message },
        });
      }
    }
  }

  private recordAndDispatchTimelineItem(
    agentId: string,
    item: AgentTimelineItem,
    provider: AgentProvider,
    turnId?: string,
    options?: { providerMessageId?: string; providerEchoed?: boolean },
  ): AgentStreamEvent {
    const row = this.recordTimeline(agentId, item, { ...options, turnId });
    const event: AgentStreamEvent = {
      type: "timeline",
      item,
      provider,
      ...(turnId !== undefined ? { turnId } : {}),
    };
    this.dispatchStream(agentId, event, {
      seq: row.seq,
      epoch: this.timelineStore.getEpoch(agentId),
      timestamp: row.timestamp,
    });

    if (item.type === "tool_call" && item.status !== "running" && toolCallMayTouchFiles(item)) {
      const agent = this.agents.get(agentId);
      if (agent) {
        this.onWorkspaceFilesMayHaveChanged?.({ cwd: agent.cwd });
      }
    }
    if (
      item.type === "tool_call" &&
      item.status === "completed" &&
      item.detail?.type === "shell" &&
      commandMayHaveChangedExternalState(item.detail.command)
    ) {
      const agent = this.agents.get(agentId);
      if (agent) {
        this.onWorkspaceStateMayHaveChanged?.({ cwd: agent.cwd });
      }
    }

    return event;
  }

  private recordSubmittedPrompt(
    agent: ActiveManagedAgent,
    prompt: AgentPromptInput,
    clientMessageId: string,
    options?: {
      messageId?: string;
      providerMessageId?: string;
      providerEchoed?: boolean;
      turnId?: string;
      images?: UserMessageImage[];
    },
  ): void {
    if (this.timelineStore.getSubmittedUserMessage(agent.id, clientMessageId)) {
      return;
    }
    this.touchUpdatedAt(agent);
    agent.lastUserMessageAt = new Date();
    const images = options?.images ?? persistPromptImages(promptImagesOf(prompt));
    const item: AgentTimelineItem = {
      type: "user_message",
      text: submittedPromptText(prompt),
      clientMessageId,
      ...(options?.messageId ? { messageId: options.messageId } : {}),
      ...(images.length > 0 ? { images } : {}),
    };
    this.recordAndDispatchTimelineItem(agent.id, item, agent.provider, options?.turnId, options);
  }

  private reconcileSubmittedPromptEcho(
    agent: ActiveManagedAgent,
    item: Extract<AgentTimelineItem, { type: "user_message" }>,
    turnId?: string,
  ): AgentTimelineRow | null {
    const { clientMessageId, messageId } = item;
    if (!clientMessageId) return null;
    let existing = this.timelineStore.getSubmittedUserMessage(agent.id, clientMessageId);
    if (!existing) {
      this.recordSubmittedPrompt(agent, item.text, clientMessageId, {
        messageId: clientMessageId,
        ...(messageId ? { providerMessageId: messageId } : {}),
        providerEchoed: true,
        ...(turnId ? { turnId } : {}),
        ...(item.images ? { images: item.images } : {}),
      });
      existing = this.timelineStore.getSubmittedUserMessage(agent.id, clientMessageId);
    }
    if (!existing || existing.item.type !== "user_message") return null;
    // Any echo counts as the provider recording the prompt, even one without its own id
    // (pi/omp commands that start no agent turn, an omp id lookup that failed).
    if (messageId || !existing.providerEchoed) {
      const enriched = this.timelineStore.enrichSubmittedUserMessage(
        agent.id,
        clientMessageId,
        messageId,
      );
      if (enriched) this.enqueueDurableTimelineUpdate(agent.id, enriched);
    }
    return existing;
  }

  private async appendSystemErrorTimelineMessage(
    agent: ActiveManagedAgent,
    provider: AgentProvider,
    message: string,
    options?: { fromHistory?: boolean },
    failure?: AgentMessageFailure,
  ): Promise<void> {
    if (options?.fromHistory) {
      return;
    }

    const normalized = message.trim();
    if (!normalized) {
      return;
    }

    const text = `${SYSTEM_ERROR_PREFIX} ${normalized}`;
    const lastItem = await this.getLastItemFromStores(agent.id);
    if (lastItem?.type === "assistant_message" && lastItem.text === text) {
      return;
    }

    const item: AgentTimelineItem = {
      type: "assistant_message",
      text,
      ...(failure ? { failure } : {}),
    };
    const row = this.recordTimeline(agent.id, item);
    this.dispatchStream(
      agent.id,
      {
        type: "timeline",
        item,
        provider,
      },
      {
        seq: row.seq,
        epoch: this.timelineStore.getEpoch(agent.id),
        timestamp: row.timestamp,
      },
    );
  }

  /**
   * Whether the latest prompt was submitted through the daemon and the provider never echoed
   * it back at all, i.e. the provider has no record of it. An echo without the provider's own
   * id still counts as recorded. Prompts that did not come through the daemon's submit path
   * are assumed recorded.
   */
  private isLatestPromptUnacknowledged(agentId: string): boolean {
    const rows = this.timelineStore.getRows(agentId);
    for (let i = rows.length - 1; i >= 0; i -= 1) {
      const row = rows[i];
      if (row?.item.type !== "user_message") continue;
      return (
        row.item.clientMessageId !== undefined &&
        row.item.messageId === row.item.clientMessageId &&
        !row.providerEchoed &&
        !row.providerMessageId
      );
    }
    return false;
  }

  private formatTurnFailedMessage(
    event: Extract<AgentStreamEvent, { type: "turn_failed" }>,
  ): string {
    const base = event.error.trim();
    const parts = [base.length > 0 ? base : "Provider run failed"];
    const code = event.code?.trim();
    if (code) {
      parts.push(`code: ${code}`);
    }
    const diagnostic = event.diagnostic?.trim();
    if (diagnostic && diagnostic !== base) {
      parts.push(diagnostic);
    }
    return parts.join("\n\n");
  }

  private recordTimeline(
    agentId: string,
    item: AgentTimelineItem,
    options?: {
      timestamp?: string;
      providerMessageId?: string;
      providerEchoed?: boolean;
      turnId?: string;
    },
  ): AgentTimelineRow {
    item = limitAgentTimelineItemContent(item);
    const row = this.timelineStore.append(agentId, item, options);
    this.enqueueDurableTimelineAppend(agentId, row);
    return row;
  }

  private emitState(agent: ManagedAgent, options?: { persist?: boolean }): void {
    // Keep attention as an edge-triggered unread signal, not a level signal.
    this.checkAndSetAttention(agent);
    if (options?.persist !== false) {
      this.enqueueBackgroundPersist(agent);
    }

    this.syncFeaturesFromSession(agent);

    this.logger.trace(
      {
        agentId: agent.id,
        provider: agent.provider,
        sessionId: agent.persistence?.sessionId ?? undefined,
        turnId: agent.activeForegroundTurnId ?? undefined,
        lifecycle: agent.lifecycle,
        activeForegroundTurnId: agent.activeForegroundTurnId,
        pendingPermissions: agent.pendingPermissions.size,
        persist: options?.persist !== false,
      },
      "agent.manager.emit_state",
    );

    this.dispatch({
      type: "agent_state",
      agent: { ...agent },
    });
  }

  private syncFeaturesFromSession(agent: ManagedAgent): void {
    if ("session" in agent && agent.session?.features) {
      agent.features = agent.session.features;
    }
  }

  private checkAndSetAttention(agent: ManagedAgent): void {
    const previousStatus = this.previousStatuses.get(agent.id);
    const currentStatus = agent.lifecycle;

    // Track the new status
    this.previousStatuses.set(agent.id, currentStatus);

    // Skip attention tracking for internal agents
    if (agent.internal) {
      return;
    }

    // Skip if already requires attention
    if (agent.attention.requiresAttention) {
      return;
    }

    // Check if agent transitioned from running to idle (finished)
    if (previousStatus === "running" && currentStatus === "idle") {
      agent.attention = {
        requiresAttention: true,
        attentionReason: "finished",
        attentionTimestamp: new Date(),
      };
      this.broadcastAgentAttention(agent, "finished");
      return;
    }

    // Check if agent entered error state
    if (previousStatus !== "error" && currentStatus === "error") {
      agent.attention = {
        requiresAttention: true,
        attentionReason: "error",
        attentionTimestamp: new Date(),
      };
      this.broadcastAgentAttention(agent, "error");
      return;
    }
  }

  private enqueueBackgroundPersist(agent: ManagedAgent): void {
    const task = this.persistSnapshot(agent).catch((err) => {
      this.logger.error({ err, agentId: agent.id }, "Failed to persist agent snapshot");
    });
    this.trackBackgroundTask(task);
  }

  private enqueueDurableTimelineAppend(agentId: string, row: AgentTimelineRow): void {
    if (!this.durableTimelineStore) {
      return;
    }
    const task = this.durableTimelineStore.bulkInsert(agentId, [row]).catch((err) => {
      this.logger.error(
        { err, agentId, seq: row.seq, itemType: row.item.type },
        "Failed to append timeline row to durable store",
      );
    });
    this.trackBackgroundTask(task);
  }

  private enqueueDurableTimelineBulkInsert(
    agentId: string,
    rows: readonly AgentTimelineRow[],
  ): void {
    if (!this.durableTimelineStore || rows.length === 0) {
      return;
    }
    const task = this.durableTimelineStore.bulkInsert(agentId, rows).catch((err) => {
      this.logger.error(
        { err, agentId, rowCount: rows.length },
        "Failed to seed durable timeline store",
      );
    });
    this.trackBackgroundTask(task);
  }

  private enqueueDurableTimelineUpdate(agentId: string, row: AgentTimelineRow): void {
    if (!this.durableTimelineStore) return;
    const task = this.durableTimelineStore.updateCommittedRow(agentId, row).catch((err) => {
      this.logger.error(
        { err, agentId, seq: row.seq, itemType: row.item.type },
        "Failed to enrich durable timeline row",
      );
    });
    this.trackBackgroundTask(task);
  }

  private trackBackgroundTask(task: Promise<void>): void {
    this.backgroundTasks.add(task);
    void task.finally(() => {
      this.backgroundTasks.delete(task);
    });
  }

  private trackAgentRegistrationOperation<T>(result: Promise<T>): Promise<T> {
    const settled = result.then(
      () => undefined,
      () => undefined,
    );
    this.agentRegistrationTasks.add(settled);
    void settled.then(() => {
      this.agentRegistrationTasks.delete(settled);
      return undefined;
    });
    return result;
  }

  /**
   * Flush any background persistence work (best-effort).
   */
  async flush(): Promise<void> {
    await this.flushTasks({ includeAgentRegistrations: false });
  }

  /**
   * Flush persistence and agent registrations that crossed the synchronous
   * shutdown barrier. Those registrations own provider sessions until they
   * either install them or close them.
   */
  async flushForShutdown(): Promise<void> {
    await this.flushTasks({ includeAgentRegistrations: true });
  }

  private async flushTasks(options: { includeAgentRegistrations: boolean }): Promise<void> {
    this.agentStreamCoalescer.flushAll();
    // Drain tasks, including tasks spawned while awaiting.
    while (
      this.backgroundTasks.size > 0 ||
      (options.includeAgentRegistrations && this.agentRegistrationTasks.size > 0)
    ) {
      const pending = options.includeAgentRegistrations
        ? [...this.backgroundTasks, ...this.agentRegistrationTasks]
        : [...this.backgroundTasks];
      await Promise.allSettled(pending);
    }
  }

  private broadcastAgentAttention(
    agent: ManagedAgent,
    reason: "finished" | "error" | "permission",
  ): void {
    if (isDelegatedAgent(agent)) {
      return;
    }

    this.onAgentAttention?.({
      agentId: agent.id,
      provider: agent.provider,
      reason,
    });
  }

  private dispatchStream(
    agentId: string,
    event: AgentStreamEvent,
    metadata?: {
      seq?: number;
      epoch?: string;
      timestamp?: string;
    },
  ): void {
    if (event.type === "timeline") {
      event = {
        ...event,
        item: limitAgentTimelineItemContent(event.item),
      };
    }
    const agent = this.agents.get(agentId);
    this.logger.trace(
      {
        agentId,
        provider: event.provider,
        sessionId: agent?.persistence?.sessionId ?? undefined,
        turnId: getAgentStreamEventTurnId(event),
        metadata,
        event,
      },
      "agent.manager.dispatch_stream",
    );
    this.dispatch({ type: "agent_stream", agentId, event, ...metadata });
  }

  private dispatch(event: AgentManagerEvent): void {
    for (const subscriber of this.subscribers) {
      if (
        subscriber.agentId &&
        event.type === "agent_stream" &&
        subscriber.agentId !== event.agentId
      ) {
        continue;
      }
      if (
        subscriber.agentId &&
        event.type === "agent_state" &&
        subscriber.agentId !== event.agent.id
      ) {
        continue;
      }
      if (
        subscriber.agentId &&
        event.type === "provider_subagent" &&
        subscriber.agentId !==
          (event.event.type === "upsert"
            ? event.event.subagent.parentAgentId
            : event.event.parentAgentId)
      ) {
        continue;
      }
      // Skip internal agents for global subscribers (those without a specific agentId)
      if (!subscriber.agentId && this.eventBelongsToInternalAgent(event)) {
        continue;
      }
      subscriber.callback(event);
    }
    if (this.pendingIdleReloads.size > 0) {
      const agentId = idleReloadAgentIdOf(event);
      if (agentId && this.pendingIdleReloads.has(agentId)) {
        // Defer past the emitting call so its state mutation completes first.
        queueMicrotask(() => this.checkPendingIdleReload(agentId));
      }
    }
  }

  private eventBelongsToInternalAgent(event: AgentManagerEvent): boolean {
    if (event.type === "agent_state") return event.agent.internal === true;
    if (event.type === "agent_stream") return this.agents.get(event.agentId)?.internal === true;
    if (event.type !== "provider_subagent") return false;
    const parentAgentId =
      event.event.type === "upsert"
        ? event.event.subagent.parentAgentId
        : event.event.parentAgentId;
    return this.agents.get(parentAgentId)?.internal === true;
  }

  private async normalizeConfig(
    config: AgentSessionConfig,
    options: NormalizeConfigOptions = {},
  ): Promise<AgentSessionConfig> {
    const normalized: AgentSessionConfig = { ...config };

    // Always resolve cwd to absolute path for consistent history file lookup
    if (normalized.cwd) {
      normalized.cwd = resolve(normalized.cwd);
      try {
        const cwdStats = await stat(normalized.cwd);
        if (!cwdStats.isDirectory()) {
          throw new Error(`Working directory is not a directory: ${normalized.cwd}`);
        }
      } catch (error) {
        if (
          error instanceof Error &&
          "code" in error &&
          (error as NodeJS.ErrnoException).code === "ENOENT"
        ) {
          throw new Error(`Working directory does not exist: ${normalized.cwd}`, { cause: error });
        }
        if (error instanceof Error) {
          throw error;
        }
        throw new Error(`Failed to access working directory: ${normalized.cwd}`, { cause: error });
      }
    }

    if (typeof normalized.model === "string") {
      const trimmed = normalized.model.trim();
      normalized.model = trimmed.length > 0 && trimmed !== "default" ? trimmed : undefined;
    }

    const shouldResolveDefaultModel = options.resolveDefaultModel ?? true;
    if (shouldResolveDefaultModel && !normalized.model) {
      const defaultModelId = await this.resolveDefaultModelId(normalized);
      if (defaultModelId) {
        normalized.model = defaultModelId;
      }
    }

    this.pinProviderAccount(normalized);
    this.assertModelAllowedForProviderAccount(normalized);

    return this.applyProviderConfiguration(normalized);
  }

  /**
   * COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
   * Rejects a model the agent's provider account is not permitted to run. This
   * is the authoritative server-side gate: it sits on the shared normalize path
   * so create and resume are both covered, whatever the client sent.
   *
   * An account with no restriction, or a provider with no accounts capability,
   * resolves to undefined and permits everything.
   */
  private assertModelAllowedForProviderAccount(config: AgentSessionConfig): void {
    if (!this.resolveProviderAccountAllowedModels) return;
    let allowed: string[] | undefined;
    try {
      allowed = this.resolveProviderAccountAllowedModels(config.provider, config.providerAccountId);
    } catch (error) {
      // A failure to read the restriction must not block a launch.
      this.logger.warn(
        { err: error, provider: config.provider },
        "Failed to resolve provider account model restrictions; allowing all models",
      );
      return;
    }
    if (!allowed) return;

    if (allowed.length === 0) {
      throw new Error(`The provider account selected for '${config.provider}' permits no models`);
    }
    if (config.model && !allowed.includes(config.model)) {
      throw new Error(
        `Model '${config.model}' is not permitted for the provider account selected for '${config.provider}'`,
      );
    }
  }

  private applyProviderConfiguration(config: AgentSessionConfig): AgentSessionConfig {
    const definition = this.providerDefinitions.get(config.provider);
    if (config.providerOptions !== undefined && !definition?.validateOptions) {
      throw new Error(`Provider '${config.provider}' does not accept providerOptions`);
    }
    const validatedOptions = definition?.validateOptions?.(config.providerOptions);
    const withOptions = definition?.applyOptions
      ? definition.applyOptions(config, validatedOptions)
      : config;
    this.validateToolPolicyServers(withOptions);
    if (withOptions.toolPolicy && !definition?.applyToolPolicy) {
      throw new Error(
        `Provider '${config.provider}' cannot preapprove exact MCP tools for unattended execution`,
      );
    }
    return definition?.applyToolPolicy
      ? definition.applyToolPolicy(withOptions, withOptions.toolPolicy)
      : withOptions;
  }

  private validateToolPolicyServers(config: AgentSessionConfig): void {
    if (!config.toolPolicy) return;
    const serverNames = new Set(Object.keys(config.mcpServers ?? {}));
    for (const grant of config.toolPolicy.preapproved) {
      if (!serverNames.has(grant.server)) {
        throw new Error(
          `toolPolicy preapproval '${grant.server}.${grant.tool}' requires MCP server '${grant.server}' in the same agent request`,
        );
      }
    }
  }

  private async resolveDefaultModelId(config: AgentSessionConfig): Promise<string | undefined> {
    const client = this.clients.get(config.provider);
    if (!client) {
      return undefined;
    }
    try {
      const catalog = await client.fetchCatalog({
        scope: "workspace",
        cwd: config.cwd,
        force: false,
      });
      return (catalog.models.find((model) => model.isDefault) ?? catalog.models[0])?.id;
    } catch {
      // Provider may not support model listing — leave model undefined.
      return undefined;
    }
  }

  private async prepareSessionConfig(
    config: AgentSessionConfig,
    agentId: string,
    env?: Record<string, string>,
  ): Promise<PreparedSessionConfig> {
    if (isChatCwd(this.chatsRoot, config.cwd)) {
      const storedConfig = await this.normalizeConfig(sanitizeChatSessionConfig(config), { env });
      return {
        storedConfig,
        launchConfig: applyChatLaunchConfig(this.applyDaemonAppendSystemPrompt(storedConfig)),
      };
    }
    const storedConfig = await this.normalizeConfig(stripInternalFroggMcpServer(config), { env });
    const launchConfig = this.applyDaemonAppendSystemPrompt(
      withRuntimeFroggMcpServer({
        config: storedConfig,
        agentId,
        mcpBaseUrl: this.mcpBaseUrl,
        mcpAuthToken: this.mcpAuthToken,
      }),
      [this.builtInSystemPrompt, this.resolveWorkspaceSystemPrompt?.(config.cwd) ?? ""]
        .filter((part) => part.length > 0)
        .join("\n\n"),
    );
    return { storedConfig, launchConfig };
  }

  private applyDaemonAppendSystemPrompt(
    config: AgentSessionConfig,
    builtIn = "",
  ): AgentSessionConfig {
    const daemonAppendSystemPrompt = [
      builtIn.trim(),
      this.appendSystemPrompt.trim(),
      this.accountSystemPromptFor(config),
    ]
      .filter((part) => part.length > 0)
      .join("\n\n");
    const next = { ...config };
    delete next.daemonAppendSystemPrompt;

    return daemonAppendSystemPrompt
      ? {
          ...next,
          daemonAppendSystemPrompt,
        }
      : next;
  }

  /** COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19. */
  private accountSystemPromptFor(config: AgentSessionConfig): string {
    if (!this.resolveProviderAccountSystemPrompt) return "";
    try {
      return (
        this.resolveProviderAccountSystemPrompt(config.provider, config.providerAccountId) ?? ""
      ).trim();
    } catch (error) {
      // A failure to read the prompt must not block a launch.
      this.logger.warn(
        { err: error, provider: config.provider },
        "Failed to resolve provider account system prompt",
      );
      return "";
    }
  }

  private async buildLaunchContext(
    agentId: string,
    client: AgentClient,
    config: Pick<AgentSessionConfig, "provider" | "cwd" | "providerAccountId">,
    env?: Record<string, string>,
  ): Promise<AgentLaunchContext> {
    const cwd = config.cwd;
    const baseEnv = {
      ...this.resolveProviderAccountLaunchEnv(agentId, config),
      ...env,
    };
    const context: AgentLaunchContext = {
      agentId,
      env: {
        ...baseEnv,
        ...resolveAgentCliEnv(baseEnv),
        ...withBrandEnvAliases({
          FROGG_AGENT_ID: agentId,
          // The `s_…` ID the sidebar shows for this agent; resolves wherever FROGG_AGENT_ID does.
          FROGG_SESSION_ID: toSessionId(agentId),
          FROGG_AGENT_CWD: cwd,
        }),
      },
    };
    const chat = isChatCwd(this.chatsRoot, cwd);
    if (chat && client.capabilities.supportsChatProfile !== true) {
      throw new Error(`Provider '${config.provider}' is not available in chats`);
    }
    if (!chat && this.resolveSkillLaunchPolicy) {
      context.skills = this.resolveSkillLaunchPolicy();
    }
    if (
      !chat &&
      this.froggToolsEnabled &&
      client.capabilities.supportsNativeFroggTools &&
      this.froggToolCatalogFactory
    ) {
      context.froggTools = await this.froggToolCatalogFactory({
        callerAgentId: agentId,
      });
    }
    return context;
  }

  /**
   * Pins an absent `providerAccountId` to the account it resolves to right now
   * (the daemon-wide active account, or `null` for the primary config dir).
   *
   * Without this an agent created with no explicit account followed the
   * daemon-wide active account at every launch: after the user switched
   * accounts, resuming an old conversation silently ran it on the new account
   * and re-sent its whole context uncached, and clients named the current
   * active account rather than the one the agent actually ran on.
   *
   * Runs on every create, import and resume, so it is also the migration for
   * agents persisted before pinning existed. The daemon keeps no record of the
   * config dir such an agent last actually ran with, so the least surprising
   * choice is the account it would have launched with anyway — the one active
   * now — frozen from this launch on (and persisted with the agent's config).
   * Older clients may keep sending `undefined`; the daemon pins it here, and the
   * wire shape (`string | null | undefined`) is unchanged.
   */
  private pinProviderAccount(config: AgentSessionConfig): void {
    if (config.providerAccountId !== undefined || !this.resolveAgentProviderAccountEnv) return;
    try {
      const { resolvedAccountId } = this.resolveAgentProviderAccountEnv(config.provider, undefined);
      if (resolvedAccountId === undefined) return;
      config.providerAccountId = resolvedAccountId;
      this.logger.debug(
        { provider: config.provider, providerAccountId: resolvedAccountId },
        "Pinned agent to the provider account it resolves to",
      );
    } catch (error) {
      // Leave it unpinned: the launch still falls back to the active account.
      this.logger.warn(
        { err: error, provider: config.provider },
        "Failed to pin provider account for agent",
      );
    }
  }

  /**
   * COMPAT(perAgentProviderAccounts): the agent's own account wins over the
   * provider's daemon-wide active account. A `providerAccountId` that no longer
   * resolves (the account was deleted) must never fail the launch: the resolver
   * falls back to default resolution and we log it.
   */
  private resolveProviderAccountLaunchEnv(
    agentId: string,
    config: Pick<AgentSessionConfig, "provider" | "providerAccountId">,
  ): Record<string, string> {
    if (!this.resolveAgentProviderAccountEnv) return {};
    try {
      const resolved = this.resolveAgentProviderAccountEnv(
        config.provider,
        config.providerAccountId,
      );
      if (resolved.unknownAccountId) {
        this.logger.warn(
          {
            agentId,
            provider: config.provider,
            accountId: resolved.unknownAccountId,
          },
          "Provider account for agent no longer exists; falling back to the provider default account",
        );
      }
      return resolved.env;
    } catch (error) {
      this.logger.warn(
        { err: error, agentId, provider: config.provider },
        "Failed to resolve provider account env for agent launch",
      );
      return {};
    }
  }

  private resolveProviderLaunchConfig(
    launchConfig: AgentSessionConfig,
    launchContext: AgentLaunchContext,
  ): AgentSessionConfig {
    return launchContext.froggTools ? stripInternalFroggMcpServer(launchConfig) : launchConfig;
  }

  private async requireAvailableClient(options: { provider: AgentProvider }): Promise<AgentClient> {
    const client = this.clients.get(options.provider);
    if (!client) {
      const configuredProviders = this.getConfiguredProviderIds();
      throw new Error(
        `Unknown provider '${
          options.provider
        }'. Configured providers: ${formatProviderList(configuredProviders)}.`,
      );
    }

    let unavailableReason: string | null = null;
    try {
      const available = await client.isAvailable();
      if (available) {
        return client;
      }
    } catch (error) {
      unavailableReason = error instanceof Error ? error.message : String(error);
    }

    const availableProviders = (await this.listProviderAvailability())
      .filter((entry) => entry.available)
      .map((entry) => entry.provider);
    const providerList = formatProviderList(availableProviders);
    const reason = unavailableReason ? ` Reason: ${unavailableReason}.` : "";
    throw new Error(
      `Provider '${options.provider}' is not available.${reason} Available providers: ${providerList}. Use one of those providers, or install/configure '${options.provider}'.`,
    );
  }

  private requireEnabledProvider(provider: AgentProvider): void {
    if (this.providerEnabled.get(provider) === false) {
      throw new Error(`Provider '${provider}' is disabled`);
    }
  }

  private getConfiguredProviderIds(): AgentProvider[] {
    return Array.from(new Set([...this.providerEnabled.keys(), ...this.clients.keys()]));
  }

  private requireClient(provider: AgentProvider): AgentClient {
    const client = this.clients.get(provider);
    if (!client) {
      throw new Error(`No client registered for provider '${provider}'`);
    }
    return client;
  }

  /**
   * Writes which uploads a prompt hands to the provider, at every hand-off rather than only
   * where the timeline records the prompt, so no conversation's claim on a shared upload is
   * missed. It completes before the provider sees the prompt: when the claim cannot be written
   * the send fails, so a sent upload can never lack its claim.
   *
   * Null when there is nothing to write, so a prompt without uploads reaches the provider
   * exactly as synchronously as it always did.
   */
  private recordPromptUploads(agentId: string, prompt: AgentPromptInput): Promise<void> | null {
    const store = this.uploadReferences;
    if (!store || !promptCarriesUploads(prompt)) return null;
    return this.writePromptUploadClaim(store, agentId, prompt);
  }

  private async writePromptUploadClaim(
    store: UploadReferenceStore,
    agentId: string,
    prompt: AgentPromptInput,
  ): Promise<void> {
    try {
      await store.recordPrompt(agentId, prompt);
    } catch (error) {
      this.logger.error(
        { err: error, agentId },
        "Failed to record the uploads a prompt sends; not sending it",
      );
      throw new Error(
        `Not sent: could not record its attached files (${
          error instanceof Error ? error.message : String(error)
        })`,
        { cause: error },
      );
    }
  }

  /**
   * Deletes the uploads only this agent's conversation sent; run it after the conversation
   * itself is gone. Returns the deleted upload ids.
   */
  async deleteAgentOwnUploads(agentId: string): Promise<string[]> {
    return (await this.uploadReferences?.deleteUploadsOnlyReferencedBy(agentId)) ?? [];
  }

  /**
   * What deleting an agent takes with it, decided the way archiving decides: a child that
   * archiving would detach (another workspace, or open in a tab elsewhere) is detached, every
   * other descendant is deleted, archived ones included, so no record is left pointing at a
   * deleted parent. Deletions are ordered leaves first and end with the agent itself.
   */
  async planDeleteCascade(
    agentId: string,
  ): Promise<{ deletions: StoredAgentRecord[]; detachIds: string[] }> {
    const records = await this.requireRegistry().list();
    const root = records.find((record) => record.id === agentId);
    if (!root) {
      throw new Error(`Agent ${agentId} has no stored record to delete.`);
    }
    const deletions: StoredAgentRecord[] = [];
    const detachIds: string[] = [];
    const seen = new Set([agentId]);
    const visit = (parent: StoredAgentRecord): void => {
      for (const record of records) {
        if (record.labels?.[PARENT_AGENT_ID_LABEL] !== parent.id) continue;
        if (seen.has(record.id)) continue;
        seen.add(record.id);
        if (!record.archivedAt && shouldDetachFromArchivedParent(parent, record)) {
          detachIds.push(record.id);
          continue;
        }
        visit(record);
        deletions.push(record);
      }
    };
    visit(root);
    deletions.push(root);
    return { deletions, detachIds };
  }

  /**
   * Every provider that can search its own conversations, searched for the upload ids. A
   * provider whose accounts cannot be listed, or whose search throws, comes back with errors,
   * which makes its agents unauditable.
   */
  async scanProvidersForUploads(uploadIds: string[]): Promise<Map<string, NativeUploadScanResult>> {
    const results = new Map<string, NativeUploadScanResult>();
    for (const [provider, client] of this.clients) {
      if (!client.scanNativeSessionsForUploads) continue;
      try {
        const configDirs = this.listProviderAccountConfigDirs?.(provider) ?? [];
        results.set(provider, await client.scanNativeSessionsForUploads({ uploadIds, configDirs }));
      } catch (error) {
        results.set(provider, {
          mentions: [],
          errors: [error instanceof Error ? error.message : String(error)],
        });
      }
    }
    return results;
  }

  /** The upload reference store, when this daemon tracks uploads. */
  get uploadReferenceStore(): UploadReferenceStore | undefined {
    return this.uploadReferences;
  }

  /** When upload tracking began, or null when unknown (no store, or its file is unreadable). */
  async uploadTrackingSince(): Promise<string | null> {
    return (await this.uploadReferences?.trackingSince()) ?? null;
  }

  /**
   * Every config directory the provider may keep state in on this machine: its default one and
   * each account's, resolved and without repeats. Throws when the accounts cannot be listed.
   */
  listProviderConfigDirs(provider: AgentProvider): string[] {
    const defaultDir = this.clients.get(provider)?.defaultConfigDir?.();
    const dirs = [
      ...(defaultDir ? [defaultDir] : []),
      ...(this.listProviderAccountConfigDirs?.(provider) ?? []),
    ];
    return [...new Set(dirs.map((dir) => resolve(dir)))];
  }

  /** Whether the provider can delete its own sessions; see {@link AgentClient.deleteNativeSession}. */
  supportsNativeSessionDelete(provider: AgentProvider): boolean {
    return typeof this.clients.get(provider)?.deleteNativeSession === "function";
  }

  /**
   * Deletes an agent's conversation from its provider. Run it on a closed agent: a
   * live provider process could write the session straight back. Throws when the
   * provider has no delete or the delete fails, so the caller keeps Frogg's own
   * record rather than leaving a half-deleted agent behind.
   */
  async deleteNativeSession(record: NativeSessionRecord): Promise<DeleteNativeSessionResult> {
    const client = this.requireClient(record.provider);
    if (!client.deleteNativeSession) {
      throw new Error(
        `"${record.provider}" conversations cannot be deleted: the provider has no delete. Archive the agent instead.`,
      );
    }
    if (!record.persistence) {
      // The agent never got as far as creating a provider session.
      this.logger.info({ agentId: record.id }, "Agent has no provider session to delete");
      return { gaps: [] };
    }
    const { input, gaps } = this.nativeSessionAccounts(record, record.persistence);
    const result = await client.deleteNativeSession(input);
    return { gaps: [...gaps, ...result.gaps] };
  }

  /**
   * The provider's files and folders for the agent's conversation, across the same accounts
   * {@link deleteNativeSession} covers. Empty when the provider cannot list them or the agent
   * never created a provider session.
   */
  async listNativeSessionFiles(record: NativeSessionRecord): Promise<NativeSessionFile[]> {
    const client = this.clients.get(record.provider);
    if (!client?.listNativeSessionFiles || !record.persistence) return [];
    const { input } = this.nativeSessionAccounts(record, record.persistence);
    return client.listNativeSessionFiles(input);
  }

  /** The agent's own account and every other one, where an account transfer may have copied it. */
  private nativeSessionAccounts(
    record: NativeSessionRecord,
    handle: AgentPersistenceHandle,
  ): { input: DeleteNativeSessionInput; gaps: string[] } {
    // Same three-valued account id the agent launched with: undefined is the active account.
    const configDir = this.resolveProviderAccountConfigDir?.(
      record.provider,
      record.providerAccountId,
    );
    const gaps: string[] = [];
    let otherConfigDirs: string[] = [];
    try {
      otherConfigDirs = (this.listProviderAccountConfigDirs?.(record.provider) ?? []).filter(
        (dir) => dir !== configDir,
      );
    } catch (error) {
      gaps.push(
        `Other ${
          record.provider
        } accounts could not be listed, so copies of this conversation there were not checked: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
    return {
      input: {
        handle,
        cwd: record.cwd,
        ...(configDir ? { configDir } : {}),
        ...(otherConfigDirs.length > 0 ? { otherConfigDirs } : {}),
      },
      gaps,
    };
  }

  private async syncNativeArchiveState(
    provider: AgentProvider,
    persistence: AgentPersistenceHandle | null | undefined,
    state: "archive" | "restore",
  ): Promise<void> {
    if (!persistence) return;
    const client = this.clients.get(provider);
    const sync =
      state === "archive" ? client?.archiveNativeSession : client?.unarchiveNativeSession;
    if (!sync) return;
    if (state === "restore") {
      await sync.call(client, persistence);
      return;
    }
    try {
      await sync.call(client, persistence);
    } catch (error) {
      this.logger.warn(
        { error, provider, sessionId: persistence.sessionId },
        "Failed to archive native session (best-effort)",
      );
    }
  }

  private requireAgent(id: string): LiveManagedAgent {
    const normalizedId = validateAgentId(id, "requireAgent");
    const agent = this.agents.get(normalizedId);
    if (!agent) {
      throw new Error(`Unknown agent '${normalizedId}'`);
    }
    return agent;
  }

  private requireSessionAgent(id: string): ActiveManagedAgent {
    const agent = this.requireAgent(id);
    if (agent.session === null) {
      throw new Error(`Agent '${agent.id}' has no managed session`);
    }
    return agent;
  }

  private requirePublicAgent(id: string): LiveManagedAgent {
    const agent = this.requireAgent(id);
    if (agent.internal) {
      throw new Error(`Unknown agent '${agent.id}'`);
    }
    return agent;
  }
}

function toolCallMayTouchFiles(item: Extract<AgentTimelineItem, { type: "tool_call" }>): boolean {
  const kind = item.detail?.type;
  // Unknown detail kinds (MCP tools, provider-specific tools) may write too; err toward refreshing.
  // The service debounces, so a burst of tool calls costs one recompute.
  return (
    kind !== "read" &&
    kind !== "search" &&
    kind !== "fetch" &&
    kind !== "plain_text" &&
    kind !== "plan"
  );
}

export function commandMayHaveChangedExternalState(command: string): boolean {
  const normalized = command.toLowerCase();
  // Commands that operate on remote state and do NOT trigger local file
  // watchers. Local git mutations (commit, checkout, merge, rebase, reset,
  // pull) are already caught by watchers on .git/HEAD and refs/heads/.
  return (
    // GitHub PR operations (merge, close, create, edit, comment, review)
    /\bgh\s+pr\s+(merge|close|create|edit|comment|review)\b/.test(normalized) ||
    // Pushes to remote — local refs unchanged, but remote state (PR checks,
    // mergeable status) may shift immediately after.
    /\bgit\s+push\b/.test(normalized) ||
    // Fetches update refs/remotes/ which our watchers do not watch, so
    // ahead/behind counts can drift stale until the next refresh.
    /\bgit\s+fetch\b/.test(normalized)
  );
}

/**
 * What a reload resumes from. A fresh session (a clean cut) resumes nothing: it
 * starts on the override's provider with no transcript. Its usage is reset to an
 * empty context as of now, so neither the context meter nor the composer's
 * stale-cache warning reports the conversation that was just cut away.
 */
function resolveReloadSource(
  existing: ManagedAgent,
  overrides: Partial<AgentSessionConfig> | undefined,
  freshSession: boolean,
): {
  handle: AgentPersistenceHandle | null | undefined;
  provider: AgentProvider;
  lastUsage: AgentUsage | undefined;
  lastUsageAt: Date | null | undefined;
} {
  if (freshSession) {
    return {
      handle: undefined,
      provider: overrides?.provider ?? existing.provider,
      lastUsage: { contextWindowUsedTokens: 0 },
      lastUsageAt: new Date(),
    };
  }
  return {
    handle: existing.persistence,
    provider: existing.persistence?.provider ?? existing.provider,
    lastUsage: existing.lastUsage,
    lastUsageAt: existing.lastUsageAt,
  };
}

// A fork taken mid-turn would start from an incomplete conversation.
function assertIdleForBranch(agent: ActiveManagedAgent): void {
  if (agent.pendingPermissions.size > 0) {
    throw new AgentBranchBusyError(agent.id, "permission");
  }
  if (isAgentBusy(agent.lifecycle)) {
    throw new AgentBranchBusyError(agent.id, "running");
  }
}

// The agent whose pending idle reload an event may unblock: its own state change, or a
// subagent update reported against it as the parent.
function idleReloadAgentIdOf(event: AgentManagerEvent): string | null {
  if (event.type === "agent_state") {
    return event.agent.id;
  }
  if (event.type !== "provider_subagent") {
    return null;
  }
  if (event.event.type === "upsert") {
    return event.event.subagent.parentAgentId;
  }
  return event.event.parentAgentId;
}

function isReloadableLifecycle(lifecycle: ManagedAgent["lifecycle"]): boolean {
  return lifecycle === "idle" || lifecycle === "running" || lifecycle === "error";
}

function getIdleReloadError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
