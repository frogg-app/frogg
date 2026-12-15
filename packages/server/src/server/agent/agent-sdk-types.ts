import type { ProviderAccountPreferences } from "@frogg/protocol/provider-accounts";
import type { SkillLaunchPolicy } from "../skills/catalog.js";
import type {
  AgentProviderNotice,
  CleanCutMarker,
  AgentTaskItem,
  ProviderOptions,
  ToolPolicy,
} from "@frogg/protocol/agent-types";
import type { AgentAttachment, AgentSessionNotice } from "@frogg/protocol/messages";
import type { FroggToolCatalog } from "./tools/types.js";

export type { AgentProviderNotice, AgentTaskItem };

export type AgentProvider = string;

export interface AgentMetadata {
  [key: string]: unknown;
}

/**
 * Stdio-based MCP server (spawns a subprocess).
 */
export interface McpStdioServerConfig {
  type: "stdio";
  command: string;
  args?: string[];
  env?: Record<string, string>;
  /**
   * When true, all tools from this server are always included in the prompt
   * and never deferred behind tool search. Honored by the Claude provider.
   */
  alwaysLoad?: boolean;
}

/**
 * HTTP-based MCP server.
 */
export interface McpHttpServerConfig {
  type: "http";
  url: string;
  headers?: Record<string, string>;
  /**
   * When true, all tools from this server are always included in the prompt
   * and never deferred behind tool search. Honored by the Claude provider.
   */
  alwaysLoad?: boolean;
}

/**
 * SSE-based MCP server (Server-Sent Events over HTTP).
 */
export interface McpSseServerConfig {
  type: "sse";
  url: string;
  headers?: Record<string, string>;
  /**
   * When true, all tools from this server are always included in the prompt
   * and never deferred behind tool search. Honored by the Claude provider.
   */
  alwaysLoad?: boolean;
}

/**
 * Canonical MCP server configuration.
 * Discriminated union by `type` field.
 * Each provider normalizes this to their expected format.
 */
export type McpServerConfig = McpStdioServerConfig | McpHttpServerConfig | McpSseServerConfig;

export interface AgentMode {
  id: string;
  label: string;
  description?: string;
  icon?: string;
  colorTier?: string;
  isUnattended?: boolean;
}

export type ProviderStatus = "ready" | "loading" | "error" | "unavailable";

export interface AgentModelDefinition {
  provider: AgentProvider;
  id: string;
  aliases?: string[];
  isSelectable?: boolean;
  label: string;
  description?: string;
  isDefault?: boolean;
  metadata?: AgentMetadata;
  contextWindowMaxTokens?: number;
  thinkingOptions?: AgentSelectOption[];
  defaultThinkingOptionId?: string;
}

export interface AgentSelectOption {
  id: string;
  label: string;
  description?: string;
  isDefault?: boolean;
  metadata?: AgentMetadata;
}

export function normalizeAgentModelDefinition(model: AgentModelDefinition): AgentModelDefinition {
  const defaultThinkingOptionId =
    model.defaultThinkingOptionId ?? model.thinkingOptions?.find((option) => option.isDefault)?.id;
  if (!defaultThinkingOptionId || defaultThinkingOptionId === model.defaultThinkingOptionId) {
    return model;
  }
  return { ...model, defaultThinkingOptionId };
}

export function filterSelectableAgentModels(
  models: AgentModelDefinition[] | undefined,
): AgentModelDefinition[] {
  return models?.filter((model) => model.isSelectable !== false) ?? [];
}

/** COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17. */
export interface ProviderSnapshotAccount {
  id: string;
  name: string;
  authenticated: boolean;
  /** COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19. */
  preferences?: ProviderAccountPreferences;
}

export interface ProviderSnapshotEntry {
  provider: AgentProvider;
  status: ProviderStatus;
  enabled: boolean;
  source?: "builtin" | "custom";
  error?: string;
  models?: AgentModelDefinition[];
  modes?: AgentMode[];
  fetchedAt?: string;
  label?: string;
  description?: string;
  defaultModeId?: string | null;
  /** COMPAT(hiddenProviders): added in v1.6.10. */
  hidden?: boolean;
  // COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
  accounts?: ProviderSnapshotAccount[];
  defaultAccountId?: string | null;
  // COMPAT(agentDelete): added in v1.6.11. The provider can delete its own conversations.
  supportsSessionDelete?: boolean;
}

