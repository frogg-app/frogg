import type { z } from "zod";
import type {
  ProviderAccountExportBundle,
  ProviderAccountPreferences,
} from "@frogg/protocol/provider-accounts";
import { CLIENT_CAPS, type ClientCapability } from "@frogg/protocol/client-capabilities";
import type { AgentAttentionNotificationPayload } from "@frogg/protocol/agent-attention-notification";
import type {
  DeviceRole,
  PresenceReportState,
  PresenceTarget,
} from "@frogg/protocol/device-access";
import type {
  AuthDeviceListResponse,
  AuthDeviceRenameResponse,
  AuthDeviceRevokeResponse,
  AuthPairingCodeCreateResponse,
  AuthPairingRequestDecideResponse,
  AuthPairingRequestListResponse,
  AuthPasswordSetResponse,
  AuthSettingsGetResponse,
  AuthSettingsUpdateResponse,
  PresenceGetResponse,
  PresenceListConnectionsResponse,
  PresenceReportResponse,
} from "@frogg/protocol/device-access-rpc";

type AuthDeviceListPayload = AuthDeviceListResponse["payload"];
type AuthDeviceRenamePayload = AuthDeviceRenameResponse["payload"];
type AuthDeviceRevokePayload = AuthDeviceRevokeResponse["payload"];
type AuthDeviceSetRolePayload = AuthDeviceSetRoleResponse["payload"];
type AuthPairingCodeCreatePayload = AuthPairingCodeCreateResponse["payload"];
type AuthPairingRequestListPayload = AuthPairingRequestListResponse["payload"];
type AuthPairingRequestDecidePayload = AuthPairingRequestDecideResponse["payload"];
type AuthSettingsGetPayload = AuthSettingsGetResponse["payload"];
type AuthSettingsUpdatePayload = AuthSettingsUpdateResponse["payload"];
type AuthPasswordSetPayload = AuthPasswordSetResponse["payload"];
type PresenceReportPayload = PresenceReportResponse["payload"];
type PresenceGetPayload = PresenceGetResponse["payload"];
type PresenceListConnectionsPayload = PresenceListConnectionsResponse["payload"];
import {
  AgentCreateFailedStatusPayloadSchema,
  AgentCreatedStatusPayloadSchema,
  AgentRefreshedStatusPayloadSchema,
  AgentResumedStatusPayloadSchema,
  CheckoutRenameBranchResponseSchema,
  parseServerInfoStatusPayload,
  RenameTerminalResponseSchema,
  RestartRequestedStatusPayloadSchema,
  ShutdownRequestedStatusPayloadSchema,
  DaemonUpdateResponseSchema,
  SessionInboundMessageSchema,
  type ActiveTurnBehavior,
  type NotificationAudio,
  type SteerRefusedBehavior,
  type ServerInfoStatusPayload,
} from "@frogg/protocol/messages";
import type { AuthDeviceSetRoleResponse } from "@frogg/protocol/messages";
import type {
  PluginCatalogEntry,
  PluginContributionSet,
  PluginError,
  PluginInstalled,
  PluginPolicy,
  PluginRepo,
  PluginsChangedMessage,
  PluginsNotifyMessage,
  PluginsEventMessage,
} from "@frogg/protocol/messages";
import type {
  AgentCleanCutFailure,
  AgentCleanCutRequestMessage,
  AgentCleanCutSubagentResult,
} from "@frogg/protocol/messages";
import { validateWSOutboundMessage } from "@frogg/protocol/validation/ws-outbound";
import type {
  CompanionNotebook,
  CompanionSessionStartResponse,
  CompanionConversationOptions,
  AgentStreamEventPayload,
  AgentSnapshotPayload,
  ProjectPlacementPayload,
  AgentPermissionResolvedMessage,
  CreateAgentRequestMessage,
  CreateFroggWorktreeRequest,
  FileDownloadTokenResponse,
  FileUploadResponse,
  FileExplorerResponse,
  FileVersion,
  FileWriteResult,
  FetchAgentTimelineResponseMessage,
  AgentForkContextResponseMessage,
  GitSetupOptions,
  CheckoutStatusResponse,
  CheckoutCommit,
  ParsedDiffFile,
  CheckoutCommitResponse,
  CheckoutMergeResponse,
  CheckoutMergeFromBaseResponse,
  CheckoutPullResponse,
  CheckoutPushResponse,
  CheckoutRefreshResponse,
  CheckoutPrCreateResponse,
  CheckoutPrMergeResponse,
  CheckoutPrMergeMethod,
  CheckoutForgeSetAutoMergeResponse,
  AgentReloadWhenIdleResponse,
  CheckoutCiListRunsResponse,
  CheckoutStreamsGetGraphResponse,
  CheckoutCiDownloadJobLogResponse,
  CheckoutCiStartLocalRunResponse,
  CheckoutCiUpdateLocalRunResponse,
  CheckoutCiGetLocalRunLogResponse,
  CheckoutGithubSetAutoMergeResponse,
  CheckoutForgeGetCheckDetailsResponse,
  CheckoutGithubGetCheckDetailsResponse,
  CheckoutPrStatusResponse,
  PullRequestTimelineResponse,
  CheckoutSwitchBranchResponse,
  StashSaveResponse,
  StashPopResponse,
  StashListResponse,
  ValidateBranchResponse,
  BranchSuggestionsResponse,
  ForgeSearchResponse,
  ForgeSearchRequest,
  GitHubSearchResponse,
  GitHubSearchRequest,
  DirectorySuggestionsResponse,
  FroggWorktreeListResponse,
  FroggWorktreeArchiveResponse,
  ProjectIconSource,
  ProjectIconResponse,
  ProjectIconGetResponse,
  ProjectAddResponse,
  ProjectCreateDirectoryResponse,
  OpenProjectResponseMessage,
  WorkspaceGithubSearchRepositoriesResponse,
  ProjectGithubCloneProtocol,
  ProjectGithubCloneResponse,
  ArchiveWorkspaceResponseMessage,
  WorkspaceSetupStatusResponseMessage,
  ListCommandsResponse,
  ListProviderFeaturesResponseMessage,
  ListProviderModelsResponseMessage,
  ListProviderModesResponseMessage,
  ListAvailableProvidersResponse,
  GetProvidersSnapshotResponseMessage,
  RefreshProvidersSnapshotResponseMessage,
  ProviderDiagnosticResponseMessage,
  ProviderUsageListResponseMessage,
  ProviderUpdateCheckResponseMessage,
  ProviderUpdateInstallResponseMessage,
  ProviderUpdateSetPreferencesResponseMessage,
  ProviderAccountListResponseMessage,
  ProviderAccountCreateResponseMessage,
  ProviderAccountDeleteResponseMessage,
  ProviderAccountSetActiveResponseMessage,
  ProviderAccountRenameResponseMessage,
  ProviderAccountSetEnabledResponseMessage,
  ProviderAccountSignOutResponseMessage,
  ProviderAccountExportResponseMessage,
  ProviderAccountImportResponseMessage,
  ProviderAccountSetAllowedModelsResponseMessage,
  ProviderAccountSetPreferencesResponseMessage,
  ProviderAccountLoginStartResponseMessage,
  ProviderAccountLoginSubmitResponseMessage,
  ProviderAccountLoginCancelResponseMessage,
  DaemonGetStatusResponse,
  DaemonHostGetMetricsResponse,
  DaemonStorageCleanResponse,
  DaemonStorageListResponse,
  DaemonSkillsListResponse,
  DaemonSkillsSetEnabledResponse,
  DaemonSkillsGetContentResponse,
  DaemonGetPairingOfferResponse,
  DaemonGetSecurityPostureResponse,
  DaemonSetSecurityFindingAcknowledgedResponse,
  DaemonConfigReloadResponse,
  DaemonUpdateChannel,
  DaemonUpdateCheckResponse,
  DaemonUpdateGetStatusResponse,
  DaemonBetaChannelGetStatusResponse,
  DaemonBetaChannelInstallResponse,
  DaemonBetaChannelUninstallResponse,
  DaemonBetaChannelStartResponse,
  DaemonDevDaemonCreatePairingCodeResponse,
  DaemonDevDaemonGetStatusResponse,
  DaemonDevDaemonStartResponse,
  DaemonWebUiGetStatusResponse,
  DaemonUpdateStartResponse,
  DiagnosticsResponse,
  AgentRewindResponseMessage,
  AgentDismissFailedPromptResponseMessage,
  AgentBranchResponseMessage,
  AgentDeleteResponseMessage,
  WorktreeAtRisk,
  AgentDataListResponseMessage,
  AgentWorktreeRegisterResponseMessage,
  AgentWorktreeUnregisterResponseMessage,
  ListTerminalsResponse,
  CreateTerminalResponse,
  SubscribeTerminalResponse,
  SubscribeTerminalRequest,
  CloseItemsResponse,
  KillTerminalResponse,
  CaptureTerminalResponse,
  TerminalInput,
  SessionInboundMessage,
  SessionOutboundMessage,
  SendAgentMessageRequest,
  FroggConfigRaw,
  FroggConfigRevision,
  WorkspaceCreateRequest,
  WorkspaceRecoveryState,
  SessionReferenceTargetPayload,
} from "@frogg/protocol/messages";
import type {
  AgentPermissionRequest,
  AgentPermissionResponse,
  AgentPersistenceHandle,
  AgentProviderNotice,
  AgentProvider,
  AgentSessionConfig,
} from "@frogg/protocol/agent-types";
import type {
  AgentConfigApply,
  MutableDaemonConfig,
  MutableDaemonConfigPatch,
} from "@frogg/protocol/messages";
import { isRelayClientWebSocketUrl } from "@frogg/protocol/daemon-endpoints";
import { terminalSubscriptionKey } from "@frogg/protocol/terminal-subscription-key";
import {
  asUint8Array,
  decodeFileTransferFrame,
  encodeFileTransferFrame,
  decodeTerminalStreamFrame,
  FileTransferOpcode,
  TerminalStreamOpcode,
  type FileTransferFrame,
} from "@frogg/protocol/binary-frames/index";
import {
  createRelayE2eeTransportFactory,
  createWebSocketTransportFactory,
  decodeMessageData,
  defaultWebSocketFactory,
  describeTransportClose,
  describeTransportError,
  isHttpUnauthorizedHandshakeError,
  type DaemonTransport,
  type DaemonTransportFactory,
  type WebSocketFactory,
} from "./daemon-client-transport.js";
import { DaemonClientRuntimeMetrics } from "./daemon-client-runtime-metrics.js";
import {
  normalizeListProviderModelsPayload,
  normalizeProviderSnapshotUpdateMessage,
  normalizeProvidersSnapshotPayload,
} from "./compat/normalize-provider-models.js";
import { TerminalStreamRouter, type TerminalStreamEvent } from "./terminal-stream-router.js";
import type {
  BrowserAutomationExecuteRequest,
  BrowserAutomationExecuteResponse,
} from "@frogg/protocol/browser-automation/rpc-schemas";

export type DaemonBetaChannelStatusPayload = DaemonBetaChannelGetStatusResponse["payload"];
export type DaemonDevDaemonStatusPayload = DaemonDevDaemonGetStatusResponse["payload"];
/** A pairing code minted on the development daemon; `error` is set instead on failure. */
export type DaemonDevDaemonPairingCodePayload = DaemonDevDaemonCreatePairingCodeResponse["payload"];
/** Web client status; every web client action answers with it and its own `error`. */
export type DaemonWebUiStatusPayload = DaemonWebUiGetStatusResponse["payload"];
/** Start/stop of the beta or development daemon: `error` is null on success. */
export type DaemonControlResultPayload =
  | DaemonBetaChannelStartResponse["payload"]
  | DaemonDevDaemonStartResponse["payload"];
export type DaemonBetaChannelRunStartPayload =
  | DaemonBetaChannelInstallResponse["payload"]
  | DaemonBetaChannelUninstallResponse["payload"];

export interface Logger {
  debug(obj: object, msg?: string): void;
  info(obj: object, msg?: string): void;
  warn(obj: object, msg?: string): void;
  error(obj: object, msg?: string): void;
}

const consoleLogger: Logger = {
  debug: () => {},
  info: (obj, msg) => console.log(msg, obj),
  warn: (obj, msg) => console.warn(msg, obj),
  error: (obj, msg) => console.error(msg, obj),
};

const perfNow: () => number =
  typeof performance !== "undefined" && typeof performance.now === "function"
    ? () => performance.now()
    : () => Date.now();

const PROJECT_GITHUB_CLONE_TIMEOUT_MS = 5 * 60 * 1000;

interface ImportAgentInputBase {
  cwd?: string;
  workspaceId?: string;
  labels?: Record<string, string>;
}

export type ImportAgentInput =
  | (ImportAgentInputBase & {
      providerId: string;
      providerHandleId: string;
    })
  | (ImportAgentInputBase & {
      provider: AgentProvider;
      sessionId: string;
    });

function normalizePassword(value: string | undefined): string | null {
  if (typeof value !== "string") {
    return null;
  }
  return value.length > 0 ? value : null;
}

function extractCorrelatedResponseIdentity(input: unknown): CorrelatedResponseIdentity | null {
  if (!input || typeof input !== "object") {
    return null;
  }

  const envelope = input as { type?: unknown; message?: unknown };
  if (envelope.type !== "session" || !envelope.message || typeof envelope.message !== "object") {
    return null;
  }

  const message = envelope.message as { type?: unknown; payload?: unknown };
  if (
    typeof message.type !== "string" ||
    !(
      message.type === "rpc_error" ||
      message.type.endsWith("_response") ||
      message.type.endsWith(".response") ||
      message.type.endsWith("/response")
    )
  ) {
    return null;
  }
  if (!message.payload || typeof message.payload !== "object") {
    return null;
  }

  const payload = message.payload as { requestId?: unknown };
  if (typeof payload.requestId !== "string") {
    return null;
  }

  return {
    requestId: payload.requestId,
    responseType: message.type,
  };
}

export type {
  DaemonTransport,
  DaemonTransportFactory,
  WebSocketFactory,
  WebSocketLike,
} from "./daemon-client-transport.js";

export type { TerminalStreamEvent };

/**
 * Structured form of `DaemonClient.lastError` for failures a UI should
 * render in its own words; the English `lastError` stays for logs and
 * diagnostics.
 */
export type DaemonClientErrorInfo =
  | {
      code: "server_identity_mismatch";
      /** The saved host's serverId. */
      expectedServerId: string;
      /** The serverId of the daemon that answered instead. */
      actualServerId: string;
    }
  | {
      /**
       * The daemon refused this client's credentials (WS close 4401). The
       * client stops reconnecting; a new pairing (or password) is needed.
       */
      code: "pairing_required";
      /** True when a credential was presented and rejected, so it is stale. */
      credentialRejected: boolean;
      /** The daemon's close reason, e.g. "Device access revoked". */
      reason: string;
    };

/** WS close code the daemon uses when it refuses a connection's credentials. */
export const DAEMON_AUTH_FAILED_CLOSE_CODE = 4401;
/** Close reason for a rate-limited 4401; transient, so reconnecting is right. */
export const DAEMON_AUTH_RATE_LIMITED_REASON = "Too many failed attempts";

export type ConnectionState =
  | { status: "idle" }
  | { status: "connecting"; attempt: number }
  | { status: "connected" }
  | { status: "disconnected"; reason?: string }
  | { status: "disposed" };

export type DaemonEvent =
  | {
      type: "agent_update";
      agentId: string;
      payload: Extract<SessionOutboundMessage, { type: "agent_update" }>["payload"];
    }
  | {
      type: "workspace_update";
      workspaceId: string;
      payload: Extract<SessionOutboundMessage, { type: "workspace_update" }>["payload"];
    }
  | {
      type: "project.update";
      payload: Extract<SessionOutboundMessage, { type: "project.update" }>["payload"];
    }
  | {
      type: "workspace_setup_progress";
      workspaceId: string;
      payload: Extract<SessionOutboundMessage, { type: "workspace_setup_progress" }>["payload"];
    }
  | {
      type: "agent_stream";
      agentId: string;
      event: AgentStreamEventPayload;
      timestamp: string;
      seq?: number;
      epoch?: string;
    }
  | { type: "status"; payload: { status: string } & Record<string, unknown> }
  | { type: "agent_deleted"; agentId: string }
  | {
      type: "agent_permission_request";
      agentId: string;
      request: AgentPermissionRequest;
    }
  | {
      type: "agent_permission_resolved";
      agentId: string;
      requestId: string;
      resolution: AgentPermissionResponse;
    }
  | {
      type: "providers_snapshot_update";
      payload: Extract<SessionOutboundMessage, { type: "providers_snapshot_update" }>["payload"];
    }
  | { type: "error"; message: string };

export type DaemonEventHandler = (event: DaemonEvent) => void;
export type BrowserAutomationExecuteRequestMessage = BrowserAutomationExecuteRequest;
export type BrowserAutomationExecuteResponseMessage = BrowserAutomationExecuteResponse;

export interface DaemonClientConfig {
  url: string;
  clientId: string;
  clientType?: "mobile" | "browser" | "cli" | "mcp" | "hub";
  appVersion?: string;
  runtimeGeneration?: number | null;
  password?: string;
  /** Shown to other participants in session presence. */
  deviceName?: string;
  authHeader?: string;
  /**
   * The saved host's serverId. A handshake from any other daemon (a different
   * install or product answering on the same address) is refused and retried
   * instead of being adopted as this host.
   */
  expectedServerId?: string;
  suppressSendErrors?: boolean;
  transportFactory?: DaemonTransportFactory;
  webSocketFactory?: WebSocketFactory;
  logger?: Logger;
  connectTimeoutMs?: number;
  e2ee?: {
    enabled?: boolean;
    daemonPublicKeyB64?: string;
  };
  reconnect?: {
    enabled?: boolean;
    baseDelayMs?: number;
    maxDelayMs?: number;
  };
  runtimeMetricsIntervalMs?: number;
  runtimeMetricsWindowMs?: number;
  trace?: DaemonClientTrace;
  capabilities?: Partial<Record<ClientCapability, unknown>>;
}

export interface DaemonClientTrace {
  isEnabled(): boolean;
  beginSection(name: string, args?: Record<string, string>): void;
  endSection(): void;
}

export interface SendMessageOptions {
  messageId?: string;
  activeTurnBehavior?: ActiveTurnBehavior;
  images?: Array<{ data: string; mimeType: string }>;
  attachments?: SendAgentMessageRequest["attachments"];
  /** The sending agent's ID when an agent sends this; see SendAgentMessageRequest. */
  senderAgentId?: string;
  /**
   * For a steer the running turn cannot take now. `wait` holds the request until the message is
   * delivered, with no RPC timeout; `reject` fails at once with an error whose `code` is
   * `"steer_refused"`. A host without the feature ignores it and keeps its older behaviour.
   */
  whenSteerRefused?: SteerRefusedBehavior;
}

/** Message delivery can take as long as the turn the message waits out. */
const WAITING_SEND_TIMEOUT_MS = 24 * 60 * 60 * 1000;

export interface AgentAttentionRequiredNotification {
  agentId: string;
  reason: "finished" | "error" | "permission";
  timestamp: string;
  shouldNotify: boolean;
  notification?: AgentAttentionNotificationPayload;
}

type AgentConfigOverrides = Partial<Omit<AgentSessionConfig, "provider" | "cwd">>;

export interface CreateAgentRequestOptions extends AgentConfigOverrides {
  config?: AgentSessionConfig;
  provider?: AgentProvider;
  cwd?: string;
  env?: CreateAgentRequestMessage["env"];
  workspaceId?: string;
  callerAgentId?: string;
  // COMPAT(agentCreateDetached): ignored by daemons without the feature.
  detached?: boolean;
  // COMPAT(agentGroups): ignored by daemons without the feature.
  group?: string;
  initialPrompt?: string;
  clientMessageId?: string;
  outputSchema?: Record<string, unknown>;
  images?: CreateAgentRequestMessage["images"];
  attachments?: CreateAgentRequestMessage["attachments"];
  git?: GitSetupOptions;
  worktree?: CreateAgentRequestMessage["worktree"];
  autoArchive?: CreateAgentRequestMessage["autoArchive"];
  // COMPAT(agentForkTimelineSeed): ignored by daemons without the feature.
  forkSource?: CreateAgentRequestMessage["forkSource"];
  // COMPAT(createAgentWorktree): low-level old callers may still send the
  // create-agent worktree field. Added in v0.2.0; remove after 2027-01-17.
  worktreeName?: string;
  requestId?: string;
  labels?: Record<string, string>;
}

export interface CreateFroggWorktreeInput extends Pick<
  CreateFroggWorktreeRequest,
  | "cwd"
  | "projectId"
  | "worktreeSlug"
  | "firstAgentContext"
  | "refName"
  | "action"
  | "checkoutSource"
  | "githubPrNumber"
> {}

type CheckoutStatusPayload = CheckoutStatusResponse["payload"];
type SubscribeCheckoutDiffPayload = Extract<
  SessionOutboundMessage,
  { type: "subscribe_checkout_diff_response" }
>["payload"];
type CheckoutDiffPayload = Omit<SubscribeCheckoutDiffPayload, "subscriptionId">;
type CheckoutCommitPayload = CheckoutCommitResponse["payload"];
type CheckoutMergePayload = CheckoutMergeResponse["payload"];
type CheckoutMergeFromBasePayload = CheckoutMergeFromBaseResponse["payload"];
type CheckoutPullPayload = CheckoutPullResponse["payload"];
type CheckoutPushPayload = CheckoutPushResponse["payload"];
type CheckoutRefreshPayload = CheckoutRefreshResponse["payload"];
type CheckoutPrCreatePayload = CheckoutPrCreateResponse["payload"];
type CheckoutPrMergePayload = CheckoutPrMergeResponse["payload"];
type CheckoutForgeSetAutoMergePayload = CheckoutForgeSetAutoMergeResponse["payload"];
type AgentReloadWhenIdlePayload = AgentReloadWhenIdleResponse["payload"];

/** A plugins.* RPC that answered with `payload.error`. `code` is one of the contract codes. */
export class PluginRequestError extends Error {
  readonly code: string;
  readonly capabilities: string[] | undefined;
  constructor(error: PluginError) {
    super(error.message);
    this.name = "PluginRequestError";
    this.code = error.code;
    this.capabilities = error.capabilities;
  }
}

function unwrapPluginPayload<T extends { requestId: string; error: PluginError | null }>(
  payload: T,
): Omit<T, "requestId" | "error"> {
  if (payload.error) {
    throw new PluginRequestError(payload.error);
  }
  const { requestId: _requestId, error: _error, ...rest } = payload;
  return rest;
}

export type PluginsChangedEvent = PluginsChangedMessage["payload"];
export type PluginsNotifyEvent = PluginsNotifyMessage["payload"];
export type PluginsEvent = PluginsEventMessage["payload"];
export type {
  PluginCatalogEntry,
  PluginContributionSet,
  PluginInstalled,
  PluginPolicy,
  PluginRepo,
};
export type CheckoutCiListRunsPayload = CheckoutCiListRunsResponse["payload"];
export type CheckoutStreamsGetGraphPayload = CheckoutStreamsGetGraphResponse["payload"];
type CheckoutGithubSetAutoMergePayload = CheckoutGithubSetAutoMergeResponse["payload"];
type CheckoutForgeGetCheckDetailsPayload = CheckoutForgeGetCheckDetailsResponse["payload"];
type CheckoutGithubGetCheckDetailsPayload = CheckoutGithubGetCheckDetailsResponse["payload"];
type CheckoutPrStatusPayload = CheckoutPrStatusResponse["payload"];
type PullRequestTimelinePayload = PullRequestTimelineResponse["payload"];
type CheckoutSwitchBranchPayload = CheckoutSwitchBranchResponse["payload"];
export type RenameBranchResult = z.infer<typeof CheckoutRenameBranchResponseSchema>["payload"];
type StashSavePayload = StashSaveResponse["payload"];
type StashPopPayload = StashPopResponse["payload"];
type StashListPayload = StashListResponse["payload"];
type ValidateBranchPayload = ValidateBranchResponse["payload"];
type BranchSuggestionsPayload = BranchSuggestionsResponse["payload"];
type ForgeSearchPayload = ForgeSearchResponse["payload"];
type GitHubSearchPayload = GitHubSearchResponse["payload"];
type DirectorySuggestionsPayload = DirectorySuggestionsResponse["payload"];
type FroggWorktreeListPayload = FroggWorktreeListResponse["payload"];
type FroggWorktreeArchivePayload = FroggWorktreeArchiveResponse["payload"];
type CreateFroggWorktreePayload = Extract<
  SessionOutboundMessage,
  { type: "create_frogg_worktree_response" }
>["payload"];
type WorkspaceCreatePayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.create.response" }
>["payload"];
type FileExplorerPayload = FileExplorerResponse["payload"];
export type FileExplorerDirectoryPayload = NonNullable<FileExplorerPayload["directory"]>;
type LegacyFileExplorerFilePayload = NonNullable<FileExplorerPayload["file"]>;
export interface FileReadResult {
  bytes: Uint8Array;
  mime: string;
  size: number;
  path: string;
  kind: LegacyFileExplorerFilePayload["kind"];
  modifiedAt: string;
  revision?: string;
}
export interface FileUploadInput {
  fileName: string;
  mimeType: string;
  bytes: Uint8Array | ArrayBuffer;
  modifiedAt?: string;
  requestId?: string;
  chunkSize?: number;
}
export type FileUploadResult = FileUploadResponse["payload"];
type FileDownloadTokenPayload = FileDownloadTokenResponse["payload"];
type ListProviderFeaturesPayload = ListProviderFeaturesResponseMessage["payload"];
type ListProviderModelsPayload = ListProviderModelsResponseMessage["payload"];
type ListProviderModesPayload = ListProviderModesResponseMessage["payload"];
type ListAvailableProvidersPayload = ListAvailableProvidersResponse["payload"];
type GetProvidersSnapshotPayload = GetProvidersSnapshotResponseMessage["payload"];
type RefreshProvidersSnapshotPayload = RefreshProvidersSnapshotResponseMessage["payload"];
type ProviderDiagnosticPayload = ProviderDiagnosticResponseMessage["payload"];
type ProviderUsageListPayload = ProviderUsageListResponseMessage["payload"];
type ProviderUpdateCheckPayload = ProviderUpdateCheckResponseMessage["payload"];
type ProviderUpdateInstallPayload = ProviderUpdateInstallResponseMessage["payload"];
type ProviderUpdateSetPreferencesPayload = ProviderUpdateSetPreferencesResponseMessage["payload"];
type ProviderAccountListPayload = ProviderAccountListResponseMessage["payload"];
type ProviderAccountCreatePayload = ProviderAccountCreateResponseMessage["payload"];
type ProviderAccountDeletePayload = ProviderAccountDeleteResponseMessage["payload"];
type ProviderAccountSetActivePayload = ProviderAccountSetActiveResponseMessage["payload"];
type ProviderAccountRenamePayload = ProviderAccountRenameResponseMessage["payload"];
type ProviderAccountSetEnabledPayload = ProviderAccountSetEnabledResponseMessage["payload"];
type ProviderAccountSignOutPayload = ProviderAccountSignOutResponseMessage["payload"];
type ProviderAccountExportPayload = ProviderAccountExportResponseMessage["payload"];
type ProviderAccountImportPayload = ProviderAccountImportResponseMessage["payload"];
type ProviderAccountSetAllowedModelsPayload =
  ProviderAccountSetAllowedModelsResponseMessage["payload"];
type ProviderAccountSetPreferencesPayload = ProviderAccountSetPreferencesResponseMessage["payload"];
type ProviderAccountLoginStartPayload = ProviderAccountLoginStartResponseMessage["payload"];
type ProviderAccountLoginSubmitPayload = ProviderAccountLoginSubmitResponseMessage["payload"];
type ProviderAccountLoginCancelPayload = ProviderAccountLoginCancelResponseMessage["payload"];
type DaemonStatusPayload = DaemonGetStatusResponse["payload"];
type DaemonHostMetricsPayload = DaemonHostGetMetricsResponse["payload"];
type DaemonStorageListPayload = DaemonStorageListResponse["payload"];
type DaemonSkillsListPayload = DaemonSkillsListResponse["payload"];
type DaemonSkillsSetEnabledPayload = DaemonSkillsSetEnabledResponse["payload"];
type DaemonSkillsGetContentPayload = DaemonSkillsGetContentResponse["payload"];
type DaemonStorageCleanPayload = DaemonStorageCleanResponse["payload"];
type DaemonPairingOfferPayload = DaemonGetPairingOfferResponse["payload"];
type DaemonSecurityPosturePayload = DaemonGetSecurityPostureResponse["payload"];
type DaemonSecurityAcknowledgePayload = DaemonSetSecurityFindingAcknowledgedResponse["payload"];
type CheckoutCiDownloadJobLogPayload = CheckoutCiDownloadJobLogResponse["payload"];
type CheckoutCiStartLocalRunPayload = CheckoutCiStartLocalRunResponse["payload"];
type CheckoutCiUpdateLocalRunPayload = CheckoutCiUpdateLocalRunResponse["payload"];
type CheckoutCiGetLocalRunLogPayload = CheckoutCiGetLocalRunLogResponse["payload"];
type DiagnosticsPayload = DiagnosticsResponse["payload"];
type ReadProjectConfigPayload = Extract<
  SessionOutboundMessage,
  { type: "read_project_config_response" }
>["payload"];
type WriteProjectConfigPayload = Extract<
  SessionOutboundMessage,
  { type: "write_project_config_response" }
>["payload"];

type ListCommandsPayload = ListCommandsResponse["payload"];
type ListCommandsDraftConfig = Pick<
  AgentSessionConfig,
  "provider" | "cwd" | "modeId" | "model" | "thinkingOptionId" | "featureValues"
