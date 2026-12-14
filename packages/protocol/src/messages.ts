import {
  ProjectImportPrepareRequestSchema,
  ProjectImportPrepareResponseSchema,
  ProjectImportUploadRequestSchema,
  ProjectImportUploadResponseSchema,
  ProjectImportPreviewRequestSchema,
  ProjectImportPreviewResponseSchema,
  ProjectImportCommitRequestSchema,
  ProjectImportCommitResponseSchema,
  ProjectImportCancelRequestSchema,
  ProjectImportCancelResponseSchema,
  ProjectImportListRequestSchema,
  ProjectImportListResponseSchema,
  ProjectImportReadRequestSchema,
  ProjectImportReadResponseSchema,
} from "./project-import/messages.js";
import { z } from "zod";
import {
  AuthDeviceListRequestSchema,
  AuthDeviceRenameRequestSchema,
  AuthDeviceRevokeRequestSchema,
  AuthPairingCodeCreateRequestSchema,
  AuthPairingRequestListRequestSchema,
  AuthPairingRequestDecideRequestSchema,
  AuthSettingsGetRequestSchema,
  AuthSettingsUpdateRequestSchema,
  AuthPasswordSetRequestSchema,
  PresenceReportRequestSchema,
  PresenceGetRequestSchema,
  PresenceListConnectionsRequestSchema,
  AuthDeviceListResponseSchema,
  AuthDeviceRenameResponseSchema,
  AuthDeviceRevokeResponseSchema,
  AuthPairingCodeCreateResponseSchema,
  AuthPairingRequestListResponseSchema,
  AuthPairingRequestDecideResponseSchema,
  AuthSettingsGetResponseSchema,
  AuthSettingsUpdateResponseSchema,
  AuthPasswordSetResponseSchema,
  PresenceReportResponseSchema,
  PresenceGetResponseSchema,
  PresenceListConnectionsResponseSchema,
  AuthPairingRequestUpdateMessageSchema,
  PresenceUpdateMessageSchema,
} from "./device-access-rpc.js";
import { DeviceRoleSchema } from "./device-access.js";
import { TerminalActivitySchema } from "./terminal-activity.js";
import { CLIENT_CAPS } from "./client-capabilities.js";
import { AGENT_LIFECYCLE_STATUSES } from "./agent-lifecycle.js";
import { MAX_EXPLICIT_AGENT_TITLE_CHARS } from "./agent-title-limits.js";
import { AgentProviderSchema } from "./provider-manifest.js";
import {
  ProviderAccountCapabilitySchema,
  ProviderAccountExportBundleSchema,
  ProviderAccountPreferencesSchema,
  ProviderAccountStateSchema,
} from "./provider-accounts.js";
import { TOOL_CALL_ICON_NAMES } from "./agent-types.js";
import { WORKSPACE_LABEL_COLORS } from "./workspace-labels.js";
import {
  ProjectTodoListRequestSchema,
  ProjectTodoGetRequestSchema,
  ProjectTodoCreateRequestSchema,
  ProjectTodoUpdateRequestSchema,
  ProjectTodoUpdatePlanRequestSchema,
  ProjectTodoSetStatusRequestSchema,
  ProjectTodoReleaseRequestSchema,
  ProjectTodoDeleteRequestSchema,
  ProjectTodoUnsubscribeRequestSchema,
  ProjectTodoListResponseSchema,
  ProjectTodoGetResponseSchema,
  ProjectTodoCreateResponseSchema,
  ProjectTodoUpdateResponseSchema,
  ProjectTodoUpdatePlanResponseSchema,
  ProjectTodoSetStatusResponseSchema,
  ProjectTodoReleaseResponseSchema,
  ProjectTodoDeleteResponseSchema,
  ProjectTodoUnsubscribeResponseSchema,
  ProjectTodoChangedMessageSchema,
} from "./todos/rpc-schemas.js";
import {
  ChatCreateRequestSchema,
  ChatListRequestSchema,
  ChatInspectRequestSchema,
  ChatDeleteRequestSchema,
  ChatPostRequestSchema,
  ChatReadRequestSchema,
  ChatWaitRequestSchema,
  ChatCreateResponseSchema,
  ChatListResponseSchema,
  ChatInspectResponseSchema,
  ChatDeleteResponseSchema,
  ChatPostResponseSchema,
  ChatReadResponseSchema,
  ChatWaitResponseSchema,
} from "./chat/rpc-schemas.js";
import {
  LoopRunRequestSchema,
  LoopListRequestSchema,
  LoopInspectRequestSchema,
  LoopLogsRequestSchema,
  LoopStopRequestSchema,
  LoopRunResponseSchema,
  LoopListResponseSchema,
  LoopInspectResponseSchema,
  LoopLogsResponseSchema,
  LoopStopResponseSchema,
} from "./loop/rpc-schemas.js";
import {
  PluginsListRequestSchema,
  PluginsReposListRequestSchema,
  PluginsReposAddRequestSchema,
  PluginsReposRemoveRequestSchema,
  PluginsGetCatalogRequestSchema,
  PluginsInstallRequestSchema,
  PluginsUninstallRequestSchema,
  PluginsSetEnabledRequestSchema,
  PluginsSetRemoteControlRequestSchema,
  PluginsUpdateRequestSchema,
  PluginsDevLinkRequestSchema,
  PluginsDevUnlinkRequestSchema,
  PluginsDevSetEnabledRequestSchema,
  PluginsRpcCallRequestSchema,
  PluginsGetContributionsRequestSchema,
  PluginsSettingsGetRequestSchema,
  PluginsSettingsSetRequestSchema,
  PluginsListResponseSchema,
  PluginsReposListResponseSchema,
  PluginsReposAddResponseSchema,
  PluginsReposRemoveResponseSchema,
  PluginsGetCatalogResponseSchema,
  PluginsInstallResponseSchema,
  PluginsUninstallResponseSchema,
  PluginsSetEnabledResponseSchema,
  PluginsSetRemoteControlResponseSchema,
  PluginsUpdateResponseSchema,
  PluginsDevLinkResponseSchema,
  PluginsDevUnlinkResponseSchema,
  PluginsDevSetEnabledResponseSchema,
  PluginsRpcCallResponseSchema,
  PluginsGetContributionsResponseSchema,
  PluginsSettingsGetResponseSchema,
  PluginsSettingsSetResponseSchema,
  PluginsChangedMessageSchema,
  PluginsNotifyMessageSchema,
  PluginsEventMessageSchema,
} from "./plugins/rpc-schemas.js";
import {
  BrowserAutomationExecuteRequestSchema,
  BrowserAutomationExecuteResponseSchema,
} from "./browser-automation/rpc-schemas.js";
import { BrowserAutomationHostCapabilitySchema } from "./browser-automation/capabilities.js";
import {
  FroggConfigRawSchema,
  FroggLifecycleCommandRawSchema,
  FroggMetadataGenerationEntrySchema,
  FroggMetadataGenerationSchema,
  FroggScriptEntryRawSchema,
  FroggWorktreeConfigRawSchema,
  FroggConfigRevisionSchema,
  ProjectConfigRpcErrorSchema,
  type FroggConfigRaw,
  type FroggConfigRevision,
  type FroggMetadataGeneration,
  type FroggMetadataGenerationEntry,
  type FroggScriptEntryRaw,
  type ProjectConfigRpcError,
} from "./frogg-config-schema.js";
export {
  FroggConfigRawSchema,
  FroggLifecycleCommandRawSchema,
  FroggMetadataGenerationEntrySchema,
  FroggMetadataGenerationSchema,
  FroggScriptEntryRawSchema,
  FroggWorktreeConfigRawSchema,
  type FroggConfigRaw,
  type FroggConfigRevision,
  type FroggMetadataGeneration,
  type FroggMetadataGenerationEntry,
  type FroggScriptEntryRaw,
  type ProjectConfigRpcError,
};
// ---------------------------------------------------------------------------
// Mutable daemon config schemas (shared between server store and client)
// ---------------------------------------------------------------------------

export const DAEMON_PERMISSIONS = [
  "daemon.read",
  "daemon.manage",
  "tunnel.manage",
  "access.manage",
  "workspace.read",
  "workspace.write",
  "workspace.manage",
  "automation.manage",
  "hub.execute",
] as const;
export const DaemonPermissionSchema = z.enum(DAEMON_PERMISSIONS);
export type DaemonPermission = z.infer<typeof DaemonPermissionSchema>;

const MutableDaemonProviderModelSchema = z
  .object({
    id: z.string().min(1),
    label: z.string().min(1),
    description: z.string().optional(),
    isDefault: z.boolean().optional(),
  })
  .passthrough();

const MutableDaemonProviderConfigSchema = z
  .object({
    enabled: z.boolean().optional(),
    additionalModels: z.array(MutableDaemonProviderModelSchema).optional(),
  })
  .passthrough();

const MutableStructuredGenerationProviderSchema = z
  .object({
    provider: z.string().min(1),
    model: z.string().min(1).optional(),
    thinkingOptionId: z.string().min(1).optional(),
  })
  .passthrough();

const MutableMetadataGenerationConfigSchema = z
  .object({
    providers: z.array(MutableStructuredGenerationProviderSchema).default([]),
  })
  .passthrough();

/**
 * COMPAT(cleanCutSettings): added in v1.6.5, remove after 2027-09-27.
 * Clean cut settings. Idle thresholds are whole minutes; a provider override
 * wins over the global value, which wins over the provider's prompt cache TTL.
 */
export const CLEAN_CUT_IDLE_THRESHOLD_MAX_MINUTES = 30 * 24 * 60;
const CleanCutIdleThresholdMinutesSchema = z
  .number()
  .int()
  .min(1)
  .max(CLEAN_CUT_IDLE_THRESHOLD_MAX_MINUTES);

export const CleanCutSummaryModelSchema = z.object({
  provider: z.string().min(1).max(100),
  model: z.string().min(1).max(200),
  thinkingOptionId: z.string().min(1).max(100).optional(),
});
export type CleanCutSummaryModel = z.infer<typeof CleanCutSummaryModelSchema>;

export const CleanCutProviderSettingsSchema = z.object({
  idleThresholdMinutes: CleanCutIdleThresholdMinutesSchema.optional(),
  summaryModel: CleanCutSummaryModelSchema.optional(),
});
export type CleanCutProviderSettings = z.infer<typeof CleanCutProviderSettingsSchema>;

export const MutableCleanCutConfigSchema = z.object({
  auto: z.object({
    /** Cut before the resume the daemon sends once a usage limit resets. */
    usageLimit: z.boolean(),
    /** Cut before resuming a turn a daemon restart interrupted. */
    daemonRestart: z.boolean(),
  }),
  idleThresholdMinutes: CleanCutIdleThresholdMinutesSchema.optional(),
  summaryModel: CleanCutSummaryModelSchema.optional(),
  providers: z.record(z.string(), CleanCutProviderSettingsSchema).default({}),
});
export type MutableCleanCutConfig = z.infer<typeof MutableCleanCutConfigSchema>;

/** `null` clears a value back to its default; a provider set to `null` drops all its overrides. */
export const MutableCleanCutConfigPatchSchema = z.object({
  auto: z
    .object({
      usageLimit: z.boolean().optional(),
      daemonRestart: z.boolean().optional(),
    })
    .optional(),
  idleThresholdMinutes: CleanCutIdleThresholdMinutesSchema.nullable().optional(),
  summaryModel: CleanCutSummaryModelSchema.nullable().optional(),
  providers: z
    .record(
      z.string().min(1),
      z
        .object({
          idleThresholdMinutes: CleanCutIdleThresholdMinutesSchema.nullable().optional(),
          summaryModel: CleanCutSummaryModelSchema.nullable().optional(),
        })
        .nullable(),
    )
    .optional(),
});
export type MutableCleanCutConfigPatch = z.infer<typeof MutableCleanCutConfigPatchSchema>;

/**
 * COMPAT(storageAlerts): added in v1.6.11, remove after 2028-10-04.
 * When to warn that Frogg-owned storage is growing. Thresholds are bytes
 * measured against the total of the owned-storage categories; `criticalBytes`
 * is expected above `warnBytes`, and a daemon that sees them the other way
 * round treats the higher of the two as critical.
 */
export const STORAGE_ALERT_MIN_THRESHOLD_BYTES = 1024 ** 3;
const StorageAlertThresholdSchema = z.number().int().min(STORAGE_ALERT_MIN_THRESHOLD_BYTES);

export const StorageAlertLevelSchema = z.enum(["ok", "warn", "critical"]);
export type StorageAlertLevel = z.infer<typeof StorageAlertLevelSchema>;

export const MutableStorageAlertsConfigSchema = z
  .object({
    enabled: z.boolean(),
    warnBytes: StorageAlertThresholdSchema,
    criticalBytes: StorageAlertThresholdSchema,
    /** Lowest level that raises a notification; `critical` stays quiet at `warn`. */
    notifyAt: z.enum(["warn", "critical"]),
  })
  .passthrough();
export type MutableStorageAlertsConfig = z.infer<typeof MutableStorageAlertsConfigSchema>;

/** Defaults a fresh daemon starts with: warn at 20 GiB, critical at 50 GiB. */
export const DEFAULT_STORAGE_ALERTS: MutableStorageAlertsConfig = {
  enabled: true,
  warnBytes: 20 * 1024 ** 3,
  criticalBytes: 50 * 1024 ** 3,
  notifyAt: "warn",
};

export const MutableStorageConfigSchema = z
  .object({ alerts: MutableStorageAlertsConfigSchema })
  .passthrough();
export type MutableStorageConfig = z.infer<typeof MutableStorageConfigSchema>;

export const MutableStorageConfigPatchSchema = z
  .object({ alerts: MutableStorageAlertsConfigSchema.partial().optional() })
  .passthrough();

/** The level Frogg-owned storage sits at, with the totals it was judged on. */
export const StorageAlertSchema = z.object({
  level: StorageAlertLevelSchema,
  totalBytes: z.number(),
  /** A measurement walk hit its cap, so `totalBytes` is a lower bound. */
  truncated: z.boolean(),
  /** What cleaning every cleanable category would free now. */
  reclaimableBytes: z.number(),
  warnBytes: z.number(),
  criticalBytes: z.number(),
  computedAt: z.string(),
});
export type StorageAlert = z.infer<typeof StorageAlertSchema>;

export const TerminalProfileSchema = z
  .object({
    id: z.string(),
    name: z.string(),
    command: z.string(),
    args: z.array(z.string()).optional(),
    icon: z.string().optional(),
  })
  .passthrough();

export type TerminalProfile = z.infer<typeof TerminalProfileSchema>;

const MutableBrowserToolsConfigSchema = z
  .object({
    enabled: z.boolean().default(false),
  })
  .passthrough();
const MutableRelayConfigSchema = z
  .object({
    enabled: z.boolean(),
    // COMPAT(relayEndpointConfig): added in v0.6.20, remove optionality after 2027-09-30.
    // Empty string means no relay endpoint is configured; relay stays inactive.
    endpoint: z.string().optional(),
    useTls: z.boolean().optional(),
    // False when a launch override (env/CLI) controls the endpoint.
    endpointMutable: z.boolean().optional(),
  })
  .passthrough();

export const DaemonUpdateChannelSchema = z.enum(["stable", "beta"]);
export type DaemonUpdateChannel = z.infer<typeof DaemonUpdateChannelSchema>;

/** `daemon.autoUpdate` in config.json: opt-in scheduled self-update of a versioned install. */
export const DaemonAutoUpdateConfigSchema = z.object({
  enabled: z.boolean(),
  channel: DaemonUpdateChannelSchema,
  checkIntervalHours: z.number().positive(),
  // Local hours [start, end); an update is never applied inside the window.
  quietHours: z
    .tuple([z.number().int().min(0).max(23), z.number().int().min(0).max(23)])
    .nullable()
    .optional(),
});
export type DaemonAutoUpdateConfig = z.infer<typeof DaemonAutoUpdateConfigSchema>;

/**
 * Sections of a host's settings the app should not offer for this daemon. The
 * brand ships a default and the daemon's own config is what the app reads, so
 * an admin can re-enable a section on the host they run without a new build.
 */
export const HostSettingsSectionSchema = z.enum([
  "projects",
  "pair-device",
  // COMPAT(deviceAccess): added in v1.6.0 with the Devices section.
  "devices",
  "agents",
  "providers",
  "usage",
  // COMPAT(skillsManagement): added in v1.6.6 with the <brand> skills section. Apps older
  // than that reject a config that hides it.
  "skills",
  "terminals",
  "host",
  // COMPAT(hostResourcesSection): added in v1.6.11 with the Resources section.
  // Apps older than that reject a config that hides it.
  "resources",
]);
export type HostSettingsSection = z.infer<typeof HostSettingsSectionSchema>;

export const MutableHostSettingsConfigSchema = z
  .object({ hiddenSections: z.array(HostSettingsSectionSchema).default([]) })
  .strict();
export type MutableHostSettingsConfig = z.infer<typeof MutableHostSettingsConfigSchema>;

export const MutableDaemonConfigSchema = z
  .object({
    // COMPAT(relayConfig): added in v0.2.6, remove after 2027-01-31 when old daemons are unsupported.
    relay: MutableRelayConfigSchema.optional(),
    mcp: z
      .object({
        enabled: z.boolean().optional(),
        injectIntoAgents: z.boolean(),
      })
      .passthrough(),
    hostnames: z.union([z.literal(true), z.array(z.string())]).optional(),
    cors: z
      .object({
        allowedOrigins: z.array(z.string()),
      })
      .passthrough()
      .optional(),
    trustedProxies: z.union([z.literal(true), z.array(z.string())]).optional(),
    git: z
      .object({
        maxProcessesPerSecond: z.number().int().positive(),
        maxProcessConcurrency: z.number().int().positive(),
      })
      .optional(),
    app: z.object({ baseUrl: z.string() }).optional(),
    catalogRefreshTimeoutMs: z.number().int().positive().optional(),
    browserTools: MutableBrowserToolsConfigSchema.default({ enabled: false }),
    providers: z.record(z.string(), MutableDaemonProviderConfigSchema).default({}),
    metadataGeneration: MutableMetadataGenerationConfigSchema.default({
      providers: [],
    }),
    autoArchiveAfterMerge: z.boolean().default(false),
    // COMPAT(autoResumeOnUsageLimit): added in v1.5.38; absent means an older daemon without the feature.
    autoResumeOnUsageLimit: z.boolean().optional(),
    // COMPAT(companionModel): added in v1.5.43; absent means an older daemon without the picker.
    // null is "the backend's default model".
    companionModel: z.string().nullable().optional(),
    // COMPAT(cleanCutSettings): added in v1.6.5; absent means an older daemon without the settings.
    cleanCut: MutableCleanCutConfigSchema.optional(),
    enableTerminalAgentHooks: z.boolean().default(false),
    appendSystemPrompt: z.string().default(""),
    terminalProfiles: z.array(TerminalProfileSchema).optional(),
    // COMPAT(daemonAutoUpdate): added in v0.1.14, optional so older apps and daemons ignore it.
    autoUpdate: DaemonAutoUpdateConfigSchema.optional(),
    // COMPAT(hostSettingsSections): optional so an older
    // daemon simply says nothing and the app falls back to the brand default.
    hostSettings: MutableHostSettingsConfigSchema.optional(),
    // COMPAT(storageAlerts): added in v1.6.11; absent means an older daemon
    // without the growing-storage alert.
    storage: MutableStorageConfigSchema.optional(),
  })
  .passthrough();

export const MutableDaemonConfigPatchSchema = z
  .object({
    relay: MutableRelayConfigSchema.partial().optional(),
    mcp: z.object({ injectIntoAgents: z.boolean().optional() }).passthrough().optional(),
    browserTools: MutableBrowserToolsConfigSchema.partial().optional(),
    providers: z
      .record(z.string(), MutableDaemonProviderConfigSchema.partial().passthrough())
      .optional(),
    removeProviders: z.array(z.string().min(1)).optional(),
    metadataGeneration: MutableMetadataGenerationConfigSchema.partial().optional(),
    autoArchiveAfterMerge: z.boolean().optional(),
    autoResumeOnUsageLimit: z.boolean().optional(),
    companionModel: z.string().trim().min(1).max(200).nullable().optional(),
    cleanCut: MutableCleanCutConfigPatchSchema.optional(),
    enableTerminalAgentHooks: z.boolean().optional(),
    appendSystemPrompt: z.string().optional(),
    terminalProfiles: z.array(TerminalProfileSchema).optional(),
    autoUpdate: DaemonAutoUpdateConfigSchema.partial().optional(),
    hostSettings: MutableHostSettingsConfigSchema.partial().optional(),
    storage: MutableStorageConfigPatchSchema.optional(),
  })
  .partial()
  .passthrough();

export type MutableDaemonConfig = z.infer<typeof MutableDaemonConfigSchema>;
export type MutableDaemonConfigPatch = z.infer<typeof MutableDaemonConfigPatchSchema>;
import type {
  AgentCapabilityFlags,
  AgentModelDefinition,
  AgentMode,
  AgentPermissionRequest,
  AgentPermissionResponse,
  AgentPersistenceHandle,
  ProviderStatus,
  AgentRuntimeInfo,
  AgentTimelineItem,
  AgentProviderNotice,
  ToolCallDetail,
  ToolCallTimelineItem,
  AgentUsage,
  JsonValue,
} from "./agent-types.js";

// WebSocket payloads have already crossed JSON serialization. Keeping this as
// unknown avoids zod-aot's recursive z.json() object-codegen regression.
const JsonWireValueSchema = z.unknown() as z.ZodType<JsonValue>;

export const AgentStatusSchema = z.enum(AGENT_LIFECYCLE_STATUSES);

const AgentModeSchema: z.ZodType<AgentMode> = z.object({
  id: z.string(),
  label: z.string(),
  description: z.string().optional(),
  icon: z.string().optional(),
  colorTier: z.string().optional(),
});

const ProviderStatusSchema: z.ZodType<ProviderStatus> = z.enum([
  "ready",
  "loading",
  "error",
  "unavailable",
]);

const AgentSelectOptionSchema = z.object({
  id: z.string(),
  label: z.string(),
  description: z.string().optional(),
  isDefault: z.boolean().optional(),
  metadata: z.record(z.string(), z.unknown()).optional(),
});

const AgentProviderNoticeSchema: z.ZodType<AgentProviderNotice> = z.discriminatedUnion("type", [
  z.object({ type: z.literal("info"), message: z.string() }),
  z.object({ type: z.literal("warning"), message: z.string() }),
  z.object({ type: z.literal("error"), message: z.string() }),
]);

export const AgentFeatureToggleSchema = z.object({
  type: z.literal("toggle"),
  id: z.string(),
  label: z.string(),
  description: z.string().optional(),
  tooltip: z.string().optional(),
  icon: z.string().optional(),
  value: z.boolean(),
});

export const AgentFeatureSelectSchema = z.object({
  type: z.literal("select"),
  id: z.string(),
  label: z.string(),
  description: z.string().optional(),
  tooltip: z.string().optional(),
  icon: z.string().optional(),
  value: z.string().nullable(),
  options: z.array(AgentSelectOptionSchema),
});

export const AgentFeatureSchema = z.discriminatedUnion("type", [
  AgentFeatureToggleSchema,
  AgentFeatureSelectSchema,
]);

const AgentModelDefinitionSchema = z.object({
  provider: AgentProviderSchema,
  id: z.string(),
  aliases: z.array(z.string()).optional(),
  isSelectable: z.boolean().optional(),
  label: z.string(),
  description: z.string().optional(),
  isDefault: z.boolean().optional(),
  metadata: z.record(z.string(), z.unknown()).optional(),
  contextWindowMaxTokens: z.number().optional(),
  thinkingOptions: z.array(AgentSelectOptionSchema).optional(),
  defaultThinkingOptionId: z.string().optional(),
}) satisfies z.ZodType<AgentModelDefinition>;

/**
 * COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
 * The sign-in accounts configured for a provider, carried on the provider
 * snapshot so a composer account picker needs no extra round-trip. Only present
 * when the daemon advertises `features.providerAccounts`.
 */
export const ProviderSnapshotAccountSchema = z.object({
  id: z.string(),
  name: z.string(),
  /** True when the account's credential files exist in its config dir. */
  authenticated: z.boolean(),
  /** COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19. */
  preferences: ProviderAccountPreferencesSchema.optional(),
});

export const ProviderSnapshotEntrySchema = z.object({
  provider: AgentProviderSchema,
  status: ProviderStatusSchema,
  enabled: z.boolean().optional().default(true),
  source: z.enum(["builtin", "custom"]).optional(),
  error: z.string().optional(),
  models: z.array(AgentModelDefinitionSchema).optional(),
  modes: z.array(AgentModeSchema).optional(),
  fetchedAt: z.string().optional(),
  label: z.string().optional(),
  description: z.string().optional(),
  defaultModeId: z.string().nullable().optional(),
  /**
   * COMPAT(hiddenProviders): added in v1.6.10. The provider is hidden by config
   * (`agents.providers.<id>.hidden`) and not explicitly enabled. Only sent to
   * clients advertising `hidden_providers`; other clients never see the entry.
   */
  hidden: z.boolean().optional(),
  // COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
  accounts: z.array(ProviderSnapshotAccountSchema).optional(),
  /**
   * The account used when an agent does not name one (the provider's daemon-wide
   * active account). `null`/absent means the provider's primary config dir.
   */
  defaultAccountId: z.string().nullable().optional(),
  /**
   * COMPAT(agentDelete): added in v1.6.11. The provider can delete its own
   * conversations, so `agent.delete.request` works for its agents.
   */
  supportsSessionDelete: z.boolean().optional(),
});

export const CompactProviderSnapshotModelSchema = AgentModelDefinitionSchema.omit({
  provider: true,
  thinkingOptions: true,
}).extend({
  thinkingSet: z.number().int().nonnegative().optional(),
});

export const ProviderSnapshotThinkingSetSchema = z.object({
  options: z.array(AgentSelectOptionSchema),
  defaultOptionId: z.string().optional(),
});

export const CompactProviderSnapshotEntrySchema = ProviderSnapshotEntrySchema.omit({
  models: true,
}).extend({
  models: z.array(CompactProviderSnapshotModelSchema).optional(),
});

export const CompactProviderSnapshotSchema = z.object({
  entries: z.array(CompactProviderSnapshotEntrySchema),
  thinkingSets: z.array(ProviderSnapshotThinkingSetSchema),
});

const AgentCapabilityFlagsSchema: z.ZodType<AgentCapabilityFlags> = z
  .object({
    supportsStreaming: z.boolean(),
    supportsSessionPersistence: z.boolean(),
    supportsSessionListing: z.boolean().optional(),
    supportsDynamicModes: z.boolean(),
    supportsMcpServers: z.boolean(),
    supportsReasoningStream: z.boolean(),
    supportsToolInvocations: z.boolean(),
    // COMPAT(rewind): added in v0.1.X, drop when floor >= v0.1.X.
    supportsRewindConversation: z.boolean().optional().default(false),
    // COMPAT(rewind): added in v0.1.X, drop when floor >= v0.1.X.
    supportsRewindFiles: z.boolean().optional().default(false),
    // COMPAT(rewind): added in v0.1.X, drop when floor >= v0.1.X.
    supportsRewindBoth: z.boolean().optional().default(false),
  })
  .catchall(z.boolean());

const AgentUsageSchema: z.ZodType<AgentUsage> = z.object({
  inputTokens: z.number().optional(),
  cachedInputTokens: z.number().optional(),
  cacheCreationInputTokens: z.number().optional(),
  outputTokens: z.number().optional(),
  totalCostUsd: z.number().optional(),
  contextWindowMaxTokens: z.number().optional(),
  contextWindowUsedTokens: z.number().optional(),
});

export const AgentUsageTotalsSchema = z.object({
  turns: z.number(),
  inputTokens: z.number(),
  cachedInputTokens: z.number(),
  cacheCreationInputTokens: z.number(),
  outputTokens: z.number(),
  // COMPAT(agentUsageTotalsCost): added in v1.6.15. Older daemons omit it.
  totalCostUsd: z.number().optional(),
});

const McpStdioServerConfigSchema = z.object({
  type: z.literal("stdio"),
  command: z.string(),
  args: z.array(z.string()).optional(),
  env: z.record(z.string(), z.string()).optional(),
  alwaysLoad: z.boolean().optional(),
});

const McpHttpServerConfigSchema = z.object({
  type: z.literal("http"),
  url: z.string(),
  headers: z.record(z.string(), z.string()).optional(),
  alwaysLoad: z.boolean().optional(),
});

const McpSseServerConfigSchema = z.object({
  type: z.literal("sse"),
  url: z.string(),
  headers: z.record(z.string(), z.string()).optional(),
  alwaysLoad: z.boolean().optional(),
});

const McpServerConfigSchema = z.discriminatedUnion("type", [
  McpStdioServerConfigSchema,
  McpHttpServerConfigSchema,
  McpSseServerConfigSchema,
]);

const ProviderOptionsSchema = z.record(z.string(), z.json());

const McpToolRefSchema = z
  .object({
    kind: z.literal("mcp"),
    server: z.string().trim().min(1),
    tool: z.string().trim().min(1),
  })
  .strict();

const ToolPolicySchema = z
  .object({
    preapproved: z.array(McpToolRefSchema),
  })
  .strict();

const AgentSessionConfigSchema = z.object({
  provider: AgentProviderSchema,
  cwd: z.string(),
  modeId: z.string().optional(),
  model: z.string().optional(),
  thinkingOptionId: z.string().optional(),
  /**
   * COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
   * Provider sign-in account this agent launches with.
   * - absent/undefined: the provider's daemon-wide active account (if any).
   * - `null`: explicitly the provider's primary config dir (the "Default" pick).
   * - a string: that account's config dir.
   */
  providerAccountId: z.string().nullable().optional(),
  featureValues: z.record(z.string(), z.unknown()).optional(),
  title: z.string().trim().min(1).max(MAX_EXPLICIT_AGENT_TITLE_CHARS).optional().nullable(),
  providerOptions: ProviderOptionsSchema.optional(),
  toolPolicy: ToolPolicySchema.optional(),
  systemPrompt: z.string().optional(),
  mcpServers: z.record(z.string(), McpServerConfigSchema).optional(),
});

const AgentPermissionUpdateSchema = z.record(z.string(), z.unknown());
const AgentPermissionActionSchema = z.object({
  id: z.string(),
  label: z.string(),
  behavior: z.enum(["allow", "deny"]),
  variant: z.enum(["primary", "secondary", "danger"]).optional(),
  intent: z.enum(["implement", "implement_resume", "dismiss"]).optional(),
});

export const AgentPermissionResponseSchema: z.ZodType<AgentPermissionResponse> =
  z.discriminatedUnion("behavior", [
    z.object({
      behavior: z.literal("allow"),
      selectedActionId: z.string().optional(),
      updatedInput: z.record(z.string(), z.unknown()).optional(),
      updatedPermissions: z.array(AgentPermissionUpdateSchema).optional(),
    }),
    z.object({
      behavior: z.literal("deny"),
      selectedActionId: z.string().optional(),
      message: z.string().optional(),
      interrupt: z.boolean().optional(),
    }),
  ]);

export const AgentPermissionRequestPayloadSchema: z.ZodType<AgentPermissionRequest, unknown> =
  z.object({
    id: z.string(),
    provider: AgentProviderSchema,
    name: z.string(),
    kind: z.enum(["tool", "plan", "question", "mode", "other"]),
    title: z.string().optional(),
    description: z.string().optional(),
    input: z.record(z.string(), z.unknown()).optional(),
    detail: z.lazy(() => ToolCallDetailPayloadSchema).optional(),
    suggestions: z.array(AgentPermissionUpdateSchema).optional(),
    actions: z.array(AgentPermissionActionSchema).optional(),
    metadata: z.record(z.string(), z.unknown()).optional(),
  });

const UnknownValueSchema = z.union([
  z.null(),
  z.boolean(),
  z.number(),
  z.string(),
  z.array(z.unknown()),
  z.object({}).passthrough(),
]);

const NonNullUnknownSchema = z.union([
  z.boolean(),
  z.number(),
  z.string(),
  z.array(z.unknown()),
  z.object({}).passthrough(),
]);

const WorktreeSetupCommandSnapshotSchema = z.object({
  index: z.number().int().positive(),
  command: z.string(),
  cwd: z.string(),
  log: z.string().optional().default(""),
  status: z.enum(["running", "completed", "failed"]),
  exitCode: z.number().nullable(),
  durationMs: z.number().nonnegative().optional(),
});

const WorktreeSetupDetailPayloadSchema = z.object({
  type: z.literal("worktree_setup"),
  worktreePath: z.string(),
  branchName: z.string(),
  log: z.string(),
  commands: z.array(WorktreeSetupCommandSnapshotSchema),
  truncated: z.boolean().optional(),
});

const ToolCallDetailPayloadSchema: z.ZodType<ToolCallDetail, unknown> = z.discriminatedUnion(
  "type",
  [
    WorktreeSetupDetailPayloadSchema,
    z.object({
      type: z.literal("shell"),
      command: z.string(),
      cwd: z.string().optional(),
      output: z.string().optional(),
      exitCode: z.number().nullable().optional(),
    }),
    z.object({
      type: z.literal("read"),
      filePath: z.string(),
      content: z.string().optional(),
      offset: z.number().optional(),
      limit: z.number().optional(),
    }),
    z.object({
      type: z.literal("edit"),
      filePath: z.string(),
      oldString: z.string().optional(),
      newString: z.string().optional(),
      unifiedDiff: z.string().optional(),
    }),
    z.object({
      type: z.literal("write"),
      filePath: z.string(),
      content: z.string().optional(),
    }),
    z.object({
      type: z.literal("search"),
      query: z.string(),
      toolName: z.enum(["search", "grep", "glob", "web_search"]).optional(),
      content: z.string().optional(),
      filePaths: z.array(z.string()).optional(),
      webResults: z
        .array(
          z.object({
            title: z.string(),
            url: z.string(),
          }),
        )
        .optional(),
      annotations: z.array(z.string()).optional(),
      numFiles: z.number().optional(),
      numMatches: z.number().optional(),
      durationMs: z.number().optional(),
      durationSeconds: z.number().optional(),
      truncated: z.boolean().optional(),
      mode: z.enum(["content", "files_with_matches", "count"]).optional(),
    }),
    z.object({
      type: z.literal("fetch"),
      url: z.string(),
      prompt: z.string().optional(),
      result: z.string().optional(),
      code: z.number().optional(),
      codeText: z.string().optional(),
      bytes: z.number().optional(),
      durationMs: z.number().optional(),
    }),
    z.object({
      type: z.literal("sub_agent"),
      subAgentType: z.string().optional(),
      description: z.string().optional(),
      childSessionId: z.string().optional(),
      log: z.string(),
      // Compat cruft for clients <= 0.1.65-beta.3 that required this field. Producers still
      // emit `[]`; nothing reads it. Drop the field (and the `[]` emissions) once those
      // clients are no longer in the field.
      actions: z
        .array(
          z.object({
            index: z.number().int().positive(),
            toolName: z.string(),
            summary: z.string().optional(),
          }),
        )
        .optional(),
    }),
    z.object({
      type: z.literal("plain_text"),
      label: z.string().optional(),
      text: z.string().optional(),
      icon: z.enum(TOOL_CALL_ICON_NAMES).optional(),
    }),
    z.object({
      type: z.literal("plan"),
      text: z.string(),
    }),
    z.object({
      type: z.literal("unknown"),
      input: UnknownValueSchema,
      output: UnknownValueSchema,
    }),
  ],
);

const ToolCallBasePayloadSchema = z.object({
  type: z.literal("tool_call"),
  callId: z.string(),
  name: z.string(),
  detail: ToolCallDetailPayloadSchema,
  metadata: z.record(z.string(), z.unknown()).optional(),
});

const ToolCallRunningPayloadSchema = ToolCallBasePayloadSchema.extend({
  status: z.literal("running"),
  error: z.null(),
});

const ToolCallCompletedPayloadSchema = ToolCallBasePayloadSchema.extend({
  status: z.literal("completed"),
  error: z.null(),
});

const ToolCallFailedPayloadSchema = ToolCallBasePayloadSchema.extend({
  status: z.literal("failed"),
  error: NonNullUnknownSchema,
});

const ToolCallCanceledPayloadSchema = ToolCallBasePayloadSchema.extend({
  status: z.literal("canceled"),
  error: z.null(),
});

const ToolCallTimelineItemPayloadSchema: z.ZodType<ToolCallTimelineItem, unknown> =
  z.discriminatedUnion("status", [
    ToolCallRunningPayloadSchema,
    ToolCallCompletedPayloadSchema,
    ToolCallFailedPayloadSchema,
    ToolCallCanceledPayloadSchema,
  ]);

// zod-aot 0.20.4 miscompiles this as a nested discriminated union by omitting
// the inner tool_call branch from the generated outer dispatch.
export const AgentTimelineItemPayloadSchema: z.ZodType<AgentTimelineItem, unknown> = z.union([
  z.object({
    type: z.literal("user_message"),
    text: z.string(),
    messageId: z.string().optional(),
    clientMessageId: z.string().optional(),
    // COMPAT(userMessageImages): added 2026-11-23. Older clients strip it and show text only.
    images: z.array(z.object({ path: z.string(), mimeType: z.string() })).optional(),
  }),
  z.object({
    type: z.literal("assistant_message"),
    text: z.string(),
    messageId: z.string().optional(),
    // COMPAT(messageFailure): added in v1.6.11, remove after 2027-11-20. Present on
    // turn-failure reports; older clients strip it and render an ordinary reply.
    failure: z
      .object({
        kind: z.enum(["auth", "turn"]),
        code: z.string().optional(),
        unrecorded: z.boolean().optional(),
      })
      .optional(),
  }),
  z.object({
    type: z.literal("reasoning"),
    text: z.string(),
  }),
  ToolCallTimelineItemPayloadSchema,
  z.object({
    type: z.literal("todo"),
    items: z.array(
      z.object({
        text: z.string(),
        completed: z.boolean(),
        id: z.string().optional(),
        status: z.enum(["pending", "in_progress", "completed"]).optional(),
        activeForm: z.string().optional(),
      }),
    ),
  }),
  z.object({
    type: z.literal("error"),
    message: z.string(),
  }),
  z.object({
    type: z.literal("compaction"),
    status: z.enum(["loading", "completed"]),
    trigger: z.enum(["auto", "manual"]).optional(),
    preTokens: z.number().optional(),
    // COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27. Present when
    // this marker is a clean cut rather than a provider compaction; older clients
    // strip it and render an ordinary compaction marker.
    cleanCut: z
      .object({
        summary: z.string(),
        previousSessionId: z.string().optional(),
        previousProvider: z.string().optional(),
        previousModel: z.string().optional(),
        provider: z.string().optional(),
        model: z.string().optional(),
        summaryModel: z.string().optional(),
        summaryUsage: z
          .object({
            inputTokens: z.number().optional(),
            cachedInputTokens: z.number().optional(),
            outputTokens: z.number().optional(),
            totalCostUsd: z.number().optional(),
          })
          .optional(),
        previousContextTokens: z.number().optional(),
        // Why the cut was made: "manual" (the user asked) or "cold-cache" (the
        // daemon cut automatically because the prompt cache had expired). A
        // string rather than an enum so a future reason cannot fail the item.
        reason: z.string().optional(),
        // COMPAT(cleanCutMetadata): added in v1.6.11, remove after 2027-11-23.
        cutAt: z.string().optional(),
        previousTranscriptPath: z.string().optional(),
        previousIdleMs: z.number().optional(),
        previousCacheState: z.string().optional(),
        // COMPAT(cleanCutCost): added in v1.6.11, remove after 2027-11-23.
        previousContinuationCostUsd: z.object({ warm: z.number(), cold: z.number() }).optional(),
        summaryCostUsd: z.number().optional(),
        nextPreambleCostUsd: z.number().optional(),
      })
      .optional(),
  }),
  // COMPAT(pluginTimelineItems): plugins were removed after v0.7.0, but older daemons can still
  // hold these rows. Keep parsing them so a timeline page or stream frame containing one is not
  // rejected; clients ignore them. Remove after 2027-09-13.
  z.object({
    type: z.literal("plugin"),
    id: z.string(),
    pluginId: z.string(),
    kind: z.string(),
    version: z.number(),
    data: JsonWireValueSchema,
  }),
]);

// COMPAT(spokenNotifications): `id`, `spokenText`, and `audioUrl` were added in v0.1.14 and stay
// optional so a daemon without TTS and an older app still exchange the text-only payload.
export const AgentAttentionNotificationSchema = z.object({
  title: z.string(),
  body: z.string(),
  data: z.object({
    serverId: z.string(),
    workspaceId: z.string().optional(),
    agentId: z.string(),
    reason: z.enum(["finished", "error", "permission"]),
    notificationId: z.string().optional(),
    spokenText: z.string().optional(),
    audioUrl: z.string().optional(),
  }),
  id: z.string().optional(),
  spokenText: z.string().optional(),
  audioUrl: z.string().optional(),
});

export const AgentStreamEventPayloadSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("thread_started"),
    sessionId: z.string(),
    provider: AgentProviderSchema,
  }),
  z.object({
    type: z.literal("turn_started"),
    provider: AgentProviderSchema,
    turnId: z.string().optional(),
  }),
  z.object({
    type: z.literal("turn_completed"),
    provider: AgentProviderSchema,
    turnId: z.string().optional(),
    usage: AgentUsageSchema.optional(),
  }),
  z.object({
    type: z.literal("turn_failed"),
    provider: AgentProviderSchema,
    turnId: z.string().optional(),
    error: z.string(),
    code: z.string().optional(),
    diagnostic: z.string().optional(),
  }),
  z.object({
    type: z.literal("turn_canceled"),
    provider: AgentProviderSchema,
    turnId: z.string().optional(),
    reason: z.string(),
  }),
  z.object({
    type: z.literal("timeline"),
    provider: AgentProviderSchema,
    item: AgentTimelineItemPayloadSchema,
    turnId: z.string().optional(),
  }),
  z.object({
    type: z.literal("permission_requested"),
    provider: AgentProviderSchema,
    request: AgentPermissionRequestPayloadSchema,
  }),
  z.object({
    type: z.literal("permission_resolved"),
    provider: AgentProviderSchema,
    requestId: z.string(),
    resolution: AgentPermissionResponseSchema,
  }),
  z.object({
    type: z.literal("attention_required"),
    provider: AgentProviderSchema,
    reason: z.enum(["finished", "error", "permission"]),
    timestamp: z.string(),
    shouldNotify: z.boolean(),
    notification: AgentAttentionNotificationSchema.optional(),
  }),
]);

const AgentPersistenceHandleSchema: z.ZodType<AgentPersistenceHandle | null> = z
  .object({
    provider: AgentProviderSchema,
    sessionId: z.string(),
    nativeHandle: z.string().optional(),
    metadata: z.record(z.string(), z.unknown()).optional(),
  })
  .nullable();

const AgentRuntimeInfoSchema: z.ZodType<AgentRuntimeInfo> = z.object({
  provider: AgentProviderSchema,
  sessionId: z.string().nullable(),
  model: z.string().nullable().optional(),
  thinkingOptionId: z.string().nullable().optional(),
  modeId: z.string().nullable().optional(),
  extra: z.record(z.string(), z.unknown()).optional(),
});

const AgentActiveTurnPayloadSchema = z.object({
  turnId: z.string(),
  startedAt: z.string().nullable(),
});

// COMPAT(sessionNotices): added in v1.6.11, remove gate after 2027-11-23.
// Structured, non-transcript notices about the agent's session (for example MCP servers that
// are unavailable). Clients that advertise the session_notices capability render them as a
// dismissible banner; older clients get an equivalent assistant_message timeline item instead.
export const AgentSessionNoticeItemSchema = z.object({
  server: z.string(),
  issue: z.enum(["needs-auth", "failed", "dropped"]),
  error: z.string().optional(),
});

export const AgentSessionNoticeSchema = z.object({
  type: z.literal("session_notice"),
  // Stable per issue kind and server, so re-reports are idempotent and dismissals stick.
  id: z.string(),
  severity: z.enum(["info", "warning", "error"]),
  kind: z.literal("mcp_unavailable"),
  items: z.array(AgentSessionNoticeItemSchema),
});

export type AgentSessionNoticeItem = z.infer<typeof AgentSessionNoticeItemSchema>;
export type AgentSessionNotice = z.infer<typeof AgentSessionNoticeSchema>;

export const AgentSnapshotPayloadSchema = z.object({
  id: z.string(),
  provider: AgentProviderSchema,
  cwd: z.string(),
  workspaceId: z.string().optional(),
  model: z.string().nullable(),
  features: z.array(AgentFeatureSchema).optional(),
  thinkingOptionId: z.string().nullable().optional(),
  effectiveThinkingOptionId: z.string().nullable().optional(),
  createdAt: z.string(),
  updatedAt: z.string(),
  lastUserMessageAt: z.string().nullable(),
  status: AgentStatusSchema,
  activeTurn: AgentActiveTurnPayloadSchema.nullable().optional(),
  capabilities: AgentCapabilityFlagsSchema,
  currentModeId: z.string().nullable(),
  availableModes: z.array(AgentModeSchema),
  pendingPermissions: z.array(AgentPermissionRequestPayloadSchema),
  persistence: AgentPersistenceHandleSchema.nullable(),
  runtimeInfo: AgentRuntimeInfoSchema.optional(),
  lastUsage: AgentUsageSchema.optional(),
  // COMPAT(agentUsageTotals): added in v1.6.10. Older daemons omit it.
  usageTotals: AgentUsageTotalsSchema.optional(),
  // COMPAT(lastUsageAt): added in v1.5.44. When `lastUsage` was reported, i.e.
  // when the provider last sent this conversation's context to the model.
  // Unlike `updatedAt` it is not bumped by restarts, reloads or metadata edits,
  // so clients can tell whether the prompt cache has lapsed.
  lastUsageAt: z.string().nullable().optional(),
  lastError: z.string().optional(),
  title: z.string().nullable(),
  labels: z.record(z.string(), z.string()).default({}),
  requiresAttention: z.boolean().optional(),
  attentionReason: z.enum(["finished", "error", "permission"]).nullable().optional(),
  attentionTimestamp: z.string().nullable().optional(),
  archivedAt: z.string().nullable().optional(),
  providerUnavailable: z.boolean().optional(),
  // COMPAT(sessionNotices): added in v1.6.11. Active session notices; absent when none.
  sessionNotices: z.array(AgentSessionNoticeSchema).optional(),
  /**
   * COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
   * The account this agent launched with, echoed back so the composer can show
   * a read-only account pill. Same three-valued shape as the launch config:
   * absent = the provider's daemon-wide active account, `null` = the primary
   * config dir, a string = that account.
   */
  providerAccountId: z.string().nullable().optional(),
  /**
   * COMPAT(autoResumeOnUsageLimit): added in v1.5.38. Present while the daemon
   * holds a resume prompt for after the provider's usage limit resets.
   */
  autoResume: z
    .object({
      resumeAt: z.string(),
      resetsAt: z.string().nullable(),
      detectedAt: z.string(),
    })
    .nullable()
    .optional(),
});

export type AgentSnapshotPayload = z.infer<typeof AgentSnapshotPayloadSchema>;

export const AgentListItemPayloadSchema = z.object({
  id: z.string(),
  shortId: z.string(),
  title: z.string().nullable(),
  provider: AgentProviderSchema,
  model: z.string().nullable(),
  thinkingOptionId: z.string().nullable().optional(),
  effectiveThinkingOptionId: z.string().nullable().optional(),
  status: AgentStatusSchema,
  cwd: z.string(),
  createdAt: z.string(),
  updatedAt: z.string(),
  lastUserMessageAt: z.string().nullable(),
  archivedAt: z.string().nullable().optional(),
  requiresAttention: z.boolean().optional(),
  attentionReason: z.enum(["finished", "error", "permission"]).nullable().optional(),
  attentionTimestamp: z.string().nullable().optional(),
  labels: z.record(z.string(), z.string()).default({}),
  providerUnavailable: z.boolean().optional(),
});

export type AgentListItemPayload = z.infer<typeof AgentListItemPayloadSchema>;

export type AgentStreamEventPayload = z.infer<typeof AgentStreamEventPayloadSchema>;

export const RecentProviderSessionDescriptorPayloadSchema = z.object({
  providerId: z.string(),
  providerLabel: z.string(),
  providerHandleId: z.string(),
  cwd: z.string(),
  title: z.string().nullable(),
  firstPromptPreview: z.string().nullable(),
  lastPromptPreview: z.string().nullable(),
  lastActivityAt: z.string(),
});

export type RecentProviderSessionDescriptorPayload = z.infer<
  typeof RecentProviderSessionDescriptorPayloadSchema
>;

// ============================================================================
// Session Inbound Messages (Session receives these)
// ============================================================================

export const VoiceAudioChunkMessageSchema = z.object({
  type: z.literal("voice_audio_chunk"),
  audio: z.string(), // base64 encoded
  format: z.string(),
  isLast: z.boolean(),
});

export const AbortRequestMessageSchema = z.object({
  type: z.literal("abort_request"),
});

export const AudioPlayedMessageSchema = z.object({
  type: z.literal("audio_played"),
  id: z.string(),
});

export const CompanionConversationOptionsSchema = z.object({
  workspaceId: z.string().max(512).optional(),
  agentId: z.string().max(512).optional(),
  verbosity: z.enum(["brief", "detailed"]).default("brief"),
  updates: z.enum(["important", "completion", "off"]).default("important"),
  acknowledgeTasks: z.boolean().default(false),
  speechSpeed: z.number().min(0.75).max(2).optional(),
  pauseMs: z.number().int().min(600).max(3000).default(1400),
  interruptible: z.boolean().default(true),
  // COMPAT(companionInterruptDelay): added in v1.5.43; older daemons strip it and
  // keep their fixed 120ms. How long speech must last before it interrupts a reply.
  interruptDelayMs: z.number().int().min(80).max(1500).optional(),
});
export type CompanionConversationOptions = z.infer<typeof CompanionConversationOptionsSchema>;

export const CompanionSessionStartRequestSchema = z.object({
  type: z.literal("companion.session.start.request"),
  requestId: z.string(),
  conversation: CompanionConversationOptionsSchema.optional(),
  voiceTransport: z
    .object({
      kind: z.literal("codex-webrtc"),
      sdp: z.string().min(1).max(65536),
    })
    .optional(),
});

export const CompanionSessionStopRequestSchema = z.object({
  type: z.literal("companion.session.stop.request"),
  requestId: z.string(),
});

// Streamed microphone audio; there is no per-chunk response, the daemon answers
// with companion.transcript / companion.audio.output as the turn progresses.
export const CompanionAudioChunkMessageSchema = z.object({
  type: z.literal("companion.audio.chunk"),
  audio: z.string(),
  format: z.string(),
  isLast: z.boolean(),
});

// Playback acknowledgement for one companion.audio.output chunk. No response.
export const CompanionAudioPlayedMessageSchema = z.object({
  type: z.literal("companion.audio.played"),
  id: z.string(),
});

export const CompanionMessageSendRequestSchema = z.object({
  type: z.literal("companion.message.send.request"),
  requestId: z.string(),
  text: z.string(),
});

export const CompanionNotebookFetchRequestSchema = z.object({
  type: z.literal("companion.notebook.fetch.request"),
  requestId: z.string(),
});

const AgentDirectoryFilterSchema = z.object({
  labels: z.record(z.string(), z.string()).optional(),
  // Matched against a placement's `projectKey`, which carries the host's
  // projectId, not the project descriptor's cross-host `projectKey`.
  projectKeys: z.array(z.string()).optional(),
  statuses: z.array(AgentStatusSchema).optional(),
  includeArchived: z.boolean().optional(),
  requiresAttention: z.boolean().optional(),
  thinkingOptionId: z.string().nullable().optional(),
});

export const DeleteAgentRequestMessageSchema = z.object({
  type: z.literal("delete_agent_request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const ArchiveAgentRequestMessageSchema = z.object({
  type: z.literal("archive_agent_request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const CloseItemsRequestMessageSchema = z.object({
  type: z.literal("close_items_request"),
  agentIds: z.array(z.string()).default([]),
  terminalIds: z.array(z.string()).default([]),
  requestId: z.string(),
});

export const UpdateAgentRequestMessageSchema = z.object({
  type: z.literal("update_agent_request"),
  agentId: z.string(),
  name: z.string().optional(),
  labels: z.record(z.string(), z.string()).optional(),
  requestId: z.string(),
});

// The daemon accepts only image bytes chosen or acquired by the client. It must
// never fetch a user-provided URL on the host's network.
export const ProjectIconSourceSchema = z.discriminatedUnion("type", [
  z.object({ type: z.literal("automatic") }),
  z.object({ type: z.literal("upload"), data: z.string() }),
]);

export const ProjectRenameRequestSchema = z.object({
  type: z.literal("project.rename.request"),
  projectId: z.string(),
  // Null or empty string clears the override and reverts to the derived name.
  customName: z.string().nullable(),
  requestId: z.string(),
});

export const ProjectIconSetRequestSchema = z.object({
  type: z.literal("project.icon.set.request"),
  projectId: z.string(),
  source: ProjectIconSourceSchema,
  requestId: z.string(),
});

export const ProjectRemoveRequestSchema = z.object({
  type: z.literal("project.remove.request"),
  projectId: z.string(),
  requestId: z.string(),
});

// COMPAT(projectDelete): added in v1.6.11, remove gate after 2027-11-20. What deleting the
// project would remove, in counts: the dialog warns in general terms, it does not list.
export const ProjectDeleteInspectRequestSchema = z.object({
  type: z.literal("project.delete.inspect.request"),
  projectId: z.string(),
  requestId: z.string(),
});

// Deletes the project properly: every one of its sessions, archived ones included, through
// the workspace delete (conversations via their providers, folders, records), then its
// imported conversations, icon and record. Sessions' branches are always kept. Replaces
// project.remove, which archived the sessions unrestorably and left their folders.
export const ProjectDeleteRequestSchema = z.object({
  type: z.literal("project.delete.request"),
  projectId: z.string(),
  // The user confirmed losing the work the inspect counted in atRiskWorktreeCount. Without it
  // a project whose sessions' worktrees hold work is refused before anything is deleted.
  forceWorktrees: z.boolean().optional(),
  requestId: z.string(),
});

export const WorkspaceTitleSetRequestSchema = z.object({
  type: z.literal("workspace.title.set.request"),
  workspaceId: z.string(),
  // Null or empty string clears the title and reverts to the derived name.
  title: z.string().nullable(),
  requestId: z.string(),
});

export const WorkspacePinSetRequestSchema = z.object({
  type: z.literal("workspace.pin.set.request"),
  workspaceId: z.string(),
  pinned: z.boolean(),
  requestId: z.string(),
});

export const WorkspaceLabelColorSchema = z.enum(WORKSPACE_LABEL_COLORS);
export const WorkspaceLabelDefinitionSchema = z.object({
  name: z.string(),
  color: WorkspaceLabelColorSchema,
});
const WorkspaceLabelSyncCursorSchema = z.object({
  generation: z.string(),
  afterSeq: z.number().int().nonnegative(),
});

export const WorkspaceLabelListRequestSchema = z.object({
  type: z.literal("workspace.label.list.request"),
  requestId: z.string(),
  subscribe: z.object({ subscriptionId: z.string() }),
  sync: WorkspaceLabelSyncCursorSchema.optional(),
});
export const WorkspaceLabelAssignmentSetRequestSchema = z.object({
  type: z.literal("workspace.label.assignment.set.request"),
  requestId: z.string(),
  workspaceId: z.string(),
  label: WorkspaceLabelDefinitionSchema,
  assigned: z.boolean(),
});
/**
 * Editing a label is one operation. A name and a colour are two fields of one thing, and two
 * RPCs can land half-applied — leaving the catalog in a state the user never asked for and the
 * UI with nothing true to say. Both fields are optional; omitting one leaves it alone.
 */
export const WorkspaceLabelUpdateRequestSchema = z.object({
  type: z.literal("workspace.label.update.request"),
  requestId: z.string(),
  name: z.string(),
  newName: z.string().optional(),
  color: WorkspaceLabelColorSchema.optional(),
});
export const WorkspaceLabelDeleteRequestSchema = z.object({
  type: z.literal("workspace.label.delete.request"),
  requestId: z.string(),
  name: z.string(),
});
export const WorkspaceLabelDeleteInspectRequestSchema = z.object({
  type: z.literal("workspace.label.delete.inspect.request"),
  requestId: z.string(),
  name: z.string(),
});

export const WorkspaceRecoveryInspectRequestSchema = z.object({
  type: z.literal("workspace.recovery.inspect.request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

/** Looks up what an `s_…` or `w_…` ID names, archived items included. Read-only. */
export const SessionReferenceResolveRequestSchema = z.object({
  type: z.literal("session.reference.resolve.request"),
  reference: z.string().max(64),
  requestId: z.string(),
});

export const WorkspaceRecoveryRestoreRequestSchema = z.object({
  type: z.literal("workspace.recovery.restore.request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

export const SetVoiceModeMessageSchema = z.object({
  type: z.literal("set_voice_mode"),
  enabled: z.boolean(),
  agentId: z.string().optional(),
  requestId: z.string().optional(),
});

// COMPAT(githubAttachmentKinds): legacy wire attachment retained when
// forge-neutral attachments shipped in v0.2.0-beta.1. Stop emitting it after
// 2027-01-17 once supported client and daemon floors are >= v0.2.0.
export const GitHubPrAttachmentSchema = z.object({
  type: z.literal("github_pr"),
  mimeType: z.literal("application/github-pr"),
  number: z.number().int().positive(),
  title: z.string(),
  url: z.string(),
  body: z.string().nullable().optional(),
  baseRefName: z.string().nullable().optional(),
  headRefName: z.string().nullable().optional(),
});

export const ForgeChangeRequestAttachmentSchema = z.object({
  type: z.literal("forge_change_request"),
  mimeType: z.literal("application/frogg-forge-change-request"),
  forge: z.string().optional().default("github"),
  number: z.number().int().positive(),
  title: z.string(),
  url: z.string(),
  body: z.string().nullable().optional(),
  projectPath: z.string().optional(),
  baseRefName: z.string().nullable().optional(),
  headRefName: z.string().nullable().optional(),
});

// COMPAT(githubAttachmentKinds): legacy wire attachment retained when
// forge-neutral attachments shipped in v0.2.0-beta.1. Stop emitting it after
// 2027-01-17 once supported client and daemon floors are >= v0.2.0.
export const GitHubIssueAttachmentSchema = z.object({
  type: z.literal("github_issue"),
  mimeType: z.literal("application/github-issue"),
  number: z.number().int().positive(),
  title: z.string(),
  url: z.string(),
  body: z.string().nullable().optional(),
});

export const ForgeIssueAttachmentSchema = z.object({
  type: z.literal("forge_issue"),
  mimeType: z.literal("application/frogg-forge-issue"),
  forge: z.string().optional().default("github"),
  number: z.number().int().positive(),
  title: z.string(),
  url: z.string(),
  body: z.string().nullable().optional(),
  projectPath: z.string().optional(),
});

export const ExternalResourceAttachmentMetadataSchema = z.object({
  provider: z.string(),
  providerLabel: z.string(),
  resourceType: z.string(),
  id: z.string(),
  identifier: z.string(),
  title: z.string(),
  url: z.string(),
});

export const TextAttachmentSchema = z
  .object({
    type: z.literal("text"),
    mimeType: z.literal("text/plain"),
    contextKind: z.string().optional(),
    title: z.string().nullable().optional(),
    text: z.string(),
    externalResource: ExternalResourceAttachmentMetadataSchema.optional(),
  })
  .transform(({ contextKind, ...attachment }) => ({
    ...attachment,
    ...(contextKind === "chat_history" ? { contextKind } : {}),
  }));

export const ReviewAttachmentContextLineSchema = z.object({
  oldLineNumber: z.number().int().positive().nullable(),
  newLineNumber: z.number().int().positive().nullable(),
  type: z.enum(["add", "remove", "context"]),
  content: z.string(),
});

export const ReviewAttachmentCommentSchema = z.object({
  filePath: z.string(),
  side: z.enum(["old", "new"]),
  lineNumber: z.number().int().positive(),
  body: z.string(),
  context: z.object({
    hunkHeader: z.string(),
    targetLine: ReviewAttachmentContextLineSchema,
    lines: z.array(ReviewAttachmentContextLineSchema),
  }),
});

export const ReviewAttachmentSchema = z.object({
  type: z.literal("review"),
  mimeType: z.literal("application/frogg-review"),
  cwd: z.string(),
  mode: z.enum(["uncommitted", "base"]),
  baseRef: z.string().nullable().optional(),
  comments: z.array(ReviewAttachmentCommentSchema),
});

export const UploadedFileAttachmentSchema = z.object({
  type: z.literal("uploaded_file"),
  id: z.string(),
  fileName: z.string(),
  mimeType: z.string(),
  size: z.number().int().nonnegative(),
  path: z.string(),
});

export const AgentAttachmentSchema = z.discriminatedUnion("type", [
  ForgeChangeRequestAttachmentSchema,
  ForgeIssueAttachmentSchema,
  GitHubPrAttachmentSchema,
  GitHubIssueAttachmentSchema,
  TextAttachmentSchema,
  ReviewAttachmentSchema,
  UploadedFileAttachmentSchema,
]);

function normalizeAgentAttachments(input: unknown): AgentAttachment[] {
  if (!Array.isArray(input)) {
    return [];
  }
  const normalized: AgentAttachment[] = [];
  for (const item of input) {
    const parsed = AgentAttachmentSchema.safeParse(item);
    if (parsed.success) {
      normalized.push(parsed.data);
    }
  }
  return normalized;
}

const AgentAttachmentsSchema = z.unknown().transform(normalizeAgentAttachments).optional();

export const ChangeRequestCheckoutSourceSchema = z.object({
  kind: z.literal("change_request"),
  forge: z.string().optional(),
  number: z.number().int().positive(),
  projectPath: z.string().optional(),
});

const ImageAttachmentSchema = z.object({
  data: z.string(), // base64 encoded image
  mimeType: z.string(), // e.g., "image/jpeg", "image/png"
});

export const ActiveTurnBehaviorSchema = z.enum(["interrupt", "steer"]);
export type ActiveTurnBehavior = z.infer<typeof ActiveTurnBehaviorSchema>;

/**
 * What happens to a message that is to steer a running turn when the turn cannot take it (a slash
 * command, compaction, or a provider that cannot steer). `wait` holds the request until the turn
 * ends and then starts a new turn with the message; `reject` answers at once with
 * `errorCode: "steer_refused"`. Never turned into an interrupt.
 */
export const SteerRefusedBehaviorSchema = z.enum(["wait", "reject"]);
export type SteerRefusedBehavior = z.infer<typeof SteerRefusedBehaviorSchema>;

export const SendAgentMessageSchema = z.object({
  type: z.literal("send_agent_message"),
  agentId: z.string(),
  text: z.string(),
  messageId: z.string().optional(), // Client-provided ID for deduplication
  activeTurnBehavior: ActiveTurnBehaviorSchema.optional(),
  images: z.array(ImageAttachmentSchema).optional(),
  attachments: AgentAttachmentsSchema,
});

// ============================================================================
// Agent RPCs (requestId-correlated)
// ============================================================================

const DirectorySyncRequestSchema = z.object({
  generation: z.string().optional(),
  afterSeq: z.number().int().nonnegative().optional(),
});

const DirectorySyncRemovalSchema = z.object({
  id: z.string(),
  seq: z.number().int().positive(),
});

const DirectorySyncMetadataSchema = z.object({
  generation: z.string(),
  headSeq: z.number().int().nonnegative(),
  mode: z.enum(["snapshot", "changes"]),
  reason: z
    .enum(["no_cursor", "generation_changed", "cursor_expired", "changes_too_large"])
    .optional(),
  removals: z.array(DirectorySyncRemovalSchema),
});

export const FetchAgentsRequestMessageSchema = z.object({
  type: z.literal("fetch_agents_request"),
  requestId: z.string(),
  scope: z.enum(["active"]).optional(),
  filter: AgentDirectoryFilterSchema.optional(),
  sort: z
    .array(
      z.object({
        key: z.enum(["status_priority", "created_at", "updated_at", "title"]),
        direction: z.enum(["asc", "desc"]),
      }),
    )
    .optional(),
  page: z
    .object({
      limit: z.number().int().positive().max(200),
      cursor: z.string().min(1).optional(),
    })
    .optional(),
  subscribe: z
    .object({
      subscriptionId: z.string().optional(),
    })
    .optional(),
  // COMPAT(directorySync): added in v0.3.x, remove optional after 2027-02-12.
  sync: DirectorySyncRequestSchema.optional(),
});

const WorkspaceStateBucketSchema = z.enum([
  "needs_input",
  "failed",
  "running",
  "attention",
  "done",
]);

export const FetchWorkspacesRequestMessageSchema = z.object({
  type: z.literal("fetch_workspaces_request"),
  requestId: z.string(),
  filter: z
    .object({
      query: z.string().optional(),
      projectId: z.string().optional(),
      // Unused: accepted so older clients still parse, but the server does not filter on it.
      idPrefix: z.string().optional(),
    })
    .optional(),
  sort: z
    .array(
      z.object({
        key: z.enum(["status_priority", "activity_at", "name", "project_id"]),
        direction: z.enum(["asc", "desc"]),
      }),
    )
    .optional(),
  page: z
    .object({
      limit: z.number().int().positive().max(200),
      cursor: z.string().min(1).optional(),
    })
    .optional(),
  subscribe: z
    .object({
      subscriptionId: z.string().optional(),
    })
    .optional(),
  // COMPAT(directorySync): added in v0.3.x, remove optional after 2027-02-12.
  sync: DirectorySyncRequestSchema.optional(),
});

export const ProjectListRequestMessageSchema = z.object({
  type: z.literal("project.list.request"),
  requestId: z.string(),
  // COMPAT(directorySync): added in v0.3.x, remove optional after 2027-02-12.
  sync: DirectorySyncRequestSchema.optional(),
});

export const FetchAgentHistoryRequestMessageSchema = z.object({
  type: z.literal("fetch_agent_history_request"),
  requestId: z.string(),
  filter: AgentDirectoryFilterSchema.optional(),
  // A ranked free-text query over agent title, workspace name, branch, and
  // project name. Present only on history: agent subscriptions filter on
  // structure, not on relevance. Ranking replaces `sort` when it is set.
  search: z.string().optional(),
  sort: z
    .array(
      z.object({
        key: z.enum(["status_priority", "created_at", "updated_at", "title"]),
        direction: z.enum(["asc", "desc"]),
      }),
    )
    .optional(),
  page: z
    .object({
      limit: z.number().int().positive().max(200),
      cursor: z.string().min(1).optional(),
    })
    .optional(),
});

export const FetchRecentProviderSessionsRequestMessageSchema = z.object({
  type: z.literal("fetch_recent_provider_sessions_request"),
  requestId: z.string(),
  cwd: z.string().optional(),
  providers: z.array(z.string()).optional(),
  since: z.string().optional(),
  limit: z.number().int().positive().max(200).optional(),
});

export const FetchAgentRequestMessageSchema = z.object({
  type: z.literal("fetch_agent_request"),
  requestId: z.string(),
  /** Accepts full ID, unique prefix, or exact full title (server resolves). */
  agentId: z.string(),
});

export const SendAgentMessageRequestSchema = z.object({
  type: z.literal("send_agent_message_request"),
  requestId: z.string(),
  /** Accepts full ID, unique prefix, or exact full title (server resolves). */
  agentId: z.string(),
  text: z.string(),
  messageId: z.string().optional(), // Client-provided ID for deduplication
  activeTurnBehavior: ActiveTurnBehaviorSchema.optional(),
  images: z.array(ImageAttachmentSchema).optional(),
  attachments: AgentAttachmentsSchema,
  /**
   * Set when another agent sends this (its stable agent ID): the daemon frames the text as that
   * agent's message instead of user input. Omit for the user's own messages.
   * COMPAT(agentMessageSender): ignored by daemons without the feature flag; senders check it.
   */
  senderAgentId: z.string().optional(),
  /**
   * Only for `activeTurnBehavior: "steer"`, which is also the default when this is set.
   * COMPAT(agentMessageDelivery): ignored by daemons without the feature flag; senders check it.
   */
  whenSteerRefused: SteerRefusedBehaviorSchema.optional(),
});

export const WaitForFinishRequestSchema = z.object({
  type: z.literal("wait_for_finish_request"),
  requestId: z.string(),
  /** Accepts full ID, unique prefix, or exact full title (server resolves). */
  agentId: z.string(),
  timeoutMs: z.number().int().positive().optional(),
});

export const DaemonGetStatusRequestSchema = z.object({
  type: z.literal("daemon.get_status.request"),
  requestId: z.string(),
});

/** Owner-only: the daemon's security findings (see SecurityPostureSchema). */
export const DaemonGetSecurityPostureRequestSchema = z.object({
  type: z.literal("daemon.get_security_posture.request"),
  requestId: z.string(),
});
export type DaemonGetSecurityPostureRequest = z.infer<typeof DaemonGetSecurityPostureRequestSchema>;

/**
 * Owner-only: mark a warning finding as intended (or undo that). The daemon
 * refuses critical findings; those stay until they are fixed.
 */
export const DaemonSetSecurityFindingAcknowledgedRequestSchema = z.object({
  type: z.literal("daemon.set_security_finding_acknowledged.request"),
  requestId: z.string(),
  findingId: z.string().min(1).max(128),
  acknowledged: z.boolean(),
});
export type DaemonSetSecurityFindingAcknowledgedRequest = z.infer<
  typeof DaemonSetSecurityFindingAcknowledgedRequestSchema
>;

/** Host CPU/memory/disk and daemon process load. Gated on `features.hostResources`. */
export const DaemonHostGetMetricsRequestSchema = z.object({
  type: z.literal("daemon.host.get_metrics.request"),
  requestId: z.string(),
});
export type DaemonHostGetMetricsRequest = z.infer<typeof DaemonHostGetMetricsRequestSchema>;

/** Sizes of the storage Frogg owns. Cached daemon-side; `refresh` forces a new walk. */
export const DaemonStorageListRequestSchema = z.object({
  type: z.literal("daemon.storage.list.request"),
  requestId: z.string(),
  refresh: z.boolean().optional(),
});
export type DaemonStorageListRequest = z.infer<typeof DaemonStorageListRequestSchema>;

/** Remove the reclaimable contents of one cleanable storage category. */
export const DaemonStorageCleanRequestSchema = z.object({
  type: z.literal("daemon.storage.clean.request"),
  requestId: z.string(),
  categoryId: z.string().min(1).max(64),
});
export type DaemonStorageCleanRequest = z.infer<typeof DaemonStorageCleanRequestSchema>;

/** The skills built into the product (not the user's or a project's), with whether each is on. */
export const DaemonSkillsListRequestSchema = z.object({
  type: z.literal("daemon.skills.list.request"),
  requestId: z.string(),
});
export type DaemonSkillsListRequest = z.infer<typeof DaemonSkillsListRequestSchema>;

/** Switch a skill on or off for agents started from now on. */
export const DaemonSkillsSetEnabledRequestSchema = z.object({
  type: z.literal("daemon.skills.set_enabled.request"),
  requestId: z.string(),
  skillId: z.string().min(1).max(256),
  enabled: z.boolean(),
});
export type DaemonSkillsSetEnabledRequest = z.infer<typeof DaemonSkillsSetEnabledRequestSchema>;

/** The full SKILL.md text of one listed skill. */
export const DaemonSkillsGetContentRequestSchema = z.object({
  type: z.literal("daemon.skills.get_content.request"),
  requestId: z.string(),
  skillId: z.string().min(1).max(256),
});
export type DaemonSkillsGetContentRequest = z.infer<typeof DaemonSkillsGetContentRequestSchema>;

export const DaemonGetPairingOfferRequestSchema = z.object({
  type: z.literal("daemon.get_pairing_offer.request"),
  requestId: z.string(),
});

export const AuthDeviceSetRoleRequestSchema = z.object({
  type: z.literal("auth.device.set_role.request"),
  requestId: z.string(),
  credentialId: z.string().min(1),
  role: DeviceRoleSchema,
});

export const DaemonConfigReloadRequestSchema = z.object({
  type: z.literal("daemon.config.reload.request"),
  requestId: z.string(),
});

// Versioned-install self-update (`frogg daemon self-update`), distinct from the
// npm-based `daemon.update.request` which stays for upstream installs.
export const DaemonUpdateCheckRequestSchema = z.object({
  type: z.literal("daemon.update.check.request"),
  requestId: z.string(),
  channel: DaemonUpdateChannelSchema.optional(),
});

export const DaemonUpdateStartRequestSchema = z.object({
  type: z.literal("daemon.update.start.request"),
  requestId: z.string(),
  version: z.string().optional(),
  channel: DaemonUpdateChannelSchema.optional(),
});

export const DaemonUpdateGetStatusRequestSchema = z.object({
  type: z.literal("daemon.update.get_status.request"),
  requestId: z.string(),
});

// Beta channel management: the stable daemon installs, updates and removes the
// side-by-side beta daemon on its own host (self-hosting/updates.mdx).
export const DaemonBetaChannelGetStatusRequestSchema = z.object({
  type: z.literal("daemon.beta_channel.get_status.request"),
  requestId: z.string(),
});

export const DaemonBetaChannelInstallRequestSchema = z.object({
  type: z.literal("daemon.beta_channel.install.request"),
  requestId: z.string(),
  /** Exact beta version to install; the newest published beta when absent. */
  version: z.string().optional(),
});

export const DaemonBetaChannelUninstallRequestSchema = z.object({
  type: z.literal("daemon.beta_channel.uninstall.request"),
  requestId: z.string(),
  /** Also delete the beta daemon's state directory. */
  purge: z.boolean().optional(),
});
export type DaemonBetaChannelGetStatusRequest = z.infer<
  typeof DaemonBetaChannelGetStatusRequestSchema
>;
export type DaemonBetaChannelInstallRequest = z.infer<typeof DaemonBetaChannelInstallRequestSchema>;
export type DaemonBetaChannelUninstallRequest = z.infer<
  typeof DaemonBetaChannelUninstallRequestSchema
>;

// Start or stop the installed side-by-side beta daemon through its own CLI.
export const DaemonBetaChannelStartRequestSchema = z.object({
  type: z.literal("daemon.beta_channel.start.request"),
  requestId: z.string(),
});
export const DaemonBetaChannelStopRequestSchema = z.object({
  type: z.literal("daemon.beta_channel.stop.request"),
  requestId: z.string(),
});
export type DaemonBetaChannelStartRequest = z.infer<typeof DaemonBetaChannelStartRequestSchema>;
export type DaemonBetaChannelStopRequest = z.infer<typeof DaemonBetaChannelStopRequestSchema>;

// Dev builds: `npm run dev:live` in a source checkout of this repo on the host, so a branch can
// be tried against real providers before it ships as a beta. One per checkout, several at once.
export const DaemonDevDaemonGetStatusRequestSchema = z.object({
  type: z.literal("daemon.dev_daemon.get_status.request"),
  requestId: z.string(),
});
export const DaemonDevDaemonStartRequestSchema = z.object({
  type: z.literal("daemon.dev_daemon.start.request"),
  requestId: z.string(),
  /** The checkout to run it from; one of the status's `checkouts`. */
  cwd: z.string(),
});
export const DaemonDevDaemonStopRequestSchema = z.object({
  type: z.literal("daemon.dev_daemon.stop.request"),
  requestId: z.string(),
  /** The checkout whose dev build to stop; every one when omitted. */
  cwd: z.string().optional(),
});
export type DaemonDevDaemonGetStatusRequest = z.infer<typeof DaemonDevDaemonGetStatusRequestSchema>;
export type DaemonDevDaemonStartRequest = z.infer<typeof DaemonDevDaemonStartRequestSchema>;
export type DaemonDevDaemonStopRequest = z.infer<typeof DaemonDevDaemonStopRequestSchema>;
export const DaemonDevDaemonRebuildRequestSchema = z.object({
  type: z.literal("daemon.dev_daemon.rebuild.request"),
  requestId: z.string(),
  /** "daemon": build protocol and client, then restart the daemon. "web": restart the web app. */
  target: z.enum(["daemon", "web"]),
  /** The checkout whose dev build to rebuild; the answering dev build's own when omitted. */
  cwd: z.string().optional(),
});
export type DaemonDevDaemonRebuildRequest = z.infer<typeof DaemonDevDaemonRebuildRequestSchema>;
/**
 * Asks this (launching) daemon to mint a pairing code on a dev build it runs, so the
 * app can open the dev web client already paired without a session to the dev daemon itself.
 */
export const DaemonDevDaemonCreatePairingCodeRequestSchema = z.object({
  type: z.literal("daemon.dev_daemon.create_pairing_code.request"),
  /** The dev build to pair with; the only one running when omitted. */
  cwd: z.string().optional(),
  requestId: z.string(),
});
export type DaemonDevDaemonCreatePairingCodeRequest = z.infer<
  typeof DaemonDevDaemonCreatePairingCodeRequestSchema
>;

// Web client: the daemon's own web server for the browser app, on its own port.
export const DaemonWebUiGetStatusRequestSchema = z.object({
  type: z.literal("daemon.web_ui.get_status.request"),
  requestId: z.string(),
});
export const DaemonWebUiUpdateRequestSchema = z.object({
  type: z.literal("daemon.web_ui.update.request"),
  requestId: z.string(),
  /** Start the web client when the daemon starts. */
  startOnLaunch: z.boolean().optional(),
  /** Interface address to bind; one of the status's `interfaces`. */
  host: z.string().optional(),
});
export const DaemonWebUiStartRequestSchema = z.object({
  type: z.literal("daemon.web_ui.start.request"),
  requestId: z.string(),
});
export const DaemonWebUiStopRequestSchema = z.object({
  type: z.literal("daemon.web_ui.stop.request"),
  requestId: z.string(),
});
export type DaemonWebUiGetStatusRequest = z.infer<typeof DaemonWebUiGetStatusRequestSchema>;
export type DaemonWebUiUpdateRequest = z.infer<typeof DaemonWebUiUpdateRequestSchema>;
export type DaemonWebUiStartRequest = z.infer<typeof DaemonWebUiStartRequestSchema>;
export type DaemonWebUiStopRequest = z.infer<typeof DaemonWebUiStopRequestSchema>;

export const HubManagementDaemonConnectRequestSchema = z.object({
  type: z.literal("hub.management.daemon.connect.request"),
  requestId: z.string(),
  hubUrl: z.string(),
  token: z.string(),
  permissions: z.array(DaemonPermissionSchema).default([]),
});
export const HubManagementDaemonGetStatusRequestSchema = z.object({
  type: z.literal("hub.management.daemon.get_status.request"),
  requestId: z.string(),
});
export const HubManagementDaemonDisconnectRequestSchema = z.object({
  type: z.literal("hub.management.daemon.disconnect.request"),
  requestId: z.string(),
  force: z.boolean().optional(),
});
export const HubManagementDaemonPermissionsUpdateRequestSchema = z.object({
  type: z.literal("hub.management.daemon.permissions.update.request"),
  requestId: z.string(),
  grant: z.array(DaemonPermissionSchema).default([]),
  revoke: z.array(DaemonPermissionSchema).default([]),
});

export const DiagnosticsRequestSchema = z.object({
  type: z.literal("diagnostics.request"),
  requestId: z.string(),
});

export const GetDaemonConfigRequestMessageSchema = z.object({
  type: z.literal("get_daemon_config_request"),
  requestId: z.string(),
});

export const SetDaemonConfigRequestMessageSchema = z.object({
  type: z.literal("set_daemon_config_request"),
  requestId: z.string(),
  config: MutableDaemonConfigPatchSchema,
});

export const ReadProjectConfigRequestMessageSchema = z.object({
  type: z.literal("read_project_config_request"),
  requestId: z.string(),
  repoRoot: z.string(),
});

export const WriteProjectConfigRequestMessageSchema = z.object({
  type: z.literal("write_project_config_request"),
  requestId: z.string(),
  repoRoot: z.string(),
  config: FroggConfigRawSchema,
  expectedRevision: FroggConfigRevisionSchema.nullable(),
});

// ============================================================================
// Dictation Streaming (lossless, resumable)
// ============================================================================

export const DictationStreamStartMessageSchema = z.object({
  type: z.literal("dictation_stream_start"),
  dictationId: z.string(),
  format: z.string(), // e.g. "audio/pcm;rate=16000;bits=16"
});

export const DictationStreamChunkMessageSchema = z.object({
  type: z.literal("dictation_stream_chunk"),
  dictationId: z.string(),
  seq: z.number().int().nonnegative(),
  audio: z.string(), // base64 encoded chunk
  format: z.string(), // e.g. "audio/pcm;rate=16000;bits=16"
});

export const DictationStreamFinishMessageSchema = z.object({
  type: z.literal("dictation_stream_finish"),
  dictationId: z.string(),
  finalSeq: z.number().int().nonnegative(),
});

export const DictationStreamCancelMessageSchema = z.object({
  type: z.literal("dictation_stream_cancel"),
  dictationId: z.string(),
});

const GitSetupOptionsSchema = z.object({
  baseBranch: z.string().optional(),
  createNewBranch: z.boolean().optional(),
  newBranchName: z.string().optional(),
  createWorktree: z.boolean().optional(),
  worktreeSlug: z.string().optional(),
  refName: z.string().min(1).optional(),
  action: z.enum(["branch-off", "checkout"]).optional(),
  checkoutSource: ChangeRequestCheckoutSourceSchema.optional(),
  // COMPAT(githubPrNumber): legacy GitHub checkout input retained when
  // checkoutSource shipped in v0.2.0-beta.1. Remove after 2027-01-17 once the
  // supported client floor is >= v0.2.0.
  githubPrNumber: z.number().int().positive().optional(),
});

export type GitSetupOptions = z.infer<typeof GitSetupOptionsSchema>;

export const CreateAgentWorktreeTargetSchema = z.discriminatedUnion("mode", [
  z.object({
    mode: z.literal("branch-off"),
    newBranch: z.string().min(1),
    base: z.string().min(1).optional(),
  }),
  z.object({
    mode: z.literal("checkout-branch"),
    branch: z.string().min(1),
  }),
  z.object({
    mode: z.literal("checkout-pr"),
    prNumber: z.number().int().positive(),
  }),
]);

export type CreateAgentWorktreeTarget = z.infer<typeof CreateAgentWorktreeTargetSchema>;

export const CreateAgentRequestMessageSchema = z.object({
  type: z.literal("create_agent_request"),
  config: AgentSessionConfigSchema,
  env: z.record(z.string(), z.string()).optional(),
  workspaceId: z.string().optional(),
  // Optional caller context lets managed CLI invocations use the same daemon-owned
  // workspace and parentage policy as agent-scoped MCP creation.
  callerAgentId: z.string().optional(),
  // COMPAT(agentCreateDetached): added in v1.6.10. Keep the caller's workspace but do not
  // record the caller as parent. Older daemons ignore it; clients gate on the feature.
  detached: z.boolean().optional(),
  // COMPAT(agentGroups): added in v1.6.10. Stored as the frogg.agent-group label. Older
  // daemons ignore it; clients gate on the feature.
  group: z.string().optional(),
  worktreeName: z.string().optional(),
  initialPrompt: z.string().optional(),
  clientMessageId: z.string().optional(),
  outputSchema: z.record(z.string(), z.unknown()).optional(),
  images: z.array(ImageAttachmentSchema).optional(),
  attachments: AgentAttachmentsSchema,
  git: GitSetupOptionsSchema.optional(),
  worktree: CreateAgentWorktreeTargetSchema.optional(),
  autoArchive: z.boolean().optional(),
  labels: z.record(z.string(), z.string()).default({}),
  // COMPAT(agentForkTimelineSeed): added in v1.6.9-beta.13. Older daemons ignore it.
  forkSource: z
    .object({
      agentId: z.string().min(1),
      boundaryMessageId: z.string().nullable().optional(),
      boundaryCursor: z.object({ epoch: z.string(), seq: z.number().int() }).nullable().optional(),
    })
    .optional(),
  requestId: z.string(),
});

export const ListProviderModelsRequestMessageSchema = z.object({
  type: z.literal("list_provider_models_request"),
  provider: AgentProviderSchema,
  cwd: z.string().optional(),
  requestId: z.string(),
});

export const ListProviderModesRequestMessageSchema = z.object({
  type: z.literal("list_provider_modes_request"),
  provider: AgentProviderSchema,
  cwd: z.string().optional(),
  requestId: z.string(),
});

export const ListAvailableProvidersRequestMessageSchema = z.object({
  type: z.literal("list_available_providers_request"),
  requestId: z.string(),
});

export const GetProvidersSnapshotRequestMessageSchema = z.object({
  type: z.literal("get_providers_snapshot_request"),
  cwd: z.string().optional(),
  // COMPAT(compactProviderSnapshots): old daemons ignore this field and return a full snapshot.
  ifNoneMatch: z.string().optional(),
  requestId: z.string(),
});

export const RefreshProvidersSnapshotRequestMessageSchema = z.object({
  type: z.literal("refresh_providers_snapshot_request"),
  cwd: z.string().optional(),
  providers: z.array(AgentProviderSchema).optional(),
  requestId: z.string(),
});

export const ProviderDiagnosticRequestMessageSchema = z.object({
  type: z.literal("provider_diagnostic_request"),
  provider: AgentProviderSchema,
  requestId: z.string(),
});

export const ProviderUsageListRequestMessageSchema = z.object({
  type: z.literal("provider.usage.list.request"),
  /**
   * COMPAT(providerAccountUsage): added in v1.5.5, remove after 2027-09-17.
   * Report `provider`'s usage for one sign-in rather than for whichever config
   * directory the daemon happens to read by default. Both fields must be sent
   * together; every other provider in the response is unaffected.
   *
   * `providerAccountId` is the same three-valued shape as an agent's:
   * - absent: the provider's daemon-wide active account,
   * - `null`: the provider's primary config dir (the "Default" pick),
   * - a string: that account's config dir.
   *
   * A daemon that predates this field ignores both and answers for its default
   * directory, which is exactly the pre-v1.5.5 behaviour.
   */
  provider: AgentProviderSchema.optional(),
  providerAccountId: z.string().nullable().optional(),
  /**
   * COMPAT(providerUsageMaxAge): added in v1.5.36. The oldest cached figures the
   * caller will accept, in ms. The daemon floors it (provider rate limits) and
   * never serves older than its own TTL. An older daemon ignores it and serves
   * its cache as before.
   */
  maxAgeMs: z.number().int().nonnegative().optional(),
  requestId: z.string(),
});

export const ProviderUpdateCheckRequestMessageSchema = z.object({
  type: z.literal("provider.update.check.request"),
  // Skip the daemon's cached snapshot and re-query the registry.
  forceRefresh: z.boolean().optional(),
  requestId: z.string(),
});

export const ProviderUpdateInstallRequestMessageSchema = z.object({
  type: z.literal("provider.update.install.request"),
  provider: AgentProviderSchema,
  requestId: z.string(),
});

export const ProviderUpdateSetPreferencesRequestMessageSchema = z.object({
  type: z.literal("provider.update.set_preferences.request"),
  checkEnabled: z.boolean().optional(),
  autoUpdate: z.boolean().optional(),
  checkIntervalMinutes: z.number().int().positive().optional(),
  ignoredProviders: z.array(z.string()).optional(),
  requestId: z.string(),
});

export const ProviderAccountListRequestMessageSchema = z.object({
  type: z.literal("provider.account.list.request"),
  provider: AgentProviderSchema.optional(),
  requestId: z.string(),
});

export const ProviderAccountCreateRequestMessageSchema = z.object({
  type: z.literal("provider.account.create.request"),
  provider: AgentProviderSchema,
  name: z.string(),
  linkedFolders: z.array(z.string()).optional(),
  requestId: z.string(),
});

export const ProviderAccountDeleteRequestMessageSchema = z.object({
  type: z.literal("provider.account.delete.request"),
  accountId: z.string(),
  requestId: z.string(),
});

export const ProviderAccountSetActiveRequestMessageSchema = z.object({
  type: z.literal("provider.account.set_active.request"),
  provider: AgentProviderSchema,
  // null clears the active account and removes the env overlay for the provider.
  accountId: z.string().nullable(),
  requestId: z.string(),
});

/**
 * Renames an account's display name only. The account keeps its id and its
 * on-disk config directory: nothing is moved or renamed on disk, so an active
 * sign-in survives a rename. Also valid for a provider's implicit "Default"
 * account (`providerAccountDefaultId(provider)`), which the daemon materialises
 * as a stored record carrying just the name override.
 */
/**
 * Switches extra-account support for one provider on or off; the owner-facing
 * equivalent of editing `providerAccounts.<provider>.enabled` in config.json.
 */
export const ProviderAccountSetEnabledRequestMessageSchema = z.object({
  type: z.literal("provider.account.set_enabled.request"),
  provider: z.string(),
  enabled: z.boolean(),
  requestId: z.string(),
});

export const ProviderAccountRenameRequestMessageSchema = z.object({
  type: z.literal("provider.account.rename.request"),
  accountId: z.string(),
  /** New display name. Any non-blank single-line text, up to 64 characters. */
  name: z.string(),
  requestId: z.string(),
});

/**
 * Signs the account out by deleting the capability's `credentialFiles` inside
 * the account's own config directory. The account, its directory, its linked
 * folders and everything else in the directory are left intact. Rejected when
 * the account is not currently signed in.
 */
export const ProviderAccountSignOutRequestMessageSchema = z.object({
  type: z.literal("provider.account.sign_out.request"),
  accountId: z.string(),
  requestId: z.string(),
});

/**
 * Exports one or more of a provider's accounts as a portable bundle so a
 * sign-in can be moved to another daemon.
 *
 * The response carries LIVE CREDENTIALS. The daemon never writes the bundle to
 * disk; it exists only in the authenticated session's response frame.
 */
export const ProviderAccountExportRequestMessageSchema = z.object({
  type: z.literal("provider.account.export.request"),
  provider: AgentProviderSchema,
  /** Accounts to export. Omitted or empty exports every account of the provider. */
  accountIds: z.array(z.string()).optional(),
  requestId: z.string(),
});

/**
 * Imports a bundle produced by `provider.account.export`. Each account is
 * provisioned a fresh config directory on this daemon and its credential files
 * are written with 0600 permissions.
 *
 * An id or name that already exists for the provider is rejected outright —
 * import never overwrites an existing account or its credentials.
 */
export const ProviderAccountImportRequestMessageSchema = z.object({
  type: z.literal("provider.account.import.request"),
  bundle: ProviderAccountExportBundleSchema,
  requestId: z.string(),
});

/**
 * Restricts which models an account may run. `null` clears the restriction (all
 * of the provider's models); an empty array permits none.
 */
export const ProviderAccountSetAllowedModelsRequestMessageSchema = z.object({
  type: z.literal("provider.account.set_allowed_models.request"),
  accountId: z.string(),
  allowedModels: z.array(z.string()).nullable(),
  requestId: z.string(),
});

/**
 * COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19.
 * Replaces an account's preferences wholesale; `null` clears them all. Valid
 * for the implicit default account, which the daemon materialises as needed.
 */
export const ProviderAccountSetPreferencesRequestMessageSchema = z.object({
  type: z.literal("provider.account.set_preferences.request"),
  accountId: z.string(),
  preferences: ProviderAccountPreferencesSchema.nullable(),
  requestId: z.string(),
});

/**
 * COMPAT(providerAccountInlineLogin): added in v1.6.9, remove after 2027-10-26.
 * Signs an account in without a terminal: the daemon runs the provider CLI's
 * sign-in-only subcommand (`claude auth login`) under a pty it owns and streams
 * `provider.account.login.event` frames carrying the output, the authorize URL
 * once it appears and the final account status. One sign-in per session;
 * starting another cancels the previous one.
 */
export const ProviderAccountLoginStartRequestMessageSchema = z.object({
  type: z.literal("provider.account.login.start.request"),
  accountId: z.string(),
  requestId: z.string(),
});

/** Writes the code the user pasted from the browser to the sign-in's stdin. */
export const ProviderAccountLoginSubmitRequestMessageSchema = z.object({
  type: z.literal("provider.account.login.submit.request"),
  loginId: z.string(),
  code: z.string(),
  requestId: z.string(),
});

export const ProviderAccountLoginCancelRequestMessageSchema = z.object({
  type: z.literal("provider.account.login.cancel.request"),
  loginId: z.string(),
  requestId: z.string(),
});

export const ResumeAgentRequestMessageSchema = z.object({
  type: z.literal("resume_agent_request"),
  handle: AgentPersistenceHandleSchema,
  overrides: AgentSessionConfigSchema.partial().optional(),
  requestId: z.string(),
});

export const ImportAgentRequestMessageSchema = z.object({
  type: z.literal("import_agent_request"),
  provider: AgentProviderSchema.optional(),
  providerId: z.string().optional(),
  sessionId: z.string().optional(),
  providerHandleId: z.string().optional(),
  cwd: z.string().optional(),
  workspaceId: z.string().optional(),
  labels: z.record(z.string(), z.string()).optional(),
  requestId: z.string(),
});

export const RefreshAgentRequestMessageSchema = z.object({
  type: z.literal("refresh_agent_request"),
  agentId: z.string(),
  requestId: z.string(),
});

/**
 * Reload agents "when safe": each idle agent reloads now, each busy agent
 * (running turn, pending permission, running provider subagents) is queued
 * and reloads once it next goes idle. Never cancels a run. Omit `agentIds`
 * for every active agent. `wait` holds the response until queued reloads
 * finish or `timeoutMs` elapses.
 */
export const AgentReloadWhenIdleRequestSchema = z.object({
  type: z.literal("agent.reload_when_idle.request"),
  agentIds: z.array(z.string()).optional(),
  wait: z.boolean().optional(),
  timeoutMs: z.number().int().positive().optional(),
  requestId: z.string(),
});

export const CancelAgentRequestMessageSchema = z.object({
  type: z.literal("cancel_agent_request"),
  agentId: z.string(),
  requestId: z.string().optional(),
});

export const RestartServerRequestMessageSchema = z.object({
  type: z.literal("restart_server_request"),
  reason: z.string().optional(),
  requestId: z.string(),
});

export const ShutdownServerRequestMessageSchema = z.object({
  type: z.literal("shutdown_server_request"),
  requestId: z.string(),
});

export const DaemonUpdateRequestMessageSchema = z.object({
  type: z.literal("daemon.update.request"),
  requestId: z.string(),
});

export const AgentTimelineCursorSchema = z.object({
  epoch: z.string(),
  seq: z.number().int().nonnegative(),
});

export const FetchAgentTimelineRequestMessageSchema = z.object({
  type: z.literal("fetch_agent_timeline_request"),
  agentId: z.string(),
  requestId: z.string(),
  direction: z.enum(["tail", "before", "after"]).optional(),
  cursor: AgentTimelineCursorSchema.optional(),
  // 0 means "all matching rows for this query window".
  limit: z.number().int().nonnegative().optional(),
  // Default should be projected for app timeline loading.
  projection: z.enum(["projected", "canonical"]).optional(),
  // Allow the client to merge this bounded page outside its contiguous loaded range.
  mergeWindow: z.boolean().optional(),
});

export const AgentTimelineListPromptsRequestMessageSchema = z.object({
  type: z.literal("agent.timeline.list_prompts.request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const AgentTimelineSearchRequestMessageSchema = z.object({
  type: z.literal("agent.timeline.search.request"),
  agentId: z.string(),
  requestId: z.string(),
  query: z.string(),
});

export const ProviderSubagentListRequestMessageSchema = z.object({
  type: z.literal("agent.provider_subagents.list.request"),
  parentAgentId: z.string(),
  requestId: z.string(),
});

export const ProviderSubagentTimelineRequestMessageSchema = z.object({
  type: z.literal("agent.provider_subagents.timeline.get.request"),
  parentAgentId: z.string(),
  subagentId: z.string(),
  requestId: z.string(),
  direction: z.enum(["tail", "before", "after"]).optional(),
  cursor: AgentTimelineCursorSchema.optional(),
  limit: z.number().int().nonnegative().optional(),
});

export const SetAgentTimelineSubscriptionRequestMessageSchema = z.object({
  type: z.literal("agent.timeline.set_subscription.request"),
  agentIds: z.array(z.string()),
  requestId: z.string(),
});

export const AgentForkContextRequestMessageSchema = z.object({
  type: z.literal("agent.fork_context.request"),
  agentId: z.string(),
  boundaryCursor: AgentTimelineCursorSchema.optional(),
  boundaryMessageId: z.string().optional(),
  requestId: z.string(),
});

export const SetAgentModeRequestMessageSchema = z.object({
  type: z.literal("set_agent_mode_request"),
  agentId: z.string(),
  modeId: z.string(),
  requestId: z.string(),
});

const AgentActionResponsePayloadSchema = z.object({
  requestId: z.string(),
  agentId: z.string(),
  accepted: z.boolean(),
  error: z.string().nullable(),
  notice: AgentProviderNoticeSchema.nullable().optional(),
});

export const SetAgentModeResponseMessageSchema = z.object({
  type: z.literal("set_agent_mode_response"),
  payload: AgentActionResponsePayloadSchema,
});

export const SetAgentModelRequestMessageSchema = z.object({
  type: z.literal("set_agent_model_request"),
  agentId: z.string(),
  modelId: z.string().nullable(),
  requestId: z.string(),
});

export const SetAgentModelResponseMessageSchema = z.object({
  type: z.literal("set_agent_model_response"),
  payload: AgentActionResponsePayloadSchema,
});

export const SetAgentThinkingRequestMessageSchema = z.object({
  type: z.literal("set_agent_thinking_request"),
  agentId: z.string(),
  thinkingOptionId: z.string().nullable(),
  requestId: z.string(),
});

export const SetAgentThinkingResponseMessageSchema = z.object({
  type: z.literal("set_agent_thinking_response"),
  payload: AgentActionResponsePayloadSchema,
});

export const SetAgentFeatureRequestMessageSchema = z.object({
  type: z.literal("set_agent_feature_request"),
  agentId: z.string(),
  featureId: z.string(),
  value: z.unknown(),
  requestId: z.string(),
});

export const SetAgentFeatureResponseMessageSchema = z.object({
  type: z.literal("set_agent_feature_response"),
  payload: AgentActionResponsePayloadSchema,
});

/**
 * Every agent-config value a client can change in one shot. Each field is
 * optional and an omitted field is left alone; `null` on model and thinking
 * clears them, matching the single-field RPCs above.
 */
export const AgentConfigApplySchema = z.object({
  modelId: z.string().nullable().optional(),
  modeId: z.string().optional(),
  thinkingOptionId: z.string().nullable().optional(),
  featureValues: z.record(z.string(), z.unknown()).optional(),
});

export type AgentConfigApply = z.infer<typeof AgentConfigApplySchema>;

/**
 * Applies a whole config bundle to one agent. The four single-field RPCs above
 * stay for individual control edits. One request prevents client interruption
 * and other mutations from interleaving between bundle steps; provider-level
 * rejection can still leave earlier steps applied.
 */
export const AgentConfigApplyRequestMessageSchema = z.object({
  type: z.literal("agent.config.apply.request"),
  agentId: z.string(),
  config: AgentConfigApplySchema,
  requestId: z.string(),
});

export const AgentConfigApplyResponseMessageSchema = z.object({
  type: z.literal("agent.config.apply.response"),
  payload: AgentActionResponsePayloadSchema,
});

/**
 * Moves a live agent onto another of its provider's accounts.
 *
 * `providerAccountId` is two-valued here, unlike the three-valued field on
 * `create_agent_request.config`: a transfer is always an explicit pick, so
 * `null` means the provider's implicit default account and a string names a
 * stored one. There is no "leave it alone" value — that is simply not sending
 * the request.
 *
 * The daemon relocates the provider's own transcript into the target account's
 * config directory and resumes the session there, so the conversation survives
 * the move. The next turn re-sends the whole context to the new account with no
 * prompt cache to hit, which is why clients warn before asking for this.
 */
export const AgentProviderAccountTransferRequestMessageSchema = z.object({
  type: z.literal("agent.provider_account.transfer.request"),
  agentId: z.string(),
  providerAccountId: z.string().nullable(),
  requestId: z.string(),
});

export const AgentProviderAccountTransferResponseMessageSchema = z.object({
  type: z.literal("agent.provider_account.transfer.response"),
  payload: AgentActionResponsePayloadSchema,
});

/**
 * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
 *
 * Ends the agent's provider conversation and starts a fresh one in the same
 * workspace. A cheap model on the current provider summarises the chat side of
 * the old conversation (messages and tool calls, never tool output); the daemon
 * records that summary in the timeline and sends it ahead of the next user
 * message. The old conversation stays in the timeline for the user but is not
 * re-sent to the provider.
 *
 * Every target field is optional and an omitted one keeps the agent's current
 * value, so the same request is a same-account cut, an account move, or a
 * provider switch. `providerAccountId: null` is the provider's default account.
 */
export const AgentCleanCutRequestMessageSchema = z.object({
  type: z.literal("agent.clean_cut.request"),
  agentId: z.string(),
  provider: z.string().optional(),
  providerAccountId: z.string().nullable().optional(),
  model: z.string().nullable().optional(),
  thinkingOptionId: z.string().nullable().optional(),
  /**
   * COMPAT(agentCleanCutSubagents): added in v1.6.2. Also cut the agent's idle
   * Frogg child agents (recursively), each from its own timeline and on its
   * own provider and model. Omitted means true; false cuts only this agent.
   */
  includeSubagents: z.boolean().optional(),
  /**
   * COMPAT(agentCleanCutSummariser): added in v1.6.9, remove after 2027-10-26.
   * Writes the summary on this provider, account and model instead of the
   * usual candidates, without changing where the conversation lands. Used to
   * retry a cut whose summary failed. `providerAccountId: null` is that
   * provider's default account.
   */
  summariser: z
    .object({
      provider: z.string(),
      providerAccountId: z.string().nullable().optional(),
      model: z.string().nullable().optional(),
      thinkingOptionId: z.string().nullable().optional(),
    })
    .optional(),
  requestId: z.string(),
});

/**
 * COMPAT(agentCleanCutSummariser): added in v1.6.9, remove after 2027-10-26.
 * Why the summary step of a clean cut failed. `code` is one of `auth_expired`,
 * `usage_limit`, `schema_mismatch`, `unavailable` or `unknown`; it is a plain
 * string so a client treats a code it does not know as `unknown`.
 */
export const AgentCleanCutFailureSchema = z.object({
  code: z.string(),
  provider: z.string().nullable(),
  providerAccountId: z.string().nullable(),
  accountName: z.string().nullable(),
  message: z.string(),
});

/**
 * COMPAT(agentCleanCutSubagents): added in v1.6.2. One child agent's outcome.
 * `skipped` covers a running child, a closed one, or one with nothing new to
 * summarise; `failed` carries the error. Neither fails the parent's cut.
 */
export const AgentCleanCutSubagentResultSchema = z.object({
  agentId: z.string(),
  parentAgentId: z.string(),
  title: z.string().nullable(),
  status: z.enum(["cut", "skipped", "failed"]),
  reason: z.string().optional(),
});

export const AgentCleanCutResponseMessageSchema = z.object({
  type: z.literal("agent.clean_cut.response"),
  payload: AgentActionResponsePayloadSchema.extend({
    // COMPAT(agentCleanCutSubagents): added in v1.6.2. Present when the
    // parent's cut succeeded and its child agents were considered.
    subagents: z.array(AgentCleanCutSubagentResultSchema).optional(),
    // COMPAT(agentCleanCutSummariser): added in v1.6.9. Present when the cut
    // was refused because its summary could not be written.
    failure: AgentCleanCutFailureSchema.optional(),
  }),
});

export const AgentDetachRequestMessageSchema = z.object({
  type: z.literal("agent.detach.request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const AgentDetachResponseMessageSchema = z.object({
  type: z.literal("agent.detach.response"),
  payload: AgentActionResponsePayloadSchema,
});

// COMPAT(agentMarkUnread): added in v1.6.10. Puts an agent back into "ready to review".
export const AgentMarkUnreadRequestMessageSchema = z.object({
  type: z.literal("agent.mark_unread.request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const AgentMarkUnreadResponseMessageSchema = z.object({
  type: z.literal("agent.mark_unread.response"),
  payload: AgentActionResponsePayloadSchema,
});

export const AgentCancelAutoResumeRequestMessageSchema = z.object({
  type: z.literal("agent.cancel_auto_resume.request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const AgentCancelAutoResumeResponseMessageSchema = z.object({
  type: z.literal("agent.cancel_auto_resume.response"),
  payload: AgentActionResponsePayloadSchema,
});

export const AgentRewindModeSchema = z.enum(["conversation", "files", "both"]);

export const AgentRewindRequestMessageSchema = z.object({
  type: z.literal("agent.rewind.request"),
  agentId: z.string(),
  messageId: z.string(),
  mode: AgentRewindModeSchema,
  requestId: z.string(),
});

export const AgentRewindResponseMessageSchema = z.object({
  type: z.literal("agent.rewind.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    ok: z.boolean(),
    error: z.string().nullable(),
  }),
});

// Removes a failed prompt the provider never recorded (and its failure reports) from the
// agent's timeline. Only offered on failures marked `unrecorded`; recorded prompts rewind.
// No feature gate: `failure.unrecorded` only comes from daemons that handle this request.
export const AgentDismissFailedPromptRequestMessageSchema = z.object({
  type: z.literal("agent.dismiss_failed_prompt.request"),
  agentId: z.string(),
  messageId: z.string(),
  requestId: z.string(),
});

export const AgentDismissFailedPromptResponseMessageSchema = z.object({
  type: z.literal("agent.dismiss_failed_prompt.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    ok: z.boolean(),
    error: z.string().nullable(),
  }),
});

// COMPAT(agentDelete): added in v1.6.11, remove gate after 2027-11-10.
// The one agent delete: create_agent descendants, the provider's conversation, the record,
// registered worktrees, uploads and a chat's memory. Fails without touching anything when
// the provider has no delete or its delete fails; what it had to leave is in `gaps`.
// delete_agent_request runs the same delete for older clients but answers agent_deleted or
// rpc_error, with no room for gaps (the daemon logs them); Frogg's own clients send this.
export const AgentDeleteRequestMessageSchema = z.object({
  type: z.literal("agent.delete.request"),
  agentId: z.string(),
  requestId: z.string(),
  // COMPAT(agentDeleteWorktrees): added in v1.6.11, remove note after 2027-11-18. The user
  // confirmed losing the work in the worktrees a refused delete listed (worktreesAtRisk); they
  // are then removed whatever they hold. Without it such a delete is refused untouched.
  forceWorktrees: z.boolean().optional(),
  // COMPAT(agentDeleteBranches): added in v1.6.11, remove note after 2027-11-18. The user
  // turned on the inspect dialog's branch option: delete the branches the removed worktrees
  // had checked out, except any something else still uses (checked again, then kept).
  deleteBranches: z.boolean().optional(),
});

// COMPAT(agentDeleteBranches): added in v1.6.11, remove gate after 2027-11-18.
// What deleting an agent (with its create_agent descendants) would do to its registered
// worktrees and their branches, asked before the delete dialog opens.
export const AgentDeleteInspectRequestMessageSchema = z.object({
  type: z.literal("agent.delete.inspect.request"),
  agentId: z.string(),
  requestId: z.string(),
});

// A branch a delete can also remove, offered the way a session delete offers its own.
// usedBy: what else still uses it (a checkout, or a session on it or restorable from it); a
// branch with any is not offered and is kept.
export const DeletableBranchSchema = z.object({
  name: z.string(),
  // Commits that exist only on this branch, which deleting it would lose; null when git could
  // not count them.
  uniqueCommitCount: z.number().int().nonnegative().nullable(),
  usedBy: z.array(z.string()).optional(),
});

// COMPAT(agentDeleteBranches): a registered worktree a delete keeps because something that
// stays (another agent, a session or a project) still uses it.
export const KeptWorktreeSchema = z.object({
  path: z.string(),
  usedBy: z.array(z.string()),
});

// A worktree an agent's provider made and registered against it that a delete removes. In
// worktreesAtRisk its removal would lose work; in worktrees, reasons is empty when it would
// not. reasons: uncommitted_changes, locked, unreachable_commits (a detached HEAD no ref
// holds), unknown_state; clients show values they do not know generically.
export const WorktreeAtRiskSchema = z.object({
  agentId: z.string(),
  // COMPAT(agentDeleteBranches): the title of the agent that made it, to name it; null when
  // the agent has none.
  agentTitle: z.string().nullable().optional(),
  path: z.string(),
  branch: z.string().nullable(),
  reasons: z.array(z.string()),
});

export const AgentDeleteResponseMessageSchema = z.object({
  type: z.literal("agent.delete.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    error: z.string().nullable(),
    // What the delete had to leave behind, for the user to acknowledge (for example a copy
    // in a provider account whose folder is gone). Absent when nothing was left.
    gaps: z.array(z.string()).optional(),
    // COMPAT(agentDeleteWorktrees): set, with error, when the delete was refused and nothing
    // deleted because these worktrees hold work; resend with forceWorktrees once confirmed.
    worktreesAtRisk: z.array(WorktreeAtRiskSchema).optional(),
  }),
});

export const AgentDeleteInspectResponseMessageSchema = z.object({
  type: z.literal("agent.delete.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    // Registered worktrees whose removal would lose work; the delete needs forceWorktrees.
    worktreesAtRisk: z.array(WorktreeAtRiskSchema),
    // Branches the removed worktrees have checked out, for the dialog's branch option.
    branches: z.array(DeletableBranchSchema),
    // Every registered worktree the delete removes (reasons empty when nothing is lost), and
    // those it keeps because something else uses them.
    worktrees: z.array(WorktreeAtRiskSchema).optional(),
    keptWorktrees: z.array(KeptWorktreeSchema).optional(),
    // Attached files only this agent and its deleted descendants hold, which the delete
    // removes; files another conversation or a draft also holds are kept.
    uploadCount: z.number().int().nonnegative().optional(),
    error: z.string().nullable(),
  }),
});

// COMPAT(agentSessionData): added in v1.6.11, remove gate after 2027-11-17.
// What the agent's session owns on disk: record, provider session files, uploads, worktrees,
// chat memory. Kinds are stable ids; clients must ignore kinds they do not know.
export const AgentDataEntrySchema = z.object({
  kind: z.string(),
  path: z.string(),
  exists: z.boolean(),
  label: z.string().optional(),
  shared: z.boolean().optional(),
});

export const AgentDataListRequestMessageSchema = z.object({
  type: z.literal("agent.data.list.request"),
  agentId: z.string(),
  requestId: z.string(),
});

export const AgentDataListResponseMessageSchema = z.object({
  type: z.literal("agent.data.list.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    entries: z.array(AgentDataEntrySchema),
    // Parts that could not be listed, so the entries may be incomplete.
    gaps: z.array(z.string()),
    error: z.string().nullable(),
  }),
});

// A worktree the agent's provider made (Claude Code Agent-tool isolation, EnterWorktree),
// registered against the agent named by agentId or, failing that, by its provider session id.
export const ProviderWorktreeSchema = z.object({
  path: z.string(),
  branch: z.string().nullable(),
  repoRoot: z.string().nullable(),
  createdAt: z.string(),
  providerSessionId: z.string().optional(),
});

export const AgentWorktreeRegisterRequestMessageSchema = z.object({
  type: z.literal("agent.worktree.register.request"),
  agentId: z.string().optional(),
  providerSessionId: z.string().optional(),
  path: z.string(),
  requestId: z.string(),
});

export const AgentWorktreeRegisterResponseMessageSchema = z.object({
  type: z.literal("agent.worktree.register.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string().nullable(),
    worktree: ProviderWorktreeSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const AgentWorktreeUnregisterRequestMessageSchema = z.object({
  type: z.literal("agent.worktree.unregister.request"),
  agentId: z.string().optional(),
  providerSessionId: z.string().optional(),
  path: z.string(),
  requestId: z.string(),
});

export const AgentWorktreeUnregisterResponseMessageSchema = z.object({
  type: z.literal("agent.worktree.unregister.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string().nullable(),
    removed: z.boolean(),
    error: z.string().nullable(),
  }),
});

// COMPAT(agentBranch): added in v1.6.10, remove gate after 2027-10-26.
export const AgentBranchRequestMessageSchema = z.object({
  type: z.literal("agent.branch.request"),
  agentId: z.string(),
  // Same boundary as agent.fork_context.request; omit both to branch the whole conversation.
  boundaryCursor: AgentTimelineCursorSchema.optional(),
  boundaryMessageId: z.string().optional(),
  // Workspace to place the branch in; defaults to the source agent's workspace.
  workspaceId: z.string().optional(),
  // COMPAT(agentBranchLaunch): added in v1.6.10. Older daemons ignore these fields.
  title: z.string().optional(),
  modeId: z.string().optional(),
  labels: z.record(z.string(), z.string()).optional(),
  env: z.record(z.string(), z.string()).optional(),
  // Fail instead of branching while the source is running or awaiting a permission.
  requireIdle: z.boolean().optional(),
  requestId: z.string(),
});

export const AgentBranchResponseMessageSchema = z.object({
  type: z.literal("agent.branch.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    // The new agent, null on failure.
    branchedAgentId: z.string().nullable(),
    // True when the provider has no native fork, so the client should fall back to
    // a chat-history attachment.
    unsupported: z.boolean().optional(),
    error: z.string().nullable(),
  }),
});

export const UpdateAgentResponseMessageSchema = z.object({
  type: z.literal("update_agent_response"),
  payload: AgentActionResponsePayloadSchema,
});

export const ProjectRenameResponsePayloadSchema = z.object({
  requestId: z.string(),
  projectId: z.string(),
  accepted: z.boolean(),
  customName: z.string().nullable(),
  error: z.string().nullable(),
});

export const ProjectRenameResponseSchema = z.object({
  type: z.literal("project.rename.response"),
  payload: ProjectRenameResponsePayloadSchema,
});

export const ProjectIconSetResponseSchema = z.object({
  type: z.literal("project.icon.set.response"),
  payload: z.object({
    requestId: z.string(),
    projectId: z.string(),
    accepted: z.boolean(),
    error: z.string().nullable(),
  }),
});

export const ProjectRemoveResponsePayloadSchema = z.object({
  requestId: z.string(),
  projectId: z.string(),
  accepted: z.boolean(),
  removedWorkspaceIds: z.array(z.string()).default([]),
  error: z.string().nullable(),
  // What the removal had to leave behind, for the user to acknowledge (for example imported
  // conversations whose folder is a symlink). Absent when nothing was left.
  gaps: z.array(z.string()).optional(),
});

export const ProjectRemoveResponseSchema = z.object({
  type: z.literal("project.remove.response"),
  payload: ProjectRemoveResponsePayloadSchema,
});

// COMPAT(projectDelete): added in v1.6.11, remove gate after 2027-11-20.
export const ProjectDeleteInspectResponseSchema = z.object({
  type: z.literal("project.delete.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    projectId: z.string(),
    // Every session of the project, archived ones included.
    sessionCount: z.number().int().nonnegative(),
    // Every conversation across those sessions, archived ones included.
    conversationCount: z.number().int().nonnegative(),
    // The project's imported conversations the delete removes; null when their folder could
    // not be counted (the delete will then report what it leaves behind).
    importedConversationCount: z.number().int().nonnegative().nullable(),
    // Attached files only the project's conversations hold, which the delete removes.
    uploadCount: z.number().int().nonnegative(),
    // Worktrees the sessions' agents made whose removal would lose work; the delete removes
    // them only with forceWorktrees.
    atRiskWorktreeCount: z.number().int().nonnegative(),
    // Conversations whose provider has no delete; any at all blocks the project delete.
    undeletableAgents: z.array(
      z.object({
        agentId: z.string(),
        title: z.string().nullable(),
        provider: z.string(),
      }),
    ),
    error: z.string().nullable(),
  }),
});

export const ProjectDeleteResponseSchema = z.object({
  type: z.literal("project.delete.response"),
  payload: z.object({
    requestId: z.string(),
    projectId: z.string(),
    // Sessions fully deleted before the request finished or stopped.
    deletedWorkspaceIds: z.array(z.string()),
    // The session whose delete failed; nothing after it ran and the project record is kept.
    failedWorkspaceId: z.string().nullable(),
    projectDeleted: z.boolean(),
    error: z.string().nullable(),
    // What the delete had to leave behind, for the user to acknowledge.
    gaps: z.array(z.string()).optional(),
    // Set, with error, when the delete was refused and nothing deleted because these
    // worktrees hold work; resend with forceWorktrees once confirmed.
    worktreesAtRisk: z.array(WorktreeAtRiskSchema).optional(),
    // True for any refusal forceWorktrees remedies, including one caused only by a
    // session's own folder, which lists no worktreesAtRisk.
    refusedForWorktrees: z.boolean().optional(),
  }),
});

export const WorkspaceTitleSetResponsePayloadSchema = z.object({
  requestId: z.string(),
  workspaceId: z.string(),
  accepted: z.boolean(),
  title: z.string().nullable(),
  error: z.string().nullable(),
});

export const WorkspaceTitleSetResponseSchema = z.object({
  type: z.literal("workspace.title.set.response"),
  payload: WorkspaceTitleSetResponsePayloadSchema,
});

export const WorkspacePinSetResponsePayloadSchema = z.object({
  requestId: z.string(),
  workspaceId: z.string(),
  accepted: z.boolean(),
  pinnedAt: z.string().nullable(),
  error: z.string().nullable(),
});

export const WorkspacePinSetResponseSchema = z.object({
  type: z.literal("workspace.pin.set.response"),
  payload: WorkspacePinSetResponsePayloadSchema,
});

export const WorkspaceRecoveryStateSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("recoverable"),
    workspaceId: z.string(),
    workspaceName: z.string(),
    action: z.string(),
    branch: z.string().nullable(),
  }),
  z.object({
    kind: z.literal("unavailable"),
    workspaceId: z.string(),
    reason: z.string(),
    message: z.string(),
  }),
]);

export const WorkspaceRecoveryInspectResponseSchema = z.object({
  type: z.literal("workspace.recovery.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    state: WorkspaceRecoveryStateSchema,
  }),
});

export const SessionReferenceTargetPayloadSchema = z.object({
  kind: z.enum(["agent", "workspace"]),
  /** Null for an agent with no workspace, or whose workspace record is gone. */
  workspaceId: z.string().nullable(),
  agentId: z.string().nullable(),
  title: z.string(),
  projectName: z.string().nullable(),
  branch: z.string().nullable(),
  /** Set when the agent or its workspace is archived. */
  archivedAt: z.string().nullable(),
});

export const SessionReferenceResolveResponseSchema = z.object({
  type: z.literal("session.reference.resolve.response"),
  payload: z.object({
    requestId: z.string(),
    /** Null when the ID names nothing on this host. */
    target: SessionReferenceTargetPayloadSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const WorkspaceRecoveryRestoreResponseSchema = z.object({
  type: z.literal("workspace.recovery.restore.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    accepted: z.boolean(),
    error: z.string().nullable(),
  }),
});

export const SetVoiceModeResponseMessageSchema = z.object({
  type: z.literal("set_voice_mode_response"),
  payload: z.object({
    requestId: z.string(),
    enabled: z.boolean(),
    agentId: z.string().nullable(),
    accepted: z.boolean(),
    error: z.string().nullable(),
    reasonCode: z.string().optional(),
    retryable: z.boolean().optional(),
    missingModelIds: z.array(z.string()).optional(),
  }),
});

export const AgentPermissionResponseMessageSchema = z.object({
  type: z.literal("agent_permission_response"),
  agentId: z.string(),
  requestId: z.string(),
  response: AgentPermissionResponseSchema,
});

const CheckoutErrorCodeSchema = z.enum([
  "NOT_GIT_REPO",
  "NOT_ALLOWED",
  "MERGE_CONFLICT",
  "UNKNOWN",
]);

const CheckoutErrorSchema = z.object({
  code: CheckoutErrorCodeSchema,
  message: z.string(),
});

const CheckoutDiffCompareSchema = z.object({
  mode: z.enum(["uncommitted", "base"]),
  baseRef: z.string().optional(),
  ignoreWhitespace: z.boolean().optional(),
});

export const CheckoutStatusRequestSchema = z.object({
  type: z.literal("checkout_status_request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const SubscribeCheckoutDiffRequestSchema = z.object({
  type: z.literal("subscribe_checkout_diff_request"),
  subscriptionId: z.string(),
  cwd: z.string(),
  compare: CheckoutDiffCompareSchema,
  requestId: z.string(),
});

export const UnsubscribeCheckoutDiffRequestSchema = z.object({
  type: z.literal("unsubscribe_checkout_diff_request"),
  subscriptionId: z.string(),
});

export const CheckoutCommitRequestSchema = z.object({
  type: z.literal("checkout_commit_request"),
  cwd: z.string(),
  message: z.string().optional(),
  addAll: z.boolean().optional(),
  requestId: z.string(),
});

export const CheckoutMergeRequestSchema = z.object({
  type: z.literal("checkout_merge_request"),
  cwd: z.string(),
  baseRef: z.string().optional(),
  strategy: z.enum(["merge", "squash"]).optional(),
  requireCleanTarget: z.boolean().optional(),
  requestId: z.string(),
});

export const CheckoutMergeFromBaseRequestSchema = z.object({
  type: z.literal("checkout_merge_from_base_request"),
  cwd: z.string(),
  baseRef: z.string().optional(),
  requireCleanTarget: z.boolean().optional(),
  requestId: z.string(),
});

export const CheckoutPullRequestSchema = z.object({
  type: z.literal("checkout_pull_request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const CheckoutPushRequestSchema = z.object({
  type: z.literal("checkout_push_request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const CheckoutRefreshRequestSchema = z.object({
  type: z.literal("checkout.refresh.request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const CheckoutDiscardChangesRequestSchema = z.object({
  type: z.literal("checkout.discard_changes.request"),
  cwd: z.string(),
  paths: z.array(z.string()).min(1),
  requestId: z.string(),
});

export const CheckoutPrCreateRequestSchema = z.object({
  type: z.literal("checkout_pr_create_request"),
  cwd: z.string(),
  title: z.string().optional(),
  body: z.string().optional(),
  baseRef: z.string().optional(),
  requestId: z.string(),
});

export const CheckoutPrMergeRequestSchema = z.object({
  type: z.literal("checkout_pr_merge_request"),
  cwd: z.string(),
  mergeMethod: z.enum(["merge", "squash", "rebase"]),
  requestId: z.string(),
});

export const CheckoutForgeSetAutoMergeRequestSchema = z.object({
  type: z.literal("checkout.forge.set_auto_merge.request"),
  cwd: z.string(),
  enabled: z.boolean(),
  mergeMethod: z.enum(["merge", "squash", "rebase"]).optional(),
  requestId: z.string(),
});

/**
 * Save one CI job's log under the daemon's uploads and return it as a file an
 * agent can read, so a composer can attach it without pasting the whole log.
 * GitHub Actions and local jobs; `jobId` is the id from checkout.ci.list_runs.
 */
export const CheckoutCiDownloadJobLogRequestSchema = z.object({
  type: z.literal("checkout.ci.download_job_log.request"),
  cwd: z.string(),
  jobId: z.string(),
  /** Used for the saved file's name. */
  jobName: z.string().optional(),
  requestId: z.string(),
});

/**
 * Register a local build run (the CLI's `ci run`) for the checkout at `cwd`. The daemon records
 * it under its home and lists it as the "local" CI provider. `pid` and `host` name the process
 * whose exit ends the run, so a run whose CLI died is closed rather than left running.
 */
export const CheckoutCiStartLocalRunRequestSchema = z.object({
  type: z.literal("checkout.ci.start_local_run.request"),
  cwd: z.string(),
  name: z.string(),
  command: z.string().optional(),
  pid: z.number().int().optional(),
  host: z.string().optional(),
  requestId: z.string(),
});

/**
 * Append output to a local run's log and, with `status`, finish it. `runId` is the id returned
 * by checkout.ci.start_local_run.
 */
export const CheckoutCiUpdateLocalRunRequestSchema = z.object({
  type: z.literal("checkout.ci.update_local_run.request"),
  cwd: z.string(),
  runId: z.string(),
  log: z.string().optional(),
  status: z.enum(["success", "failure", "cancelled"]).optional(),
  exitCode: z.number().int().nullable().optional(),
  requestId: z.string(),
});

/** The tail of a local run's log; `jobId` is a local job id from checkout.ci.list_runs. */
export const CheckoutCiGetLocalRunLogRequestSchema = z.object({
  type: z.literal("checkout.ci.get_local_run_log.request"),
  cwd: z.string(),
  jobId: z.string(),
  maxBytes: z.number().int().positive().optional(),
  requestId: z.string(),
});

/** CI runs (GitHub Actions, Jenkins, local) for the checkout's current branch. */
export const CheckoutCiListRunsRequestSchema = z.object({
  type: z.literal("checkout.ci.list_runs.request"),
  cwd: z.string(),
  requestId: z.string(),
});

/**
 * The checkout's release streams (frogg.json "streams") as a graph: each stream's releases, what
 * has and has not propagated between them, and every recent change with the streams it has
 * reached. `fetch` refreshes origin and upstream first.
 */
export const CheckoutStreamsGetGraphRequestSchema = z.object({
  type: z.literal("checkout.streams.get_graph.request"),
  cwd: z.string(),
  fetch: z.boolean().optional(),
  requestId: z.string(),
});

// COMPAT(githubAutoMergeRpc): legacy RPC retained when
// checkout.forge.set_auto_merge.* shipped in v0.2.0-beta.1. Stop serving and
// consuming it after 2027-01-17 once client and daemon floors are >= v0.2.0.
export const CheckoutGithubSetAutoMergeRequestSchema = z.object({
  type: z.literal("checkout.github.set_auto_merge.request"),
  cwd: z.string(),
  enabled: z.boolean(),
  mergeMethod: z.enum(["merge", "squash", "rebase"]).optional(),
  requestId: z.string(),
});

const CheckoutCommitFileSchema = z.object({
  path: z.string(),
  additions: z.number(),
  deletions: z.number(),
  status: z.enum(["added", "modified", "deleted", "renamed"]).optional(),
});

const CheckoutCommitSchema = z.object({
  sha: z.string(),
  shortSha: z.string(),
  subject: z.string(),
  authorName: z.string(),
  authorDate: z.string(), // ISO 8601
  isOnRemote: z.boolean(), // false = local-only (unpushed)
  // COMPAT(commitBaseClassification): added in v0.2.0, remove optional after 2027-01-23.
  isOnBase: z.boolean().optional(),
  files: z.array(CheckoutCommitFileSchema),
});

export const CheckoutCommitsListRequestSchema = z.object({
  type: z.literal("checkout.commits.list.request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const CheckoutCommitFileDiffRequestSchema = z.object({
  type: z.literal("checkout.commits.file_diff.request"),
  cwd: z.string(),
  sha: z.string(),
  path: z.string(),
  requestId: z.string(),
});

const GitHubRepoSegmentSchema = z.string().regex(/^[A-Za-z0-9._-]+$/);

const CheckoutCheckDetailsRequestPayloadSchema = z.object({
  cwd: z.string(),
  // GitHub addresses check runs by owner/name. GitLab resolves the project from
  // cwd and omits these GitHub-only single-segment fields.
  repoOwner: GitHubRepoSegmentSchema.optional(),
  repoName: GitHubRepoSegmentSchema.optional(),
  // Permanently optional: a check addressed only by workflowRunId (Gitea
  // Actions runs carry no check-run id) is fetchable. Callers send at least one
  // of checkRunId/workflowRunId; the gated forge RPC only reaches daemons that
  // understand this.
  checkRunId: z.number().int().positive().optional(),
  workflowRunId: z.number().int().positive().optional(),
  // Permanent forge-routing field, optional because only some forges need it:
  // GitLab routes check details to the MR's head pipeline; Gitea-family adapters
  // resolve the PR head SHA by number, including after merge/close. GitHub
  // ignores it.
  changeRequestNumber: z.number().int().positive().optional(),
  requestId: z.string(),
});

export const CheckoutForgeGetCheckDetailsRequestSchema =
  CheckoutCheckDetailsRequestPayloadSchema.extend({
    type: z.literal("checkout.forge.get_check_details.request"),
  });

// COMPAT(githubCheckDetailsRpc): legacy RPC retained when
// checkout.forge.get_check_details.* shipped in v0.2.0-beta.1. Stop serving
// and consuming it after 2027-01-17 once client and daemon floors are >= v0.2.0.
export const CheckoutGithubGetCheckDetailsRequestSchema =
  CheckoutCheckDetailsRequestPayloadSchema.extend({
    type: z.literal("checkout.github.get_check_details.request"),
  });

export const CheckoutPrStatusRequestSchema = z.object({
  type: z.literal("checkout_pr_status_request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const PullRequestTimelineRequestSchema = z.object({
  type: z.literal("pull_request_timeline_request"),
  cwd: z.string(),
  prNumber: z.number(),
  repoOwner: z.string(),
  repoName: z.string(),
  requestId: z.string(),
});

export const ValidateBranchRequestSchema = z.object({
  type: z.literal("validate_branch_request"),
  cwd: z.string(),
  branchName: z.string(),
  requestId: z.string(),
});

export const CheckoutSwitchBranchRequestSchema = z.object({
  type: z.literal("checkout_switch_branch_request"),
  cwd: z.string(),
  branch: z.string(),
  requestId: z.string(),
});

export const CheckoutRenameBranchRequestSchema = z.object({
  type: z.literal("checkout.rename_branch.request"),
  cwd: z.string(),
  branch: z.string(),
  requestId: z.string(),
});

export const StashSaveRequestSchema = z.object({
  type: z.literal("stash_save_request"),
  cwd: z.string(),
  /** Branch name to tag the stash with for later identification. */
  branch: z.string().optional(),
  requestId: z.string(),
});

export const StashPopRequestSchema = z.object({
  type: z.literal("stash_pop_request"),
  cwd: z.string(),
  /** Zero-based index from stash_list_response. */
  stashIndex: z.number().int().min(0),
  requestId: z.string(),
});

export const StashListRequestSchema = z.object({
  type: z.literal("stash_list_request"),
  cwd: z.string(),
  /** If true, only return frogg-created stashes. Default true. */
  froggOnly: z.boolean().optional(),
  requestId: z.string(),
});

export const BranchSuggestionsRequestSchema = z.object({
  type: z.literal("branch_suggestions_request"),
  cwd: z.string(),
  query: z.string().optional(),
  limit: z.number().int().min(1).max(200).optional(),
  requestId: z.string(),
});

export const GitHubSearchItemSchema = z.object({
  kind: z.enum(["issue", "pr"]),
  forge: z.string().optional(),
  number: z.number(),
  title: z.string(),
  url: z.string(),
  state: z.string(),
  body: z.string().nullable(),
  labels: z.array(z.string()),
  projectPath: z.string().optional(),
  baseRefName: z.string().nullable().optional(),
  headRefName: z.string().nullable().optional(),
  updatedAt: z.string().optional(),
});

export const ForgeSearchItemSchema = GitHubSearchItemSchema.extend({
  kind: z.enum(["issue", "change_request"]),
});

// COMPAT(githubSearchKind): legacy GitHub kind aliases retained when neutral
// forge search shipped in v0.2.0-beta.1. Remove after 2027-01-17 together with
// the legacy github_search_request RPC.
export const ForgeSearchKindSchema = z.enum([
  "issue",
  "change_request",
  "github-issue",
  "github-pr",
  "pr",
]);

export const GitHubSearchKindSchema = ForgeSearchKindSchema;

export const ForgeSearchRequestSchema = z.object({
  type: z.literal("forge.search.request"),
  cwd: z.string(),
  query: z.string(),
  limit: z.number().int().min(1).max(50).optional(),
  kinds: z.array(ForgeSearchKindSchema).optional(),
  requestId: z.string(),
});

// COMPAT(githubSearchRpc): legacy RPC retained when forge.search.* shipped in
// v0.2.0-beta.1. Stop serving and consuming it after 2027-01-17 once client
// and daemon floors are >= v0.2.0.
export const GitHubSearchRequestSchema = z.object({
  type: z.literal("github_search_request"),
  cwd: z.string(),
  query: z.string(),
  limit: z.number().int().min(1).max(50).optional(),
  kinds: z.array(GitHubSearchKindSchema).optional(),
  requestId: z.string(),
});

export const DirectorySuggestionsRequestSchema = z.object({
  type: z.literal("directory_suggestions_request"),
  query: z.string(),
  cwd: z.string().optional(),
  includeFiles: z.boolean().optional(),
  includeDirectories: z.boolean().optional(),
  // COMPAT(directorySuggestionsIncludeHidden): added in v1.0.1. Older daemons ignore it and keep
  // hiding dot-prefixed directories, which is the default.
  includeHiddenDirectories: z.boolean().optional(),
  matchMode: z.enum(["fuzzy", "suffix"]).optional(),
  limit: z.number().int().min(1).max(100).optional(),
  requestId: z.string(),
});

export const FroggWorktreeListRequestSchema = z.object({
  type: z.literal("frogg_worktree_list_request"),
  cwd: z.string().optional(),
  repoRoot: z.string().optional(),
  requestId: z.string(),
});

export const FroggWorktreeArchiveRequestSchema = z.object({
  type: z.literal("frogg_worktree_archive_request"),
  worktreePath: z.string().optional(),
  repoRoot: z.string().optional(),
  branchName: z.string().optional(),
  // COMPAT(worktreeArchiveWorkspaceId): added in v0.1.97, drop the optional gate when floor >= v0.1.97.
  // Explicit workspace record to archive. A directory can back multiple workspaces
  // (Model B), so resolving the target by cwd alone picks the wrong record. When
  // present the daemon archives this exact workspace; when absent it falls back to
  // resolving by worktreePath, preferring the worktree-kind record on a cwd tie.
  workspaceId: z.string().optional(),
  // COMPAT(worktreeArchiveScope): added in v0.1.97, drop the gate when floor >= v0.1.97.
  // Scope of the archive operation. "workspace" archives a single workspace record
  // (today's default UI behavior). "worktree" archives every active workspace whose
  // cwd resolves to the target directory, then removes the directory if it is
  // Frogg-owned. Omitted/unknown values default to "workspace" for old-client safety.
  scope: z.enum(["workspace", "worktree"]).optional().default("workspace"),
  // COMPAT(worktreeDiskDeletion): added in v0.1.97, ignored as of v0.1.97
  // (disk removal derived from scope + last-reference + ownership); field
  // retained for wire parse-compat, drop when floor >= v0.1.97.
  deleteWorktreeFromDisk: z.boolean().optional().default(false),
  requestId: z.string(),
});

export const FirstAgentContextSchema = z.object({
  prompt: z.string().optional(),
  attachments: AgentAttachmentsSchema,
});

export const CreateFroggWorktreeRequestSchema = z.object({
  type: z.literal("create_frogg_worktree_request"),
  cwd: z.string(),
  projectId: z.string().optional(),
  worktreeSlug: z.string().optional(),
  nameContext: z.string().optional(),
  attachments: AgentAttachmentsSchema.optional(),
  firstAgentContext: FirstAgentContextSchema.optional(),
  refName: z.string().min(1).optional(),
  action: z.enum(["branch-off", "checkout"]).optional(),
  checkoutSource: ChangeRequestCheckoutSourceSchema.optional(),
  // COMPAT(githubPrNumber): legacy GitHub checkout input retained when
  // checkoutSource shipped in v0.2.0-beta.1. Remove after 2027-01-17 once the
  // supported client floor is >= v0.2.0.
  githubPrNumber: z.number().int().positive().optional(),
  requestId: z.string(),
});

export const WorkspaceSetupStatusRequestSchema = z.object({
  type: z.literal("workspace_setup_status_request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

// COMPAT(desktopEditorBridge): added in v0.1.88, remove after 2026-12-03 once old clients no longer call daemon editor RPCs.
export const LegacyListAvailableEditorsRequestSchema = z.object({
  type: z.literal("list_available_editors_request"),
  requestId: z.string(),
});

export const LegacyOpenInEditorRequestSchema = z.object({
  type: z.literal("open_in_editor_request"),
  path: z.string(),
  editorId: z.string().trim().min(1),
  mode: z.enum(["open", "reveal"]).optional(),
  cwd: z.string().optional(),
  requestId: z.string(),
});

export const OpenProjectRequestSchema = z.object({
  type: z.literal("open_project_request"),
  // Path used only for workspace lookup/creation. Use the returned workspace.id for all subsequent references.
  cwd: z.string(),
  requestId: z.string(),
});

// Smallest shorthand repo path is "a/b": owner, slash, repository.
const MIN_REPOSITORY_PATH_LENGTH = 3;

export const ProjectAddRequestSchema = z.object({
  type: z.literal("project.add.request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const ProjectCreateDirectoryRequestSchema = z.object({
  type: z.literal("project.create_directory.request"),
  parentPath: z.string(),
  name: z.string(),
  // COMPAT(projectCreateFolder): added in v1.6.10, remove after 2027-06-07.
  // false creates the folder without registering it as a project.
  registerProject: z.boolean().optional(),
  requestId: z.string(),
});

export const GithubRepositorySchema = z.object({
  id: z.string().min(1),
  name: z.string().min(1),
  nameWithOwner: z.string().min(MIN_REPOSITORY_PATH_LENGTH),
  description: z.string().nullable(),
  visibility: z.enum(["public", "private", "internal"]),
  updatedAt: z.string(),
  cloneUrl: z.string().min(MIN_REPOSITORY_PATH_LENGTH),
});

export const WorkspaceGithubSearchRepositoriesRequestSchema = z.object({
  type: z.literal("workspace.github.search_repositories.request"),
  query: z.string(),
  limit: z.number().int().min(1).max(50).optional(),
  requestId: z.string(),
});

export const ProjectGithubCloneProtocolSchema = z.enum(["https", "ssh"]);

export const ProjectGithubCloneRequestSchema = z.object({
  type: z.literal("project.github.clone.request"),
  repo: z.string().trim().min(MIN_REPOSITORY_PATH_LENGTH),
  cloneProtocol: ProjectGithubCloneProtocolSchema.optional(),
  targetDirectory: z.string().trim().min(1),
  requestId: z.string(),
});

export const ArchiveWorkspaceRequestSchema = z.object({
  type: z.literal("archive_workspace_request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

// COMPAT(workspaceArchiveInspect): added in v1.6.11, remove gate after 2027-11-20.
// What archiving the workspace would take from disk, asked before the archive so the app
// warns only when unrestorable work is at risk.
export const WorkspaceArchiveInspectRequestSchema = z.object({
  type: z.literal("workspace.archive.inspect.request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

// COMPAT(archivedChats): added in v1.6.15, remove gate after 2028-12-14.
/**
 * Full-text search over archived chats' minimal transcripts (user and assistant messages),
 * without unarchiving. An empty query lists every archived chat, newest first.
 * Gated on `features.archivedChats`.
 */
export const ArchiveChatsSearchRequestSchema = z.object({
  type: z.literal("archive.chats.search.request"),
  query: z.string().max(500).optional(),
  limit: z.number().int().min(1).max(500).optional(),
  requestId: z.string(),
});
export type ArchiveChatsSearchRequest = z.infer<typeof ArchiveChatsSearchRequestSchema>;

/** One archived chat's minimal transcript, read-only. Gated on `features.archivedChats`. */
export const ArchiveChatsGetTranscriptRequestSchema = z.object({
  type: z.literal("archive.chats.get_transcript.request"),
  workspaceId: z.string(),
  agentId: z.string(),
  requestId: z.string(),
});
export type ArchiveChatsGetTranscriptRequest = z.infer<
  typeof ArchiveChatsGetTranscriptRequestSchema
>;

// COMPAT(workspaceDelete): added in v1.6.11, remove gate after 2027-11-10.
// What deleting a workspace would remove, asked before the menu offers it.
export const WorkspaceDeleteInspectRequestSchema = z.object({
  type: z.literal("workspace.delete.inspect.request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

// Deletes every conversation in the workspace (archived ones included) through its
// provider, tears the workspace down the way archiving does, then removes its record.
// The worktree's git branch is deleted only when deleteBranch is true.
// COMPAT(uploadDraftClaims): added in v1.6.11, remove gate after 2027-11-12.
// The complete list of upload ids this client's drafts hold, read from its durable storage.
// The daemon claims them for the client and releases the client's earlier draft claims that
// are no longer listed (never ones the client has not confirmed yet).
export const UploadsDraftsSyncRequestSchema = z.object({
  type: z.literal("uploads.drafts.sync.request"),
  uploadIds: z.array(z.string()),
  requestId: z.string(),
});

// This client's drafts no longer hold these uploads (an attachment removed, a draft dropped).
export const UploadsDraftsReleaseRequestSchema = z.object({
  type: z.literal("uploads.drafts.release.request"),
  uploadIds: z.array(z.string()),
  requestId: z.string(),
});

// Every device's draft uploads and when it was last seen, for a person to review.
export const UploadsAuditRequestSchema = z.object({
  type: z.literal("uploads.audit.request"),
  requestId: z.string(),
});

// Release every upload a device's drafts hold. Only on a person's explicit request.
export const UploadsReleaseDeviceRequestSchema = z.object({
  type: z.literal("uploads.release_device.request"),
  deviceKey: z.string(),
  requestId: z.string(),
});

// Rebuild the upload record from what is on this machine: every upload, searched for in every
// conversation the providers keep, plus the drafts devices reported. Without apply it only
// plans. Backfills uploads that predate tracking; recovers an unreadable record.
export const UploadsRebuildRequestSchema = z.object({
  type: z.literal("uploads.rebuild.request"),
  apply: z.boolean(),
  // Delete unused uploads even though some agents' conversations could not be searched.
  acceptUnaudited: z.boolean().optional(),
  requestId: z.string(),
});

export const WorkspaceDeleteRequestSchema = z.object({
  type: z.literal("workspace.delete.request"),
  workspaceId: z.string(),
  deleteBranch: z.boolean().optional(),
  // COMPAT(agentDeleteWorktrees): the user confirmed losing the work in the inspect
  // response's worktreesAtRisk. Without it a workspace whose agents' worktrees hold work is
  // refused before anything is deleted.
  forceWorktrees: z.boolean().optional(),
  // COMPAT(agentDeleteBranches): the dialog's branch option also covers agentBranches from
  // the inspect response; anything still in use when the delete runs is kept.
  deleteAgentBranches: z.boolean().optional(),
  requestId: z.string(),
});

// Create a new workspace record. Unlike open_project, this never deduplicates by
// directory: it always produces a fresh workspace. The source discriminates
// between an existing local directory and a newly created frogg worktree.
export const WorkspaceCreateRequestSchema = z.object({
  type: z.literal("workspace.create.request"),
  requestId: z.string(),
  // Optional user-set title applied to the created workspace.
  title: z.string().optional(),
  // Optional prompt context for workspace-level name/branch generation.
  firstAgentContext: FirstAgentContextSchema.optional(),
  source: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("directory"),
      // Path of the existing checkout/directory to back the workspace.
      path: z.string(),
      projectId: z.string().optional(),
    }),
    // COMPAT(chats): added in v1.5.57, gate on features.chats. A new chat: the
    // daemon creates its directory under <froggHome>/chats itself.
    z.object({
      kind: z.literal("chat"),
    }),
    z.object({
      kind: z.literal("worktree"),
      // The project whose repo the worktree is cut from.
      cwd: z.string().optional(),
      projectId: z.string().optional(),
      action: z.enum(["branch-off", "checkout"]).optional(),
      // Target branch for checkout, or base ref for branch-off.
      refName: z.string().min(1).optional(),
      baseBranch: z.string().optional(),
      // New branch name for branch-off. The worktree path may use a different slug.
      branchName: z.string().min(1).optional(),
      checkoutSource: ChangeRequestCheckoutSourceSchema.optional(),
      // COMPAT(githubPrNumber): legacy GitHub checkout input retained when
      // checkoutSource shipped in v0.2.0-beta.1. Remove after 2027-01-17 once
      // the supported client floor is >= v0.2.0.
      githubPrNumber: z.number().int().positive().optional(),
      worktreeSlug: z.string().optional(),
    }),
  ]),
});

export const WorkspaceClearAttentionRequestSchema = z.object({
  type: z.literal("workspace.clear_attention.request"),
  workspaceId: z.union([z.string(), z.array(z.string())]),
  requestId: z.string(),
});

// Highlighted diff token schema
// Note: style can be a compound class name (e.g., "heading meta") from the syntax highlighter
const HighlightTokenSchema = z.object({
  text: z.string(),
  style: z.string().nullable(),
});

const DiffLineSchema = z.object({
  type: z.enum(["add", "remove", "context", "header"]),
  content: z.string(),
  tokens: z.array(HighlightTokenSchema).optional(),
});

const DiffHunkSchema = z.object({
  oldStart: z.number(),
  oldCount: z.number(),
  newStart: z.number(),
  newCount: z.number(),
  lines: z.array(DiffLineSchema),
});

const ParsedDiffFileSchema = z.object({
  path: z.string(),
  // COMPAT(diffOldPath): added in v0.3.0, remove gate after 2027-02-09.
  oldPath: z.string().optional(),
  isNew: z.boolean(),
  isDeleted: z.boolean(),
  additions: z.number(),
  deletions: z.number(),
  hunks: z.array(DiffHunkSchema),
  status: z.enum(["ok", "too_large", "binary"]).optional(),
});

const FileExplorerEntrySchema = z.object({
  name: z.string(),
  path: z.string(),
  kind: z.enum(["file", "directory"]),
  size: z.number(),
  modifiedAt: z.string(),
});

const FileExplorerFileSchema = z.object({
  path: z.string(),
  kind: z.enum(["text", "image", "binary"]),
  encoding: z.enum(["utf-8", "base64", "none"]),
  content: z.string().optional(),
  mimeType: z.string().optional(),
  size: z.number(),
  modifiedAt: z.string(),
  revision: z.string().optional(),
});

const FileExplorerDirectorySchema = z.object({
  path: z.string(),
  absolutePath: z.string().optional(),
  entries: z.array(FileExplorerEntrySchema),
});

export const FileExplorerRequestSchema = z.object({
  type: z.literal("file_explorer_request"),
  cwd: z.string(),
  path: z.string().optional(),
  mode: z.enum(["list", "file"]),
  requestId: z.string(),
  acceptBinary: z.boolean().optional(),
  maxBytes: z.number().int().positive().optional(),
});

export const FileVersionSchema = z.discriminatedUnion("status", [
  z.object({
    status: z.literal("ready"),
    cwd: z.string(),
    path: z.string(),
    size: z.number().int().nonnegative(),
    modifiedAt: z.string(),
    revision: z.string().optional(),
  }),
  z.object({
    status: z.literal("missing"),
    cwd: z.string(),
    path: z.string(),
  }),
  z.object({
    status: z.literal("error"),
    cwd: z.string(),
    path: z.string(),
    error: z.string(),
  }),
]);

export const FileSubscribeRequestSchema = z.object({
  type: z.literal("fs.file.subscribe.request"),
  cwd: z.string(),
  path: z.string(),
  subscriptionId: z.string(),
  requestId: z.string(),
});

export const FileUnsubscribeRequestSchema = z.object({
  type: z.literal("fs.file.unsubscribe.request"),
  subscriptionId: z.string(),
  requestId: z.string(),
});

export const FileWriteRequestSchema = z.object({
  type: z.literal("fs.file.write.request"),
  cwd: z.string(),
  path: z.string(),
  content: z.string(),
  expectedModifiedAt: z.string(),
  expectedRevision: z.string().optional(),
  requestId: z.string(),
});

export const FileEntryCreateRequestSchema = z.object({
  type: z.literal("fs.entry.create.request"),
  cwd: z.string(),
  parentPath: z.string(),
  name: z.string(),
  kind: z.enum(["file", "directory"]),
  requestId: z.string(),
});

export const FileEntryRenameRequestSchema = z.object({
  type: z.literal("fs.entry.rename.request"),
  cwd: z.string(),
  path: z.string(),
  name: z.string(),
  requestId: z.string(),
});

export const FileEntryDuplicateRequestSchema = z.object({
  type: z.literal("fs.entry.duplicate.request"),
  cwd: z.string(),
  path: z.string(),
  requestId: z.string(),
});

export const FileEntryDeleteRequestSchema = z.object({
  type: z.literal("fs.entry.delete.request"),
  cwd: z.string(),
  path: z.string(),
  requestId: z.string(),
});

export const ProjectIconRequestSchema = z.object({
  type: z.literal("project_icon_request"),
  cwd: z.string(),
  requestId: z.string(),
});

export const AgentProviderDefinitionsListRequestSchema = z.object({
  type: z.literal("agent.provider_definitions.list.request"),
  // Project root to scan for project-level definitions; omit for user-level only.
  cwd: z.string().optional(),
  requestId: z.string(),
});

export const ProjectIconGetRequestSchema = z.object({
  type: z.literal("project.icon.get.request"),
  projectId: z.string(),
  requestId: z.string(),
});

export const FileDownloadTokenRequestSchema = z.object({
  type: z.literal("file_download_token_request"),
  cwd: z.string(),
  path: z.string(),
  requestId: z.string(),
});

export const FileUploadRequestSchema = z.object({
  type: z.literal("file.upload.request"),
  fileName: z.string().min(1),
  mimeType: z.string().min(1),
  size: z.number().int().nonnegative(),
  modifiedAt: z.string(),
  requestId: z.string(),
});

export const ClearAgentAttentionMessageSchema = z.object({
  type: z.literal("clear_agent_attention"),
  agentId: z.union([z.string(), z.array(z.string())]),
  requestId: z.string().optional(),
});

export const ClientHeartbeatMessageSchema = z.object({
  type: z.literal("client_heartbeat"),
  deviceType: z.enum(["web", "mobile"]),
  focusedAgentId: z.string().nullable(),
  // COMPAT(terminalFocusHeartbeat): added in v0.1.97, remove optional default after 2026-12-13 once old clients no longer send heartbeats without terminal focus.
  focusedTerminalId: z.string().nullable().optional().default(null),
  lastActivityAt: z.string(),
  appVisible: z.boolean(),
  appVisibilityChangedAt: z.string().optional(),
});

export const PingMessageSchema = z.object({
  type: z.literal("ping"),
  requestId: z.string(),
  clientSentAt: z.number().int().optional(),
});

const ListCommandsDraftConfigSchema = z.object({
  provider: AgentProviderSchema,
  cwd: z.string(),
  modeId: z.string().optional(),
  model: z.string().optional(),
  thinkingOptionId: z.string().optional(),
  featureValues: z.record(z.string(), z.unknown()).optional(),
});

export const ListProviderFeaturesRequestMessageSchema = z.object({
  type: z.literal("list_provider_features_request"),
  draftConfig: ListCommandsDraftConfigSchema,
  requestId: z.string(),
});

export const ListCommandsRequestSchema = z.object({
  type: z.literal("list_commands_request"),
  agentId: z.string(),
  draftConfig: ListCommandsDraftConfigSchema.optional(),
  requestId: z.string(),
});

export const RegisterPushTokenMessageSchema = z.object({
  type: z.literal("register_push_token"),
  token: z.string(),
});

export const PushUnregisterRequestSchema = z.object({
  type: z.literal("push.unregister.request"),
  token: z.string(),
  requestId: z.string(),
});

export const PushUnregisterResponseSchema = z.object({
  type: z.literal("push.unregister.response"),
  payload: z.object({
    requestId: z.string(),
  }),
});

export const NotificationAudioRequestSchema = z.object({
  type: z.literal("notification.audio.request"),
  requestId: z.string(),
  notificationId: z.string(),
});

export const NotificationAudioSchema = z.object({
  base64: z.string(),
  mimeType: z.string(),
});

export const NotificationAudioResponseSchema = z.object({
  type: z.literal("notification.audio.response"),
  payload: z.object({
    requestId: z.string(),
    notificationId: z.string(),
    audio: NotificationAudioSchema.nullable(),
  }),
});

// ============================================================================
// Terminal Messages
// ============================================================================

export const ListTerminalsRequestSchema = z.object({
  type: z.literal("list_terminals_request"),
  cwd: z.string().optional(),
  workspaceId: z.string().optional(),
  requestId: z.string(),
});

export const SubscribeTerminalsRequestSchema = z.object({
  type: z.literal("subscribe_terminals_request"),
  cwd: z.string(),
  workspaceId: z.string().optional(),
});

export const UnsubscribeTerminalsRequestSchema = z.object({
  type: z.literal("unsubscribe_terminals_request"),
  cwd: z.string(),
  workspaceId: z.string().optional(),
});

export const CreateTerminalRequestSchema = z.object({
  type: z.literal("create_terminal_request"),
  cwd: z.string(),
  workspaceId: z.string().optional(),
  name: z.string().optional(),
  agentId: z.string().optional(),
  command: z.string().optional(),
  args: z.array(z.string()).optional(),
  // Run the terminal under a provider account's config directory. The daemon
  // resolves the account server-side and applies its env overlay to the PTY;
  // clients never supply an env map. With no `command`, the capability's
  // interactive login command is launched so the user can sign in.
  providerAccountId: z.string().optional(),
  // Initial PTY size. Added in v0.1.107; the app no longer sends it (the estimate cache that fed
  // it was removed — the pane-focus resize claim sizes the PTY instead). Kept and honored
  // permanently: released v0.1.107 clients still send it, and programmatic callers may pass an
  // exact size. Daemons without it start at 80x24 and the first resize corrects that.
  size: z
    .object({
      rows: z.number().int().positive(),
      cols: z.number().int().positive(),
    })
    .optional(),
  requestId: z.string(),
});

export const RenameTerminalRequestSchema = z.object({
  type: z.literal("terminal.rename.request"),
  terminalId: z.string(),
  title: z.string(),
  requestId: z.string(),
});

export const StartWorkspaceScriptRequestSchema = z.object({
  type: z.literal("start_workspace_script_request"),
  workspaceId: z.string(),
  scriptName: z.string(),
  requestId: z.string(),
});

export const WorkspaceScriptListRequestSchema = z.object({
  type: z.literal("workspace.script.list.request"),
  workspaceId: z.string(),
  requestId: z.string(),
});

export const WorkspaceScriptStartRequestSchema = z.object({
  type: z.literal("workspace.script.start.request"),
  workspaceId: z.string(),
  scriptName: z.string(),
  requestId: z.string(),
});

export const WorkspaceScriptStopRequestSchema = z.object({
  type: z.literal("workspace.script.stop.request"),
  workspaceId: z.string(),
  scriptName: z.string(),
  requestId: z.string(),
});

export const SubscribeTerminalRequestSchema = z.object({
  type: z.literal("subscribe_terminal_request"),
  terminalId: z.string(),
  requestId: z.string(),
  restore: z
    .object({
      mode: z.enum(["live", "visible-snapshot", "full-snapshot"]),
      scrollbackLines: z.number().int().nonnegative().optional(),
      size: z
        .object({
          rows: z.number().int().positive(),
          cols: z.number().int().positive(),
        })
        .optional(),
    })
    .optional(),
});

export const UnsubscribeTerminalRequestSchema = z.object({
  type: z.literal("unsubscribe_terminal_request"),
  terminalId: z.string(),
});

const TerminalClientMessageSchema = z.discriminatedUnion("type", [
  z.object({ type: z.literal("input"), data: z.string() }),
  z.object({
    type: z.literal("resize"),
    rows: z.number(),
    cols: z.number(),
    intent: z.enum(["claim", "update"]).optional(),
  }),
  z.object({
    type: z.literal("mouse"),
    row: z.number(),
    col: z.number(),
    button: z.number(),
    action: z.enum(["down", "up", "move"]),
  }),
]);

export const TerminalInputSchema = z.object({
  type: z.literal("terminal_input"),
  terminalId: z.string(),
  message: TerminalClientMessageSchema,
});

export const KillTerminalRequestSchema = z.object({
  type: z.literal("kill_terminal_request"),
  terminalId: z.string(),
  requestId: z.string(),
});

export const CaptureTerminalRequestSchema = z.object({
  type: z.literal("capture_terminal_request"),
  terminalId: z.string(),
  start: z.number().int().optional(),
  end: z.number().int().optional(),
  stripAnsi: z.boolean().default(true),
  requestId: z.string(),
});

export const HubExecutionAgentCreateRequestSchema = z.object({
  type: z.literal("hub.execution.agent.create.request"),
  requestId: z.string(),
  executionId: z.string(),
  provider: z.string(),
  cwd: z.string(),
  prompt: z.string(),
  // COMPAT(hubExecutionWorkspaceSelection): semantics retired in v0.3.1; remove after 2027-08-08 once the Hub floor no longer sends it.
  workspaceId: z.string().optional(),
  model: z.string().optional(),
  modeId: z.string().optional(),
  thinkingOptionId: z.string().optional(),
  featureValues: z.record(z.string(), z.unknown()).optional(),
  providerOptions: ProviderOptionsSchema.optional(),
  toolPolicy: ToolPolicySchema.optional(),
  env: z.record(z.string(), z.string()).optional(),
  mcpServers: z.record(z.string(), McpServerConfigSchema).optional(),
  worktree: CreateAgentWorktreeTargetSchema.optional(),
});

export type HubExecutionAgentCreateRequest = z.infer<typeof HubExecutionAgentCreateRequestSchema>;

export const HubExecutionAgentValidateRequestSchema = z.object({
  type: z.literal("hub.execution.agent.validate.request"),
  requestId: z.string(),
  provider: z.string(),
  /**
   * COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
   * Validate against this account's `allowedModels` as well as the provider's
   * model list. `null` means the provider's implicit default account; omitted
   * means the provider's daemon-wide active account.
   */
  providerAccountId: z.string().nullable().optional(),
  model: z.string().optional(),
  modeId: z.string().optional(),
  thinkingOptionId: z.string().optional(),
  providerOptions: ProviderOptionsSchema.optional(),
});

export type HubExecutionAgentValidateRequest = z.infer<
  typeof HubExecutionAgentValidateRequestSchema
>;

const HubExecutionAgentCreateErrorSchema = z.discriminatedUnion("code", [
  z.object({
    code: z.literal("provider_options_invalid"),
    provider: z.string(),
    issues: z.array(
      z.object({
        path: z.array(z.union([z.string(), z.number()])),
        message: z.string(),
      }),
    ),
    message: z.string(),
  }),
  z.object({
    code: z.literal("tool_policy_unsupported"),
    provider: z.string(),
    message: z.string(),
  }),
  z.object({
    code: z.literal("create_failed"),
    message: z.string(),
  }),
]);

export type HubExecutionAgentCreateError = z.infer<typeof HubExecutionAgentCreateErrorSchema>;

export const HubExecutionControlActionSchema = z.enum(["interrupt", "archive"]);
export type HubExecutionControlAction = z.infer<typeof HubExecutionControlActionSchema>;

export const HubExecutionControlRequestSchema = z.object({
  type: z.literal("hub.execution.control.request"),
  requestId: z.string(),
  executionId: z.string(),
  action: HubExecutionControlActionSchema,
});

export type HubExecutionControlRequest = z.infer<typeof HubExecutionControlRequestSchema>;

export const SessionInboundMessageSchema = z.discriminatedUnion("type", [
  PluginsListRequestSchema,
  PluginsReposListRequestSchema,
  PluginsReposAddRequestSchema,
  PluginsReposRemoveRequestSchema,
  PluginsGetCatalogRequestSchema,
  PluginsInstallRequestSchema,
  PluginsUninstallRequestSchema,
  PluginsSetEnabledRequestSchema,
  PluginsSetRemoteControlRequestSchema,
  PluginsUpdateRequestSchema,
  PluginsDevLinkRequestSchema,
  PluginsDevUnlinkRequestSchema,
  PluginsDevSetEnabledRequestSchema,
  PluginsRpcCallRequestSchema,
  PluginsGetContributionsRequestSchema,
  PluginsSettingsGetRequestSchema,
  PluginsSettingsSetRequestSchema,
  AuthDeviceListRequestSchema,
  AuthDeviceRenameRequestSchema,
  AuthDeviceRevokeRequestSchema,
  AuthPairingCodeCreateRequestSchema,
  AuthPairingRequestListRequestSchema,
  AuthPairingRequestDecideRequestSchema,
  AuthSettingsGetRequestSchema,
  AuthSettingsUpdateRequestSchema,
  AuthPasswordSetRequestSchema,
  PresenceReportRequestSchema,
  PresenceGetRequestSchema,
  PresenceListConnectionsRequestSchema,
  ProjectImportPrepareRequestSchema,
  ProjectImportUploadRequestSchema,
  ProjectImportPreviewRequestSchema,
  ProjectImportCommitRequestSchema,
  ProjectImportCancelRequestSchema,
  ProjectImportListRequestSchema,
  ProjectImportReadRequestSchema,
  CompanionSessionStartRequestSchema,
  CompanionSessionStopRequestSchema,
  CompanionAudioChunkMessageSchema,
  CompanionAudioPlayedMessageSchema,
  CompanionMessageSendRequestSchema,
  CompanionNotebookFetchRequestSchema,
  HubExecutionAgentCreateRequestSchema,
  HubExecutionAgentValidateRequestSchema,
  HubExecutionControlRequestSchema,
  BrowserAutomationExecuteResponseSchema,
  VoiceAudioChunkMessageSchema,
  AbortRequestMessageSchema,
  AudioPlayedMessageSchema,
  FetchAgentsRequestMessageSchema,
  FetchAgentHistoryRequestMessageSchema,
  FetchRecentProviderSessionsRequestMessageSchema,
  FetchWorkspacesRequestMessageSchema,
  ProjectListRequestMessageSchema,
  FetchAgentRequestMessageSchema,
  DeleteAgentRequestMessageSchema,
  ArchiveAgentRequestMessageSchema,
  CloseItemsRequestMessageSchema,
  UpdateAgentRequestMessageSchema,
  ProjectRenameRequestSchema,
  ProjectIconSetRequestSchema,
  ProjectRemoveRequestSchema,
  ProjectDeleteInspectRequestSchema,
  ProjectDeleteRequestSchema,
  WorkspaceTitleSetRequestSchema,
  WorkspacePinSetRequestSchema,
  WorkspaceLabelListRequestSchema,
  WorkspaceLabelAssignmentSetRequestSchema,
  WorkspaceLabelUpdateRequestSchema,
  WorkspaceLabelDeleteRequestSchema,
  WorkspaceLabelDeleteInspectRequestSchema,
  WorkspaceRecoveryInspectRequestSchema,
  WorkspaceRecoveryRestoreRequestSchema,
  SetVoiceModeMessageSchema,
  SendAgentMessageRequestSchema,
  WaitForFinishRequestSchema,
  DaemonGetStatusRequestSchema,
  DaemonHostGetMetricsRequestSchema,
  DaemonStorageListRequestSchema,
  DaemonStorageCleanRequestSchema,
  DaemonSkillsListRequestSchema,
  DaemonSkillsSetEnabledRequestSchema,
  DaemonSkillsGetContentRequestSchema,
  DaemonGetPairingOfferRequestSchema,
  DaemonGetSecurityPostureRequestSchema,
  DaemonSetSecurityFindingAcknowledgedRequestSchema,
  AuthDeviceSetRoleRequestSchema,
  DaemonConfigReloadRequestSchema,
  DaemonUpdateCheckRequestSchema,
  DaemonUpdateStartRequestSchema,
  DaemonUpdateGetStatusRequestSchema,
  DaemonBetaChannelGetStatusRequestSchema,
  DaemonBetaChannelInstallRequestSchema,
  DaemonBetaChannelUninstallRequestSchema,
  DaemonBetaChannelStartRequestSchema,
  DaemonBetaChannelStopRequestSchema,
  DaemonDevDaemonGetStatusRequestSchema,
  DaemonDevDaemonStartRequestSchema,
  DaemonDevDaemonStopRequestSchema,
  DaemonDevDaemonRebuildRequestSchema,
  DaemonDevDaemonCreatePairingCodeRequestSchema,
  DaemonWebUiGetStatusRequestSchema,
  DaemonWebUiUpdateRequestSchema,
  DaemonWebUiStartRequestSchema,
  DaemonWebUiStopRequestSchema,
  HubManagementDaemonConnectRequestSchema,
  HubManagementDaemonGetStatusRequestSchema,
  HubManagementDaemonDisconnectRequestSchema,
  HubManagementDaemonPermissionsUpdateRequestSchema,
  DiagnosticsRequestSchema,
  GetDaemonConfigRequestMessageSchema,
  SetDaemonConfigRequestMessageSchema,
  ReadProjectConfigRequestMessageSchema,
  WriteProjectConfigRequestMessageSchema,
  DictationStreamStartMessageSchema,
  DictationStreamChunkMessageSchema,
  DictationStreamFinishMessageSchema,
  DictationStreamCancelMessageSchema,
  CreateAgentRequestMessageSchema,
  ListProviderModelsRequestMessageSchema,
  ListProviderModesRequestMessageSchema,
  ListProviderFeaturesRequestMessageSchema,
  ListAvailableProvidersRequestMessageSchema,
  GetProvidersSnapshotRequestMessageSchema,
  RefreshProvidersSnapshotRequestMessageSchema,
  ProviderDiagnosticRequestMessageSchema,
  ProviderUsageListRequestMessageSchema,
  ProviderUpdateCheckRequestMessageSchema,
  ProviderUpdateInstallRequestMessageSchema,
  ProviderUpdateSetPreferencesRequestMessageSchema,
  ProviderAccountListRequestMessageSchema,
  ProviderAccountCreateRequestMessageSchema,
  ProviderAccountDeleteRequestMessageSchema,
  ProviderAccountSetActiveRequestMessageSchema,
  ProviderAccountRenameRequestMessageSchema,
  ProviderAccountSetEnabledRequestMessageSchema,
  ProviderAccountSignOutRequestMessageSchema,
  ProviderAccountExportRequestMessageSchema,
  ProviderAccountImportRequestMessageSchema,
  ProviderAccountSetAllowedModelsRequestMessageSchema,
  ProviderAccountSetPreferencesRequestMessageSchema,
  ProviderAccountLoginStartRequestMessageSchema,
  ProviderAccountLoginSubmitRequestMessageSchema,
  ProviderAccountLoginCancelRequestMessageSchema,
  ResumeAgentRequestMessageSchema,
  ImportAgentRequestMessageSchema,
  RefreshAgentRequestMessageSchema,
  AgentReloadWhenIdleRequestSchema,
  CancelAgentRequestMessageSchema,
  ShutdownServerRequestMessageSchema,
  RestartServerRequestMessageSchema,
  DaemonUpdateRequestMessageSchema,
  FetchAgentTimelineRequestMessageSchema,
  AgentTimelineListPromptsRequestMessageSchema,
  AgentTimelineSearchRequestMessageSchema,
  ProviderSubagentListRequestMessageSchema,
  ProviderSubagentTimelineRequestMessageSchema,
  SetAgentTimelineSubscriptionRequestMessageSchema,
  AgentForkContextRequestMessageSchema,
  SetAgentModeRequestMessageSchema,
  SetAgentModelRequestMessageSchema,
  SetAgentThinkingRequestMessageSchema,
  SetAgentFeatureRequestMessageSchema,
  AgentConfigApplyRequestMessageSchema,
  AgentProviderAccountTransferRequestMessageSchema,
  AgentCleanCutRequestMessageSchema,
  AgentDetachRequestMessageSchema,
  AgentMarkUnreadRequestMessageSchema,
  AgentCancelAutoResumeRequestMessageSchema,
  AgentRewindRequestMessageSchema,
  AgentDismissFailedPromptRequestMessageSchema,
  AgentBranchRequestMessageSchema,
  AgentDeleteRequestMessageSchema,
  AgentDeleteInspectRequestMessageSchema,
  AgentDataListRequestMessageSchema,
  AgentWorktreeRegisterRequestMessageSchema,
  AgentWorktreeUnregisterRequestMessageSchema,
  AgentPermissionResponseMessageSchema,
  CheckoutStatusRequestSchema,
  SubscribeCheckoutDiffRequestSchema,
  UnsubscribeCheckoutDiffRequestSchema,
  CheckoutCommitRequestSchema,
  CheckoutMergeRequestSchema,
  CheckoutMergeFromBaseRequestSchema,
  CheckoutPullRequestSchema,
  CheckoutPushRequestSchema,
  CheckoutRefreshRequestSchema,
  CheckoutDiscardChangesRequestSchema,
  CheckoutPrCreateRequestSchema,
  CheckoutPrMergeRequestSchema,
  CheckoutForgeSetAutoMergeRequestSchema,
  CheckoutCiListRunsRequestSchema,
  CheckoutStreamsGetGraphRequestSchema,
  CheckoutCiDownloadJobLogRequestSchema,
  CheckoutCiStartLocalRunRequestSchema,
  CheckoutCiUpdateLocalRunRequestSchema,
  CheckoutCiGetLocalRunLogRequestSchema,
  CheckoutGithubSetAutoMergeRequestSchema,
  CheckoutCommitsListRequestSchema,
  CheckoutCommitFileDiffRequestSchema,
  CheckoutForgeGetCheckDetailsRequestSchema,
  CheckoutGithubGetCheckDetailsRequestSchema,
  CheckoutPrStatusRequestSchema,
  PullRequestTimelineRequestSchema,
  CheckoutSwitchBranchRequestSchema,
  CheckoutRenameBranchRequestSchema,
  StashSaveRequestSchema,
  StashPopRequestSchema,
  StashListRequestSchema,
  ValidateBranchRequestSchema,
  BranchSuggestionsRequestSchema,
  ForgeSearchRequestSchema,
  GitHubSearchRequestSchema,
  DirectorySuggestionsRequestSchema,
  FroggWorktreeListRequestSchema,
  FroggWorktreeArchiveRequestSchema,
  CreateFroggWorktreeRequestSchema,
  WorkspaceSetupStatusRequestSchema,
  LegacyListAvailableEditorsRequestSchema,
  LegacyOpenInEditorRequestSchema,
  OpenProjectRequestSchema,
  ProjectAddRequestSchema,
  ProjectCreateDirectoryRequestSchema,
  WorkspaceGithubSearchRepositoriesRequestSchema,
  ProjectGithubCloneRequestSchema,
  ArchiveWorkspaceRequestSchema,
  WorkspaceArchiveInspectRequestSchema,
  ArchiveChatsSearchRequestSchema,
  ArchiveChatsGetTranscriptRequestSchema,
  WorkspaceDeleteInspectRequestSchema,
  WorkspaceDeleteRequestSchema,
  UploadsDraftsSyncRequestSchema,
  UploadsDraftsReleaseRequestSchema,
  UploadsAuditRequestSchema,
  UploadsReleaseDeviceRequestSchema,
  UploadsRebuildRequestSchema,
  WorkspaceCreateRequestSchema,
  WorkspaceClearAttentionRequestSchema,
  FileExplorerRequestSchema,
  FileSubscribeRequestSchema,
  FileUnsubscribeRequestSchema,
  FileWriteRequestSchema,
  FileEntryCreateRequestSchema,
  FileEntryRenameRequestSchema,
  FileEntryDuplicateRequestSchema,
  FileEntryDeleteRequestSchema,
  ProjectIconRequestSchema,
  ProjectIconGetRequestSchema,
  AgentProviderDefinitionsListRequestSchema,
  FileDownloadTokenRequestSchema,
  FileUploadRequestSchema,
  ClearAgentAttentionMessageSchema,
  ClientHeartbeatMessageSchema,
  PingMessageSchema,
  ListCommandsRequestSchema,
  RegisterPushTokenMessageSchema,
  PushUnregisterRequestSchema,
  NotificationAudioRequestSchema,
  ListTerminalsRequestSchema,
  SubscribeTerminalsRequestSchema,
  UnsubscribeTerminalsRequestSchema,
  CreateTerminalRequestSchema,
  RenameTerminalRequestSchema,
  StartWorkspaceScriptRequestSchema,
  WorkspaceScriptListRequestSchema,
  WorkspaceScriptStartRequestSchema,
  WorkspaceScriptStopRequestSchema,
  SubscribeTerminalRequestSchema,
  UnsubscribeTerminalRequestSchema,
  TerminalInputSchema,
  KillTerminalRequestSchema,
  CaptureTerminalRequestSchema,
  ChatCreateRequestSchema,
  ChatListRequestSchema,
  ChatInspectRequestSchema,
  ChatDeleteRequestSchema,
  ChatPostRequestSchema,
  ChatReadRequestSchema,
  ChatWaitRequestSchema,
  ProjectTodoListRequestSchema,
  ProjectTodoGetRequestSchema,
  ProjectTodoCreateRequestSchema,
  ProjectTodoUpdateRequestSchema,
  ProjectTodoUpdatePlanRequestSchema,
  ProjectTodoSetStatusRequestSchema,
  ProjectTodoReleaseRequestSchema,
  ProjectTodoDeleteRequestSchema,
  ProjectTodoUnsubscribeRequestSchema,
  LoopRunRequestSchema,
  LoopListRequestSchema,
  LoopInspectRequestSchema,
  LoopLogsRequestSchema,
  LoopStopRequestSchema,
  SessionReferenceResolveRequestSchema,
]);

export type SessionInboundMessage = z.infer<typeof SessionInboundMessageSchema>;

// ============================================================================
// Session Outbound Messages (Session emits these)
// ============================================================================

export const ActivityLogPayloadSchema = z.object({
  id: z.string(),
  timestamp: z.coerce.date(),
  type: z.enum(["transcript", "assistant", "tool_call", "tool_result", "error", "system"]),
  content: z.string(),
  metadata: z.record(z.string(), z.unknown()).optional(),
});

export const ActivityLogMessageSchema = z.object({
  type: z.literal("activity_log"),
  payload: ActivityLogPayloadSchema,
});

export const AssistantChunkMessageSchema = z.object({
  type: z.literal("assistant_chunk"),
  payload: z.object({
    chunk: z.string(),
  }),
});

export const AudioOutputMessageSchema = z.object({
  type: z.literal("audio_output"),
  payload: z.object({
    audio: z.string(), // base64 encoded
    format: z.string(),
    id: z.string(),
    isVoiceMode: z.boolean(), // Mode when audio was generated (for drift protection)
    groupId: z.string().optional(), // Logical utterance id
    chunkIndex: z.number().int().nonnegative().optional(),
    isLastChunk: z.boolean().optional(),
  }),
});

export const TranscriptionResultMessageSchema = z.object({
  type: z.literal("transcription_result"),
  payload: z.object({
    text: z.string(),
    language: z.string().optional(),
    duration: z.number().optional(),
    requestId: z.string(), // Echoed back from request for tracking
    avgLogprob: z.number().optional(),
    isLowConfidence: z.boolean().optional(),
    byteLength: z.number().optional(),
    format: z.string().optional(),
    debugRecordingPath: z.string().optional(),
  }),
});

export const VoiceInputStateMessageSchema = z.object({
  type: z.literal("voice_input_state"),
  payload: z.object({
    isSpeaking: z.boolean(),
  }),
});

export const CompanionSessionStartResponseSchema = z.object({
  type: z.literal("companion.session.start.response"),
  payload: z.object({
    sdp: z.string().optional(),
    backend: z.string().optional(),
    requestId: z.string(),
    accepted: z.boolean(),
    reasonCode: z.string().nullable(),
    retryable: z.boolean(),
    sessionId: z.string().optional(),
  }),
});

export const CompanionSessionStopResponseSchema = z.object({
  type: z.literal("companion.session.stop.response"),
  payload: z.object({
    requestId: z.string(),
    accepted: z.boolean(),
  }),
});

// The typed-input fallback is a user action that can fail, so it is answered
// rather than fire-and-forget; `reasonCode` names the refusal for the app's
// failure UI.
export const CompanionMessageSendResponseSchema = z.object({
  type: z.literal("companion.message.send.response"),
  payload: z.object({
    requestId: z.string(),
    accepted: z.boolean(),
    reasonCode: z.string().nullable(),
  }),
});

export const CompanionAudioOutputMessageSchema = z.object({
  type: z.literal("companion.audio.output"),
  payload: z.object({
    audio: z.string(),
    format: z.string(),
    id: z.string(),
    groupId: z.string(),
    isLastChunk: z.boolean(),
    sessionId: z.string().optional(),
    turnId: z.number().int().nonnegative().optional(),
  }),
});

export const CompanionInputStateMessageSchema = z.object({
  type: z.literal("companion.input.state"),
  payload: z.object({
    sessionId: z.string().optional(),
    ended: z.boolean().optional(),
    isSpeaking: z.boolean(),
    turnId: z.number().int().nonnegative().optional(),
  }),
});

export const CompanionTranscriptMessageSchema = z.object({
  type: z.literal("companion.transcript"),
  payload: z.object({
    sessionId: z.string().optional(),
    text: z.string(),
    isFinal: z.boolean(),
    turnId: z.number().int().nonnegative().optional(),
  }),
});

export const CompanionReplyMessageSchema = z.object({
  type: z.literal("companion.reply"),
  payload: z.object({
    sessionId: z.string().optional(),
    text: z.string(),
    isFinal: z.boolean(),
    turnId: z.number().int().nonnegative().optional(),
  }),
});

export const CompanionNotebookEntryKindSchema = z.enum(["topic", "task"]);

export const CompanionNotebookEntryStatusSchema = z.enum(["open", "active", "done"]);

export const CompanionNotebookEntrySchema = z.object({
  id: z.string(),
  kind: CompanionNotebookEntryKindSchema,
  text: z.string(),
  status: CompanionNotebookEntryStatusSchema,
  agentId: z.string().nullable(),
  updatedAt: z.string(),
});

export const CompanionNotebookSchema = z.object({
  entries: z.array(CompanionNotebookEntrySchema),
  updatedAt: z.string(),
});

export const CompanionNotebookFetchResponseSchema = z.object({
  type: z.literal("companion.notebook.fetch.response"),
  payload: z.object({
    requestId: z.string(),
    notebook: CompanionNotebookSchema,
  }),
});

// Unprompted push when the Companion rewrites its notebook mid-conversation.
// A fetch is answered by companion.notebook.fetch.response instead.
export const CompanionNotebookUpdateMessageSchema = z.object({
  type: z.literal("companion.notebook.update"),
  payload: z.object({
    notebook: CompanionNotebookSchema,
  }),
});

export const CompanionJobStatusSchema = z.enum(["started", "running", "completed", "failed"]);

export const CompanionJobUpdateMessageSchema = z.object({
  type: z.literal("companion.job.update"),
  payload: z.object({
    jobId: z.string(),
    label: z.string(),
    status: CompanionJobStatusSchema,
    summary: z.string().nullable(),
  }),
});

export const DictationStreamAckMessageSchema = z.object({
  type: z.literal("dictation_stream_ack"),
  payload: z.object({
    dictationId: z.string(),
    ackSeq: z.number().int(),
  }),
});

export const DictationStreamFinishAcceptedMessageSchema = z.object({
  type: z.literal("dictation_stream_finish_accepted"),
  payload: z.object({
    dictationId: z.string(),
    timeoutMs: z.number().int().positive(),
  }),
});

export const DictationStreamPartialMessageSchema = z.object({
  type: z.literal("dictation_stream_partial"),
  payload: z.object({
    dictationId: z.string(),
    text: z.string(),
  }),
});

export const DictationStreamFinalMessageSchema = z.object({
  type: z.literal("dictation_stream_final"),
  payload: z.object({
    dictationId: z.string(),
    text: z.string(),
    debugRecordingPath: z.string().optional(),
  }),
});

export const DictationStreamErrorMessageSchema = z.object({
  type: z.literal("dictation_stream_error"),
  payload: z.object({
    dictationId: z.string(),
    error: z.string(),
    retryable: z.boolean(),
    reasonCode: z.string().optional(),
    missingModelIds: z.array(z.string()).optional(),
    debugRecordingPath: z.string().optional(),
  }),
});

export const ServerCapabilityStateSchema = z.object({
  enabled: z.boolean(),
  reason: z.string(),
  /**
   * Set when the feature is off only because its plugin is not installed and enabled:
   * installing this plugin from this repo (no capabilities to grant) switches it on.
   */
  plugin: z.object({ id: z.string(), repoUrl: z.string() }).optional(),
});

export const ServerVoiceCapabilitiesSchema = z.object({
  dictation: ServerCapabilityStateSchema,
  voice: ServerCapabilityStateSchema,
});

export const ServerCapabilitiesSchema = z
  .object({
    voice: ServerVoiceCapabilitiesSchema.optional(),
    companion: ServerCapabilityStateSchema.optional(),
    companionDetails: z
      .object({
        protocolVersion: z.literal(2),
        conversationControls: z.boolean().optional(),
        backend: z.enum(["cli", "codex", "api"]).nullable(),
        model: z.string().nullable(),
        localSpeechReady: z.boolean(),
        nativeVoicePreview: z.boolean(),
      })
      .optional(),
  })
  .passthrough();

const ServerInfoHostnameSchema = z.unknown().transform((value): string | null => {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
});

const ServerInfoVersionSchema = z.unknown().transform((value): string | null => {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
});

const ServerCapabilitiesFromUnknownSchema = z
  .unknown()
  .optional()
  .transform((value): z.infer<typeof ServerCapabilitiesSchema> | undefined => {
    if (value === undefined) {
      return undefined;
    }
    const parsed = ServerCapabilitiesSchema.safeParse(value);
    if (!parsed.success) {
      return undefined;
    }
    return parsed.data;
  });

/**
 * Known security finding ids. The wire field is a plain string so a daemon can
 * add findings without breaking older clients; unknown ids should render as a
 * generic warning.
 */
export const SECURITY_FINDING_IDS = [
  "unclaimed",
  "exposed_without_password",
  "trust_lan_diverges",
  "bind_diverges",
  "claim_mode_diverges",
] as const;
export type SecurityFindingId = (typeof SECURITY_FINDING_IDS)[number];
/** Known severities; `critical` means any network client can take control. */
export const SECURITY_FINDING_SEVERITIES = ["critical", "warning"] as const;
export type SecurityFindingSeverity = (typeof SECURITY_FINDING_SEVERITIES)[number];
/**
 * Known fix actions. `claim` and `set_password` are doable from a client
 * (pairing / auth.password.set); `disable_trust_lan` and `enable_claim_mode`
 * via auth.settings.update; `bind_loopback` needs a config change and restart.
 */
export const SECURITY_FIX_ACTIONS = [
  "claim",
  "set_password",
  "disable_trust_lan",
  "enable_claim_mode",
  "bind_loopback",
] as const;
export type SecurityFixAction = (typeof SECURITY_FIX_ACTIONS)[number];

export const SecurityFindingSchema = z.object({
  id: z.string(),
  severity: z.string(),
  fixAction: z.string(),
});
export type SecurityFinding = z.infer<typeof SecurityFindingSchema>;

/** Effective daemon access settings compared against the brand manifest defaults. */
export const SecurityPostureSchema = z.object({
  /** Findings to surface; these drive the notification dot. */
  findings: z.array(SecurityFindingSchema),
  // COMPAT(securityAcknowledge): added in v1.5.36. Warnings the owner marked as
  // intended. Kept out of `findings` so older apps drop the dot for them too.
  acknowledged: z.array(SecurityFindingSchema).optional(),
});
export type SecurityPosture = z.infer<typeof SecurityPostureSchema>;

export const ServerInfoStatusPayloadSchema = z
  .object({
    status: z.literal("server_info"),
    brand: z.object({ id: z.string(), name: z.string(), applicationId: z.string() }).optional(),
    serverId: z.string().trim().min(1),
    hostname: ServerInfoHostnameSchema.optional(),
    version: ServerInfoVersionSchema.optional(),
    // COMPAT(sessionPermissions): optional while clients support older daemons.
    permissions: z.array(DaemonPermissionSchema).optional(),
    // COMPAT(deviceRoles): added in v1.6.0, remove optional parsing after 2027-09-22.
    // The connecting device role, as enforced per RPC; owner without a device credential.
    callerRole: DeviceRoleSchema.optional(),
    // COMPAT(desktopManaged): added in v0.1.X, remove optional parsing after 2027-01-16.
    desktopManaged: z.boolean().optional(),
    capabilities: ServerCapabilitiesFromUnknownSchema.optional(),
    // COMPAT(chats): added in v1.5.57, remove optional after 2027-09-26.
    // Providers that can run in a chat; present when features.chats is.
    chatProviders: z.array(z.string()).optional(),
    // COMPAT(providersSnapshot): added in v0.1.48, remove gating when all clients use snapshot
    features: z
      .object({
        // COMPAT(sessionNotices): added in v1.6.11, remove gate after 2027-11-23.
        // Agent snapshots carry sessionNotices for clients advertising session_notices.
        sessionNotices: z.boolean().optional(),
        // COMPAT(sessionReferenceResolve): added in v1.6.11, remove gate after 2027-12-07.
        // session.reference.resolve.request finds archived sessions and workspaces.
        sessionReferenceResolve: z.boolean().optional(),
        // COMPAT(deviceRoles): added in v1.6.0, remove after 2027-09-22.
        // server_info.role is present and enforced per RPC.
        deviceRoles: z.boolean().optional(),
        // COMPAT(deviceRoleManagement): added in v1.6.0, remove after 2027-09-22.
        // auth.device.set_role is available (owner only).
        deviceRoleManagement: z.boolean().optional(),
        providersSnapshot: z.boolean().optional(),
        // COMPAT(providersSnapshotCwd): added in v0.3.2, remove gate after 2027-02-10.
        providersSnapshotCwd: z.boolean().optional(),
        // COMPAT(directorySync): added in v0.3.x, remove gate after 2027-02-12.
        directorySync: z.boolean().optional(),
        // COMPAT(reloadWhenIdle): added in v1.6.11, remove gate after 2027-11-03.
        reloadWhenIdle: z.boolean().optional(),
        // COMPAT(workspaceLabels): added in v0.5.0, remove after 2027-08-14.
        workspaceLabels: z.boolean().optional(),
        // COMPAT(projectTodos): added in v1.6.5, remove after 2027-09-27.
        // project.todo.* RPCs and the project.todo.changed push event.
        projectTodos: z.boolean().optional(),
        // COMPAT(agentForkTimelineSeed): added in v1.6.9-beta.13, remove gate after 2026-12-26.
        // create_agent_request.forkSource seeds the new agent's timeline with
        // the source agent's rows up to the fork boundary.
        agentForkTimelineSeed: z.boolean().optional(),
        // COMPAT(workspaceCreatedAt): added in v1.1.0, remove after 2027-03-14.
        // Workspace and project descriptors carry createdAt / projectCreatedAt.
        workspaceCreatedAt: z.boolean().optional(),
        // COMPAT(providerAgentDefinitions): added in v0.6.20, remove after 2027-09-13.
        providerAgentDefinitions: z.boolean().optional(),
        // COMPAT(providerAccounts): added in v1.1.2, remove after 2027-09-17.
        providerAccounts: z.boolean().optional(),
        // COMPAT(providerAccountManagement): added in v1.4.2, remove after 2027-09-17.
        // provider.account.rename / sign_out / export / import are available.
        providerAccountManagement: z.boolean().optional(),
        // COMPAT(providerAccountSetEnabled): added in v1.6.14, remove after 2027-11-19.
        // provider.account.set_enabled is available to owner pairings.
        providerAccountSetEnabled: z.boolean().optional(),
        // COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
        // provider.account.set_allowed_models is available and the daemon enforces
        // per-account model restrictions when an agent is created or resumed.
        providerAccountAllowedModels: z.boolean().optional(),
        // COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19.
        // provider.account.set_preferences is available and the daemon appends an
        // account's system prompt when launching an agent as it.
        providerAccountPreferences: z.boolean().optional(),
        // COMPAT(providerAccountInlineLogin): added in v1.6.9, remove after 2027-10-26.
        // provider.account.login.start / submit / cancel sign an account in
        // without a terminal. Only providers with a sign-in-only subcommand.
        providerAccountInlineLogin: z.boolean().optional(),
        // COMPAT(providerUpdates): added in v1.5.26, remove after 2027-09-23.
        providerUpdates: z.boolean().optional(),
        // COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
        // agent.provider_account.transfer is available and this daemon's build of
        // the agent's provider can relocate a session between config directories.
        agentProviderAccountTransfer: z.boolean().optional(),
        // COMPAT(plugins): added in v1.6.2, remove gate after 2027-09-27.
        // plugins.* session RPCs, plugins.changed and plugins.notify are available.
        plugins: z.boolean().optional(),
        // COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
        // agent.clean_cut is available.
        agentCleanCut: z.boolean().optional(),
        // COMPAT(agentCleanCutSummariser): added in v1.6.9, remove after 2027-10-26.
        // agent.clean_cut accepts `summariser` and reports a structured `failure`.
        agentCleanCutSummariser: z.boolean().optional(),
        // COMPAT(agentShellEscape): added in v1.6.15, remove after 2027-11-02.
        // A `!cmd` prompt runs on the daemon in the agent's folder and its output
        // goes to the model with the next turn.
        agentShellEscape: z.boolean().optional(),
        // COMPAT(spokenNotifications): added in v0.1.14, remove gate after 2027-09-03.
        spokenNotifications: z.boolean().optional(),
        // COMPAT(checkoutForgeSetAutoMerge): added in v0.2.0-beta.1. Remove the
        // feature gate and checkoutGithubSetAutoMerge fallback after 2027-01-17
        // once the supported daemon floor is >= v0.2.0.
        checkoutForgeSetAutoMerge: z.boolean().optional(),
        // COMPAT(checkoutGithubSetAutoMerge): added in v0.1.75 and retained as
        // the fallback for checkoutForgeSetAutoMerge. Stop advertising and
        // consuming it after 2027-01-17 once supported floors are >= v0.2.0.
        checkoutGithubSetAutoMerge: z.boolean().optional(),
        // COMPAT(githubCheckDetails): added in v0.1.92 and retained as the
        // fallback for forgeCheckDetails. Stop advertising and consuming it
        // after 2027-01-17 once supported floors are >= v0.2.0.
        githubCheckDetails: z.boolean().optional(),
        // COMPAT(forgeCheckDetails): added in v0.2.0-beta.1. Remove the feature
        // gate and githubCheckDetails fallback after 2027-01-17 once the
        // supported daemon floor is >= v0.2.0.
        forgeCheckDetails: z.boolean().optional(),
        // COMPAT(ciRuns): added in v1.5.8, remove gate after 2027-09-19.
        ciRuns: z.boolean().optional(),
        // COMPAT(releaseStreams): added in v1.6.0, remove gate after 2027-10-01.
        releaseStreams: z.boolean().optional(),
        // COMPAT(forgeSearch): added in v0.2.0-beta.1. Remove the feature gate
        // and github_search fallback after 2027-01-17 once the supported daemon
        // floor is >= v0.2.0.
        forgeSearch: z.boolean().optional(),
        // COMPAT(daemonStatusRpc): added in v0.1.76, remove gate after 2026-11-18.
        daemonStatusRpc: z.boolean().optional(),
        // COMPAT(daemonConfigReload): added in v0.4.0, remove gate after 2027-02-14.
        daemonConfigReload: z.boolean().optional(),
        // COMPAT(relayConfig): added in v0.2.6, remove gate after 2027-01-31.
        relayConfig: z.boolean().optional(),
        // COMPAT(relayEndpointConfig): added in v0.6.20, remove gate after 2027-09-30.
        relayEndpointConfig: z.boolean().optional(),
        // COMPAT(pushTokenRevocation): added in v0.3.2, remove gate after 2027-02-10.
        pushTokenRevocation: z.boolean().optional(),
        // COMPAT(skillManagement): added in v0.4.0, remove gate after 2027-08-16.
        skillManagement: z.boolean().optional(),
        // COMPAT(terminalRestoreModes): added in v0.1.81, remove gate after 2026-11-23.
        "terminal-restore-modes": z.boolean().optional(),
        // COMPAT(terminalInputModeReplay): added in v0.2.6, remove gate after 2027-02-02.
        "terminal-input-mode-replay": z.boolean().optional(),
        // COMPAT(terminalSizeOwnership): added in v0.2.6, remove gate after 2027-02-02.
        "terminal-size-ownership": z.boolean().optional(),
        // COMPAT(rewind): added in v0.1.X, drop the gate when floor >= v0.1.X.
        rewind: z.boolean().optional(),
        // COMPAT(agentTimelinePromptIndex): added in v0.2.X, drop the gate when floor >= v0.2.X.
        agentTimelinePromptIndex: z.boolean().optional(),
        // COMPAT(agentTimelineSearch): added in v1.6.10, remove gate after 2027-10-26.
        agentTimelineSearch: z.boolean().optional(),
        // COMPAT(agentHistorySearch): added in v0.3.0, remove gate after 2027-02-07.
        agentHistorySearch: z.boolean().optional(),
        // COMPAT(checkoutRefresh): added in v0.1.86, remove gate after 2026-11-29.
        checkoutRefresh: z.boolean().optional(),
        // COMPAT(workspaceMultiplicity): added in v0.1.97, drop the gate when floor >= v0.1.97
        workspaceMultiplicity: z.boolean().optional(),
        // COMPAT(projectRemove): added in v0.1.97, drop the gate when floor >= v0.1.97.
        projectRemove: z.boolean().optional(),
        // COMPAT(projectDelete): added in v1.6.11, remove gate after 2027-11-20.
        // project.delete and project.delete.inspect are available; project.remove is the
        // old archive-style removal kept for older apps.
        projectDelete: z.boolean().optional(),
        // COMPAT(projectAdd): added in v0.1.97, drop the gate when floor >= v0.1.97.
        projectAdd: z.boolean().optional(),
        // COMPAT(projectImport): added in v0.7.0, remove after 2027-03-13 once daemon floor >= v0.7.0.
        projectImport: z.boolean().optional(),
        // COMPAT(worktreeRestore): added in v0.1.97, drop the gate when floor >= v0.1.97
        worktreeRestore: z.boolean().optional(),
        // COMPAT(workspaceRecovery): added in v0.1.105, remove after 2027-01-11 once daemon floor >= v0.1.105.
        workspaceRecovery: z.boolean().optional(),
        // COMPAT(workspaceFileEditing): added in v0.2.0, remove after 2027-01-18 once daemon floor >= v0.2.0.
        workspaceFileEditing: z.boolean().optional(),
        // COMPAT(providerUsageList): added in v0.1.98, drop the gate when daemon floor >= v0.1.98.
        providerUsageList: z.boolean().optional(),
        // COMPAT(providerUsageAccountScoped): added in v1.5.5, remove after 2027-09-17.
        // The daemon honours `provider` + `providerAccountId` on
        // `provider.usage.list.request`. Without it a client must not claim the
        // figures belong to a particular sign-in: older daemons always answer
        // for the provider's default config directory.
        providerUsageAccountScoped: z.boolean().optional(),
        // COMPAT(agentDetach): added in v0.1.98, remove gate after 2026-12-19 once daemon floor >= v0.1.98.
        agentDetach: z.boolean().optional(),
        // COMPAT(agentMarkUnread): added in v1.6.10. The daemon handles agent.mark_unread.request.
        agentMarkUnread: z.boolean().optional(),
        // COMPAT(agentThinkingUpdate): added in v0.2.4, remove gate after 2027-01-28.
        agentThinkingUpdate: z.boolean().optional(),
        // COMPAT(daemonDiagnostics): added in v0.1.100, remove gate after 2026-12-25 once daemon floor >= v0.1.100.
        daemonDiagnostics: z.boolean().optional(),
        // COMPAT(daemonSelfUpdate): added in v0.1.93, remove gate after 2026-12-13.
        daemonSelfUpdate: z.boolean().optional(),
        // COMPAT(daemonUpdateRuns): added in v0.1.14 (Frogg), remove gate after 2027-03-03.
        daemonUpdateRuns: z.boolean().optional(),
        // COMPAT(daemonUpdateProgressBytes): added in v1.5.11 (Frogg), remove gate after
        // 2027-09-20. Daemon reports download byte counts on daemon.update.run.progress.
        daemonUpdateProgressBytes: z.boolean().optional(),
        // COMPAT(betaChannelManagement): added in v1.6.5, remove gate after 2027-09-27.
        // daemon.beta_channel.* install/uninstall/status for the side-by-side beta daemon.
        betaChannelManagement: z.boolean().optional(),
        // COMPAT(daemonChannelControl): added in v1.6.7, remove gate after 2027-09-29.
        // daemon.beta_channel.start/stop and daemon.dev_daemon.* for the developer settings.
        daemonChannelControl: z.boolean().optional(),
        // COMPAT(webUiControl): added in v1.6.7, remove gate after 2027-09-29.
        // daemon.web_ui.* start/stop/configure the web client's own server.
        webUiControl: z.boolean().optional(),
        // COMPAT(devDaemonRebuild): added in v1.6.7, remove gate after 2027-09-29.
        // daemon.dev_daemon.rebuild and the rebuild fields on the development daemon status.
        devDaemonRebuild: z.boolean().optional(),
        // COMPAT(devDaemonPairingCode): added in v1.6.9, remove gate after 2027-09-30.
        // daemon.dev_daemon.create_pairing_code: mint a code on the development daemon.
        devDaemonPairingCode: z.boolean().optional(),
        // COMPAT(agentForkContext): added in v0.1.102, remove gate after 2026-12-28.
        agentForkContext: z.boolean().optional(),
        // COMPAT(agentForkContextCursor): added in v0.1.108, remove gate after 2027-01-14.
        agentForkContextCursor: z.boolean().optional(),
        // COMPAT(agentBranch): added in v1.6.10, remove gate after 2027-10-26.
        agentBranch: z.boolean().optional(),
        // COMPAT(agentBranchLaunch): added in v1.6.10, remove gate after 2027-11-10.
        // agent.branch.request takes title, modeId, labels, env and requireIdle.
        agentBranchLaunch: z.boolean().optional(),
        // COMPAT(agentCreateDetached): added in v1.6.10, remove gate after 2027-11-12.
        // create_agent_request.detached skips recording the caller as parent.
        agentCreateDetached: z.boolean().optional(),
        // COMPAT(agentGroups): added in v1.6.10, remove gate after 2027-11-12.
        // create_agent_request.group sets the frogg.agent-group label.
        agentGroups: z.boolean().optional(),
        // COMPAT(agentMessageSender): added in v1.6.10, remove gate after 2027-10-26.
        // send_agent_message_request.senderAgentId frames the message as that agent's.
        agentMessageSender: z.boolean().optional(),
        // COMPAT(agentMessageDelivery): added in v1.6.10, remove gate after 2027-12-03.
        // send_agent_message_request.whenSteerRefused, and messages steer by default.
        agentMessageDelivery: z.boolean().optional(),
        // COMPAT(agentDelete): added in v1.6.11, remove gate after 2027-11-10.
        agentDelete: z.boolean().optional(),
        // COMPAT(agentDeleteBranches): added in v1.6.11, remove gate after 2027-11-18.
        // agent.delete.inspect, and branch options on agent and session delete.
        agentDeleteBranches: z.boolean().optional(),
        // COMPAT(agentSessionData): added in v1.6.11, remove gate after 2027-11-17.
        // agent.data.list and agent.worktree.register/unregister.
        agentSessionData: z.boolean().optional(),
        // COMPAT(workspaceDelete): added in v1.6.11, remove gate after 2027-11-10.
        workspaceDelete: z.boolean().optional(),
        // COMPAT(workspaceArchiveInspect): added in v1.6.11, remove gate after 2027-11-20.
        workspaceArchiveInspect: z.boolean().optional(),
        // COMPAT(archivedChats): added in v1.6.15, remove gate after 2028-12-14.
        // archive.chats.search / get_transcript browse archived chats without unarchiving.
        archivedChats: z.boolean().optional(),
        // COMPAT(uploadDraftClaims): added in v1.6.11, remove gate after 2027-11-12.
        uploadDraftClaims: z.boolean().optional(),
        // COMPAT(providerSubagents): added in v0.1.107, remove gate after 2027-01-12.
        providerSubagents: z.boolean().optional(),
        // COMPAT(workspacePinning): added in v0.1.107, remove gate after 2027-01-12.
        workspacePinning: z.boolean().optional(),
        // COMPAT(hubRelationship): added in v0.1.X, drop the gate when floor >= v0.1.X.
        hubRelationship: z.boolean().optional(),
        // COMPAT(projectGithubClone): added in v0.1.108, remove gate after 2027-01-15.
        projectGithubClone: z.boolean().optional(),
        // COMPAT(workspaceGithubRepositorySearch): added in v0.1.108, remove gate after 2027-01-15.
        workspaceGithubRepositorySearch: z.boolean().optional(),
        // COMPAT(projectCreateDirectory): added in v0.1.108, remove gate after 2027-01-15.
        projectCreateDirectory: z.boolean().optional(),
        // COMPAT(projectCreateFolder): added in v1.6.10, remove after 2027-06-07.
        projectCreateFolder: z.boolean().optional(),
        // COMPAT(projectList): added in v0.2.4, drop the gate when floor >= v0.2.4.
        projectList: z.boolean().optional(),
        // COMPAT(commitsList): added in v0.1.110, remove gate after 2027-01-16.
        commitsList: z.boolean().optional(),
        // COMPAT(commitBaseClassification): added in v0.2.0, remove gate after 2027-01-23.
        commitBaseClassification: z.boolean().optional(),
        // COMPAT(providerRemoval): added in v0.1.105, drop the gate when floor >= v0.1.105.
        providerRemoval: z.boolean().optional(),
        // COMPAT(importSessionWorkspaceTarget): added in v0.1.110, remove gate after 2027-01-16.
        importSessionWorkspaceTarget: z.boolean().optional(),
        // COMPAT(forgeProviders): added in v0.2.0-beta.1. Drop the gate after
        // 2027-01-17 once the supported daemon floor is >= v0.2.0.
        // Daemon advertises pluggable non-GitHub forge support (the forge registry);
        // the client gates non-GitHub setup UI on it.
        forgeProviders: z.boolean().optional(),
        // COMPAT(selectiveAgentTimeline): added in v0.1.106, remove after 2027-01-12.
        selectiveAgentTimeline: z.boolean().optional(),
        // COMPAT(canonicalSubmittedPrompts): added in v0.2.6, remove gate after 2027-01-30.
        canonicalSubmittedPrompts: z.boolean().optional(),
        // COMPAT(agentTurnIdentity): accept peers that observed pre-release v0.2.6 through 2027-01-31.
        agentTurnIdentity: z.boolean().optional(),
        // COMPAT(stableProjectIdentity): added in v0.1.109, remove gate after 2027-01-15.
        stableProjectIdentity: z.boolean().optional(),
        // COMPAT(workspaceScriptManagement): added in v0.1.105, remove gate after 2027-01-10.
        workspaceScriptManagement: z.boolean().optional(),
        // COMPAT(projectCustomIcon): added in v0.2.0, remove after 2027-01-20.
        projectCustomIcon: z.boolean().optional(),
        // COMPAT(fsEntryOps): added in v0.3.0, remove gate after 2027-02-08.
        fsEntryOps: z.boolean().optional(),
        // COMPAT(fsEntryDuplicate): added in v0.3.0, remove gate after 2027-02-09.
        fsEntryDuplicate: z.boolean().optional(),
        // COMPAT(checkoutDiscardChanges): added in v0.3.0, remove gate after 2027-02-08.
        checkoutDiscardChanges: z.boolean().optional(),
        // COMPAT(agentConfigApply): added in v0.3.2, remove gate after 2027-02-11.
        agentConfigApply: z.boolean().optional(),
        // COMPAT(deviceAccess): added in v1.6.0, remove gate after 2027-09-22.
        // auth.device.*, auth.pairing_code.create, auth.pairing_request.*,
        // auth.settings.*, auth.password.set and the /api/setup + /api/auth/login
        // device-credential routes (device-access.ts).
        deviceAccess: z.boolean().optional(),
        // COMPAT(sessionPresence): added in v1.6.0, remove gate after 2027-09-22.
        // presence.report / presence.get / presence.update.
        sessionPresence: z.boolean().optional(),
        // COMPAT(connectedClients): added in v1.5.52, remove gate after 2027-09-26.
        // presence.list_connections and PresenceParticipant.clientKey.
        connectedClients: z.boolean().optional(),
        // COMPAT(chats): added in v1.5.57, remove gate after 2027-09-26.
        // workspace.create source kind "chat", WorkspaceDescriptor.chat and
        // server_info.chatProviders.
        chats: z.boolean().optional(),
        // COMPAT(securityPosture): added in v1.6.0, remove gate after 2027-09-24.
        // daemon.get_security_posture is available and owners receive
        // server_info.security.
        securityPosture: z.boolean().optional(),
        // COMPAT(securityAcknowledge): added in v1.5.36, remove gate after 2027-09-24.
        // daemon.set_security_finding_acknowledged is available.
        securityAcknowledge: z.boolean().optional(),
        // COMPAT(ciJobLogs): added in v1.5.37, remove gate after 2027-09-24.
        // checkout.ci.download_job_log is available.
        ciJobLogs: z.boolean().optional(),
        // COMPAT(ciLocalRuns): added in v1.6.10, remove gate after 2027-10-02.
        // checkout.ci.start_local_run, update_local_run and get_local_run_log are available,
        // list_runs reports the "local" provider and download_job_log accepts local jobs.
        ciLocalRuns: z.boolean().optional(),
        // COMPAT(hostResources): added in v1.6.0, remove gate after 2027-09-26.
        // daemon.host.get_metrics, daemon.storage.list and daemon.storage.clean are available.
        hostResources: z.boolean().optional(),
        // COMPAT(skillsManagement): added in v1.6.6, remove gate after 2027-09-27.
        // daemon.skills.list, daemon.skills.set_enabled and daemon.skills.get_content are available.
        skillsManagement: z.boolean().optional(),
        // COMPAT(storageAlerts): added in v1.6.11, remove gate after 2028-10-04.
        // `daemon.storage` config and the storage_alert status are available.
        storageAlerts: z.boolean().optional(),
      })
      .optional(),
    // COMPAT(securityPosture): added in v1.6.0. Present for owner connections
    // only; the findings a notification dot should reflect.
    security: SecurityPostureSchema.optional(),
    // COMPAT(deviceAccess): added in v1.6.0. The paired device this connection
    // authenticated as; absent for credential-less (loopback / trusted LAN) connections.
    device: z
      .object({
        id: z.string(),
        name: z.string(),
        role: z.enum(["owner", "operator", "viewer"]),
      })
      .optional(),
  })
  .passthrough()
  .transform((payload) => ({
    ...payload,
    hostname: payload.hostname ?? null,
    version: payload.version ?? null,
  }));

export const StatusMessageSchema = z.object({
  type: z.literal("status"),
  payload: z
    .object({
      status: z.string(),
    })
    .passthrough(), // Allow additional fields
});

export const PongMessageSchema = z.object({
  type: z.literal("pong"),
  payload: z.object({
    requestId: z.string(),
    clientSentAt: z.number().int().optional(),
    serverReceivedAt: z.number().int(),
    serverSentAt: z.number().int(),
  }),
});

export const RpcErrorMessageSchema = z.object({
  type: z.literal("rpc_error"),
  payload: z.object({
    requestId: z.string(),
    requestType: z.string().optional(),
    error: z.string(),
    code: z.string().optional(),
  }),
});

const AgentStatusWithRequestSchema = z.object({
  agentId: z.string(),
  requestId: z.string(),
});

const AgentStatusWithTimelineSchema = AgentStatusWithRequestSchema.extend({
  timelineSize: z.number().optional(),
});

export const AgentCreatedStatusPayloadSchema = z
  .object({
    status: z.literal("agent_created"),
    agent: AgentSnapshotPayloadSchema,
  })
  .extend(AgentStatusWithRequestSchema.shape);

export const AgentCreateFailedStatusPayloadSchema = z.object({
  status: z.literal("agent_create_failed"),
  requestId: z.string(),
  error: z.string(),
  errorCode: z.string().optional(),
});

export const AgentResumedStatusPayloadSchema = z
  .object({
    status: z.literal("agent_resumed"),
    agent: AgentSnapshotPayloadSchema,
  })
  .extend(AgentStatusWithTimelineSchema.shape);

export const AgentRefreshedStatusPayloadSchema = z
  .object({
    status: z.literal("agent_refreshed"),
  })
  .extend(AgentStatusWithTimelineSchema.shape);

export const RestartRequestedStatusPayloadSchema = z.object({
  status: z.literal("restart_requested"),
  clientId: z.string(),
  reason: z.string().optional(),
  requestId: z.string(),
});

export const ShutdownRequestedStatusPayloadSchema = z.object({
  status: z.literal("shutdown_requested"),
  clientId: z.string(),
  requestId: z.string(),
});

export const DaemonConfigChangedStatusPayloadSchema = z
  .object({
    status: z.literal("daemon_config_changed"),
    config: MutableDaemonConfigSchema,
  })
  .passthrough();

/**
 * Frogg-owned storage crossed into a new alert level. Broadcast on the level
 * change, not on every measurement, so a client can notify once per step.
 */
export const StorageAlertStatusPayloadSchema = z
  .object({
    status: z.literal("storage_alert"),
    alert: StorageAlertSchema,
    /** The level this replaces, so a client can tell a rise from a recovery. */
    previousLevel: StorageAlertLevelSchema,
  })
  .passthrough();

export const KnownStatusPayloadSchema = z.discriminatedUnion("status", [
  AgentCreatedStatusPayloadSchema,
  AgentCreateFailedStatusPayloadSchema,
  AgentResumedStatusPayloadSchema,
  AgentRefreshedStatusPayloadSchema,
  ShutdownRequestedStatusPayloadSchema,
  RestartRequestedStatusPayloadSchema,
  DaemonConfigChangedStatusPayloadSchema,
  StorageAlertStatusPayloadSchema,
]);

export type KnownStatusPayload = z.infer<typeof KnownStatusPayloadSchema>;

export const ArtifactMessageSchema = z.object({
  type: z.literal("artifact"),
  payload: z.object({
    type: z.enum(["markdown", "diff", "image", "code"]),
    id: z.string(),
    title: z.string(),
    content: z.string(),
    isBase64: z.boolean(),
  }),
});

export const ProjectCheckoutLiteNotGitPayloadSchema = z
  .object({
    cwd: z.string(),
    isGit: z.literal(false),
    currentBranch: z.null(),
    remoteUrl: z.null(),
    worktreeRoot: z.null().optional(),
    isFroggOwnedWorktree: z.literal(false),
    mainRepoRoot: z.null(),
  })
  .transform((value) => ({
    ...value,
    worktreeRoot: null,
  }));

export const ProjectCheckoutLiteGitNonFroggPayloadSchema = z
  .object({
    cwd: z.string(),
    isGit: z.literal(true),
    currentBranch: z.string().nullable(),
    remoteUrl: z.string().nullable(),
    worktreeRoot: z.string().optional(),
    isFroggOwnedWorktree: z.literal(false),
    mainRepoRoot: z.string().nullable().optional().default(null),
  })
  .transform((value) => ({
    ...value,
    worktreeRoot: value.worktreeRoot ?? value.cwd,
  }));

export const ProjectCheckoutLiteGitFroggPayloadSchema = z
  .object({
    cwd: z.string(),
    isGit: z.literal(true),
    currentBranch: z.string().nullable(),
    remoteUrl: z.string().nullable(),
    worktreeRoot: z.string().optional(),
    isFroggOwnedWorktree: z.literal(true),
    mainRepoRoot: z.string(),
  })
  .transform((value) => ({
    ...value,
    worktreeRoot: value.worktreeRoot ?? value.cwd,
  }));

export const ProjectCheckoutLitePayloadSchema = z.union([
  ProjectCheckoutLiteNotGitPayloadSchema,
  ProjectCheckoutLiteGitNonFroggPayloadSchema,
  ProjectCheckoutLiteGitFroggPayloadSchema,
]);

export const ProjectPlacementPayloadSchema = z.object({
  projectKey: z.string(),
  projectName: z.string(),
  workspaceName: z.string().nullable().optional(),
  checkout: ProjectCheckoutLitePayloadSchema,
});

export const WorkspaceScriptLifecycleSchema = z.enum(["running", "stopped"]);
export const WorkspaceScriptHealthSchema = z.enum(["healthy", "unhealthy"]);

export const WorkspaceScriptPayloadSchema = z.object({
  scriptName: z.string(),
  type: z.enum(["script", "service"]).optional().default("service"),
  hostname: z.string(),
  port: z.number().int().positive().nullable(),
  localProxyUrl: z.string().nullable().optional(),
  publicProxyUrl: z.string().nullable().optional(),
  proxyUrl: z.string().nullable().optional().default(null),
  lifecycle: WorkspaceScriptLifecycleSchema,
  health: WorkspaceScriptHealthSchema.nullable(),
  exitCode: z.number().nullable().optional().default(null),
  terminalId: z.string().nullable().optional().default(null),
});

const WorkspaceGitRuntimePayloadSchema = z
  .object({
    currentBranch: z.string().nullable().optional(),
    remoteUrl: z.string().nullable().optional(),
    isFroggOwnedWorktree: z.boolean().optional(),
    isDirty: z.boolean().nullable().optional(),
    aheadBehind: z
      .object({
        ahead: z.number(),
        behind: z.number(),
      })
      .nullable()
      .optional(),
    aheadOfOrigin: z.number().nullable().optional(),
    behindOfOrigin: z.number().nullable().optional(),
  })
  .optional()
  .nullable();

export const WorkspaceGitHubRuntimePayloadSchema = z
  .object({
    featuresEnabled: z.boolean().optional(),
    pullRequest: z
      .object({
        number: z.number().optional(),
        url: z.string(),
        title: z.string(),
        state: z.string(),
        baseRefName: z.string(),
        headRefName: z.string(),
        isMerged: z.boolean(),
        isDraft: z.boolean().optional(),
        mergeable: z.enum(["MERGEABLE", "CONFLICTING", "UNKNOWN"]).catch("UNKNOWN").optional(),
        checks: z
          .array(
            z.object({
              name: z.string(),
              status: z.enum(["success", "failure", "pending", "skipped", "cancelled"]),
              url: z.string().nullable(),
              workflow: z.string().optional(),
              duration: z.string().optional(),
              // Open so future forge-neutral refinements remain parse-compatible.
              traits: z.array(z.string()).optional(),
            }),
          )
          .optional(),
        checksStatus: z.enum(["none", "pending", "success", "failure"]).optional(),
        reviewDecision: z.enum(["approved", "changes_requested", "pending"]).nullable().optional(),
        repoOwner: z.string().optional(),
        repoName: z.string().optional(),
        github: z.unknown().optional(),
      })
      .nullable()
      .optional(),
    error: z
      .object({
        message: z.string(),
      })
      .nullable()
      .optional(),
    refreshedAt: z.string().nullable().optional(),
  })
  .optional()
  .nullable();

export const WorkspaceDescriptorPayloadSchema = z
  .object({
    id: z.string(),
    projectId: z.string(),
    projectDisplayName: z.string(),
    // COMPAT(projectCustomName): added in v0.1.76, drop the optional gate when floor >= v0.1.76.
    // When the user has renamed a project, projectDisplayName carries the resolved
    // value (customName) and projectCustomName mirrors the raw override so the
    // settings UI can prefill its input and offer a "reset" action.
    projectCustomName: z.string().nullable().optional(),
    // Identifies the project's stored custom icon; null means automatic.
    // COMPAT(projectCustomIcon): added in v0.2.0, remove after 2027-01-20.
    projectCustomIconRevision: z.string().nullable().optional(),
    projectRootPath: z.string(),
    workspaceDirectory: z.string().optional(),
    // COMPAT(worktreeSlug): added in v0.2.6, remove optional after 2027-01-31.
    // Present only for Frogg-owned worktrees; this is the basename of their root directory.
    worktreeSlug: z.string().optional(),
    projectKind: z.enum(["git", "non_git", "directory"]),
    // COMPAT(workspaces): keep legacy directory workspace kind parseable.
    workspaceKind: z.enum(["directory", "local_checkout", "checkout", "worktree"]),
    name: z.string(),
    // COMPAT(workspaceTitles): added in v0.1.97, drop the optional gate when floor >= v0.1.97.
    // When the user has titled a workspace, `name` carries the resolved value
    // (title) and `title` mirrors the raw override so the rename UI can prefill
    // its input and offer a "reset to branch name" action. Null means the name
    // is derived from the branch/directory.
    title: z.string().nullable().optional(),
    // COMPAT(workspacePinning): added in v0.1.107, remove optional after 2027-01-12.
    pinnedAt: z.string().nullable().optional(),
    // COMPAT(workspaceLabels): added in v0.5.0, remove optional after 2027-08-14.
    labels: z.array(z.string()).optional(),
    // COMPAT(chats): added in v1.5.57, remove optional after 2027-09-26.
    // A chat: a project-less conversation whose agents run read-only with no
    // skills or MCP servers. Clients list these apart from projects.
    chat: z.boolean().optional(),
    archivingAt: z.string().nullable().optional().default(null),
    status: WorkspaceStateBucketSchema,
    // Best-effort workspace status entry timestamp. Old daemons omit the
    // field; old clients treat missing and null equivalently. The transform
    // coerces a missing field to `null` so downstream code never has to
    // handle `undefined`.
    statusEnteredAt: z
      .string()
      .nullish()
      .transform((value) => value ?? null),
    activityAt: z.string().nullable(),
    // COMPAT(workspaceCreatedAt): added in v1.1.0, remove optional after 2027-03-14.
    // ISO time the workspace record was created, and the time its project record
    // was created. Old daemons omit both; gate on features.workspaceCreatedAt.
    createdAt: z.string().optional(),
    projectCreatedAt: z.string().optional(),
    diffStat: z
      .object({
        additions: z.number(),
        deletions: z.number(),
      })
      .nullable()
      .optional(),
    scripts: z.array(WorkspaceScriptPayloadSchema).default([]),
    gitRuntime: WorkspaceGitRuntimePayloadSchema,
    // COMPAT(githubRuntimeName): legacy wire-field name now carries
    // forge-neutral runtime data. Introduce and migrate to a neutral
    // forgeRuntime field before consumers stop using this name. Target cleanup
    // after 2027-01-17 once the supported client floor is >= v0.2.0.
    githubRuntime: WorkspaceGitHubRuntimePayloadSchema,
    // COMPAT(forge): added in v0.2.0-beta.1. Treat an absent forge as GitHub
    // until 2027-01-17; remove the consumer fallback once the supported daemon
    // floor is >= v0.2.0.
    forge: z.string().optional(),
    project: ProjectPlacementPayloadSchema.optional(),
    // COMPAT(directorySync): sequence of this latest directory projection.
    syncSeq: z.number().int().positive().optional(),
  })
  .transform((workspace) => ({
    ...workspace,
    workspaceDirectory: workspace.workspaceDirectory ?? workspace.projectRootPath,
  }));

export const AgentUpdateMessageSchema = z.object({
  type: z.literal("agent_update"),
  payload: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("upsert"),
      agent: AgentSnapshotPayloadSchema,
      project: ProjectPlacementPayloadSchema.nullable().optional(),
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
    z.object({
      kind: z.literal("remove"),
      agentId: z.string(),
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
  ]),
});

export const AgentStreamMessageSchema = z.object({
  type: z.literal("agent_stream"),
  payload: z.object({
    agentId: z.string(),
    event: AgentStreamEventPayloadSchema,
    timestamp: z.string(),
    // Present for timeline events. Maps 1:1 to canonical in-memory timeline rows.
    seq: z.number().int().nonnegative().optional(),
    epoch: z.string().optional(),
  }),
});

export const AgentStatusMessageSchema = z.object({
  type: z.literal("agent_status"),
  payload: z.object({
    agentId: z.string(),
    status: z.string(),
    info: AgentSnapshotPayloadSchema,
  }),
});

export const AgentListMessageSchema = z.object({
  type: z.literal("agent_list"),
  payload: z.object({
    agents: z.array(AgentSnapshotPayloadSchema),
  }),
});

export const AgentSearchMatchFieldSchema = z.enum(["workspace", "title", "branch", "project"]);

export const AgentSearchMatchSchema = z.object({
  field: AgentSearchMatchFieldSchema,
  ranges: z.array(
    z.object({
      start: z.number().int().nonnegative(),
      length: z.number().int().positive(),
    }),
  ),
});

export type AgentSearchMatch = z.infer<typeof AgentSearchMatchSchema>;

const AgentDirectoryResponseEntrySchema = z.object({
  agent: AgentSnapshotPayloadSchema,
  project: ProjectPlacementPayloadSchema,
  // Relevance of this entry to the request's `search`, lower being better.
  // Set only when the request carried a query; a client merging results from
  // several hosts needs it to interleave their separately ranked pages.
  searchScore: z.number().optional(),
  // Where the query matched, so the row can mark it. The ranker computes this
  // anyway; sending it keeps the client from re-deriving a second opinion that
  // could disagree with the ranking it is explaining.
  searchMatches: z.array(AgentSearchMatchSchema).optional(),
  // COMPAT(directorySync): sequence of this latest directory projection.
  syncSeq: z.number().int().positive().optional(),
});

const AgentDirectoryPageInfoSchema = z.object({
  nextCursor: z.string().nullable(),
  prevCursor: z.string().nullable(),
  hasMore: z.boolean(),
});

export const FetchAgentsResponseMessageSchema = z.object({
  type: z.literal("fetch_agents_response"),
  payload: z.object({
    requestId: z.string(),
    subscriptionId: z.string().nullable().optional(),
    entries: z.array(AgentDirectoryResponseEntrySchema),
    pageInfo: AgentDirectoryPageInfoSchema,
    sync: DirectorySyncMetadataSchema.optional(),
  }),
});

export const FetchAgentHistoryResponseMessageSchema = z.object({
  type: z.literal("fetch_agent_history_response"),
  payload: z.object({
    requestId: z.string(),
    entries: z.array(AgentDirectoryResponseEntrySchema),
    pageInfo: AgentDirectoryPageInfoSchema,
    // More sessions matched the request's `search` than the page could hold.
    // Distinct from `pageInfo.hasMore`, which promises a fetchable next page —
    // a ranked result set has none, and the way on is a narrower query.
    searchTruncated: z.boolean().optional(),
  }),
});

export const FetchRecentProviderSessionsResponseMessageSchema = z.object({
  type: z.literal("fetch_recent_provider_sessions_response"),
  payload: z.object({
    requestId: z.string(),
    entries: z.array(RecentProviderSessionDescriptorPayloadSchema),
    filteredAlreadyImportedCount: z.number().int().nonnegative().optional(),
  }),
});

// COMPAT(workspaceProjects): added in v0.1.97, drop the optional gate when floor >= v0.1.97.
// A project parent that has zero active workspaces. The sidebar renders the
// project row with a new-workspace child so projects persist after their last
// workspace is archived.
export const WorkspaceProjectDescriptorPayloadSchema = z.object({
  projectId: z.string(),
  // COMPAT(projectKey): added in v0.2.4 on 2026-07-28; remove optional after 2027-01-28.
  projectKey: z.string().optional(),
  projectDisplayName: z.string(),
  projectCustomName: z.string().nullable().optional(),
  // COMPAT(projectCustomIcon): added in v0.2.0, remove after 2027-01-20.
  projectCustomIconRevision: z.string().nullable().optional(),
  // Fingerprints the effective icon, including automatic discovery and the
  // absence of an icon. Clients may persist icon results against this value.
  // COMPAT(projectIconCache): added in v0.2.7, remove optional after 2027-02-12.
  projectIconRevision: z.string().optional(),
  projectRootPath: z.string(),
  projectKind: z.enum(["git", "non_git", "directory"]),
  // COMPAT(chats): added in v1.5.57, remove optional after 2027-09-26.
  // The project that holds every chat; clients keep it out of project lists.
  chats: z.boolean().optional(),
  // COMPAT(workspaceCreatedAt): added in v1.1.0, remove optional after 2027-03-14.
  // ISO time the project record was created.
  projectCreatedAt: z.string().optional(),
  // COMPAT(directorySync): sequence of this latest directory projection.
  syncSeq: z.number().int().positive().optional(),
});

export const FetchWorkspacesResponseMessageSchema = z.object({
  type: z.literal("fetch_workspaces_response"),
  payload: z.object({
    requestId: z.string(),
    subscriptionId: z.string().nullable().optional(),
    entries: z.array(WorkspaceDescriptorPayloadSchema),
    // COMPAT(workspaceProjects): added in v0.1.97, drop the optional gate when floor >= v0.1.97.
    // Project parents with no active workspaces. Old daemons omit it; old clients
    // ignore it. Only populated on the first page (no cursor).
    emptyProjects: z.array(WorkspaceProjectDescriptorPayloadSchema).optional().default([]),
    pageInfo: z.object({
      nextCursor: z.string().nullable(),
      prevCursor: z.string().nullable(),
      hasMore: z.boolean(),
    }),
    sync: DirectorySyncMetadataSchema.optional(),
  }),
});

export const WorkspaceUpdateMessageSchema = z.object({
  type: z.literal("workspace_update"),
  payload: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("upsert"),
      workspace: WorkspaceDescriptorPayloadSchema,
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
    z.object({
      kind: z.literal("remove"),
      id: z.string(),
      // COMPAT(workspaceProjects): added in v0.1.97, drop the optional gate when floor >= v0.1.97.
      // When archiving this workspace leaves its project with no active
      // workspaces, the daemon includes the project parent so the sidebar keeps
      // rendering it without waiting for a full re-hydration. Old daemons omit
      // it; old clients ignore it and surface the project on their next
      // workspace fetch instead.
      emptyProject: WorkspaceProjectDescriptorPayloadSchema.optional(),
      // Project removal is represented on the existing workspace update channel
      // so old clients can still parse the message and ignore the extra field.
      removedProjectId: z.string().optional(),
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
  ]),
});

const WorkspaceLabelSyncMetadataSchema = z.object({
  mode: z.enum(["snapshot", "changes"]),
  generation: z.string(),
  headSeq: z.number().int().nonnegative(),
  removals: z.array(z.object({ name: z.string(), seq: z.number().int().positive() })),
});
export const WorkspaceLabelListResponseSchema = z.object({
  type: z.literal("workspace.label.list.response"),
  payload: z.object({
    requestId: z.string(),
    labels: z.array(WorkspaceLabelDefinitionSchema),
    sync: WorkspaceLabelSyncMetadataSchema,
  }),
});
export const WorkspaceLabelUpdateSchema = z.object({
  type: z.literal("workspace.label.update"),
  payload: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("upsert"),
      label: WorkspaceLabelDefinitionSchema,
      previousName: z.string().optional(),
      generation: z.string(),
      seq: z.number().int().positive(),
    }),
    z.object({
      kind: z.literal("remove"),
      name: z.string(),
      generation: z.string(),
      seq: z.number().int().positive(),
    }),
  ]),
});
export const WorkspaceLabelAssignmentSetResponseSchema = z.object({
  type: z.literal("workspace.label.assignment.set.response"),
  payload: z.object({
    requestId: z.string(),
    label: WorkspaceLabelDefinitionSchema,
    workspaceLabels: z.array(z.string()),
  }),
});
export const WorkspaceLabelUpdateResponseSchema = z.object({
  type: z.literal("workspace.label.update.response"),
  payload: z.object({
    requestId: z.string(),
    label: WorkspaceLabelDefinitionSchema,
    affectedWorkspaceCount: z.number().int().nonnegative(),
  }),
});
export const WorkspaceLabelDeleteResponseSchema = z.object({
  type: z.literal("workspace.label.delete.response"),
  payload: z.object({
    requestId: z.string(),
    affectedWorkspaceCount: z.number().int().nonnegative(),
  }),
});
export const WorkspaceLabelDeleteInspectResponseSchema = z.object({
  type: z.literal("workspace.label.delete.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    affectedWorkspaceCount: z.number().int().nonnegative(),
  }),
});

export const ProjectUpdateMessageSchema = z.object({
  type: z.literal("project.update"),
  payload: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("upsert"),
      project: WorkspaceProjectDescriptorPayloadSchema,
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
    z.object({
      kind: z.literal("remove"),
      projectId: z.string(),
      generation: z.string().optional(),
      seq: z.number().int().positive().optional(),
    }),
  ]),
});

export const ProjectListResponseMessageSchema = z.object({
  type: z.literal("project.list.response"),
  payload: z.object({
    requestId: z.string(),
    projects: z.array(WorkspaceProjectDescriptorPayloadSchema),
    sync: DirectorySyncMetadataSchema.optional(),
  }),
});

export const ScriptStatusUpdateMessageSchema = z.object({
  type: z.literal("script_status_update"),
  payload: z.object({
    workspaceId: z.string(),
    scripts: z.array(WorkspaceScriptPayloadSchema),
  }),
});

export const WorkspaceSetupProgressMessageSchema = z.object({
  type: z.literal("workspace_setup_progress"),
  payload: z.object({
    workspaceId: z.string(),
    status: z.enum(["running", "completed", "failed"]),
    detail: WorktreeSetupDetailPayloadSchema,
    error: z.string().nullable(),
  }),
});

export const WorkspaceSetupSnapshotSchema = z.object({
  status: z.enum(["running", "completed", "failed"]),
  detail: WorktreeSetupDetailPayloadSchema,
  error: z.string().nullable(),
});

export const WorkspaceSetupStatusResponseMessageSchema = z.object({
  type: z.literal("workspace_setup_status_response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    snapshot: WorkspaceSetupSnapshotSchema.nullable(),
  }),
});

export const OpenProjectResponseMessageSchema = z.object({
  type: z.literal("open_project_response"),
  payload: z.object({
    requestId: z.string(),
    workspace: WorkspaceDescriptorPayloadSchema.nullable(),
    error: z.string().nullable(),
    // Unknown codes from newer daemons degrade to null; clients fall back to `error`.
    errorCode: z.enum(["directory_not_found"]).nullish().catch(null),
  }),
});

export const ProjectAddResponseSchema = z.object({
  type: z.literal("project.add.response"),
  payload: z.object({
    requestId: z.string(),
    project: WorkspaceProjectDescriptorPayloadSchema.nullable(),
    error: z.string().nullable(),
    errorCode: z.enum(["directory_not_found"]).nullish().catch(null),
  }),
});

export const ProjectCreateDirectoryErrorCodeSchema = z.enum([
  "invalid_name",
  "parent_directory_not_found",
  "directory_exists",
  "permission_denied",
  "registration_failed",
  "filesystem_error",
]);

export const ProjectCreateDirectoryResponseSchema = z.object({
  type: z.literal("project.create_directory.response"),
  payload: z.object({
    requestId: z.string(),
    directoryPath: z.string().nullable(),
    project: WorkspaceProjectDescriptorPayloadSchema.nullable(),
    error: z.string().nullable(),
    // Error codes are open-ended on the wire so older clients can still parse
    // responses after a newer daemon learns another failure reason.
    errorCode: z.string().nullable(),
  }),
});

export const WorkspaceGithubSearchRepositoriesResponseSchema = z.object({
  type: z.literal("workspace.github.search_repositories.response"),
  payload: z.discriminatedUnion("status", [
    z.object({
      status: z.literal("success"),
      requestId: z.string(),
      repositories: z.array(GithubRepositorySchema),
      available: z.literal(true),
      error: z.null(),
    }),
    z.object({
      status: z.literal("unavailable"),
      requestId: z.string(),
      repositories: z.array(GithubRepositorySchema),
      reason: z.literal("gh_missing"),
      available: z.literal(false),
      error: z.string(),
    }),
    z.object({
      status: z.literal("unauthenticated"),
      requestId: z.string(),
      repositories: z.array(GithubRepositorySchema),
      available: z.literal(false),
      error: z.string(),
    }),
    z.object({
      status: z.literal("error"),
      requestId: z.string(),
      repositories: z.array(GithubRepositorySchema),
      available: z.literal(true),
      error: z.string(),
    }),
  ]),
});

export const ProjectGithubCloneResponseSchema = z.object({
  type: z.literal("project.github.clone.response"),
  payload: z.object({
    requestId: z.string(),
    repo: z.string().trim().min(MIN_REPOSITORY_PATH_LENGTH),
    checkoutPath: z.string().nullable(),
    project: WorkspaceProjectDescriptorPayloadSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const StartWorkspaceScriptResponseMessageSchema = z.object({
  type: z.literal("start_workspace_script_response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    scriptName: z.string(),
    terminalId: z.string().nullable(),
    error: z.string().nullable(),
  }),
});

const WorkspaceScriptOperationPayloadSchema = z.object({
  requestId: z.string(),
  workspaceId: z.string(),
  scriptName: z.string().optional(),
  script: WorkspaceScriptPayloadSchema.nullable().optional(),
  scripts: z.array(WorkspaceScriptPayloadSchema).optional(),
  error: z.string().nullable(),
});

export const WorkspaceScriptListResponseMessageSchema = z.object({
  type: z.literal("workspace.script.list.response"),
  payload: WorkspaceScriptOperationPayloadSchema,
});

export const WorkspaceScriptStartResponseMessageSchema = z.object({
  type: z.literal("workspace.script.start.response"),
  payload: WorkspaceScriptOperationPayloadSchema,
});

export const WorkspaceScriptStopResponseMessageSchema = z.object({
  type: z.literal("workspace.script.stop.response"),
  payload: WorkspaceScriptOperationPayloadSchema,
});

// COMPAT(desktopEditorBridge): added in v0.1.88, remove after 2026-12-03 once old clients no longer parse daemon editor RPC responses.
export const LegacyListAvailableEditorsResponseMessageSchema = z.object({
  type: z.literal("list_available_editors_response"),
  payload: z.object({
    requestId: z.string(),
    editors: z.array(
      z.object({
        id: z.string().trim().min(1),
        label: z.string(),
      }),
    ),
    error: z.string().nullable(),
  }),
});

export const LegacyOpenInEditorResponseMessageSchema = z.object({
  type: z.literal("open_in_editor_response"),
  payload: z.object({
    requestId: z.string(),
    error: z.string().nullable(),
  }),
});

export const ArchiveWorkspaceResponseMessageSchema = z.object({
  type: z.literal("archive_workspace_response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    archivedAt: z.string().nullable(),
    error: z.string().nullable(),
    // COMPAT(workspaceArchiveInspect): added in v1.6.11. The Frogg-owned folder this archive
    // would have removed but kept — another active session uses it ("in_use"), or its teardown
    // or removal failed ("failed") — for the app to report, never only log.
    keptDirectory: z
      .object({
        path: z.string(),
        reason: z.string(),
        error: z.string().optional(),
      })
      .optional(),
  }),
});

const UploadsReleasedPayloadSchema = z.object({
  requestId: z.string(),
  // Uploads that lost their last claim and were deleted.
  releasedUploadIds: z.array(z.string()),
  error: z.string().nullable(),
});

export const UploadsDraftsSyncResponseSchema = z.object({
  type: z.literal("uploads.drafts.sync.response"),
  payload: UploadsReleasedPayloadSchema,
});

export const UploadsDraftsReleaseResponseSchema = z.object({
  type: z.literal("uploads.drafts.release.response"),
  payload: UploadsReleasedPayloadSchema,
});

export const UploadsAuditResponseSchema = z.object({
  type: z.literal("uploads.audit.response"),
  payload: z.object({
    requestId: z.string(),
    trackingSince: z.string().nullable(),
    // Why the reference record cannot be read; while set, nothing is deleted.
    unreadable: z.string().nullable(),
    devices: z.array(
      z.object({
        deviceKey: z.string(),
        label: z.string(),
        lastSeenAt: z.string(),
        // False for a client too old to report its drafts: its uploads stay until released.
        reportsDrafts: z.boolean(),
        // The device asking: its open drafts may still hold these files.
        isThisDevice: z.boolean().optional(),
        uploads: z.array(
          z.object({
            uploadId: z.string(),
            fileName: z.string().nullable(),
            size: z.number().int().nonnegative().nullable(),
          }),
        ),
      }),
    ),
    preTrackingUploadCount: z.number().int().nonnegative(),
    error: z.string().nullable(),
  }),
});

export const UploadsRebuildResponseSchema = z.object({
  type: z.literal("uploads.rebuild.response"),
  payload: z.object({
    requestId: z.string(),
    plan: z
      .object({
        // backfill: drafts are known, unused uploads can go. recovery: the record was
        // unreadable, so nothing is deleted this time.
        mode: z.enum(["backfill", "recovery"]),
        uploads: z.array(
          z.object({
            uploadId: z.string(),
            fileName: z.string().nullable(),
            size: z.number().int().nonnegative().nullable(),
            status: z.enum(["conversation", "draft", "unknown", "kept", "reclaimable"]),
            agentIds: z.array(z.string()),
            devices: z.array(z.string()),
          }),
        ),
        unauditable: z.array(
          z.object({
            agentId: z.string(),
            title: z.string().nullable(),
            provider: z.string(),
            reason: z.string(),
          }),
        ),
        scanErrors: z.array(z.string()),
        devicesNotReporting: z.array(z.object({ label: z.string(), lastSeenAt: z.string() })),
        trackingSince: z.string().nullable(),
      })
      .nullable(),
    applied: z.boolean(),
    deletedUploadIds: z.array(z.string()),
    error: z.string().nullable(),
  }),
});

export const UploadsReleaseDeviceResponseSchema = z.object({
  type: z.literal("uploads.release_device.response"),
  payload: UploadsReleasedPayloadSchema.extend({ deviceKey: z.string() }),
});

// COMPAT(archivedChats): added in v1.6.15, remove gate after 2028-12-14.
export const ArchivedChatSchema = z.object({
  workspaceId: z.string(),
  agentId: z.string(),
  title: z.string().nullable(),
  provider: z.string(),
  archivedAt: z.string(),
  createdAt: z.string(),
  branch: z.string().nullable(),
  workspaceTitle: z.string().nullable(),
  messageCount: z.number(),
  snippet: z.string().nullable(),
});
export type ArchivedChat = z.infer<typeof ArchivedChatSchema>;

export const ArchiveChatsSearchResponseSchema = z.object({
  type: z.literal("archive.chats.search.response"),
  payload: z.object({
    requestId: z.string(),
    chats: z.array(ArchivedChatSchema),
    error: z.string().nullable(),
  }),
});

export const ArchivedChatMessageSchema = z.object({
  role: z.enum(["user", "assistant"]),
  text: z.string(),
  timestamp: z.string(),
});
export type ArchivedChatMessage = z.infer<typeof ArchivedChatMessageSchema>;

export const ArchiveChatsGetTranscriptResponseSchema = z.object({
  type: z.literal("archive.chats.get_transcript.response"),
  payload: z.object({
    requestId: z.string(),
    chat: ArchivedChatSchema.nullable(),
    messages: z.array(ArchivedChatMessageSchema),
    error: z.string().nullable(),
  }),
});

// COMPAT(workspaceArchiveInspect): added in v1.6.11, remove gate after 2027-11-20.
export const WorkspaceArchiveInspectResponseSchema = z.object({
  type: z.literal("workspace.archive.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    // The Frogg-owned worktree folder this archive would remove, with the reasons removing it
    // loses work (wire values as WorktreeAtRisk.reasons; unknown ones shown generically; empty
    // when removal loses nothing). Null when the archive keeps everything on disk: no
    // Frogg-owned folder, it is already gone, or another active session still uses it.
    directory: z.object({ path: z.string(), reasons: z.array(z.string()) }).nullable(),
    error: z.string().nullable(),
  }),
});

export const WorkspaceDeleteInspectResponseSchema = z.object({
  type: z.literal("workspace.delete.inspect.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    // Every conversation in the workspace, archived ones included.
    conversationCount: z.number().int().nonnegative(),
    // Conversations whose provider has no delete; any at all blocks the workspace delete.
    undeletableAgents: z.array(
      z.object({
        agentId: z.string(),
        title: z.string().nullable(),
        provider: z.string(),
      }),
    ),
    // The worktree's branch, when deleting the workspace can also delete it. Null for
    // workspaces that are not a Frogg-owned worktree with a branch.
    branch: z
      .object({
        name: z.string(),
        // Commits reachable only from this branch, which deleting it would lose; null when
        // git could not count them.
        uniqueCommitCount: z.number().int().nonnegative().nullable(),
        // COMPAT(agentDeleteBranches): what else still uses the branch; when set it is not
        // offered, and the delete keeps it.
        usedBy: z.array(z.string()).optional(),
      })
      .nullable(),
    // COMPAT(agentDeleteBranches): branches the agents' removed worktrees have checked out,
    // offered by the same option as the session's own (deleteAgentBranches).
    agentBranches: z.array(DeletableBranchSchema).optional(),
    // COMPAT(agentDeleteBranches): the session's own Frogg worktree folder the delete removes,
    // null when it has none; and every registered worktree its agents made that the delete
    // removes or keeps.
    folder: z.string().nullable().optional(),
    // COMPAT(workspaceDeleteFolderRisks): added in v1.6.11, remove the client fallback after
    // 2027-11-20. The reasons removing `folder` loses work (wire values
    // as WorktreeAtRisk.reasons; empty when its removal loses nothing, as when the folder is
    // already gone or another session still uses it). Sent whenever `folder` is; a daemon that
    // does not say leaves the app to its own git state.
    folderRisks: z.array(z.string()).optional(),
    worktrees: z.array(WorktreeAtRiskSchema).optional(),
    keptWorktrees: z.array(KeptWorktreeSchema).optional(),
    // Attached files only the session's conversations hold, which the delete removes.
    uploadCount: z.number().int().nonnegative().optional(),
    // COMPAT(agentDeleteWorktrees): worktrees the conversations' agents made whose removal
    // would lose work; the delete removes them only with forceWorktrees.
    worktreesAtRisk: z.array(WorktreeAtRiskSchema).optional(),
    error: z.string().nullable(),
  }),
});

export const WorkspaceDeleteResponseSchema = z.object({
  type: z.literal("workspace.delete.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.string(),
    // Conversations deleted before the request finished or stopped.
    deletedAgentIds: z.array(z.string()),
    // The conversation whose delete failed; nothing after it ran.
    failedAgentId: z.string().nullable(),
    workspaceDeleted: z.boolean(),
    removedDirectory: z.boolean(),
    branchDeleted: z.boolean(),
    error: z.string().nullable(),
    // What the delete had to leave behind, for the user to acknowledge.
    gaps: z.array(z.string()).optional(),
    // COMPAT(agentDeleteWorktrees): set, with error, when the delete was refused and nothing
    // deleted because these worktrees hold work (they started to after the inspect, or
    // forceWorktrees was not sent).
    worktreesAtRisk: z.array(WorktreeAtRiskSchema).optional(),
  }),
});

export const FetchAgentResponseMessageSchema = z.object({
  type: z.literal("fetch_agent_response"),
  payload: z.object({
    requestId: z.string(),
    agent: AgentSnapshotPayloadSchema.nullable(),
    project: ProjectPlacementPayloadSchema.nullable().optional(),
    error: z.string().nullable(),
  }),
});

const AgentTimelineSeqRangeSchema = z.object({
  startSeq: z.number().int().nonnegative(),
  endSeq: z.number().int().nonnegative(),
});

export const AgentTimelineEntryPayloadSchema = z.object({
  provider: AgentProviderSchema,
  item: AgentTimelineItemPayloadSchema,
  turnId: z.string().optional(),
  timestamp: z.string(),
  seqStart: z.number().int().nonnegative(),
  seqEnd: z.number().int().nonnegative(),
  sourceSeqRanges: z.array(AgentTimelineSeqRangeSchema),
  collapsed: z.array(z.enum(["assistant_merge", "reasoning_merge", "tool_lifecycle", "identity"])),
});

export const FetchAgentTimelineResponseMessageSchema = z.object({
  type: z.literal("fetch_agent_timeline_response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    agent: AgentSnapshotPayloadSchema.nullable(),
    direction: z.enum(["tail", "before", "after"]),
    projection: z.enum(["projected", "canonical"]),
    epoch: z.string(),
    reset: z.boolean(),
    staleCursor: z.boolean(),
    gap: z.boolean(),
    window: z.object({
      minSeq: z.number().int().nonnegative(),
      maxSeq: z.number().int().nonnegative(),
      nextSeq: z.number().int().nonnegative(),
    }),
    startCursor: AgentTimelineCursorSchema.nullable(),
    endCursor: AgentTimelineCursorSchema.nullable(),
    hasOlder: z.boolean(),
    hasNewer: z.boolean(),
    mergeWindow: z.boolean().optional(),
    entries: z.array(AgentTimelineEntryPayloadSchema),
    error: z.string().nullable(),
  }),
});

export const AgentTimelineReplacementMessageSchema = z.object({
  type: z.literal("agent.timeline.replacement"),
  payload: z.object({
    agentId: z.string(),
    epoch: z.string(),
  }),
});

export const AgentTimelineListPromptsResponseMessageSchema = z.object({
  type: z.literal("agent.timeline.list_prompts.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    epoch: z.string(),
    prompts: z.array(
      z.object({
        seq: z.number().int().nonnegative(),
        timestamp: z.string(),
        preview: z.string(),
      }),
    ),
    error: z.string().nullable(),
  }),
});

export const AgentTimelineSearchResponseMessageSchema = z.object({
  type: z.literal("agent.timeline.search.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    epoch: z.string(),
    // One entry per projected timeline entry that contains the query, oldest first.
    // The app keys a merged entry by one seq inside [seqStart, seqEnd].
    matches: z.array(
      z.object({
        seqStart: z.number().int().nonnegative(),
        seqEnd: z.number().int().nonnegative(),
        occurrences: z.number().int().positive(),
      }),
    ),
    error: z.string().nullable(),
  }),
});

export const ProviderSubagentDescriptorPayloadSchema = z.object({
  id: z.string(),
  parentAgentId: z.string(),
  provider: AgentProviderSchema,
  title: z.string().nullable(),
  description: z.string().nullable(),
  status: z.enum(["running", "completed", "failed", "canceled"]),
  createdAt: z.string(),
  updatedAt: z.string(),
  toolCallId: z.string().nullable(),
  cwd: z.string().nullable().optional(),
  // Compact provider-owned context for the shared track. Providers choose what belongs here and
  // format it for display; clients must not parse provider-specific facts out of this string.
  subtitle: z.string().nullable().optional(),
  // The subagent this one runs underneath, when a provider nests its children. Claude's Workflow
  // tool owns a row of its own and fans out agents below it; those agents carry the Workflow row's
  // id here. Null, absent, or an id with no matching descriptor all mean "top level", so a client
  // never has to resolve a parent to draw a row.
  parentSubagentId: z.string().nullable().optional(),
});

export type ProviderSubagentDescriptorPayload = z.infer<
  typeof ProviderSubagentDescriptorPayloadSchema
>;

export const ProviderSubagentListResponseMessageSchema = z.object({
  type: z.literal("agent.provider_subagents.list.response"),
  payload: z.object({
    requestId: z.string(),
    parentAgentId: z.string(),
    subagents: z.array(ProviderSubagentDescriptorPayloadSchema),
    error: z.string().nullable(),
  }),
});

export const ProviderSubagentTimelineResponseMessageSchema = z.object({
  type: z.literal("agent.provider_subagents.timeline.get.response"),
  payload: z.object({
    requestId: z.string(),
    parentAgentId: z.string(),
    subagentId: z.string(),
    provider: AgentProviderSchema.nullable(),
    direction: z.enum(["tail", "before", "after"]),
    epoch: z.string(),
    reset: z.boolean(),
    staleCursor: z.boolean(),
    gap: z.boolean(),
    window: z.object({
      minSeq: z.number().int().nonnegative(),
      maxSeq: z.number().int().nonnegative(),
      nextSeq: z.number().int().nonnegative(),
    }),
    hasOlder: z.boolean(),
    hasNewer: z.boolean(),
    rows: z.array(
      z.object({
        item: AgentTimelineItemPayloadSchema,
        timestamp: z.string(),
        seq: z.number().int().nonnegative(),
      }),
    ),
    error: z.string().nullable(),
  }),
});

export const ProviderSubagentUpdateMessageSchema = z.object({
  type: z.literal("agent.provider_subagents.update"),
  payload: z.discriminatedUnion("kind", [
    z.object({
      kind: z.literal("upsert"),
      subagent: ProviderSubagentDescriptorPayloadSchema,
    }),
    z.object({
      kind: z.literal("timeline"),
      parentAgentId: z.string(),
      subagentId: z.string(),
      provider: AgentProviderSchema,
      item: AgentTimelineItemPayloadSchema,
      timestamp: z.string(),
      seq: z.number().int().nonnegative(),
      epoch: z.string(),
    }),
    z.object({
      kind: z.literal("remove"),
      parentAgentId: z.string(),
      subagentId: z.string(),
    }),
  ]),
});

export const SetAgentTimelineSubscriptionResponseMessageSchema = z.object({
  type: z.literal("agent.timeline.set_subscription.response"),
  payload: z.object({
    agentIds: z.array(z.string()),
    requestId: z.string(),
  }),
});

export const AgentAttentionRequiredMessageSchema = z.object({
  type: z.literal("agent_attention_required"),
  payload: z.object({
    agentId: z.string(),
    reason: z.enum(["finished", "error", "permission"]),
    timestamp: z.string(),
    shouldNotify: z.boolean(),
    notification: AgentAttentionNotificationSchema.optional(),
  }),
});

export const AgentForkContextResponseMessageSchema = z.object({
  type: z.literal("agent.fork_context.response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    attachment: TextAttachmentSchema.nullable(),
    itemCount: z.number().int().nonnegative(),
    boundaryMessageId: z.string().nullable(),
    boundaryCursor: AgentTimelineCursorSchema.nullable().optional(),
    error: z.string().nullable(),
  }),
});

export const CancelAgentResponseMessageSchema = z.object({
  type: z.literal("cancel_agent_response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    agent: AgentSnapshotPayloadSchema.nullable(),
    error: z.string().nullable().optional(),
  }),
});

export const ClearAgentAttentionResponseMessageSchema = z.object({
  type: z.literal("clear_agent_attention_response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string().or(z.array(z.string())),
    agents: z.array(AgentSnapshotPayloadSchema),
  }),
});

export const WorkspaceCreateResponseSchema = z.object({
  type: z.literal("workspace.create.response"),
  payload: z.object({
    workspace: WorkspaceDescriptorPayloadSchema.nullable(),
    setupTerminalId: z.string().nullable(),
    error: z.string().nullable(),
    errorCode: z.string().optional(),
    requestId: z.string(),
  }),
});

export const WorkspaceClearAttentionResponseSchema = z.object({
  type: z.literal("workspace.clear_attention.response"),
  payload: z.object({
    requestId: z.string(),
    workspaceId: z.union([z.string(), z.array(z.string())]),
    clearedAgentIds: z.array(z.string()),
    results: z.array(
      z.object({
        workspaceId: z.string(),
        clearedAgentIds: z.array(z.string()),
        success: z.boolean(),
        error: z.string().nullable(),
      }),
    ),
    success: z.boolean(),
    error: z.string().nullable(),
  }),
});

export const SendAgentMessageResponseMessageSchema = z.object({
  type: z.literal("send_agent_message_response"),
  payload: z.object({
    requestId: z.string(),
    agentId: z.string(),
    accepted: z.boolean(),
    error: z.string().nullable(),
    /** `steer_refused`: the turn could not take the message and `whenSteerRefused` was `reject`. */
    errorCode: z.enum(["steer_refused"]).optional(),
  }),
});

export const WaitForFinishResponseMessageSchema = z.object({
  type: z.literal("wait_for_finish_response"),
  payload: z.object({
    requestId: z.string(),
    status: z.enum(["idle", "error", "permission", "timeout"]),
    final: AgentSnapshotPayloadSchema.nullable(),
    error: z.string().nullable(),
    lastMessage: z.string().nullable(),
  }),
});

export const GetDaemonConfigResponseMessageSchema = z.object({
  type: z.literal("get_daemon_config_response"),
  payload: z
    .object({
      requestId: z.string(),
      config: MutableDaemonConfigSchema,
    })
    .passthrough(),
});

export const DaemonGetStatusResponseSchema = z.object({
  type: z.literal("daemon.get_status.response"),
  payload: z
    .object({
      requestId: z.string(),
      serverId: z.string(),
      version: z.string().nullable().optional(),
      pid: z.number(),
      nodePath: z.string(),
      startedAt: z.string().nullable().optional(),
      listen: z.string().nullable(),
      relay: z
        .object({
          enabled: z.boolean(),
          endpoint: z.string(),
          publicEndpoint: z.string(),
          useTls: z.boolean(),
          publicUseTls: z.boolean(),
        })
        .nullable()
        .optional(),
      providers: z.array(
        z.object({
          provider: z.string(),
          available: z.boolean(),
          error: z.string().nullable().optional(),
        }),
      ),
    })
    .passthrough(),
});

export const HostMetricsSchema = z.object({
  sampledAt: z.string(),
  hostname: z.string(),
  platform: z.string(),
  arch: z.string(),
  uptimeSeconds: z.number(),
  cpu: z.object({
    cores: z.number(),
    model: z.string().nullable(),
    /** 0-100 across all cores over the sample window. */
    usagePercent: z.number().nullable(),
    /** 1/5/15 minute load averages; null on Windows. */
    loadAverage: z.array(z.number()).nullable(),
  }),
  memory: z.object({
    totalBytes: z.number(),
    freeBytes: z.number(),
    usedBytes: z.number(),
  }),
  daemon: z.object({
    pid: z.number(),
    rssBytes: z.number(),
    heapUsedBytes: z.number(),
    /** 0-100 of one core; can exceed 100 on multi-threaded work. */
    cpuPercent: z.number().nullable(),
    uptimeSeconds: z.number(),
  }),
  /** Volume holding FROGG_HOME. */
  disk: z
    .object({
      path: z.string(),
      totalBytes: z.number(),
      freeBytes: z.number(),
      usedBytes: z.number(),
    })
    .nullable(),
});
export type HostMetrics = z.infer<typeof HostMetricsSchema>;

export const DaemonHostGetMetricsResponseSchema = z.object({
  type: z.literal("daemon.host.get_metrics.response"),
  payload: z.object({
    requestId: z.string(),
    metrics: HostMetricsSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const OwnedStorageCategorySchema = z.object({
  /** Stable id (logs, agents, projects, worktrees, agent_worktrees, provider_accounts, uploads, project_import_staging, tts_cache, models, daemon_versions, temp); unknown ids may appear. */
  id: z.string(),
  path: z.string().nullable(),
  exists: z.boolean(),
  bytes: z.number(),
  entryCount: z.number(),
  /** The walk hit its entry cap; bytes is a lower bound. */
  truncated: z.boolean(),
  cleanable: z.boolean(),
  /** What daemon.storage.clean would free now; null when not cleanable. */
  reclaimableBytes: z.number().nullable(),
});
export type OwnedStorageCategory = z.infer<typeof OwnedStorageCategorySchema>;

export const DaemonStorageListResponseSchema = z.object({
  type: z.literal("daemon.storage.list.response"),
  payload: z.object({
    requestId: z.string(),
    computedAt: z.string().nullable(),
    categories: z.array(OwnedStorageCategorySchema),
    // COMPAT(storageAlerts): added in v1.6.11; absent from an older daemon.
    alert: StorageAlertSchema.nullable().optional(),
    error: z.string().nullable(),
  }),
});

export const DaemonStorageCleanResponseSchema = z.object({
  type: z.literal("daemon.storage.clean.response"),
  payload: z.object({
    requestId: z.string(),
    categoryId: z.string(),
    bytesFreed: z.number(),
    removedCount: z.number(),
    error: z.string().nullable(),
  }),
});

export const SkillLocationSchema = z.object({
  /** built_in today; kept open so other sources can be added without a wire change. */
  scope: z.string(),
  path: z.string(),
  /** Providers that load this copy (claude, codex); unknown ids may appear. */
  providers: z.array(z.string()),
});
export type SkillLocation = z.infer<typeof SkillLocationSchema>;

export const SkillEntrySchema = z.object({
  /** Stable key for set_enabled/get_content: the skill's short name, e.g. `delegate`. */
  id: z.string(),
  name: z.string(),
  description: z.string(),
  enabled: z.boolean(),
  /** built_in today. */
  scope: z.string(),
  locations: z.array(SkillLocationSchema),
});
export type SkillEntry = z.infer<typeof SkillEntrySchema>;

export const DaemonSkillsListResponseSchema = z.object({
  type: z.literal("daemon.skills.list.response"),
  payload: z.object({
    requestId: z.string(),
    skills: z.array(SkillEntrySchema),
    error: z.string().nullable(),
  }),
});

export const DaemonSkillsSetEnabledResponseSchema = z.object({
  type: z.literal("daemon.skills.set_enabled.response"),
  payload: z.object({
    requestId: z.string(),
    skill: SkillEntrySchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const DaemonSkillsGetContentResponseSchema = z.object({
  type: z.literal("daemon.skills.get_content.response"),
  payload: z.object({
    requestId: z.string(),
    skillId: z.string(),
    content: z.string().nullable(),
    error: z.string().nullable(),
  }),
});

export const HubRelationshipStatusSchema = z.object({
  state: z.enum([
    "not_connected",
    "connecting",
    "connected",
    "reconnecting",
    "disconnecting",
    "revoked",
  ]),
  daemonId: z.string().nullable(),
  hubOrigin: z.string().nullable(),
  permissions: z.array(DaemonPermissionSchema),
  connectedAt: z.string().nullable(),
  lastError: z.string().nullable(),
});
export const HubManagementDaemonConnectResponseSchema = z.object({
  type: z.literal("hub.management.daemon.connect.response"),
  payload: z.object({
    requestId: z.string(),
    status: HubRelationshipStatusSchema,
  }),
});
export const HubManagementDaemonGetStatusResponseSchema = z.object({
  type: z.literal("hub.management.daemon.get_status.response"),
  payload: z.object({
    requestId: z.string(),
    status: HubRelationshipStatusSchema,
  }),
});
export const HubManagementDaemonDisconnectResponseSchema = z.object({
  type: z.literal("hub.management.daemon.disconnect.response"),
  payload: z.object({
    requestId: z.string(),
    status: HubRelationshipStatusSchema,
    warning: z.string().optional(),
  }),
});
export const HubManagementDaemonPermissionsUpdateResponseSchema = z.object({
  type: z.literal("hub.management.daemon.permissions.update.response"),
  payload: z.object({
    requestId: z.string(),
    status: HubRelationshipStatusSchema,
  }),
});

export const DaemonGetPairingOfferResponseSchema = z.object({
  type: z.literal("daemon.get_pairing_offer.response"),
  payload: z
    .object({
      requestId: z.string(),
      url: z.string(),
      qr: z.string().nullable().optional(),
      relayEnabled: z.boolean(),
    })
    .passthrough(),
});

export const DaemonGetSecurityPostureResponseSchema = z.object({
  type: z.literal("daemon.get_security_posture.response"),
  payload: z.object({
    requestId: z.string(),
    posture: SecurityPostureSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const DaemonSetSecurityFindingAcknowledgedResponseSchema = z.object({
  type: z.literal("daemon.set_security_finding_acknowledged.response"),
  payload: z.object({
    requestId: z.string(),
    posture: SecurityPostureSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const AuthDeviceSetRoleResponseSchema = z.object({
  type: z.literal("auth.device.set_role.response"),
  payload: z.object({
    requestId: z.string(),
    credentialId: z.string(),
    role: DeviceRoleSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const DaemonConfigReloadResponseSchema = z.object({
  type: z.literal("daemon.config.reload.response"),
  payload: z
    .object({
      requestId: z.string(),
      appliedPaths: z.array(z.string()),
      restartRequiredPaths: z.array(z.string()),
      overrideControlledPaths: z.array(z.string()),
    })
    .passthrough(),
});

/**
 * Phases a self-update run reports (`daemon.update.run.progress`). Kept as a
 * plain string on the wire so a later daemon can add phases without breaking
 * older apps; the list is the set a current daemon emits.
 */
export const DAEMON_UPDATE_RUN_PHASES = [
  "check",
  "download",
  "verify",
  "install",
  "restart",
  "health_check",
  "applied",
  "rolled_back",
  "failed",
] as const;
export type DaemonUpdateRunPhase = (typeof DAEMON_UPDATE_RUN_PHASES)[number];

export const DaemonUpdateRunSchema = z.object({
  runId: z.string(),
  from: z.string().nullable(),
  to: z.string(),
  phase: z.string(),
  message: z.string().nullable(),
  at: z.string(),
  // Byte counts for the download phase. Optional: daemons before the
  // daemonUpdateProgressBytes feature never send them, and phases other than
  // "download" have nothing to count.
  receivedBytes: z.number().optional(),
  totalBytes: z.number().nullable().optional(),
});
export type DaemonUpdateRun = z.infer<typeof DaemonUpdateRunSchema>;

/** `<install dir>/last-update.json` as written by the self-update supervisor. */
export const DaemonUpdateLastResultSchema = z.object({
  from: z.string().nullable(),
  to: z.string(),
  status: z.enum(["applied", "rolled_back", "failed"]),
  reason: z.string().nullable(),
  at: z.string(),
});
export type DaemonUpdateLastResult = z.infer<typeof DaemonUpdateLastResultSchema>;

export const DaemonUpdateCheckResponseSchema = z.object({
  type: z.literal("daemon.update.check.response"),
  payload: z.object({
    requestId: z.string(),
    updatable: z.boolean(),
    reason: z.string().nullable(),
    currentVersion: z.string(),
    channel: DaemonUpdateChannelSchema,
    latestVersion: z.string().nullable(),
    updateAvailable: z.boolean(),
    releaseUrl: z.string().nullable(),
    error: z.string().nullable(),
  }),
});
export type DaemonUpdateCheckResponse = z.infer<typeof DaemonUpdateCheckResponseSchema>;

export const DaemonUpdateStartResponseSchema = z.object({
  type: z.literal("daemon.update.start.response"),
  payload: z.object({
    requestId: z.string(),
    accepted: z.boolean(),
    runId: z.string().nullable(),
    targetVersion: z.string().nullable(),
    error: z.string().nullable(),
  }),
});
export type DaemonUpdateStartResponse = z.infer<typeof DaemonUpdateStartResponseSchema>;

export const DaemonUpdateGetStatusResponseSchema = z.object({
  type: z.literal("daemon.update.get_status.response"),
  payload: z.object({
    requestId: z.string(),
    updatable: z.boolean(),
    reason: z.string().nullable(),
    currentVersion: z.string(),
    installDir: z.string().nullable(),
    run: DaemonUpdateRunSchema.nullable(),
    lastResult: DaemonUpdateLastResultSchema.nullable(),
  }),
});
export type DaemonUpdateGetStatusResponse = z.infer<typeof DaemonUpdateGetStatusResponseSchema>;

// Broadcast to every session while a self-update run is in flight; not correlated.
export const DaemonUpdateRunProgressMessageSchema = z.object({
  type: z.literal("daemon.update.run.progress"),
  payload: DaemonUpdateRunSchema,
});
export type DaemonUpdateRunProgressMessage = z.infer<typeof DaemonUpdateRunProgressMessageSchema>;

/**
 * A beta channel install or uninstall run. `action` and `phase` stay plain
 * strings so a later daemon can add values without breaking older apps.
 * Current actions: install, uninstall. Current phases: resolve, download,
 * verify, install, uninstall, done, failed.
 */
export const DaemonBetaChannelRunSchema = z.object({
  runId: z.string(),
  action: z.string(),
  targetVersion: z.string().nullable(),
  phase: z.string(),
  message: z.string().nullable(),
  startedAt: z.string(),
  at: z.string(),
});
export type DaemonBetaChannelRun = z.infer<typeof DaemonBetaChannelRunSchema>;

export const DaemonBetaChannelStatusSchema = z.object({
  /** Install/uninstall can run on this host; `reason` says why not when false. */
  supported: z.boolean(),
  reason: z.string().nullable(),
  /** This daemon is itself the beta build. */
  selfIsBeta: z.boolean(),
  platform: z.string(),
  installed: z.boolean(),
  installedVersion: z.string().nullable(),
  installDir: z.string().nullable(),
  running: z.boolean(),
  runningVersion: z.string().nullable(),
  port: z.number(),
  /** Port of the beta's web client, and whether it answers on any of this host's addresses. */
  webPort: z.number().optional(),
  webRunning: z.boolean().optional(),
  serviceName: z.string(),
  cliName: z.string(),
  homeDir: z.string(),
  /** Newest published beta release; null when the lookup failed (`latestError`). */
  latestVersion: z.string().nullable(),
  latestReleaseUrl: z.string().nullable(),
  latestPublishedAt: z.string().nullable(),
  latestError: z.string().nullable(),
  run: DaemonBetaChannelRunSchema.nullable(),
});
export type DaemonBetaChannelStatus = z.infer<typeof DaemonBetaChannelStatusSchema>;

export const DaemonBetaChannelGetStatusResponseSchema = z.object({
  type: z.literal("daemon.beta_channel.get_status.response"),
  payload: DaemonBetaChannelStatusSchema.extend({
    requestId: z.string(),
    error: z.string().nullable(),
  }),
});
export type DaemonBetaChannelGetStatusResponse = z.infer<
  typeof DaemonBetaChannelGetStatusResponseSchema
>;

const DaemonBetaChannelRunStartPayloadSchema = z.object({
  requestId: z.string(),
  accepted: z.boolean(),
  runId: z.string().nullable(),
  targetVersion: z.string().nullable(),
  error: z.string().nullable(),
});

export const DaemonBetaChannelInstallResponseSchema = z.object({
  type: z.literal("daemon.beta_channel.install.response"),
  payload: DaemonBetaChannelRunStartPayloadSchema,
});
export type DaemonBetaChannelInstallResponse = z.infer<
  typeof DaemonBetaChannelInstallResponseSchema
>;

export const DaemonBetaChannelUninstallResponseSchema = z.object({
  type: z.literal("daemon.beta_channel.uninstall.response"),
  payload: DaemonBetaChannelRunStartPayloadSchema,
});
export type DaemonBetaChannelUninstallResponse = z.infer<
  typeof DaemonBetaChannelUninstallResponseSchema
>;

const DaemonControlResultPayloadSchema = z.object({
  requestId: z.string(),
  error: z.string().nullable(),
});

export const DaemonBetaChannelStartResponseSchema = z.object({
  type: z.literal("daemon.beta_channel.start.response"),
  payload: DaemonControlResultPayloadSchema,
});
export type DaemonBetaChannelStartResponse = z.infer<typeof DaemonBetaChannelStartResponseSchema>;

export const DaemonBetaChannelStopResponseSchema = z.object({
  type: z.literal("daemon.beta_channel.stop.response"),
  payload: DaemonControlResultPayloadSchema,
});
export type DaemonBetaChannelStopResponse = z.infer<typeof DaemonBetaChannelStopResponseSchema>;

export const DaemonDevDaemonCheckoutSchema = z.object({
  cwd: z.string(),
  /** Workspace title or folder name. */
  name: z.string(),
  branch: z.string().nullable(),
  /**
   * Whether `dev:live` can start there: `needs_deps` when tsx does not resolve (run `npm ci`),
   * `noexec` when the checkout sits on a noexec mount and never can. Absent from older daemons.
   */
  readiness: z.enum(["ready", "needs_deps", "noexec"]).optional(),
});
export type DaemonDevDaemonCheckout = z.infer<typeof DaemonDevDaemonCheckoutSchema>;

/** One running dev build. Ports are null until its launcher reports them. */
export const DaemonDevBuildSchema = z.object({
  cwd: z.string(),
  name: z.string(),
  branch: z.string().nullable(),
  startedAt: z.string().nullable(),
  daemonPort: z.number().nullable(),
  webPort: z.number().nullable(),
  logPath: z.string().nullable(),
  /** Its daemon and web app answer on their ports. */
  ready: z.boolean(),
  webReady: z.boolean(),
  /** Why the daemon or web app is out of date and needs a rebuild; empty when current. */
  daemonStale: z.array(z.string()),
  webStale: z.array(z.string()),
  /** A rebuild in progress: "daemon" or "web". */
  busy: z.string().nullable(),
  lastError: z.string().nullable(),
  behindMain: z.number().nullable(),
  canRebuild: z.boolean(),
});
export type DaemonDevBuild = z.infer<typeof DaemonDevBuildSchema>;

/**
 * The top-level single-build fields describe one dev build (the answering daemon's own, else the
 * first) for clients older than `instances`.
 */
export const DaemonDevDaemonStatusSchema = z.object({
  /** A development daemon can be launched here; `reason` says why not when false. */
  supported: z.boolean(),
  reason: z.string().nullable(),
  /** Launched and its process is still alive. */
  running: z.boolean(),
  /** Its daemon answers on `daemonPort`. */
  ready: z.boolean(),
  cwd: z.string().nullable(),
  branch: z.string().nullable(),
  startedAt: z.string().nullable(),
  daemonPort: z.number(),
  /** Port of its web app; open it at the host's address. */
  webPort: z.number(),
  logPath: z.string().nullable(),
  /** Source checkouts of this repo among the host's workspaces. */
  checkouts: z.array(DaemonDevDaemonCheckoutSchema),
  /** Its web app answers on `webPort`. */
  webReady: z.boolean().optional(),
  /** Why the daemon or web app is out of date and needs a rebuild; empty when current. */
  daemonStale: z.array(z.string()).optional(),
  webStale: z.array(z.string()).optional(),
  /** A rebuild in progress: "daemon" or "web". */
  busy: z.string().nullable().optional(),
  /** Why the last rebuild failed. */
  lastError: z.string().nullable().optional(),
  /** Commits on origin/main the checkout does not have. */
  behindMain: z.number().nullable().optional(),
  /** This daemon is the development daemon: it can rebuild itself, not start or stop. */
  isSelf: z.boolean().optional(),
  /** Its launcher accepts rebuild requests. */
  canRebuild: z.boolean().optional(),
  /** COMPAT(devBuilds): added in v1.6.10. Every running dev build, one per checkout. */
  instances: z.array(DaemonDevBuildSchema).optional(),
  /** The checkout the answering daemon is the dev build of, when it is one. */
  selfCwd: z.string().nullable().optional(),
});
export type DaemonDevDaemonStatus = z.infer<typeof DaemonDevDaemonStatusSchema>;

export const DaemonDevDaemonGetStatusResponseSchema = z.object({
  type: z.literal("daemon.dev_daemon.get_status.response"),
  payload: DaemonDevDaemonStatusSchema.extend({
    requestId: z.string(),
    error: z.string().nullable(),
  }),
});
export type DaemonDevDaemonGetStatusResponse = z.infer<
  typeof DaemonDevDaemonGetStatusResponseSchema
>;

export const DaemonDevDaemonStartResponseSchema = z.object({
  type: z.literal("daemon.dev_daemon.start.response"),
  payload: DaemonControlResultPayloadSchema,
});
export type DaemonDevDaemonStartResponse = z.infer<typeof DaemonDevDaemonStartResponseSchema>;

export const DaemonDevDaemonStopResponseSchema = z.object({
  type: z.literal("daemon.dev_daemon.stop.response"),
  payload: DaemonControlResultPayloadSchema,
});
export type DaemonDevDaemonStopResponse = z.infer<typeof DaemonDevDaemonStopResponseSchema>;

export const DaemonDevDaemonRebuildResponseSchema = z.object({
  type: z.literal("daemon.dev_daemon.rebuild.response"),
  payload: DaemonControlResultPayloadSchema,
});
export type DaemonDevDaemonRebuildResponse = z.infer<typeof DaemonDevDaemonRebuildResponseSchema>;

export const DaemonDevDaemonCreatePairingCodeResponseSchema = z.object({
  type: z.literal("daemon.dev_daemon.create_pairing_code.response"),
  payload: z.object({
    requestId: z.string(),
    /** A single-use owner code for the development daemon; null with `error`. */
    code: z.string().nullable(),
    fingerprint: z.string().nullable(),
    serverId: z.string().nullable(),
    role: DeviceRoleSchema.nullable(),
    error: z.string().nullable(),
  }),
});
export type DaemonDevDaemonCreatePairingCodeResponse = z.infer<
  typeof DaemonDevDaemonCreatePairingCodeResponseSchema
>;

export const DaemonWebUiInterfaceSchema = z.object({
  address: z.string(),
  /** Interface name; "loopback" and "all" for 127.0.0.1 and 0.0.0.0. */
  name: z.string(),
});
export type DaemonWebUiInterface = z.infer<typeof DaemonWebUiInterfaceSchema>;

export const DaemonWebUiStatusSchema = z.object({
  /** This daemon has a web client build to serve. */
  available: z.boolean(),
  running: z.boolean(),
  /** Bound interface while running, else the configured one. */
  host: z.string(),
  port: z.number(),
  startOnLaunch: z.boolean(),
  /** Start-on-launch is set by the daemon's environment or command line. */
  startOnLaunchPinned: z.boolean(),
  interfaces: z.array(DaemonWebUiInterfaceSchema),
  /** Why the last start failed, if it did. */
  lastError: z.string().nullable(),
});
export type DaemonWebUiStatus = z.infer<typeof DaemonWebUiStatusSchema>;

const DaemonWebUiStatusPayloadSchema = DaemonWebUiStatusSchema.extend({
  requestId: z.string(),
  error: z.string().nullable(),
});

export const DaemonWebUiGetStatusResponseSchema = z.object({
  type: z.literal("daemon.web_ui.get_status.response"),
  payload: DaemonWebUiStatusPayloadSchema,
});
export type DaemonWebUiGetStatusResponse = z.infer<typeof DaemonWebUiGetStatusResponseSchema>;

// Every web client action answers with the resulting status, and the action's error if any.
export const DaemonWebUiUpdateResponseSchema = z.object({
  type: z.literal("daemon.web_ui.update.response"),
  payload: DaemonWebUiStatusPayloadSchema,
});
export type DaemonWebUiUpdateResponse = z.infer<typeof DaemonWebUiUpdateResponseSchema>;

export const DaemonWebUiStartResponseSchema = z.object({
  type: z.literal("daemon.web_ui.start.response"),
  payload: DaemonWebUiStatusPayloadSchema,
});
export type DaemonWebUiStartResponse = z.infer<typeof DaemonWebUiStartResponseSchema>;

export const DaemonWebUiStopResponseSchema = z.object({
  type: z.literal("daemon.web_ui.stop.response"),
  payload: DaemonWebUiStatusPayloadSchema,
});
export type DaemonWebUiStopResponse = z.infer<typeof DaemonWebUiStopResponseSchema>;

// Broadcast to every owner session while a beta channel run is in flight; not correlated.
export const DaemonBetaChannelRunProgressMessageSchema = z.object({
  type: z.literal("daemon.beta_channel.run.progress"),
  payload: z.object({
    run: DaemonBetaChannelRunSchema,
    /** One line of installer output, when this event carries one. */
    logLine: z.string().optional(),
  }),
});
export type DaemonBetaChannelRunProgressMessage = z.infer<
  typeof DaemonBetaChannelRunProgressMessageSchema
>;

// Final event of a beta channel run.
export const DaemonBetaChannelRunCompletedMessageSchema = z.object({
  type: z.literal("daemon.beta_channel.run.completed"),
  payload: z.object({
    runId: z.string(),
    action: z.string(),
    status: z.enum(["succeeded", "failed"]),
    /** Installed beta version after an install; null after uninstall or failure. */
    version: z.string().nullable(),
    error: z.string().nullable(),
    at: z.string(),
  }),
});
export type DaemonBetaChannelRunCompletedMessage = z.infer<
  typeof DaemonBetaChannelRunCompletedMessageSchema
>;

export const DiagnosticsResponseSchema = z.object({
  type: z.literal("diagnostics.response"),
  payload: z
    .object({
      requestId: z.string(),
      diagnostic: z.string(),
    })
    .passthrough(),
});

export const SetDaemonConfigResponseMessageSchema = z.object({
  type: z.literal("set_daemon_config_response"),
  payload: z
    .object({
      requestId: z.string(),
      config: MutableDaemonConfigSchema,
    })
    .passthrough(),
});

export const ReadProjectConfigResponseMessageSchema = z.object({
  type: z.literal("read_project_config_response"),
  // zod-aot 0.2.0 miscompiles boolean discriminators as string options
  // (`"true"`/`"false"`), so keep this sequential until upstream fixes it.
  payload: z.union([
    z.object({
      requestId: z.string(),
      repoRoot: z.string(),
      ok: z.literal(true),
      config: FroggConfigRawSchema.nullable(),
      revision: FroggConfigRevisionSchema.nullable(),
      hasUncommittedWorktreeSetupChanges: z.boolean().optional(),
    }),
    z.object({
      requestId: z.string(),
      repoRoot: z.string(),
      ok: z.literal(false),
      error: ProjectConfigRpcErrorSchema,
    }),
  ]),
});

export const WriteProjectConfigResponseMessageSchema = z.object({
  type: z.literal("write_project_config_response"),
  // zod-aot 0.2.0 miscompiles boolean discriminators as string options
  // (`"true"`/`"false"`), so keep this sequential until upstream fixes it.
  payload: z.union([
    z.object({
      requestId: z.string(),
      repoRoot: z.string(),
      ok: z.literal(true),
      config: FroggConfigRawSchema,
      revision: FroggConfigRevisionSchema,
      hasUncommittedWorktreeSetupChanges: z.boolean().optional(),
    }),
    z.object({
      requestId: z.string(),
      repoRoot: z.string(),
      ok: z.literal(false),
      error: ProjectConfigRpcErrorSchema,
    }),
  ]),
});

export const AgentPermissionRequestMessageSchema = z.object({
  type: z.literal("agent_permission_request"),
  payload: z.object({
    agentId: z.string(),
    request: AgentPermissionRequestPayloadSchema,
  }),
});

export const AgentPermissionResolvedMessageSchema = z.object({
  type: z.literal("agent_permission_resolved"),
  payload: z.object({
    agentId: z.string(),
    requestId: z.string(),
    resolution: AgentPermissionResponseSchema,
  }),
});

export const AgentDeletedMessageSchema = z.object({
  type: z.literal("agent_deleted"),
  payload: z.object({
    agentId: z.string(),
    requestId: z.string(),
  }),
});

export const AgentArchivedMessageSchema = z.object({
  type: z.literal("agent_archived"),
  payload: z.object({
    agentId: z.string(),
    archivedAt: z.string(),
    requestId: z.string(),
  }),
});

const CloseItemsAgentResultSchema = z.object({
  agentId: z.string(),
  archivedAt: z.string(),
});

const CloseItemsTerminalResultSchema = z.object({
  terminalId: z.string(),
  success: z.boolean(),
});

export const CloseItemsResponseSchema = z.object({
  type: z.literal("close_items_response"),
  payload: z.object({
    agents: z.array(CloseItemsAgentResultSchema),
    terminals: z.array(CloseItemsTerminalResultSchema),
    requestId: z.string(),
  }),
});

const AheadBehindSchema = z.object({
  ahead: z.number(),
  behind: z.number(),
});

const CheckoutStatusCommonSchema = z.object({
  cwd: z.string(),
  error: CheckoutErrorSchema.nullable(),
  requestId: z.string(),
  // The full ref currentBranch tracks, as git resolves `<branch>@{upstream}`:
  // "refs/remotes/origin/main", "refs/remotes/upstream/main" on a fork, or a
  // "refs/heads/..." ref for a branch tracking a local branch. Null when there is no
  // upstream. Clients use it verbatim — the remote is not necessarily origin and the
  // upstream branch name is not necessarily currentBranch, so composing one is wrong.
  // aheadOfOrigin/behindOfOrigin are measured against exactly this ref.
  upstreamRef: z.string().nullable().optional(),
});

const CheckoutStatusNotGitSchema = CheckoutStatusCommonSchema.extend({
  isGit: z.literal(false),
  isFroggOwnedWorktree: z.literal(false),
  repoRoot: z.null(),
  currentBranch: z.null(),
  isDirty: z.null(),
  baseRef: z.null(),
  aheadBehind: z.null(),
  aheadOfOrigin: z.null(),
  behindOfOrigin: z.null(),
  hasRemote: z.boolean(),
  remoteUrl: z.null(),
});

const CheckoutStatusGitNonFroggSchema = CheckoutStatusCommonSchema.extend({
  isGit: z.literal(true),
  isFroggOwnedWorktree: z.literal(false),
  repoRoot: z.string(),
  mainRepoRoot: z.string().nullable().optional().default(null),
  currentBranch: z.string().nullable(),
  isDirty: z.boolean(),
  baseRef: z.string().nullable(),
  aheadBehind: AheadBehindSchema.nullable(),
  aheadOfOrigin: z.number().nullable(),
  behindOfOrigin: z.number().nullable(),
  hasRemote: z.boolean(),
  remoteUrl: z.string().nullable(),
});

const CheckoutStatusGitFroggSchema = CheckoutStatusCommonSchema.extend({
  isGit: z.literal(true),
  isFroggOwnedWorktree: z.literal(true),
  repoRoot: z.string(),
  mainRepoRoot: z.string(),
  currentBranch: z.string().nullable(),
  isDirty: z.boolean(),
  baseRef: z.string(),
  aheadBehind: AheadBehindSchema.nullable(),
  aheadOfOrigin: z.number().nullable(),
  behindOfOrigin: z.number().nullable(),
  hasRemote: z.boolean(),
  remoteUrl: z.string().nullable(),
});

export const CheckoutStatusResponseSchema = z.object({
  type: z.literal("checkout_status_response"),
  payload: z.union([
    CheckoutStatusNotGitSchema,
    CheckoutStatusGitNonFroggSchema,
    CheckoutStatusGitFroggSchema,
  ]),
});

const CheckoutPrGithubAutoMergeRequestSchema = z
  .object({
    enabledAt: z.string().nullable().optional().default(null),
    mergeMethod: z.string().nullable().optional().default(null),
    enabledBy: z.string().nullable().optional().default(null),
  })
  .nullable()
  .optional()
  .default(null);

const CheckoutPrGithubRepositoryPolicySchema = z
  .object({
    autoMergeAllowed: z.boolean().optional().default(false),
    mergeCommitAllowed: z.boolean().optional().default(false),
    squashMergeAllowed: z.boolean().optional().default(false),
    rebaseMergeAllowed: z.boolean().optional().default(false),
    viewerDefaultMergeMethod: z.string().nullable().optional().default(null),
  })
  .optional()
  .default({
    autoMergeAllowed: false,
    mergeCommitAllowed: false,
    squashMergeAllowed: false,
    rebaseMergeAllowed: false,
    viewerDefaultMergeMethod: null,
  });

const CheckoutPrGithubStatusObjectSchema = z.object({
  mergeStateStatus: z.string().nullable().optional().default(null),
  autoMergeRequest: CheckoutPrGithubAutoMergeRequestSchema,
  viewerCanEnableAutoMerge: z.boolean().optional().default(false),
  viewerCanDisableAutoMerge: z.boolean().optional().default(false),
  viewerCanMergeAsAdmin: z.boolean().optional().default(false),
  viewerCanUpdateBranch: z.boolean().optional().default(false),
  repository: CheckoutPrGithubRepositoryPolicySchema,
  isMergeQueueEnabled: z.boolean().optional().default(false),
  isInMergeQueue: z.boolean().optional().default(false),
});

const CheckoutPrGithubStatusSchema = CheckoutPrGithubStatusObjectSchema.optional();

// The open facts envelope for forge-specific PR facts. Permanent — non-GitHub
// forges deliver their native facts through it. The transitional piece is the
// `github` mirror above, which stays populated for clients predating this
// envelope; see COMPAT(forgeSpecific) in status-projection.ts for the shim.
//
// NOTE: `forgeSpecific.forge` is a FACTS-FAMILY tag, not the workspace brand id.
// The whole Gitea family (gitea, forgejo, codeberg) emits `forge: "gitea"` here
// because they share one facts shape, while the top-level `forge` above carries
// the specific brand. Validation of family-specific payloads happens at runtime
// in the consumer that knows that forge family.
const CheckoutPrForgeSpecificSchema = z.unknown().optional();

export const CheckoutPrStatusSchema = z.object({
  // COMPAT(forge): added in v0.2.0-beta.1. Remove the GitHub default after
  // 2027-01-17 once the supported daemon floor is >= v0.2.0.
  forge: z.string().optional().default("github"),
  projectPath: z.string().optional(),
  number: z.number().optional(),
  url: z.string(),
  title: z.string(),
  state: z.string(),
  baseRefName: z.string(),
  headRefName: z.string(),
  isMerged: z.boolean(),
  isDraft: z.boolean().optional().default(false),
  mergeable: z
    .enum(["MERGEABLE", "CONFLICTING", "UNKNOWN"])
    .catch("UNKNOWN")
    .optional()
    .default("UNKNOWN"),
  checks: z
    .array(
      z.object({
        name: z.string(),
        status: z.string(),
        url: z.string().nullable(),
        workflow: z.string().optional(),
        /**
         * Formatted by the forge adapter: how long a finished check took, or how long a
         * running one has been going. Raw timestamps stay off the wire.
         */
        duration: z.string().optional(),
        checkRunId: z.number().optional(),
        workflowRunId: z.number().optional(),
        // Open so future forge-neutral refinements remain parse-compatible.
        traits: z.array(z.string()).optional(),
      }),
    )
    .optional()
    .default([]),
  checksStatus: z.string().optional(),
  reviewDecision: z.string().nullable().optional(),
  repoOwner: z.string().optional(),
  repoName: z.string().optional(),
  github: CheckoutPrGithubStatusSchema,
  forgeSpecific: CheckoutPrForgeSpecificSchema,
});

// Why a forge's PR/MR features are (un)available, so the client can offer the
// precise next step instead of a generic dead-end. Kept open on the wire so
// feature consumers can ignore values introduced by newer daemons.
export type ForgeAuthState =
  | "authenticated"
  | "unauthenticated"
  | "cli_missing"
  | "no_remote"
  | "error";

export const ForgeAuthStateSchema = z.unknown().optional();

const CheckoutPrStatusPayloadSchema = z.object({
  cwd: z.string(),
  status: CheckoutPrStatusSchema.nullable(),
  githubFeaturesEnabled: z.boolean(),
  // COMPAT(forgeAuthState): added in v0.2.0-beta.1. Remove the legacy
  // githubFeaturesEnabled normalization after 2027-01-17 once the supported
  // daemon floor is >= v0.2.0.
  authState: ForgeAuthStateSchema,
  // COMPAT(forge): added in v0.2.0-beta.1. Remove the GitHub default after
  // 2027-01-17 once the supported daemon floor is >= v0.2.0.
  forge: z.string().optional().default("github"),
  error: CheckoutErrorSchema.nullable(),
  requestId: z.string(),
});

const CheckoutStatusUpdateMetadataSchema = z.object({
  prStatus: CheckoutPrStatusPayloadSchema.optional(),
});

export const CheckoutStatusUpdateSchema = z.object({
  type: z.literal("checkout_status_update"),
  payload: z
    .union([
      CheckoutStatusNotGitSchema,
      CheckoutStatusGitNonFroggSchema,
      CheckoutStatusGitFroggSchema,
    ])
    .and(CheckoutStatusUpdateMetadataSchema),
});

const CheckoutDiffSubscriptionPayloadSchema = z.object({
  subscriptionId: z.string(),
  cwd: z.string(),
  files: z.array(ParsedDiffFileSchema),
  error: CheckoutErrorSchema.nullable(),
  // COMPAT(diffTooLarge): added in v0.2.4, keep optional until the daemon floor is v0.2.4.
  diffTooLarge: z.boolean().optional(),
});

export const SubscribeCheckoutDiffResponseSchema = z.object({
  type: z.literal("subscribe_checkout_diff_response"),
  payload: CheckoutDiffSubscriptionPayloadSchema.extend({
    requestId: z.string(),
  }),
});

export const CheckoutDiffUpdateSchema = z.object({
  type: z.literal("checkout_diff_update"),
  payload: CheckoutDiffSubscriptionPayloadSchema,
});

export const CheckoutCommitResponseSchema = z.object({
  type: z.literal("checkout_commit_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutMergeResponseSchema = z.object({
  type: z.literal("checkout_merge_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    targetCwd: z.string().optional(),
    requestId: z.string(),
  }),
});

export const CheckoutMergeFromBaseResponseSchema = z.object({
  type: z.literal("checkout_merge_from_base_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutPullResponseSchema = z.object({
  type: z.literal("checkout_pull_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutPushResponseSchema = z.object({
  type: z.literal("checkout_push_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutRefreshResponseSchema = z.object({
  type: z.literal("checkout.refresh.response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutPrCreateResponseSchema = z.object({
  type: z.literal("checkout_pr_create_response"),
  payload: z.object({
    cwd: z.string(),
    url: z.string().nullable(),
    number: z.number().nullable(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutPrMergeResponseSchema = z.object({
  type: z.literal("checkout_pr_merge_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const AgentReloadWhenIdleResultSchema = z.object({
  agentId: z.string(),
  /** reloaded: done now; queued: waiting for idle; failed; skipped: closed/archived/internal/unknown. Open string for forward compatibility. */
  status: z.string(),
  error: z.string().optional(),
});

export const AgentReloadWhenIdleResponseSchema = z.object({
  type: z.literal("agent.reload_when_idle.response"),
  payload: z.object({
    results: z.array(AgentReloadWhenIdleResultSchema),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export type AgentReloadWhenIdleRequest = z.infer<typeof AgentReloadWhenIdleRequestSchema>;
export type AgentReloadWhenIdleResponse = z.infer<typeof AgentReloadWhenIdleResponseSchema>;
export type AgentReloadWhenIdleResult = z.infer<typeof AgentReloadWhenIdleResultSchema>;

export const CheckoutForgeSetAutoMergeResponseSchema = z.object({
  type: z.literal("checkout.forge.set_auto_merge.response"),
  payload: z.object({
    cwd: z.string(),
    enabled: z.boolean(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

// Provider and status are open strings rather than enums so a newer daemon can report a provider
// or state an older app does not know; the app maps unknown values to a neutral presentation.
// Known providers: "githubActions", "jenkins", "local". Known statuses: "queued", "running", "success",
// "failure", "cancelled", "skipped".
export const CiStepSchema = z.object({
  name: z.string(),
  status: z.string(),
});

export const CiRunnerSchema = z.object({
  name: z.string(),
  hosted: z.boolean(),
  labels: z.array(z.string()),
});

export const CiJobSchema = z.object({
  id: z.string(),
  name: z.string(),
  status: z.string(),
  /** 0..1, or null when the provider gives no basis for an estimate. */
  progress: z.number().nullable(),
  startedAt: z.string().nullable(),
  completedAt: z.string().nullable(),
  url: z.string().nullable(),
  runner: CiRunnerSchema.nullable(),
  steps: z.array(CiStepSchema),
});

export const CiRunSchema = z.object({
  id: z.string(),
  provider: z.string(),
  pipeline: z.string(),
  /**
   * The branch the run is for. The pane lists every branch's runs and filters client-side, so a
   * daemon that omits this (pre-repo-wide listing) leaves its runs unfilterable rather than
   * hidden.
   */
  branch: z.string().nullable().optional(),
  number: z.number().nullable(),
  trigger: z.string().nullable(),
  status: z.string(),
  progress: z.number().nullable(),
  startedAt: z.string().nullable(),
  completedAt: z.string().nullable(),
  url: z.string().nullable(),
  jobs: z.array(CiJobSchema),
});

export const CiProviderErrorSchema = z.object({
  provider: z.string(),
  message: z.string(),
});

export const CheckoutCiDownloadJobLogResponseSchema = z.object({
  type: z.literal("checkout.ci.download_job_log.response"),
  payload: z.object({
    cwd: z.string(),
    jobId: z.string(),
    file: UploadedFileAttachmentSchema.nullable(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCiStartLocalRunResponseSchema = z.object({
  type: z.literal("checkout.ci.start_local_run.response"),
  payload: z.object({
    cwd: z.string(),
    runId: z.string().nullable(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCiUpdateLocalRunResponseSchema = z.object({
  type: z.literal("checkout.ci.update_local_run.response"),
  payload: z.object({
    cwd: z.string(),
    runId: z.string(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCiGetLocalRunLogResponseSchema = z.object({
  type: z.literal("checkout.ci.get_local_run_log.response"),
  payload: z.object({
    cwd: z.string(),
    jobId: z.string(),
    text: z.string().nullable(),
    /** True when only the tail of a longer log was returned. */
    truncated: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCiListRunsResponseSchema = z.object({
  type: z.literal("checkout.ci.list_runs.response"),
  payload: z.object({
    cwd: z.string(),
    branch: z.string().nullable(),
    runs: z.array(CiRunSchema),
    /** Providers that were queried for this checkout, whether or not they returned runs. */
    providers: z.array(z.string()),
    /** Per-provider failures; the other providers' runs are still returned. */
    providerErrors: z.array(CiProviderErrorSchema),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

/** A release tag on a stream. */
export const ReleaseStreamReleaseSchema = z.object({
  tag: z.string(),
  version: z.string(),
  sha: z.string(),
  date: z.string().nullable(),
});

/**
 * One stream. `id` is "development", "stable", "upstream-development" or "upstream-stable";
 * kinds and channels are open strings so a newer daemon can add streams.
 */
export const ReleaseStreamSchema = z.object({
  id: z.string(),
  kind: z.string(),
  /** Display name of the ref: "main", "stable", "upstream/main". */
  label: z.string(),
  ref: z.string(),
  /** "beta" or "stable": which app its releases ship as. */
  channel: z.string(),
  exists: z.boolean(),
  head: z.string().nullable(),
  headDate: z.string().nullable(),
  version: z.string().nullable(),
  /** Commits on the stream since its newest release. */
  unreleased: z.number(),
  /** Newest first. */
  releases: z.array(ReleaseStreamReleaseSchema),
});

/**
 * Where a change stands on one stream: "shipped" (in a release), "landed" (on the branch, not yet
 * released), "pending" (expected to arrive by a flow that has not run), or "absent".
 */
export const ReleaseStreamPresenceSchema = z.object({
  stream: z.string(),
  state: z.string(),
  /** How it got there: "commit", "promotion", "backport", "sync" or "contribution". */
  via: z.string().nullable(),
  release: z.string().nullable(),
});

export const ReleaseStreamChangeSchema = z.object({
  sha: z.string(),
  subject: z.string(),
  /** Conventional commit type: "feat", "fix", "perf", ... or "other". */
  type: z.string(),
  scope: z.string().nullable(),
  breaking: z.boolean(),
  author: z.string(),
  date: z.string().nullable(),
  /** The stream the change was made on. */
  origin: z.string(),
  presence: z.array(ReleaseStreamPresenceSchema),
});

/** A path changes travel along, and how many are waiting on it. */
export const ReleaseStreamFlowSchema = z.object({
  from: z.string(),
  to: z.string(),
  /** "promote", "backport", "forward-port", "sync" or "contribute". */
  kind: z.string(),
  pending: z.number(),
  /** The command that moves them, e.g. "npm run release:promote". */
  command: z.string().nullable(),
});

/** Something that moved changes between streams, for drawing the graph's connectors. */
export const ReleaseStreamEventSchema = z.object({
  kind: z.string(),
  from: z.string(),
  to: z.string(),
  fromRelease: z.string().nullable(),
  toRelease: z.string().nullable(),
  sha: z.string(),
  date: z.string().nullable(),
  count: z.number(),
});

export const ReleaseStreamsConfigSchema = z.object({
  development: z.string(),
  stable: z.string(),
  upstream: z
    .object({
      remote: z.string(),
      repository: z.string().nullable(),
      development: z.string(),
      stable: z.string(),
      follow: z.string(),
    })
    .nullable(),
  /** Whether frogg.json declares the streams or they are the defaults. */
  declared: z.boolean(),
});

export const CheckoutStreamsGetGraphResponseSchema = z.object({
  type: z.literal("checkout.streams.get_graph.response"),
  payload: z.object({
    cwd: z.string(),
    config: ReleaseStreamsConfigSchema.nullable(),
    streams: z.array(ReleaseStreamSchema),
    flows: z.array(ReleaseStreamFlowSchema),
    changes: z.array(ReleaseStreamChangeSchema),
    events: z.array(ReleaseStreamEventSchema),
    /** More changes exist than the window holds. */
    truncated: z.boolean(),
    /** When origin/upstream were last fetched for this graph; null when not fetched. */
    fetchedAt: z.string().nullable(),
    fetchError: z.string().nullable(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

// COMPAT(githubAutoMergeRpc): legacy RPC retained when
// checkout.forge.set_auto_merge.* shipped in v0.2.0-beta.1. Stop serving and
// consuming it after 2027-01-17 once client and daemon floors are >= v0.2.0.
export const CheckoutGithubSetAutoMergeResponseSchema = z.object({
  type: z.literal("checkout.github.set_auto_merge.response"),
  payload: z.object({
    cwd: z.string(),
    enabled: z.boolean(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutDiscardChangesResponseSchema = z.object({
  type: z.literal("checkout.discard_changes.response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCommitsListResponseSchema = z.object({
  type: z.literal("checkout.commits.list.response"),
  payload: z.object({
    cwd: z.string(),
    baseRef: z.string().nullable(),
    commits: z.array(CheckoutCommitSchema),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutCommitFileDiffResponseSchema = z.object({
  type: z.literal("checkout.commits.file_diff.response"),
  payload: z.object({
    cwd: z.string(),
    sha: z.string(),
    path: z.string(),
    // null when the file is absent from the commit or carries no textual diff
    // (e.g. binary-only changes).
    file: ParsedDiffFileSchema.nullable(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

const CheckoutGithubCheckAnnotationSchema = z.object({
  path: z.string().optional(),
  startLine: z.number().optional(),
  endLine: z.number().optional(),
  annotationLevel: z.string().optional(),
  message: z.string().optional(),
  title: z.string().optional(),
  rawDetails: z.string().optional(),
});

const CheckoutGithubCheckJobSchema = z.object({
  jobId: z.number(),
  name: z.string(),
  status: z.string().nullable().optional(),
  conclusion: z.string().nullable().optional(),
  url: z.string().nullable().optional(),
  logTail: z.string().optional(),
  logTruncated: z.boolean().optional(),
});

// Statuses stay open strings so future forge values cannot break parsing.
const CheckoutPipelineJobSchema = z.object({
  id: z.number(),
  name: z.string(),
  stage: z.string(),
  status: z.string(),
  // COMPAT(pipelineRawStatus): no client reads this, but peers <= v0.2.0-rc.1
  // validate it as required, so daemons must keep emitting it. Optional since
  // this schema so future daemons may omit it; delete the field and its
  // emission after 2027-01-17 once the supported client floor is >= v0.2.0.
  rawStatus: z.string().optional(),
  url: z.string().nullable().optional().default(null),
  allowFailure: z.boolean().optional().default(false),
  durationSeconds: z.number().nullable().optional().default(null),
});

const CheckoutPipelineStageSchema = z.object({
  name: z.string(),
  status: z.string(),
  jobs: z.array(CheckoutPipelineJobSchema).optional().default([]),
});

const CheckoutPipelineSchema = z.object({
  id: z.number(),
  status: z.string(),
  // COMPAT(pipelineRawStatus): see CheckoutPipelineJobSchema.rawStatus.
  rawStatus: z.string().optional(),
  url: z.string().nullable().optional().default(null),
  ref: z.string().nullable().optional().default(null),
  sha: z.string().nullable().optional().default(null),
  stages: z.array(CheckoutPipelineStageSchema).optional().default([]),
});

export const CheckoutGithubCheckDetailsSchema = z.object({
  checkRunId: z.number(),
  workflowRunId: z.number().nullable().optional(),
  name: z.string(),
  status: z.string().nullable().optional(),
  conclusion: z.string().nullable().optional(),
  url: z.string().nullable().optional(),
  detailsUrl: z.string().nullable().optional(),
  output: z
    .object({
      title: z.string().nullable().optional(),
      summary: z.string().nullable().optional(),
      text: z.string().nullable().optional(),
    })
    .nullable()
    .optional(),
  annotations: z.array(CheckoutGithubCheckAnnotationSchema).optional().default([]),
  failedJobs: z.array(CheckoutGithubCheckJobSchema).optional().default([]),
  truncated: z.boolean().optional().default(false),
  // No default: server CheckDetails keeps this optional and GitHub leaves it absent.
  pipeline: CheckoutPipelineSchema.nullable().optional(),
});

export const CheckoutCheckDetailsSchema = CheckoutGithubCheckDetailsSchema;

export const CheckoutForgeGetCheckDetailsResponseSchema = z.object({
  type: z.literal("checkout.forge.get_check_details.response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    details: CheckoutCheckDetailsSchema.nullable().optional().default(null),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

// COMPAT(githubCheckDetailsRpc): legacy RPC retained when
// checkout.forge.get_check_details.* shipped in v0.2.0-beta.1. Stop serving
// and consuming it after 2027-01-17 once client and daemon floors are >= v0.2.0.
export const CheckoutGithubGetCheckDetailsResponseSchema = z.object({
  type: z.literal("checkout.github.get_check_details.response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    details: CheckoutCheckDetailsSchema.nullable().optional().default(null),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutPrStatusResponseSchema = z.object({
  type: z.literal("checkout_pr_status_response"),
  payload: CheckoutPrStatusPayloadSchema,
});

const PullRequestTimelineKnownErrorSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("not_found"),
    message: z.string().optional().default(""),
  }),
  z.object({
    kind: z.literal("forbidden"),
    message: z.string().optional().default(""),
  }),
  z.object({
    kind: z.literal("unknown"),
    message: z.string().optional().default(""),
  }),
]);

const PullRequestTimelineErrorSchema = z.preprocess((value) => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { kind: "unknown", message: "" };
  }
  const error = value as Record<string, unknown>;
  if (error.kind === "not_found" || error.kind === "forbidden" || error.kind === "unknown") {
    return error;
  }
  return { ...error, kind: "unknown" };
}, PullRequestTimelineKnownErrorSchema);

const PullRequestTimelineReviewItemSchema = z.object({
  id: z.string().optional().default(""),
  kind: z.literal("review"),
  author: z.string().optional().default("unknown"),
  authorUrl: z.string().nullable().optional(),
  avatarUrl: z.string().nullable().optional(),
  body: z.string().optional().default(""),
  createdAt: z.number().optional().default(0),
  url: z.string().optional().default(""),
  reviewState: z
    .enum(["approved", "changes_requested", "commented"])
    .optional()
    .default("commented"),
});

const PullRequestTimelineCommentItemSchema = z.object({
  id: z.string().optional().default(""),
  kind: z.literal("comment"),
  author: z.string().optional().default("unknown"),
  authorUrl: z.string().nullable().optional(),
  avatarUrl: z.string().nullable().optional(),
  body: z.string().optional().default(""),
  createdAt: z.number().optional().default(0),
  url: z.string().optional().default(""),
  // GitHub review id this inline comment belongs to; lets clients nest review
  // threads under their parent review. Absent on issue comments and on
  // timelines from daemons that predate the field.
  reviewId: z.string().optional(),
  // Forge-neutral discussion/thread id this comment belongs to, independent of a
  // file position. GitLab maps its discussion id here so general (non-file)
  // reply chains group into one thread; file-position threads also carry it.
  // Absent on standalone comments and on timelines from daemons that predate it.
  threadId: z.string().optional(),
  // Forge-neutral resolution state for a thread that has no file position, e.g. a
  // GitLab general (non-file) discussion that is resolvable. File-position threads
  // carry their resolution under `location.isResolved` instead. Absent on ordinary
  // comments, on forges that expose no thread resolution, and on older timelines.
  threadIsResolved: z.boolean().optional(),
  location: z
    .object({
      path: z.string(),
      line: z.number().optional(),
      startLine: z.number().optional(),
      threadId: z.string().optional(),
      isResolved: z.boolean().optional(),
      isOutdated: z.boolean().optional(),
    })
    .optional(),
});

export const PullRequestTimelineItemSchema = z.preprocess(
  (value) => {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return value;
    }
    const item = value as Record<string, unknown>;
    if (item.kind === "review" || item.kind === "comment") {
      return item;
    }
    return { ...item, kind: "comment" };
  },
  z.discriminatedUnion("kind", [
    PullRequestTimelineReviewItemSchema,
    PullRequestTimelineCommentItemSchema,
  ]),
);

export const PullRequestTimelineResponseSchema = z.object({
  type: z.literal("pull_request_timeline_response"),
  payload: z
    .object({
      cwd: z.string().optional().default(""),
      prNumber: z.number().nullable().optional().default(null),
      items: z.array(PullRequestTimelineItemSchema).optional().default([]),
      truncated: z.boolean().optional().default(false),
      error: PullRequestTimelineErrorSchema.nullable().optional().default(null),
      requestId: z.string().optional().default(""),
      githubFeaturesEnabled: z.boolean().optional().default(true),
      // COMPAT(forgeAuthState): added in v0.2.0-beta.1. Remove the legacy
      // githubFeaturesEnabled normalization after 2027-01-17 once the supported
      // daemon floor is >= v0.2.0.
      authState: ForgeAuthStateSchema,
    })
    .optional()
    .prefault({}),
});

export const CheckoutSwitchBranchResponseSchema = z.object({
  type: z.literal("checkout_switch_branch_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    branch: z.string(),
    source: z.enum(["local", "remote"]).optional(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CheckoutRenameBranchResponseSchema = z.object({
  type: z.literal("checkout.rename_branch.response"),
  payload: z.object({
    requestId: z.string(),
    success: z.boolean(),
    cwd: z.string(),
    currentBranch: z.string().nullable(),
    error: CheckoutErrorSchema.nullable(),
  }),
});

const StashEntrySchema = z.object({
  index: z.number().int().min(0),
  message: z.string(),
  branch: z.string().nullable(),
  isFrogg: z.boolean(),
});

export const StashSaveResponseSchema = z.object({
  type: z.literal("stash_save_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const StashPopResponseSchema = z.object({
  type: z.literal("stash_pop_response"),
  payload: z.object({
    cwd: z.string(),
    success: z.boolean(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const StashListResponseSchema = z.object({
  type: z.literal("stash_list_response"),
  payload: z.object({
    cwd: z.string(),
    entries: z.array(StashEntrySchema),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const ValidateBranchResponseSchema = z.object({
  type: z.literal("validate_branch_response"),
  payload: z.object({
    exists: z.boolean(),
    resolvedRef: z.string().nullable(),
    isRemote: z.boolean(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const BranchSuggestionsResponseSchema = z.object({
  type: z.literal("branch_suggestions_response"),
  payload: z.object({
    branches: z.array(z.string()),
    branchDetails: z
      .array(
        z.object({
          name: z.string(),
          committerDate: z.number(),
          hasLocal: z.boolean().optional(),
          hasRemote: z.boolean().optional(),
          localAhead: z.number().int().nonnegative().optional(),
          localBehind: z.number().int().nonnegative().optional(),
        }),
      )
      .optional(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

const ForgeSearchResponsePayloadSchema = z.object({
  items: z.array(z.unknown()),
  authState: z.unknown().optional(),
  error: z.string().nullable(),
  requestId: z.string(),
});

const GitHubSearchResponsePayloadSchema = z.object({
  items: z.array(z.unknown()),
  featuresEnabled: z.boolean().optional(),
  authState: z.unknown().optional(),
  githubFeaturesEnabled: z.boolean().optional(),
  error: z.string().nullable(),
  requestId: z.string(),
});

export const ForgeSearchResponseSchema = z.object({
  type: z.literal("forge.search.response"),
  payload: ForgeSearchResponsePayloadSchema,
});

// COMPAT(githubSearchRpc): legacy RPC retained when forge.search.* shipped in
// v0.2.0-beta.1. Stop serving and consuming it after 2027-01-17 once client
// and daemon floors are >= v0.2.0.
export const GitHubSearchResponseSchema = z.object({
  type: z.literal("github_search_response"),
  payload: GitHubSearchResponsePayloadSchema,
});

export const DirectorySuggestionsResponseSchema = z.object({
  type: z.literal("directory_suggestions_response"),
  payload: z.object({
    directories: z.array(z.string()),
    entries: z
      .array(
        z.object({
          path: z.string(),
          kind: z.enum(["file", "directory"]),
        }),
      )
      .optional()
      .default([]),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

const FroggWorktreeSchema = z.object({
  worktreePath: z.string(),
  createdAt: z.string(),
  branchName: z.string().nullable().optional(),
  head: z.string().nullable().optional(),
});

export const FroggWorktreeListResponseSchema = z.object({
  type: z.literal("frogg_worktree_list_response"),
  payload: z.object({
    worktrees: z.array(FroggWorktreeSchema),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const FroggWorktreeArchiveResponseSchema = z.object({
  type: z.literal("frogg_worktree_archive_response"),
  payload: z.object({
    success: z.boolean(),
    removedAgents: z.array(z.string()).optional(),
    error: CheckoutErrorSchema.nullable(),
    requestId: z.string(),
  }),
});

export const CreateFroggWorktreeResponseSchema = z.object({
  type: z.literal("create_frogg_worktree_response"),
  payload: z.object({
    workspace: WorkspaceDescriptorPayloadSchema.nullable(),
    error: z.string().nullable(),
    errorCode: z.string().optional(),
    setupTerminalId: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileExplorerResponseSchema = z.object({
  type: z.literal("file_explorer_response"),
  payload: z.object({
    cwd: z.string(),
    path: z.string(),
    mode: z.enum(["list", "file"]),
    directory: FileExplorerDirectorySchema.nullable(),
    file: FileExplorerFileSchema.nullable(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileSubscribeResponseSchema = z.object({
  type: z.literal("fs.file.subscribe.response"),
  payload: z.object({
    subscriptionId: z.string(),
    initial: FileVersionSchema,
    requestId: z.string(),
  }),
});

export const FileUnsubscribeResponseSchema = z.object({
  type: z.literal("fs.file.unsubscribe.response"),
  payload: z.object({
    subscriptionId: z.string(),
    requestId: z.string(),
  }),
});

export const FileWriteResultSchema = z.discriminatedUnion("status", [
  z.object({
    status: z.literal("written"),
    modifiedAt: z.string(),
    size: z.number(),
    revision: z.string().optional(),
  }),
  z.object({ status: z.literal("conflict"), version: FileVersionSchema }),
  z.object({ status: z.literal("error"), error: z.string() }),
]);

export const FileWriteResponseSchema = z.object({
  type: z.literal("fs.file.write.response"),
  payload: z.object({
    result: FileWriteResultSchema,
    requestId: z.string(),
  }),
});

export const FileEntryCreateResponseSchema = z.object({
  type: z.literal("fs.entry.create.response"),
  payload: z.object({
    cwd: z.string(),
    parentPath: z.string(),
    path: z.string().nullable(),
    success: z.boolean(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileEntryRenameResponseSchema = z.object({
  type: z.literal("fs.entry.rename.response"),
  payload: z.object({
    cwd: z.string(),
    path: z.string(),
    renamedPath: z.string().nullable(),
    success: z.boolean(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileEntryDuplicateResponseSchema = z.object({
  type: z.literal("fs.entry.duplicate.response"),
  payload: z.object({
    cwd: z.string(),
    path: z.string(),
    duplicatedPath: z.string().nullable(),
    success: z.boolean(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileEntryDeleteResponseSchema = z.object({
  type: z.literal("fs.entry.delete.response"),
  payload: z.object({
    cwd: z.string(),
    path: z.string(),
    success: z.boolean(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileUpdateSchema = z.object({
  type: z.literal("fs.file.update"),
  payload: z.object({
    subscriptionId: z.string(),
    version: FileVersionSchema,
  }),
});

const ProjectIconSchema = z.object({
  data: z.string(),
  mimeType: z.string(),
});

export const ProjectIconResponseSchema = z.object({
  type: z.literal("project_icon_response"),
  payload: z.object({
    cwd: z.string(),
    icon: ProjectIconSchema.nullable(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const AgentProviderDefinitionSchema = z.object({
  provider: z.string(),
  scope: z.enum(["user", "project"]),
  name: z.string(),
  description: z.string().nullable(),
  path: z.string(),
});

export const AgentProviderDefinitionsListResponseSchema = z.object({
  type: z.literal("agent.provider_definitions.list.response"),
  payload: z.object({
    cwd: z.string().nullable(),
    definitions: z.array(AgentProviderDefinitionSchema),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const ProjectIconGetResponseSchema = z.object({
  type: z.literal("project.icon.get.response"),
  payload: z.object({
    projectId: z.string(),
    icon: ProjectIconSchema.nullable(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileDownloadTokenResponseSchema = z.object({
  type: z.literal("file_download_token_response"),
  payload: z.object({
    cwd: z.string(),
    path: z.string(),
    token: z.string().nullable(),
    fileName: z.string().nullable(),
    mimeType: z.string().nullable(),
    size: z.number().nullable(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const FileUploadResponseSchema = z.object({
  type: z.literal("file.upload.response"),
  payload: z.object({
    requestId: z.string(),
    file: UploadedFileAttachmentSchema.nullable(),
    error: z.string().nullable(),
  }),
});

export const ListProviderModelsResponseMessageSchema = z.object({
  type: z.literal("list_provider_models_response"),
  payload: z.object({
    provider: AgentProviderSchema,
    models: z.array(AgentModelDefinitionSchema).optional(),
    error: z.string().nullable().optional(),
    fetchedAt: z.string(),
    requestId: z.string(),
  }),
});

export const ListProviderModesResponseMessageSchema = z.object({
  type: z.literal("list_provider_modes_response"),
  payload: z.object({
    provider: AgentProviderSchema,
    modes: z.array(AgentModeSchema).optional(),
    error: z.string().nullable().optional(),
    fetchedAt: z.string(),
    requestId: z.string(),
  }),
});

export const ListProviderFeaturesResponseMessageSchema = z.object({
  type: z.literal("list_provider_features_response"),
  payload: z.object({
    provider: AgentProviderSchema,
    features: z.array(AgentFeatureSchema).optional(),
    error: z.string().nullable().optional(),
    fetchedAt: z.string(),
    requestId: z.string(),
  }),
});

const ProviderAvailabilitySchema = z.object({
  provider: AgentProviderSchema,
  available: z.boolean(),
  error: z.string().nullable().optional(),
});

export const ListAvailableProvidersResponseSchema = z.object({
  type: z.literal("list_available_providers_response"),
  payload: z.object({
    providers: z.array(ProviderAvailabilitySchema),
    error: z.string().nullable().optional(),
    fetchedAt: z.string(),
    requestId: z.string(),
  }),
});

// COMPAT(providersSnapshot): added in v0.1.48, remove gating when all clients use snapshot
export const GetProvidersSnapshotResponseMessageSchema = z.object({
  type: z.literal("get_providers_snapshot_response"),
  payload: z.object({
    cwd: z.string().optional(),
    entries: z.array(ProviderSnapshotEntrySchema),
    compactSnapshot: CompactProviderSnapshotSchema.optional(),
    snapshotHash: z.string().optional(),
    notModified: z.boolean().optional(),
    generatedAt: z.string(),
    requestId: z.string(),
  }),
});

// COMPAT(providersSnapshot): added in v0.1.48, remove gating when all clients use snapshot
export const ProvidersSnapshotUpdateMessageSchema = z.object({
  type: z.literal("providers_snapshot_update"),
  payload: z.object({
    cwd: z.string().optional(),
    entries: z.array(ProviderSnapshotEntrySchema),
    compactSnapshot: CompactProviderSnapshotSchema.optional(),
    snapshotHash: z.string().optional(),
    generatedAt: z.string(),
  }),
});

// COMPAT(providersSnapshot): added in v0.1.48, remove gating when all clients use snapshot
export const RefreshProvidersSnapshotResponseMessageSchema = z.object({
  type: z.literal("refresh_providers_snapshot_response"),
  payload: z.object({
    requestId: z.string(),
    acknowledged: z.boolean(),
  }),
});

// COMPAT(providersSnapshot): added in v0.1.48, remove gating when all clients use snapshot
export const ProviderDiagnosticResponseMessageSchema = z.object({
  type: z.literal("provider_diagnostic_response"),
  payload: z.object({
    provider: AgentProviderSchema,
    diagnostic: z.string(),
    requestId: z.string(),
  }),
});

export const ProviderUsageToneSchema = z.enum(["default", "ok", "warning", "danger"]);
export const ProviderUsageStatusSchema = z.enum(["available", "unavailable", "error"]);

export const ProviderUsageWindowSchema = z.object({
  id: z.string(),
  label: z.string(),
  usedPct: z.number().nullable().optional(),
  remainingPct: z.number().nullable().optional(),
  resetsAt: z.string().nullable().optional(),
  runsOutAt: z.string().nullable().optional(),
  shortfallPct: z.number().nullable().optional(),
  tone: ProviderUsageToneSchema.optional(),
});

export const ProviderUsageBalanceSchema = z.object({
  id: z.string(),
  label: z.string(),
  used: z.number().nullable().optional(),
  remaining: z.number().nullable().optional(),
  limit: z.number().nullable().optional(),
  unit: z.enum(["usd", "credits", "requests", "tokens"]),
  resetsAt: z.string().nullable().optional(),
  tone: ProviderUsageToneSchema.optional(),
});

export const ProviderUsageDetailSchema = z.object({
  id: z.string(),
  label: z.string(),
  value: z.string(),
  tone: ProviderUsageToneSchema.optional(),
});

export const ProviderUsageSchema = z.object({
  providerId: z.string(),
  displayName: z.string(),
  status: ProviderUsageStatusSchema,
  planLabel: z.string().nullable(),
  sourceLabel: z.string().nullable().optional(),
  fetchedAt: z.string().nullable().optional(),
  nextRefreshAt: z.string().nullable().optional(),
  windows: z.array(ProviderUsageWindowSchema),
  balances: z.array(ProviderUsageBalanceSchema).optional(),
  details: z.array(ProviderUsageDetailSchema).optional(),
  error: z.string().nullable().optional(),
});

export const ProviderUsageListResponseMessageSchema = z.object({
  type: z.literal("provider.usage.list.response"),
  payload: z.object({
    requestId: z.string(),
    fetchedAt: z.string(),
    providers: z.array(ProviderUsageSchema),
  }),
});

export const ProviderUpdateStatusSchema = z.enum([
  "up-to-date",
  "update-available",
  "not-installed",
  "unmanaged",
  "unknown",
]);

export const ProviderUpdateEntrySchema = z.object({
  provider: z.string(),
  status: ProviderUpdateStatusSchema,
  installedVersion: z.string().nullable(),
  latestVersion: z.string().nullable(),
  packageName: z.string().nullable(),
  // True when the daemon can perform the update itself.
  updatable: z.boolean(),
  binaryPath: z.string().nullable(),
  manualInstallUrl: z.string().nullable(),
  error: z.string().nullable(),
});

export const ProviderUpdatePreferencesSchema = z.object({
  checkEnabled: z.boolean(),
  autoUpdate: z.boolean(),
  checkIntervalMinutes: z.number(),
  ignoredProviders: z.array(z.string()),
});

const ProviderUpdateSnapshotPayloadSchema = z.object({
  requestId: z.string(),
  checkedAt: z.string(),
  entries: z.array(ProviderUpdateEntrySchema),
  preferences: ProviderUpdatePreferencesSchema,
  error: z.string().nullable(),
});

export const ProviderUpdateCheckResponseMessageSchema = z.object({
  type: z.literal("provider.update.check.response"),
  payload: ProviderUpdateSnapshotPayloadSchema,
});

export const ProviderUpdateSetPreferencesResponseMessageSchema = z.object({
  type: z.literal("provider.update.set_preferences.response"),
  payload: ProviderUpdateSnapshotPayloadSchema,
});

export const ProviderUpdateInstallResponseMessageSchema = z.object({
  type: z.literal("provider.update.install.response"),
  payload: z.object({
    requestId: z.string(),
    provider: z.string(),
    updated: z.boolean(),
    previousVersion: z.string().nullable(),
    installedVersion: z.string().nullable(),
    // Installer stdout/stderr, for surfacing a failed npm run to the user.
    output: z.string().optional(),
    error: z.string().nullable(),
  }),
});

/**
 * Every provider-account response carries the same payload: the full account
 * list plus the capability manifest, so one round trip is enough for a client
 * to render the enabled provider set and the linkable-folder checkboxes.
 */
const ProviderAccountResponsePayloadSchema = z.object({
  requestId: z.string(),
  accounts: z.array(ProviderAccountStateSchema),
  capabilities: z.array(ProviderAccountCapabilitySchema),
  // Active account id per provider; a provider with no active account is absent.
  activeAccountIds: z.record(z.string(), z.string()),
  // Non-fatal provisioning problems (e.g. a symlink that could not be created).
  warnings: z.array(z.string()).optional(),
  error: z.string().nullable(),
});

export const ProviderAccountListResponseMessageSchema = z.object({
  type: z.literal("provider.account.list.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountCreateResponseMessageSchema = z.object({
  type: z.literal("provider.account.create.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountDeleteResponseMessageSchema = z.object({
  type: z.literal("provider.account.delete.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountSetActiveResponseMessageSchema = z.object({
  type: z.literal("provider.account.set_active.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountSetEnabledResponseMessageSchema = z.object({
  type: z.literal("provider.account.set_enabled.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountRenameResponseMessageSchema = z.object({
  type: z.literal("provider.account.rename.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountSignOutResponseMessageSchema = z.object({
  type: z.literal("provider.account.sign_out.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountImportResponseMessageSchema = z.object({
  type: z.literal("provider.account.import.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountSetAllowedModelsResponseMessageSchema = z.object({
  type: z.literal("provider.account.set_allowed_models.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountSetPreferencesResponseMessageSchema = z.object({
  type: z.literal("provider.account.set_preferences.response"),
  payload: ProviderAccountResponsePayloadSchema,
});

export const ProviderAccountLoginStartResponseMessageSchema = z.object({
  type: z.literal("provider.account.login.start.response"),
  payload: z.object({
    requestId: z.string(),
    /** Null when `error` is set. */
    loginId: z.string().nullable(),
    error: z.string().nullable(),
  }),
});

export const ProviderAccountLoginSubmitResponseMessageSchema = z.object({
  type: z.literal("provider.account.login.submit.response"),
  payload: z.object({ requestId: z.string(), error: z.string().nullable() }),
});

export const ProviderAccountLoginCancelResponseMessageSchema = z.object({
  type: z.literal("provider.account.login.cancel.response"),
  payload: z.object({ requestId: z.string(), error: z.string().nullable() }),
});

/** What `claude auth status --json` reported once the sign-in process exited. */
export const ProviderAccountLoginStatusSchema = z.object({
  loggedIn: z.boolean(),
  authMethod: z.string().optional(),
  email: z.string().optional(),
  orgName: z.string().optional(),
});
export type ProviderAccountLoginStatus = z.infer<typeof ProviderAccountLoginStatusSchema>;

export const ProviderAccountLoginEventSchema = z.discriminatedUnion("kind", [
  /** CLI output with ANSI escapes stripped, for a collapsed details log. */
  z.object({ kind: z.literal("output"), text: z.string() }),
  /** The OAuth authorize URL; the client opens it in the user's browser. */
  z.object({ kind: z.literal("url"), url: z.string() }),
  /** The process exited and the daemon has checked the account status. */
  z.object({
    kind: z.literal("exit"),
    exitCode: z.number().nullable(),
    /** Null when the status check itself failed. */
    status: ProviderAccountLoginStatusSchema.nullable(),
    cancelled: z.boolean(),
  }),
]);
export type ProviderAccountLoginEvent = z.infer<typeof ProviderAccountLoginEventSchema>;

/** Pushed only to the session that started the sign-in; not correlated. */
export const ProviderAccountLoginEventMessageSchema = z.object({
  type: z.literal("provider.account.login.event"),
  payload: z.object({
    loginId: z.string(),
    accountId: z.string(),
    event: ProviderAccountLoginEventSchema,
  }),
});

/**
 * SECRET MATERIAL. `bundle` carries live provider credentials in plaintext.
 * Never log this frame, never persist it daemon-side, and treat a stored copy
 * on the client exactly like the credential file it contains.
 */
export const ProviderAccountExportResponseMessageSchema = z.object({
  type: z.literal("provider.account.export.response"),
  payload: z.object({
    requestId: z.string(),
    /** Null when `error` is set. */
    bundle: ProviderAccountExportBundleSchema.nullable(),
    error: z.string().nullable(),
  }),
});

const AgentSlashCommandSchema = z.object({
  name: z.string(),
  description: z.string(),
  argumentHint: z.string(),
  kind: z.enum(["command", "skill"]).optional().catch("command"),
});

export const ListCommandsResponseSchema = z.object({
  type: z.literal("list_commands_response"),
  payload: z.object({
    agentId: z.string(),
    commands: z.array(AgentSlashCommandSchema),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

// ============================================================================
// Terminal Outbound Messages
// ============================================================================

const TerminalInfoSchema = z.object({
  id: z.string(),
  name: z.string(),
  cwd: z.string(),
  workspaceId: z.string().optional(),
  title: z.string().optional(),
  activity: TerminalActivitySchema.nullable().optional(),
});

export const TerminalCellSchema = z.object({
  char: z.string(),
  fg: z.number().optional(),
  bg: z.number().optional(),
  fgMode: z.number().optional(),
  bgMode: z.number().optional(),
  bold: z.boolean().optional(),
  italic: z.boolean().optional(),
  underline: z.boolean().optional(),
  dim: z.boolean().optional(),
  inverse: z.boolean().optional(),
  strikethrough: z.boolean().optional(),
});

export const TerminalCursorStyleSchema = z.enum(["block", "underline", "bar"]);

export const TerminalCursorSchema = z.object({
  row: z.number(),
  col: z.number(),
  hidden: z.boolean().optional(),
  style: TerminalCursorStyleSchema.optional(),
  blink: z.boolean().optional(),
});

export const TerminalStateSchema = z.object({
  rows: z.number(),
  cols: z.number(),
  grid: z.array(z.array(TerminalCellSchema)),
  scrollback: z.array(z.array(TerminalCellSchema)),
  cursor: TerminalCursorSchema,
  title: z.string().optional(),
  // Per-row soft-wrap flags aligned 1:1 with `grid` / `scrollback`. `true` means
  // the row continued onto the next row (xterm's GRID_LINE_WRAPPED equivalent),
  // so the client can re-wrap the logical line on resize instead of freezing it
  // at the snapshot width. Optional: only sent to clients that advertise the
  // `terminalReflowableSnapshot` capability, so old daemons/clients are unaffected.
  gridWrapped: z.array(z.boolean()).optional(),
  scrollbackWrapped: z.array(z.boolean()).optional(),
});

export const ListTerminalsResponseSchema = z.object({
  type: z.literal("list_terminals_response"),
  payload: z.object({
    cwd: z.string().optional(),
    terminals: z.array(TerminalInfoSchema.omit({ cwd: true })),
    requestId: z.string(),
  }),
});

export const TerminalsChangedSchema = z.object({
  type: z.literal("terminals_changed"),
  payload: z.object({
    cwd: z.string(),
    terminals: z.array(TerminalInfoSchema.omit({ cwd: true })),
  }),
});

export const CreateTerminalResponseSchema = z.object({
  type: z.literal("create_terminal_response"),
  payload: z.object({
    terminal: TerminalInfoSchema.nullable(),
    error: z.string().nullable(),
    requestId: z.string(),
  }),
});

export const RenameTerminalResponseSchema = z.object({
  type: z.literal("terminal.rename.response"),
  payload: z.object({
    requestId: z.string(),
    success: z.boolean(),
    error: z.string().nullable(),
  }),
});

export const SubscribeTerminalResponseSchema = z.object({
  type: z.literal("subscribe_terminal_response"),
  payload: z.union([
    z.object({
      terminalId: z.string(),
      slot: z.number().int().min(0).max(255),
      error: z.null(),
      requestId: z.string(),
    }),
    z.object({
      terminalId: z.string(),
      error: z.string(),
      requestId: z.string(),
    }),
  ]),
});

export const KillTerminalResponseSchema = z.object({
  type: z.literal("kill_terminal_response"),
  payload: z.object({
    terminalId: z.string(),
    success: z.boolean(),
    requestId: z.string(),
  }),
});

export const CaptureTerminalResponseSchema = z.object({
  type: z.literal("capture_terminal_response"),
  payload: z.object({
    terminalId: z.string(),
    lines: z.array(z.string()),
    totalLines: z.number().int().nonnegative(),
    requestId: z.string(),
  }),
});

export const TerminalStreamExitSchema = z.object({
  type: z.literal("terminal_stream_exit"),
  payload: z.object({
    terminalId: z.string(),
  }),
});

export const TerminalAttentionRequiredSchema = z.object({
  type: z.literal("terminal_attention_required"),
  payload: z.object({
    serverId: z.string().optional(),
    terminalId: z.string(),
    cwd: z.string(),
    workspaceId: z.string().optional(),
    reason: z.enum(["finished", "needs_input"]),
    title: z.string(),
    body: z.string(),
    shouldNotify: z.boolean(),
  }),
});

export const DaemonUpdateResponseSchema = z.object({
  type: z.literal("daemon.update.response"),
  payload: z.object({
    requestId: z.string(),
    success: z.boolean(),
    error: z.string().nullable(),
    previousVersion: z.string().nullable(),
    newVersion: z.string().nullable(),
  }),
});

export type DaemonUpdateResponse = z.infer<typeof DaemonUpdateResponseSchema>;

export const DaemonUpdateProgressMessageSchema = z.object({
  type: z.literal("daemon.update.progress"),
  payload: z.object({
    requestId: z.string(),
    phase: z.enum(["starting", "downloading", "installing", "complete"]),
  }),
});

export const HubExecutionAgentCreateResponseSchema = z.object({
  type: z.literal("hub.execution.agent.create.response"),
  payload: z.object({
    requestId: z.string(),
    executionId: z.string(),
    agentId: z.string().nullable(),
    agent: AgentSnapshotPayloadSchema.nullable(),
    success: z.boolean(),
    toolPolicyApplied: z.literal(true).optional(),
    error: HubExecutionAgentCreateErrorSchema.nullable(),
  }),
});

export const HubExecutionAgentValidationIssueSchema = z.object({
  path: z.array(z.union([z.string(), z.number()])),
  message: z.string(),
});

export type HubExecutionAgentValidationIssue = z.infer<
  typeof HubExecutionAgentValidationIssueSchema
>;

export const HubExecutionAgentValidateResponseSchema = z.object({
  type: z.literal("hub.execution.agent.validate.response"),
  payload: z.object({
    requestId: z.string(),
    valid: z.boolean(),
    issues: z.array(HubExecutionAgentValidationIssueSchema),
    error: z.string().nullable(),
  }),
});

export const HubExecutionControlResponseSchema = z.object({
  type: z.literal("hub.execution.control.response"),
  payload: z.object({
    requestId: z.string(),
    executionId: z.string(),
    action: HubExecutionControlActionSchema,
    success: z.boolean(),
    error: z.string().nullable(),
  }),
});

export const HubExecutionAgentUpdateSchema = z.object({
  type: z.literal("hub.execution.agent.update"),
  payload: z.object({
    executionId: z.string(),
    agentId: z.string(),
    agent: AgentSnapshotPayloadSchema,
  }),
});

export const HubExecutionAgentStreamSchema = z.object({
  type: z.literal("hub.execution.agent.stream"),
  payload: z.object({
    executionId: z.string(),
    agentId: z.string(),
    event: AgentStreamEventPayloadSchema,
  }),
});

export type HubExecutionAgentCreateResponse = z.infer<typeof HubExecutionAgentCreateResponseSchema>;
export type HubExecutionAgentValidateResponse = z.infer<
  typeof HubExecutionAgentValidateResponseSchema
>;
export type HubExecutionControlResponse = z.infer<typeof HubExecutionControlResponseSchema>;
export type HubExecutionAgentUpdate = z.infer<typeof HubExecutionAgentUpdateSchema>;
export type HubExecutionAgentStream = z.infer<typeof HubExecutionAgentStreamSchema>;

export const HubExecutionOutboundMessageSchema = z.discriminatedUnion("type", [
  HubExecutionAgentCreateResponseSchema,
  HubExecutionAgentValidateResponseSchema,
  HubExecutionControlResponseSchema,
  HubExecutionAgentUpdateSchema,
  HubExecutionAgentStreamSchema,
]);

export type HubExecutionOutboundMessage = z.infer<typeof HubExecutionOutboundMessageSchema>;

export class HubMessageCorrelationError extends Error {
  constructor(messageType: HubExecutionOutboundMessage["type"]) {
    super(`Hub message ${messageType} has mismatched agent correlation`);
    this.name = "HubMessageCorrelationError";
  }
}

export function parseHubExecutionOutboundMessage(value: unknown): HubExecutionOutboundMessage {
  const message = HubExecutionOutboundMessageSchema.parse(value);
  const payload = message.payload;
  if (
    "agent" in payload &&
    payload.agent !== null &&
    "agentId" in payload &&
    payload.agentId !== null &&
    payload.agent.id !== payload.agentId
  ) {
    throw new HubMessageCorrelationError(message.type);
  }
  return message;
}

export type DaemonUpdateProgressMessage = z.infer<typeof DaemonUpdateProgressMessageSchema>;

export const SessionOutboundMessageSchema = z.discriminatedUnion("type", [
  PluginsListResponseSchema,
  PluginsReposListResponseSchema,
  PluginsReposAddResponseSchema,
  PluginsReposRemoveResponseSchema,
  PluginsGetCatalogResponseSchema,
  PluginsInstallResponseSchema,
  PluginsUninstallResponseSchema,
  PluginsSetEnabledResponseSchema,
  PluginsSetRemoteControlResponseSchema,
  PluginsUpdateResponseSchema,
  PluginsDevLinkResponseSchema,
  PluginsDevUnlinkResponseSchema,
  PluginsDevSetEnabledResponseSchema,
  PluginsRpcCallResponseSchema,
  PluginsGetContributionsResponseSchema,
  PluginsSettingsGetResponseSchema,
  PluginsSettingsSetResponseSchema,
  PluginsChangedMessageSchema,
  PluginsNotifyMessageSchema,
  PluginsEventMessageSchema,
  AuthDeviceListResponseSchema,
  AuthDeviceRenameResponseSchema,
  AuthDeviceRevokeResponseSchema,
  AuthPairingCodeCreateResponseSchema,
  AuthPairingRequestListResponseSchema,
  AuthPairingRequestDecideResponseSchema,
  AuthSettingsGetResponseSchema,
  AuthSettingsUpdateResponseSchema,
  AuthPasswordSetResponseSchema,
  PresenceReportResponseSchema,
  PresenceGetResponseSchema,
  PresenceListConnectionsResponseSchema,
  AuthPairingRequestUpdateMessageSchema,
  PresenceUpdateMessageSchema,
  ProjectImportPrepareResponseSchema,
  ProjectImportUploadResponseSchema,
  ProjectImportPreviewResponseSchema,
  ProjectImportCommitResponseSchema,
  ProjectImportCancelResponseSchema,
  ProjectImportListResponseSchema,
  ProjectImportReadResponseSchema,
  HubExecutionAgentCreateResponseSchema,
  HubExecutionAgentValidateResponseSchema,
  HubExecutionControlResponseSchema,
  HubExecutionAgentUpdateSchema,
  HubExecutionAgentStreamSchema,
  BrowserAutomationExecuteRequestSchema,
  ActivityLogMessageSchema,
  AssistantChunkMessageSchema,
  AudioOutputMessageSchema,
  TranscriptionResultMessageSchema,
  VoiceInputStateMessageSchema,
  CompanionSessionStartResponseSchema,
  CompanionSessionStopResponseSchema,
  CompanionMessageSendResponseSchema,
  CompanionAudioOutputMessageSchema,
  CompanionInputStateMessageSchema,
  CompanionTranscriptMessageSchema,
  CompanionReplyMessageSchema,
  CompanionNotebookFetchResponseSchema,
  CompanionNotebookUpdateMessageSchema,
  CompanionJobUpdateMessageSchema,
  DictationStreamAckMessageSchema,
  DictationStreamFinishAcceptedMessageSchema,
  DictationStreamPartialMessageSchema,
  DictationStreamFinalMessageSchema,
  DictationStreamErrorMessageSchema,
  StatusMessageSchema,
  PongMessageSchema,
  PushUnregisterResponseSchema,
  NotificationAudioResponseSchema,
  RpcErrorMessageSchema,
  ArtifactMessageSchema,
  AgentUpdateMessageSchema,
  WorkspaceUpdateMessageSchema,
  WorkspaceLabelListResponseSchema,
  WorkspaceLabelUpdateSchema,
  WorkspaceLabelAssignmentSetResponseSchema,
  WorkspaceLabelUpdateResponseSchema,
  WorkspaceLabelDeleteResponseSchema,
  WorkspaceLabelDeleteInspectResponseSchema,
  ProjectUpdateMessageSchema,
  ProjectListResponseMessageSchema,
  ScriptStatusUpdateMessageSchema,
  WorkspaceSetupProgressMessageSchema,
  WorkspaceSetupStatusResponseMessageSchema,
  AgentStreamMessageSchema,
  AgentStatusMessageSchema,
  FetchAgentsResponseMessageSchema,
  FetchAgentHistoryResponseMessageSchema,
  FetchRecentProviderSessionsResponseMessageSchema,
  FetchWorkspacesResponseMessageSchema,
  ProjectAddResponseSchema,
  ProjectCreateDirectoryResponseSchema,
  OpenProjectResponseMessageSchema,
  WorkspaceGithubSearchRepositoriesResponseSchema,
  ProjectGithubCloneResponseSchema,
  StartWorkspaceScriptResponseMessageSchema,
  WorkspaceScriptListResponseMessageSchema,
  WorkspaceScriptStartResponseMessageSchema,
  WorkspaceScriptStopResponseMessageSchema,
  LegacyListAvailableEditorsResponseMessageSchema,
  LegacyOpenInEditorResponseMessageSchema,
  ArchiveWorkspaceResponseMessageSchema,
  WorkspaceArchiveInspectResponseSchema,
  ArchiveChatsSearchResponseSchema,
  ArchiveChatsGetTranscriptResponseSchema,
  WorkspaceDeleteInspectResponseSchema,
  WorkspaceDeleteResponseSchema,
  UploadsDraftsSyncResponseSchema,
  UploadsDraftsReleaseResponseSchema,
  UploadsAuditResponseSchema,
  UploadsReleaseDeviceResponseSchema,
  UploadsRebuildResponseSchema,
  FetchAgentResponseMessageSchema,
  FetchAgentTimelineResponseMessageSchema,
  AgentTimelineReplacementMessageSchema,
  AgentTimelineListPromptsResponseMessageSchema,
  AgentTimelineSearchResponseMessageSchema,
  ProviderSubagentListResponseMessageSchema,
  ProviderSubagentTimelineResponseMessageSchema,
  ProviderSubagentUpdateMessageSchema,
  SetAgentTimelineSubscriptionResponseMessageSchema,
  AgentAttentionRequiredMessageSchema,
  AgentForkContextResponseMessageSchema,
  CancelAgentResponseMessageSchema,
  ClearAgentAttentionResponseMessageSchema,
  WorkspaceCreateResponseSchema,
  WorkspaceClearAttentionResponseSchema,
  SendAgentMessageResponseMessageSchema,
  SetVoiceModeResponseMessageSchema,
  DaemonGetStatusResponseSchema,
  DaemonHostGetMetricsResponseSchema,
  DaemonStorageListResponseSchema,
  DaemonStorageCleanResponseSchema,
  DaemonSkillsListResponseSchema,
  DaemonSkillsSetEnabledResponseSchema,
  DaemonSkillsGetContentResponseSchema,
  DaemonGetPairingOfferResponseSchema,
  DaemonGetSecurityPostureResponseSchema,
  DaemonSetSecurityFindingAcknowledgedResponseSchema,
  AuthDeviceSetRoleResponseSchema,
  DaemonConfigReloadResponseSchema,
  HubManagementDaemonConnectResponseSchema,
  HubManagementDaemonGetStatusResponseSchema,
  HubManagementDaemonDisconnectResponseSchema,
  HubManagementDaemonPermissionsUpdateResponseSchema,
  DiagnosticsResponseSchema,
  GetDaemonConfigResponseMessageSchema,
  SetDaemonConfigResponseMessageSchema,
  ReadProjectConfigResponseMessageSchema,
  WriteProjectConfigResponseMessageSchema,
  SetAgentModeResponseMessageSchema,
  SetAgentModelResponseMessageSchema,
  SetAgentThinkingResponseMessageSchema,
  SetAgentFeatureResponseMessageSchema,
  AgentConfigApplyResponseMessageSchema,
  AgentProviderAccountTransferResponseMessageSchema,
  AgentCleanCutResponseMessageSchema,
  AgentDetachResponseMessageSchema,
  AgentCancelAutoResumeResponseMessageSchema,
  AgentRewindResponseMessageSchema,
  AgentDismissFailedPromptResponseMessageSchema,
  AgentBranchResponseMessageSchema,
  AgentDeleteResponseMessageSchema,
  AgentDeleteInspectResponseMessageSchema,
  AgentDataListResponseMessageSchema,
  AgentWorktreeRegisterResponseMessageSchema,
  AgentWorktreeUnregisterResponseMessageSchema,
  UpdateAgentResponseMessageSchema,
  ProjectRenameResponseSchema,
  ProjectIconSetResponseSchema,
  ProjectRemoveResponseSchema,
  ProjectDeleteInspectResponseSchema,
  ProjectDeleteResponseSchema,
  WorkspaceTitleSetResponseSchema,
  WorkspacePinSetResponseSchema,
  WorkspaceRecoveryInspectResponseSchema,
  WorkspaceRecoveryRestoreResponseSchema,
  WaitForFinishResponseMessageSchema,
  AgentPermissionRequestMessageSchema,
  AgentPermissionResolvedMessageSchema,
  AgentDeletedMessageSchema,
  AgentArchivedMessageSchema,
  CloseItemsResponseSchema,
  CheckoutStatusResponseSchema,
  CheckoutStatusUpdateSchema,
  SubscribeCheckoutDiffResponseSchema,
  CheckoutDiffUpdateSchema,
  CheckoutCommitResponseSchema,
  CheckoutMergeResponseSchema,
  CheckoutMergeFromBaseResponseSchema,
  CheckoutPullResponseSchema,
  CheckoutPushResponseSchema,
  CheckoutRefreshResponseSchema,
  CheckoutDiscardChangesResponseSchema,
  CheckoutPrCreateResponseSchema,
  CheckoutPrMergeResponseSchema,
  CheckoutForgeSetAutoMergeResponseSchema,
  AgentReloadWhenIdleResponseSchema,
  CheckoutCiListRunsResponseSchema,
  CheckoutStreamsGetGraphResponseSchema,
  CheckoutCiDownloadJobLogResponseSchema,
  CheckoutCiStartLocalRunResponseSchema,
  CheckoutCiUpdateLocalRunResponseSchema,
  CheckoutCiGetLocalRunLogResponseSchema,
  CheckoutGithubSetAutoMergeResponseSchema,
  CheckoutCommitsListResponseSchema,
  CheckoutCommitFileDiffResponseSchema,
  CheckoutForgeGetCheckDetailsResponseSchema,
  CheckoutGithubGetCheckDetailsResponseSchema,
  CheckoutPrStatusResponseSchema,
  PullRequestTimelineResponseSchema,
  CheckoutSwitchBranchResponseSchema,
  CheckoutRenameBranchResponseSchema,
  StashSaveResponseSchema,
  StashPopResponseSchema,
  StashListResponseSchema,
  ValidateBranchResponseSchema,
  BranchSuggestionsResponseSchema,
  ForgeSearchResponseSchema,
  GitHubSearchResponseSchema,
  DirectorySuggestionsResponseSchema,
  FroggWorktreeListResponseSchema,
  FroggWorktreeArchiveResponseSchema,
  CreateFroggWorktreeResponseSchema,
  FileExplorerResponseSchema,
  FileSubscribeResponseSchema,
  FileUnsubscribeResponseSchema,
  FileWriteResponseSchema,
  FileEntryCreateResponseSchema,
  FileEntryRenameResponseSchema,
  FileEntryDuplicateResponseSchema,
  FileEntryDeleteResponseSchema,
  FileUpdateSchema,
  ProjectIconResponseSchema,
  ProjectIconGetResponseSchema,
  AgentProviderDefinitionsListResponseSchema,
  FileDownloadTokenResponseSchema,
  FileUploadResponseSchema,
  ListProviderModelsResponseMessageSchema,
  ListProviderModesResponseMessageSchema,
  ListProviderFeaturesResponseMessageSchema,
  ListAvailableProvidersResponseSchema,
  GetProvidersSnapshotResponseMessageSchema,
  ProvidersSnapshotUpdateMessageSchema,
  RefreshProvidersSnapshotResponseMessageSchema,
  ProviderDiagnosticResponseMessageSchema,
  ProviderUsageListResponseMessageSchema,
  ProviderUpdateCheckResponseMessageSchema,
  ProviderUpdateInstallResponseMessageSchema,
  ProviderUpdateSetPreferencesResponseMessageSchema,
  ProviderAccountListResponseMessageSchema,
  ProviderAccountCreateResponseMessageSchema,
  ProviderAccountDeleteResponseMessageSchema,
  ProviderAccountSetActiveResponseMessageSchema,
  ProviderAccountRenameResponseMessageSchema,
  ProviderAccountSetEnabledResponseMessageSchema,
  ProviderAccountSignOutResponseMessageSchema,
  ProviderAccountExportResponseMessageSchema,
  ProviderAccountImportResponseMessageSchema,
  ProviderAccountSetAllowedModelsResponseMessageSchema,
  ProviderAccountSetPreferencesResponseMessageSchema,
  ProviderAccountLoginStartResponseMessageSchema,
  ProviderAccountLoginSubmitResponseMessageSchema,
  ProviderAccountLoginCancelResponseMessageSchema,
  ProviderAccountLoginEventMessageSchema,
  ListCommandsResponseSchema,
  ListTerminalsResponseSchema,
  TerminalsChangedSchema,
  CreateTerminalResponseSchema,
  RenameTerminalResponseSchema,
  SubscribeTerminalResponseSchema,
  KillTerminalResponseSchema,
  CaptureTerminalResponseSchema,
  TerminalStreamExitSchema,
  TerminalAttentionRequiredSchema,
  ChatCreateResponseSchema,
  ChatListResponseSchema,
  ChatInspectResponseSchema,
  ChatDeleteResponseSchema,
  ChatPostResponseSchema,
  ChatReadResponseSchema,
  ChatWaitResponseSchema,
  ProjectTodoListResponseSchema,
  ProjectTodoGetResponseSchema,
  ProjectTodoCreateResponseSchema,
  ProjectTodoUpdateResponseSchema,
  ProjectTodoUpdatePlanResponseSchema,
  ProjectTodoSetStatusResponseSchema,
  ProjectTodoReleaseResponseSchema,
  ProjectTodoDeleteResponseSchema,
  ProjectTodoUnsubscribeResponseSchema,
  ProjectTodoChangedMessageSchema,
  LoopRunResponseSchema,
  LoopListResponseSchema,
  LoopInspectResponseSchema,
  LoopLogsResponseSchema,
  LoopStopResponseSchema,
  DaemonUpdateProgressMessageSchema,
  DaemonUpdateResponseSchema,
  DaemonUpdateCheckResponseSchema,
  DaemonUpdateStartResponseSchema,
  DaemonUpdateGetStatusResponseSchema,
  DaemonUpdateRunProgressMessageSchema,
  DaemonBetaChannelGetStatusResponseSchema,
  DaemonBetaChannelInstallResponseSchema,
  DaemonBetaChannelUninstallResponseSchema,
  DaemonBetaChannelStartResponseSchema,
  DaemonBetaChannelStopResponseSchema,
  DaemonDevDaemonGetStatusResponseSchema,
  DaemonDevDaemonStartResponseSchema,
  DaemonDevDaemonStopResponseSchema,
  DaemonDevDaemonRebuildResponseSchema,
  DaemonDevDaemonCreatePairingCodeResponseSchema,
  DaemonWebUiGetStatusResponseSchema,
  DaemonWebUiUpdateResponseSchema,
  DaemonWebUiStartResponseSchema,
  DaemonWebUiStopResponseSchema,
  DaemonBetaChannelRunProgressMessageSchema,
  DaemonBetaChannelRunCompletedMessageSchema,
  SessionReferenceResolveResponseSchema,
  AgentMarkUnreadResponseMessageSchema,
]);

export type SessionOutboundMessage = z.infer<typeof SessionOutboundMessageSchema>;

// Type exports for individual message types
export type ActivityLogMessage = z.infer<typeof ActivityLogMessageSchema>;
export type AssistantChunkMessage = z.infer<typeof AssistantChunkMessageSchema>;
export type AudioOutputMessage = z.infer<typeof AudioOutputMessageSchema>;
export type CompanionSessionStartRequest = z.infer<typeof CompanionSessionStartRequestSchema>;
export type CompanionSessionStopRequest = z.infer<typeof CompanionSessionStopRequestSchema>;
export type CompanionAudioChunkMessage = z.infer<typeof CompanionAudioChunkMessageSchema>;
export type CompanionAudioPlayedMessage = z.infer<typeof CompanionAudioPlayedMessageSchema>;
export type CompanionMessageSendRequest = z.infer<typeof CompanionMessageSendRequestSchema>;
export type CompanionNotebookFetchRequest = z.infer<typeof CompanionNotebookFetchRequestSchema>;
export type CompanionSessionStartResponse = z.infer<typeof CompanionSessionStartResponseSchema>;
export type CompanionSessionStopResponse = z.infer<typeof CompanionSessionStopResponseSchema>;
export type CompanionMessageSendResponse = z.infer<typeof CompanionMessageSendResponseSchema>;
export type CompanionAudioOutputMessage = z.infer<typeof CompanionAudioOutputMessageSchema>;
export type CompanionInputStateMessage = z.infer<typeof CompanionInputStateMessageSchema>;
export type CompanionTranscriptMessage = z.infer<typeof CompanionTranscriptMessageSchema>;
export type CompanionReplyMessage = z.infer<typeof CompanionReplyMessageSchema>;
export type CompanionNotebookEntryKind = z.infer<typeof CompanionNotebookEntryKindSchema>;
export type CompanionNotebookEntryStatus = z.infer<typeof CompanionNotebookEntryStatusSchema>;
export type CompanionNotebookEntry = z.infer<typeof CompanionNotebookEntrySchema>;
export type CompanionNotebook = z.infer<typeof CompanionNotebookSchema>;
export type CompanionNotebookFetchResponse = z.infer<typeof CompanionNotebookFetchResponseSchema>;
export type CompanionNotebookUpdateMessage = z.infer<typeof CompanionNotebookUpdateMessageSchema>;
export type CompanionJobStatus = z.infer<typeof CompanionJobStatusSchema>;
export type CompanionJobUpdateMessage = z.infer<typeof CompanionJobUpdateMessageSchema>;
export type TranscriptionResultMessage = z.infer<typeof TranscriptionResultMessageSchema>;
export type StatusMessage = z.infer<typeof StatusMessageSchema>;
export type ServerCapabilityState = z.infer<typeof ServerCapabilityStateSchema>;
export type ServerVoiceCapabilities = z.infer<typeof ServerVoiceCapabilitiesSchema>;
export type ServerCapabilities = z.infer<typeof ServerCapabilitiesSchema>;
export type ServerInfoStatusPayload = z.infer<typeof ServerInfoStatusPayloadSchema>;
export type RpcErrorMessage = z.infer<typeof RpcErrorMessageSchema>;
export type ArtifactMessage = z.infer<typeof ArtifactMessageSchema>;
export type AgentUpdateMessage = z.infer<typeof AgentUpdateMessageSchema>;
export type WorkspaceSetupProgressMessage = z.infer<typeof WorkspaceSetupProgressMessageSchema>;
export type WorkspaceSetupSnapshot = z.infer<typeof WorkspaceSetupSnapshotSchema>;
export type WorkspaceSetupStatusResponseMessage = z.infer<
  typeof WorkspaceSetupStatusResponseMessageSchema
>;
export type AgentStreamMessage = z.infer<typeof AgentStreamMessageSchema>;
export type AgentStatusMessage = z.infer<typeof AgentStatusMessageSchema>;
export type ProjectCheckoutLitePayload = z.infer<typeof ProjectCheckoutLitePayloadSchema>;
export type ProjectPlacementPayload = z.infer<typeof ProjectPlacementPayloadSchema>;
export type WorkspaceStateBucket = z.infer<typeof WorkspaceStateBucketSchema>;
export type WorkspaceDescriptorPayload = z.infer<typeof WorkspaceDescriptorPayloadSchema>;
export type WorkspaceProjectDescriptorPayload = z.infer<
  typeof WorkspaceProjectDescriptorPayloadSchema
>;
export type ProjectListResponseMessage = z.infer<typeof ProjectListResponseMessageSchema>;
export type WorkspaceScriptLifecycle = z.infer<typeof WorkspaceScriptLifecycleSchema>;
export type WorkspaceScriptHealth = z.infer<typeof WorkspaceScriptHealthSchema>;
export type WorkspaceScriptPayload = z.infer<typeof WorkspaceScriptPayloadSchema>;
export type FetchAgentsResponseMessage = z.infer<typeof FetchAgentsResponseMessageSchema>;
export type FetchAgentHistoryResponseMessage = z.infer<
  typeof FetchAgentHistoryResponseMessageSchema
>;
export type FetchRecentProviderSessionsResponseMessage = z.infer<
  typeof FetchRecentProviderSessionsResponseMessageSchema
>;
export type FetchWorkspacesResponseMessage = z.infer<typeof FetchWorkspacesResponseMessageSchema>;
export type ProjectAddResponse = z.infer<typeof ProjectAddResponseSchema>;
export type ProjectCreateDirectoryResponse = z.infer<typeof ProjectCreateDirectoryResponseSchema>;
export type ScriptStatusUpdateMessage = z.infer<typeof ScriptStatusUpdateMessageSchema>;
export type OpenProjectResponseMessage = z.infer<typeof OpenProjectResponseMessageSchema>;
export type WorkspaceGithubSearchRepositoriesResponse = z.infer<
  typeof WorkspaceGithubSearchRepositoriesResponseSchema
>;
export type GithubRepository = z.infer<typeof GithubRepositorySchema>;
export type ProjectGithubCloneResponse = z.infer<typeof ProjectGithubCloneResponseSchema>;
export type StartWorkspaceScriptResponseMessage = z.infer<
  typeof StartWorkspaceScriptResponseMessageSchema
>;
export type WorkspaceScriptListRequest = z.infer<typeof WorkspaceScriptListRequestSchema>;
export type WorkspaceScriptStartRequest = z.infer<typeof WorkspaceScriptStartRequestSchema>;
export type WorkspaceScriptStopRequest = z.infer<typeof WorkspaceScriptStopRequestSchema>;
export type WorkspaceScriptListResponseMessage = z.infer<
  typeof WorkspaceScriptListResponseMessageSchema
>;
export type WorkspaceScriptStartResponseMessage = z.infer<
  typeof WorkspaceScriptStartResponseMessageSchema
>;
export type WorkspaceScriptStopResponseMessage = z.infer<
  typeof WorkspaceScriptStopResponseMessageSchema
>;
export type LegacyListAvailableEditorsResponseMessage = z.infer<
  typeof LegacyListAvailableEditorsResponseMessageSchema
>;
export type LegacyOpenInEditorResponseMessage = z.infer<
  typeof LegacyOpenInEditorResponseMessageSchema
>;
export type ArchiveWorkspaceResponseMessage = z.infer<typeof ArchiveWorkspaceResponseMessageSchema>;
export type WorkspaceArchiveInspectResponse = z.infer<typeof WorkspaceArchiveInspectResponseSchema>;
export type ArchiveChatsSearchResponse = z.infer<typeof ArchiveChatsSearchResponseSchema>;
export type ArchiveChatsGetTranscriptResponse = z.infer<
  typeof ArchiveChatsGetTranscriptResponseSchema
>;
export type WorkspaceDeleteInspectResponse = z.infer<typeof WorkspaceDeleteInspectResponseSchema>;
export type WorkspaceDeleteResponse = z.infer<typeof WorkspaceDeleteResponseSchema>;
export type UploadsAuditResponse = z.infer<typeof UploadsAuditResponseSchema>;
export type FetchAgentResponseMessage = z.infer<typeof FetchAgentResponseMessageSchema>;
export type FetchAgentTimelineResponseMessage = z.infer<
  typeof FetchAgentTimelineResponseMessageSchema
>;
export type AgentTimelineListPromptsResponseMessage = z.infer<
  typeof AgentTimelineListPromptsResponseMessageSchema
>;
export type AgentTimelineSearchResponseMessage = z.infer<
  typeof AgentTimelineSearchResponseMessageSchema
>;
export type AgentForkContextResponseMessage = z.infer<typeof AgentForkContextResponseMessageSchema>;
export type CancelAgentResponseMessage = z.infer<typeof CancelAgentResponseMessageSchema>;
export type SendAgentMessageResponseMessage = z.infer<typeof SendAgentMessageResponseMessageSchema>;
export type SetVoiceModeResponseMessage = z.infer<typeof SetVoiceModeResponseMessageSchema>;
export type SetAgentModeResponseMessage = z.infer<typeof SetAgentModeResponseMessageSchema>;
export type SetAgentModelResponseMessage = z.infer<typeof SetAgentModelResponseMessageSchema>;
export type SetAgentThinkingResponseMessage = z.infer<typeof SetAgentThinkingResponseMessageSchema>;
export type SetAgentFeatureResponseMessage = z.infer<typeof SetAgentFeatureResponseMessageSchema>;
export type AgentConfigApplyResponseMessage = z.infer<typeof AgentConfigApplyResponseMessageSchema>;
export type AgentProviderAccountTransferResponseMessage = z.infer<
  typeof AgentProviderAccountTransferResponseMessageSchema
>;
export type AgentCleanCutResponseMessage = z.infer<typeof AgentCleanCutResponseMessageSchema>;
export type AgentCleanCutFailure = z.infer<typeof AgentCleanCutFailureSchema>;
export type AgentCleanCutSubagentResult = z.infer<typeof AgentCleanCutSubagentResultSchema>;
export type AgentDetachResponseMessage = z.infer<typeof AgentDetachResponseMessageSchema>;
export type AgentMarkUnreadResponseMessage = z.infer<typeof AgentMarkUnreadResponseMessageSchema>;
export type AgentCancelAutoResumeResponseMessage = z.infer<
  typeof AgentCancelAutoResumeResponseMessageSchema
>;
export type AgentRewindResponseMessage = z.infer<typeof AgentRewindResponseMessageSchema>;
export type AgentDismissFailedPromptRequestMessage = z.infer<
  typeof AgentDismissFailedPromptRequestMessageSchema
>;
export type AgentDismissFailedPromptResponseMessage = z.infer<
  typeof AgentDismissFailedPromptResponseMessageSchema
>;
export type AgentBranchResponseMessage = z.infer<typeof AgentBranchResponseMessageSchema>;
export type AgentBranchRequestMessage = z.infer<typeof AgentBranchRequestMessageSchema>;
export type AgentDeleteResponseMessage = z.infer<typeof AgentDeleteResponseMessageSchema>;
export type WorktreeAtRisk = z.infer<typeof WorktreeAtRiskSchema>;
export type DeletableBranch = z.infer<typeof DeletableBranchSchema>;
export type AgentDeleteInspectResponseMessage = z.infer<
  typeof AgentDeleteInspectResponseMessageSchema
>;
export type AgentDataEntry = z.infer<typeof AgentDataEntrySchema>;
export type ProviderWorktree = z.infer<typeof ProviderWorktreeSchema>;
export type AgentDataListRequestMessage = z.infer<typeof AgentDataListRequestMessageSchema>;
export type AgentDataListResponseMessage = z.infer<typeof AgentDataListResponseMessageSchema>;
export type AgentWorktreeRegisterRequestMessage = z.infer<
  typeof AgentWorktreeRegisterRequestMessageSchema
>;
export type AgentWorktreeRegisterResponseMessage = z.infer<
  typeof AgentWorktreeRegisterResponseMessageSchema
>;
export type AgentWorktreeUnregisterRequestMessage = z.infer<
  typeof AgentWorktreeUnregisterRequestMessageSchema
>;
export type AgentWorktreeUnregisterResponseMessage = z.infer<
  typeof AgentWorktreeUnregisterResponseMessageSchema
>;
export type UpdateAgentResponseMessage = z.infer<typeof UpdateAgentResponseMessageSchema>;
export type ProjectRenameResponse = z.infer<typeof ProjectRenameResponseSchema>;
export type ProjectIconSetResponse = z.infer<typeof ProjectIconSetResponseSchema>;
export type ProjectRemoveResponse = z.infer<typeof ProjectRemoveResponseSchema>;
export type ProjectDeleteInspectResponse = z.infer<typeof ProjectDeleteInspectResponseSchema>;
export type ProjectDeleteResponse = z.infer<typeof ProjectDeleteResponseSchema>;
export type WorkspaceTitleSetResponse = z.infer<typeof WorkspaceTitleSetResponseSchema>;
export type WorkspaceTitleSetResponsePayload = z.infer<
  typeof WorkspaceTitleSetResponsePayloadSchema
>;
export type WorkspacePinSetResponse = z.infer<typeof WorkspacePinSetResponseSchema>;
export type WorkspacePinSetResponsePayload = z.infer<typeof WorkspacePinSetResponsePayloadSchema>;
export type WorkspaceRecoveryState = z.infer<typeof WorkspaceRecoveryStateSchema>;
export type SessionReferenceResolveResponse = z.infer<typeof SessionReferenceResolveResponseSchema>;
export type SessionReferenceTargetPayload = z.infer<typeof SessionReferenceTargetPayloadSchema>;
export type WorkspaceRecoveryInspectResponse = z.infer<
  typeof WorkspaceRecoveryInspectResponseSchema
>;
export type WorkspaceRecoveryRestoreResponse = z.infer<
  typeof WorkspaceRecoveryRestoreResponseSchema
>;
export type WorkspaceCreateRequest = z.infer<typeof WorkspaceCreateRequestSchema>;
export type WorkspaceCreateResponse = z.infer<typeof WorkspaceCreateResponseSchema>;
export type ProjectRenameResponsePayload = z.infer<typeof ProjectRenameResponsePayloadSchema>;
export type ProjectRemoveResponsePayload = z.infer<typeof ProjectRemoveResponsePayloadSchema>;
export type WaitForFinishResponseMessage = z.infer<typeof WaitForFinishResponseMessageSchema>;
export type AgentPermissionRequestMessage = z.infer<typeof AgentPermissionRequestMessageSchema>;
export type AgentPermissionResolvedMessage = z.infer<typeof AgentPermissionResolvedMessageSchema>;
export type AgentDeletedMessage = z.infer<typeof AgentDeletedMessageSchema>;
export type ListProviderModelsResponseMessage = z.infer<
  typeof ListProviderModelsResponseMessageSchema
>;
export type ListProviderModesResponseMessage = z.infer<
  typeof ListProviderModesResponseMessageSchema
>;
export type ListProviderFeaturesResponseMessage = z.infer<
  typeof ListProviderFeaturesResponseMessageSchema
>;
export type ListAvailableProvidersResponse = z.infer<typeof ListAvailableProvidersResponseSchema>;
export type DaemonGetStatusResponse = z.infer<typeof DaemonGetStatusResponseSchema>;
export type DaemonHostGetMetricsResponse = z.infer<typeof DaemonHostGetMetricsResponseSchema>;
export type DaemonStorageListResponse = z.infer<typeof DaemonStorageListResponseSchema>;
export type DaemonStorageCleanResponse = z.infer<typeof DaemonStorageCleanResponseSchema>;
export type DaemonSkillsListResponse = z.infer<typeof DaemonSkillsListResponseSchema>;
export type DaemonSkillsSetEnabledResponse = z.infer<typeof DaemonSkillsSetEnabledResponseSchema>;
export type DaemonSkillsGetContentResponse = z.infer<typeof DaemonSkillsGetContentResponseSchema>;
export type DaemonGetPairingOfferResponse = z.infer<typeof DaemonGetPairingOfferResponseSchema>;
export type DaemonGetSecurityPostureResponse = z.infer<
  typeof DaemonGetSecurityPostureResponseSchema
>;
export type DaemonSetSecurityFindingAcknowledgedResponse = z.infer<
  typeof DaemonSetSecurityFindingAcknowledgedResponseSchema
>;
export type AuthDeviceSetRoleRequest = z.infer<typeof AuthDeviceSetRoleRequestSchema>;
export type AuthDeviceSetRoleResponse = z.infer<typeof AuthDeviceSetRoleResponseSchema>;
export type DaemonConfigReloadResponse = z.infer<typeof DaemonConfigReloadResponseSchema>;
export type DiagnosticsResponse = z.infer<typeof DiagnosticsResponseSchema>;
export type GetProvidersSnapshotResponseMessage = z.infer<
  typeof GetProvidersSnapshotResponseMessageSchema
>;
export type ProvidersSnapshotUpdateMessage = z.infer<typeof ProvidersSnapshotUpdateMessageSchema>;
export type RefreshProvidersSnapshotResponseMessage = z.infer<
  typeof RefreshProvidersSnapshotResponseMessageSchema
>;
export type ProviderDiagnosticResponseMessage = z.infer<
  typeof ProviderDiagnosticResponseMessageSchema
>;
export type ProviderUsageTone = z.infer<typeof ProviderUsageToneSchema>;
export type ProviderUsageStatus = z.infer<typeof ProviderUsageStatusSchema>;
export type ProviderUsage = z.infer<typeof ProviderUsageSchema>;
export type ProviderUsageWindow = z.infer<typeof ProviderUsageWindowSchema>;
export type ProviderUsageBalance = z.infer<typeof ProviderUsageBalanceSchema>;
export type ProviderUsageDetail = z.infer<typeof ProviderUsageDetailSchema>;
export type ProviderUsageListResponseMessage = z.infer<
  typeof ProviderUsageListResponseMessageSchema
>;

export type ProviderUpdateStatus = z.infer<typeof ProviderUpdateStatusSchema>;
export type ProviderUpdateEntry = z.infer<typeof ProviderUpdateEntrySchema>;
export type ProviderUpdatePreferences = z.infer<typeof ProviderUpdatePreferencesSchema>;
export type ProviderUpdateCheckRequestMessage = z.infer<
  typeof ProviderUpdateCheckRequestMessageSchema
>;
export type ProviderUpdateCheckResponseMessage = z.infer<
  typeof ProviderUpdateCheckResponseMessageSchema
>;
export type ProviderUpdateInstallRequestMessage = z.infer<
  typeof ProviderUpdateInstallRequestMessageSchema
>;
export type ProviderUpdateInstallResponseMessage = z.infer<
  typeof ProviderUpdateInstallResponseMessageSchema
>;
export type ProviderUpdateSetPreferencesRequestMessage = z.infer<
  typeof ProviderUpdateSetPreferencesRequestMessageSchema
>;
export type ProviderUpdateSetPreferencesResponseMessage = z.infer<
  typeof ProviderUpdateSetPreferencesResponseMessageSchema
>;

export type ProviderAccountListRequestMessage = z.infer<
  typeof ProviderAccountListRequestMessageSchema
>;
export type ProviderAccountCreateRequestMessage = z.infer<
  typeof ProviderAccountCreateRequestMessageSchema
>;
export type ProviderAccountDeleteRequestMessage = z.infer<
  typeof ProviderAccountDeleteRequestMessageSchema
>;
export type ProviderAccountSetActiveRequestMessage = z.infer<
  typeof ProviderAccountSetActiveRequestMessageSchema
>;
export type ProviderAccountListResponseMessage = z.infer<
  typeof ProviderAccountListResponseMessageSchema
>;
export type ProviderAccountCreateResponseMessage = z.infer<
  typeof ProviderAccountCreateResponseMessageSchema
>;
export type ProviderAccountDeleteResponseMessage = z.infer<
  typeof ProviderAccountDeleteResponseMessageSchema
>;
export type ProviderAccountSetActiveResponseMessage = z.infer<
  typeof ProviderAccountSetActiveResponseMessageSchema
>;
export type ProviderAccountSetEnabledRequestMessage = z.infer<
  typeof ProviderAccountSetEnabledRequestMessageSchema
>;
export type ProviderAccountSetEnabledResponseMessage = z.infer<
  typeof ProviderAccountSetEnabledResponseMessageSchema
>;
export type ProviderAccountRenameRequestMessage = z.infer<
  typeof ProviderAccountRenameRequestMessageSchema
>;
export type ProviderAccountSignOutRequestMessage = z.infer<
  typeof ProviderAccountSignOutRequestMessageSchema
>;
export type ProviderAccountExportRequestMessage = z.infer<
  typeof ProviderAccountExportRequestMessageSchema
>;
export type ProviderAccountImportRequestMessage = z.infer<
  typeof ProviderAccountImportRequestMessageSchema
>;
export type ProviderAccountSetAllowedModelsRequestMessage = z.infer<
  typeof ProviderAccountSetAllowedModelsRequestMessageSchema
>;
export type ProviderAccountRenameResponseMessage = z.infer<
  typeof ProviderAccountRenameResponseMessageSchema
>;
export type ProviderAccountSignOutResponseMessage = z.infer<
  typeof ProviderAccountSignOutResponseMessageSchema
>;
export type ProviderAccountExportResponseMessage = z.infer<
  typeof ProviderAccountExportResponseMessageSchema
>;
export type ProviderAccountImportResponseMessage = z.infer<
  typeof ProviderAccountImportResponseMessageSchema
>;
export type ProviderAccountSetAllowedModelsResponseMessage = z.infer<
  typeof ProviderAccountSetAllowedModelsResponseMessageSchema
>;
export type ProviderAccountSetPreferencesRequestMessage = z.infer<
  typeof ProviderAccountSetPreferencesRequestMessageSchema
>;
export type ProviderAccountSetPreferencesResponseMessage = z.infer<
  typeof ProviderAccountSetPreferencesResponseMessageSchema
>;
export type ProviderAccountLoginStartRequestMessage = z.infer<
  typeof ProviderAccountLoginStartRequestMessageSchema
>;
export type ProviderAccountLoginSubmitRequestMessage = z.infer<
  typeof ProviderAccountLoginSubmitRequestMessageSchema
>;
export type ProviderAccountLoginCancelRequestMessage = z.infer<
  typeof ProviderAccountLoginCancelRequestMessageSchema
>;
export type ProviderAccountLoginStartResponseMessage = z.infer<
  typeof ProviderAccountLoginStartResponseMessageSchema
>;
export type ProviderAccountLoginSubmitResponseMessage = z.infer<
  typeof ProviderAccountLoginSubmitResponseMessageSchema
>;
export type ProviderAccountLoginCancelResponseMessage = z.infer<
  typeof ProviderAccountLoginCancelResponseMessageSchema
>;
export type ProviderAccountLoginEventMessage = z.infer<
  typeof ProviderAccountLoginEventMessageSchema
>;
export type ProviderAccountResponsePayload = z.infer<typeof ProviderAccountResponsePayloadSchema>;
export type ChatCreateResponse = z.infer<typeof ChatCreateResponseSchema>;
export type ChatListResponse = z.infer<typeof ChatListResponseSchema>;
export type ChatInspectResponse = z.infer<typeof ChatInspectResponseSchema>;
export type ChatDeleteResponse = z.infer<typeof ChatDeleteResponseSchema>;
export type ChatPostResponse = z.infer<typeof ChatPostResponseSchema>;
export type ChatReadResponse = z.infer<typeof ChatReadResponseSchema>;
export type ChatWaitResponse = z.infer<typeof ChatWaitResponseSchema>;
export type LoopRunResponse = z.infer<typeof LoopRunResponseSchema>;
export type LoopListResponse = z.infer<typeof LoopListResponseSchema>;
export type LoopInspectResponse = z.infer<typeof LoopInspectResponseSchema>;
export type LoopLogsResponse = z.infer<typeof LoopLogsResponseSchema>;
export type LoopStopResponse = z.infer<typeof LoopStopResponseSchema>;

// Type exports for payload types
export type ActivityLogPayload = z.infer<typeof ActivityLogPayloadSchema>;

// Type exports for inbound message types
export type VoiceAudioChunkMessage = z.infer<typeof VoiceAudioChunkMessageSchema>;
export type FetchAgentsRequestMessage = z.infer<typeof FetchAgentsRequestMessageSchema>;
export type FetchAgentHistoryRequestMessage = z.infer<typeof FetchAgentHistoryRequestMessageSchema>;
export type FetchRecentProviderSessionsRequestMessage = z.infer<
  typeof FetchRecentProviderSessionsRequestMessageSchema
>;
export type FetchWorkspacesRequestMessage = z.infer<typeof FetchWorkspacesRequestMessageSchema>;
export type ProjectListRequestMessage = z.infer<typeof ProjectListRequestMessageSchema>;
export type FetchAgentRequestMessage = z.infer<typeof FetchAgentRequestMessageSchema>;
export type AgentForkContextRequestMessage = z.infer<typeof AgentForkContextRequestMessageSchema>;
export type SendAgentMessageRequest = z.infer<typeof SendAgentMessageRequestSchema>;
export type WaitForFinishRequest = z.infer<typeof WaitForFinishRequestSchema>;
export type DictationStreamStartMessage = z.infer<typeof DictationStreamStartMessageSchema>;
export type DictationStreamChunkMessage = z.infer<typeof DictationStreamChunkMessageSchema>;
export type DictationStreamFinishMessage = z.infer<typeof DictationStreamFinishMessageSchema>;
export type DictationStreamCancelMessage = z.infer<typeof DictationStreamCancelMessageSchema>;
export type CreateAgentRequestMessage = z.infer<typeof CreateAgentRequestMessageSchema>;
export type AgentAttachment = z.infer<typeof AgentAttachmentSchema>;
export type ForgeChangeRequestAttachment = z.infer<typeof ForgeChangeRequestAttachmentSchema>;
export type ForgeIssueAttachment = z.infer<typeof ForgeIssueAttachmentSchema>;
export type UploadedFileAttachment = z.infer<typeof UploadedFileAttachmentSchema>;
export type FirstAgentContext = z.infer<typeof FirstAgentContextSchema>;
export type ReviewAttachment = z.infer<typeof ReviewAttachmentSchema>;
export type ListProviderModelsRequestMessage = z.infer<
  typeof ListProviderModelsRequestMessageSchema
>;
export type ListProviderModesRequestMessage = z.infer<typeof ListProviderModesRequestMessageSchema>;
export type ListProviderFeaturesRequestMessage = z.infer<
  typeof ListProviderFeaturesRequestMessageSchema
>;
export type ListAvailableProvidersRequestMessage = z.infer<
  typeof ListAvailableProvidersRequestMessageSchema
>;
export type GetProvidersSnapshotRequestMessage = z.infer<
  typeof GetProvidersSnapshotRequestMessageSchema
>;
export type RefreshProvidersSnapshotRequestMessage = z.infer<
  typeof RefreshProvidersSnapshotRequestMessageSchema
>;
export type ProviderDiagnosticRequestMessage = z.infer<
  typeof ProviderDiagnosticRequestMessageSchema
>;
export type ChatCreateRequest = z.infer<typeof ChatCreateRequestSchema>;
export type ChatListRequest = z.infer<typeof ChatListRequestSchema>;
export type ChatInspectRequest = z.infer<typeof ChatInspectRequestSchema>;
export type ChatDeleteRequest = z.infer<typeof ChatDeleteRequestSchema>;
export type ChatPostRequest = z.infer<typeof ChatPostRequestSchema>;
export type ChatReadRequest = z.infer<typeof ChatReadRequestSchema>;
export type ChatWaitRequest = z.infer<typeof ChatWaitRequestSchema>;
export type LoopRunRequest = z.infer<typeof LoopRunRequestSchema>;
export type LoopListRequest = z.infer<typeof LoopListRequestSchema>;
export type LoopInspectRequest = z.infer<typeof LoopInspectRequestSchema>;
export type LoopLogsRequest = z.infer<typeof LoopLogsRequestSchema>;
export type LoopStopRequest = z.infer<typeof LoopStopRequestSchema>;
export type ResumeAgentRequestMessage = z.infer<typeof ResumeAgentRequestMessageSchema>;
export type DeleteAgentRequestMessage = z.infer<typeof DeleteAgentRequestMessageSchema>;
export type UpdateAgentRequestMessage = z.infer<typeof UpdateAgentRequestMessageSchema>;
export type ProjectIconSource = z.infer<typeof ProjectIconSourceSchema>;
export type ProjectRenameRequest = z.infer<typeof ProjectRenameRequestSchema>;
export type ProjectIconSetRequest = z.infer<typeof ProjectIconSetRequestSchema>;
export type ProjectRemoveRequest = z.infer<typeof ProjectRemoveRequestSchema>;
export type ProjectDeleteInspectRequest = z.infer<typeof ProjectDeleteInspectRequestSchema>;
export type ProjectDeleteRequest = z.infer<typeof ProjectDeleteRequestSchema>;
export type WorkspaceTitleSetRequest = z.infer<typeof WorkspaceTitleSetRequestSchema>;
export type WorkspacePinSetRequest = z.infer<typeof WorkspacePinSetRequestSchema>;
export type WorkspaceRecoveryInspectRequest = z.infer<typeof WorkspaceRecoveryInspectRequestSchema>;
export type SessionReferenceResolveRequest = z.infer<typeof SessionReferenceResolveRequestSchema>;
export type WorkspaceRecoveryRestoreRequest = z.infer<typeof WorkspaceRecoveryRestoreRequestSchema>;
export type SetAgentModeRequestMessage = z.infer<typeof SetAgentModeRequestMessageSchema>;
export type SetAgentModelRequestMessage = z.infer<typeof SetAgentModelRequestMessageSchema>;
export type SetAgentThinkingRequestMessage = z.infer<typeof SetAgentThinkingRequestMessageSchema>;
export type SetAgentFeatureRequestMessage = z.infer<typeof SetAgentFeatureRequestMessageSchema>;
export type AgentConfigApplyRequestMessage = z.infer<typeof AgentConfigApplyRequestMessageSchema>;
export type AgentProviderAccountTransferRequestMessage = z.infer<
  typeof AgentProviderAccountTransferRequestMessageSchema
>;
export type AgentCleanCutRequestMessage = z.infer<typeof AgentCleanCutRequestMessageSchema>;
export type AgentDetachRequestMessage = z.infer<typeof AgentDetachRequestMessageSchema>;
export type AgentMarkUnreadRequestMessage = z.infer<typeof AgentMarkUnreadRequestMessageSchema>;
export type AgentCancelAutoResumeRequestMessage = z.infer<
  typeof AgentCancelAutoResumeRequestMessageSchema
>;
export type AgentPermissionResponseMessage = z.infer<typeof AgentPermissionResponseMessageSchema>;
export type CheckoutStatusRequest = z.infer<typeof CheckoutStatusRequestSchema>;
export type CheckoutStatusResponse = z.infer<typeof CheckoutStatusResponseSchema>;
export type CheckoutStatusUpdate = z.infer<typeof CheckoutStatusUpdateSchema>;
export type SubscribeCheckoutDiffRequest = z.infer<typeof SubscribeCheckoutDiffRequestSchema>;
export type UnsubscribeCheckoutDiffRequest = z.infer<typeof UnsubscribeCheckoutDiffRequestSchema>;
export type SubscribeCheckoutDiffResponse = z.infer<typeof SubscribeCheckoutDiffResponseSchema>;
export type CheckoutDiffUpdate = z.infer<typeof CheckoutDiffUpdateSchema>;
export type CheckoutCommitRequest = z.infer<typeof CheckoutCommitRequestSchema>;
export type CheckoutCommitResponse = z.infer<typeof CheckoutCommitResponseSchema>;
export type CheckoutMergeRequest = z.infer<typeof CheckoutMergeRequestSchema>;
export type CheckoutMergeResponse = z.infer<typeof CheckoutMergeResponseSchema>;
export type CheckoutMergeFromBaseRequest = z.infer<typeof CheckoutMergeFromBaseRequestSchema>;
export type CheckoutMergeFromBaseResponse = z.infer<typeof CheckoutMergeFromBaseResponseSchema>;
export type CheckoutPullRequest = z.infer<typeof CheckoutPullRequestSchema>;
export type CheckoutPullResponse = z.infer<typeof CheckoutPullResponseSchema>;
export type CheckoutPushRequest = z.infer<typeof CheckoutPushRequestSchema>;
export type CheckoutPushResponse = z.infer<typeof CheckoutPushResponseSchema>;
export type CheckoutRefreshRequest = z.infer<typeof CheckoutRefreshRequestSchema>;
export type CheckoutRefreshResponse = z.infer<typeof CheckoutRefreshResponseSchema>;
export type CheckoutDiscardChangesRequest = z.infer<typeof CheckoutDiscardChangesRequestSchema>;
export type CheckoutDiscardChangesResponse = z.infer<typeof CheckoutDiscardChangesResponseSchema>;
export type CheckoutCommitFile = z.infer<typeof CheckoutCommitFileSchema>;
export type CheckoutCommit = z.infer<typeof CheckoutCommitSchema>;
export type CheckoutCommitsListRequest = z.infer<typeof CheckoutCommitsListRequestSchema>;
export type CheckoutCommitsListResponse = z.infer<typeof CheckoutCommitsListResponseSchema>;
export type CheckoutCommitFileDiffRequest = z.infer<typeof CheckoutCommitFileDiffRequestSchema>;
export type CheckoutCommitFileDiffResponse = z.infer<typeof CheckoutCommitFileDiffResponseSchema>;
export type ParsedDiffFile = z.infer<typeof ParsedDiffFileSchema>;
export type CheckoutPrCreateRequest = z.infer<typeof CheckoutPrCreateRequestSchema>;
export type CheckoutPrCreateResponse = z.infer<typeof CheckoutPrCreateResponseSchema>;
export type CheckoutPrMergeRequest = z.infer<typeof CheckoutPrMergeRequestSchema>;
export type CheckoutPrMergeResponse = z.infer<typeof CheckoutPrMergeResponseSchema>;
export type CheckoutPrMergeMethod = z.infer<typeof CheckoutPrMergeRequestSchema>["mergeMethod"];
export type CheckoutCiListRunsRequest = z.infer<typeof CheckoutCiListRunsRequestSchema>;
export type CheckoutCiListRunsResponse = z.infer<typeof CheckoutCiListRunsResponseSchema>;
export type CheckoutStreamsGetGraphRequest = z.infer<typeof CheckoutStreamsGetGraphRequestSchema>;
export type CheckoutStreamsGetGraphResponse = z.infer<typeof CheckoutStreamsGetGraphResponseSchema>;
export type ReleaseStream = z.infer<typeof ReleaseStreamSchema>;
export type ReleaseStreamRelease = z.infer<typeof ReleaseStreamReleaseSchema>;
export type ReleaseStreamPresence = z.infer<typeof ReleaseStreamPresenceSchema>;
export type ReleaseStreamChange = z.infer<typeof ReleaseStreamChangeSchema>;
export type ReleaseStreamFlow = z.infer<typeof ReleaseStreamFlowSchema>;
export type ReleaseStreamEvent = z.infer<typeof ReleaseStreamEventSchema>;
export type ReleaseStreamsConfig = z.infer<typeof ReleaseStreamsConfigSchema>;
export type CheckoutCiDownloadJobLogResponse = z.infer<
  typeof CheckoutCiDownloadJobLogResponseSchema
>;
export type CheckoutCiStartLocalRunRequest = z.infer<typeof CheckoutCiStartLocalRunRequestSchema>;
export type CheckoutCiStartLocalRunResponse = z.infer<typeof CheckoutCiStartLocalRunResponseSchema>;
export type CheckoutCiUpdateLocalRunRequest = z.infer<typeof CheckoutCiUpdateLocalRunRequestSchema>;
export type CheckoutCiUpdateLocalRunResponse = z.infer<
  typeof CheckoutCiUpdateLocalRunResponseSchema
>;
export type CheckoutCiGetLocalRunLogRequest = z.infer<typeof CheckoutCiGetLocalRunLogRequestSchema>;
export type CheckoutCiGetLocalRunLogResponse = z.infer<
  typeof CheckoutCiGetLocalRunLogResponseSchema
>;
export type CiRun = z.infer<typeof CiRunSchema>;
export type CiJob = z.infer<typeof CiJobSchema>;
export type CiRunner = z.infer<typeof CiRunnerSchema>;
export type CiStep = z.infer<typeof CiStepSchema>;
export type CheckoutForgeSetAutoMergeRequest = z.infer<
  typeof CheckoutForgeSetAutoMergeRequestSchema
>;
export type CheckoutForgeSetAutoMergeResponse = z.infer<
  typeof CheckoutForgeSetAutoMergeResponseSchema
>;
export type CheckoutGithubSetAutoMergeRequest = z.infer<
  typeof CheckoutGithubSetAutoMergeRequestSchema
>;
export type CheckoutGithubSetAutoMergeResponse = z.infer<
  typeof CheckoutGithubSetAutoMergeResponseSchema
>;
export type CheckoutForgeGetCheckDetailsRequest = z.infer<
  typeof CheckoutForgeGetCheckDetailsRequestSchema
>;
export type CheckoutGithubGetCheckDetailsRequest = z.infer<
  typeof CheckoutGithubGetCheckDetailsRequestSchema
>;
export type CheckoutCheckDetails = z.infer<typeof CheckoutCheckDetailsSchema>;
export type CheckoutGithubCheckDetails = z.infer<typeof CheckoutGithubCheckDetailsSchema>;
export type CheckoutPipeline = z.infer<typeof CheckoutPipelineSchema>;
export type CheckoutPipelineStage = z.infer<typeof CheckoutPipelineStageSchema>;
export type CheckoutPipelineJob = z.infer<typeof CheckoutPipelineJobSchema>;
export type CheckoutForgeGetCheckDetailsResponse = z.infer<
  typeof CheckoutForgeGetCheckDetailsResponseSchema
>;
export type CheckoutGithubGetCheckDetailsResponse = z.infer<
  typeof CheckoutGithubGetCheckDetailsResponseSchema
>;
export type PullRequestMergeable = z.infer<typeof CheckoutPrStatusSchema>["mergeable"];
export type CheckoutPrStatusRequest = z.infer<typeof CheckoutPrStatusRequestSchema>;
export type CheckoutPrStatusResponse = z.infer<typeof CheckoutPrStatusResponseSchema>;
export type PullRequestTimelineRequest = z.infer<typeof PullRequestTimelineRequestSchema>;
export type PullRequestTimelineItem = z.infer<typeof PullRequestTimelineItemSchema>;
export type PullRequestTimelineResponse = z.infer<typeof PullRequestTimelineResponseSchema>;
export type CheckoutSwitchBranchRequest = z.infer<typeof CheckoutSwitchBranchRequestSchema>;
export type CheckoutSwitchBranchResponse = z.infer<typeof CheckoutSwitchBranchResponseSchema>;
export type CheckoutRenameBranchRequest = z.infer<typeof CheckoutRenameBranchRequestSchema>;
export type CheckoutRenameBranchResponse = z.infer<typeof CheckoutRenameBranchResponseSchema>;
export type StashSaveRequest = z.infer<typeof StashSaveRequestSchema>;
export type StashSaveResponse = z.infer<typeof StashSaveResponseSchema>;
export type StashPopRequest = z.infer<typeof StashPopRequestSchema>;
export type StashPopResponse = z.infer<typeof StashPopResponseSchema>;
export type StashListRequest = z.infer<typeof StashListRequestSchema>;
export type StashListResponse = z.infer<typeof StashListResponseSchema>;
export type StashEntry = z.infer<typeof StashEntrySchema>;
export type ValidateBranchRequest = z.infer<typeof ValidateBranchRequestSchema>;
export type ValidateBranchResponse = z.infer<typeof ValidateBranchResponseSchema>;
export type BranchSuggestionsRequest = z.infer<typeof BranchSuggestionsRequestSchema>;
export type BranchSuggestionsResponse = z.infer<typeof BranchSuggestionsResponseSchema>;
export type ForgeSearchItem = z.infer<typeof ForgeSearchItemSchema>;
export type ForgeSearchKind = "issue" | "change_request";
export type ForgeSearchRequest = z.infer<typeof ForgeSearchRequestSchema>;
export type ForgeSearchResponse = z.infer<typeof ForgeSearchResponseSchema>;
export type GitHubSearchItem = z.infer<typeof GitHubSearchItemSchema>;
export type GitHubSearchKind = z.infer<typeof GitHubSearchKindSchema>;
export type GitHubSearchRequest = z.infer<typeof GitHubSearchRequestSchema>;
export type GitHubSearchResponse = z.infer<typeof GitHubSearchResponseSchema>;
export type ChangeRequestCheckoutSource = z.infer<typeof ChangeRequestCheckoutSourceSchema>;
export type CreateFroggWorktreeRequest = z.infer<typeof CreateFroggWorktreeRequestSchema>;
export type DirectorySuggestionsRequest = z.infer<typeof DirectorySuggestionsRequestSchema>;
export type DirectorySuggestionsResponse = z.infer<typeof DirectorySuggestionsResponseSchema>;
export type FroggWorktreeListRequest = z.infer<typeof FroggWorktreeListRequestSchema>;
export type FroggWorktreeListResponse = z.infer<typeof FroggWorktreeListResponseSchema>;
export type FroggWorktreeArchiveRequest = z.infer<typeof FroggWorktreeArchiveRequestSchema>;
export type FroggWorktreeArchiveResponse = z.infer<typeof FroggWorktreeArchiveResponseSchema>;
export type WorkspaceSetupStatusRequest = z.infer<typeof WorkspaceSetupStatusRequestSchema>;
export type LegacyListAvailableEditorsRequest = z.infer<
  typeof LegacyListAvailableEditorsRequestSchema
>;
export type LegacyOpenInEditorRequest = z.infer<typeof LegacyOpenInEditorRequestSchema>;
export type OpenProjectRequest = z.infer<typeof OpenProjectRequestSchema>;
export type ProjectAddRequest = z.infer<typeof ProjectAddRequestSchema>;
export type ProjectCreateDirectoryRequest = z.infer<typeof ProjectCreateDirectoryRequestSchema>;
export type ProjectCreateDirectoryErrorCode = z.infer<typeof ProjectCreateDirectoryErrorCodeSchema>;
export type WorkspaceGithubSearchRepositoriesRequest = z.infer<
  typeof WorkspaceGithubSearchRepositoriesRequestSchema
>;
export type ProjectGithubCloneRequest = z.infer<typeof ProjectGithubCloneRequestSchema>;
export type ProjectGithubCloneProtocol = z.infer<typeof ProjectGithubCloneProtocolSchema>;
export type ArchiveWorkspaceRequest = z.infer<typeof ArchiveWorkspaceRequestSchema>;
export type WorkspaceClearAttentionRequest = z.infer<typeof WorkspaceClearAttentionRequestSchema>;
export type FileExplorerRequest = z.infer<typeof FileExplorerRequestSchema>;
export type FileExplorerResponse = z.infer<typeof FileExplorerResponseSchema>;
export type FileVersion = z.infer<typeof FileVersionSchema>;
export type FileSubscribeRequest = z.infer<typeof FileSubscribeRequestSchema>;
export type FileSubscribeResponse = z.infer<typeof FileSubscribeResponseSchema>;
export type FileUnsubscribeRequest = z.infer<typeof FileUnsubscribeRequestSchema>;
export type FileUnsubscribeResponse = z.infer<typeof FileUnsubscribeResponseSchema>;
export type FileWriteRequest = z.infer<typeof FileWriteRequestSchema>;
export type FileWriteResponse = z.infer<typeof FileWriteResponseSchema>;
export type FileEntryCreateRequest = z.infer<typeof FileEntryCreateRequestSchema>;
export type FileEntryCreateResponse = z.infer<typeof FileEntryCreateResponseSchema>;
export type FileEntryRenameRequest = z.infer<typeof FileEntryRenameRequestSchema>;
export type FileEntryRenameResponse = z.infer<typeof FileEntryRenameResponseSchema>;
export type FileEntryDuplicateRequest = z.infer<typeof FileEntryDuplicateRequestSchema>;
export type FileEntryDuplicateResponse = z.infer<typeof FileEntryDuplicateResponseSchema>;
export type FileEntryDeleteRequest = z.infer<typeof FileEntryDeleteRequestSchema>;
export type FileEntryDeleteResponse = z.infer<typeof FileEntryDeleteResponseSchema>;
export type FileWriteResult = z.infer<typeof FileWriteResultSchema>;
export type FileUpdate = z.infer<typeof FileUpdateSchema>;
export type ProjectIconRequest = z.infer<typeof ProjectIconRequestSchema>;
export type ProjectIconResponse = z.infer<typeof ProjectIconResponseSchema>;
export type ProjectIconGetRequest = z.infer<typeof ProjectIconGetRequestSchema>;
export type ProjectIconGetResponse = z.infer<typeof ProjectIconGetResponseSchema>;
export type AgentProviderDefinition = z.infer<typeof AgentProviderDefinitionSchema>;
export type AgentProviderDefinitionsListRequest = z.infer<
  typeof AgentProviderDefinitionsListRequestSchema
>;
export type AgentProviderDefinitionsListResponse = z.infer<
  typeof AgentProviderDefinitionsListResponseSchema
>;
export type ProjectIcon = z.infer<typeof ProjectIconSchema>;
export type FileDownloadTokenRequest = z.infer<typeof FileDownloadTokenRequestSchema>;
export type FileDownloadTokenResponse = z.infer<typeof FileDownloadTokenResponseSchema>;
export type FileUploadRequest = z.infer<typeof FileUploadRequestSchema>;
export type FileUploadResponse = z.infer<typeof FileUploadResponseSchema>;
export type RestartServerRequestMessage = z.infer<typeof RestartServerRequestMessageSchema>;
export type ShutdownServerRequestMessage = z.infer<typeof ShutdownServerRequestMessageSchema>;
export type ClearAgentAttentionMessage = z.infer<typeof ClearAgentAttentionMessageSchema>;
export type ClearAgentAttentionResponseMessage = z.infer<
  typeof ClearAgentAttentionResponseMessageSchema
>;
export type ClientHeartbeatMessage = z.infer<typeof ClientHeartbeatMessageSchema>;
export type ListCommandsRequest = z.infer<typeof ListCommandsRequestSchema>;
export type ListCommandsResponse = z.infer<typeof ListCommandsResponseSchema>;
export type RegisterPushTokenMessage = z.infer<typeof RegisterPushTokenMessageSchema>;
export type PushUnregisterRequest = z.infer<typeof PushUnregisterRequestSchema>;
export type PushUnregisterResponse = z.infer<typeof PushUnregisterResponseSchema>;
export type NotificationAudioRequest = z.infer<typeof NotificationAudioRequestSchema>;
export type NotificationAudioResponse = z.infer<typeof NotificationAudioResponseSchema>;
export type NotificationAudio = z.infer<typeof NotificationAudioSchema>;

// Terminal message types
export type ListTerminalsRequest = z.infer<typeof ListTerminalsRequestSchema>;
export type ListTerminalsResponse = z.infer<typeof ListTerminalsResponseSchema>;
export type SubscribeTerminalsRequest = z.infer<typeof SubscribeTerminalsRequestSchema>;
export type UnsubscribeTerminalsRequest = z.infer<typeof UnsubscribeTerminalsRequestSchema>;
export type TerminalsChanged = z.infer<typeof TerminalsChangedSchema>;
export type CreateTerminalRequest = z.infer<typeof CreateTerminalRequestSchema>;
export type CreateTerminalResponse = z.infer<typeof CreateTerminalResponseSchema>;
export type RenameTerminalRequest = z.infer<typeof RenameTerminalRequestSchema>;
export type RenameTerminalResponse = z.infer<typeof RenameTerminalResponseSchema>;
export type StartWorkspaceScriptRequest = z.infer<typeof StartWorkspaceScriptRequestSchema>;
export type StartWorkspaceScriptResponse = z.infer<
  typeof StartWorkspaceScriptResponseMessageSchema
>;
export type SubscribeTerminalRequest = z.infer<typeof SubscribeTerminalRequestSchema>;
export type SubscribeTerminalResponse = z.infer<typeof SubscribeTerminalResponseSchema>;
export type UnsubscribeTerminalRequest = z.infer<typeof UnsubscribeTerminalRequestSchema>;
export type TerminalInput = z.infer<typeof TerminalInputSchema>;
export type TerminalCell = z.infer<typeof TerminalCellSchema>;
export type TerminalCursorStyle = z.infer<typeof TerminalCursorStyleSchema>;
export type TerminalCursor = z.infer<typeof TerminalCursorSchema>;
export type TerminalState = z.infer<typeof TerminalStateSchema>;
export type CloseItemsRequest = z.infer<typeof CloseItemsRequestMessageSchema>;
export type CloseItemsResponse = z.infer<typeof CloseItemsResponseSchema>;
export type KillTerminalRequest = z.infer<typeof KillTerminalRequestSchema>;
export type KillTerminalResponse = z.infer<typeof KillTerminalResponseSchema>;
export type CaptureTerminalRequest = z.infer<typeof CaptureTerminalRequestSchema>;
export type CaptureTerminalResponse = z.infer<typeof CaptureTerminalResponseSchema>;
export type TerminalStreamExit = z.infer<typeof TerminalStreamExitSchema>;

// ============================================================================
// WebSocket Level Messages (wraps session messages)
// ============================================================================

// WebSocket-only messages (not session messages)
export const WSPingMessageSchema = z.object({
  type: z.literal("ping"),
});

export const WSPongMessageSchema = z.object({
  type: z.literal("pong"),
});

export const WSHelloMessageSchema = z.object({
  type: z.literal("hello"),
  clientId: z.string().min(1),
  clientType: z.enum(["mobile", "browser", "cli", "mcp", "hub"]),
  protocolVersion: z.number().int(),
  appVersion: z.string().optional(),
  // COMPAT(sessionPresence): added in v1.6.0. Shown to other participants when
  // the connection has no paired-device credential (loopback / trusted LAN).
  deviceName: z.string().max(120).optional(),
  // COMPAT(relayCredential): added in v1.6.0, remove gate after 2027-09-22.
  // A tunnelled transport (relay) carries no HTTP headers to the daemon, so the
  // client's device credential or daemon password travels inside the hello.
  auth: z.object({ token: z.string().min(1).max(4096) }).optional(),
  capabilities: z
    .object({
      voice: z.boolean().optional(),
      pushNotifications: z.boolean().optional(),
      [CLIENT_CAPS.reasoningMergeEnum]: z.boolean().optional(),
      [CLIENT_CAPS.selectiveAgentTimeline]: z.boolean().optional(),
      [CLIENT_CAPS.customModeIcons]: z.boolean().optional(),
      [CLIENT_CAPS.terminalReflowableSnapshot]: z.boolean().optional(),
      [CLIENT_CAPS.providerSubagents]: z.boolean().optional(),
      [CLIENT_CAPS.projectUpdates]: z.boolean().optional(),
      [CLIENT_CAPS.compactProviderSnapshots]: z.boolean().optional(),
      [CLIENT_CAPS.timelineReplacementInvalidation]: z.boolean().optional(),
      [CLIENT_CAPS.browserHost]: BrowserAutomationHostCapabilitySchema.optional(),
    })
    .passthrough()
    .optional(),
});

export const WSRecordingStateMessageSchema = z.object({
  type: z.literal("recording_state"),
  isRecording: z.boolean(),
});

// Wrapped session message
export const WSSessionInboundSchema = z.object({
  type: z.literal("session"),
  message: SessionInboundMessageSchema,
});

export const WSSessionOutboundSchema = z.object({
  type: z.literal("session"),
  message: SessionOutboundMessageSchema,
});

// Complete WebSocket message schemas
export const WSInboundMessageSchema = z.discriminatedUnion("type", [
  WSPingMessageSchema,
  WSHelloMessageSchema,
  WSRecordingStateMessageSchema,
  WSSessionInboundSchema,
]);

export const WSOutboundMessageSchema = z.discriminatedUnion("type", [
  WSPongMessageSchema,
  WSSessionOutboundSchema,
]);

export type WSInboundMessage = z.infer<typeof WSInboundMessageSchema>;
export type WSOutboundMessage = z.infer<typeof WSOutboundMessageSchema>;
export type WSHelloMessage = z.infer<typeof WSHelloMessageSchema>;

// ============================================================================
// Helper functions for message conversion
// ============================================================================

/**
 * Extract session message from WebSocket message
 * Returns null if message should be handled at WS level only
 */
export function extractSessionMessage(wsMsg: WSInboundMessage): SessionInboundMessage | null {
  if (wsMsg.type === "session") {
    return wsMsg.message;
  }
  // Ping and recording_state are WS-level only
  return null;
}

/**
 * Wrap session message in WebSocket envelope
 */
export function wrapSessionMessage(sessionMsg: SessionOutboundMessage): WSOutboundMessage {
  return {
    type: "session",
    message: sessionMsg,
  };
}

export function parseServerInfoStatusPayload(payload: unknown): ServerInfoStatusPayload | null {
  const parsed = ServerInfoStatusPayloadSchema.safeParse(payload);
  if (!parsed.success) {
    return null;
  }
  return parsed.data;
}

export * from "./device-access-rpc.js";
export * from "./plugins/rpc-schemas.js";
export * from "./todos/rpc-schemas.js";