export interface AgentCreateConfigParent {
  provider: AgentProvider;
  modeId: string | null;
  isUnattended: boolean;
}

export interface ResolveAgentCreateConfigInput {
  provider: AgentProvider;
  requestedMode: string | undefined;
  featureValues: Record<string, unknown> | undefined;
  parent: AgentCreateConfigParent | null;
  unattended: boolean;
  availableModes: AgentMode[] | undefined;
}

export interface ResolveAgentCreateConfigResult {
  modeId: string | undefined;
  featureValues: Record<string, unknown> | undefined;
}

export interface AgentCreateConfigUnattendedInput {
  modeId: string | null;
  config: AgentSessionConfig;
  features?: AgentFeature[];
  availableModes: AgentMode[];
}

export interface AgentFeatureToggle {
  type: "toggle";
  id: string;
  label: string;
  description?: string;
  tooltip?: string;
  icon?: string;
  value: boolean;
}

export interface AgentFeatureSelect {
  type: "select";
  id: string;
  label: string;
  description?: string;
  tooltip?: string;
  icon?: string;
  value: string | null;
  options: AgentSelectOption[];
}

export type AgentFeature = AgentFeatureToggle | AgentFeatureSelect;

export interface AgentCapabilityFlags {
  [capability: string]: boolean | undefined;
  supportsStreaming: boolean;
  supportsSessionPersistence: boolean;
  supportsSessionListing?: boolean;
  supportsDynamicModes: boolean;
  supportsMcpServers: boolean;
  supportsNativeFroggTools?: boolean;
  /** The provider enforces the chat launch profile (see chat-profile.ts). */
  supportsChatProfile?: boolean;
  supportsReasoningStream: boolean;
  supportsToolInvocations: boolean;
  supportsRewindConversation?: boolean;
  supportsRewindFiles?: boolean;
  supportsRewindBoth?: boolean;
}

export interface AgentPersistenceHandle {
  provider: AgentProvider;
  sessionId: string;
  /** Provider specific handle (Codex thread id, Claude resume token, etc). */
  nativeHandle?: string;
  metadata?: AgentMetadata;
}

/** See {@link AgentClient.relocateNativeSession}. */
export interface RelocateNativeSessionInput {
  handle: AgentPersistenceHandle;
  /** The agent's working directory: providers key their history by it. */
  cwd: string;
  /** The config directory the session lives in today. */
  fromConfigDir: string;
  /** The config directory it has to be readable from after the move. */
  toConfigDir: string;
}

/** See {@link AgentClient.deleteNativeSession}. */
export interface DeleteNativeSessionInput {
  handle: AgentPersistenceHandle;
  /** The agent's working directory: providers key their history by it. */
  cwd: string;
  /**
   * The config directory of the account the agent ran as. Undefined when provider
   * accounts are not in use, so the provider's own default location applies.
   */
  configDir?: string;
  /**
   * The provider's other accounts' config directories. An account transfer copies the
   * conversation into another account, so those copies are deleted too.
   */
  otherConfigDirs?: string[];
}

/** See {@link AgentClient.listNativeSessionFiles}; the same accounts a delete covers. */
export type ListNativeSessionFilesInput = DeleteNativeSessionInput;

/** One file or folder a provider keeps for a session. */
export interface NativeSessionFile {
  path: string;
  /** What it holds, in the provider's terms (`transcript`, `file-history`, ...). */
  label: string;
}

/** See {@link AgentClient.scanNativeSessionsForUploads}. */
export interface NativeUploadScanInput {
  uploadIds: string[];
  /** Every config directory the provider's accounts use; the default is added by the client. */
  configDirs: string[];
}

export interface NativeUploadScanResult {
  /** Where each upload id was found; sessionId is null when no session could be named. */
  mentions: Array<{ uploadId: string; sessionId: string | null }>;
  /** What could not be read; any error makes the scan unfit to prove an upload unused. */
  errors: string[];
}