>;
export interface WriteProjectConfigInput {
  repoRoot: string;
  config: FroggConfigRaw;
  expectedRevision: FroggConfigRevision | null;
  requestId?: string;
}
interface ListCommandsOptions {
  agentId: string;
  requestId?: string;
  draftConfig?: ListCommandsDraftConfig;
}
type LegacyListCommandsOptions = Omit<ListCommandsOptions, "agentId">;
type SetVoiceModePayload = Extract<
  SessionOutboundMessage,
  { type: "set_voice_mode_response" }
>["payload"];
type DictationFinishAcceptedPayload = Extract<
  SessionOutboundMessage,
  { type: "dictation_stream_finish_accepted" }
>["payload"];
type AgentPermissionResolvedPayload = AgentPermissionResolvedMessage["payload"];
type ListTerminalsPayload = ListTerminalsResponse["payload"];
type CreateTerminalPayload = CreateTerminalResponse["payload"];
export type RenameTerminalResult = z.infer<typeof RenameTerminalResponseSchema>["payload"];
type SubscribeTerminalPayload = SubscribeTerminalResponse["payload"];
type CloseItemsPayload = CloseItemsResponse["payload"];
type KillTerminalPayload = KillTerminalResponse["payload"];
type CaptureTerminalPayload = CaptureTerminalResponse["payload"];
export type FetchAgentTimelinePayload = FetchAgentTimelineResponseMessage["payload"];
export type AgentForkContextPayload = AgentForkContextResponseMessage["payload"];

export type FetchAgentTimelineDirection = FetchAgentTimelinePayload["direction"];
export type FetchAgentTimelineProjection = FetchAgentTimelinePayload["projection"];
export type FetchAgentTimelineCursor = NonNullable<FetchAgentTimelinePayload["startCursor"]>;
export interface FetchAgentOptions {
  agentId: string;
  requestId?: string;
  timeout?: number;
}
type LegacyFetchAgentOptions = Omit<FetchAgentOptions, "agentId">;
export interface FetchAgentTimelineOptions {
  direction?: FetchAgentTimelineDirection;
  cursor?: FetchAgentTimelineCursor;
  limit?: number;
  projection?: FetchAgentTimelineProjection;
  mergeWindow?: boolean;
  requestId?: string;
  timeout?: number;
}

export type AgentTimelinePromptIndexPayload = Extract<
  SessionOutboundMessage,
  { type: "agent.timeline.list_prompts.response" }
>["payload"];

export type AgentTimelineSearchPayload = Extract<
  SessionOutboundMessage,
  { type: "agent.timeline.search.response" }
>["payload"];

export type ProviderAgentDefinitionsListPayload = Extract<
  SessionOutboundMessage,
  { type: "agent.provider_definitions.list.response" }
>["payload"];

export type ProviderSubagentListPayload = Extract<
  SessionOutboundMessage,
  { type: "agent.provider_subagents.list.response" }
>["payload"];
export type ProviderSubagentTimelinePayload = Extract<
  SessionOutboundMessage,
  { type: "agent.provider_subagents.timeline.get.response" }
>["payload"];
export interface FetchProviderSubagentTimelineOptions {
  direction?: ProviderSubagentTimelinePayload["direction"];
  cursor?: FetchAgentTimelineCursor;
  limit?: number;
  requestId?: string;
  timeout?: number;
}

// COMPAT(daemon-client-object-options): added in v0.1.102; remove after
// 2026-12-29 once SDK callers have migrated to object parameters.
function normalizeFetchAgentOptions(
  input: FetchAgentOptions | string,
  legacyOptions?: LegacyFetchAgentOptions | string,
): FetchAgentOptions {
  if (typeof input !== "string") {
    return input;
  }
  if (typeof legacyOptions === "string") {
    return { agentId: input, requestId: legacyOptions };
  }
  return { agentId: input, ...legacyOptions };
}

function normalizeListCommandsOptions(
  input: ListCommandsOptions | string,
  legacyOptions?: LegacyListCommandsOptions | string,
): ListCommandsOptions {
  if (typeof input !== "string") {
    return input;
  }
  if (typeof legacyOptions === "string") {
    return { agentId: input, requestId: legacyOptions };
  }
  return { agentId: input, ...legacyOptions };
}
// COMPAT(agentBranchLaunch): daemons without the feature ignore everything but workspaceId.
export interface AgentBranchLaunchOptions {
  workspaceId?: string;
  title?: string;
  modeId?: string;
  labels?: Record<string, string>;
  env?: Record<string, string>;
  requireIdle?: boolean;
}

export interface AgentForkContextOptions {
  boundaryCursor?: FetchAgentTimelineCursor;
  boundaryMessageId?: string;
  requestId?: string;
}

type AgentRefreshedStatusPayload = z.infer<typeof AgentRefreshedStatusPayloadSchema>;
type RestartRequestedStatusPayload = z.infer<typeof RestartRequestedStatusPayloadSchema>;
type ShutdownRequestedStatusPayload = z.infer<typeof ShutdownRequestedStatusPayloadSchema>;
export interface ShutdownServerOptions {
  requestId?: string;
  timeout?: number;
}
export interface DaemonStatusOptions {
  requestId?: string;
  timeout?: number;
}
export interface DaemonPairingOfferOptions {
  requestId?: string;
  timeout?: number;
}
type DaemonUpdateResponse = z.infer<typeof DaemonUpdateResponseSchema>;
type FetchAgentsPayload = Extract<
  SessionOutboundMessage,
  { type: "fetch_agents_response" }
>["payload"];
type FetchAgentsRequest = Extract<SessionInboundMessage, { type: "fetch_agents_request" }>;
export type FetchAgentsOptions = Omit<FetchAgentsRequest, "type" | "requestId"> & {
  requestId?: string;
  timeout?: number;
};
export type FetchAgentsEntry = FetchAgentsPayload["entries"][number];
export type FetchAgentsPageInfo = FetchAgentsPayload["pageInfo"];
type FetchAgentHistoryPayload = Extract<
  SessionOutboundMessage,
  { type: "fetch_agent_history_response" }
>["payload"];
type FetchAgentHistoryRequest = Extract<
  SessionInboundMessage,
  { type: "fetch_agent_history_request" }
>;
export type FetchAgentHistoryOptions = Omit<FetchAgentHistoryRequest, "type" | "requestId"> & {
  requestId?: string;
};
export type FetchAgentHistoryEntry = FetchAgentHistoryPayload["entries"][number];
export type FetchAgentHistoryPageInfo = FetchAgentHistoryPayload["pageInfo"];
type FetchRecentProviderSessionsPayload = Extract<
  SessionOutboundMessage,
  { type: "fetch_recent_provider_sessions_response" }
>["payload"];
type FetchRecentProviderSessionsRequest = Extract<
  SessionInboundMessage,
  { type: "fetch_recent_provider_sessions_request" }
>;
export type FetchRecentProviderSessionsOptions = Omit<
  FetchRecentProviderSessionsRequest,
  "type" | "requestId"
> & {
  requestId?: string;
};
export type FetchRecentProviderSessionEntry = FetchRecentProviderSessionsPayload["entries"][number];
type FetchWorkspacesPayload = Extract<
  SessionOutboundMessage,
  { type: "fetch_workspaces_response" }
>["payload"];
type FetchWorkspacesRequest = Extract<SessionInboundMessage, { type: "fetch_workspaces_request" }>;
export type FetchWorkspacesOptions = Omit<FetchWorkspacesRequest, "type" | "requestId"> & {
  requestId?: string;
};
export type FetchWorkspacesEntry = FetchWorkspacesPayload["entries"][number];
export type FetchWorkspacesPageInfo = FetchWorkspacesPayload["pageInfo"];
export type WorkspaceLabelListPayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.label.list.response" }
>["payload"];
export type WorkspaceLabelAssignmentPayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.label.assignment.set.response" }
>["payload"];
export type WorkspaceLabelUpdatePayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.label.update.response" }
>["payload"];
export type WorkspaceLabelDeletePayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.label.delete.response" }
>["payload"];
export type WorkspaceLabelDeleteInspectPayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.label.delete.inspect.response" }
>["payload"];
// COMPAT(workspaceArchiveInspect): added in v1.6.11; gate on `features.workspaceArchiveInspect`.
export type WorkspaceArchiveInspectPayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.archive.inspect.response" }
>["payload"];
// COMPAT(archivedChats): added in v1.6.15; gate on `features.archivedChats`.
export type ArchiveChatsSearchPayload = Extract<
  SessionOutboundMessage,
  { type: "archive.chats.search.response" }
>["payload"];
export type ArchiveChatsGetTranscriptPayload = Extract<
  SessionOutboundMessage,
  { type: "archive.chats.get_transcript.response" }
>["payload"];
// COMPAT(workspaceDelete): added in v1.6.11; gate on `features.workspaceDelete`.
export type WorkspaceDeleteInspectPayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.delete.inspect.response" }
>["payload"];
export type WorkspaceDeletePayload = Extract<
  SessionOutboundMessage,
  { type: "workspace.delete.response" }
>["payload"];
// COMPAT(projectDelete): added in v1.6.11; gate on `features.projectDelete`.
export type ProjectDeleteInspectPayload = Extract<
  SessionOutboundMessage,
  { type: "project.delete.inspect.response" }
>["payload"];
export type ProjectDeletePayload = Extract<
  SessionOutboundMessage,
  { type: "project.delete.response" }
>["payload"];
// COMPAT(agentDeleteBranches): added in v1.6.11; gate on `features.agentDeleteBranches`.
export type AgentDeleteInspectPayload = Extract<
  SessionOutboundMessage,
  { type: "agent.delete.inspect.response" }
>["payload"];
// COMPAT(uploadDraftClaims): added in v1.6.11; gate on `features.uploadDraftClaims`.
export type UploadsReleasedPayload = Extract<
  SessionOutboundMessage,
  { type: "uploads.drafts.sync.response" }
>["payload"];
export type UploadsAuditPayload = Extract<
  SessionOutboundMessage,
  { type: "uploads.audit.response" }
>["payload"];
export type UploadsRebuildPayload = Extract<
  SessionOutboundMessage,
  { type: "uploads.rebuild.response" }
>["payload"];
export type UploadsReleaseDevicePayload = Extract<
  SessionOutboundMessage,
  { type: "uploads.release_device.response" }
>["payload"];
type ProjectTodoOperation =
  | "list"
  | "get"
  | "create"
  | "update"
  | "update_plan"
  | "set_status"
  | "release"
  | "delete"
  | "unsubscribe";
type ProjectTodoRequest<T extends `project.todo.${string}.request`> = Omit<
  Extract<SessionInboundMessage, { type: T }>,
  "type" | "requestId"
> & { requestId?: string };
type ProjectTodoResponsePayload<T extends `project.todo.${string}.response`> = Extract<
  SessionOutboundMessage,
  { type: T }
>["payload"];
export type ProjectTodoListPayload = ProjectTodoResponsePayload<"project.todo.list.response">;
export type ProjectTodoItemPayload = ProjectTodoResponsePayload<"project.todo.get.response">;
export type ProjectTodoDeletePayload = ProjectTodoResponsePayload<"project.todo.delete.response">;
export type ProjectTodoUnsubscribePayload =
  ProjectTodoResponsePayload<"project.todo.unsubscribe.response">;
export type ProjectTodoChangedPayload = Extract<
  SessionOutboundMessage,
  { type: "project.todo.changed" }
>["payload"];
export type ProjectListPayload = Extract<
  SessionOutboundMessage,
  { type: "project.list.response" }
>["payload"];
type ProjectListRequest = Extract<SessionInboundMessage, { type: "project.list.request" }>;
export type ProjectListOptions = Omit<ProjectListRequest, "type" | "requestId"> & {
  requestId?: string;
};
export interface RenameBranchInput {
  cwd: string;
  branch: string;
  requestId?: string;
}
export interface RenameTerminalInput {
  terminalId: string;
  title: string;
  requestId?: string;
}
type OpenProjectPayload = OpenProjectResponseMessage["payload"];
type ProjectAddPayload = ProjectAddResponse["payload"];
export type ProjectCreateDirectoryPayload = ProjectCreateDirectoryResponse["payload"];
export type WorkspaceGithubSearchRepositoriesPayload =
  WorkspaceGithubSearchRepositoriesResponse["payload"];
type ProjectGithubClonePayload = ProjectGithubCloneResponse["payload"];
type ArchiveWorkspacePayload = ArchiveWorkspaceResponseMessage["payload"];
type WorkspaceSetupStatusPayload = WorkspaceSetupStatusResponseMessage["payload"];

export interface FetchAgentResult {
  agent: AgentSnapshotPayload;
  project: ProjectPlacementPayload | null;
}

export interface WaitForFinishResult {
  status: "idle" | "error" | "permission" | "timeout";
  final: AgentSnapshotPayload | null;
  error: string | null;
  lastMessage: string | null;
}

interface Waiter<T> {
  predicate: (msg: SessionOutboundMessage) => T | null;
  resolve(value: T): void;
  reject(error: Error): void;
  timeoutHandle: ReturnType<typeof setTimeout> | null;
  requestId?: string;
}

interface WaitHandle<T> {
  promise: Promise<T>;
  cancel: (error: Error) => void;
}

interface WaitOptions {
  skipQueue?: boolean;
  requestId?: string;
}

interface CorrelatedResponseIdentity {
  requestId: string;
  responseType?: string;
}

interface PendingBinaryFileRead {
  cwd: string;
  path: string;
  maxBytes?: number;
}

interface BinaryFileTransferState extends PendingBinaryFileRead {
  mime: string;
  size: number;
  encoding: Extract<
    FileTransferFrame,
    { opcode: typeof FileTransferOpcode.FileBegin }
  >["metadata"]["encoding"];
  modifiedAt: string;
  revision?: string;
  chunks: Uint8Array[];
}

type RpcWaitResult<T> = { kind: "ok"; value: T } | { kind: "error"; error: DaemonRpcError };
type GetDaemonConfigResponse = Extract<
  SessionOutboundMessage,
  { type: "get_daemon_config_response" }
>;
type SetDaemonConfigResponse = Extract<
  SessionOutboundMessage,
  { type: "set_daemon_config_response" }
>;
type CorrelatedResponseMessage =
  | Extract<SessionOutboundMessage, { payload: { requestId: string } }>
  | GetDaemonConfigResponse
  | SetDaemonConfigResponse;
type CorrelatedResponseType = CorrelatedResponseMessage["type"];
type CorrelatedResponsePayload<TType extends CorrelatedResponseType> = Extract<
  CorrelatedResponseMessage,
  { type: TType }
>["payload"];

class DaemonRpcError extends Error {
  readonly requestId: string;
  readonly requestType?: string;
  readonly code?: string;

  constructor(params: { requestId: string; error: string; requestType?: string; code?: string }) {
    const parts = [params.error];
    if (params.requestType) parts.push(`requestType=${params.requestType}`);
    if (params.code) parts.push(`code=${params.code}`);
    super(parts.join(" "));
    this.name = "DaemonRpcError";
    this.requestId = params.requestId;
    this.requestType = params.requestType;
    this.code = params.code;
  }
}

/** The daemon refused a typed Companion message; `reasonCode` is its machine reason. */
export class CompanionMessageRejectedError extends Error {
  readonly reasonCode: string | null;

  constructor(params: { reasonCode: string | null }) {
    super(`Companion rejected the message${params.reasonCode ? ` (${params.reasonCode})` : ""}`);
    this.name = "CompanionMessageRejectedError";
    this.reasonCode = params.reasonCode;
  }
}

/**
 * COMPAT(agentCleanCutSummariser): added in v1.6.9. Why a clean cut's summary
 * step failed, with the wire's open `code` narrowed to the codes this client
 * knows; anything else reads as "unknown". Older daemons send only `error`.
 */
export type CleanCutFailureCode =
  | "auth_expired"
  | "usage_limit"
  | "schema_mismatch"
  | "unavailable"
  | "unknown";

export type CleanCutFailure = Omit<AgentCleanCutFailure, "code"> & {
  code: CleanCutFailureCode;
};

/** Runs only the clean cut's summary elsewhere; the cut's destination is unchanged. */
export type CleanCutSummariser = NonNullable<AgentCleanCutRequestMessage["summariser"]>;

const CLEAN_CUT_FAILURE_CODES: ReadonlySet<string> = new Set([
  "auth_expired",
  "usage_limit",
  "schema_mismatch",
  "unavailable",
]);

function toCleanCutFailure(failure: AgentCleanCutFailure | undefined): CleanCutFailure | null {
  if (!failure) return null;
  const code = CLEAN_CUT_FAILURE_CODES.has(failure.code)
    ? (failure.code as CleanCutFailureCode)
    : "unknown";
  return { ...failure, code };
}

/** A clean cut the daemon refused; `failure` is set when its summary step failed. */
export class CleanCutRejectedError extends Error {
  readonly failure: CleanCutFailure | null;

  constructor(message: string, failure: CleanCutFailure | null) {
    super(message);
    this.name = "CleanCutRejectedError";
    this.failure = failure;
  }
}

/**
 * COMPAT(agentDeleteWorktrees): a delete the daemon refused, deleting nothing, because these
 * worktrees its agents made hold work it would lose. Ask the user, then delete again with
 * `forceWorktrees`.
 */
export class WorktreesAtRiskError extends Error {
  readonly worktrees: WorktreeAtRisk[];

  constructor(message: string, worktrees: WorktreeAtRisk[]) {
    super(message);
    this.name = "WorktreesAtRiskError";
    this.worktrees = worktrees;
  }
}

class DaemonProtocolError extends Error {
  readonly requestId: string;
  readonly responseType?: string;
  readonly code = "invalid_response";

  constructor(identity: CorrelatedResponseIdentity) {
    const responseLabel = identity.responseType ?? "unknown response";
    super(`Response validation failed for ${responseLabel}`);
    this.name = "DaemonProtocolError";
    this.requestId = identity.requestId;
    this.responseType = identity.responseType;
  }
}

class PingTimeoutError extends Error {
  constructor(readonly timeoutMs: number) {
    super(`Ping timed out (${timeoutMs}ms)`);
    this.name = "PingTimeoutError";
  }
}

function toTimeoutError(error: unknown, label: string, timeoutMs: number): Error {
  if (error instanceof PingTimeoutError) {
    return new Error(`${label} timed out (${timeoutMs}ms)`);
  }
  return error instanceof Error ? error : new Error(String(error));
}

const DEFAULT_RECONNECT_BASE_DELAY_MS = 1500;
const DEFAULT_RECONNECT_MAX_DELAY_MS = 30000;
const DEFAULT_SESSION_RPC_TIMEOUT_MS = 60_000;
const PUSH_TOKEN_REVOCATION_TIMEOUT_MS = 2_000;
/** A clean cut waits for a model to write the summary before it answers. */
const CLEAN_CUT_TIMEOUT_MS = 5 * 60_000;
/** Beta CLI start/stop can take up to a minute on the daemon side. */
const DAEMON_CONTROL_TIMEOUT_MS = 90_000;
// Synthesis may still be running when the app asks; the daemon waits up to 30s for it.
const NOTIFICATION_AUDIO_TIMEOUT_MS = 45_000;
const DEFAULT_CONNECT_TIMEOUT_MS = 15_000;
const DEFAULT_LIVENESS_TIMEOUT_MS = 5000;
const LIVENESS_HEARTBEAT_INTERVAL_MS = 10_000;
const LIVENESS_HEARTBEAT_TIMEOUT_MS = 15_000;
const LIVENESS_FAILURE_RECONNECT_THRESHOLD = 2;

/** Default timeout for waiting for connection before sending queued messages */
const DEFAULT_SEND_QUEUE_TIMEOUT_MS = DEFAULT_SESSION_RPC_TIMEOUT_MS;
const DEFAULT_DICTATION_FINISH_ACCEPT_TIMEOUT_MS = DEFAULT_SESSION_RPC_TIMEOUT_MS;
const DEFAULT_DICTATION_FINISH_FALLBACK_TIMEOUT_MS = 5 * 60 * 1000;
const DEFAULT_DICTATION_FINISH_TIMEOUT_GRACE_MS = 5000;

function isWaiterTimeoutError(error: unknown): boolean {
  return error instanceof Error && error.message.startsWith("Timeout waiting for message");
}

