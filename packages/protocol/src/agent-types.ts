import type { ProviderAccountPreferences } from "./provider-accounts.js";
import type { AgentAttachment } from "./messages.js";

export type AgentProvider = string;

export interface AgentMetadata {
  [key: string]: unknown;
}

export type AgentProviderNotice =
  | { type: "info"; message: string }
  | { type: "warning"; message: string }
  | { type: "error"; message: string };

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
  // COMPAT(hiddenProviders): added in v1.6.10. Hidden by config and not
  // explicitly enabled; clients keep it out of pickers.
  hidden?: boolean;
  // COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
  accounts?: ProviderSnapshotAccount[];
  defaultAccountId?: string | null;
  // COMPAT(agentDelete): added in v1.6.11. The provider can delete its own conversations.
  supportsSessionDelete?: boolean;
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

export type AgentPromptContentBlock =
  | { type: "text"; text: string }
  | { type: "image"; data: string; mimeType: string }
  | AgentAttachment;

export type AgentPromptInput = string | AgentPromptContentBlock[];

export interface AgentRunOptions {
  outputSchema?: unknown;
  resumeFrom?: AgentPersistenceHandle;
  maxThinkingTokens?: number;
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
  /** COMPAT(agentCleanCut): added in v1.6.2. Set when this marker is a clean cut. */
  cleanCut?: CleanCutMarker;
}

/**
 * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27. The
 * provider conversation before this marker was ended and a fresh one started,
 * primed with `summary` instead of the full history.
 */
export interface CleanCutMarker {
  summary: string;
  previousSessionId?: string;
  previousProvider?: string;
  previousModel?: string;
  provider?: string;
  model?: string;
  summaryModel?: string;
  /**
   * What writing the summary cost, summed over every summariser attempt.
   * Absent on cuts that reused an earlier summary and on older daemons.
   */
  summaryUsage?: CleanCutUsage;
  /** How much context the ended conversation held, when the provider reported it. */
  previousContextTokens?: number;
  /**
   * Why the cut was made. Absent on cuts recorded before this field existed,
   * which were all manual. Other strings may appear from newer daemons.
   */
  reason?: CleanCutReason | (string & {});
  /** COMPAT(cleanCutMetadata): added in v1.6.11. When the cut was made (ISO 8601). */
  cutAt?: string;
  /**
   * COMPAT(cleanCutMetadata): added in v1.6.11. Where the ended conversation's
   * full transcript lives on the daemon host, when the provider keeps one.
   */
  previousTranscriptPath?: string;
  /**
   * COMPAT(cleanCutMetadata): added in v1.6.11. How long the ended conversation
   * had sat idle at the cut, and whether its prompt cache was still warm then:
   * continuing a cold one re-reads `previousContextTokens` uncached.
   */
  previousIdleMs?: number;
  previousCacheState?: "warm" | "cold" | "unknown" | (string & {});
  /**
   * COMPAT(cleanCutCost): added in v1.6.11, remove after 2027-11-23. What the
   * next message in the ended conversation would have paid to re-read its
   * context on `previousModel` (USD): `warm` from the prompt cache, `cold`
   * writing it again. Absent when the model's price or the context size is unknown.
   */
  previousContinuationCostUsd?: { warm: number; cold: number };
  /**
   * COMPAT(cleanCutCost): added in v1.6.11. What the summary cost on
   * `summaryModel` (USD): the provider's reported cost, else its token usage
   * at list price. Absent when neither is known.
   */
  summaryCostUsd?: number;
  /**
   * COMPAT(cleanCutCost): added in v1.6.11. Set only when `model` differs from
   * `previousModel`: what the new conversation pays on `model` to read the
   * summary on its first message (USD, uncached).
   */
  nextPreambleCostUsd?: number;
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
}

export interface CleanCutUsage {
  inputTokens?: number;
  cachedInputTokens?: number;
  outputTokens?: number;
  totalCostUsd?: number;
}

/** `cold-cache`: the daemon cut automatically because the prompt cache had expired. */
export type CleanCutReason = "manual" | "cold-cache";

// COMPAT(pluginTimelineItems): plugins were removed after v0.7.0. Older daemons can still send
// these items; clients parse and ignore them. Remove after 2027-09-13.
export interface LegacyPluginTimelineItem {
  type: "plugin";
  id: string;
  pluginId: string;
  kind: string;
  version: number;
  data: JsonValue;
}

export interface AgentTaskItem {
  text: string;
  completed: boolean;
  id?: string;
  status?: "pending" | "in_progress" | "completed";
  activeForm?: string;
}

/**
 * Marks an assistant_message that is a turn-failure report rather than a model reply: the
 * provider's error text for a turn that failed ("auth" — the account's sign-in was refused;
 * "turn" — any other failure). Clients render these as errors and offer retry on the prompt
 * they answer instead of rewind, plus dismiss when the provider never recorded the prompt.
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
      /** Images sent with the prompt, stored by the daemon and read back by absolute path. */
      images?: UserMessageImage[];
    }
  | { type: "assistant_message"; text: string; messageId?: string; failure?: AgentMessageFailure }
  | { type: "reasoning"; text: string }
  | ToolCallTimelineItem
  | { type: "todo"; items: AgentTaskItem[] }
  | { type: "error"; message: string }
  | CompactionTimelineItem
  | LegacyPluginTimelineItem;

export type AgentStreamEvent =
  | { type: "thread_started"; sessionId: string; provider: AgentProvider }
  | { type: "turn_started"; provider: AgentProvider; turnId?: string }
  | { type: "turn_completed"; provider: AgentProvider; usage?: AgentUsage; turnId?: string }
  | { type: "usage_updated"; provider: AgentProvider; usage: AgentUsage; turnId?: string }
  | {
      type: "mode_changed";
      provider: AgentProvider;
      currentModeId: string | null;
      availableModes: AgentMode[];
    }
  | { type: "model_changed"; provider: AgentProvider; runtimeInfo: AgentRuntimeInfo }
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
    }
  | { type: "turn_canceled"; provider: AgentProvider; reason: string; turnId?: string }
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
}

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | JsonValue[]
  | { [key: string]: JsonValue };

export type ProviderOptions = Record<string, JsonValue>;

export interface McpToolRef {
  kind: "mcp";
  server: string;
  tool: string;
}

export interface ToolPolicy {
  preapproved: McpToolRef[];
}

export interface AgentSessionConfig {
  provider: AgentProvider;
  cwd: string;
  /**
   * Provider-agnostic system/developer instruction string.
   * Mapped by each provider to its native instruction field.
   */
  systemPrompt?: string;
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
}

export interface AgentRuntimeInfo {
  provider: AgentProvider;
  sessionId: string | null;
  model?: string | null;
  thinkingOptionId?: string | null;
  modeId?: string | null;
  extra?: AgentMetadata;
}