export interface DeleteNativeSessionResult {
  /**
   * What could not be removed or checked, in words for the user. Deleting is for redaction
   * and reclaiming space, so anything left behind is reported, never silently skipped.
   */
  gaps: string[];
}

export type AgentPromptContentBlock =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string }
  | AgentAttachment;

export type AgentPromptInput = string | AgentPromptContentBlock[];

export interface AgentRunOptions {
  outputSchema?: unknown;
  resumeFrom?: AgentPersistenceHandle;
  maxThinkingTokens?: number;
  clientMessageId?: string;
}

export interface AgentSteerOptions extends AgentRunOptions {
  /** Deny permissions that block this steer. An accepted steer must honor this contract. */
  clearPendingPermissions?: boolean;
}

export type SteerResult = { status: "accepted" } | { status: "unavailable" };

export interface SteerActiveTurnOptions extends AgentSteerOptions {
  expectedTurnId: string;
}

export interface AgentUsage {
  inputTokens?: number;
  cachedInputTokens?: number;
  /** Input tokens written to the prompt cache (Claude); also part of inputTokens. */
  cacheCreationInputTokens?: number;
  outputTokens?: number;
  totalCostUsd?: number;
  contextWindowMaxTokens?: number;
  contextWindowUsedTokens?: number;
}

/**
 * Token usage summed over every turn this agent completed. Turns that reported
 * no usage still count in `turns`.
 */
export interface AgentUsageTotals {
  turns: number;
  inputTokens: number;
  cachedInputTokens: number;
  cacheCreationInputTokens: number;
  outputTokens: number;
  /**
   * COMPAT(agentUsageTotalsCost): added in v1.6.15. The session's spend in USD. Providers
   * report a running `totalCostUsd` per run (it resets when the provider process restarts),
   * so the daemon adds each increase once. Absent when no turn reported a cost.
   */
  totalCostUsd?: number;
  /** The provider's last running cost figure; kept on disk, never sent on the wire. */
  lastReportedCostUsd?: number;
}

export const TOOL_CALL_ICON_NAMES = [
  "wrench",
  "square_terminal",
  "eye",
  "pencil",
  "search",
  "bot",
  "sparkles",
  "brain",
  "mic_vocal",
] as const;

export type ToolCallIconName = (typeof TOOL_CALL_ICON_NAMES)[number];

export type ToolCallDetail =
  | {
      type: "shell";
      command: string;
      cwd?: string;
      output?: string;
      exitCode?: number | null;
    }
  | {
      type: "read";
      filePath: string;
      content?: string;
      offset?: number;
      limit?: number;
    }
  | {
      type: "edit";
      filePath: string;
      oldString?: string;
      newString?: string;
      unifiedDiff?: string;
    }
  | {
      type: "write";
      filePath: string;
      content?: string;
    }
  | {
      type: "search";
      query: string;
      toolName?: "search" | "grep" | "glob" | "web_search";
      content?: string;
      filePaths?: string[];
      webResults?: Array<{
        title: string;
        url: string;
      }>;
      annotations?: string[];
      numFiles?: number;
      numMatches?: number;
      durationMs?: number;
      durationSeconds?: number;
      truncated?: boolean;
      mode?: "content" | "files_with_matches" | "count";
    }
  | {
      type: "fetch";
      url: string;
      prompt?: string;
      result?: string;
      code?: number;
      codeText?: string;
      bytes?: number;
      durationMs?: number;
    }
  | {
      type: "worktree_setup";
      worktreePath: string;
      branchName: string;
      log: string;
      commands: Array<{
        index: number;
        command: string;
        cwd: string;
        log: string;
        status: "running" | "completed" | "failed";
        exitCode: number | null;
        durationMs?: number;
      }>;
      truncated?: boolean;
    }
  | {
      type: "sub_agent";
      subAgentType?: string;
      description?: string;
      childSessionId?: string;
      log: string;
      actions?: Array<{
        index: number;
        toolName: string;
        summary?: string;
      }>;
    }
  | {
      type: "plain_text";
      label?: string;
      text?: string;
      icon?: ToolCallIconName;
    }
  | {
      type: "plan";
      text: string;
    }
  | {
      type: "unknown";
      input: unknown;
      output: unknown;
    };