function normalizeClientId(value: unknown): string | null {
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function decodeBase64ToBytes(base64: string): Uint8Array {
  const binary = globalThis.atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

function legacyExplorerFileToBytes(file: LegacyFileExplorerFilePayload): FileReadResult {
  let bytes: Uint8Array;
  if (file.encoding === "base64" && file.content) {
    bytes = decodeBase64ToBytes(file.content);
  } else if (file.encoding === "utf-8" && file.content) {
    bytes = new TextEncoder().encode(file.content);
  } else {
    bytes = new Uint8Array();
  }

  return {
    bytes,
    mime: file.mimeType ?? "application/octet-stream",
    size: file.size,
    path: file.path,
    kind: file.kind,
    modifiedAt: file.modifiedAt,
    revision: file.revision,
  };
}

function binaryFileKind(mime: string, encoding: string): FileReadResult["kind"] {
  if (mime.startsWith("image/")) {
    return "image";
  }
  if (encoding === "utf-8" || mime.startsWith("text/") || mime === "application/json") {
    return "text";
  }
  return "binary";
}

function concatByteChunks(chunks: Uint8Array[], size: number): Uint8Array {
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return bytes;
}

function getTransportFrameSize(frame: string | Uint8Array | ArrayBuffer): number {
  if (typeof frame === "string") {
    return frame.length;
  }
  return frame.byteLength;
}

function describeInboundTransportFrame(
  frame: unknown,
  rawBytes: Uint8Array | null,
): Record<string, string> {
  if (typeof frame === "string") {
    return { kind: "text", size: String(frame.length) };
  }
  if (rawBytes) {
    return { kind: "binary", size: String(rawBytes.byteLength) };
  }
  return { kind: "unknown", size: "0" };
}

function hashForLog(value: string): string {
  let hash = 0;
  for (let index = 0; index < value.length; index += 1) {
    hash = (hash * 31 + value.charCodeAt(index)) | 0;
  }
  return `h_${Math.abs(hash).toString(16)}`;
}

function toReasonCode(reason: string | null | undefined): string | null {
  if (!reason) {
    return null;
  }
  const normalized = reason.toLowerCase();
  if (normalized.includes("timed out")) {
    return "connect_timeout";
  }
  if (normalized.includes("disposed")) {
    return "disposed";
  }
  if (normalized.includes("client closed")) {
    return "client_closed";
  }
  if (normalized.includes("transport")) {
    return "transport_error";
  }
  if (normalized.includes("failed to connect")) {
    return "connect_failed";
  }
  return "unknown";
}

interface PendingSend {
  message: SessionInboundMessage;
  resolve: () => void;
  reject: (error: Error) => void;
  timeoutHandle: ReturnType<typeof setTimeout>;
}

interface PingProbe {
  promise: Promise<number>;
  resolve: (value: number) => void;
  reject: (error: Error) => void;
  timeoutHandle: ReturnType<typeof setTimeout>;
  startedAt: number;
  // Whether a timeout on this ping should be recorded as a liveness failure. Only the
  // heartbeat sets this; a latency measurement never drives teardown, even when a
  // heartbeat tick shares (dedupes onto) an in-flight measurement ping.
  drivesLivenessFailure: boolean;
}

export class DaemonClient {
  private transport: DaemonTransport | null = null;
  private transportCleanup: Array<() => void> = [];
  private rawMessageListeners: Set<(message: SessionOutboundMessage) => void> = new Set();
  private messageHandlers: Map<
    SessionOutboundMessage["type"],
    Set<(message: SessionOutboundMessage) => void>
  > = new Map();
  private eventListeners: Set<DaemonEventHandler> = new Set();
  private waiters: Set<Waiter<unknown>> = new Set();
  private checkoutStatusInFlight: Map<string, Promise<CheckoutStatusPayload>> = new Map();
  private connectionListeners: Set<(status: ConnectionState) => void> = new Set();
  private reconnectTimeout: ReturnType<typeof setTimeout> | null = null;
  private connectTimeout: ReturnType<typeof setTimeout> | null = null;
  private pendingGenericTransportErrorTimeout: ReturnType<typeof setTimeout> | null = null;
  private reconnectAttempt = 0;
  private shouldReconnect = true;
  private connectPromise: Promise<void> | null = null;
  private connectResolve: (() => void) | null = null;
  private connectReject: ((error: Error) => void) | null = null;
  private lastErrorValue: string | null = null;
  /** Paired with the exact `lastErrorValue` it describes; stale once that changes. */
  private lastErrorInfoValue: {
    message: string;
    info: DaemonClientErrorInfo;
  } | null = null;
  private connectionState: ConnectionState = { status: "idle" };
  private checkoutDiffSubscriptions = new Map<
    string,
    {
      cwd: string;
      compare: {
        mode: "uncommitted" | "base";
        baseRef?: string;
        ignoreWhitespace?: boolean;
      };
    }
  >();
  private terminalDirectorySubscriptions = new Map<string, { cwd: string; workspaceId?: string }>();
  private fileSubscriptions = new Map<
    string,
    { cwd: string; path: string; onUpdate: (version: FileVersion) => void }
  >();
  private readonly terminalStreams = new TerminalStreamRouter();
  private pendingBinaryFileReads = new Map<string, PendingBinaryFileRead>();
  private activeBinaryFileTransfers = new Map<string, BinaryFileTransferState>();
  private completedBinaryFileReads = new Map<string, FileReadResult>();
  private logger: Logger;
  private pendingSendQueue: PendingSend[] = [];
  private readonly logConnectionPath: "direct" | "relay";
  private readonly logServerId: string | null;
  private readonly logClientIdHash: string;
  private readonly logGeneration: number | null;
  private lastServerInfoMessage: ServerInfoStatusPayload | null = null;
  private runtimeMetricsInterval: ReturnType<typeof setInterval> | null = null;
  private runtimeMetrics: DaemonClientRuntimeMetrics | null = null;
  private pingProbe: PingProbe | null = null;
  private livenessHeartbeatTimer: ReturnType<typeof setTimeout> | null = null;
  private lastLivenessRttMs: number | null = null;
  private consecutiveLivenessFailures = 0;

  constructor(private config: DaemonClientConfig) {
    this.logger = config.logger ?? consoleLogger;
    this.logConnectionPath = isRelayClientWebSocketUrl(this.config.url) ? "relay" : "direct";
    let parsedUrlForLog: URL | null = null;
    try {
      parsedUrlForLog = new URL(this.config.url);
    } catch {
      parsedUrlForLog = null;
    }
    const parsedServerIdForLog = normalizeClientId(parsedUrlForLog?.searchParams.get("serverId"));
    this.logServerId = parsedServerIdForLog ?? parsedUrlForLog?.host ?? null;
    const resolvedClientId = normalizeClientId(this.config.clientId);
    if (!resolvedClientId) {
      throw new Error("Daemon client requires a non-empty clientId");
    }
    this.config.clientId = resolvedClientId;
    this.logClientIdHash = hashForLog(resolvedClientId);
    this.logGeneration =
      typeof this.config.runtimeGeneration === "number" &&
      Number.isFinite(this.config.runtimeGeneration)
        ? this.config.runtimeGeneration
        : null;
    const runtimeMetricsIntervalMs =
      typeof config.runtimeMetricsIntervalMs === "number" && config.runtimeMetricsIntervalMs > 0
        ? config.runtimeMetricsIntervalMs
        : 0;
    if (runtimeMetricsIntervalMs > 0) {
      const runtimeMetricsWindowMs =
        typeof config.runtimeMetricsWindowMs === "number" && config.runtimeMetricsWindowMs > 0
          ? Math.max(config.runtimeMetricsWindowMs, runtimeMetricsIntervalMs)
          : undefined;
      this.runtimeMetrics = new DaemonClientRuntimeMetrics(
        this.logger,
        {
          connectionPath: this.logConnectionPath,
          serverId: this.logServerId,
          getConnectionStatus: () => this.connectionState.status,
        },
        runtimeMetricsWindowMs ? { windowMs: runtimeMetricsWindowMs } : undefined,
      );
      this.runtimeMetricsInterval = setInterval(() => {
        this.runtimeMetrics?.flush();
      }, runtimeMetricsIntervalMs);
    }
  }

  // ============================================================================
  // Connection
  // ============================================================================

  async connect(): Promise<void> {
    if (this.connectionState.status === "disposed") {
      throw new Error("Daemon client is disposed");
    }
    if (this.connectionState.status === "connected") {
      return;
    }
    if (this.connectPromise) {
      return this.connectPromise;
    }

    this.shouldReconnect = true;
    this.connectPromise = new Promise((resolve, reject) => {
      this.connectResolve = resolve;
      this.connectReject = reject;
      this.attemptConnect();
    });

    return this.connectPromise;
  }

  private attemptConnect(): void {
    if (this.connectionState.status === "disposed") {
      this.rejectConnect(new Error("Daemon client is disposed"));
      return;
    }
    if (!this.shouldReconnect) {
      this.rejectConnect(new Error("Daemon client is closed"));
      return;
    }

    if (this.connectionState.status === "connecting") {
      return;
    }

    const headers: Record<string, string> = {};
    const password = normalizePassword(this.config.password);
    if (password) {
      headers.Authorization = `Bearer ${password}`;
    } else if (this.config.authHeader) {
      headers.Authorization = this.config.authHeader;
    }
    const protocols = password ? [`frogg.bearer.${password}`] : undefined;

    try {
      // Reconnect can overlap with browser close/error delivery ordering.
      // Always dispose previous transport before constructing the next one.
      this.disposeTransport();
      const baseTransportFactory =
        this.config.transportFactory ??
        createWebSocketTransportFactory(this.config.webSocketFactory ?? defaultWebSocketFactory);
      const shouldUseRelayE2ee =
        this.config.e2ee?.enabled === true && isRelayClientWebSocketUrl(this.config.url);

      let transportFactory = baseTransportFactory;
      if (shouldUseRelayE2ee) {
        const daemonPublicKeyB64 = this.config.e2ee?.daemonPublicKeyB64;
        if (!daemonPublicKeyB64) {
          throw new Error("daemonPublicKeyB64 is required for relay E2EE");
        }
        transportFactory = createRelayE2eeTransportFactory({
          baseFactory: baseTransportFactory,
          daemonPublicKeyB64,
          logger: this.logger,
        });
      }
      const transportUrl = this.resolveTransportUrlForAttempt();
      const transport = transportFactory({
        url: transportUrl,
        headers,
        ...(protocols ? { protocols } : {}),
      });
      this.transport = transport;
      this.lastServerInfoMessage = null;

      this.updateConnectionState(
        {
          status: "connecting",
          attempt: this.reconnectAttempt,
        },
        { event: "CONNECT_REQUEST" },
      );
      this.resetConnectTimeout();
      const timeoutMs = Math.max(1, this.config.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS);
      this.connectTimeout = setTimeout(() => {
        if (this.connectionState.status !== "connecting") {
          return;
        }
        this.lastErrorValue = "Connection timed out";
        this.disposeTransport(1001, "Connection timed out");
        this.scheduleReconnect({
          reason: "Connection timed out",
          event: "CONNECT_TIMEOUT",
          reasonCode: "connect_timeout",
        });
      }, timeoutMs);

      this.transportCleanup = [
        transport.onOpen(() => {
          if (this.pendingGenericTransportErrorTimeout) {
            clearTimeout(this.pendingGenericTransportErrorTimeout);
            this.pendingGenericTransportErrorTimeout = null;
          }
          this.lastErrorValue = null;
          this.sendHelloMessage();
        }),
        transport.onClose((event) => {
          this.resetConnectTimeout();
          if (this.pendingGenericTransportErrorTimeout) {
            clearTimeout(this.pendingGenericTransportErrorTimeout);
            this.pendingGenericTransportErrorTimeout = null;
          }
          // The handshake error already reported pairing_required; the close
          // that follows it (code 1006) must not overwrite that.
          if (!this.shouldReconnect && this.lastErrorInfoValue?.info.code === "pairing_required") {
            return;
          }
          const reason = describeTransportClose(event);
          if (reason) {
            this.lastErrorValue = reason;
          }
          if (this.handleAuthRejectedClose(event, reason)) {
            return;
          }
          this.scheduleReconnect({
            reason,
            event: "TRANSPORT_CLOSE",
            reasonCode: "transport_closed",
          });
        }),
        transport.onError((event) => {
          this.resetConnectTimeout();
          const reason = describeTransportError(event);
          if (isHttpUnauthorizedHandshakeError(reason)) {
            if (this.pendingGenericTransportErrorTimeout) {
              clearTimeout(this.pendingGenericTransportErrorTimeout);
              this.pendingGenericTransportErrorTimeout = null;
            }
            this.reportAuthRejected(reason);
            return;
          }
          const isGeneric = reason === "Transport error";
          // Browser WebSocket.onerror often provides no useful details and is followed
          // by a close event (often with code 1006). Prefer surfacing the close details
          // instead of immediately disconnecting with a generic "Transport error".
          if (isGeneric) {
            this.lastErrorValue ??= reason;
            if (!this.pendingGenericTransportErrorTimeout) {
              this.pendingGenericTransportErrorTimeout = setTimeout(() => {
                this.pendingGenericTransportErrorTimeout = null;
                if (
                  this.connectionState.status === "connected" ||
                  this.connectionState.status === "connecting"
                ) {
                  this.lastErrorValue = reason;
                  this.scheduleReconnect({
                    reason,
                    event: "TRANSPORT_ERROR",
                    reasonCode: "transport_error",
                  });
                }
              }, 250);
            }
            return;
          }

          if (this.pendingGenericTransportErrorTimeout) {
            clearTimeout(this.pendingGenericTransportErrorTimeout);
            this.pendingGenericTransportErrorTimeout = null;
          }
          this.lastErrorValue = reason;
          this.scheduleReconnect({
            reason,
            event: "TRANSPORT_ERROR",
            reasonCode: "transport_error",
          });
        }),
        transport.onMessage((data) => this.handleTransportMessage(data)),
      ];
    } catch (error) {
      this.resetConnectTimeout();
      const message = error instanceof Error ? error.message : "Failed to connect";
      this.lastErrorValue = message;
      this.scheduleReconnect({
        reason: message,
        event: "CONNECT_FAILED",
        reasonCode: "connect_failed",
      });
      this.rejectConnect(error instanceof Error ? error : new Error(message));
    }
  }

  private resolveConnect(): void {
    if (this.connectResolve) {
      this.connectResolve();
    }
    this.connectPromise = null;
    this.connectResolve = null;
    this.connectReject = null;
  }

  private rejectConnect(error: Error): void {
    if (this.connectReject) {
      this.connectReject(error);
    }
    this.connectPromise = null;
    this.connectResolve = null;
    this.connectReject = null;
  }

  async close(): Promise<void> {
    if (this.connectionState.status === "disposed") {
      return;
    }
    this.shouldReconnect = false;
    this.connectPromise = null;
    this.connectResolve = null;
    this.connectReject = null;
    if (this.reconnectTimeout) {
      clearTimeout(this.reconnectTimeout);
      this.reconnectTimeout = null;
    }
    this.resetConnectTimeout();
    this.disposeTransport(1000, "Client closed");
    this.clearWaiters(new Error("Daemon client closed"));
    this.rejectPendingSendQueue(new Error("Daemon client closed"));
    this.rejectPingProbe(new Error("Daemon client closed"));
    this.terminalStreams.clearSlots();
    this.fileSubscriptions.clear();
    this.lastServerInfoMessage = null;
    if (this.runtimeMetricsInterval) {
      clearInterval(this.runtimeMetricsInterval);
      this.runtimeMetricsInterval = null;
      this.runtimeMetrics?.flush({ final: true });
      this.runtimeMetrics = null;
    }
    this.updateConnectionState(
      { status: "disposed" },
      { event: "DISPOSE", reason: "Client closed", reasonCode: "disposed" },
    );
  }

  ensureConnected(): void {
    if (this.connectionState.status === "disposed") {
      return;
    }
    if (!this.shouldReconnect) {
      this.shouldReconnect = true;
    }
    if (
      this.connectionState.status === "connected" ||
      this.connectionState.status === "connecting"
    ) {
      return;
    }
    void this.connect();
  }

  getConnectionState(): ConnectionState {
    return this.connectionState;
  }

  subscribeConnectionStatus(listener: (status: ConnectionState) => void): () => void {
    this.connectionListeners.add(listener);
    listener(this.connectionState);
    return () => {
      this.connectionListeners.delete(listener);
    };
  }

  get isConnected(): boolean {
    return this.connectionState.status === "connected";
  }

  get isConnecting(): boolean {
    return this.connectionState.status === "connecting";
  }

  get lastError(): string | null {
    return this.lastErrorValue;
  }

  /** Structured detail for `lastError`, when the failure has one. */
  get lastErrorInfo(): DaemonClientErrorInfo | null {
    const entry = this.lastErrorInfoValue;
    return entry && entry.message === this.lastErrorValue ? entry.info : null;
  }

  getLastLivenessRttMs(): number | null {
    return this.lastLivenessRttMs;
  }

  // ============================================================================
  // Message Subscription
  // ============================================================================

  subscribe(handler: DaemonEventHandler): () => void {
    this.eventListeners.add(handler);
    return () => this.eventListeners.delete(handler);
  }

  subscribeRawMessages(handler: (message: SessionOutboundMessage) => void): () => void {
    this.rawMessageListeners.add(handler);
    return () => {
      this.rawMessageListeners.delete(handler);
    };
  }

  on<TType extends SessionOutboundMessage["type"]>(
    type: TType,
    handler: (message: Extract<SessionOutboundMessage, { type: TType }>) => void,
  ): () => void;
  on(handler: DaemonEventHandler): () => void;
  on(
    arg1: SessionOutboundMessage["type"] | DaemonEventHandler,
    arg2?: (message: SessionOutboundMessage) => void,
  ): () => void {
    if (typeof arg1 === "function") {
      return this.subscribe(arg1);
    }

    const type = arg1;
    const handler = arg2!;

    if (!this.messageHandlers.has(type)) {
      this.messageHandlers.set(type, new Set());
    }
    this.messageHandlers.get(type)!.add(handler);

    return () => {
      const handlers = this.messageHandlers.get(type);
      if (!handlers) {
        return;
      }
      handlers.delete(handler);
      if (handlers.size === 0) {
        this.messageHandlers.delete(type);
      }
    };
  }

  onAgentAttentionRequired(
    handler: (notification: AgentAttentionRequiredNotification) => void,
  ): () => void {
    const unsubscribeLegacy = this.on("agent_stream", (message) => {
      if (message.payload.event.type !== "attention_required") {
        return;
      }
      const event = message.payload.event;
      handler({
        agentId: message.payload.agentId,
        reason: event.reason,
        timestamp: event.timestamp,
        shouldNotify: event.shouldNotify,
        ...(event.notification ? { notification: event.notification } : {}),
      });
    });
    const unsubscribeDedicated = this.on("agent_attention_required", (message) => {
      handler(message.payload);
    });
    return () => {
      unsubscribeLegacy();
      unsubscribeDedicated();
    };
  }

  // ============================================================================
  // Core Send Helpers
  // ============================================================================

  private beginTraceSection(name: string, args?: Record<string, string>): boolean {
    const trace = this.config.trace;
    if (!trace?.isEnabled()) {
      return false;
    }
    trace.beginSection(name, args);
    return true;
  }

  private endTraceSection(isOpen: boolean): void {
    if (isOpen) {
      this.config.trace?.endSection();
    }
  }

  private traceInstant(name: string, args?: Record<string, string>): void {
    const isOpen = this.beginTraceSection(name, args);
    this.endTraceSection(isOpen);
  }

  private sendJsonMessage(envelopeType: string, messageType: string, message: unknown): void {
    this.traceInstant("frogg.ws.message.outbound", {
      envelopeType,
      messageType,
    });
    this.sendTransportFrame(JSON.stringify(message));
  }

  private sendTransportFrame(frame: string | Uint8Array | ArrayBuffer): void {
    if (!this.transport) {
      throw new Error("Transport not connected");
    }
    const isOpen = this.beginTraceSection("frogg.ws.frame.outbound", {
      kind: typeof frame === "string" ? "text" : "binary",
      size: String(getTransportFrameSize(frame)),
    });
    try {
      this.transport.send(frame);
    } finally {
      this.endTraceSection(isOpen);
    }
  }

  /**
   * Send a session message. For fire-and-forget messages (heartbeats, etc.),
   * failures are suppressed if `suppressSendErrors` is configured.
   * For RPC methods that wait for responses, use `sendSessionMessageOrThrow` instead.
   */
  private sendSessionMessage(message: SessionInboundMessage): void {
    if (!this.transport || this.connectionState.status !== "connected") {
      if (this.config.suppressSendErrors) {
        return;
      }
      throw new Error(`Transport not connected (status: ${this.connectionState.status})`);
    }
    const payload = SessionInboundMessageSchema.parse(message);
    try {
      this.sendJsonMessage("session", payload.type, {
        type: "session",
        message: payload,
      });
    } catch (error) {
      if (this.config.suppressSendErrors) {
        return;
      }
      throw error instanceof Error ? error : new Error(String(error));
    }
  }

  private sendBinaryFrame(frame: Uint8Array): void {
    if (!this.transport || this.connectionState.status !== "connected") {
      if (this.config.suppressSendErrors) {
        return;
      }
      throw new Error(`Transport not connected (status: ${this.connectionState.status})`);
    }
    try {
      this.traceInstant("frogg.ws.message.outbound", {
        envelopeType: "binary",
        messageType: "binary",
      });
      this.sendTransportFrame(frame);
    } catch (error) {
      if (this.config.suppressSendErrors) {
        return;
      }
      throw error instanceof Error ? error : new Error(String(error));
    }
  }

  /**
   * Send a session message for RPC methods that create waiters.
   * If the connection is still being established ("connecting"), the message
   * is queued and will be sent once connected (or rejected after timeout).
   * This prevents waiters from hanging forever when called during connection.
   */
  private sendSessionMessageOrThrow(message: SessionInboundMessage): Promise<void> {
    const status = this.connectionState.status;

    // If connected, send immediately
    if (this.transport && status === "connected") {
      const payload = SessionInboundMessageSchema.parse(message);
      this.sendJsonMessage("session", payload.type, {
        type: "session",
        message: payload,
      });
      return Promise.resolve();
    }

    // If connecting, queue the message to be sent once connected
    if (status === "connecting") {
      return new Promise((resolve, reject) => {
        const timeoutHandle = setTimeout(() => {
          // Remove from queue
          const idx = this.pendingSendQueue.findIndex((p) => p.resolve === resolve);
          if (idx !== -1) {
            this.pendingSendQueue.splice(idx, 1);
          }
          reject(new Error(`Timed out waiting for connection to send message`));
        }, DEFAULT_SEND_QUEUE_TIMEOUT_MS);

        this.pendingSendQueue.push({ message, resolve, reject, timeoutHandle });
      });
    }

    // Not connected and not connecting - fail immediately
    return Promise.reject(new Error(`Transport not connected (status: ${status})`));
  }

  /**
   * Flush pending send queue - called when connection is established.
   */
  private flushPendingSendQueue(): void {
    const queue = this.pendingSendQueue;
    this.pendingSendQueue = [];

    for (const pending of queue) {
      clearTimeout(pending.timeoutHandle);
      try {
        if (this.transport && this.connectionState.status === "connected") {
          const payload = SessionInboundMessageSchema.parse(pending.message);
          this.sendJsonMessage("session", payload.type, {
            type: "session",
            message: payload,
          });
          pending.resolve();
        } else {
          pending.reject(new Error("Connection lost before message could be sent"));
        }
      } catch (error) {
        pending.reject(error instanceof Error ? error : new Error(String(error)));
      }
    }
  }

  /**
   * Reject all pending sends - called when connection fails or is closed.
   */
  private rejectPendingSendQueue(error: Error): void {
    const queue = this.pendingSendQueue;
    this.pendingSendQueue = [];

    for (const pending of queue) {
      clearTimeout(pending.timeoutHandle);
      pending.reject(error);
    }
  }

  private async sendRequest<T>(params: {
    requestId: string;
    message: SessionInboundMessage;
    timeout?: number;
    select: (msg: SessionOutboundMessage) => T | null;
    options?: { skipQueue?: boolean };
  }): Promise<T> {
    const timeout = params.timeout ?? DEFAULT_SESSION_RPC_TIMEOUT_MS;
    const { promise, cancel } = this.waitForWithCancel<RpcWaitResult<T>>(
      (msg) => {
        if (msg.type === "rpc_error" && msg.payload.requestId === params.requestId) {
          return {
            kind: "error",
            error: new DaemonRpcError({
              requestId: msg.payload.requestId,
              error: msg.payload.error,
              requestType: msg.payload.requestType,
              code: msg.payload.code,
            }),
          };
        }
        const value = params.select(msg);
        if (value === null) {
          return null;
        }
        return { kind: "ok", value };
      },
      timeout,
      { ...params.options, requestId: params.requestId },
    );

    try {
      await this.sendSessionMessageOrThrow(params.message);
    } catch (error) {
      const err = error instanceof Error ? error : new Error(String(error));
      cancel(err);
      void promise.catch(() => undefined);
      throw err;
    }

    const result = await promise;
    if (result.kind === "error") {
      throw result.error;
    }
    return result.value;
  }

  private async sendCorrelatedRequest<
    TResponseType extends CorrelatedResponseType,
    TResult = CorrelatedResponsePayload<TResponseType>,
  >(params: {
    requestId: string;
    message: SessionInboundMessage;
    timeout?: number;
    responseType: TResponseType;
    options?: { skipQueue?: boolean };
    selectPayload?: (payload: CorrelatedResponsePayload<TResponseType>) => TResult | null;
  }): Promise<TResult> {
    return this.sendRequest({
      requestId: params.requestId,
      message: params.message,
      timeout: params.timeout,
      options: params.options,
      select: (msg) => {
        const correlated = msg as CorrelatedResponseMessage;
        if (correlated.type !== params.responseType) {
          return null;
        }
        const payload = correlated.payload as unknown as CorrelatedResponsePayload<TResponseType>;
        if (payload.requestId !== params.requestId) {
          return null;
        }
        if (!params.selectPayload) {
          return payload as TResult;
        }
        return params.selectPayload(payload);
      },
    });
  }

  private sendCorrelatedSessionRequest<
    TResponseType extends CorrelatedResponseType,
    TResult = CorrelatedResponsePayload<TResponseType>,
  >(params: {
    requestId?: string;
    message: { type: SessionInboundMessage["type"] } & Record<string, unknown>;
    responseType: TResponseType;
    timeout?: number;
    selectPayload?: (payload: CorrelatedResponsePayload<TResponseType>) => TResult | null;
  }): Promise<TResult> {
    const resolvedRequestId = this.createRequestId(params.requestId);
    const message = SessionInboundMessageSchema.parse({
      ...params.message,
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: params.responseType,
      timeout: params.timeout,
      options: { skipQueue: true },
      ...(params.selectPayload ? { selectPayload: params.selectPayload } : {}),
    });
  }

  private sendNamespacedCorrelatedSessionRequest<
    TResponseType extends CorrelatedResponseType,
    TResult = CorrelatedResponsePayload<TResponseType>,
  >(params: {
    requestId?: string;
    message: {
      type: Extract<SessionInboundMessage["type"], `${string}.request`>;
    } & Record<string, unknown>;
    timeout?: number;
    selectPayload?: (payload: CorrelatedResponsePayload<TResponseType>) => TResult | null;
  }): Promise<TResult> {
    const responseType = params.message.type.replace(/\.request$/, ".response") as TResponseType;
    return this.sendCorrelatedSessionRequest({
      ...params,
      responseType,
    });
  }

  private sendSessionMessageStrict(message: SessionInboundMessage): void {
    if (!this.transport || this.connectionState.status !== "connected") {
      throw new Error("Transport not connected");
    }
    const payload = SessionInboundMessageSchema.parse(message);
    try {
      this.sendJsonMessage("session", payload.type, {
        type: "session",
        message: payload,
      });
    } catch (error) {
      throw error instanceof Error ? error : new Error(String(error));
    }
  }

  async clearAgentAttention(agentId: string | string[]): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "clear_agent_attention",
      agentId,
      requestId,
    });
    await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "clear_agent_attention_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  async clearWorkspaceAttention(workspaceId: string | string[]): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "workspace.clear_attention.request",
      workspaceId,
      requestId,
    });
    const response = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "workspace.clear_attention.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!response.success) {
      throw new Error(response.error ?? "Failed to clear workspace attention");
    }
  }

  sendHeartbeat(params: {
    deviceType: "web" | "mobile";
    focusedAgentId: string | null;
    focusedTerminalId?: string | null;
    lastActivityAt: string;
    appVisible: boolean;
    appVisibilityChangedAt?: string;
  }): void {
    this.sendSessionMessage({
      type: "client_heartbeat",
      deviceType: params.deviceType,
      focusedAgentId: params.focusedAgentId,
      focusedTerminalId: params.focusedTerminalId ?? null,
      lastActivityAt: params.lastActivityAt,
      appVisible: params.appVisible,
      appVisibilityChangedAt: params.appVisibilityChangedAt,
    });
  }

  registerPushToken(token: string): void {
    this.sendSessionMessage({
      type: "register_push_token",
      token,
    });
  }

  async unregisterPushToken(token: string): Promise<void> {
    const requestId = this.createRequestId();
    await this.sendCorrelatedSessionRequest({
      requestId,
      message: { type: "push.unregister.request", token, requestId },
      responseType: "push.unregister.response",
      timeout: PUSH_TOKEN_REVOCATION_TIMEOUT_MS,
    });
  }

  /**
   * Alert audio the daemon synthesised for an attention notification, or null when it has
   * none (spoken alerts off, TTS failed, or the cache evicted it). Travels over the session
   * so relay-connected phones can play it without an HTTP path to the daemon.
   */
  async fetchNotificationAudio(notificationId: string): Promise<NotificationAudio | null> {
    const payload = await this.sendCorrelatedSessionRequest({
      message: { type: "notification.audio.request", notificationId },
      responseType: "notification.audio.response",
      timeout: NOTIFICATION_AUDIO_TIMEOUT_MS,
    });
    return payload.audio;
  }

  async ping(params?: { requestId?: string; timeoutMs?: number }): Promise<{
    requestId: string;
    clientSentAt: number;
    serverReceivedAt: number;
    serverSentAt: number;
    rttMs: number;
  }> {
    const requestId =
      params?.requestId ?? `ping-${Date.now()}-${Math.random().toString(36).slice(2)}`;
    const clientSentAt = Date.now();

    const payload = await this.sendRequest({
      requestId,
      message: { type: "ping", requestId, clientSentAt },
      timeout: params?.timeoutMs ?? 5000,
      select: (msg) => {
        if (msg.type !== "pong") return null;
        if (msg.payload.requestId !== requestId) return null;
        if (typeof msg.payload.serverReceivedAt !== "number") return null;
        if (typeof msg.payload.serverSentAt !== "number") return null;
        return msg.payload;
      },
    });

    return {
      requestId,
      clientSentAt,
      serverReceivedAt: payload.serverReceivedAt,
      serverSentAt: payload.serverSentAt,
      rttMs: Date.now() - clientSentAt,
    };
  }

  measureLatency(params?: { timeoutMs?: number }): Promise<number> {
    const timeoutMs = Math.max(1, params?.timeoutMs ?? DEFAULT_LIVENESS_TIMEOUT_MS);
    return this.sendPingAwaitRtt({
      timeoutMs,
      drivesLivenessFailure: false,
    }).catch((error) => {
      throw toTimeoutError(error, "Latency measurement", timeoutMs);
    });
  }

  private async livenessPing(params?: { timeoutMs?: number }): Promise<number> {
    const timeoutMs = Math.max(1, params?.timeoutMs ?? DEFAULT_LIVENESS_TIMEOUT_MS);
    try {
      const rttMs = await this.sendPingAwaitRtt({
        timeoutMs,
        drivesLivenessFailure: true,
      });
      this.lastLivenessRttMs = rttMs;
      return rttMs;
    } catch (error) {
      throw toTimeoutError(error, "Liveness check", timeoutMs);
    }
  }

  private sendPingAwaitRtt(params: {
    timeoutMs: number;
    drivesLivenessFailure: boolean;
  }): Promise<number> {
    if (this.connectionState.status !== "connected" || !this.transport) {
      return Promise.reject(
        new Error(`Transport not connected (status: ${this.connectionState.status})`),
      );
    }

    if (this.pingProbe) {
      return this.pingProbe.promise;
    }

    const startedAt = perfNow();
    const timeoutMs = params.timeoutMs;
    let resolveProbe: ((value: number) => void) | null = null;
    let rejectProbe: ((error: Error) => void) | null = null;
    const promise = new Promise<number>((resolve, reject) => {
      resolveProbe = resolve;
      rejectProbe = reject;
    });
    const probe: PingProbe = {
      promise,
      resolve: (value) => resolveProbe?.(value),
      reject: (error) => rejectProbe?.(error),
      timeoutHandle: setTimeout(() => {
        if (this.pingProbe !== probe) {
          return;
        }
        this.pingProbe = null;
        const error = new PingTimeoutError(timeoutMs);
        probe.reject(error);
        if (probe.drivesLivenessFailure) {
          this.recordLivenessFailure(toTimeoutError(error, "Liveness check", timeoutMs));
        }
      }, timeoutMs),
      startedAt,
      drivesLivenessFailure: params.drivesLivenessFailure,
    };
    this.pingProbe = probe;

    try {
      this.sendJsonMessage("ping", "ping", { type: "ping" });
    } catch (error) {
      this.clearPingProbe();
      const sendError = error instanceof Error ? error : new Error(String(error));
      if (probe.drivesLivenessFailure) {
        this.recordLivenessFailure(sendError);
      }
      return Promise.reject(sendError);
    }

    return promise;
  }

  private startLivenessHeartbeat(): void {
    this.stopLivenessHeartbeat();
    this.lastLivenessRttMs = null;
    this.scheduleNextLivenessHeartbeat();
  }

  private stopLivenessHeartbeat(): void {
    if (!this.livenessHeartbeatTimer) {
      return;
    }
    clearTimeout(this.livenessHeartbeatTimer);
    this.livenessHeartbeatTimer = null;
  }

  private scheduleNextLivenessHeartbeat(): void {
    if (this.connectionState.status !== "connected" || this.livenessHeartbeatTimer) {
      return;
    }
    this.livenessHeartbeatTimer = setTimeout(() => {
      this.livenessHeartbeatTimer = null;
      this.livenessPing({ timeoutMs: LIVENESS_HEARTBEAT_TIMEOUT_MS })
        .catch(() => {})
        .finally(() => {
          this.scheduleNextLivenessHeartbeat();
        });
    }, LIVENESS_HEARTBEAT_INTERVAL_MS);
  }

  // ============================================================================
  // Agent RPCs (requestId-correlated)
  // ============================================================================

  async fetchAgents(options?: FetchAgentsOptions): Promise<FetchAgentsPayload> {
    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_agents_request",
      requestId: resolvedRequestId,
      ...(options?.scope ? { scope: options.scope } : {}),
      ...(options?.filter ? { filter: options.filter } : {}),
      ...(options?.sort ? { sort: options.sort } : {}),
      ...(options?.page ? { page: options.page } : {}),
      ...(options?.subscribe ? { subscribe: options.subscribe } : {}),
      ...(options?.sync ? { sync: options.sync } : {}),
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: options?.timeout,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_agents_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  async fetchAgentHistory(options?: FetchAgentHistoryOptions): Promise<FetchAgentHistoryPayload> {
    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_agent_history_request",
      requestId: resolvedRequestId,
      ...(options?.filter ? { filter: options.filter } : {}),
      ...(options?.search ? { search: options.search } : {}),
      ...(options?.sort ? { sort: options.sort } : {}),
      ...(options?.page ? { page: options.page } : {}),
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_agent_history_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  async fetchRecentProviderSessions(
    options?: FetchRecentProviderSessionsOptions,
  ): Promise<FetchRecentProviderSessionsPayload> {
    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_recent_provider_sessions_request",
      requestId: resolvedRequestId,
      ...(options?.cwd ? { cwd: options.cwd } : {}),
      ...(options?.providers ? { providers: options.providers } : {}),
      ...(options?.since ? { since: options.since } : {}),
      ...(options?.limit ? { limit: options.limit } : {}),
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_recent_provider_sessions_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  async fetchWorkspaces(options?: FetchWorkspacesOptions): Promise<FetchWorkspacesPayload> {
    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_workspaces_request",
      requestId: resolvedRequestId,
      ...(options?.filter ? { filter: options.filter } : {}),
      ...(options?.sort ? { sort: options.sort } : {}),
      ...(options?.page ? { page: options.page } : {}),
      ...(options?.subscribe ? { subscribe: options.subscribe } : {}),
      ...(options?.sync ? { sync: options.sync } : {}),
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_workspaces_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  listWorkspaceLabels(options: {
    subscriptionId: string;
    sync?: { generation: string; afterSeq: number };
    requestId?: string;
  }): Promise<WorkspaceLabelListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "workspace.label.list.request",
        subscribe: { subscriptionId: options.subscriptionId },
        ...(options.sync ? { sync: options.sync } : {}),
      },
    });
  }

  setWorkspaceLabel(options: {
    workspaceId: string;
    label: Extract<
      SessionInboundMessage,
      { type: "workspace.label.assignment.set.request" }
    >["label"];
    assigned: boolean;
    requestId?: string;
  }): Promise<WorkspaceLabelAssignmentPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "workspace.label.assignment.set.request",
        workspaceId: options.workspaceId,
        label: options.label,
        assigned: options.assigned,
      },
    });
  }

  updateWorkspaceLabel(options: {
    name: string;
    newName?: string;
    color?: Extract<SessionInboundMessage, { type: "workspace.label.update.request" }>["color"];
    requestId?: string;
  }): Promise<WorkspaceLabelUpdatePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.label.update.response">({
      requestId: options.requestId,
      message: {
        type: "workspace.label.update.request",
        name: options.name,
        ...(options.newName === undefined ? {} : { newName: options.newName }),
        ...(options.color === undefined ? {} : { color: options.color }),
      },
    });
  }

  deleteWorkspaceLabel(options: {
    name: string;
    requestId?: string;
  }): Promise<WorkspaceLabelDeletePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.label.delete.response">({
      requestId: options.requestId,
      message: { type: "workspace.label.delete.request", name: options.name },
    });
  }

  // Project to-dos. Gate callers on `serverInfo.features.projectTodos`.
  private sendProjectTodoRequest<TOp extends ProjectTodoOperation>(
    op: TOp,
    options: ProjectTodoRequest<`project.todo.${TOp}.request`>,
  ): Promise<CorrelatedResponsePayload<`project.todo.${TOp}.response` & CorrelatedResponseType>> {
    const { requestId, ...fields } = options;
    return this.sendNamespacedCorrelatedSessionRequest<
      `project.todo.${TOp}.response` & CorrelatedResponseType
    >({
      requestId,
      message: {
        ...(fields as Record<string, unknown>),
        type: `project.todo.${op}.request`,
      },
    });
  }

  listProjectTodos(
    options: ProjectTodoRequest<"project.todo.list.request">,
  ): Promise<ProjectTodoListPayload> {
    return this.sendProjectTodoRequest("list", options);
  }

  getProjectTodo(
    options: ProjectTodoRequest<"project.todo.get.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("get", options);
  }

  createProjectTodo(
    options: ProjectTodoRequest<"project.todo.create.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("create", options);
  }

  updateProjectTodo(
    options: ProjectTodoRequest<"project.todo.update.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("update", options);
  }

  updateProjectTodoPlan(
    options: ProjectTodoRequest<"project.todo.update_plan.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("update_plan", options);
  }

  setProjectTodoStatus(
    options: ProjectTodoRequest<"project.todo.set_status.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("set_status", options);
  }

  releaseProjectTodo(
    options: ProjectTodoRequest<"project.todo.release.request">,
  ): Promise<ProjectTodoItemPayload> {
    return this.sendProjectTodoRequest("release", options);
  }

  deleteProjectTodo(
    options: ProjectTodoRequest<"project.todo.delete.request">,
  ): Promise<ProjectTodoDeletePayload> {
    return this.sendProjectTodoRequest("delete", options);
  }

  unsubscribeProjectTodos(
    options: ProjectTodoRequest<"project.todo.unsubscribe.request">,
  ): Promise<ProjectTodoUnsubscribePayload> {
    return this.sendProjectTodoRequest("unsubscribe", options);
  }

  inspectWorkspaceLabelDelete(options: {
    name: string;
    requestId?: string;
  }): Promise<WorkspaceLabelDeleteInspectPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.label.delete.inspect.response">({
      requestId: options.requestId,
      message: {
        type: "workspace.label.delete.inspect.request",
        name: options.name,
      },
    });
  }

  /**
   * Tell the host every upload this client's drafts hold (read from durable storage, never one
   * tab's memory). The host releases this client's earlier draft uploads that are not listed.
   */
  syncUploadDrafts(uploadIds: string[]): Promise<UploadsReleasedPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"uploads.drafts.sync.response">({
      message: { type: "uploads.drafts.sync.request", uploadIds },
    });
  }

  /** This client's drafts no longer hold these uploads. */
  releaseUploadDrafts(uploadIds: string[]): Promise<UploadsReleasedPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"uploads.drafts.release.response">({
      message: { type: "uploads.drafts.release.request", uploadIds },
    });
  }

  /** Every device's draft uploads and when it was last seen. */
  auditUploads(): Promise<UploadsAuditPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"uploads.audit.response">({
      message: { type: "uploads.audit.request" },
    });
  }

  /**
   * Plan (apply false) or apply a rebuild of the upload record from what is on the host.
   * Applying deletes the uploads nothing mentions or holds; ask the person first.
   */
  rebuildUploads(options: {
    apply: boolean;
    acceptUnaudited?: boolean;
  }): Promise<UploadsRebuildPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"uploads.rebuild.response">({
      message: {
        type: "uploads.rebuild.request",
        apply: options.apply,
        ...(options.acceptUnaudited ? { acceptUnaudited: true } : {}),
      },
      // A rebuild searches every conversation on the host.
      timeout: 600_000,
    });
  }

  /** Release every upload a device's drafts hold. Destructive; ask the person first. */
  releaseUploadDevice(deviceKey: string): Promise<UploadsReleaseDevicePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"uploads.release_device.response">({
      message: { type: "uploads.release_device.request", deviceKey },
    });
  }

  /** What deleting the workspace would remove, and whether any provider blocks it. */
  /**
   * COMPAT(agentDeleteBranches): what deleting the agent would do to its registered worktrees
   * and their branches, for the delete dialog. Gate on `features.agentDeleteBranches`.
   */
  inspectAgentDelete(options: {
    agentId: string;
    requestId?: string;
  }): Promise<AgentDeleteInspectPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"agent.delete.inspect.response">({
      requestId: options.requestId,
      message: {
        type: "agent.delete.inspect.request",
        agentId: options.agentId,
      },
    });
  }

  /**
   * What archiving the workspace would take from disk: the Frogg-owned folder it removes with
   * the reasons removing it loses work, or null when it keeps everything. Warn only when
   * `directory` is set with reasons; everything else about an archive is restorable.
   */
  inspectWorkspaceArchive(options: {
    workspaceId: string;
    requestId?: string;
  }): Promise<WorkspaceArchiveInspectPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.archive.inspect.response">({
      requestId: options.requestId,
      message: {
        type: "workspace.archive.inspect.request",
        workspaceId: options.workspaceId,
      },
    });
  }

  /** Searches archived chats without unarchiving; an empty query lists them all. */
  searchArchivedChats(options: {
    query?: string;
    limit?: number;
    requestId?: string;
  }): Promise<ArchiveChatsSearchPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"archive.chats.search.response">({
      requestId: options.requestId,
      message: {
        type: "archive.chats.search.request",
        ...(options.query ? { query: options.query } : {}),
        ...(options.limit ? { limit: options.limit } : {}),
      },
    });
  }

  /** One archived chat's minimal transcript, read-only. */
  getArchivedChatTranscript(options: {
    workspaceId: string;
    agentId: string;
    requestId?: string;
  }): Promise<ArchiveChatsGetTranscriptPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"archive.chats.get_transcript.response">({
      requestId: options.requestId,
      message: {
        type: "archive.chats.get_transcript.request",
        workspaceId: options.workspaceId,
        agentId: options.agentId,
      },
    });
  }

  inspectWorkspaceDelete(options: {
    workspaceId: string;
    requestId?: string;
  }): Promise<WorkspaceDeleteInspectPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.delete.inspect.response">({
      requestId: options.requestId,
      message: {
        type: "workspace.delete.inspect.request",
        workspaceId: options.workspaceId,
      },
    });
  }

  /**
   * Deletes every conversation in the workspace through its provider, tears it down like an
   * archive and removes its record; the branch only when `deleteBranch` is true. The payload
   * reports partial progress: check `error`, `workspaceDeleted` and `deletedAgentIds`.
   */
  deleteWorkspace(options: {
    workspaceId: string;
    deleteBranch: boolean;
    /** The user confirmed losing the work in the inspect response's worktreesAtRisk. */
    forceWorktrees?: boolean;
    /** The branch option also covers the inspect response's agentBranches. */
    deleteAgentBranches?: boolean;
    requestId?: string;
  }): Promise<WorkspaceDeletePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.delete.response">({
      requestId: options.requestId,
      message: {
        type: "workspace.delete.request",
        workspaceId: options.workspaceId,
        deleteBranch: options.deleteBranch,
        ...(options.forceWorktrees ? { forceWorktrees: true } : {}),
        ...(options.deleteAgentBranches ? { deleteAgentBranches: true } : {}),
      },
      timeout: 300_000,
    });
  }

  async listProjects(options?: string | ProjectListOptions): Promise<ProjectListPayload> {
    const requestId = typeof options === "string" ? options : options?.requestId;
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "project.list.request",
      requestId: resolvedRequestId,
      ...(typeof options === "object" && options.sync ? { sync: options.sync } : {}),
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "project.list.response") return null;
        if (msg.payload.requestId !== resolvedRequestId) return null;
        return msg.payload;
      },
    });
  }

  async openProject(cwd: string, requestId?: string): Promise<OpenProjectPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "open_project_request",
        cwd,
      },
      responseType: "open_project_response",
    });
  }

  async projectImportPrepare(input: {
    source: "daemon" | "client";
    cwd: string;
    conversationDirectory?: string;
  }) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.prepare.response">({
      requestId,
      message: {
        type: "project.import.prepare.request",
        requestId,
        ...input,
      },
      timeout: 120_000,
    });
  }

  async projectImportUpload(input: {
    importId: string;
    path: string;
    kind: "code" | "conversation";
    offset: number;
    contentBase64: string;
    complete: boolean;
  }) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.upload.response">({
      requestId,
      message: { type: "project.import.upload.request", requestId, ...input },
      timeout: 120_000,
    });
  }

  async projectImportPreview(importId: string) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.preview.response">({
      requestId,
      message: {
        type: "project.import.preview.request",
        requestId,
        importId,
      },
      timeout: 120_000,
    });
  }

  async projectImportCommit(importId: string, sessionIds: string[]) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.commit.response">({
      requestId,
      message: {
        type: "project.import.commit.request",
        requestId,
        importId,
        sessionIds,
      },
      timeout: 120_000,
    });
  }

  async projectImportCancel(importId: string) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.cancel.response">({
      requestId,
      message: { type: "project.import.cancel.request", requestId, importId },
      timeout: 120_000,
    });
  }

  async projectImportList(projectId: string) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.list.response">({
      requestId,
      message: { type: "project.import.list.request", requestId, projectId },
      timeout: 120_000,
    });
  }

  async projectImportRead(projectId: string, id: string, offset = 0) {
    const requestId = crypto.randomUUID();
    return this.sendNamespacedCorrelatedSessionRequest<"project.import.read.response">({
      requestId,
      message: {
        type: "project.import.read.request",
        requestId,
        projectId,
        id,
        offset,
      },
      timeout: 120_000,
    });
  }

  async addProject(cwd: string, requestId?: string): Promise<ProjectAddPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "project.add.request",
        cwd,
      },
      responseType: "project.add.response",
    });
  }

  async createProjectDirectory(
    input: { parentPath: string; name: string; registerProject?: boolean },
    requestId?: string,
  ): Promise<ProjectCreateDirectoryPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"project.create_directory.response">({
      requestId,
      message: {
        type: "project.create_directory.request",
        parentPath: input.parentPath,
        name: input.name,
        ...(input.registerProject === false ? { registerProject: false } : {}),
      },
    });
  }

  async searchGithubRepositories(
    input: { query: string; limit?: number },
    requestId?: string,
  ): Promise<WorkspaceGithubSearchRepositoriesPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"workspace.github.search_repositories.response">(
      {
        requestId,
        message: {
          type: "workspace.github.search_repositories.request",
          query: input.query,
          limit: input.limit,
        },
      },
    );
  }

  async cloneGithubProject(
    input: {
      repo: string;
      targetDirectory: string;
      cloneProtocol?: ProjectGithubCloneProtocol;
    },
    requestId?: string,
  ): Promise<ProjectGithubClonePayload> {
    const message = {
      type: "project.github.clone.request",
      repo: input.repo,
      targetDirectory: input.targetDirectory,
      ...(input.cloneProtocol ? { cloneProtocol: input.cloneProtocol } : {}),
    } as const;
    return this.sendNamespacedCorrelatedSessionRequest<"project.github.clone.response">({
      requestId,
      message,
      timeout: PROJECT_GITHUB_CLONE_TIMEOUT_MS,
    });
  }

  async startWorkspaceScript(
    workspaceId: string,
    scriptName: string,
    requestId?: string,
  ): Promise<
    Extract<SessionOutboundMessage, { type: "start_workspace_script_response" }>["payload"]
  > {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "start_workspace_script_request",
        workspaceId,
        scriptName,
      },
      responseType: "start_workspace_script_response",
    });
  }

  async listWorkspaceScripts(
    workspaceId: string,
    requestId?: string,
  ): Promise<
    Extract<SessionOutboundMessage, { type: "workspace.script.list.response" }>["payload"]
  > {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: { type: "workspace.script.list.request", workspaceId },
      responseType: "workspace.script.list.response",
    });
  }

  async startWorkspaceScriptWithStatus(
    workspaceId: string,
    scriptName: string,
    requestId?: string,
  ): Promise<
    Extract<SessionOutboundMessage, { type: "workspace.script.start.response" }>["payload"]
  > {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace.script.start.request",
        workspaceId,
        scriptName,
      },
      responseType: "workspace.script.start.response",
    });
  }

  async stopWorkspaceScript(
    workspaceId: string,
    scriptName: string,
    requestId?: string,
  ): Promise<
    Extract<SessionOutboundMessage, { type: "workspace.script.stop.response" }>["payload"]
  > {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace.script.stop.request",
        workspaceId,
        scriptName,
      },
      responseType: "workspace.script.stop.response",
    });
  }

  async archiveWorkspace(
    workspaceId: string,
    requestId?: string,
  ): Promise<ArchiveWorkspacePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "archive_workspace_request",
        workspaceId,
      },
      responseType: "archive_workspace_response",
    });
  }

  async fetchWorkspaceSetupStatus(
    workspaceId: string,
    requestId?: string,
  ): Promise<WorkspaceSetupStatusPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace_setup_status_request",
        workspaceId,
      },
      responseType: "workspace_setup_status_response",
    });
  }

  async fetchAgent(options: FetchAgentOptions): Promise<FetchAgentResult | null>;
  async fetchAgent(agentId: string, requestId?: string): Promise<FetchAgentResult | null>;
  async fetchAgent(
    agentId: string,
    options?: LegacyFetchAgentOptions,
  ): Promise<FetchAgentResult | null>;
  async fetchAgent(
    input: FetchAgentOptions | string,
    legacyOptions?: LegacyFetchAgentOptions | string,
  ): Promise<FetchAgentResult | null> {
    const options = normalizeFetchAgentOptions(input, legacyOptions);
    const resolvedRequestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_agent_request",
      requestId: resolvedRequestId,
      agentId: options.agentId,
    });
    const payload = await this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_agent_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
    if (!payload.agent) {
      return null;
    }
    return { agent: payload.agent, project: payload.project ?? null };
  }

  private resubscribeCheckoutDiffSubscriptions(): void {
    if (this.checkoutDiffSubscriptions.size === 0) {
      return;
    }
    for (const [subscriptionId, subscription] of this.checkoutDiffSubscriptions) {
      const message = SessionInboundMessageSchema.parse({
        type: "subscribe_checkout_diff_request",
        subscriptionId,
        cwd: subscription.cwd,
        compare: subscription.compare,
        requestId: this.createRequestId(),
      });
      this.sendSessionMessage(message);
    }
  }

  private resubscribeTerminalDirectorySubscriptions(): void {
    if (this.terminalDirectorySubscriptions.size === 0) {
      return;
    }
    for (const subscription of this.terminalDirectorySubscriptions.values()) {
      this.sendSessionMessage({
        type: "subscribe_terminals_request",
        cwd: subscription.cwd,
        ...(subscription.workspaceId !== undefined
          ? { workspaceId: subscription.workspaceId }
          : {}),
      });
    }
  }

  private resubscribeFileSubscriptions(): void {
    for (const [subscriptionId, subscription] of this.fileSubscriptions) {
      void this.sendCorrelatedSessionRequest({
        message: {
          type: "fs.file.subscribe.request",
          cwd: subscription.cwd,
          path: subscription.path,
          subscriptionId,
        },
        responseType: "fs.file.subscribe.response",
      })
        .then((payload) => subscription.onUpdate(payload.initial))
        .catch(() => undefined);
    }
  }

  // ============================================================================
  // Agent Lifecycle
  // ============================================================================

  async createAgent(options: CreateAgentRequestOptions): Promise<AgentSnapshotPayload> {
    const requestId = this.createRequestId(options.requestId);
    const config = resolveAgentConfig(options);

    const message = SessionInboundMessageSchema.parse({
      type: "create_agent_request",
      requestId,
      config,
      ...(options.env ? { env: options.env } : {}),
      ...(options.workspaceId !== undefined ? { workspaceId: options.workspaceId } : {}),
      ...(options.callerAgentId !== undefined ? { callerAgentId: options.callerAgentId } : {}),
      ...(options.detached ? { detached: true } : {}),
      ...(options.group ? { group: options.group } : {}),
      ...(options.initialPrompt ? { initialPrompt: options.initialPrompt } : {}),
      ...(options.clientMessageId ? { clientMessageId: options.clientMessageId } : {}),
      ...(options.outputSchema ? { outputSchema: options.outputSchema } : {}),
      ...(options.images && options.images.length > 0 ? { images: options.images } : {}),
      ...(options.attachments && options.attachments.length > 0
        ? { attachments: options.attachments }
        : {}),
      ...(options.git ? { git: options.git } : {}),
      ...(options.worktree ? { worktree: options.worktree } : {}),
      ...(options.autoArchive !== undefined ? { autoArchive: options.autoArchive } : {}),
      ...(options.forkSource ? { forkSource: options.forkSource } : {}),
      ...(options.worktreeName ? { worktreeName: options.worktreeName } : {}),
      ...(options.labels && Object.keys(options.labels).length > 0
        ? { labels: options.labels }
        : {}),
    });

    const status = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const created = AgentCreatedStatusPayloadSchema.safeParse(msg.payload);
        if (created.success && created.data.requestId === requestId) {
          return created.data;
        }
        const failed = AgentCreateFailedStatusPayloadSchema.safeParse(msg.payload);
        if (failed.success && failed.data.requestId === requestId) {
          return failed.data;
        }
        return null;
      },
    });
    if (status.status === "agent_create_failed") {
      throw new Error(status.error);
    }

    return status.agent;
  }

  /**
   * COMPAT(agentDelete): deletes the conversation everywhere (create_agent descendants, the
   * provider's copy, uploads, registered worktrees, a chat's memory, then the record). Rejects,
   * leaving the agent, when the delete refuses or fails; `gaps` lists what it had to leave
   * behind. Gate on `features.agentDelete`: older daemons only drop Frogg's record.
   * Throws `WorktreesAtRiskError` when worktrees hold work and `forceWorktrees` is not set.
   */
  async deleteAgent(
    agentId: string,
    options: { forceWorktrees?: boolean; deleteBranches?: boolean } = {},
  ): Promise<{ gaps: string[] }> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.delete.request",
      agentId,
      requestId,
      ...(options.forceWorktrees ? { forceWorktrees: true } : {}),
      ...(options.deleteBranches ? { deleteBranches: true } : {}),
    });
    const payload: AgentDeleteResponseMessage["payload"] = await this.sendRequest({
      requestId,
      message,
      timeout: 60_000,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.delete.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (payload.worktreesAtRisk && payload.worktreesAtRisk.length > 0) {
      throw new WorktreesAtRiskError(
        payload.error ?? "Worktrees hold work the delete would lose.",
        payload.worktreesAtRisk,
      );
    }
    if (payload.error) {
      throw new Error(payload.error);
    }
    return { gaps: payload.gaps ?? [] };
  }

  /** COMPAT(agentSessionData): what the agent's session owns on disk. Gate on `features.agentSessionData`. */
  listAgentData(
    agentId: string,
    options?: { requestId?: string },
  ): Promise<AgentDataListResponseMessage["payload"]> {
    return this.sendNamespacedCorrelatedSessionRequest<"agent.data.list.response">({
      requestId: options?.requestId,
      message: { type: "agent.data.list.request", agentId },
    });
  }

  /**
   * COMPAT(agentSessionData): records a provider-made worktree against the agent named by
   * `agentId`, or else by its provider session id. Gate on `features.agentSessionData`.
   */
  registerAgentWorktree(options: {
    path: string;
    agentId?: string;
    providerSessionId?: string;
    requestId?: string;
  }): Promise<AgentWorktreeRegisterResponseMessage["payload"]> {
    return this.sendNamespacedCorrelatedSessionRequest<"agent.worktree.register.response">({
      requestId: options.requestId,
      message: {
        type: "agent.worktree.register.request",
        ...worktreeRegistrant(options),
      },
    });
  }

  /** COMPAT(agentSessionData): drops a registration made by {@link registerAgentWorktree}. */
  unregisterAgentWorktree(options: {
    path: string;
    agentId?: string;
    providerSessionId?: string;
    requestId?: string;
  }): Promise<AgentWorktreeUnregisterResponseMessage["payload"]> {
    return this.sendNamespacedCorrelatedSessionRequest<"agent.worktree.unregister.response">({
      requestId: options.requestId,
      message: {
        type: "agent.worktree.unregister.request",
        ...worktreeRegistrant(options),
      },
    });
  }

  async archiveAgent(agentId: string): Promise<{ archivedAt: string }> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "archive_agent_request",
      agentId,
      requestId,
    });
    const result = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent_archived") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    return { archivedAt: result.archivedAt };
  }

  async detachAgent(agentId: string): Promise<void> {
    const payload = await this.sendNamespacedCorrelatedSessionRequest<"agent.detach.response">({
      message: {
        type: "agent.detach.request",
        agentId,
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "detachAgent rejected");
    }
  }

  async markAgentUnread(agentId: string): Promise<void> {
    const payload = await this.sendNamespacedCorrelatedSessionRequest<"agent.mark_unread.response">(
      {
        message: {
          type: "agent.mark_unread.request",
          agentId,
        },
      },
    );
    if (!payload.accepted) {
      throw new Error(payload.error ?? "markAgentUnread rejected");
    }
  }

  async cancelAgentAutoResume(agentId: string): Promise<void> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"agent.cancel_auto_resume.response">({
        message: {
          type: "agent.cancel_auto_resume.request",
          agentId,
        },
      });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "cancelAgentAutoResume rejected");
    }
  }

  async updateAgent(
    agentId: string,
    updates: { name?: string; labels?: Record<string, string> },
  ): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "update_agent_request",
      agentId,
      ...(updates.name !== undefined ? { name: updates.name } : {}),
      ...(updates.labels && Object.keys(updates.labels).length > 0
        ? { labels: updates.labels }
        : {}),
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "update_agent_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "updateAgent rejected");
    }
  }

  async renameProject(
    projectId: string,
    customName: string | null,
    requestId?: string,
  ): Promise<{ customName: string | null }> {
    const payload = await this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "project.rename.request",
        projectId,
        customName,
      },
      responseType: "project.rename.response",
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "renameProject rejected");
    }
    return { customName: payload.customName };
  }

  async setProjectIcon(
    projectId: string,
    source: ProjectIconSource,
    requestId?: string,
  ): Promise<void> {
    const payload = await this.sendNamespacedCorrelatedSessionRequest<"project.icon.set.response">({
      requestId,
      message: { type: "project.icon.set.request", projectId, source },
    });
    if (!payload.accepted) throw new Error(payload.error ?? "setProjectIcon rejected");
  }

  async removeProject(
    projectId: string,
    requestId?: string,
  ): Promise<{ removedWorkspaceIds: string[]; gaps: string[] }> {
    const payload = await this.sendNamespacedCorrelatedSessionRequest<"project.remove.response">({
      requestId,
      message: {
        type: "project.remove.request",
        projectId,
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "removeProject rejected");
    }
    return {
      removedWorkspaceIds: payload.removedWorkspaceIds,
      gaps: payload.gaps ?? [],
    };
  }

  // COMPAT(projectDelete): added in v1.6.11; gate on `features.projectDelete`.
  inspectProjectDelete(options: {
    projectId: string;
    requestId?: string;
  }): Promise<ProjectDeleteInspectPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"project.delete.inspect.response">({
      requestId: options.requestId,
      message: {
        type: "project.delete.inspect.request",
        projectId: options.projectId,
      },
    });
  }

  /**
   * Deletes the project: every one of its sessions (archived ones included) the way
   * deleteWorkspace does, then its imported conversations, icon and record. Branches are
   * always kept. The payload reports partial progress: check `error`, `projectDeleted` and
   * `deletedWorkspaceIds`; `gaps` is what the delete left behind, for the user to see.
   */
  deleteProject(options: {
    projectId: string;
    /** The user confirmed losing the work counted in the inspect's atRiskWorktreeCount. */
    forceWorktrees?: boolean;
    requestId?: string;
  }): Promise<ProjectDeletePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"project.delete.response">({
      requestId: options.requestId,
      message: {
        type: "project.delete.request",
        projectId: options.projectId,
        ...(options.forceWorktrees ? { forceWorktrees: true } : {}),
      },
      timeout: 600_000,
    });
  }

  async setWorkspaceTitle(
    workspaceId: string,
    title: string | null,
    requestId?: string,
  ): Promise<{ title: string | null }> {
    const payload = await this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace.title.set.request",
        workspaceId,
        title,
      },
      responseType: "workspace.title.set.response",
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setWorkspaceTitle rejected");
    }
    return { title: payload.title };
  }

  async setWorkspacePinned(
    workspaceId: string,
    pinned: boolean,
    requestId?: string,
  ): Promise<{ pinnedAt: string | null }> {
    const payload = await this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace.pin.set.request",
        workspaceId,
        pinned,
      },
      responseType: "workspace.pin.set.response",
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setWorkspacePinned rejected");
    }
    return { pinnedAt: payload.pinnedAt };
  }

  /** What an `s_…` or `w_…` ID names on this host, archived items included; null when nothing. */
  async resolveSessionReference(
    reference: string,
    requestId?: string,
  ): Promise<SessionReferenceTargetPayload | null> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"session.reference.resolve.response">({
        requestId,
        message: { type: "session.reference.resolve.request", reference },
      });
    if (payload.error) throw new Error(payload.error);
    return payload.target;
  }

  async inspectWorkspaceRecovery(
    workspaceId: string,
    requestId?: string,
  ): Promise<WorkspaceRecoveryState> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"workspace.recovery.inspect.response">({
        requestId,
        message: {
          type: "workspace.recovery.inspect.request",
          workspaceId,
        },
      });
    return payload.state;
  }

  async restoreWorkspace(workspaceId: string, requestId?: string): Promise<void> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"workspace.recovery.restore.response">({
        requestId,
        message: {
          type: "workspace.recovery.restore.request",
          workspaceId,
        },
        timeout: 150_000,
      });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "Workspace recovery was rejected by the host");
    }
  }

  async resumeAgent(
    handle: AgentPersistenceHandle,
    overrides?: Partial<AgentSessionConfig>,
  ): Promise<AgentSnapshotPayload> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "resume_agent_request",
      requestId,
      handle,
      ...(overrides ? { overrides } : {}),
    });

    const status = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const resumed = AgentResumedStatusPayloadSchema.safeParse(msg.payload);
        if (resumed.success && resumed.data.requestId === requestId) {
          return resumed.data;
        }
        return null;
      },
    });

    return status.agent;
  }

  async importAgent(input: ImportAgentInput): Promise<AgentSnapshotPayload> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "import_agent_request",
      requestId,
      ...("providerId" in input
        ? {
            providerId: input.providerId,
            providerHandleId: input.providerHandleId,
          }
        : { provider: input.provider, sessionId: input.sessionId }),
      ...(input.cwd ? { cwd: input.cwd } : {}),
      ...(input.workspaceId ? { workspaceId: input.workspaceId } : {}),
      ...(input.labels && Object.keys(input.labels).length > 0 ? { labels: input.labels } : {}),
    });

    const status = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const resumed = AgentResumedStatusPayloadSchema.safeParse(msg.payload);
        if (resumed.success && resumed.data.requestId === requestId) {
          return resumed.data;
        }

        const failed = AgentCreateFailedStatusPayloadSchema.safeParse(msg.payload);
        if (failed.success && failed.data.requestId === requestId) {
          return failed.data;
        }

        return null;
      },
    });

    if (status.status === "agent_create_failed") {
      throw new Error(status.error);
    }

    return status.agent;
  }

  /** Reload agents when each is idle; never cancels a run. Gate on `features.reloadWhenIdle`. */
  async reloadAgentsWhenIdle(
    input: { agentIds?: string[]; wait?: boolean; timeoutMs?: number } = {},
    requestId?: string,
  ): Promise<AgentReloadWhenIdlePayload> {
    const waitTimeout = input.timeoutMs ?? 10 * 60_000;
    return this.sendNamespacedCorrelatedSessionRequest<"agent.reload_when_idle.response">({
      requestId,
      message: {
        type: "agent.reload_when_idle.request",
        ...(input.agentIds ? { agentIds: input.agentIds } : {}),
        ...(input.wait ? { wait: true, timeoutMs: waitTimeout } : {}),
      },
      timeout: input.wait ? waitTimeout + 30_000 : 120_000,
    });
  }

  async refreshAgent(agentId: string, requestId?: string): Promise<AgentRefreshedStatusPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "refresh_agent_request",
      agentId,
      requestId: resolvedRequestId,
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const refreshed = AgentRefreshedStatusPayloadSchema.safeParse(msg.payload);
        if (refreshed.success && refreshed.data.requestId === resolvedRequestId) {
          return refreshed.data;
        }
        return null;
      },
    });
  }

  async fetchAgentTimeline(
    agentId: string,
    options: FetchAgentTimelineOptions = {},
  ): Promise<FetchAgentTimelinePayload> {
    const resolvedRequestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "fetch_agent_timeline_request",
      agentId,
      requestId: resolvedRequestId,
      ...(options.direction ? { direction: options.direction } : {}),
      ...(options.cursor ? { cursor: options.cursor } : {}),
      ...(typeof options.limit === "number" ? { limit: options.limit } : {}),
      ...(options.projection ? { projection: options.projection } : {}),
      ...(options.mergeWindow === true ? { mergeWindow: true } : {}),
    });

    const payload = await this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "fetch_agent_timeline_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });

    if (payload.error) {
      throw new Error(payload.error);
    }

    return payload;
  }

  async listAgentTimelinePrompts(
    agentId: string,
    options: { requestId?: string; timeout?: number } = {},
  ): Promise<AgentTimelinePromptIndexPayload> {
    const requestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "agent.timeline.list_prompts.request",
      agentId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (response) =>
        response.type === "agent.timeline.list_prompts.response" &&
        response.payload.requestId === requestId
          ? response.payload
          : null,
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
    return payload;
  }

  async searchAgentTimeline(
    agentId: string,
    query: string,
    options: { requestId?: string; timeout?: number } = {},
  ): Promise<AgentTimelineSearchPayload> {
    const requestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "agent.timeline.search.request",
      agentId,
      requestId,
      query,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (response) =>
        response.type === "agent.timeline.search.response" &&
        response.payload.requestId === requestId
          ? response.payload
          : null,
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
    return payload;
  }

  async listProviderSubagents(
    parentAgentId: string,
    options: { requestId?: string; timeout?: number } = {},
  ): Promise<ProviderSubagentListPayload> {
    const requestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "agent.provider_subagents.list.request",
      parentAgentId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (response) =>
        response.type === "agent.provider_subagents.list.response" &&
        response.payload.requestId === requestId
          ? response.payload
          : null,
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
    return payload;
  }

  async fetchProviderSubagentTimeline(
    parentAgentId: string,
    subagentId: string,
    options: FetchProviderSubagentTimelineOptions = {},
  ): Promise<ProviderSubagentTimelinePayload> {
    const requestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "agent.provider_subagents.timeline.get.request",
      parentAgentId,
      subagentId,
      requestId,
      ...(options.direction ? { direction: options.direction } : {}),
      ...(options.cursor ? { cursor: options.cursor } : {}),
      ...(typeof options.limit === "number" ? { limit: options.limit } : {}),
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      timeout: options.timeout,
      options: { skipQueue: true },
      select: (response) =>
        response.type === "agent.provider_subagents.timeline.get.response" &&
        response.payload.requestId === requestId
          ? response.payload
          : null,
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
    return payload;
  }

  async setAgentTimelineSubscription(agentIds: string[]): Promise<void> {
    // COMPAT(selectiveAgentTimeline): added in v0.1.106. Old daemons keep their
    // legacy global stream and do not understand this RPC. Remove after
    // 2027-01-12 once the supported daemon floor is >= v0.1.106.
    if (!this.lastServerInfoMessage?.features?.selectiveAgentTimeline) {
      return;
    }

    const requestId = this.createRequestId();
    const normalizedAgentIds = [...new Set(agentIds)].sort();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.timeline.set_subscription.request",
      agentIds: normalizedAgentIds,
      requestId,
    });

    await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (response) => {
        if (response.type !== "agent.timeline.set_subscription.response") {
          return null;
        }
        return response.payload.requestId === requestId ? response.payload : null;
      },
    });
  }

  async buildAgentForkContext(
    agentId: string,
    options: AgentForkContextOptions = {},
  ): Promise<AgentForkContextPayload> {
    const resolvedRequestId = this.createRequestId(options.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "agent.fork_context.request",
      agentId,
      requestId: resolvedRequestId,
      ...(options.boundaryCursor ? { boundaryCursor: options.boundaryCursor } : {}),
      ...(options.boundaryMessageId ? { boundaryMessageId: options.boundaryMessageId } : {}),
    });

    const payload = await this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: 15000,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.fork_context.response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });

    if (payload.error) {
      throw new Error(payload.error);
    }

    return payload;
  }

  // ============================================================================
  // Agent Interaction
  // ============================================================================

  async sendAgentMessage(
    agentId: string,
    text: string,
    options?: SendMessageOptions,
  ): Promise<void> {
    if (options?.senderAgentId !== undefined) {
      // An older daemon drops the sender and would deliver the text as the user's own message.
      this.requireAgentMessageSenderSupport();
    }
    const requestId = this.createRequestId();
    const messageId = options?.messageId ?? crypto.randomUUID();
    // COMPAT(agentMessageDelivery): added in v1.6.10, remove gate after 2027-12-03.
    const whenSteerRefused =
      this.lastServerInfoMessage?.features?.agentMessageDelivery === true
        ? options?.whenSteerRefused
        : undefined;
    const message = SessionInboundMessageSchema.parse({
      type: "send_agent_message_request",
      requestId,
      agentId,
      text,
      ...(options?.senderAgentId !== undefined ? { senderAgentId: options.senderAgentId } : {}),
      ...(messageId ? { messageId } : {}),
      ...(options?.activeTurnBehavior ? { activeTurnBehavior: options.activeTurnBehavior } : {}),
      ...(whenSteerRefused ? { whenSteerRefused } : {}),
      ...(options?.images ? { images: options.images } : {}),
      ...(options?.attachments ? { attachments: options.attachments } : {}),
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      ...(whenSteerRefused === "wait" ? { timeout: WAITING_SEND_TIMEOUT_MS } : {}),
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "send_agent_message_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      const error = new Error(payload.error ?? "sendAgentMessage rejected");
      if (payload.errorCode) Object.assign(error, { code: payload.errorCode });
      throw error;
    }
  }

  async sendMessage(agentId: string, text: string, options?: SendMessageOptions): Promise<void> {
    await this.sendAgentMessage(agentId, text, options);
  }

  async rewindAgent(
    agentId: string,
    messageId: string,
    mode: "conversation" | "files" | "both",
  ): Promise<AgentRewindResponseMessage["payload"]> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.rewind.request",
      requestId,
      agentId,
      messageId,
      mode,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.rewind.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.ok) {
      throw new Error(payload.error ?? "Agent rewind failed");
    }
    return payload;
  }

  /** Removes a failed prompt the provider never recorded, with its failure reports. */
  async dismissFailedPrompt(
    agentId: string,
    messageId: string,
  ): Promise<AgentDismissFailedPromptResponseMessage["payload"]> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.dismiss_failed_prompt.request",
      requestId,
      agentId,
      messageId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.dismiss_failed_prompt.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.ok) {
      throw new Error(payload.error ?? "Dismissing the prompt failed");
    }
    return payload;
  }

  /**
   * Branches an agent through its provider's native fork. Resolves with the new
   * agent's id, or `null` when the provider cannot fork natively so the caller
   * can fall back to a chat-history attachment.
   */
  async branchAgent(
    agentId: string,
    options: AgentForkContextOptions & AgentBranchLaunchOptions = {},
  ): Promise<string | null> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.branch.request",
      requestId,
      agentId,
      ...(options.boundaryCursor ? { boundaryCursor: options.boundaryCursor } : {}),
      ...(options.boundaryMessageId ? { boundaryMessageId: options.boundaryMessageId } : {}),
      ...(options.workspaceId ? { workspaceId: options.workspaceId } : {}),
      ...(options.title ? { title: options.title } : {}),
      ...(options.modeId ? { modeId: options.modeId } : {}),
      ...(options.labels ? { labels: options.labels } : {}),
      ...(options.env ? { env: options.env } : {}),
      ...(options.requireIdle ? { requireIdle: true } : {}),
    });
    const payload: AgentBranchResponseMessage["payload"] = await this.sendRequest({
      requestId,
      message,
      timeout: 120_000,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.branch.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (payload.unsupported) {
      return null;
    }
    if (!payload.branchedAgentId) {
      throw new Error(payload.error ?? "Agent branch failed");
    }
    return payload.branchedAgentId;
  }

  async cancelAgent(agentId: string): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "cancel_agent_request",
      agentId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "cancel_agent_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (payload.error) {
      throw new Error(payload.error);
    }
  }

  async setAgentMode(agentId: string, modeId: string): Promise<AgentProviderNotice | null> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "set_agent_mode_request",
      agentId,
      modeId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "set_agent_mode_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setAgentMode rejected");
    }
    return payload.notice ?? null;
  }

  async setAgentModel(agentId: string, modelId: string | null): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "set_agent_model_request",
      agentId,
      modelId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "set_agent_model_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setAgentModel rejected");
    }
  }

  async setAgentFeature(agentId: string, featureId: string, value: unknown): Promise<void> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "set_agent_feature_request",
      agentId,
      featureId,
      value,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "set_agent_feature_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setAgentFeature rejected");
    }
  }

  async setAgentThinkingOption(
    agentId: string,
    thinkingOptionId: string | null,
  ): Promise<AgentProviderNotice | null> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "set_agent_thinking_request",
      agentId,
      thinkingOptionId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "set_agent_thinking_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "setAgentThinkingOption rejected");
    }
    return payload.notice ?? null;
  }

  /**
   * Applies a whole agent-config bundle in one request. Use this instead of
   * chaining the single-field setters when the values belong together so client
   * interruption and other mutations cannot interleave between steps. A
   * provider rejection can still leave earlier steps applied.
   * Gated on `server_info.features.agentConfigApply`.
   */
  async applyAgentConfig(
    agentId: string,
    config: AgentConfigApply,
  ): Promise<AgentProviderNotice | null> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.config.apply.request",
      agentId,
      config,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.config.apply.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "applyAgentConfig rejected");
    }
    return payload.notice ?? null;
  }

  /**
   * COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
   *
   * Moves a live agent onto another of its provider's accounts, carrying the
   * conversation with it. `providerAccountId` is two-valued: `null` is the
   * provider's implicit default account, a string names a stored one.
   *
   * The agent resumes on the new sign-in with its whole context re-sent and no
   * prompt cache to hit, so callers are expected to have said as much before
   * calling. Gated on `server_info.features.agentProviderAccountTransfer`.
   */
  async transferAgentProviderAccount(
    agentId: string,
    providerAccountId: string | null,
  ): Promise<AgentProviderNotice | null> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.provider_account.transfer.request",
      agentId,
      providerAccountId,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.provider_account.transfer.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      throw new Error(payload.error ?? "transferAgentProviderAccount rejected");
    }
    return payload.notice ?? null;
  }

  /**
   * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
   *
   * Ends the agent's provider conversation and starts a fresh one primed with a
   * cheap summary of it. Omitted target fields keep the agent's current value,
   * so the same call is a same-account cut, an account move or a provider
   * switch. Waits for the summary, hence the long timeout. Gated on
   * `server_info.features.agentCleanCut`.
   */
  async cleanCutAgent(
    agentId: string,
    target: {
      provider?: string;
      providerAccountId?: string | null;
      model?: string | null;
      thinkingOptionId?: string | null;
      /** COMPAT(agentCleanCutSummariser): send only when the daemon advertises it. */
      summariser?: CleanCutSummariser;
    } = {},
  ): Promise<{ subagents: AgentCleanCutSubagentResult[] }> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "agent.clean_cut.request",
      agentId,
      ...target,
      requestId,
    });
    const payload = await this.sendRequest({
      requestId,
      message,
      timeout: CLEAN_CUT_TIMEOUT_MS,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent.clean_cut.response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!payload.accepted) {
      const failure = toCleanCutFailure(payload.failure);
      throw new CleanCutRejectedError(
        payload.error ?? failure?.message ?? "cleanCutAgent rejected",
        failure,
      );
    }
    // COMPAT(agentCleanCutSubagents): older daemons omit the list.
    return { subagents: payload.subagents ?? [] };
  }

  async restartServer(reason?: string, requestId?: string): Promise<RestartRequestedStatusPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "restart_server_request",
      ...(reason && reason.trim().length > 0 ? { reason } : {}),
      requestId: resolvedRequestId,
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const restarted = RestartRequestedStatusPayloadSchema.safeParse(msg.payload);
        if (!restarted.success) {
          return null;
        }
        if (restarted.data.requestId !== resolvedRequestId) {
          return null;
        }
        return restarted.data;
      },
    });
  }

  async shutdownServer(options?: ShutdownServerOptions): Promise<ShutdownRequestedStatusPayload> {
    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "shutdown_server_request",
      requestId: resolvedRequestId,
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: options?.timeout,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "status") {
          return null;
        }
        const shutdown = ShutdownRequestedStatusPayloadSchema.safeParse(msg.payload);
        if (!shutdown.success) {
          return null;
        }
        if (shutdown.data.requestId !== resolvedRequestId) {
          return null;
        }
        return shutdown.data;
      },
    });
  }

  async updateDaemon(requestId?: string): Promise<DaemonUpdateResponse["payload"]> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "daemon.update.request",
      requestId: resolvedRequestId,
    });
    return this.sendRequest({
      requestId: resolvedRequestId,
      message,
      timeout: 300_000, // 5 minutes — npm update can be slow on remote machines
      options: { skipQueue: true },
      select: (msg) => {
        const parsed = DaemonUpdateResponseSchema.safeParse(msg);
        if (!parsed.success) {
          return null;
        }
        if (parsed.data.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return parsed.data.payload;
      },
    });
  }

  // ============================================================================
  // Audio / Voice
  // ============================================================================

  async setVoiceMode(enabled: boolean, agentId?: string): Promise<SetVoiceModePayload> {
    const requestId = this.createRequestId();
    const message = SessionInboundMessageSchema.parse({
      type: "set_voice_mode",
      enabled,
      ...(agentId ? { agentId } : {}),
      requestId,
    });
    const response = await this.sendRequest({
      requestId,
      message,
      select: (msg) => {
        if (msg.type !== "set_voice_mode_response") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        return msg.payload;
      },
    });
    if (!response.accepted) {
      const codeSuffix =
        typeof response.reasonCode === "string" && response.reasonCode.trim().length > 0
          ? ` (${response.reasonCode})`
          : "";
      throw new Error((response.error ?? "Failed to set voice mode") + codeSuffix);
    }
    return response;
  }

  async sendVoiceAudioChunk(audio: string, format: string, isLast = false): Promise<void> {
    this.sendSessionMessage({
      type: "voice_audio_chunk",
      audio,
      format,
      isLast,
    });
  }

  async startDictationStream(dictationId: string, format: string): Promise<void> {
    const ack = this.waitForWithCancel(
      (msg) => {
        if (msg.type !== "dictation_stream_ack") {
          return null;
        }
        if (msg.payload.dictationId !== dictationId) {
          return null;
        }
        if (msg.payload.ackSeq !== -1) {
          return null;
        }
        return msg.payload;
      },
      30000,
      { skipQueue: true },
    );
    const ackPromise = ack.promise.then(() => undefined);

    const streamError = this.waitForWithCancel(
      (msg) => {
        if (msg.type !== "dictation_stream_error") {
          return null;
        }
        if (msg.payload.dictationId !== dictationId) {
          return null;
        }
        return msg.payload;
      },
      30000,
      { skipQueue: true },
    );
    const errorPromise = streamError.promise.then((payload) => {
      throw new Error(payload.error);
    });

    const cleanupError = new Error("Cancelled dictation start waiter");
    try {
      this.sendSessionMessageStrict({
        type: "dictation_stream_start",
        dictationId,
        format,
      });
      await Promise.race([ackPromise, errorPromise]);
    } finally {
      ack.cancel(cleanupError);
      streamError.cancel(cleanupError);
      void ackPromise.catch(() => undefined);
      void errorPromise.catch(() => undefined);
    }
  }

  sendDictationStreamChunk(dictationId: string, seq: number, audio: string, format: string): void {
    this.sendSessionMessageStrict({
      type: "dictation_stream_chunk",
      dictationId,
      seq,
      audio,
      format,
    });
  }

  async finishDictationStream(
    dictationId: string,
    finalSeq: number,
  ): Promise<{ dictationId: string; text: string }> {
    const final = this.waitForWithCancel(
      (msg) => {
        if (msg.type !== "dictation_stream_final") {
          return null;
        }
        if (msg.payload.dictationId !== dictationId) {
          return null;
        }
        return msg.payload;
      },
      0,
      { skipQueue: true },
    );

    const streamError = this.waitForWithCancel(
      (msg) => {
        if (msg.type !== "dictation_stream_error") {
          return null;
        }
        if (msg.payload.dictationId !== dictationId) {
          return null;
        }
        return msg.payload;
      },
      0,
      { skipQueue: true },
    );

    const finishAccepted = this.waitForWithCancel<DictationFinishAcceptedPayload>(
      (msg) => {
        if (msg.type !== "dictation_stream_finish_accepted") {
          return null;
        }
        if (msg.payload.dictationId !== dictationId) {
          return null;
        }
        return msg.payload;
      },
      DEFAULT_DICTATION_FINISH_ACCEPT_TIMEOUT_MS,
      { skipQueue: true },
    );

    const finalPromise = final.promise;
    const errorPromise = streamError.promise.then((payload) => {
      throw new Error(payload.error);
    });
    const finishAcceptedPromise = finishAccepted.promise;

    const finalOutcomePromise = finalPromise.then((payload) => ({
      kind: "final" as const,
      payload,
    }));
    const errorOutcomePromise = errorPromise.then(
      () => ({
        kind: "error" as const,
        error: new Error("Unexpected dictation stream error state"),
      }),
      (error) => ({
        kind: "error" as const,
        error: error instanceof Error ? error : new Error(String(error)),
      }),
    );
    const finishAcceptedOutcomePromise = finishAcceptedPromise.then(
      (payload) => ({ kind: "accepted" as const, payload }),
      (error) => {
        if (isWaiterTimeoutError(error)) {
          return { kind: "accepted_timeout" as const };
        }
        return {
          kind: "accepted_error" as const,
          error: error instanceof Error ? error : new Error(String(error)),
        };
      },
    );

    const waitForFinalResult = async (
      timeoutMs: number,
    ): Promise<{ dictationId: string; text: string }> => {
      if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
        const outcome = await Promise.race([finalOutcomePromise, errorOutcomePromise]);
        if (outcome.kind === "error") {
          throw outcome.error;
        }
        return outcome.payload;
      }

      let timeoutHandle: ReturnType<typeof setTimeout> | null = null;
      const timeoutPromise = new Promise<{ kind: "timeout" }>((resolve) => {
        timeoutHandle = setTimeout(() => resolve({ kind: "timeout" }), timeoutMs);
      });

      const outcome = await Promise.race([
        finalOutcomePromise,
        errorOutcomePromise,
        timeoutPromise,
      ]);

      if (timeoutHandle) {
        clearTimeout(timeoutHandle);
      }

      if (outcome.kind === "timeout") {
        throw new Error(`Timeout waiting for dictation finalization (${timeoutMs}ms)`);
      }
      if (outcome.kind === "error") {
        throw outcome.error;
      }
      return outcome.payload;
    };

    const cleanupError = new Error("Cancelled dictation finish waiter");
    try {
      this.sendSessionMessageStrict({
        type: "dictation_stream_finish",
        dictationId,
        finalSeq,
      });
      const firstOutcome = await Promise.race([
        finalOutcomePromise,
        errorOutcomePromise,
        finishAcceptedOutcomePromise,
      ]);

      if (firstOutcome.kind === "final") {
        return firstOutcome.payload;
      }
      if (firstOutcome.kind === "error") {
        throw firstOutcome.error;
      }

      if (firstOutcome.kind === "accepted") {
        return await waitForFinalResult(
          firstOutcome.payload.timeoutMs + DEFAULT_DICTATION_FINISH_TIMEOUT_GRACE_MS,
        );
      }

      return await waitForFinalResult(DEFAULT_DICTATION_FINISH_FALLBACK_TIMEOUT_MS);
    } finally {
      final.cancel(cleanupError);
      streamError.cancel(cleanupError);
      finishAccepted.cancel(cleanupError);
      void finalPromise.catch(() => undefined);
      void errorPromise.catch(() => undefined);
      void finishAcceptedPromise.catch(() => undefined);
    }
  }

  cancelDictationStream(dictationId: string): void {
    this.sendSessionMessageStrict({
      type: "dictation_stream_cancel",
      dictationId,
    });
  }

  async abortRequest(): Promise<void> {
    this.sendSessionMessage({ type: "abort_request" });
  }

  async audioPlayed(id: string): Promise<void> {
    this.sendSessionMessage({ type: "audio_played", id });
  }

  // ============================================================================
  // Companion
  // ============================================================================

  async startCompanionSession(
    voiceTransport?: {
      kind: "codex-webrtc";
      sdp: string;
    },
    conversation?: CompanionConversationOptions,
  ): Promise<CompanionSessionStartResponse["payload"]> {
    const requestId = this.createRequestId();
    return this.sendRequest({
      requestId,
      message: {
        type: "companion.session.start.request",
        requestId,
        voiceTransport,
        conversation,
      },
      select: (msg) => {
        if (msg.type !== "companion.session.start.response") return null;
        if (msg.payload.requestId !== requestId) return null;
        return msg.payload;
      },
    });
  }

  async stopCompanionSession(): Promise<void> {
    const requestId = this.createRequestId();
    await this.sendRequest({
      requestId,
      message: { type: "companion.session.stop.request", requestId },
      select: (msg) => {
        if (msg.type !== "companion.session.stop.response") return null;
        if (msg.payload.requestId !== requestId) return null;
        return msg.payload;
      },
    });
  }

  async sendCompanionAudioChunk(audio: string, format: string, isLast = false): Promise<void> {
    this.sendSessionMessage({
      type: "companion.audio.chunk",
      audio,
      format,
      isLast,
    });
  }

  async companionAudioPlayed(id: string): Promise<void> {
    this.sendSessionMessage({ type: "companion.audio.played", id });
  }

  async sendCompanionMessage(text: string, requestId = this.createRequestId()): Promise<void> {
    const response = await this.sendRequest({
      requestId,
      message: { type: "companion.message.send.request", requestId, text },
      select: (msg) => {
        if (msg.type !== "companion.message.send.response") return null;
        if (msg.payload.requestId !== requestId) return null;
        return msg.payload;
      },
    });
    if (!response.accepted) {
      throw new CompanionMessageRejectedError({
        reasonCode: response.reasonCode,
      });
    }
  }

  async fetchCompanionNotebook(): Promise<CompanionNotebook> {
    const requestId = this.createRequestId();
    const response = await this.sendRequest({
      requestId,
      message: { type: "companion.notebook.fetch.request", requestId },
      select: (msg) => {
        if (msg.type !== "companion.notebook.fetch.response") return null;
        if (msg.payload.requestId !== requestId) return null;
        return msg.payload;
      },
    });
    return response.notebook;
  }

  // ============================================================================
  // Git Operations
  // ============================================================================

  async getCheckoutStatus(
    cwd: string,
    options?: { requestId?: string },
  ): Promise<CheckoutStatusPayload> {
    const requestId = options?.requestId;

    if (!requestId) {
      const existing = this.checkoutStatusInFlight.get(cwd);
      if (existing) {
        return existing;
      }
    }

    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "checkout_status_request",
      cwd,
      requestId: resolvedRequestId,
    });

    const responsePromise = this.sendRequest({
      requestId: resolvedRequestId,
      message,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "checkout_status_response") {
          return null;
        }
        if (msg.payload.requestId !== resolvedRequestId) {
          return null;
        }
        return msg.payload;
      },
    });

    if (!requestId) {
      this.checkoutStatusInFlight.set(cwd, responsePromise);
      void responsePromise
        .finally(() => {
          if (this.checkoutStatusInFlight.get(cwd) === responsePromise) {
            this.checkoutStatusInFlight.delete(cwd);
          }
        })
        .catch(() => undefined);
    }

    return responsePromise;
  }

  private normalizeCheckoutDiffCompare(compare: {
    mode: "uncommitted" | "base";
    baseRef?: string;
    ignoreWhitespace?: boolean;
  }): {
    mode: "uncommitted" | "base";
    baseRef?: string;
    ignoreWhitespace?: boolean;
  } {
    if (compare.mode === "uncommitted") {
      return compare.ignoreWhitespace === true
        ? { mode: "uncommitted", ignoreWhitespace: true }
        : { mode: "uncommitted" };
    }
    const trimmedBaseRef = compare.baseRef?.trim();
    if (!trimmedBaseRef) {
      return compare.ignoreWhitespace === true
        ? { mode: "base", ignoreWhitespace: true }
        : { mode: "base" };
    }
    return compare.ignoreWhitespace === true
      ? { mode: "base", baseRef: trimmedBaseRef, ignoreWhitespace: true }
      : { mode: "base", baseRef: trimmedBaseRef };
  }

  async getCheckoutDiff(
    cwd: string,
    compare: {
      mode: "uncommitted" | "base";
      baseRef?: string;
      ignoreWhitespace?: boolean;
    },
    requestId?: string,
  ): Promise<CheckoutDiffPayload> {
    const oneShotSubscriptionId = `oneshot-checkout-diff:${crypto.randomUUID()}`;
    try {
      const payload = await this.subscribeCheckoutDiff(cwd, compare, {
        subscriptionId: oneShotSubscriptionId,
        requestId,
      });
      return {
        cwd: payload.cwd,
        files: payload.files,
        error: payload.error,
        diffTooLarge: payload.diffTooLarge,
        requestId: payload.requestId,
      };
    } finally {
      try {
        this.unsubscribeCheckoutDiff(oneShotSubscriptionId);
      } catch {
        // Ignore disconnect races during one-shot cleanup.
      }
    }
  }

  async subscribeCheckoutDiff(
    cwd: string,
    compare: {
      mode: "uncommitted" | "base";
      baseRef?: string;
      ignoreWhitespace?: boolean;
    },
    options?: { subscriptionId?: string; requestId?: string },
  ): Promise<SubscribeCheckoutDiffPayload> {
    const subscriptionId = options?.subscriptionId ?? crypto.randomUUID();
    const normalizedCompare = this.normalizeCheckoutDiffCompare(compare);
    const previousSubscription = this.checkoutDiffSubscriptions.get(subscriptionId) ?? null;
    this.checkoutDiffSubscriptions.set(subscriptionId, {
      cwd,
      compare: normalizedCompare,
    });

    const resolvedRequestId = this.createRequestId(options?.requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "subscribe_checkout_diff_request",
      subscriptionId,
      cwd,
      compare: normalizedCompare,
      requestId: resolvedRequestId,
    });

    try {
      return await this.sendCorrelatedRequest({
        requestId: resolvedRequestId,
        message,
        responseType: "subscribe_checkout_diff_response",
        options: { skipQueue: true },
        selectPayload: (payload) => {
          if (payload.subscriptionId !== subscriptionId) {
            return null;
          }
          return payload;
        },
      });
    } catch (error) {
      if (previousSubscription) {
        this.checkoutDiffSubscriptions.set(subscriptionId, previousSubscription);
      } else {
        this.checkoutDiffSubscriptions.delete(subscriptionId);
      }
      throw error;
    }
  }

  unsubscribeCheckoutDiff(subscriptionId: string): void {
    this.checkoutDiffSubscriptions.delete(subscriptionId);
    this.sendSessionMessage({
      type: "unsubscribe_checkout_diff_request",
      subscriptionId,
    });
  }

  async checkoutCommit(
    cwd: string,
    input: { message?: string; addAll?: boolean },
    requestId?: string,
  ): Promise<CheckoutCommitPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_commit_request",
        cwd,
        message: input.message,
        addAll: input.addAll,
      },
      responseType: "checkout_commit_response",
    });
  }

  async checkoutMerge(
    cwd: string,
    input: {
      baseRef?: string;
      strategy?: "merge" | "squash";
      requireCleanTarget?: boolean;
    },
    requestId?: string,
  ): Promise<CheckoutMergePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_merge_request",
        cwd,
        baseRef: input.baseRef,
        strategy: input.strategy,
        requireCleanTarget: input.requireCleanTarget,
      },
      responseType: "checkout_merge_response",
    });
  }

  async checkoutMergeFromBase(
    cwd: string,
    input: { baseRef?: string; requireCleanTarget?: boolean },
    requestId?: string,
  ): Promise<CheckoutMergeFromBasePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_merge_from_base_request",
        cwd,
        baseRef: input.baseRef,
        requireCleanTarget: input.requireCleanTarget,
      },
      responseType: "checkout_merge_from_base_response",
    });
  }

  async checkoutPull(cwd: string, requestId?: string): Promise<CheckoutPullPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_pull_request",
        cwd,
      },
      responseType: "checkout_pull_response",
    });
  }

  async checkoutPush(cwd: string, requestId?: string): Promise<CheckoutPushPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_push_request",
        cwd,
      },
      responseType: "checkout_push_response",
    });
  }

  async checkoutRefresh(cwd: string, requestId?: string): Promise<CheckoutRefreshPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout.refresh.request",
        cwd,
      },
      responseType: "checkout.refresh.response",
    });
  }

  async listCheckoutCommits(
    cwd: string,
    requestId?: string,
  ): Promise<{ baseRef: string | null; commits: CheckoutCommit[] }> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"checkout.commits.list.response">({
        requestId,
        message: {
          type: "checkout.commits.list.request",
          cwd,
        },
        timeout: 60000,
      });
    if (payload.error) {
      throw new Error(payload.error.message);
    }
    return { baseRef: payload.baseRef, commits: payload.commits };
  }

  async getCommitFileDiff(
    cwd: string,
    sha: string,
    path: string,
    requestId?: string,
  ): Promise<{ file: ParsedDiffFile | null }> {
    const payload =
      await this.sendNamespacedCorrelatedSessionRequest<"checkout.commits.file_diff.response">({
        requestId,
        message: {
          type: "checkout.commits.file_diff.request",
          cwd,
          sha,
          path,
        },
        timeout: 60000,
      });
    if (payload.error) {
      throw new Error(payload.error.message);
    }
    return { file: payload.file };
  }

  async checkoutPrCreate(
    cwd: string,
    input: { title?: string; body?: string; baseRef?: string },
    requestId?: string,
  ): Promise<CheckoutPrCreatePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_pr_create_request",
        cwd,
        title: input.title,
        body: input.body,
        baseRef: input.baseRef,
      },
      responseType: "checkout_pr_create_response",
    });
  }

  async checkoutPrMerge(
    cwd: string,
    input: { method: CheckoutPrMergeMethod },
    requestId?: string,
  ): Promise<CheckoutPrMergePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_pr_merge_request",
        cwd,
        mergeMethod: input.method,
      },
      responseType: "checkout_pr_merge_response",
    });
  }

  /** CI runs for the checkout's branch. Providers call out to GitHub and Jenkins, hence the timeout. */
  /** Save a CI job's log on the daemon and get it back as an attachable file (features.ciJobLogs). */
  async checkoutCiDownloadJobLog(
    input: { cwd: string; jobId: string; jobName?: string },
    requestId?: string,
  ): Promise<CheckoutCiDownloadJobLogPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.ci.download_job_log.response">({
      requestId,
      message: { type: "checkout.ci.download_job_log.request", ...input },
      // A long job's log can take a while for GitHub to serve.
      timeout: 60_000,
    });
  }

  /** Register a local build run for the checkout (features.ciLocalRuns). */
  async checkoutCiStartLocalRun(
    input: {
      cwd: string;
      name: string;
      command?: string;
      pid?: number;
      host?: string;
    },
    requestId?: string,
  ): Promise<CheckoutCiStartLocalRunPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.ci.start_local_run.response">({
      requestId,
      message: { type: "checkout.ci.start_local_run.request", ...input },
      timeout: 30_000,
    });
  }

  /** Append to a local run's log and, with `status`, finish it (features.ciLocalRuns). */
  async checkoutCiUpdateLocalRun(
    input: {
      cwd: string;
      runId: string;
      log?: string;
      status?: "success" | "failure" | "cancelled";
      exitCode?: number | null;
    },
    requestId?: string,
  ): Promise<CheckoutCiUpdateLocalRunPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.ci.update_local_run.response">({
      requestId,
      message: { type: "checkout.ci.update_local_run.request", ...input },
      timeout: 30_000,
    });
  }

  /** The tail of a local run's log (features.ciLocalRuns). */
  async checkoutCiGetLocalRunLog(
    input: { cwd: string; jobId: string; maxBytes?: number },
    requestId?: string,
  ): Promise<CheckoutCiGetLocalRunLogPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.ci.get_local_run_log.response">({
      requestId,
      message: { type: "checkout.ci.get_local_run_log.request", ...input },
      timeout: 30_000,
    });
  }

  async checkoutCiListRuns(cwd: string, requestId?: string): Promise<CheckoutCiListRunsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.ci.list_runs.response">({
      requestId,
      message: {
        type: "checkout.ci.list_runs.request",
        cwd,
      },
      timeout: 45000,
    });
  }

  async checkoutStreamsGetGraph(
    cwd: string,
    options: { fetch?: boolean } = {},
    requestId?: string,
  ): Promise<CheckoutStreamsGetGraphPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.streams.get_graph.response">({
      requestId,
      message: {
        type: "checkout.streams.get_graph.request",
        cwd,
        ...(options.fetch ? { fetch: true } : {}),
      },
      // A fetch of origin and upstream can take a while on a slow link.
      timeout: 120_000,
    });
  }

  // ============================================================================
  // Plugins (gated on server_info.features.plugins; callers check supportsPlugins())
  // Every method throws PluginRequestError when the daemon answers with an error.
  // ============================================================================

  supportsPlugins(): boolean {
    return this.lastServerInfoMessage?.features?.plugins === true;
  }

  async pluginsList(): Promise<{
    plugins: PluginInstalled[];
    policy: PluginPolicy;
  }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.list.response">({
        message: { type: "plugins.list.request" },
      }),
    );
  }

  async pluginsReposList(): Promise<{ repos: PluginRepo[] }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.repos.list.response">({
        message: { type: "plugins.repos.list.request" },
      }),
    );
  }

  async pluginsReposAdd(input: {
    url: string;
    publicKey?: string;
    name?: string;
  }): Promise<{ repo: PluginRepo | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.repos.add.response">({
        message: {
          type: "plugins.repos.add.request",
          url: input.url,
          ...(input.publicKey ? { publicKey: input.publicKey } : {}),
          ...(input.name ? { name: input.name } : {}),
        },
        timeout: 60_000,
      }),
    );
  }

  async pluginsReposRemove(url: string): Promise<{ success: boolean }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.repos.remove.response">({
        message: { type: "plugins.repos.remove.request", url },
      }),
    );
  }

  async pluginsGetCatalog(
    options: { refresh?: boolean } = {},
  ): Promise<{ plugins: PluginCatalogEntry[]; repos: PluginRepo[] }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.get_catalog.response">({
        message: {
          type: "plugins.get_catalog.request",
          ...(options.refresh ? { refresh: true } : {}),
        },
        timeout: 60_000,
      }),
    );
  }

  async pluginsInstall(input: {
    id: string;
    version?: string;
    repoUrl: string;
    grantedCapabilities: string[];
  }): Promise<{ plugin: PluginInstalled | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.install.response">({
        message: {
          type: "plugins.install.request",
          id: input.id,
          repoUrl: input.repoUrl,
          grantedCapabilities: input.grantedCapabilities,
          ...(input.version ? { version: input.version } : {}),
        },
        timeout: 120_000,
      }),
    );
  }

  async pluginsUninstall(id: string): Promise<{ success: boolean }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.uninstall.response">({
        message: { type: "plugins.uninstall.request", id },
        timeout: 60_000,
      }),
    );
  }

  async pluginsSetEnabled(
    id: string,
    enabled: boolean,
  ): Promise<{ plugin: PluginInstalled | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.set_enabled.response">({
        message: { type: "plugins.set_enabled.request", id, enabled },
        timeout: 60_000,
      }),
    );
  }

  async pluginsSetRemoteControl(
    id: string,
    enabled: boolean,
  ): Promise<{ plugin: PluginInstalled | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.set_remote_control.response">({
        message: { type: "plugins.set_remote_control.request", id, enabled },
        timeout: 60_000,
      }),
    );
  }

  async pluginsUpdate(input: {
    id: string;
    version?: string;
    grantedCapabilities?: string[];
  }): Promise<{ plugin: PluginInstalled | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.update.response">({
        message: {
          type: "plugins.update.request",
          id: input.id,
          ...(input.version ? { version: input.version } : {}),
          ...(input.grantedCapabilities ? { grantedCapabilities: input.grantedCapabilities } : {}),
        },
        timeout: 120_000,
      }),
    );
  }

  async pluginsDevLink(path: string): Promise<{ plugin: PluginInstalled | null }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.dev.link.response">({
        message: { type: "plugins.dev.link.request", path },
        timeout: 60_000,
      }),
    );
  }

  async pluginsDevUnlink(id: string): Promise<{ success: boolean }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.dev.unlink.response">({
        message: { type: "plugins.dev.unlink.request", id },
      }),
    );
  }

  async pluginsDevSetEnabled(enabled: boolean): Promise<{ policy: PluginPolicy }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.dev.set_enabled.response">({
        message: { type: "plugins.dev.set_enabled.request", enabled },
      }),
    );
  }

  async pluginsRpcCall(input: {
    pluginId: string;
    method: string;
    params?: unknown;
  }): Promise<{ result?: unknown }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.rpc.call.response">({
        message: {
          type: "plugins.rpc.call.request",
          pluginId: input.pluginId,
          method: input.method,
          ...(input.params === undefined ? {} : { params: input.params }),
        },
        timeout: 60_000,
      }),
    );
  }

  async pluginsGetContributions(): Promise<{
    contributions: PluginContributionSet[];
  }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.get_contributions.response">({
        message: { type: "plugins.get_contributions.request" },
      }),
    );
  }

  async pluginsSettingsGet(id: string) {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.settings.get.response">({
        message: { type: "plugins.settings.get.request", id },
      }),
    );
  }

  async pluginsSettingsSet(
    id: string,
    values: Record<string, unknown>,
  ): Promise<{ success: boolean }> {
    return unwrapPluginPayload(
      await this.sendNamespacedCorrelatedSessionRequest<"plugins.settings.set.response">({
        message: { type: "plugins.settings.set.request", id, values },
      }),
    );
  }

  onPluginsChanged(handler: (event: PluginsChangedEvent) => void): () => void {
    return this.on("plugins.changed", (message) => handler(message.payload));
  }

  onPluginsNotify(handler: (event: PluginsNotifyEvent) => void): () => void {
    return this.on("plugins.notify", (message) => handler(message.payload));
  }

  onPluginsEvent(handler: (event: PluginsEvent) => void): () => void {
    return this.on("plugins.event", (message) => handler(message.payload));
  }

  async checkoutForgeSetAutoMerge(
    cwd: string,
    input: { enabled: true; method: CheckoutPrMergeMethod } | { enabled: false },
    requestId?: string,
  ): Promise<CheckoutForgeSetAutoMergePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.forge.set_auto_merge.response">({
      requestId,
      message: {
        type: "checkout.forge.set_auto_merge.request",
        cwd,
        enabled: input.enabled,
        ...(input.enabled ? { mergeMethod: input.method } : {}),
      },
      timeout: 60000,
    });
  }

  async checkoutGithubSetAutoMerge(
    cwd: string,
    input: { enabled: true; method: CheckoutPrMergeMethod } | { enabled: false },
    requestId?: string,
  ): Promise<CheckoutGithubSetAutoMergePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.github.set_auto_merge.response">({
      requestId,
      message: {
        type: "checkout.github.set_auto_merge.request",
        cwd,
        enabled: input.enabled,
        ...(input.enabled ? { mergeMethod: input.method } : {}),
      },
    });
  }

  async checkoutForgeGetCheckDetails(
    input: {
      cwd: string;
      repoOwner?: string;
      repoName?: string;
      checkRunId?: number;
      workflowRunId?: number;
      changeRequestNumber?: number;
    },
    requestId?: string,
  ): Promise<CheckoutForgeGetCheckDetailsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.forge.get_check_details.response">(
      {
        requestId,
        message: {
          type: "checkout.forge.get_check_details.request",
          cwd: input.cwd,
          repoOwner: input.repoOwner,
          repoName: input.repoName,
          checkRunId: input.checkRunId,
          workflowRunId: input.workflowRunId,
          changeRequestNumber: input.changeRequestNumber,
        },
        timeout: 60000,
      },
    );
  }

  async checkoutGithubGetCheckDetails(
    input: {
      cwd: string;
      repoOwner?: string;
      repoName?: string;
      checkRunId?: number;
      workflowRunId?: number;
    },
    requestId?: string,
  ): Promise<CheckoutGithubGetCheckDetailsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.github.get_check_details.response">(
      {
        requestId,
        message: {
          type: "checkout.github.get_check_details.request",
          cwd: input.cwd,
          repoOwner: input.repoOwner,
          repoName: input.repoName,
          checkRunId: input.checkRunId,
          workflowRunId: input.workflowRunId,
        },
      },
    );
  }

  async checkoutPrStatus(cwd: string, requestId?: string): Promise<CheckoutPrStatusPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_pr_status_request",
        cwd,
      },
      responseType: "checkout_pr_status_response",
    });
  }

  async pullRequestTimeline(
    input: {
      cwd: string;
      prNumber: number;
      repoOwner: string;
      repoName: string;
    },
    requestId?: string,
  ): Promise<PullRequestTimelinePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "pull_request_timeline_request",
        cwd: input.cwd,
        prNumber: input.prNumber,
        repoOwner: input.repoOwner,
        repoName: input.repoName,
      },
      responseType: "pull_request_timeline_response",
    });
  }

  async checkoutSwitchBranch(
    cwd: string,
    branch: string,
    requestId?: string,
  ): Promise<CheckoutSwitchBranchPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "checkout_switch_branch_request",
        cwd,
        branch,
      },
      responseType: "checkout_switch_branch_response",
    });
  }

  async renameBranch(input: RenameBranchInput): Promise<RenameBranchResult> {
    return this.sendCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "checkout.rename_branch.request",
        cwd: input.cwd,
        branch: input.branch,
      },
      responseType: "checkout.rename_branch.response",
    });
  }

  async stashSave(
    cwd: string,
    options?: { branch?: string },
    requestId?: string,
  ): Promise<StashSavePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "stash_save_request",
        cwd,
        branch: options?.branch,
      },
      responseType: "stash_save_response",
    });
  }

  async stashPop(cwd: string, stashIndex: number, requestId?: string): Promise<StashPopPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "stash_pop_request",
        cwd,
        stashIndex,
      },
      responseType: "stash_pop_response",
    });
  }

  async stashList(
    cwd: string,
    options?: { froggOnly?: boolean },
    requestId?: string,
  ): Promise<StashListPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "stash_list_request",
        cwd,
        froggOnly: options?.froggOnly,
      },
      responseType: "stash_list_response",
    });
  }

  async getFroggWorktreeList(
    input: { cwd?: string; repoRoot?: string },
    requestId?: string,
  ): Promise<FroggWorktreeListPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "frogg_worktree_list_request",
        cwd: input.cwd,
        repoRoot: input.repoRoot,
      },
      responseType: "frogg_worktree_list_response",
    });
  }

  async archiveFroggWorktree(
    input: {
      worktreePath?: string;
      repoRoot?: string;
      branchName?: string;
      workspaceId?: string;
      scope?: "workspace" | "worktree";
    },
    requestId?: string,
  ): Promise<FroggWorktreeArchivePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "frogg_worktree_archive_request",
        worktreePath: input.worktreePath,
        repoRoot: input.repoRoot,
        branchName: input.branchName,
        ...(input.workspaceId !== undefined ? { workspaceId: input.workspaceId } : {}),
        ...(input.scope !== undefined ? { scope: input.scope } : {}),
      },
      responseType: "frogg_worktree_archive_response",
    });
  }

  async createFroggWorktree(
    input: CreateFroggWorktreeInput,
    requestId?: string,
  ): Promise<CreateFroggWorktreePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "create_frogg_worktree_request",
        cwd: input.cwd,
        ...(input.projectId !== undefined ? { projectId: input.projectId } : {}),
        worktreeSlug: input.worktreeSlug,
        ...(input.firstAgentContext !== undefined
          ? { firstAgentContext: input.firstAgentContext }
          : {}),
        ...(input.refName !== undefined ? { refName: input.refName } : {}),
        ...(input.action !== undefined ? { action: input.action } : {}),
        ...(input.checkoutSource !== undefined ? { checkoutSource: input.checkoutSource } : {}),
        ...(input.githubPrNumber !== undefined ? { githubPrNumber: input.githubPrNumber } : {}),
      },
      responseType: "create_frogg_worktree_response",
    });
  }

  async createWorkspace(
    input: {
      source: WorkspaceCreateRequest["source"];
      title?: string;
      firstAgentContext?: WorkspaceCreateRequest["firstAgentContext"];
    },
    requestId?: string,
  ): Promise<WorkspaceCreatePayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "workspace.create.request",
        source: input.source,
        ...(input.title !== undefined ? { title: input.title } : {}),
        ...(input.firstAgentContext !== undefined
          ? { firstAgentContext: input.firstAgentContext }
          : {}),
      },
      responseType: "workspace.create.response",
    });
  }

  async validateBranch(
    options: { cwd: string; branchName: string },
    requestId?: string,
  ): Promise<ValidateBranchPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "validate_branch_request",
        cwd: options.cwd,
        branchName: options.branchName,
      },
      responseType: "validate_branch_response",
    });
  }

  async getBranchSuggestions(
    options: { cwd: string; query?: string; limit?: number },
    requestId?: string,
  ): Promise<BranchSuggestionsPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "branch_suggestions_request",
        cwd: options.cwd,
        query: options.query,
        limit: options.limit,
      },
      responseType: "branch_suggestions_response",
    });
  }

  async searchForge(
    options: {
      cwd: string;
      query: string;
      limit?: number;
      kinds?: ForgeSearchRequest["kinds"];
    },
    requestId?: string,
  ): Promise<ForgeSearchPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "forge.search.request",
        cwd: options.cwd,
        query: options.query,
        limit: options.limit,
        kinds: options.kinds,
      },
      responseType: "forge.search.response",
      timeout: 15000,
    });
  }

  async searchGitHub(
    options: {
      cwd: string;
      query: string;
      limit?: number;
      kinds?: GitHubSearchRequest["kinds"];
    },
    requestId?: string,
  ): Promise<GitHubSearchPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "github_search_request",
        cwd: options.cwd,
        query: options.query,
        limit: options.limit,
        kinds: options.kinds,
      },
      responseType: "github_search_response",
    });
  }

  async getDirectorySuggestions(
    options: {
      query: string;
      limit?: number;
      cwd?: string;
      includeFiles?: boolean;
      includeDirectories?: boolean;
      includeHiddenDirectories?: boolean;
      matchMode?: "fuzzy" | "suffix";
    },
    requestId?: string,
  ): Promise<DirectorySuggestionsPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "directory_suggestions_request",
        query: options.query,
        cwd: options.cwd,
        includeFiles: options.includeFiles,
        includeDirectories: options.includeDirectories,
        includeHiddenDirectories: options.includeHiddenDirectories,
        matchMode: options.matchMode,
        limit: options.limit,
      },
      responseType: "directory_suggestions_response",
      // Home-tree scans on large home dirs can take several seconds; don't cut
      // the suggestion request off early (it would surface as an empty list).
    });
  }

  // ============================================================================
  // File Explorer
  // ============================================================================

  private async requestFileExplorer(
    cwd: string,
    path: string,
    mode: "list" | "file",
    requestId?: string,
    acceptBinary = false,
    maxBytes?: number,
  ): Promise<FileExplorerPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "file_explorer_request",
        cwd,
        path,
        mode,
        ...(acceptBinary ? { acceptBinary: true } : {}),
        ...(maxBytes ? { maxBytes } : {}),
      },
      responseType: "file_explorer_response",
    });
  }

  async listDirectory(
    cwd: string,
    path: string,
    requestId?: string,
  ): Promise<FileExplorerDirectoryPayload> {
    const payload = await this.requestFileExplorer(cwd, path, "list", requestId);
    if (payload.error) {
      throw new Error(payload.error);
    }
    if (!payload.directory) {
      throw new Error("Directory listing unavailable.");
    }
    return payload.directory;
  }

  async readFile(
    cwd: string,
    path: string,
    requestId?: string,
    maxBytes?: number,
  ): Promise<FileReadResult> {
    const resolvedRequestId = this.createRequestId(requestId);
    this.pendingBinaryFileReads.set(resolvedRequestId, { cwd, path, maxBytes });
    try {
      const payload = await this.requestFileExplorer(
        cwd,
        path,
        "file",
        resolvedRequestId,
        true,
        maxBytes,
      );
      if (payload.error) {
        throw new Error(payload.error);
      }
      const binaryResult = this.completedBinaryFileReads.get(resolvedRequestId);
      if (binaryResult) {
        this.completedBinaryFileReads.delete(resolvedRequestId);
        return binaryResult;
      }
      if (!payload.file) {
        throw new Error("File unavailable.");
      }
      return legacyExplorerFileToBytes(payload.file);
    } finally {
      this.pendingBinaryFileReads.delete(resolvedRequestId);
      this.activeBinaryFileTransfers.delete(resolvedRequestId);
      // A completed transfer parks the whole file body here for the await above to
      // collect. Every exit that isn't that collection — an error payload arriving
      // after the bytes landed, most of all — has to drop it, or the body is retained
      // for the lifetime of the client.
      this.completedBinaryFileReads.delete(resolvedRequestId);
    }
  }

  async subscribeFile(
    input: { cwd: string; path: string },
    onUpdate: (version: FileVersion) => void,
  ): Promise<{ initial: FileVersion; unsubscribe: () => void }> {
    const subscriptionId = this.createRequestId();
    this.fileSubscriptions.set(subscriptionId, { ...input, onUpdate });
    try {
      const payload = await this.sendCorrelatedSessionRequest({
        message: {
          type: "fs.file.subscribe.request",
          cwd: input.cwd,
          path: input.path,
          subscriptionId,
        },
        responseType: "fs.file.subscribe.response",
      });
      return {
        initial: payload.initial,
        unsubscribe: () => {
          if (!this.fileSubscriptions.delete(subscriptionId)) return;
          void this.sendCorrelatedSessionRequest({
            message: { type: "fs.file.unsubscribe.request", subscriptionId },
            responseType: "fs.file.unsubscribe.response",
          }).catch(() => undefined);
        },
      };
    } catch (error) {
      this.fileSubscriptions.delete(subscriptionId);
      throw error;
    }
  }

  async writeFile(input: {
    cwd: string;
    path: string;
    content: string;
    expectedModifiedAt: string;
    expectedRevision?: string;
  }): Promise<FileWriteResult> {
    const payload = await this.sendCorrelatedSessionRequest({
      message: { type: "fs.file.write.request", ...input },
      responseType: "fs.file.write.response",
    });
    return payload.result;
  }

  async createFileEntry(input: {
    cwd: string;
    parentPath: string;
    name: string;
    kind: "file" | "directory";
  }): Promise<CorrelatedResponsePayload<"fs.entry.create.response">> {
    return this.sendNamespacedCorrelatedSessionRequest<"fs.entry.create.response">({
      message: { type: "fs.entry.create.request", ...input },
    });
  }

  async renameFileEntry(input: {
    cwd: string;
    path: string;
    name: string;
  }): Promise<CorrelatedResponsePayload<"fs.entry.rename.response">> {
    return this.sendNamespacedCorrelatedSessionRequest<"fs.entry.rename.response">({
      message: { type: "fs.entry.rename.request", ...input },
    });
  }

  async duplicateFileEntry(input: {
    cwd: string;
    path: string;
  }): Promise<CorrelatedResponsePayload<"fs.entry.duplicate.response">> {
    return this.sendNamespacedCorrelatedSessionRequest<"fs.entry.duplicate.response">({
      message: { type: "fs.entry.duplicate.request", ...input },
    });
  }

  async deleteFileEntry(input: {
    cwd: string;
    path: string;
  }): Promise<CorrelatedResponsePayload<"fs.entry.delete.response">> {
    return this.sendNamespacedCorrelatedSessionRequest<"fs.entry.delete.response">({
      message: { type: "fs.entry.delete.request", ...input },
    });
  }

  async checkoutDiscardChanges(
    cwd: string,
    input: { paths: string[] },
  ): Promise<CorrelatedResponsePayload<"checkout.discard_changes.response">> {
    return this.sendNamespacedCorrelatedSessionRequest<"checkout.discard_changes.response">({
      message: {
        type: "checkout.discard_changes.request",
        cwd,
        paths: input.paths,
      },
    });
  }

  async uploadFile(input: FileUploadInput): Promise<FileUploadResult> {
    const bytes = asUint8Array(input.bytes);
    if (!bytes) {
      throw new Error("File bytes are required.");
    }
    const resolvedRequestId = this.createRequestId(input.requestId);
    const modifiedAt = input.modifiedAt ?? new Date().toISOString();
    const responsePromise = this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message: {
        type: "file.upload.request",
        fileName: input.fileName,
        mimeType: input.mimeType,
        size: bytes.byteLength,
        modifiedAt,
        requestId: resolvedRequestId,
      },
      responseType: "file.upload.response",
      options: { skipQueue: true },
    });

    this.sendBinaryFrame(
      encodeFileTransferFrame({
        opcode: FileTransferOpcode.FileBegin,
        requestId: resolvedRequestId,
        metadata: {
          mime: input.mimeType,
          size: bytes.byteLength,
          encoding: "binary",
          modifiedAt,
          fileName: input.fileName,
        },
      }),
    );

    const chunkSize = input.chunkSize ?? 1024 * 1024;
    for (let offset = 0; offset < bytes.byteLength; offset += chunkSize) {
      this.sendBinaryFrame(
        encodeFileTransferFrame({
          opcode: FileTransferOpcode.FileChunk,
          requestId: resolvedRequestId,
          payload: bytes.subarray(offset, Math.min(offset + chunkSize, bytes.byteLength)),
        }),
      );
    }

    this.sendBinaryFrame(
      encodeFileTransferFrame({
        opcode: FileTransferOpcode.FileEnd,
        requestId: resolvedRequestId,
      }),
    );

    return responsePromise;
  }

  async requestDownloadToken(
    cwd: string,
    path: string,
    requestId?: string,
  ): Promise<FileDownloadTokenPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "file_download_token_request",
        cwd,
        path,
      },
      responseType: "file_download_token_response",
    });
  }

  async requestProjectIcon(
    cwd: string,
    requestId?: string,
  ): Promise<ProjectIconResponse["payload"]> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "project_icon_request",
        cwd,
      },
      responseType: "project_icon_response",
    });
  }

  /** Agent definitions providers load from disk: user-level, or project-level when `cwd` is set. */
  async listProviderAgentDefinitions(
    options: { cwd?: string } = {},
    requestId?: string,
  ): Promise<ProviderAgentDefinitionsListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"agent.provider_definitions.list.response">({
      requestId,
      message: {
        type: "agent.provider_definitions.list.request",
        ...(options.cwd ? { cwd: options.cwd } : {}),
      },
    });
  }

  async getProjectIcon(
    projectId: string,
    requestId?: string,
  ): Promise<ProjectIconGetResponse["payload"]> {
    return this.sendNamespacedCorrelatedSessionRequest<"project.icon.get.response">({
      requestId,
      message: { type: "project.icon.get.request", projectId },
    });
  }

  // ============================================================================
  // Provider Models / Commands
  // ============================================================================

  async listProviderModels(
    provider: AgentProvider,
    options?: { cwd?: string; requestId?: string },
  ): Promise<ListProviderModelsPayload> {
    const payload = await this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "list_provider_models_request",
        provider,
        cwd: options?.cwd,
      },
      responseType: "list_provider_models_response",
      // Provider SDK cold starts (especially model discovery) can exceed 60s.
      timeout: 90000,
    });
    return normalizeListProviderModelsPayload(payload);
  }

  async listProviderModes(
    provider: AgentProvider,
    options?: { cwd?: string; requestId?: string },
  ): Promise<ListProviderModesPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "list_provider_modes_request",
        provider,
        cwd: options?.cwd,
      },
      responseType: "list_provider_modes_response",
      timeout: 90000,
    });
  }

  async listProviderFeatures(
    draftConfig: ListCommandsDraftConfig,
    options?: { requestId?: string },
  ): Promise<ListProviderFeaturesPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "list_provider_features_request",
        draftConfig,
      },
      responseType: "list_provider_features_response",
      timeout: 90000,
    });
  }

  async listAvailableProviders(options?: {
    requestId?: string;
  }): Promise<ListAvailableProvidersPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "list_available_providers_request",
      },
      responseType: "list_available_providers_response",
    });
  }

  async getProvidersSnapshot(options?: {
    cwd?: string;
    ifNoneMatch?: string;
    requestId?: string;
  }): Promise<GetProvidersSnapshotPayload> {
    const payload = await this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "get_providers_snapshot_request",
        cwd: options?.cwd,
        ifNoneMatch: options?.ifNoneMatch,
      },
      responseType: "get_providers_snapshot_response",
    });
    return normalizeProvidersSnapshotPayload(payload);
  }

  async getDaemonConfig(
    requestId?: string,
  ): Promise<{ requestId: string; config: MutableDaemonConfig }> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "get_daemon_config_request",
      },
      responseType: "get_daemon_config_response",
    });
  }

  async getDaemonStatus(options?: DaemonStatusOptions): Promise<DaemonStatusPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "daemon.get_status.request",
      },
      responseType: "daemon.get_status.response",
      timeout: options?.timeout,
    });
  }

  async reloadDaemonConfig(requestId?: string): Promise<DaemonConfigReloadResponse["payload"]> {
    this.requireDaemonConfigReloadSupport();
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId,
      message: { type: "daemon.config.reload.request" },
    });
  }

  async checkDaemonUpdate(
    options: { channel?: DaemonUpdateChannel; requestId?: string } = {},
  ): Promise<DaemonUpdateCheckResponse["payload"]> {
    this.requireDaemonUpdateRunsSupport();
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "daemon.update.check.request",
        ...(options.channel ? { channel: options.channel } : {}),
      },
      timeout: 60_000,
    });
  }

  async startDaemonUpdate(
    options: {
      version?: string;
      channel?: DaemonUpdateChannel;
      requestId?: string;
    } = {},
  ): Promise<DaemonUpdateStartResponse["payload"]> {
    this.requireDaemonUpdateRunsSupport();
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "daemon.update.start.request",
        ...(options.version ? { version: options.version } : {}),
        ...(options.channel ? { channel: options.channel } : {}),
      },
      timeout: 60_000,
    });
  }

  async getDaemonUpdateStatus(
    requestId?: string,
  ): Promise<DaemonUpdateGetStatusResponse["payload"]> {
    this.requireDaemonUpdateRunsSupport();
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId,
      message: { type: "daemon.update.get_status.request" },
    });
  }

  /** Side-by-side beta daemon on this host: installed/running state and the newest beta release. */
  async getBetaChannelStatus(requestId?: string): Promise<DaemonBetaChannelStatusPayload> {
    this.requireBetaChannelManagementSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.beta_channel.get_status.response">({
      requestId,
      message: { type: "daemon.beta_channel.get_status.request" },
      timeout: 60_000,
    });
  }

  /**
   * Installs or updates the beta daemon (newest beta, or `version`). Returns once the run
   * is accepted; follow `daemon.beta_channel.run.progress` and `.run.completed`.
   */
  async installBetaChannel(
    options: { version?: string; requestId?: string } = {},
  ): Promise<DaemonBetaChannelRunStartPayload> {
    this.requireBetaChannelManagementSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.beta_channel.install.response">({
      requestId: options.requestId,
      message: {
        type: "daemon.beta_channel.install.request",
        ...(options.version ? { version: options.version } : {}),
      },
    });
  }

  /** Removes the beta daemon; `purge` also deletes its state directory. */
  async uninstallBetaChannel(
    options: { purge?: boolean; requestId?: string } = {},
  ): Promise<DaemonBetaChannelRunStartPayload> {
    this.requireBetaChannelManagementSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.beta_channel.uninstall.response">({
      requestId: options.requestId,
      message: {
        type: "daemon.beta_channel.uninstall.request",
        ...(options.purge ? { purge: true } : {}),
      },
    });
  }

  async startBetaChannel(requestId?: string): Promise<DaemonControlResultPayload> {
    this.requireDaemonChannelControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.beta_channel.start.response">({
      requestId,
      message: { type: "daemon.beta_channel.start.request" },
      timeout: DAEMON_CONTROL_TIMEOUT_MS,
    });
  }

  async stopBetaChannel(requestId?: string): Promise<DaemonControlResultPayload> {
    this.requireDaemonChannelControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.beta_channel.stop.response">({
      requestId,
      message: { type: "daemon.beta_channel.stop.request" },
      timeout: DAEMON_CONTROL_TIMEOUT_MS,
    });
  }

  async getDevDaemonStatus(requestId?: string): Promise<DaemonDevDaemonStatusPayload> {
    this.requireDaemonChannelControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.dev_daemon.get_status.response">({
      requestId,
      message: { type: "daemon.dev_daemon.get_status.request" },
    });
  }

  async startDevDaemon(cwd: string, requestId?: string): Promise<DaemonControlResultPayload> {
    this.requireDaemonChannelControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.dev_daemon.start.response">({
      requestId,
      message: { type: "daemon.dev_daemon.start.request", cwd },
      timeout: DAEMON_CONTROL_TIMEOUT_MS,
    });
  }

  /** "daemon": build protocol and client, then restart the daemon. "web": restart the web app. */
  async rebuildDevDaemon(
    target: "daemon" | "web",
    cwd?: string,
    requestId?: string,
  ): Promise<DaemonControlResultPayload> {
    // COMPAT(devDaemonRebuild): added in v1.6.7, remove gate after 2027-09-29.
    if (this.lastServerInfoMessage?.features?.devDaemonRebuild !== true) {
      throw new Error("Update the host to rebuild the development daemon from the app.");
    }
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.dev_daemon.rebuild.response">({
      requestId,
      message: {
        type: "daemon.dev_daemon.rebuild.request",
        target,
        ...(cwd ? { cwd } : {}),
      },
    });
  }

  /**
   * Asks this daemon to mint a single-use owner pairing code on a dev build it runs (the one in
   * `cwd`, else the only one), so that build's web client can open already paired.
   */
  async createDevDaemonPairingCode(
    cwd?: string,
    requestId?: string,
  ): Promise<DaemonDevDaemonPairingCodePayload> {
    // COMPAT(devDaemonPairingCode): added in v1.6.9, remove gate after 2027-09-30.
    if (this.lastServerInfoMessage?.features?.devDaemonPairingCode !== true) {
      throw new Error("Update the host to pair the development web client from the app.");
    }
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.dev_daemon.create_pairing_code.response">(
      {
        requestId,
        message: {
          type: "daemon.dev_daemon.create_pairing_code.request",
          ...(cwd ? { cwd } : {}),
        },
      },
    );
  }

  /** Stops the dev build in `cwd`; every one when omitted (all an older host can do). */
  async stopDevDaemon(cwd?: string, requestId?: string): Promise<DaemonControlResultPayload> {
    this.requireDaemonChannelControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.dev_daemon.stop.response">({
      requestId,
      message: {
        type: "daemon.dev_daemon.stop.request",
        ...(cwd ? { cwd } : {}),
      },
      timeout: DAEMON_CONTROL_TIMEOUT_MS,
    });
  }

  async getWebUiStatus(requestId?: string): Promise<DaemonWebUiStatusPayload> {
    this.requireWebUiControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.web_ui.get_status.response">({
      requestId,
      message: { type: "daemon.web_ui.get_status.request" },
    });
  }

  async updateWebUi(
    input: { startOnLaunch?: boolean; host?: string },
    requestId?: string,
  ): Promise<DaemonWebUiStatusPayload> {
    this.requireWebUiControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.web_ui.update.response">({
      requestId,
      message: { type: "daemon.web_ui.update.request", ...input },
    });
  }

  async startWebUi(requestId?: string): Promise<DaemonWebUiStatusPayload> {
    this.requireWebUiControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.web_ui.start.response">({
      requestId,
      message: { type: "daemon.web_ui.start.request" },
    });
  }

  async stopWebUi(requestId?: string): Promise<DaemonWebUiStatusPayload> {
    this.requireWebUiControlSupport();
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.web_ui.stop.response">({
      requestId,
      message: { type: "daemon.web_ui.stop.request" },
    });
  }

  async connectHub(
    hubUrl: string,
    token: string,
    permissions: readonly string[] = [],
    requestId?: string,
  ) {
    this.requireHubRelationshipSupport();
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "hub.management.daemon.connect.request",
        hubUrl,
        token,
        permissions,
      },
      responseType: "hub.management.daemon.connect.response",
    });
  }

  async updateHubPermissions(
    input: { grant?: readonly string[]; revoke?: readonly string[] },
    requestId?: string,
  ) {
    this.requireHubRelationshipSupport();
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "hub.management.daemon.permissions.update.request",
        grant: input.grant ?? [],
        revoke: input.revoke ?? [],
      },
      responseType: "hub.management.daemon.permissions.update.response",
    });
  }

  async getHubStatus(requestId?: string) {
    this.requireHubRelationshipSupport();
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: { type: "hub.management.daemon.get_status.request" },
      responseType: "hub.management.daemon.get_status.response",
    });
  }

  async disconnectHub(force = false, requestId?: string) {
    this.requireHubRelationshipSupport();
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: { type: "hub.management.daemon.disconnect.request", force },
      responseType: "hub.management.daemon.disconnect.response",
    });
  }

  async getDaemonPairingOffer(
    options?: DaemonPairingOfferOptions,
  ): Promise<DaemonPairingOfferPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "daemon.get_pairing_offer.request",
      },
      responseType: "daemon.get_pairing_offer.response",
      timeout: options?.timeout,
    });
  }

  /** Owner-only security findings (features.securityPosture). */
  async getDaemonSecurityPosture(options?: {
    requestId?: string;
    timeout?: number;
  }): Promise<DaemonSecurityPosturePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.get_security_posture.response">({
      requestId: options?.requestId,
      message: { type: "daemon.get_security_posture.request" },
      timeout: options?.timeout,
    });
  }

  /** Mark a warning finding as intended, or undo that (features.securityAcknowledge). */
  async setSecurityFindingAcknowledged(
    input: { findingId: string; acknowledged: boolean },
    requestId?: string,
  ): Promise<DaemonSecurityAcknowledgePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.set_security_finding_acknowledged.response">(
      {
        requestId,
        message: {
          type: "daemon.set_security_finding_acknowledged.request",
          ...input,
        },
      },
    );
  }

  // --- host resources (features.hostResources) ------------------------------

  /** Host CPU/memory/disk and daemon process load. Takes ~250ms on the first call. */
  async getHostMetrics(options?: {
    requestId?: string;
    timeout?: number;
  }): Promise<DaemonHostMetricsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.host.get_metrics.response">({
      requestId: options?.requestId,
      message: { type: "daemon.host.get_metrics.request" },
      timeout: options?.timeout,
    });
  }

  /** Sizes of Frogg-owned storage; cached daemon-side unless `refresh`. */
  async listOwnedStorage(options?: {
    refresh?: boolean;
    requestId?: string;
    timeout?: number;
  }): Promise<DaemonStorageListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.storage.list.response">({
      requestId: options?.requestId,
      message: {
        type: "daemon.storage.list.request",
        ...(options?.refresh ? { refresh: true } : {}),
      },
      // Sizing every worktree of every known repository is disk-bound.
      timeout: options?.timeout ?? 300_000,
    });
  }

  /** Clean one cleanable storage category (owner/admin: daemon.manage). */
  async cleanOwnedStorage(
    categoryId: string,
    options?: { requestId?: string; timeout?: number },
  ): Promise<DaemonStorageCleanPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.storage.clean.response">({
      requestId: options?.requestId,
      message: { type: "daemon.storage.clean.request", categoryId },
      timeout: options?.timeout ?? 600_000,
    });
  }

  // --- skills (features.skillsManagement) ----------------------------------

  /** Every skill the host's agents can see, with whether it is switched on. */
  async listSkills(options?: {
    requestId?: string;
    timeout?: number;
  }): Promise<DaemonSkillsListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.skills.list.response">({
      requestId: options?.requestId,
      message: { type: "daemon.skills.list.request" },
      timeout: options?.timeout ?? 30_000,
    });
  }

  /** Switch a skill on or off for agents started from now on (owner: daemon.manage). */
  async setSkillEnabled(
    skillId: string,
    enabled: boolean,
    options?: { requestId?: string; timeout?: number },
  ): Promise<DaemonSkillsSetEnabledPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.skills.set_enabled.response">({
      requestId: options?.requestId,
      message: {
        type: "daemon.skills.set_enabled.request",
        skillId,
        enabled,
      },
      timeout: options?.timeout ?? 30_000,
    });
  }

  /** The full SKILL.md text of one listed skill. */
  async getSkillContent(
    skillId: string,
    options?: { requestId?: string; timeout?: number },
  ): Promise<DaemonSkillsGetContentPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"daemon.skills.get_content.response">({
      requestId: options?.requestId,
      message: { type: "daemon.skills.get_content.request", skillId },
      timeout: options?.timeout ?? 30_000,
    });
  }

  // --- device access (features.deviceAccess) --------------------------------

  async listDevices(requestId?: string): Promise<AuthDeviceListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.device.list.response">({
      requestId,
      message: { type: "auth.device.list.request" },
    });
  }

  async renameDevice(
    input: { deviceId: string; name: string },
    requestId?: string,
  ): Promise<AuthDeviceRenamePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.device.rename.response">({
      requestId,
      message: { type: "auth.device.rename.request", ...input },
    });
  }

  async revokeDevice(deviceId: string, requestId?: string): Promise<AuthDeviceRevokePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.device.revoke.response">({
      requestId,
      message: { type: "auth.device.revoke.request", deviceId },
    });
  }

  /**
   * Owner-only. `credentialId` is the `id` of a device from {@link listDevices}.
   * The new role applies to that device's live connections immediately.
   */
  async setDeviceRole(
    input: { credentialId: string; role: DeviceRole },
    requestId?: string,
  ): Promise<AuthDeviceSetRolePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.device.set_role.response">({
      requestId,
      message: { type: "auth.device.set_role.request", ...input },
    });
  }

  async createPairingCode(
    input: { role?: DeviceRole; ttlSeconds?: number } = {},
    requestId?: string,
  ): Promise<AuthPairingCodeCreatePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.pairing_code.create.response">({
      requestId,
      message: { type: "auth.pairing_code.create.request", ...input },
    });
  }

  async listPairingRequests(requestId?: string): Promise<AuthPairingRequestListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.pairing_request.list.response">({
      requestId,
      message: { type: "auth.pairing_request.list.request" },
    });
  }

  async decidePairingRequest(
    input: {
      pairingRequestId: string;
      decision: "approve" | "deny";
      role?: DeviceRole;
      name?: string;
    },
    requestId?: string,
  ): Promise<AuthPairingRequestDecidePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.pairing_request.decide.response">({
      requestId,
      message: { type: "auth.pairing_request.decide.request", ...input },
    });
  }

  async getAuthSettings(requestId?: string): Promise<AuthSettingsGetPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.settings.get.response">({
      requestId,
      message: { type: "auth.settings.get.request" },
    });
  }

  async updateAuthSettings(
    input: { claimMode?: boolean; trustLan?: boolean },
    requestId?: string,
  ): Promise<AuthSettingsUpdatePayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.settings.update.response">({
      requestId,
      message: { type: "auth.settings.update.request", ...input },
    });
  }

  /** `null` turns password auth off. */
  async setDaemonPassword(
    password: string | null,
    requestId?: string,
  ): Promise<AuthPasswordSetPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"auth.password.set.response">({
      requestId,
      message: { type: "auth.password.set.request", password },
    });
  }

  // --- presence (features.sessionPresence) ----------------------------------

  async reportPresence(
    input: {
      target: PresenceTarget;
      state: PresenceReportState;
      deviceName?: string;
    },
    requestId?: string,
  ): Promise<PresenceReportPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"presence.report.response">({
      requestId,
      message: { type: "presence.report.request", ...input },
    });
  }

  async getPresence(target: PresenceTarget, requestId?: string): Promise<PresenceGetPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"presence.get.response">({
      requestId,
      message: { type: "presence.get.request", target },
    });
  }

  /** `features.connectedClients`: every client connected to the daemon right now. */
  async listConnections(requestId?: string): Promise<PresenceListConnectionsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest<"presence.list_connections.response">({
      requestId,
      message: { type: "presence.list_connections.request" },
    });
  }

  async collectDiagnostics(requestId?: string): Promise<DiagnosticsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId,
      message: {
        type: "diagnostics.request",
      },
    });
  }

  async patchDaemonConfig(
    config: MutableDaemonConfigPatch,
    requestId?: string,
  ): Promise<{ requestId: string; config: MutableDaemonConfig }> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "set_daemon_config_request",
        config,
      },
      responseType: "set_daemon_config_response",
    });
  }

  sendBrowserAutomationExecuteResponse(response: BrowserAutomationExecuteResponse): void {
    this.sendSessionMessageStrict(response);
  }

  async readProjectConfig(repoRoot: string, requestId?: string): Promise<ReadProjectConfigPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId,
      message: {
        type: "read_project_config_request",
        repoRoot,
      },
      responseType: "read_project_config_response",
    });
  }

  async writeProjectConfig(input: WriteProjectConfigInput): Promise<WriteProjectConfigPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "write_project_config_request",
        repoRoot: input.repoRoot,
        config: input.config,
        expectedRevision: input.expectedRevision,
      },
      responseType: "write_project_config_response",
    });
  }

  async refreshProvidersSnapshot(options?: {
    cwd?: string;
    providers?: AgentProvider[];
    requestId?: string;
  }): Promise<RefreshProvidersSnapshotPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "refresh_providers_snapshot_request",
        cwd: options?.cwd,
        providers: options?.providers,
      },
      responseType: "refresh_providers_snapshot_response",
      timeout: 120000,
    });
  }

  async getProviderDiagnostic(
    provider: AgentProvider,
    options?: { requestId?: string },
  ): Promise<ProviderDiagnosticPayload> {
    return this.sendCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "provider_diagnostic_request",
        provider,
      },
      responseType: "provider_diagnostic_response",
      timeout: 180000,
    });
  }

  /**
   * COMPAT(providerUsageAccountScoped): pass `provider` with `providerAccountId`
   * to have that provider's figures read from one sign-in's config directory
   * rather than the daemon's default one. `providerAccountId` is three-valued
   * and must never be read for truthiness: omit the key for "the provider's
   * active account", send `null` for the primary config dir. Daemons without
   * `features.providerUsageAccountScoped` ignore both and answer for their
   * default directory.
   */
  async listProviderUsage(options?: {
    requestId?: string;
    provider?: AgentProvider;
    providerAccountId?: string | null;
    /** Oldest cached figures acceptable; the daemon floors it. Omit for its default TTL. */
    maxAgeMs?: number;
  }): Promise<ProviderUsageListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "provider.usage.list.request",
        ...(options?.maxAgeMs === undefined ? {} : { maxAgeMs: options.maxAgeMs }),
        ...(options?.provider ? { provider: options.provider } : {}),
        ...(options && "providerAccountId" in options && options.providerAccountId !== undefined
          ? { providerAccountId: options.providerAccountId }
          : {}),
      },
    });
  }

  /**
   * Provider CLI versions: what is installed, what is published, and whether
   * Frogg can install the newer one itself.
   */
  async checkProviderUpdates(options?: {
    forceRefresh?: boolean;
    requestId?: string;
  }): Promise<ProviderUpdateCheckPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "provider.update.check.request",
        ...(options?.forceRefresh !== undefined ? { forceRefresh: options.forceRefresh } : {}),
      },
    });
  }

  /**
   * Install the latest published release of one provider. The install itself can
   * take minutes, so the caller should allow a generous timeout.
   */
  async installProviderUpdate(options: {
    provider: string;
    requestId?: string;
    timeout?: number;
  }): Promise<ProviderUpdateInstallPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "provider.update.install.request",
        provider: options.provider,
      },
      ...(options.timeout !== undefined ? { timeout: options.timeout } : {}),
    });
  }

  /** Update the background-check and auto-update preferences. */
  async setProviderUpdatePreferences(options: {
    checkEnabled?: boolean;
    autoUpdate?: boolean;
    checkIntervalMinutes?: number;
    ignoredProviders?: string[];
    requestId?: string;
  }): Promise<ProviderUpdateSetPreferencesPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "provider.update.set_preferences.request",
        ...(options.checkEnabled !== undefined ? { checkEnabled: options.checkEnabled } : {}),
        ...(options.autoUpdate !== undefined ? { autoUpdate: options.autoUpdate } : {}),
        ...(options.checkIntervalMinutes !== undefined
          ? { checkIntervalMinutes: options.checkIntervalMinutes }
          : {}),
        ...(options.ignoredProviders !== undefined
          ? { ignoredProviders: options.ignoredProviders }
          : {}),
      },
    });
  }

  /**
   * Provider accounts (multi-sign-in). Every response carries the whole screen —
   * accounts, the capability manifest and the active account per provider — so a
   * caller replaces its state from the payload of whichever call it made.
   */
  async listProviderAccounts(options?: {
    provider?: AgentProvider;
    requestId?: string;
  }): Promise<ProviderAccountListPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: options?.requestId,
      message: {
        type: "provider.account.list.request",
        ...(options?.provider ? { provider: options.provider } : {}),
      },
    });
  }

  async createProviderAccount(input: {
    provider: AgentProvider;
    name: string;
    linkedFolders?: string[];
    requestId?: string;
  }): Promise<ProviderAccountCreatePayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.create.request",
        provider: input.provider,
        name: input.name,
        ...(input.linkedFolders ? { linkedFolders: input.linkedFolders } : {}),
      },
    });
  }

  async deleteProviderAccount(input: {
    accountId: string;
    requestId?: string;
  }): Promise<ProviderAccountDeletePayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.delete.request",
        accountId: input.accountId,
      },
    });
  }

  /** `accountId: null` clears the provider's active account and its env overlay. */
  async setActiveProviderAccount(input: {
    provider: AgentProvider;
    accountId: string | null;
    requestId?: string;
  }): Promise<ProviderAccountSetActivePayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.set_active.request",
        provider: input.provider,
        accountId: input.accountId,
      },
    });
  }

  /** Owner-only: switches extra-account support for a provider on or off. */
  async setProviderAccountsEnabled(input: {
    provider: string;
    enabled: boolean;
    requestId?: string;
  }): Promise<ProviderAccountSetEnabledPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.set_enabled.request",
        provider: input.provider,
        enabled: input.enabled,
      },
    });
  }

  /** Display-name only: the account keeps its id and its on-disk config directory. */
  async renameProviderAccount(input: {
    accountId: string;
    name: string;
    requestId?: string;
  }): Promise<ProviderAccountRenamePayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.rename.request",
        accountId: input.accountId,
        name: input.name,
      },
    });
  }

  /** Deletes the account's credential files. The account and its directory stay. */
  async signOutProviderAccount(input: {
    accountId: string;
    requestId?: string;
  }): Promise<ProviderAccountSignOutPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.sign_out.request",
        accountId: input.accountId,
      },
    });
  }

  /**
   * SECRET MATERIAL. The resolved `bundle` carries live provider credentials in
   * plaintext (base64 is encoding, not encryption). Never log it and never
   * persist it. Omitting `accountIds` exports every account of the provider.
   */
  async exportProviderAccounts(input: {
    provider: AgentProvider;
    accountIds?: string[];
    requestId?: string;
  }): Promise<ProviderAccountExportPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.export.request",
        provider: input.provider,
        ...(input.accountIds ? { accountIds: input.accountIds } : {}),
      },
    });
  }

  /** Imports a bundle from `exportProviderAccounts`. Never overwrites an existing account. */
  async importProviderAccounts(input: {
    bundle: ProviderAccountExportBundle;
    requestId?: string;
  }): Promise<ProviderAccountImportPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.import.request",
        bundle: input.bundle,
      },
    });
  }

  /** `allowedModels: null` clears the restriction; `[]` permits no model at all. */
  async setProviderAccountAllowedModels(input: {
    accountId: string;
    allowedModels: string[] | null;
    requestId?: string;
  }): Promise<ProviderAccountSetAllowedModelsPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.set_allowed_models.request",
        accountId: input.accountId,
        allowedModels: input.allowedModels,
      },
    });
  }

  /** Replaces the account's preferences wholesale; `null` clears them. */
  async setProviderAccountPreferences(input: {
    accountId: string;
    preferences: ProviderAccountPreferences | null;
    requestId?: string;
  }): Promise<ProviderAccountSetPreferencesPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.set_preferences.request",
        accountId: input.accountId,
        preferences: input.preferences,
      },
    });
  }

  /**
   * Starts a terminal-free sign-in for the account. Progress arrives as
   * `provider.account.login.event` frames carrying the returned `loginId`.
   */
  async startProviderAccountLogin(input: {
    accountId: string;
    requestId?: string;
  }): Promise<ProviderAccountLoginStartPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.login.start.request",
        accountId: input.accountId,
      },
    });
  }

  /** Sends the code the user copied from the browser to the running sign-in. */
  async submitProviderAccountLogin(input: {
    loginId: string;
    code: string;
    requestId?: string;
  }): Promise<ProviderAccountLoginSubmitPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.login.submit.request",
        loginId: input.loginId,
        code: input.code,
      },
    });
  }

  async cancelProviderAccountLogin(input: {
    loginId: string;
    requestId?: string;
  }): Promise<ProviderAccountLoginCancelPayload> {
    return this.sendNamespacedCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "provider.account.login.cancel.request",
        loginId: input.loginId,
      },
    });
  }

  async listCommands(options: ListCommandsOptions): Promise<ListCommandsPayload>;
  async listCommands(agentId: string, requestId?: string): Promise<ListCommandsPayload>;
  async listCommands(
    agentId: string,
    options?: LegacyListCommandsOptions,
  ): Promise<ListCommandsPayload>;
  async listCommands(
    input: ListCommandsOptions | string,
    legacyOptions?: LegacyListCommandsOptions | string,
  ): Promise<ListCommandsPayload> {
    const options = normalizeListCommandsOptions(input, legacyOptions);
    return this.sendCorrelatedSessionRequest({
      requestId: options.requestId,
      message: {
        type: "list_commands_request",
        agentId: options.agentId,
        ...(options.draftConfig ? { draftConfig: options.draftConfig } : {}),
      },
      responseType: "list_commands_response",
    });
  }

  // ============================================================================
  // Permissions
  // ============================================================================

  async respondToPermission(
    agentId: string,
    requestId: string,
    response: AgentPermissionResponse,
  ): Promise<void> {
    this.sendSessionMessage({
      type: "agent_permission_response",
      agentId,
      requestId,
      response,
    });
  }

  async respondToPermissionAndWait(
    agentId: string,
    requestId: string,
    response: AgentPermissionResponse,
    timeout = 15000,
  ): Promise<AgentPermissionResolvedPayload> {
    const message = SessionInboundMessageSchema.parse({
      type: "agent_permission_response",
      agentId,
      requestId,
      response,
    });
    return this.sendRequest({
      requestId,
      message,
      timeout,
      options: { skipQueue: true },
      select: (msg) => {
        if (msg.type !== "agent_permission_resolved") {
          return null;
        }
        if (msg.payload.requestId !== requestId) {
          return null;
        }
        if (msg.payload.agentId !== agentId) {
          return null;
        }
        return msg.payload;
      },
    });
  }

  // ============================================================================
  // Waiting / Streaming Helpers
  // ============================================================================

  async waitForAgentUpsert(
    agentId: string,
    predicate: (snapshot: AgentSnapshotPayload) => boolean,
    timeout = 60000,
  ): Promise<AgentSnapshotPayload> {
    const deadline = Date.now() + timeout;
    const remainingTimeoutMs = () => Math.max(1, deadline - Date.now());
    const timeoutError = () => new Error(`Timed out waiting for agent ${agentId}`);
    const fetchAgentWithinDeadline = () =>
      this.fetchAgent({ agentId, timeout: remainingTimeoutMs() }).catch(() => null);

    const initialResult = await fetchAgentWithinDeadline();
    if (initialResult && predicate(initialResult.agent)) {
      return initialResult.agent;
    }
    if (Date.now() >= deadline) {
      throw timeoutError();
    }

    return await new Promise<AgentSnapshotPayload>((resolve, reject) => {
      let settled = false;
      let pollInFlight = false;
      let pollTimer: ReturnType<typeof setInterval> | null = null;
      let timeoutTimer: ReturnType<typeof setTimeout> | null = null;
      let unsubscribe: (() => void) | null = null;

      const finish = (
        result: { kind: "ok"; snapshot: AgentSnapshotPayload } | { kind: "error"; error: Error },
      ) => {
        if (settled) {
          return;
        }
        settled = true;
        if (timeoutTimer) {
          clearTimeout(timeoutTimer);
          timeoutTimer = null;
        }
        if (pollTimer) {
          clearInterval(pollTimer);
          pollTimer = null;
        }
        if (unsubscribe) {
          unsubscribe();
          unsubscribe = null;
        }
        if (result.kind === "ok") {
          resolve(result.snapshot);
          return;
        }
        reject(result.error);
      };

      const maybeResolve = (snapshot: AgentSnapshotPayload | null) => {
        if (!snapshot) {
          return false;
        }
        if (!predicate(snapshot)) {
          return false;
        }
        finish({ kind: "ok", snapshot });
        return true;
      };

      const poll = async () => {
        if (settled || pollInFlight) {
          return;
        }
        pollInFlight = true;
        try {
          const result = await fetchAgentWithinDeadline();
          maybeResolve(result?.agent ?? null);
        } finally {
          pollInFlight = false;
        }
      };

      unsubscribe = this.on("agent_update", (message) => {
        if (settled) {
          return;
        }
        if (message.payload.kind !== "upsert") {
          return;
        }
        const snapshot = message.payload.agent;
        if (snapshot.id !== agentId) {
          return;
        }
        maybeResolve(snapshot);
      });

      const remaining = Math.max(1, deadline - Date.now());
      timeoutTimer = setTimeout(() => {
        finish({
          kind: "error",
          error: timeoutError(),
        });
      }, remaining);

      pollTimer = setInterval(() => {
        void poll();
      }, 250);
      void poll();
    });
  }

  async waitForFinish(agentId: string, timeout = 60000): Promise<WaitForFinishResult> {
    const requestId = this.createRequestId();
    const hasTimeout = Number.isFinite(timeout) && timeout > 0;
    const message = SessionInboundMessageSchema.parse({
      type: "wait_for_finish_request",
      requestId,
      agentId,
      ...(hasTimeout ? { timeoutMs: timeout } : {}),
    });
    const payload = await this.sendCorrelatedRequest({
      requestId,
      message,
      responseType: "wait_for_finish_response",
      timeout: hasTimeout ? timeout + 5000 : 0,
      options: { skipQueue: true },
    });
    return {
      status: payload.status,
      final: payload.final,
      error: payload.error,
      lastMessage: payload.lastMessage,
    };
  }

  // ============================================================================
  // Terminals
  // ============================================================================

  subscribeTerminals(input: { cwd: string; workspaceId?: string }): void {
    this.terminalDirectorySubscriptions.set(terminalSubscriptionKey(input.cwd, input.workspaceId), {
      cwd: input.cwd,
      workspaceId: input.workspaceId,
    });
    if (!this.transport || this.connectionState.status !== "connected") {
      return;
    }
    this.sendSessionMessage({
      type: "subscribe_terminals_request",
      cwd: input.cwd,
      ...(input.workspaceId !== undefined ? { workspaceId: input.workspaceId } : {}),
    });
  }

  unsubscribeTerminals(input: { cwd: string; workspaceId?: string }): void {
    this.terminalDirectorySubscriptions.delete(
      terminalSubscriptionKey(input.cwd, input.workspaceId),
    );
    if (!this.transport || this.connectionState.status !== "connected") {
      return;
    }
    this.sendSessionMessage({
      type: "unsubscribe_terminals_request",
      cwd: input.cwd,
      ...(input.workspaceId !== undefined ? { workspaceId: input.workspaceId } : {}),
    });
  }

  async listTerminals(
    cwd?: string,
    requestId?: string,
    options?: { workspaceId?: string },
  ): Promise<ListTerminalsPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "list_terminals_request",
      ...(cwd === undefined ? {} : { cwd }),
      ...(options?.workspaceId !== undefined ? { workspaceId: options.workspaceId } : {}),
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "list_terminals_response",
      options: { skipQueue: true },
    });
  }

  async createTerminal(
    cwd: string,
    name?: string,
    requestId?: string,
    options?: {
      agentId?: string;
      command?: string;
      args?: string[];
      workspaceId?: string;
      size?: { rows: number; cols: number };
      /**
       * Run the PTY under a provider account's config directory. With no
       * `command`, the daemon launches that provider's interactive login
       * command. The env overlay is resolved server-side; clients never send env.
       */
      providerAccountId?: string;
    },
  ): Promise<CreateTerminalPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "create_terminal_request",
      cwd,
      name,
      agentId: options?.agentId,
      command: options?.command,
      args: options?.args,
      ...(options?.workspaceId !== undefined ? { workspaceId: options.workspaceId } : {}),
      ...(options?.size !== undefined ? { size: options.size } : {}),
      ...(options?.providerAccountId !== undefined
        ? { providerAccountId: options.providerAccountId }
        : {}),
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "create_terminal_response",
      options: { skipQueue: true },
    });
  }

  async renameTerminal(input: RenameTerminalInput): Promise<RenameTerminalResult> {
    return this.sendCorrelatedSessionRequest({
      requestId: input.requestId,
      message: {
        type: "terminal.rename.request",
        terminalId: input.terminalId,
        title: input.title,
      },
      responseType: "terminal.rename.response",
    });
  }

  async subscribeTerminal(
    terminalId: string,
    optionsOrRequestId?:
      | { restore?: SubscribeTerminalRequest["restore"]; requestId?: string }
      | string,
  ): Promise<SubscribeTerminalPayload> {
    const restore = typeof optionsOrRequestId === "object" ? optionsOrRequestId.restore : undefined;
    const requestId =
      typeof optionsOrRequestId === "object" ? optionsOrRequestId.requestId : optionsOrRequestId;
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "subscribe_terminal_request",
      terminalId,
      requestId: resolvedRequestId,
      ...(restore ? { restore } : {}),
    });
    const payload = await this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "subscribe_terminal_response",
      options: { skipQueue: true },
    });
    if (payload.error === null) {
      this.terminalStreams.setSlot(terminalId, payload.slot);
    }
    return payload;
  }

  unsubscribeTerminal(terminalId: string): void {
    this.terminalStreams.removeTerminal(terminalId);
    this.sendSessionMessage({
      type: "unsubscribe_terminal_request",
      terminalId,
    });
  }

  sendTerminalInput(terminalId: string, message: TerminalInput["message"]): void {
    const frame = this.terminalStreams.encodeInput(terminalId, message);
    if (frame) {
      this.sendBinaryFrame(frame);
      return;
    }
    this.sendSessionMessage({
      type: "terminal_input",
      terminalId,
      message,
    });
  }

  async killTerminal(terminalId: string, requestId?: string): Promise<KillTerminalPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "kill_terminal_request",
      terminalId,
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "kill_terminal_response",
      options: { skipQueue: true },
    });
  }

  async closeItems(
    input: { agentIds?: string[]; terminalIds?: string[] },
    requestId?: string,
  ): Promise<CloseItemsPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "close_items_request",
      agentIds: input.agentIds ?? [],
      terminalIds: input.terminalIds ?? [],
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "close_items_response",
      options: { skipQueue: true },
    });
  }

  async captureTerminal(
    terminalId: string,
    options?: { start?: number; end?: number; stripAnsi?: boolean },
    requestId?: string,
  ): Promise<CaptureTerminalPayload> {
    const resolvedRequestId = this.createRequestId(requestId);
    const message = SessionInboundMessageSchema.parse({
      type: "capture_terminal_request",
      terminalId,
      ...(options?.start === undefined ? {} : { start: options.start }),
      ...(options?.end === undefined ? {} : { end: options.end }),
      ...(options?.stripAnsi === undefined ? {} : { stripAnsi: options.stripAnsi }),
      requestId: resolvedRequestId,
    });
    return this.sendCorrelatedRequest({
      requestId: resolvedRequestId,
      message,
      responseType: "capture_terminal_response",
      options: { skipQueue: true },
    });
  }

  onTerminalStreamEvent(handler: (event: TerminalStreamEvent) => void): () => void {
    return this.terminalStreams.onEvent(handler);
  }

  async waitForTerminalStreamEvent(
    predicate: (event: TerminalStreamEvent) => boolean,
    timeout = 5000,
  ): Promise<TerminalStreamEvent> {
    return new Promise<TerminalStreamEvent>((resolve, reject) => {
      const timeoutHandle = setTimeout(() => {
        unsubscribe();
        reject(new Error(`Timeout waiting for terminal stream event (${timeout}ms)`));
      }, timeout);

      const unsubscribe = this.onTerminalStreamEvent((event) => {
        if (!predicate(event)) {
          return;
        }
        clearTimeout(timeoutHandle);
        unsubscribe();
        resolve(event);
      });
    });
  }

  // ============================================================================
  // Internals
  // ============================================================================

  private createRequestId(requestId?: string): string {
    return requestId ?? crypto.randomUUID();
  }

  getLastServerInfoMessage(): ServerInfoStatusPayload | null {
    return this.lastServerInfoMessage;
  }

  private requireHubRelationshipSupport(): void {
    // COMPAT(hubRelationship): added in v0.1.X, drop the gate when floor >= v0.1.X.
    if (this.lastServerInfoMessage?.features?.hubRelationship !== true) {
      throw new Error("Update the host to use Hub relationship management.");
    }
  }

  private requireBetaChannelManagementSupport(): void {
    // COMPAT(betaChannelManagement): added in v1.6.5, remove gate after 2027-09-27.
    if (this.lastServerInfoMessage?.features?.betaChannelManagement !== true) {
      throw new Error("Update the host to manage the beta daemon from the app.");
    }
  }

  private requireWebUiControlSupport(): void {
    // COMPAT(webUiControl): added in v1.6.7, remove gate after 2027-09-29.
    if (this.lastServerInfoMessage?.features?.webUiControl !== true) {
      throw new Error("Update the host to manage its web client from the app.");
    }
  }

  private requireDaemonChannelControlSupport(): void {
    // COMPAT(daemonChannelControl): added in v1.6.7, remove gate after 2027-09-29.
    if (this.lastServerInfoMessage?.features?.daemonChannelControl !== true) {
      throw new Error("Update the host to start and stop the beta and development daemons.");
    }
  }

  private requireAgentMessageSenderSupport(): void {
    // COMPAT(agentMessageSender): added in v1.6.10, remove gate after 2027-10-26.
    if (this.lastServerInfoMessage?.features?.agentMessageSender !== true) {
      throw new Error(
        "This host cannot mark a message as sent by an agent, so it would arrive as the user's. Update the host.",
      );
    }
  }

  private requireDaemonUpdateRunsSupport(): void {
    // COMPAT(daemonUpdateRuns): added in v0.1.14 (Frogg), remove gate after 2027-03-03.
    if (this.lastServerInfoMessage?.features?.daemonUpdateRuns !== true) {
      throw new Error("Update the host to manage daemon updates from the app.");
    }
  }

  private requireDaemonConfigReloadSupport(): void {
    // COMPAT(daemonConfigReload): added in v0.4.0, remove gate after 2027-02-14.
    if (this.lastServerInfoMessage?.features?.daemonConfigReload !== true) {
      throw new Error("Update the host to reload daemon configuration.");
    }
  }

  private resolveTransportUrlForAttempt(): string {
    return this.config.url;
  }

  private sendHelloMessage(): void {
    if (!this.transport) {
      this.scheduleReconnect({
        reason: "Transport unavailable before hello",
        event: "HELLO_TRANSPORT_MISSING",
        reasonCode: "transport_error",
      });
      return;
    }

    try {
      this.sendJsonMessage("hello", "hello", {
        type: "hello",
        clientId: this.config.clientId,
        clientType: this.config.clientType ?? "cli",
        protocolVersion: 1,
        capabilities: {
          [CLIENT_CAPS.customModeIcons]: true,
          [CLIENT_CAPS.reasoningMergeEnum]: true,
          [CLIENT_CAPS.terminalReflowableSnapshot]: true,
          [CLIENT_CAPS.providerSubagents]: true,
          [CLIENT_CAPS.projectUpdates]: true,
          [CLIENT_CAPS.compactProviderSnapshots]: true,
          ...this.config.capabilities,
        },
        ...(this.config.appVersion ? { appVersion: this.config.appVersion } : {}),
        ...(this.config.deviceName ? { deviceName: this.config.deviceName } : {}),
        // A relay socket reaches the daemon through a tunnel, so the bearer
        // that a direct connection puts in a header travels in the hello.
        ...(this.logConnectionPath === "relay" && normalizePassword(this.config.password)
          ? { auth: { token: normalizePassword(this.config.password)! } }
          : {}),
      });
    } catch (error) {
      const message = error instanceof Error ? error.message : "Failed to send hello message";
      this.lastErrorValue = message;
      this.scheduleReconnect({
        reason: message,
        event: "HELLO_SEND_FAILED",
        reasonCode: "transport_error",
      });
    }
  }

  private disposeTransport(code = 1001, reason = "Reconnecting"): void {
    this.stopLivenessHeartbeat();
    this.cleanupTransport();
    if (this.transport) {
      try {
        this.transport.close(code, reason);
      } catch {
        // no-op
      }
      this.transport = null;
    }
  }

  private cleanupTransport(): void {
    this.resetConnectTimeout();
    if (this.pendingGenericTransportErrorTimeout) {
      clearTimeout(this.pendingGenericTransportErrorTimeout);
      this.pendingGenericTransportErrorTimeout = null;
    }
    for (const cleanup of this.transportCleanup) {
      try {
        cleanup();
      } catch {
        // no-op
      }
    }
    this.transportCleanup = [];
  }

  private resetConnectTimeout(): void {
    if (!this.connectTimeout) {
      return;
    }
    clearTimeout(this.connectTimeout);
    this.connectTimeout = null;
  }

  private handleTransportMessage(data: unknown): void {
    const rawData =
      data && typeof data === "object" && "data" in data ? (data as { data: unknown }).data : data;

    if (
      typeof Blob !== "undefined" &&
      rawData instanceof Blob &&
      typeof rawData.arrayBuffer === "function"
    ) {
      void rawData
        .arrayBuffer()
        .then((buffer) => {
          this.handleTransportMessage(buffer);
          return;
        })
        .catch(() => {
          // Ignore failed blob decoding and allow reconnect logic to recover.
        });
      return;
    }

    const rawBytes = asUint8Array(rawData);
    const isOpen = this.beginTraceSection(
      "frogg.ws.frame.inbound",
      describeInboundTransportFrame(rawData, rawBytes),
    );
    try {
      if (rawBytes && this.tryHandleBinaryFrame(rawBytes)) {
        return;
      }
      const payload = decodeMessageData(rawData);
      if (!payload) {
        return;
      }
      this.handleJsonPayload(payload, rawBytes?.byteLength);
    } finally {
      this.endTraceSection(isOpen);
    }
  }

  private handleJsonPayload(payload: string, rawBytesLength: number | undefined): void {
    const bytes = rawBytesLength ?? payload.length;
    const startMs = perfNow();
    let parsedJson: unknown;
    const parseTraceOpen = this.beginTraceSection("frogg.ws.json.parse", {
      size: String(bytes),
    });
    try {
      parsedJson = JSON.parse(payload);
    } catch {
      return;
    } finally {
      this.endTraceSection(parseTraceOpen);
    }

    const parsed = validateWSOutboundMessage(parsedJson);
    if (!parsed.success) {
      const responseIdentity = extractCorrelatedResponseIdentity(parsedJson);
      const envelopeType =
        parsedJson != null &&
        typeof parsedJson === "object" &&
        "type" in parsedJson &&
        typeof parsedJson.type === "string"
          ? parsedJson.type
          : "unknown";
      const msgType = responseIdentity?.responseType ?? envelopeType;
      this.logger.warn({ msgType, error: parsed.error.message }, "Message validation failed");
      if (responseIdentity) {
        this.rejectWaitersForRequestId(
          responseIdentity.requestId,
          new DaemonProtocolError(responseIdentity),
        );
      }
      return;
    }

    this.consecutiveLivenessFailures = 0;

    if (parsed.data.type === "pong") {
      this.traceInstant("frogg.ws.message.inbound", {
        envelopeType: "pong",
        messageType: "pong",
      });
      this.resolvePingProbe();
      this.runtimeMetrics?.recordMessage("pong", bytes, perfNow() - startMs);
      return;
    }

    this.traceInstant("frogg.ws.message.inbound", {
      envelopeType: "session",
      messageType: parsed.data.message.type,
    });
    this.handleSessionMessage(parsed.data.message);
    const msgType = parsed.data.message.type;
    this.runtimeMetrics?.recordMessage(msgType, bytes, perfNow() - startMs);
    if (parsed.data.message.type === "agent_stream") {
      this.runtimeMetrics?.recordAgentStream(parsed.data.message.payload);
    }
  }

  private tryHandleBinaryFrame(rawBytes: Uint8Array): boolean {
    const fileFrame = decodeFileTransferFrame(rawBytes);
    if (fileFrame) {
      this.traceInstant("frogg.ws.message.inbound", {
        envelopeType: "binary",
        messageType: "file",
        opcode: String(fileFrame.opcode),
      });
      this.consecutiveLivenessFailures = 0;
      this.handleFileTransferFrame(fileFrame);
      this.runtimeMetrics?.recordBinaryFrame("other", rawBytes.byteLength, 0);
      return true;
    }

    const frame = decodeTerminalStreamFrame(rawBytes);
    if (!frame) {
      return false;
    }
    this.traceInstant("frogg.ws.message.inbound", {
      envelopeType: "binary",
      messageType: "terminal",
      opcode: String(frame.opcode),
    });
    this.consecutiveLivenessFailures = 0;
    const binaryStartMs = perfNow();
    this.terminalStreams.handleFrame(frame);
    let frameKind: "output" | "snapshot" | "other" = "other";
    if (frame.opcode === TerminalStreamOpcode.Output) {
      frameKind = "output";
    } else if (frame.opcode === TerminalStreamOpcode.Snapshot) {
      frameKind = "snapshot";
    } else if (frame.opcode === TerminalStreamOpcode.Restore) {
      frameKind = "output";
    }
    this.runtimeMetrics?.recordBinaryFrame(
      frameKind,
      rawBytes.byteLength,
      perfNow() - binaryStartMs,
    );
    return true;
  }

  private handleFileTransferFrame(frame: FileTransferFrame): void {
    if (frame.opcode === FileTransferOpcode.FileBegin) {
      const pending = this.pendingBinaryFileReads.get(frame.requestId);
      if (!pending) {
        return;
      }
      this.activeBinaryFileTransfers.set(frame.requestId, {
        ...pending,
        mime: frame.metadata.mime,
        size: frame.metadata.size,
        encoding: frame.metadata.encoding,
        modifiedAt: frame.metadata.modifiedAt,
        revision: frame.metadata.revision,
        chunks: [],
      });
      return;
    }

    const transfer = this.activeBinaryFileTransfers.get(frame.requestId);
    if (!transfer) {
      return;
    }

    if (frame.opcode === FileTransferOpcode.FileChunk) {
      // COMPAT(fileReadByteBudget): added in v0.5.0, remove after 2027-02-21 once daemon floor >= v0.5.0.
      // Old daemons stream despite maxBytes; discard before client-side accumulation.
      if (transfer.maxBytes && transfer.size > transfer.maxBytes) {
        return;
      }
      transfer.chunks.push(frame.payload);
      return;
    }

    // COMPAT(fileReadByteBudget): added in v0.5.0, remove after 2027-02-21 once daemon floor >= v0.5.0.
    if (transfer.maxBytes && transfer.size > transfer.maxBytes) {
      this.activeBinaryFileTransfers.delete(frame.requestId);
      this.handleSessionMessage({
        type: "file_explorer_response",
        payload: {
          cwd: transfer.cwd,
          path: transfer.path,
          mode: "file",
          directory: null,
          file: null,
          error: "File is too large to display",
          requestId: frame.requestId,
        },
      });
      return;
    }

    const bytes = concatByteChunks(transfer.chunks, transfer.size);
    this.activeBinaryFileTransfers.delete(frame.requestId);
    this.completedBinaryFileReads.set(frame.requestId, {
      bytes,
      mime: transfer.mime,
      size: transfer.size,
      path: transfer.path,
      kind: binaryFileKind(transfer.mime, transfer.encoding),
      modifiedAt: transfer.modifiedAt,
      revision: transfer.revision,
    });
    this.handleSessionMessage({
      type: "file_explorer_response",
      payload: {
        cwd: transfer.cwd,
        path: transfer.path,
        mode: "file",
        directory: null,
        file: null,
        error: null,
        requestId: frame.requestId,
      },
    });
  }

  private updateConnectionState(
    next: ConnectionState,
    metadata?: { event: string; reason?: string; reasonCode?: string },
  ): void {
    const previous = this.connectionState;
    this.connectionState = next;
    if (next.status === "connected") this.lastErrorInfoValue = null;
    const reasonFromNext =
      next.status === "disconnected" && typeof next.reason === "string" ? next.reason : null;
    const reason = metadata?.reason ?? reasonFromNext;
    const reasonCode = metadata?.reasonCode ?? toReasonCode(reason);
    this.logger.debug(
      {
        serverId: this.logServerId,
        clientIdHash: this.logClientIdHash,
        from: previous.status,
        to: next.status,
        event: metadata?.event ?? "STATE_UPDATE",
        connectionPath: this.logConnectionPath,
        generation: this.logGeneration,
        reasonCode,
        reason,
      },
      "DaemonClientTransition",
    );
    for (const listener of this.connectionListeners) {
      try {
        listener(next);
      } catch {
        // no-op
      }
    }
  }

  setReconnectEnabled(enabled: boolean): void {
    this.config = {
      ...this.config,
      reconnect: { ...this.config.reconnect, enabled },
    };
  }

  private scheduleReconnect(input?: {
    reason?: string;
    event?: string;
    reasonCode?: string;
  }): void {
    if (this.reconnectTimeout) {
      clearTimeout(this.reconnectTimeout);
      this.reconnectTimeout = null;
    }
    const wasDisposed = this.connectionState.status === "disposed";
    const reason = input?.reason;

    if (typeof reason === "string" && reason.trim().length > 0) {
      this.lastErrorValue = reason.trim();
    }

    // Clear all pending waiters and queued sends since the connection was lost
    // and responses from the previous connection will never arrive.
    this.clearWaiters(new Error(reason ?? "Connection lost"));
    this.rejectPendingSendQueue(new Error(reason ?? "Connection lost"));
    this.rejectPingProbe(new Error(reason ?? "Connection lost"));
    this.terminalStreams.clearSlots();
    this.lastServerInfoMessage = null;

    if (wasDisposed) {
      this.rejectConnect(new Error(reason ?? "Daemon client is disposed"));
      return;
    }
    this.emitDisconnectedStateForReconnect(reason, input);
    if (!this.shouldReconnect || this.config.reconnect?.enabled === false) {
      this.rejectConnect(new Error(reason ?? "Transport disconnected before connect"));
      return;
    }

    this.armReconnectTimer();
  }

  private emitDisconnectedStateForReconnect(
    reason: string | undefined,
    input: { reason?: string; event?: string; reasonCode?: string } | undefined,
  ): void {
    this.updateConnectionState(
      {
        status: "disconnected",
        ...(reason ? { reason } : {}),
      },
      {
        event: input?.event ?? "TRANSPORT_CLOSE",
        ...(reason ? { reason } : {}),
        ...(input?.reasonCode ? { reasonCode: input.reasonCode } : {}),
      },
    );
  }

  private armReconnectTimer(): void {
    const attempt = this.reconnectAttempt;
    const baseDelay = this.config.reconnect?.baseDelayMs ?? DEFAULT_RECONNECT_BASE_DELAY_MS;
    const maxDelay = this.config.reconnect?.maxDelayMs ?? DEFAULT_RECONNECT_MAX_DELAY_MS;
    const delay = Math.min(baseDelay * 2 ** attempt, maxDelay);
    this.reconnectAttempt = attempt + 1;
    this.reconnectTimeout = setTimeout(() => {
      this.reconnectTimeout = null;
      if (!this.shouldReconnect) {
        return;
      }
      this.attemptConnect();
    }, delay);
  }

  private resolvePingProbe(): void {
    const probe = this.pingProbe;
    if (!probe) {
      return;
    }
    this.pingProbe = null;
    clearTimeout(probe.timeoutHandle);
    probe.resolve(perfNow() - probe.startedAt);
  }

  private clearPingProbe(): void {
    const probe = this.pingProbe;
    if (!probe) {
      return;
    }
    this.pingProbe = null;
    clearTimeout(probe.timeoutHandle);
  }

  private rejectPingProbe(error: Error): void {
    const probe = this.pingProbe;
    if (!probe) {
      return;
    }
    this.pingProbe = null;
    clearTimeout(probe.timeoutHandle);
    probe.reject(error);
  }

  private rejectUnexpectedServer(serverId: string): boolean {
    const expected = this.config.expectedServerId;
    if (!expected || serverId === expected) return false;
    const reason = `This address is now answered by a different daemon (${serverId}), not this host (${expected}). Stop the other daemon or check the address; reconnecting keeps trying.`;
    this.logger.warn(
      { expectedServerId: expected, serverId },
      "daemon_client_server_identity_mismatch",
    );
    this.resetConnectTimeout();
    this.lastErrorValue = reason;
    this.lastErrorInfoValue = {
      message: reason,
      info: {
        code: "server_identity_mismatch",
        expectedServerId: expected,
        actualServerId: serverId,
      },
    };
    this.disposeTransport(1008, "Unexpected server identity");
    this.scheduleReconnect({
      reason,
      event: "SERVER_IDENTITY_MISMATCH",
      reasonCode: "server_identity_mismatch",
    });
    return true;
  }

  /**
   * A 4401 close means the daemon refused our credentials. Retrying with the
   * same credential can only fail again (and feeds the daemon's failure
   * limiter), so stop reconnecting and report `pairing_required`. A
   * rate-limited 4401 is transient and keeps the normal reconnect path.
   */
  private handleAuthRejectedClose(event: unknown, reason: string): boolean {
    const code =
      event && typeof event === "object" ? (event as { code?: unknown }).code : undefined;
    if (code !== DAEMON_AUTH_FAILED_CLOSE_CODE) return false;
    if (reason === DAEMON_AUTH_RATE_LIMITED_REASON) return false;
    this.reportAuthRejected(reason);
    return true;
  }

  /**
   * The daemon refused our credentials (4401 close or HTTP 401 on the
   * upgrade): stop reconnecting and report `pairing_required`.
   */
  private reportAuthRejected(reason: string): void {
    const credentialRejected =
      normalizePassword(this.config.password) !== null || Boolean(this.config.authHeader);
    this.logger.warn(
      { serverId: this.logServerId, reason, credentialRejected },
      "daemon_client_auth_rejected",
    );
    this.lastErrorValue = reason;
    this.lastErrorInfoValue = {
      message: reason,
      info: { code: "pairing_required", credentialRejected, reason },
    };
    this.shouldReconnect = false;
    this.scheduleReconnect({
      reason,
      event: "AUTH_REJECTED",
      reasonCode: "pairing_required",
    });
  }

  private recordLivenessFailure(error: Error): void {
    this.consecutiveLivenessFailures += 1;
    if (this.consecutiveLivenessFailures < LIVENESS_FAILURE_RECONNECT_THRESHOLD) {
      return;
    }
    this.consecutiveLivenessFailures = 0;
    this.lastErrorValue = error.message;
    this.disposeTransport(1001, "Liveness check timed out");
    this.scheduleReconnect({
      reason: error.message,
      event: "LIVENESS_TIMEOUT",
      reasonCode: "liveness_timeout",
    });
  }

  private handleSessionMessage(msg: SessionOutboundMessage): void {
    const consumerMessage = normalizeProviderSnapshotUpdateMessage(msg);

    if (consumerMessage.type === "status") {
      const serverInfo = parseServerInfoStatusPayload(consumerMessage.payload);
      if (serverInfo && this.rejectUnexpectedServer(serverInfo.serverId)) {
        return;
      }
      if (serverInfo) {
        this.lastServerInfoMessage = serverInfo;
        if (this.connectionState.status === "connecting") {
          this.resetConnectTimeout();
          this.reconnectAttempt = 0;
          this.updateConnectionState({ status: "connected" }, { event: "HELLO_SERVER_INFO" });
          this.startLivenessHeartbeat();
          this.resubscribeCheckoutDiffSubscriptions();
          this.resubscribeTerminalDirectorySubscriptions();
          this.resubscribeFileSubscriptions();
          this.flushPendingSendQueue();
          this.resolveConnect();
        }
      }
    }

    if (consumerMessage.type === "terminal_stream_exit") {
      this.terminalStreams.removeTerminal(consumerMessage.payload.terminalId);
    }

    if (consumerMessage.type === "fs.file.update") {
      this.fileSubscriptions
        .get(consumerMessage.payload.subscriptionId)
        ?.onUpdate(consumerMessage.payload.version);
    }

    if (this.rawMessageListeners.size > 0) {
      for (const handler of this.rawMessageListeners) {
        try {
          handler(consumerMessage);
        } catch {
          // no-op
        }
      }
    }

    const handlers = this.messageHandlers.get(consumerMessage.type);
    if (handlers) {
      for (const handler of handlers) {
        try {
          handler(consumerMessage);
        } catch {
          // no-op
        }
      }
    }

    const event = this.toEvent(consumerMessage);
    if (event) {
      for (const handler of this.eventListeners) {
        handler(event);
      }
    }

    this.resolveWaiters(consumerMessage);
  }

  private resolveWaiters(msg: SessionOutboundMessage): void {
    for (const waiter of Array.from(this.waiters)) {
      const result = waiter.predicate(msg);
      if (result !== null) {
        this.waiters.delete(waiter);
        if (waiter.timeoutHandle) {
          clearTimeout(waiter.timeoutHandle);
        }
        waiter.resolve(result);
      }
    }
  }

  private rejectWaitersForRequestId(requestId: string, error: Error): void {
    for (const waiter of Array.from(this.waiters)) {
      if (waiter.requestId !== requestId) {
        continue;
      }
      this.waiters.delete(waiter);
      if (waiter.timeoutHandle) {
        clearTimeout(waiter.timeoutHandle);
      }
      waiter.reject(error);
    }
  }

  private clearWaiters(error: Error): void {
    for (const waiter of Array.from(this.waiters)) {
      if (waiter.timeoutHandle) {
        clearTimeout(waiter.timeoutHandle);
      }
      waiter.reject(error);
    }
    this.waiters.clear();
  }

  private toEvent(msg: SessionOutboundMessage): DaemonEvent | null {
    switch (msg.type) {
      case "agent_update":
        return {
          type: "agent_update",
          agentId: msg.payload.kind === "upsert" ? msg.payload.agent.id : msg.payload.agentId,
          payload: msg.payload,
        };
      case "workspace_update":
        return {
          type: "workspace_update",
          workspaceId: msg.payload.kind === "upsert" ? msg.payload.workspace.id : msg.payload.id,
          payload: msg.payload,
        };
      case "project.update":
        return { type: "project.update", payload: msg.payload };
      case "workspace_setup_progress":
        return {
          type: "workspace_setup_progress",
          workspaceId: msg.payload.workspaceId,
          payload: msg.payload,
        };
      case "agent_stream":
        return {
          type: "agent_stream",
          agentId: msg.payload.agentId,
          event: msg.payload.event,
          timestamp: msg.payload.timestamp,
          ...(typeof msg.payload.seq === "number" ? { seq: msg.payload.seq } : {}),
          ...(typeof msg.payload.epoch === "string" ? { epoch: msg.payload.epoch } : {}),
        };
      case "status":
        return { type: "status", payload: msg.payload };
      case "agent_deleted":
        return { type: "agent_deleted", agentId: msg.payload.agentId };
      case "agent_permission_request":
        return {
          type: "agent_permission_request",
          agentId: msg.payload.agentId,
          request: msg.payload.request,
        };
      case "agent_permission_resolved":
        return {
          type: "agent_permission_resolved",
          agentId: msg.payload.agentId,
          requestId: msg.payload.requestId,
          resolution: msg.payload.resolution,
        };
      case "providers_snapshot_update":
        return {
          type: "providers_snapshot_update",
          payload: msg.payload,
        };
      default:
        return null;
    }
  }

  private waitForWithCancel<T>(
    predicate: (msg: SessionOutboundMessage) => T | null,
    timeout = 30000,
    options?: WaitOptions,
  ): WaitHandle<T> {
    // Capture stack trace at call site, not inside setTimeout
    const timeoutError = new Error(`Timeout waiting for message (${timeout}ms)`);

    let waiter: Waiter<T> | null = null;
    let settled = false;
    let rejectFn: ((error: Error) => void) | null = null;

    const promise = new Promise<T>((resolve, reject) => {
      const wrappedResolve = (value: T) => {
        if (settled) return;
        settled = true;
        resolve(value);
      };
      const wrappedReject = (error: Error) => {
        if (settled) return;
        settled = true;
        reject(error);
      };
      rejectFn = wrappedReject;

      const timeoutHandle =
        timeout > 0
          ? setTimeout(() => {
              if (waiter) {
                this.waiters.delete(waiter);
              }
              wrappedReject(timeoutError);
            }, timeout)
          : null;

      waiter = {
        predicate,
        resolve: wrappedResolve,
        reject: wrappedReject,
        timeoutHandle,
        requestId: options?.requestId,
      };
      this.waiters.add(waiter);
    });

    const cancel = (error: Error) => {
      if (settled) {
        return;
      }

      if (waiter) {
        this.waiters.delete(waiter);
        if (waiter.timeoutHandle) {
          clearTimeout(waiter.timeoutHandle);
        }
      }

      if (rejectFn) {
        rejectFn(error);
        return;
      }

      // Extremely unlikely: cancel called before the Promise executor ran.
      queueMicrotask(() => {
        if (!settled && rejectFn) {
          rejectFn(error);
        }
      });
    };

    return { promise, cancel };
  }
}