interface ToolCallBase {
  [key: string]: unknown;
  type: "tool_call";
  callId: string;
  name: string;
  detail: ToolCallDetail;
  metadata?: Record<string, unknown>;
}

type ToolCallRunningTimelineItem = ToolCallBase & {
  status: "running";
  error: null;
};

type ToolCallCompletedTimelineItem = ToolCallBase & {
  status: "completed";
  error: null;
};

type ToolCallFailedTimelineItem = ToolCallBase & {
  status: "failed";
  error: unknown;
};

type ToolCallCanceledTimelineItem = ToolCallBase & {
  status: "canceled";
  error: null;
};

export type ToolCallTimelineItem =
  | ToolCallRunningTimelineItem
  | ToolCallCompletedTimelineItem
  | ToolCallFailedTimelineItem
  | ToolCallCanceledTimelineItem;

export interface CompactionTimelineItem {
  [key: string]: unknown;
  type: "compaction";
  status: "loading" | "completed";
  trigger?: "auto" | "manual";
  preTokens?: number;
  /** Set when this marker is a clean cut rather than a provider compaction. */
  cleanCut?: CleanCutMarker;
}

export type { CleanCutMarker };

/**
 * Marks an assistant_message that reports a failed turn rather than carrying a model reply.
 * "auth": the provider refused the account's sign-in; "turn": any other turn failure.
 */
export interface AgentMessageFailure {
  kind: "auth" | "turn";
  /** Provider-specific error code, e.g. "authentication_failed". */
  code?: string;
  /**
   * The provider never acknowledged the prompt this failure answers, so it has no record
   * of it: the prompt can be dismissed from the timeline instead of rewound.
   */
  unrecorded?: boolean;
}

/** A durable daemon-side copy of an image sent with a prompt, read back by absolute path. */
export interface UserMessageImage {
  path: string;
  mimeType: string;
}

export type AgentTimelineItem =
  | {
      type: "user_message";
      text: string;
      messageId?: string;
      clientMessageId?: string;
      /** Images sent with the prompt, stored by the daemon (see prompt-image-store). */
      images?: UserMessageImage[];
    }
  | { type: "assistant_message"; text: string; messageId?: string; failure?: AgentMessageFailure }
  | { type: "reasoning"; text: string }
  | ToolCallTimelineItem
  | { type: "todo"; items: AgentTaskItem[] }
  | { type: "error"; message: string }
  | CompactionTimelineItem;

/** A provider-reported usage-limit rejection; `resetsAt` is ISO-8601 when the provider said. */
export interface UsageLimitSignal {
  resetsAt: string | null;
}

export type AgentStreamEvent =
  | { type: "thread_started"; sessionId: string; provider: AgentProvider }
  | { type: "turn_started"; provider: AgentProvider; turnId?: string }
  | {
      type: "turn_completed";
      provider: AgentProvider;
      usage?: AgentUsage;
      turnId?: string;
      /** The provider refused the turn because the account's usage limit was hit. */
      usageLimit?: UsageLimitSignal;
      /**
       * The provider refused the turn because of the account's sign-in
       * (`auth_failed`): the reply, if any, is the provider's error text.
       */
      accountError?: "auth_failed";
    }
  | {
      type: "usage_updated";
      provider: AgentProvider;
      usage: AgentUsage;
      turnId?: string;
    }
  | {
      type: "mode_changed";
      provider: AgentProvider;
      currentModeId: string | null;
      availableModes: AgentMode[];
    }
  | {
      type: "model_changed";
      provider: AgentProvider;
      runtimeInfo: AgentRuntimeInfo;
    }
  | {
      type: "thinking_option_changed";
      provider: AgentProvider;
      thinkingOptionId: string | null;
    }
  | {
      type: "turn_failed";
      provider: AgentProvider;
      error: string;
      code?: string;
      diagnostic?: string;
      turnId?: string;
      usageLimit?: UsageLimitSignal;
    }
  | {
      type: "turn_canceled";
      provider: AgentProvider;
      reason: string;
      turnId?: string;
    }
  | {
      /**
       * A structured, non-transcript notice about the session. The agent manager keeps it on
       * the agent snapshot; clients without the session_notices capability receive
       * `legacyText` as a live assistant_message instead. Never recorded in the timeline.
       */
      type: "session_notice";
      provider: AgentProvider;
      notice: AgentSessionNotice;
      legacyText: string;
    }
  | {
      type: "timeline";
      item: AgentTimelineItem;
      provider: AgentProvider;
      turnId?: string;
      timestamp?: string;
    }
  | {
      type: "permission_requested";
      provider: AgentProvider;
      request: AgentPermissionRequest;
      turnId?: string;
    }
  | {
      type: "permission_resolved";
      provider: AgentProvider;
      requestId: string;
      resolution: AgentPermissionResponse;
      turnId?: string;
    }
  | {
      type: "attention_required";
      provider: AgentProvider;
      reason: "finished" | "error" | "permission";
      timestamp: string;
    }
  | {
      type: "provider_subagent";
      provider: AgentProvider;
      event: import("./provider-subagents/store.js").ProviderSubagentInputEvent;
    };

export function getAgentStreamEventTurnId(event: AgentStreamEvent): string | undefined {
  return "turnId" in event ? event.turnId : undefined;
}

export type AgentPermissionRequestKind = "tool" | "plan" | "question" | "mode" | "other";

export type AgentPermissionUpdate = AgentMetadata;

export interface AgentPermissionAction {
  id: string;
  label: string;
  behavior: "allow" | "deny";
  variant?: "primary" | "secondary" | "danger";
  intent?: "implement" | "implement_resume" | "dismiss";
}

export interface AgentPermissionRequest {
  id: string;
  provider: AgentProvider;
  name: string;
  kind: AgentPermissionRequestKind;
  title?: string;
  description?: string;
  input?: AgentMetadata;
  detail?: ToolCallDetail;
  suggestions?: AgentPermissionUpdate[];
  actions?: AgentPermissionAction[];
  metadata?: AgentMetadata;
}

export type AgentPermissionResponse =
  | {
      behavior: "allow";
      selectedActionId?: string;
      updatedInput?: AgentMetadata;
      updatedPermissions?: AgentPermissionUpdate[];
    }
  | {
      behavior: "deny";
      selectedActionId?: string;
      message?: string;
      interrupt?: boolean;
    };

export interface AgentRunResult {
  sessionId: string;
  finalText: string;
  usage?: AgentUsage;
  timeline: AgentTimelineItem[];
  canceled?: boolean;
  /** Set when the turn completed with an account problem instead of a reply. */
  accountFailure?: { code?: string; usageLimit?: UsageLimitSignal };
}

export interface AgentRuntimeInfo {
  provider: AgentProvider;
  sessionId: string | null;
  model?: string | null;
  thinkingOptionId?: string | null;
  modeId?: string | null;
  extra?: AgentMetadata;
}

export type AgentSlashCommandKind = "command" | "skill";

/**
 * Represents a slash command available in an agent session.
 * Commands are executed by sending them as prompts with / prefix.
 */
export interface AgentSlashCommand {
  name: string;
  description: string;
  argumentHint: string;
  kind?: AgentSlashCommandKind;
}

export interface ListImportableSessionsOptions {
  limit?: number;
  /**
   * Optional cwd hint. Providers that can cheaply pre-filter importable
   * sessions by working directory should do so before doing expensive work.
   */
  cwd?: string;
}

export interface ImportableProviderSession {
  providerHandleId: string;
  cwd: string;
  title: string | null;
  firstPromptPreview: string | null;
  lastPromptPreview: string | null;
  lastActivityAt: Date;
}

export interface ImportProviderSessionInput {
  providerHandleId: string;
  cwd: string;
}