function resolveAgentConfig(options: CreateAgentRequestOptions): AgentSessionConfig {
  const {
    config,
    provider,
    cwd,
    env: _env,
    workspaceId: _workspaceId,
    callerAgentId: _callerAgentId,
    detached: _detached,
    group: _group,
    initialPrompt: _initialPrompt,
    images: _images,
    git: _git,
    worktreeName: _worktreeName,
    requestId: _requestId,
    labels: _labels,
    ...overrides
  } = options;

  const baseConfig: Partial<AgentSessionConfig> = {
    ...(provider ? { provider } : {}),
    ...(cwd ? { cwd } : {}),
    ...overrides,
  };

  const merged = config ? { ...baseConfig, ...config } : baseConfig;

  if (!merged.provider || !merged.cwd) {
    throw new Error("createAgent requires provider and cwd");
  }

  return {
    ...merged,
    provider: merged.provider,
    cwd: merged.cwd,
  };
}

function worktreeRegistrant(options: {
  path: string;
  agentId?: string;
  providerSessionId?: string;
}): { path: string; agentId?: string; providerSessionId?: string } {
  return {
    path: options.path,
    ...(options.agentId ? { agentId: options.agentId } : {}),
    ...(options.providerSessionId ? { providerSessionId: options.providerSessionId } : {}),
  };
}