export interface ImportProviderSessionContext {
  config: AgentSessionConfig;
  storedConfig: AgentSessionConfig;
  launchContext?: AgentLaunchContext;
}

export interface ImportedTimelineEntry {
  item: AgentTimelineItem;
  timestamp?: string;
}

export interface ImportedProviderSession {
  session: AgentSession;
  config: AgentSessionConfig;
  persistence: AgentPersistenceHandle;
  timeline: ImportedTimelineEntry[];
  providerSubagentEvents?: Extract<AgentStreamEvent, { type: "provider_subagent" }>[];
}

export interface AgentSessionConfig {
  provider: AgentProvider;
  cwd: string;
  /**
   * Provider-agnostic system/developer instruction string.
   * Mapped by each provider to its native instruction field.
   */
  systemPrompt?: string;
  /**
   * Daemon-level instructions appended at runtime. This is deliberately not
   * persisted into agent config so daemon setting changes apply cleanly.
   */
  daemonAppendSystemPrompt?: string;
  modeId?: string;
  model?: string;
  thinkingOptionId?: string;
  /**
   * COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
   * Provider sign-in account this agent launches with. Absent = the provider's
   * daemon-wide active account; `null` = the provider's primary config dir.
   */
  providerAccountId?: string | null;
  featureValues?: Record<string, unknown>;
  title?: string | null;
  providerOptions?: ProviderOptions;
  toolPolicy?: ToolPolicy;
  mcpServers?: Record<string, McpServerConfig>;
  /**
   * Internal agents are hidden from listings and don't trigger notifications.
   * They are used for ephemeral system tasks like commit/PR generation.
   */
  internal?: boolean;
  /**
   * Set by the daemon at launch for agents in a chat directory (see
   * chat-profile.ts). Never persisted and never taken from a client.
   */
  chat?: boolean;
}

export interface AgentLaunchContext {
  agentId?: string;
  env?: Record<string, string>;
  /**
   * Runtime-only internal Frogg tools. This must never be persisted into
   * AgentSessionConfig; providers may adapt it to their native tool surface.
   */
  froggTools?: FroggToolCatalog;
  /**
   * Runtime-only: the host's skill choices (built-ins to add, skills to hide). Absent for
   * chats and for providers that do not load skills.
   */
  skills?: SkillLaunchPolicy;
}

export interface AgentCreateSessionOptions {
  /**
   * Whether the provider should leave a durable native session behind.
   * Defaults to true. Providers that cannot honor false should no-op.
   */
  persistSession?: boolean;
}

/** Runtime-only intent for a persisted-session resume. Never persist this option. */
export interface AgentResumeSessionOptions {
  /** Defaults to interactive. History loading may be read-only for archived native sessions. */
  purpose?: "interactive" | "history";
}

/**
 * Returned by respondToPermission when the permission resolution requires
 * a follow-up turn (e.g. Codex plan approval → implementation).
 */
export interface AgentPermissionResult {
  followUpPrompt?: AgentPromptInput;
}

export interface AgentSession {
  readonly provider: AgentProvider;
  readonly id: string | null;
  readonly capabilities: AgentCapabilityFlags;
  readonly features?: AgentFeature[];
  run(prompt: AgentPromptInput, options?: AgentRunOptions): Promise<AgentRunResult>;
  startTurn(prompt: AgentPromptInput, options?: AgentRunOptions): Promise<{ turnId: string }>;
  steerActiveTurn?(prompt: AgentPromptInput, options: SteerActiveTurnOptions): Promise<SteerResult>;
  subscribe(callback: (event: AgentStreamEvent) => void): () => void;
  streamHistory(): AsyncGenerator<AgentStreamEvent>;
  getRuntimeInfo(): Promise<AgentRuntimeInfo>;
  getAvailableModes(): Promise<AgentMode[]>;
  getCurrentMode(): Promise<string | null>;
  setMode(modeId: string): Promise<void | AgentProviderNotice>;
  getPendingPermissions(): AgentPermissionRequest[];
  respondToPermission(
    requestId: string,
    response: AgentPermissionResponse,
  ): Promise<AgentPermissionResult | void>;
  describePersistence(): AgentPersistenceHandle | null;
  /**
   * Resolve once every foreground turn that predates this call can no longer run or become active.
   * Calling while already idle is a successful no-op. Reject only when foreground ownership is
   * still uncertain.
   */
  interrupt(): Promise<void>;
  /** Release live runtime resources without archiving or deleting the durable native session. */
  close(): Promise<void>;
  /**
   * When this session's provider process was last used (epoch ms), or null when it has none running
   * or stopping it now would lose work. Sessions that cannot restart on demand omit both methods.
   */
  getIdleRuntimeSince?(): number | null;
  /**
   * Stop the provider process but keep the session open; its next use starts a new process and
   * resumes the conversation. Resolves false, doing nothing, when `getIdleRuntimeSince` is null.
   */
  releaseIdleRuntime?(): Promise<boolean>;
  /**
   * Where the provider keeps this conversation's full transcript on the daemon
   * host, or null when it keeps none there. A clean cut hands it to the next
   * conversation so the agent can look things up in what came before.
   */
  getTranscriptPath?(): string | null;
  listCommands?(): Promise<AgentSlashCommand[]>;
  setModel?(modelId: string | null): Promise<void>;
  setThinkingOption?(thinkingOptionId: string | null): Promise<void | AgentProviderNotice>;
  setFeature?(featureId: string, value: unknown): Promise<void>;
  revertConversation?(input: { messageId: string }): Promise<void>;
  revertFiles?(input: { messageId: string }): Promise<void>;
  revertBoth?(input: { messageId: string }): Promise<void>;
  /**
   * Copies the conversation into a new native session, leaving this one untouched.
   * `beforeMessageId` is the provider id of the first user message to leave out;
   * null copies the whole conversation. `title` is the source agent's title; the returned
   * handle's `metadata.title` is the title the harness itself gives a fork of it, so a
   * branch is named the way the provider's own fork would be.
   */
  forkConversation?(input: {
    beforeMessageId: string | null;
    title: string | null;
  }): Promise<AgentPersistenceHandle>;
  /**
   * Out-of-band prompt handler. When non-null, the manager runs the returned
   * handler instead of allocating a turn. The handler emits stream events
   * directly via the provided `emit` callback, which routes through the
   * manager's persistence + broadcast pipeline. The active foreground turn
   * (if any) is left untouched, so this is how mid-turn side-effect commands
   * (e.g. /goal pause) reach the provider without canceling the running turn.
   */
  tryHandleOutOfBand?(prompt: AgentPromptInput): {
    run(ctx: { emit: (event: AgentStreamEvent) => void }): Promise<void>;
  } | null;
}

export type FetchCatalogOptions =
  | {
      scope: "global";
      force: boolean;
    }
  | {
      scope: "workspace";
      cwd: string;
      force: boolean;
    };

export interface ProviderRefreshContext {
  readonly signal: AbortSignal;
  /** Track an upstream operation so timeout errors identify the work still pending. */
  runActivity<T>(name: string, operation: () => Promise<T>): Promise<T>;
}

export interface ProviderCatalog {
  models: AgentModelDefinition[];
  modes: AgentMode[];
  defaultModeId?: string | null;
}

export interface ResolveAgentDefaultModeInput {
  config: AgentSessionConfig;
  env?: Record<string, string>;
  signal?: AbortSignal;
}

export interface AgentClient {
  readonly provider: AgentProvider;
  readonly capabilities: AgentCapabilityFlags;
  createSession(
    config: AgentSessionConfig,
    launchContext?: AgentLaunchContext,
    options?: AgentCreateSessionOptions,
  ): Promise<AgentSession>;
  resumeSession(
    handle: AgentPersistenceHandle,
    overrides?: Partial<AgentSessionConfig>,
    launchContext?: AgentLaunchContext,
    options?: AgentResumeSessionOptions,
  ): Promise<AgentSession>;
  /**
   * Discover models and modes together. Implementations may use one upstream
   * process, separate upstream calls, static modes, or private helpers; callers
   * outside the provider do not get separate runtime model/mode probes.
   * The registry is responsible for merging configured model overrides.
   * ProviderSnapshotManager supplies a shared context. Providers must pass its
   * signal downstream and finish resource cleanup before rejecting on abort.
   */
  fetchCatalog(
    options: FetchCatalogOptions,
    context?: ProviderRefreshContext,
  ): Promise<ProviderCatalog>;
  /** Apply provider-owned defaults to a model supplied through provider configuration. */
  resolveConfiguredModel?(model: AgentModelDefinition): AgentModelDefinition;
  resolveDefaultModeId?(input: ResolveAgentDefaultModeInput): Promise<string | undefined>;
  resolveCreateConfig?(input: ResolveAgentCreateConfigInput): ResolveAgentCreateConfigResult;
  isCreateConfigUnattended?(input: AgentCreateConfigUnattendedInput): boolean;
  listCommands?(config: AgentSessionConfig): Promise<AgentSlashCommand[]>;
  listFeatures?(config: AgentSessionConfig): Promise<AgentFeature[]>;
  listImportableSessions?(
    options?: ListImportableSessionsOptions,
  ): Promise<ImportableProviderSession[]>;
  importSession?(
    input: ImportProviderSessionInput,
    context: ImportProviderSessionContext,
  ): Promise<ImportedProviderSession>;
  /**
   * Check if this provider is available (CLI binary is installed).
   * Returns true if available, false otherwise.
   */
  /** `force` bypasses any cached availability result. */
  isAvailable(signal?: AbortSignal, options?: { force?: boolean }): Promise<boolean>;
  getDiagnostic?(): Promise<{ diagnostic: string }>;
  /**
   * Archive a durable native session (best-effort). Runtime release belongs to AgentSession.close().
   * Called when Frogg archives an agent so the provider's own UI reflects the same state.
   */
  archiveNativeSession?(handle: AgentPersistenceHandle): Promise<void>;
  /**
   * Unarchive a durable native session in the provider.
   * Called before Frogg clears its archived flag so provider resume can succeed.
   */
  unarchiveNativeSession?(handle: AgentPersistenceHandle): Promise<void>;
  /**
   * Permanently delete a durable native session through the provider's own delete,
   * removing that session's records and nothing else. Throws when the session cannot
   * be found or removed; there is no best-effort mode.
   *
   * Optional: a provider without a real delete does not implement it, and the daemon
   * refuses to delete its agents rather than dropping only Frogg's copy.
   */
  deleteNativeSession?(input: DeleteNativeSessionInput): Promise<DeleteNativeSessionResult>;
  /**
   * The files and folders on disk that hold the session, in every account a delete would
   * cover: exactly what {@link deleteNativeSession} removes, and only those that exist.
   * Optional; a provider without it reports no session files.
   */
  listNativeSessionFiles?(input: ListNativeSessionFilesInput): Promise<NativeSessionFile[]>;
  /**
   * The config directory the provider reads when no account is chosen, for work that has to
   * cover every place the provider keeps per-directory state (a chat delete's memory sweep).
   */
  defaultConfigDir?(): string;
  /**
   * Search every conversation this provider keeps on this machine for the upload ids, for the
   * upload backfill and record rebuild. Optional: a provider without it cannot be audited, and
   * nothing is deleted while one of its agents exists unless a person accepts that.
   */
  scanNativeSessionsForUploads?(input: NativeUploadScanInput): Promise<NativeUploadScanResult>;
  /**
   * Copy a durable native session into another of the provider's config
   * directories, so resuming it under a different sign-in finds its history.
   *
   * Optional: a provider that does not implement it cannot move a live agent
   * between accounts, and the daemon reports the transfer as unsupported rather
   * than silently resuming an empty conversation. Implementations copy rather
   * than move — the account the conversation came from keeps its own copy, so a
   * transfer can be made back again.
   */
  relocateNativeSession?(input: RelocateNativeSessionInput): Promise<void>;
  /**
   * Release any provider-owned resources held by this client (background
   * processes, sockets, cached subprocesses, etc.). Called when the daemon
   * shuts down. Must be idempotent.
   */
  shutdown?(): Promise<void>;
}
