import { brandIdentity } from "@frogg/branding";
import {
  FRONT_CONN_HEADER,
  resolveFrontDecision,
  resolveFrontRelayConnection,
  resolveFrontHubConnection,
} from "./front-channel.js";
import { FRONT_OWNED_HUB_EXECUTIONS } from "./hub/daemon-executions.js";
import { CHAT_SUPPORTED_PROVIDERS } from "./agent/chat-profile.js";
import { WebSocket, WebSocketServer } from "ws";
import type { IncomingMessage, Server as HTTPServer } from "http";
import { join } from "path";
import { daemonHostname as getHostname } from "./daemon-hostname.js";
import { retiredRequestError } from "./retired-requests.js";
import { randomUUID } from "node:crypto";
import { monitorEventLoopDelay } from "node:perf_hooks";
import type { AgentManager, AgentMetricsSnapshot, ManagedAgent } from "./agent/agent-manager.js";
import type { AgentStorage } from "./agent/agent-storage.js";
import type { DownloadTokenStore } from "./file-download/token-store.js";
import type { TerminalManager } from "../terminal/terminal-manager.js";
import type pino from "pino";
import {
  resolveWorkspaceDisplayName,
  type ProjectRegistry,
  type WorkspaceRegistry,
} from "./workspace-registry.js";
import type { ProjectUpdate } from "./workspace-reconciliation-service.js";
import type { CheckoutDiffManager, CheckoutDiffMetrics } from "./checkout-diff-manager.js";
import type { DaemonConfigStore, MutableDaemonConfig } from "./daemon-config-store.js";
import {
  type ServerInfoStatusPayload,
  type SessionInboundMessage,
  type SessionOutboundMessage,
  type WorkspaceSetupSnapshot,
  type WSHelloMessage,
  type WSInboundMessage,
  WSInboundMessageSchema,
  type ServerCapabilityState,
  type ServerCapabilities,
  type WSOutboundMessage,
  wrapSessionMessage,
} from "./messages.js";
import { asUint8Array, decodeBinaryFrame } from "@frogg/protocol/binary-frames/index";
import type { TerminalActivity } from "@frogg/protocol/terminal-activity";
import type { HostnamesConfig } from "./hostnames.js";
import { isHostnameAllowed, type HostnameCheckOptions } from "./hostnames.js";
import { Session, type SessionLifecycleIntent, type SessionRuntimeMetrics } from "./session.js";
import { ProviderAccountStore } from "./provider-accounts/provider-account-store.js";
import type { HubRelationshipManagement } from "./hub/relationship-controller.js";
import { WorkspaceSetupRuntime } from "./workspace-setup-runtime.js";
import type { HubExecutionAgents } from "./hub/daemon-executions.js";
import type { AgentProvider } from "./agent/agent-sdk-types.js";
import { ProviderSnapshotManager } from "./agent/provider-snapshot-manager.js";
import { attachMutableProviderConfigOwner } from "./agent/mutable-provider-config-owner.js";
import type {
  WorkspaceGitRuntimeSnapshot,
  WorkspaceGitService,
  WorkspaceGitServiceMetrics,
} from "./workspace-git-service.js";
import type { GitCommandRuntimeMetricsSnapshot } from "../utils/git-command-runtime-metrics.js";
import { snapshotGitCommandRuntimeMetrics } from "../utils/run-git-command.js";
import type { WorkspaceAutoName } from "./workspace-auto-name.js";
import { deriveProjectSlug } from "./workspace-git-metadata.js";
import {
  createPushNotifications,
  type PushNotifications,
  type PushNotificationSender,
} from "./push/index.js";
import type { NativePushOutbox } from "./push/native-push-outbox.js";
import { composeSpokenNotificationText } from "./notifications/spoken-text.js";
import type { StorageAlert, StorageAlertLevel } from "@frogg/protocol/messages";
import { formatStorageAlertNotification, isAtOrAbove } from "./host/storage-alerts.js";
import type { SpokenAlertService } from "./notifications/spoken-alerts.js";
import type { ScriptHealthState } from "./script-health-monitor.js";
import type { ServiceProxySubsystem } from "./service-proxy.js";
import type { WorkspaceScriptRuntimeStore } from "./workspace-script-runtime-store.js";
import { COMPANION_DISABLED_MESSAGE } from "./companion/capability.js";
import { isCompanionGate, type CompanionGate, type CompanionRuntime } from "./companion/session.js";
import type { SpeechReadinessSnapshot, SpeechService } from "./speech/speech-runtime.js";
import type { VoiceCallerContext, VoiceSpeakHandler } from "./voice-types.js";
import {
  computeNotificationPlan,
  isPushEligibleAttentionReason,
  type ClientPresenceState,
} from "./agent-attention-policy.js";
import {
  buildAgentAttentionNotificationPayload,
  findLatestPermissionRequest,
  notificationAudioPath,
  withSpokenNotification,
  type AgentAttentionNotificationPayload,
  type AgentAttentionReason,
  type NotificationPermissionRequest,
} from "@frogg/protocol/agent-attention-notification";
import { createGitHubService } from "../services/github-service.js";
import type { ForgeService } from "../services/forge-service.js";
import {
  authorizeBearerSync,
  extractWsBearerProtocol,
  extractWsBearerToken,
  requestNeedsBearer,
  type DaemonAuthConfig,
} from "./auth.js";
import {
  WebSocketRuntimeMetricsWindow,
  type WebSocketRuntimeCounters,
  type WebSocketRuntimeDiagnosticSnapshot,
} from "./websocket/runtime-metrics.js";
import { ProviderUsageService } from "../services/quota-fetcher/service.js";
import { ProviderUpdateService } from "../services/provider-updates/service.js";
import { ProviderUpdatePreferencesStore } from "../services/provider-updates/preferences.js";
import { ProviderAutoUpdater } from "../services/provider-updates/auto-updater.js";
import { getProcessMemoryDiagnostics, getProcessUptimeSeconds } from "./process-diagnostics.js";
import {
  CLIENT_SHUTDOWN_RPC_REASON,
  normalizeClientRestartRpcReason,
} from "./lifecycle-reasons.js";
import { CLIENT_CAPS } from "@frogg/protocol/client-capabilities";
import type { BrowserAutomationExecuteResponse } from "@frogg/protocol/browser-automation/rpc-schemas";
import {
  BrowserAutomationHostCapabilitySchema,
  type BrowserAutomationHostCapability,
} from "@frogg/protocol/browser-automation/capabilities";
import type { BrowserToolsBroker } from "./browser-tools/broker.js";
import type { DaemonRuntimeConfig } from "./session/daemon/daemon-session.js";
import { DirectorySyncService } from "./directory-sync/index.js";
import {
  OWNER_PERMISSIONS,
  type DaemonPermission,
  type SessionTransport,
} from "./authorization/index.js";
import { admissionForPrincipal, resolveAdmissionRole } from "./authorization/admission.js";
import type { DeviceRoleStore } from "./authorization/device-role-store.js";
import { authorizeTunnelledCredential } from "./auth.js";
import type { CallerDevice, DeviceAccessService } from "./device-access-service.js";
import type { DeviceRole } from "@frogg/protocol/device-access";
import type { PresenceService } from "./presence-service.js";
import type { WorkspaceLabelService } from "./workspace-labels/index.js";
import type { PluginService } from "./plugins/plugin-service.js";
import type { ProjectTodoService } from "./project-todos/service.js";
import { CiRunWatcher } from "../services/ci/ci-run-watcher.js";
import { rustFrontOwnsConnector } from "./connector/connector-front.js";
import { createGitHubCiScopeResolver } from "../services/ci/ci-watch-scope.js";
import {
  APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS,
  ApplicationSocketLease,
  MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
  outboundFrameByteLength,
  physicalSocketHasCapacity,
  sendBoundedPhysicalFrame,
  sendBoundedPhysicalFrameAndWait,
} from "./websocket/physical-socket.js";

const WS_CLOSE_DAEMON_AUTH_FAILED = 4401;

/**
 * 4401 close reasons. "Password required" / "Incorrect password" are stable
 * strings the CLI classifies; "Too many failed attempts" tells clients the
 * refusal is transient (rate limit), so they keep their credential and retry.
 */
function describeAuthCloseReason(
  reason: "unclaimed" | "missing_token" | "invalid_token" | "rate_limited",
): string {
  switch (reason) {
    case "unclaimed":
      return "Pairing required";
    case "missing_token":
      return "Password required";
    case "rate_limited":
      return "Too many failed attempts";
    default:
      return "Incorrect password";
  }
}

export interface ExternalSocketMetadata {
  transport: "relay" | "hub";
  externalSessionKey?: string;
  relayConnectionId?: string;
  hubDaemonId?: string;
}

// Roles are decided in the authorization layer; re-exported for transports.
export { admissionForPrincipal, resolveAdmissionRole };

export interface SessionAdmission {
  principalId: string;
  /** The principal's label (who the person is), when the daemon knows one. */
  principalLabel?: string | null;
  permissions: readonly DaemonPermission[];
  hubExecutionAgents?: HubExecutionAgents;
  /** The paired device whose credential admitted this connection, if any. */
  device?: CallerDevice | null;
  /** Explicit role override; otherwise the device's role, otherwise the transport default. */
  role?: DeviceRole;
  /** How the connection reached the daemon; decides the role when no device is known. */
  transport?: SessionTransport;
  /** Admitted on locality alone, with no credential presented. */
  localityTrusted?: boolean;
  /** Admitted on the password or local token; bound to a registered device at hello. */
  registerVia?: "password" | "local";
}

/** Sessions are never shared across device credentials, whatever the principal. */
function admissionSessionKey(admission: SessionAdmission, clientId: string): string {
  const principal = admission.device
    ? `${admission.principalId}#${admission.device.id}`
    : admission.principalId;
  return sessionConnectionKey(principal, clientId);
}

interface PendingConnection {
  connectionLogger: pino.Logger;
  helloTimeout: ReturnType<typeof setTimeout> | null;
  identity: WebSocketConnectionIdentity;
  admission: SessionAdmission;
}

interface WebSocketConnectionIdentity {
  connectionId: string;
  transport: "direct" | "relay" | "hub";
  peer: "loopback" | "local_ipc" | "external";
  browserOrigin: boolean;
  host?: string;
  origin?: string;
  userAgent?: string;
  remoteAddress?: string;
  relayConnectionId?: string;
  hubDaemonId?: string;
  clientId?: string;
  sessionId?: string;
  appVersion?: string;
}

interface WebSocketServerConfig {
  allowedOrigins?: Set<string>;
  hostnames?: HostnamesConfig;
  getAllowedOrigins?: () => Set<string>;
  /** Origins trusted by rule rather than listed, such as this daemon's own web client. */
  isTrustedOrigin?: (origin: string, requestHost: string | null) => boolean;
  getHostnames?: () => HostnamesConfig | undefined;
  /** Host-allowlist tuning shared with the HTTP allowlist (pairing-hostname opt-out). */
  hostnameCheckOptions?: HostnameCheckOptions;
  daemonStatusRpc?: boolean;
  relayConfig?: boolean;
  startPaused?: boolean;
  /**
   * FROGG_RS_NATIVE_PUSH: the Rust front owns tokens, presence and delivery. Attention events go
   * to it undecided (with the focus target the policy checks), other pushes unconditionally.
   */
  nativePush?: NativePushOutbox;
}

type WebSocketRuntimeMetrics = SessionRuntimeMetrics & CheckoutDiffMetrics;
interface GitRuntimeMetrics {
  commands: GitCommandRuntimeMetricsSnapshot;
  workspaceService: WorkspaceGitServiceMetrics;
}
type WebSocketRuntimeDiagnosticPayload = WebSocketRuntimeDiagnosticSnapshot<
  WebSocketRuntimeMetrics,
  AgentMetricsSnapshot,
  GitRuntimeMetrics
>;
type WebSocketRuntimeMetricsLogPayload = Omit<WebSocketRuntimeDiagnosticPayload, "collectedAt">;

type TerminalAttentionReason = "finished" | "needs_input";

function resolveTerminalAttentionReason(input: {
  attentionReason?: TerminalActivity["attentionReason"];
  previousState: "working" | "idle" | "attention" | null;
  state: "working" | "idle" | "attention" | null;
}): TerminalAttentionReason | null {
  if (input.attentionReason === "finished") return "finished";
  if (input.attentionReason === "needs_input") return "needs_input";
  if (input.state === "attention") return "needs_input";
  if (input.previousState === "working" && input.state === "idle") return "finished";
  return null;
}

function terminalAttentionTitle(reason: TerminalAttentionReason): string {
  return reason === "needs_input" ? "Terminal needs input" : "Terminal finished";
}

function createFallbackWorkspaceGitSnapshot(cwd: string): WorkspaceGitRuntimeSnapshot {
  return {
    cwd,
    git: {
      isGit: false,
      repoRoot: null,
      mainRepoRoot: null,
      currentBranch: null,
      remoteUrl: null,
      isFroggOwnedWorktree: false,
      isDirty: null,
      baseRef: null,
      aheadBehind: null,
      upstreamRef: null,
      aheadOfOrigin: null,
      behindOfOrigin: null,
      hasRemote: false,
      diffStat: null,
    },
    forge: {
      featuresEnabled: false,
      authState: "no_remote",
      pullRequest: null,
      error: null,
    },
  };
}

function createFallbackWorkspaceGitService(): WorkspaceGitService {
  return {
    registerWorkspace: () => ({
      unsubscribe: () => {},
    }),
    onSnapshotUpdated: () => ({
      unsubscribe: () => {},
    }),
    peekSnapshot: () => null,
    getCheckout: async (cwd: string) => ({
      cwd,
      isGit: false,
      currentBranch: null,
      remoteUrl: null,
      worktreeRoot: null,
      isFroggOwnedWorktree: false,
      mainRepoRoot: null,
    }),
    getSnapshot: async (cwd: string) => createFallbackWorkspaceGitSnapshot(cwd),
    resolveForge: async () => null,
    getCheckoutDiff: async () => ({ diff: "" }),
    validateBranchRef: async () => ({ kind: "not-found" }),
    hasLocalBranch: async () => false,
    suggestBranchesForCwd: async () => [],
    listStashes: async () => [],
    listWorktrees: async () => [],
    getProjectSlug: async (cwd: string) => {
      const snapshot = createFallbackWorkspaceGitSnapshot(cwd);
      return deriveProjectSlug(cwd, snapshot.git.isGit ? snapshot.git.remoteUrl : null);
    },
    resolveRepoRoot: async (cwd: string) => cwd,
    resolveDefaultBranch: async () => "main",
    resolveRepoRemoteUrl: async () => null,
    refresh: async () => {},
    requestWorkingTreeWatch: async () => ({
      repoRoot: null,
      unsubscribe: () => {},
    }),
    scheduleRefreshForCwd: () => {},
    onWorkspaceStateMayHaveChanged: () => {},
    invalidateForge: () => {},
    getMetrics: () => ({
      workspaceTargetCount: 0,
      workspaceListenerCount: 0,
      repositoryTargetCount: 0,
      repositoryWorkspaceLinkCount: 0,
      workingTreeWatchTargetCount: 0,
      workingTreeWatchListenerCount: 0,
      workspaceObservationSetupInFlightCount: 0,
      workingTreeWatchSetupInFlightCount: 0,
      workspaceRefreshInFlightCount: 0,
      workspaceRefreshQueuedCount: 0,
      workspaceRefreshAdmissionActiveCount: 0,
      workspaceRefreshAdmissionPendingCount: 0,
      workspaceObservationSetupAdmissionActiveCount: 0,
      workspaceObservationSetupAdmissionPendingCount: 0,
      fetchInFlightCount: 0,
      snapshotUpdatedListenerCount: 0,
      watcherErrorCallbackCount: 0,
      fileObserver: {
        activeObservationCount: 0,
        nativeHandleCount: 0,
        nativeTrackedFileCount: 0,
        pendingEventCount: 0,
        pendingReconciliationWorkCount: 0,
        reconciliationInFlightCount: 0,
        reconciliationCount: 0,
        scopedReconciliationCount: 0,
        fullReconciliationCount: 0,
        reconciliationFailureCount: 0,
        observerFailureCount: 0,
        directoryLimitFailureCount: 0,
        nativeEventCount: 0,
        nativeChangeEventCount: 0,
        nativeRenameEventCount: 0,
        nativePathlessEventCount: 0,
        nativeClassificationCount: 0,
        nativeShallowScanCount: 0,
        lastReconciliationDurationMs: 0,
        maxReconciliationDurationMs: 0,
      },
    }),
    dispose: async () => {},
  };
}

function createNoopProjectRegistry(): ProjectRegistry {
  return {
    initialize: async () => {},
    existsOnDisk: async () => true,
    list: async () => [],
    get: async () => null,
    getOrCreateActiveByRoot: async (input) => ({
      projectId: "prj_noop",
      rootPath: input.rootPath,
      kind: input.kind,
      displayName: input.displayName,
      projectKey: input.projectKey ?? null,
      customName: null,
      customIconRevision: null,
      createdAt: input.timestamp,
      updatedAt: input.timestamp,
      archivedAt: null,
    }),
    upsert: async () => {},
    update: async () => null,
    archive: async () => {},
    remove: async () => {},
  };
}

function createNoopWorkspaceRegistry(): WorkspaceRegistry {
  return {
    initialize: async () => {},
    existsOnDisk: async () => true,
    list: async () => [],
    get: async () => null,
    update: async () => null,
    upsert: async () => {},
    archive: async () => {},
    remove: async () => {},
  };
}

function toServerCapabilityState(params: {
  state: SpeechReadinessSnapshot["dictation"];
  reason: string;
}): ServerCapabilityState {
  const { state, reason } = params;
  return {
    enabled: state.enabled,
    reason,
  };
}

function resolveCapabilityReason(params: {
  state: SpeechReadinessSnapshot["dictation"];
  readiness: SpeechReadinessSnapshot;
}): string {
  const { state, readiness } = params;
  if (state.available) {
    return "";
  }

  if (readiness.voiceFeature.reasonCode === "model_download_in_progress") {
    const baseMessage = readiness.voiceFeature.message.trim();
    if (baseMessage.includes("Try again in a few minutes")) {
      return baseMessage;
    }
    return `${baseMessage} Try again in a few minutes.`;
  }

  return state.message;
}

function buildServerCapabilities(params: {
  readiness: SpeechReadinessSnapshot | null;
  companion: ServerCapabilityState;
}): ServerCapabilities {
  const readiness = params.readiness;
  if (!readiness) {
    return { companion: params.companion };
  }
  return {
    companion: params.companion,
    voice: {
      dictation: toServerCapabilityState({
        state: readiness.dictation,
        reason: resolveCapabilityReason({
          state: readiness.dictation,
          readiness,
        }),
      }),
      voice: toServerCapabilityState({
        state: readiness.realtimeVoice,
        reason: resolveCapabilityReason({
          state: readiness.realtimeVoice,
          readiness,
        }),
      }),
    },
  };
}

function areServerCapabilitiesEqual(
  current: ServerCapabilities | undefined,
  next: ServerCapabilities | undefined,
): boolean {
  return JSON.stringify(current ?? null) === JSON.stringify(next ?? null);
}

function bufferFromWsData(data: Buffer | ArrayBuffer | Buffer[] | string): Buffer {
  if (typeof data === "string") return Buffer.from(data, "utf8");
  if (Array.isArray(data)) {
    return Buffer.concat(
      data.map((item) => (Buffer.isBuffer(item) ? item : Buffer.from(item as ArrayBuffer))),
    );
  }
  if (Buffer.isBuffer(data)) return data;
  return Buffer.from(data);
}

function getBrowserHostCapability(
  capabilities: Record<string, unknown> | null,
): BrowserAutomationHostCapability | null {
  const parsed = BrowserAutomationHostCapabilitySchema.safeParse(
    capabilities?.[CLIENT_CAPS.browserHost],
  );
  return parsed.success ? parsed.data : null;
}

export interface WebSocketLike {
  readyState: number;
  bufferedAmount?: number;
  send: (
    data: string | Uint8Array | ArrayBuffer,
    callback?: (error?: Error) => void,
  ) => void | Promise<void>;
  close: (code?: number, reason?: string) => void;
  terminate?: () => void;
  on: (event: "message" | "close" | "error", listener: (...args: unknown[]) => void) => void;
  once: (event: "close" | "error", listener: (...args: unknown[]) => void) => void;
}

interface SessionConnectionBase {
  session: Session;
  principalId: string;
  credentialId: string | null;
  sessionKey: string;
  clientId: string;
  appVersion: string | null;
  clientCapabilities: Record<string, unknown> | null;
  connectionLogger: pino.Logger;
  sockets: Set<WebSocketLike>;
}

interface ReconnectableSessionConnection extends SessionConnectionBase {
  lifecycle: "reconnectable";
  externalDisconnectCleanupTimeout: ReturnType<typeof setTimeout> | null;
}

type SessionConnection = ReconnectableSessionConnection;

interface BrowserToolsRegistration {
  capabilitySignature: string;
  unregister: () => void;
}

interface SocketSessionOptions {
  device: CallerDevice | null;
  deviceName: string | null;
  clientType: string | null;
  platform?: string | null;
  senderPrincipal?: { id: string; label?: string | null } | null;
  bridgeTrusted?: boolean;
  clientId: string;
  appVersion: string | null;
  clientCapabilities: Record<string, unknown> | null;
  permissions: readonly DaemonPermission[];
  role: DeviceRole;
  localityTrusted: boolean;
  connectionLogger: pino.Logger;
  onMessage: (message: SessionOutboundMessage) => void;
  onMessageToSource?: (source: object, message: SessionOutboundMessage) => void;
  onBinaryMessage?: (frame: Uint8Array) => void;
  onBinaryMessageToSource?: (source: object, frame: Uint8Array) => Promise<void>;
  getTransportBufferedAmount?: () => number | null;
  onLifecycleIntent?: (intent: SessionLifecycleIntent) => void;
  hubExecutionAgents?: HubExecutionAgents;
  hubRelationships?: HubRelationshipManagement;
}

interface ClosePhysicalSocketParams {
  ws: WebSocketLike;
  logMessage: string;
  logFields?: Record<string, unknown>;
  /** Sent as a close frame so the client can tell the user why it was cut off. */
  closeCode?: number;
  closeReason?: string;
}

const SLOW_REQUEST_THRESHOLD_MS = 500;
const EXTERNAL_SESSION_DISCONNECT_GRACE_MS = 90_000;
const HELLO_TIMEOUT_MS = 15_000;
const WS_CLOSE_HELLO_TIMEOUT = 4001;
const WS_CLOSE_INVALID_HELLO = 4002;
const WS_CLOSE_INCOMPATIBLE_PROTOCOL = 4003;
const WS_CLOSE_SERVER_SHUTDOWN = 1001;
const WS_PROTOCOL_VERSION = 1;
const WS_RUNTIME_METRICS_FLUSH_MS = 30_000;
const OWNER_SESSION_ADMISSION: SessionAdmission = {
  principalId: "owner",
  permissions: OWNER_PERMISSIONS,
};

export class MissingDaemonVersionError extends Error {
  constructor() {
    super("VoiceAssistantWebSocketServer requires a non-empty daemonVersion.");
    this.name = "MissingDaemonVersionError";
  }
}

interface RequiredWebSocketServices {
  checkoutDiffManager: CheckoutDiffManager;
}

function requireWebSocketServices(params: {
  checkoutDiffManager?: CheckoutDiffManager;
}): RequiredWebSocketServices {
  const { checkoutDiffManager } = params;
  if (!checkoutDiffManager) {
    throw new Error("VoiceAssistantWebSocketServer requires a checkout diff manager.");
  }
  return { checkoutDiffManager };
}

/**
 * WebSocket server that only accepts sockets + parses/forwards messages to the session layer.
 */
/**
 * Resolving the Companion's capability needs an async probe for the Claude Code
 * CLI, so bootstrap does it once and the runtime carries the answer. A daemon
 * built without a Companion runtime has no Companion to advertise.
 */
/** The paired device a session authenticated as, shaped for server_info. */
function serverInfoDevice(
  session: Session,
): { device: { id: string; name: string; role: DeviceRole } } | Record<string, never> {
  const device = session.getDevice();
  if (!device) return {};
  return { device: { id: device.id, name: device.name, role: device.role } };
}

/** How this connection's own messages are stamped (sender.principalId / clientKey). */
function serverInfoSender(session: Session): {
  callerPrincipalId?: string;
  callerClientKey: string;
} {
  const principalId = session.getSenderPrincipalId();
  return {
    ...(principalId ? { callerPrincipalId: principalId } : {}),
    callerClientKey: session.clientKey(),
  };
}

function toCompanionCapability(
  companion: CompanionRuntime | CompanionGate | undefined,
): ServerCapabilityState {
  return (
    companion?.capability ?? {
      enabled: false,
      reason: COMPANION_DISABLED_MESSAGE,
    }
  );
}

export class VoiceAssistantWebSocketServer {
  private readonly logger: pino.Logger;
  private readonly wss: WebSocketServer;
  private readonly pendingConnections: Map<WebSocketLike, PendingConnection> = new Map();
  private readonly sessions: Map<WebSocketLike, SessionConnection> = new Map();
  private readonly frontConnections: Map<string, WebSocketLike> = new Map();
  private readonly socketIdentities: Map<WebSocketLike, WebSocketConnectionIdentity> = new Map();
  private readonly externalSessionsByKey: Map<string, ReconnectableSessionConnection> = new Map();
  private readonly serverId: string;
  private readonly daemonVersion: string;
  private readonly daemonRuntimeConfig: DaemonRuntimeConfig | undefined;
  private readonly agentManager: AgentManager;
  private readonly agentStorage: AgentStorage;
  private readonly projectRegistry: ProjectRegistry;
  private readonly workspaceRegistry: WorkspaceRegistry;
  private readonly workspaceLabelService: WorkspaceLabelService | null;
  private pluginService: PluginService | null = null;
  private unsubscribePluginEvents: (() => void) | null = null;
  private projectTodoService: ProjectTodoService | null = null;
  private readonly ciRunWatcher: CiRunWatcher;
  private unsubscribeCiRunPokes: (() => void) | null = null;
  private readonly checkoutDiffManager: CheckoutDiffManager;
  private readonly github: ForgeService;
  private readonly workspaceGitService: WorkspaceGitService;
  private readonly workspaceAutoName: WorkspaceAutoName;
  private readonly downloadTokenStore: DownloadTokenStore;
  private readonly froggHome: string;
  private readonly worktreesRoot: string | undefined;
  private readonly daemonConfigStore: DaemonConfigStore;
  private readonly pushNotifications: PushNotifications;
  private readonly pushNotificationSender: PushNotificationSender;
  private readonly nativePush: NativePushOutbox | null;
  private readonly spokenAlerts: SpokenAlertService | null;
  private readonly companion: CompanionRuntime | undefined;
  private readonly mcpBaseUrl: string | null;
  private speech!: SpeechService | null;
  private terminalManager!: TerminalManager | null;
  private serviceProxy!: ServiceProxySubsystem | null;
  private scriptRuntimeStore!: WorkspaceScriptRuntimeStore | null;
  private getDaemonTcpPort!: (() => number | null) | null;
  private getWorkspaceServiceBindHost!: (() => string | null) | null;
  private serviceProxyPublicBaseUrl!: string | null;
  private resolveScriptHealth!: ((hostname: string) => ScriptHealthState | null) | null;
  private dictation!: {
    finalTimeoutMs?: number;
  } | null;
  private readonly voiceSpeakHandlers = new Map<string, VoiceSpeakHandler>();
  private readonly voiceCallerContexts = new Map<string, VoiceCallerContext>();
  private readonly workspaceSetupSnapshots = new Map<string, WorkspaceSetupSnapshot>();
  private readonly workspaceSetupRuntime: WorkspaceSetupRuntime;
  private readonly providerSnapshotManager: ProviderSnapshotManager;
  private onLifecycleIntent!: ((intent: SessionLifecycleIntent) => void) | null;
  private onBranchChanged!:
    | ((workspaceId: string, oldBranch: string | null, newBranch: string | null) => void)
    | null;
  private serverCapabilities: ServerCapabilities | undefined;
  private companionCapability: ServerCapabilityState;
  private readonly runtimeMetrics = new WebSocketRuntimeMetricsWindow();
  private lastRuntimeMetricsSnapshot: WebSocketRuntimeDiagnosticPayload | null = null;
  private runtimeMetricsInterval: ReturnType<typeof setInterval> | null = null;
  private applicationSocketLeaseInterval: ReturnType<typeof setInterval> | null = null;
  private readonly applicationSocketLease = new ApplicationSocketLease<WebSocketLike>();
  private eventLoopDelayMonitor: ReturnType<typeof monitorEventLoopDelay> | null = null;
  private unsubscribeSpeechReadiness: (() => void) | null = null;
  private unsubscribeDaemonConfigChange: (() => void) | null = null;
  private readonly providerUsageService: ProviderUsageService;
  private readonly providerUpdateService: ProviderUpdateService;
  private readonly providerUpdatePreferences: ProviderUpdatePreferencesStore;
  private readonly providerAutoUpdater: ProviderAutoUpdater;
  private unsubscribeTerminalActivity: (() => void) | null = null;
  private readonly browserToolsBroker: BrowserToolsBroker | null;
  private readonly hubRelationships: HubRelationshipManagement | null;
  private readonly auth: DaemonAuthConfig | undefined;
  private deviceAccess: DeviceAccessService | null = null;
  private presence: PresenceService | null = null;
  private deviceRoleStore: DeviceRoleStore | null = null;
  private readonly browserToolsRegistrations = new Map<string, BrowserToolsRegistration>();
  private connectionLifecycle: "starting" | "accepting" | "stopping" = "accepting";
  private readonly advertiseDaemonStatusRpc: boolean;

  /** Unique authenticated client sessions currently backed by a live socket. */
  getConnectedClientCount(): number {
    return new Set(this.sessions.values()).size;
  }
  private readonly advertiseRelayConfig: boolean;
  private readonly directorySync = new DirectorySyncService();

  constructor(
    server: HTTPServer,
    logger: pino.Logger,
    serverId: string,
    agentManager: AgentManager,
    agentStorage: AgentStorage,
    downloadTokenStore: DownloadTokenStore,
    froggHome: string,
    daemonConfigStore: DaemonConfigStore,
    mcpBaseUrl: string | null,
    wsConfig: WebSocketServerConfig,
    workspaceAutoName: WorkspaceAutoName,
    auth?: DaemonAuthConfig,
    speech?: SpeechService | null,
    terminalManager?: TerminalManager | null,
    dictation?: {
      finalTimeoutMs?: number;
    },
    daemonVersion?: string,
    onLifecycleIntent?: (intent: SessionLifecycleIntent) => void,
    projectRegistry?: ProjectRegistry,
    workspaceRegistry?: WorkspaceRegistry,
    checkoutDiffManager?: CheckoutDiffManager,
    serviceProxy?: ServiceProxySubsystem | null,
    scriptRuntimeStore?: WorkspaceScriptRuntimeStore | null,
    onBranchChanged?: (
      workspaceId: string,
      oldBranch: string | null,
      newBranch: string | null,
    ) => void,
    getDaemonTcpPort?: () => number | null,
    getWorkspaceServiceBindHost?: () => string | null,
    resolveScriptHealth?: (hostname: string) => ScriptHealthState | null,
    workspaceGitService?: WorkspaceGitService,
    github?: ForgeService,
    pushNotificationSender?: PushNotificationSender,
    providerSnapshotManager?: ProviderSnapshotManager,
    daemonRuntimeConfig?: DaemonRuntimeConfig,
    serviceProxyPublicBaseUrl?: string | null,
    browserToolsBroker?: BrowserToolsBroker | null,
    hubRelationships?: HubRelationshipManagement | null,
    workspaceSetupRuntime: WorkspaceSetupRuntime = new WorkspaceSetupRuntime(),
    workspaceLabelService?: WorkspaceLabelService,
    spokenAlerts?: SpokenAlertService | null,
    companion?: CompanionRuntime | CompanionGate,
  ) {
    this.logger = logger.child({ module: "websocket-server" });
    this.spokenAlerts = spokenAlerts ?? null;
    this.companion = isCompanionGate(companion) ? undefined : companion;
    this.workspaceSetupRuntime = workspaceSetupRuntime;
    this.advertiseDaemonStatusRpc = wsConfig.daemonStatusRpc !== false;
    this.advertiseRelayConfig = wsConfig.relayConfig !== false;
    this.connectionLifecycle = wsConfig.startPaused === true ? "starting" : "accepting";
    this.serverId = serverId;
    if (typeof daemonVersion !== "string" || daemonVersion.trim().length === 0) {
      throw new MissingDaemonVersionError();
    }
    this.daemonVersion = daemonVersion.trim();
    this.daemonRuntimeConfig = daemonRuntimeConfig;
    this.browserToolsBroker = browserToolsBroker ?? null;
    this.hubRelationships = hubRelationships ?? null;
    this.agentManager = agentManager;
    this.agentStorage = agentStorage;
    this.projectRegistry = projectRegistry ?? createNoopProjectRegistry();
    this.workspaceRegistry = workspaceRegistry ?? createNoopWorkspaceRegistry();
    this.workspaceLabelService = workspaceLabelService ?? null;
    const requiredServices = requireWebSocketServices({
      checkoutDiffManager,
    });
    this.checkoutDiffManager = requiredServices.checkoutDiffManager;
    this.github = github ?? createGitHubService();
    this.workspaceGitService = workspaceGitService ?? createFallbackWorkspaceGitService();
    this.ciRunWatcher = this.createCiRunWatcher();
    this.workspaceAutoName = workspaceAutoName;
    this.downloadTokenStore = downloadTokenStore;
    this.froggHome = froggHome;
    this.worktreesRoot = daemonRuntimeConfig?.worktreesRoot;
    this.daemonConfigStore = daemonConfigStore;
    this.mcpBaseUrl = mcpBaseUrl;
    this.assignOptionalServices({
      speech,
      terminalManager,
      dictation,
      onLifecycleIntent,
      serviceProxy,
      scriptRuntimeStore,
      onBranchChanged,
      getDaemonTcpPort,
      getWorkspaceServiceBindHost,
      serviceProxyPublicBaseUrl,
      resolveScriptHealth,
    });
    if (!providerSnapshotManager) {
      throw new Error("providerSnapshotManager is required");
    }
    this.providerSnapshotManager = providerSnapshotManager;
    this.companionCapability = toCompanionCapability(companion);
    this.bindCompanionCapability(companion);
    this.serverCapabilities = buildServerCapabilities({
      readiness: this.speech?.getReadiness() ?? null,
      companion: this.companionCapability,
    });
    this.unsubscribeSpeechReadiness =
      this.speech?.onReadinessChange((snapshot) => {
        this.publishSpeechReadiness(snapshot);
      }) ?? null;
    const unsubscribeProviderConfig = attachMutableProviderConfigOwner({
      store: this.daemonConfigStore,
      providerSnapshotManager: this.providerSnapshotManager,
      updateProviderRegistry: (state) => this.agentManager.updateProviderRegistry(state),
    });
    const unsubscribeChange = this.daemonConfigStore.onChange((config) => {
      this.broadcastDaemonConfigChanged(config);
    });
    this.unsubscribeDaemonConfigChange = () => {
      unsubscribeProviderConfig();
      unsubscribeChange();
    };

    const pushLogger = this.logger.child({ module: "push" });
    this.pushNotifications = createPushNotifications({
      logger: pushLogger,
      filePath: join(froggHome, "push-tokens.json"),
    });
    this.nativePush = wsConfig.nativePush ?? null;
    const nativePush = this.nativePush;
    this.pushNotificationSender =
      pushNotificationSender ??
      (nativePush ? { send: (payload) => nativePush.deliver(payload) } : this.pushNotifications);

    this.agentManager.setAgentAttentionCallback((params) => {
      void this.broadcastAgentAttention(params).catch((err) => {
        this.logger.warn({ err, agentId: params.agentId }, "Failed to broadcast agent attention");
      });
    });

    this.providerUsageService = new ProviderUsageService({
      logger: this.logger,
    });

    this.providerUpdateService = new ProviderUpdateService({
      logger: this.logger,
    });
    this.providerUpdatePreferences = new ProviderUpdatePreferencesStore(this.froggHome);
    this.providerAutoUpdater = new ProviderAutoUpdater({
      logger: this.logger,
      service: this.providerUpdateService,
      getConfig: () => this.providerUpdatePreferences.read(),
    });
    this.providerAutoUpdater.start();

    this.auth = auth;
    this.wss = this.createWebSocketServer(server, wsConfig, auth);
    this.startRuntimeMetricsInterval();
    this.startApplicationSocketLeaseInterval();

    this.logger.info("WebSocket server initialized on /ws");
  }

  private assignOptionalServices(params: {
    speech: SpeechService | null | undefined;
    terminalManager: TerminalManager | null | undefined;
    dictation: { finalTimeoutMs?: number } | undefined;
    onLifecycleIntent: ((intent: SessionLifecycleIntent) => void) | undefined;
    serviceProxy: ServiceProxySubsystem | null | undefined;
    scriptRuntimeStore: WorkspaceScriptRuntimeStore | null | undefined;
    onBranchChanged:
      | ((workspaceId: string, oldBranch: string | null, newBranch: string | null) => void)
      | undefined;
    getDaemonTcpPort: (() => number | null) | undefined;
    getWorkspaceServiceBindHost: (() => string | null) | undefined;
    serviceProxyPublicBaseUrl: string | null | undefined;
    resolveScriptHealth: ((hostname: string) => ScriptHealthState | null) | undefined;
  }): void {
    this.speech = params.speech ?? null;
    this.terminalManager = params.terminalManager ?? null;
    if (this.terminalManager) {
      this.unsubscribeTerminalActivity = this.terminalManager.subscribeTerminalActivity((event) => {
        const reason = resolveTerminalAttentionReason({
          attentionReason: event.activity?.attentionReason,
          previousState: event.previous?.state ?? null,
          state: event.activity?.state ?? null,
        });
        if (!reason) {
          return;
        }
        void this.broadcastTerminalAttention({
          terminalId: event.terminalId,
          cwd: event.cwd,
          ...(event.workspaceId ? { workspaceId: event.workspaceId } : {}),
          terminalName: event.name,
          reason,
        }).catch((err) => {
          this.logger.warn(
            { err, terminalId: event.terminalId },
            "Failed to broadcast terminal attention",
          );
        });
      });
    }
    this.dictation = params.dictation ?? null;
    this.onLifecycleIntent = params.onLifecycleIntent ?? null;
    this.serviceProxy = params.serviceProxy ?? null;
    this.scriptRuntimeStore = params.scriptRuntimeStore ?? null;
    this.onBranchChanged = params.onBranchChanged ?? null;
    this.getDaemonTcpPort = params.getDaemonTcpPort ?? null;
    this.getWorkspaceServiceBindHost = params.getWorkspaceServiceBindHost ?? null;
    this.serviceProxyPublicBaseUrl = params.serviceProxyPublicBaseUrl ?? null;
    this.resolveScriptHealth = params.resolveScriptHealth ?? null;
  }

  private createWebSocketServer(
    server: HTTPServer,
    wsConfig: WebSocketServerConfig,
    auth: DaemonAuthConfig | undefined,
  ): WebSocketServer {
    const wss = new WebSocketServer({
      server,
      path: "/ws",
      handleProtocols: (protocols, request) =>
        selectWebSocketProtocol(protocols, requestNeedsBearer(auth, request)),
      verifyClient: ({ req }, callback) => {
        this.verifyWsUpgrade(
          req,
          wsConfig.getAllowedOrigins?.() ?? wsConfig.allowedOrigins ?? new Set(),
          wsConfig.getHostnames?.() ?? wsConfig.hostnames,
          wsConfig.hostnameCheckOptions ?? {},
          callback,
          wsConfig.isTrustedOrigin,
        );
      },
    });
    wss.on("connection", (ws, request) => {
      void this.attachAuthenticatedSocket(ws, request, auth);
    });
    return wss;
  }

  private startRuntimeMetricsInterval(): void {
    this.eventLoopDelayMonitor = monitorEventLoopDelay({ resolution: 10 });
    this.eventLoopDelayMonitor.enable();
    const runtimeMetricsInterval = setInterval(() => {
      this.flushRuntimeMetrics();
    }, WS_RUNTIME_METRICS_FLUSH_MS);
    this.runtimeMetricsInterval = runtimeMetricsInterval;
    (runtimeMetricsInterval as unknown as { unref?: () => void }).unref?.();
  }

  private startApplicationSocketLeaseInterval(): void {
    const interval = setInterval(() => {
      for (const ws of this.applicationSocketLease.listExpired()) {
        this.closePhysicalSocket({
          ws,
          logMessage: "Closing physical WebSocket with expired application lease",
        });
      }
    }, APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS);
    this.applicationSocketLeaseInterval = interval;
    (interval as unknown as { unref?: () => void }).unref?.();
  }

  // Main-loop stall visibility: terminal frames and agent traffic share one event
  // loop, so delay percentiles here are the ground truth for "the daemon is busy".
  private snapshotEventLoopDelay(): {
    p50Ms: number;
    p99Ms: number;
    maxMs: number;
  } | null {
    const monitor = this.eventLoopDelayMonitor;
    if (!monitor) {
      return null;
    }
    const toMs = (nanoseconds: number): number => Math.round(nanoseconds / 1e5) / 10;
    const snapshot = {
      p50Ms: toMs(monitor.percentile(50)),
      p99Ms: toMs(monitor.percentile(99)),
      maxMs: toMs(monitor.max),
    };
    monitor.reset();
    return snapshot;
  }

  private verifyWsUpgrade(
    req: IncomingMessage,
    allowedOrigins: Set<string>,
    hostnames: HostnamesConfig | undefined,
    hostnameCheckOptions: HostnameCheckOptions,
    callback: (res: boolean, code?: number, message?: string) => void,
    isTrustedOrigin?: (origin: string, requestHost: string | null) => boolean,
  ): void {
    if (this.connectionLifecycle !== "accepting") {
      callback(false, 503, "Server not ready");
      return;
    }

    const requestMetadata = extractSocketRequestMetadata(req);
    const origin = requestMetadata.origin;
    const requestHost = requestMetadata.host ?? null;
    if (requestHost && !isHostnameAllowed(requestHost, hostnames, hostnameCheckOptions)) {
      this.incrementRuntimeCounter("hostRejected");
      this.logger.warn(
        { ...requestMetadata, host: requestHost },
        "Rejected connection from disallowed host",
      );
      callback(false, 403, "Host not allowed");
      return;
    }
    const sameOrigin = isWebSocketSameOrigin(origin, requestHost);

    if (
      !origin ||
      allowedOrigins.has("*") ||
      allowedOrigins.has(origin) ||
      sameOrigin ||
      isTrustedOrigin?.(origin, requestHost) === true
    ) {
      callback(true);
    } else {
      this.incrementRuntimeCounter("originRejected");
      this.logger.warn({ ...requestMetadata, origin }, "Rejected connection from origin");
      callback(false, 403, "Origin not allowed");
    }
  }

  private async attachAuthenticatedSocket(
    ws: WebSocket,
    request: IncomingMessage,
    auth: DaemonAuthConfig | undefined,
  ): Promise<void> {
    const protocol = extractWsBearerProtocol(request.headers["sec-websocket-protocol"]);
    const token = extractWsBearerToken(protocol);
    // A relay session the Rust front decrypted: attach it like Node's own relay transport.
    const relayConnectionId = resolveFrontRelayConnection(auth, request);
    if (relayConnectionId) {
      this.registerFrontConnection(ws, request.headers[FRONT_CONN_HEADER]);
      await this.attachExternalSocket(ws, {
        transport: "relay",
        externalSessionKey: `session:${relayConnectionId}`,
        relayConnectionId,
      });
      return;
    }
    // A Hub session the Rust front opened (native agents): attach it as the Hub's socket.
    const frontHub = resolveFrontHubConnection(auth, request);
    if (frontHub) {
      this.registerFrontConnection(ws, request.headers[FRONT_CONN_HEADER]);
      await this.attachExternalSocket(
        ws,
        { transport: "hub", hubDaemonId: frontHub.daemonId },
        {
          principalId: frontHub.principalId,
          permissions: frontHub.permissions,
          hubExecutionAgents: FRONT_OWNED_HUB_EXECUTIONS,
        },
        frontHub.legacy ? frontHubHello(frontHub.daemonId) : undefined,
      );
      return;
    }
    // Behind the Rust front, its check is the only one (front-channel.ts).
    const frontDecision = resolveFrontDecision(auth, request, token);
    const decision = frontDecision ?? authorizeBearerSync(auth, request, token);
    if (frontDecision?.ok) {
      this.registerFrontConnection(ws, request.headers[FRONT_CONN_HEADER]);
    }
    if (!decision.ok) {
      const requestMetadata = extractSocketRequestMetadata(request);
      const reason = describeAuthCloseReason(decision.reason);
      this.logger.warn(
        {
          ...requestMetadata,
          hasToken: token !== null,
          reason: decision.reason,
        },
        "Rejected WebSocket connection without valid daemon credentials",
      );
      ws.close(WS_CLOSE_DAEMON_AUTH_FAILED, reason);
      return;
    }

    await this.attachSocket(
      ws,
      request,
      undefined,
      admissionForPrincipal(decision.principal, "direct"),
    );
  }

  /**
   * The front names each socket it dials (`x-frogg-front-conn`), so it can later
   * run a request in that socket's session and take the reply itself
   * (`answerFrontRequest`). Only sockets the front's secret admitted are named.
   */
  private registerFrontConnection(ws: WebSocketLike, header: unknown): void {
    if (typeof header !== "string" || header.length < 16 || header.length > 128) return;
    this.frontConnections.set(header, ws);
    ws.on("close", () => {
      if (this.frontConnections.get(header) === ws) this.frontConnections.delete(header);
    });
  }

  /**
   * Runs one session request for the front in the session of the socket it named,
   * with that session's role, client capabilities and client id, and returns the
   * replies instead of sending them on the socket. Null when there is no such
   * session (not dialled, or hello not finished), so the front forwards instead.
   */
  public async answerFrontRequest(
    conn: string,
    message: SessionInboundMessage,
  ): Promise<SessionOutboundMessage[] | null> {
    const ws = this.frontConnections.get(conn);
    const connection = ws ? this.sessions.get(ws) : undefined;
    if (!ws || !connection) return null;
    this.recordInboundSessionRequestType(message.type);
    return connection.session.answerCaptured(message, ws);
  }

  /**
   * The session that serves a native agent's workspace work for the front: the
   * named front socket's, else any (workspace provisioning does not depend on
   * which client asked).
   */
  public frontWorkspaceSession(conn: string | undefined): Session | null {
    const ws = conn ? this.frontConnections.get(conn) : undefined;
    const named = ws ? this.sessions.get(ws) : undefined;
    if (named) return named.session;
    const first = this.sessions.values().next();
    return first.done ? null : first.value.session;
  }

  public broadcast(message: WSOutboundMessage): void {
    if (message.type === "session") {
      for (const connection of new Set(this.sessions.values())) {
        connection.session.publish(message.message);
      }
      return;
    }
    this.sendMessageToSockets(this.sessions.keys(), message);
  }

  public listSessions(): Session[] {
    return Array.from(
      new Set(
        [...this.sessions.values(), ...this.externalSessionsByKey.values()].map(
          (connection) => connection.session,
        ),
      ),
    );
  }

  public publishProjectUpdate(update: ProjectUpdate): void {
    for (const session of this.listSessions()) {
      void session
        .emitProjectUpdate(update)
        .catch((error) => this.logger.warn({ err: error }, "Failed to publish project update"));
    }
  }

  private bindCompanionCapability(companion: CompanionRuntime | CompanionGate | undefined): void {
    if (companion)
      companion.onCapabilityChange = () => {
        this.companionCapability = toCompanionCapability(companion);
        this.publishSpeechReadiness(this.speech?.getReadiness() ?? null);
      };
  }

  public publishSpeechReadiness(readiness: SpeechReadinessSnapshot | null): void {
    this.updateServerCapabilities(
      buildServerCapabilities({
        readiness,
        companion: this.companionCapability,
      }),
    );
  }

  /**
   * Bootstrap hands these over once the device store exists; the daemon only
   * advertises `deviceAccess` / `sessionPresence` while it actually has them.
   */
  /** Plugin system; advertises `features.plugins` and relays plugin push events to every session. */
  public setPluginService(service: PluginService | null): void {
    this.unsubscribePluginEvents?.();
    this.pluginService = service;
    this.unsubscribePluginEvents =
      service?.onEvent((message) => this.broadcast({ type: "session", message })) ?? null;
    for (const connection of this.allConnections()) {
      this.sendToConnection(connection, this.createServerInfoMessage(connection.session));
    }
  }

  private pluginFeatureFlags(): { plugins?: true; pluginPolicy?: true; pluginLogs?: true } {
    return this.pluginService?.enabled
      ? { plugins: true, pluginPolicy: true, pluginLogs: true }
      : {};
  }

  public setDeviceAccessServices(services: {
    deviceAccess?: DeviceAccessService | null;
    presence?: PresenceService | null;
  }): void {
    this.deviceAccess = services.deviceAccess ?? null;
    this.presence = services.presence ?? null;
    for (const connection of this.allConnections()) {
      this.sendToConnection(connection, this.createServerInfoMessage(connection.session));
    }
  }

  private allConnections(): Set<SessionConnection> {
    return new Set([...this.sessions.values(), ...this.externalSessionsByKey.values()]);
  }

  /** Credentials that currently have at least one live session. */
  public listConnectedDeviceIds(): string[] {
    const ids = new Set<string>();
    for (const connection of this.allConnections()) {
      const deviceId = connection.session.getDeviceId();
      if (deviceId) ids.add(deviceId);
    }
    return [...ids];
  }

  /** Closes every session a revoked device credential is still holding open. */
  public dropDeviceSessions(credentialId: string): void {
    for (const connection of this.allConnections()) {
      if (connection.session.getDeviceId() !== credentialId) continue;
      this.closeSessionConnection(connection, "Device access revoked");
    }
    for (const [ws, pending] of this.pendingConnections) {
      if (pending.admission.device?.id !== credentialId) continue;
      this.closePhysicalSocket({
        ws,
        closeCode: WS_CLOSE_DAEMON_AUTH_FAILED,
        closeReason: "Device access revoked",
        logMessage: "Closing pending connection for a revoked device",
      });
    }
  }

  /**
   * Closes every session that only got in because the LAN was trusted. Used
   * when trust is withdrawn, so withdrawing it takes effect at once rather than
   * at the next reconnect.
   */
  public dropCredentiallessSessions(): void {
    // Connections still inside the hello handshake hold no Session yet, but
    // they were admitted under the trust that is being withdrawn.
    for (const [ws, pending] of Array.from(this.pendingConnections.entries())) {
      if (pending.admission.device) continue;
      const peer = pending.identity.peer;
      if (peer === "loopback" || peer === "local_ipc") continue;
      this.clearPendingConnection(ws);
      this.closePhysicalSocket({
        ws,
        closeCode: WS_CLOSE_DAEMON_AUTH_FAILED,
        closeReason: "The LAN is no longer trusted",
        logMessage: "Closing pending connection without a device credential",
      });
    }
    for (const connection of this.allConnections()) {
      if (connection.session.getDeviceId() !== null) continue;
      if (this.isLoopbackConnection(connection)) continue;
      this.closeSessionConnection(connection, "The LAN is no longer trusted");
    }
  }

  /** True when every socket behind the session came from this machine. */
  private isLoopbackConnection(connection: SessionConnection): boolean {
    for (const ws of connection.sockets) {
      const peer = this.socketIdentities.get(ws)?.peer;
      if (peer !== "loopback" && peer !== "local_ipc") return false;
    }
    return connection.sockets.size > 0;
  }

  private closeSessionConnection(connection: SessionConnection, reason: string): void {
    for (const ws of connection.sockets) {
      this.closePhysicalSocket({
        ws,
        closeCode: WS_CLOSE_DAEMON_AUTH_FAILED,
        closeReason: reason,
        logMessage: "Closing session connection",
      });
    }
  }

  public updateServerCapabilities(capabilities: ServerCapabilities | null | undefined): void {
    const next = capabilities ? { ...capabilities } : undefined;
    if (next && this.companion) {
      const model = this.companion.modelConfig;
      next.companionDetails = {
        protocolVersion: 2,
        conversationControls: true,
        backend: model.status === "available" ? model.backend : null,
        model: model.status === "available" ? model.model : null,
        localSpeechReady: this.speech?.getReadiness().realtimeVoice.available === true,
        nativeVoicePreview: this.companion.nativeVoicePreview === true,
      };
    }
    if (areServerCapabilitiesEqual(this.serverCapabilities, next)) {
      return;
    }
    this.serverCapabilities = next;
    this.broadcastCapabilitiesUpdate();
  }

  public async attachExternalSocket(
    ws: WebSocketLike,
    metadata?: ExternalSocketMetadata,
    admission: SessionAdmission = OWNER_SESSION_ADMISSION,
    initialHello?: WSHelloMessage,
  ): Promise<void> {
    if (metadata?.transport === "relay") {
      this.incrementRuntimeCounter("relayExternalSocketAttached");
    }
    // The transport decides the role when the caller brought no device credential.
    const transport: SessionTransport = metadata?.transport === "hub" ? "hub" : "relay";
    await this.attachSocket(ws, undefined, metadata, { transport, ...admission }, initialHello);
  }

  public updatePrincipalPermissions(
    principalId: string,
    permissions: readonly DaemonPermission[],
  ): void {
    for (const pending of this.pendingConnections.values()) {
      if (pending.admission.principalId === principalId) {
        pending.admission = { ...pending.admission, permissions };
      }
    }
    for (const connection of new Set(this.externalSessionsByKey.values())) {
      if (connection.principalId === principalId) {
        connection.session.setPermissions(permissions);
        this.syncBrowserToolsClientRegistration(connection);
      }
    }
  }

  /** Wire the persisted credential-role store; enables auth.device.set_role. */
  /**
   * One CI run watcher for the daemon, scoped per checkout. A push or a new HEAD changes the
   * checkout's branch/upstream/ahead facts, which repolls a watched checkout straight away
   * instead of waiting out the idle backoff.
   */
  private createCiRunWatcher(): CiRunWatcher {
    const watcher = new CiRunWatcher({
      resolveScope: createGitHubCiScopeResolver({
        resolveForge: (cwd) => this.workspaceGitService.resolveForge(cwd),
      }),
      logger: this.logger.child({ module: "ci-run-watcher" }),
    });
    const signatures = new Map<string, string>();
    const subscription = this.workspaceGitService.onSnapshotUpdated((snapshot) => {
      const git = snapshot.git;
      const signature = [
        git.currentBranch,
        git.upstreamRef,
        git.aheadOfOrigin,
        git.aheadBehind?.ahead,
        git.aheadBehind?.behind,
      ].join("|");
      const previous = signatures.get(snapshot.cwd);
      signatures.set(snapshot.cwd, signature);
      if (previous !== undefined && previous !== signature) watcher.poke(snapshot.cwd);
    });
    this.unsubscribeCiRunPokes = () => subscription.unsubscribe();
    return watcher;
  }

  /** Installs the project to-do service before connections are accepted. */
  public setProjectTodoService(service: ProjectTodoService | null): void {
    this.projectTodoService = service;
  }

  public setDeviceRoleStore(store: DeviceRoleStore | null): void {
    this.deviceRoleStore = store;
    this.broadcastCapabilitiesUpdate();
  }

  /**
   * Persist a credential's role, then apply it to every live and pending
   * connection that authenticated with that credential. Returns false when the
   * credential is unknown.
   */
  public async setCredentialRole(credentialId: string, role: DeviceRole): Promise<boolean> {
    if (!this.deviceRoleStore) return false;
    if (!(await this.deviceRoleStore.setRole(credentialId, role))) return false;
    this.applyCredentialRole(credentialId, role);
    return true;
  }

  /** Apply a role change to connected sessions; the store is already updated. */
  public applyCredentialRole(credentialId: string, role: DeviceRole): void {
    for (const pending of this.pendingConnections.values()) {
      const device = pending.admission.device;
      if (device?.id === credentialId) {
        pending.admission = {
          ...pending.admission,
          role,
          device: { ...device, role },
        };
      }
    }
    const connections = new Set([
      ...this.sessions.values(),
      ...this.externalSessionsByKey.values(),
    ]);
    for (const connection of connections) {
      if (connection.credentialId !== credentialId) continue;
      connection.session.setRole(role);
      this.syncBrowserToolsClientRegistration(connection);
      this.sendToConnection(connection, this.createServerInfoMessage(connection.session));
    }
  }

  public prepareForShutdown(): void {
    this.connectionLifecycle = "stopping";
  }

  public beginAcceptingConnections(): void {
    if (this.connectionLifecycle === "starting") {
      this.connectionLifecycle = "accepting";
    }
  }

  public async close(): Promise<void> {
    this.prepareForShutdown();
    this.unsubscribeSpeechReadiness?.();
    this.unsubscribeSpeechReadiness = null;
    this.unsubscribeDaemonConfigChange?.();
    this.unsubscribeDaemonConfigChange = null;
    this.unsubscribeTerminalActivity?.();
    this.unsubscribeTerminalActivity = null;
    if (this.runtimeMetricsInterval) {
      clearInterval(this.runtimeMetricsInterval);
      this.runtimeMetricsInterval = null;
    }
    if (this.applicationSocketLeaseInterval) {
      clearInterval(this.applicationSocketLeaseInterval);
      this.applicationSocketLeaseInterval = null;
    }
    this.applicationSocketLease.clear();
    this.flushRuntimeMetrics({ final: true });
    this.eventLoopDelayMonitor?.disable();
    this.eventLoopDelayMonitor = null;

    const uniqueConnections = new Set<SessionConnection>([
      ...this.sessions.values(),
      ...this.externalSessionsByKey.values(),
    ]);

    const pendingSockets = new Set<WebSocketLike>(this.pendingConnections.keys());
    for (const pending of this.pendingConnections.values()) {
      if (pending.helloTimeout) {
        clearTimeout(pending.helloTimeout);
        pending.helloTimeout = null;
      }
    }

    const cleanupPromises: Promise<void>[] = [];
    for (const connection of uniqueConnections) {
      if (connection.lifecycle === "reconnectable" && connection.externalDisconnectCleanupTimeout) {
        clearTimeout(connection.externalDisconnectCleanupTimeout);
        connection.externalDisconnectCleanupTimeout = null;
      }

      cleanupPromises.push(Promise.resolve(connection.session.cleanup()));
      for (const ws of connection.sockets) {
        cleanupPromises.push(
          new Promise<void>((resolve) => {
            // WebSocket.CLOSED = 3
            if (ws.readyState === 3) {
              resolve();
              return;
            }
            ws.once("close", () => resolve());
            ws.close();
          }),
        );
      }
    }

    for (const ws of pendingSockets) {
      cleanupPromises.push(
        new Promise<void>((resolve) => {
          if (ws.readyState === 3) {
            resolve();
            return;
          }
          ws.once("close", () => resolve());
          ws.close();
        }),
      );
    }

    await Promise.all(cleanupPromises);
    this.providerSnapshotManager.destroy();
    this.checkoutDiffManager.dispose();
    this.unsubscribeCiRunPokes?.();
    this.ciRunWatcher.dispose();
    await this.workspaceGitService.dispose();
    this.pendingConnections.clear();
    this.sessions.clear();
    this.socketIdentities.clear();
    this.externalSessionsByKey.clear();
    for (const clientId of this.browserToolsRegistrations.keys()) {
      this.unregisterBrowserToolsClient(clientId);
    }
    this.wss.close();
  }

  private sendToClient(ws: WebSocketLike, message: WSOutboundMessage): void {
    this.sendMessageToSockets([ws], message);
  }

  private sendMessageToSockets(sockets: Iterable<WebSocketLike>, message: WSOutboundMessage): void {
    const writableSockets = [...sockets].filter((ws) => this.ensureOutboundCapacity(ws, 0));
    if (writableSockets.length === 0) {
      return;
    }

    let payload: string;
    try {
      payload = JSON.stringify(message);
    } catch (err) {
      this.logger.warn({ err }, "ws_serialize_failed");
      return;
    }

    const payloadBytes = outboundFrameByteLength(payload);
    for (const ws of writableSockets) {
      this.sendFrameToClient(ws, payload, payloadBytes, () => {
        this.runtimeMetrics.recordOutboundMessage(message, ws.bufferedAmount);
      });
    }
  }

  private sendBinaryToClient(ws: WebSocketLike, frame: Uint8Array): void {
    this.sendFrameToClient(ws, frame, outboundFrameByteLength(frame), () => {
      this.runtimeMetrics.recordOutboundBinaryFrame(ws.bufferedAmount);
    });
  }

  private async sendBinaryToClientAndWait(ws: WebSocketLike, frame: Uint8Array): Promise<void> {
    try {
      const sent = await sendBoundedPhysicalFrameAndWait({
        socket: ws,
        frame,
        onHighWater: () => this.closeAtOutboundHighWater(ws),
      });
      if (!sent) {
        throw new Error("Physical WebSocket is not open");
      }
      this.runtimeMetrics.recordOutboundBinaryFrame(ws.bufferedAmount);
    } catch (err) {
      this.logger.warn({ err }, "ws_send_failed");
      throw err;
    }
  }

  private sendFrameToClient(
    ws: WebSocketLike,
    frame: string | Uint8Array,
    frameBytes: number,
    recordSent: () => void,
  ): void {
    try {
      const sent = sendBoundedPhysicalFrame({
        socket: ws,
        frame,
        frameBytes,
        onHighWater: () => this.closeAtOutboundHighWater(ws),
      });
      if (sent) recordSent();
    } catch (err) {
      this.logger.warn({ err }, "ws_send_failed");
    }
  }

  private ensureOutboundCapacity(ws: WebSocketLike, frameBytes: number): boolean {
    if (ws.readyState !== 1) return false;
    if (physicalSocketHasCapacity(ws, frameBytes)) return true;

    this.closeAtOutboundHighWater(ws);
    return false;
  }

  private closeAtOutboundHighWater(ws: WebSocketLike): void {
    this.closePhysicalSocket({
      ws,
      logMessage: "Closing physical WebSocket at outbound high-water mark",
      logFields: {
        bufferedAmount: ws.bufferedAmount,
        maxBufferedBytes: MAX_PHYSICAL_SOCKET_BUFFERED_BYTES,
      },
    });
  }

  private closePhysicalSocket(params: ClosePhysicalSocketParams): void {
    const { ws, logMessage, logFields, closeCode, closeReason } = params;
    this.applicationSocketLease.release(ws);
    if (ws.readyState !== 1) {
      return;
    }
    const identity = this.socketIdentities.get(ws);
    this.logger.warn(
      {
        ...(identity ? toConnectionLogFields(identity) : {}),
        ...logFields,
      },
      logMessage,
    );
    try {
      if (closeCode !== undefined) {
        // A revoked or untrusted client is told why, then dropped.
        ws.close(closeCode, closeReason);
        return;
      }
      // A close frame queues behind application data, so it cannot enforce a
      // hard memory cutoff. Production transports expose terminate().
      if (ws.terminate) {
        ws.terminate();
      } else {
        ws.close();
      }
    } catch (err) {
      this.logger.warn(
        { err, ...(identity ? toConnectionLogFields(identity) : {}) },
        "ws_close_failed",
      );
    }
  }

  private sendToConnection(connection: SessionConnection, message: WSOutboundMessage): void {
    this.sendMessageToSockets(connection.sockets, message);
  }

  private sendBinaryToConnection(connection: SessionConnection, frame: Uint8Array): void {
    for (const ws of connection.sockets) {
      this.sendBinaryToClient(ws, frame);
    }
  }

  private async attachSocket(
    ws: WebSocketLike,
    request?: unknown,
    metadata?: ExternalSocketMetadata,
    admission: SessionAdmission = OWNER_SESSION_ADMISSION,
    initialHello?: WSHelloMessage,
  ): Promise<void> {
    if (this.connectionLifecycle === "stopping" || this.connectionLifecycle === "starting") {
      try {
        ws.close(WS_CLOSE_SERVER_SHUTDOWN, "Server shutting down");
      } catch {
        // ignore close errors
      }
      return;
    }

    const requestMetadata = extractSocketRequestMetadata(request);
    const identity = createWebSocketConnectionIdentity(requestMetadata, metadata);
    this.socketIdentities.set(ws, identity);
    const connectionLogger = this.logger.child(toConnectionLogFields(identity));

    const pending: PendingConnection = {
      connectionLogger,
      helloTimeout: null,
      identity,
      admission,
    };
    const timeout = setTimeout(() => {
      if (this.pendingConnections.get(ws) !== pending) {
        return;
      }
      pending.helloTimeout = null;
      this.pendingConnections.delete(ws);
      pending.connectionLogger.warn(
        { ...toConnectionLogFields(identity), timeoutMs: HELLO_TIMEOUT_MS },
        "Closing connection due to missing hello",
      );
      try {
        ws.close(WS_CLOSE_HELLO_TIMEOUT, "Hello timeout");
      } catch {
        // ignore close errors
      }
    }, HELLO_TIMEOUT_MS);
    pending.helloTimeout = timeout;
    (timeout as unknown as { unref?: () => void }).unref?.();

    this.pendingConnections.set(ws, pending);
    this.incrementRuntimeCounter("connectedAwaitingHello");
    this.bindSocketHandlers(ws);

    pending.connectionLogger.info(
      {
        ...toConnectionLogFields(identity),
        totalPendingConnections: this.pendingConnections.size,
      },
      "Client connected; awaiting hello",
    );
    if (initialHello) {
      this.handleHello({ ws, message: initialHello, pending });
    }
  }

  private createSessionConnection(params: {
    ws: WebSocketLike;
    clientId: string;
    appVersion: string | null;
    clientCapabilities: Record<string, unknown> | null;
    deviceName?: string | null;
    clientType?: string | null;
    platform?: string | null;
    connectionLogger: pino.Logger;
    admission: SessionAdmission;
    bridgeTrusted?: boolean;
  }): SessionConnection {
    const { ws, clientId, appVersion, clientCapabilities, connectionLogger, admission } = params;
    let connection: SessionConnection | null = null;

    const session = this.createSocketSession({
      clientId,
      appVersion,
      clientCapabilities,
      permissions: admission.permissions,
      device: admission.device ?? null,
      deviceName: params.deviceName ?? null,
      clientType: params.clientType ?? null,
      platform: params.platform ?? null,
      senderPrincipal: {
        id: admission.principalId,
        label: admission.principalLabel ?? null,
      },
      bridgeTrusted: params.bridgeTrusted ?? false,
      role: resolveAdmissionRole(admission),
      localityTrusted: admission.localityTrusted ?? false,
      connectionLogger,
      onMessage: (msg) => {
        if (!connection) {
          return;
        }
        this.sendToConnection(connection, wrapSessionMessage(msg));
      },
      onMessageToSource: (source, msg) => {
        if (!connection || !connection.sockets.has(source as WebSocketLike)) {
          return;
        }
        this.sendToClient(source as WebSocketLike, wrapSessionMessage(msg));
      },
      onBinaryMessage: (frame) => {
        if (!connection) {
          return;
        }
        this.sendBinaryToConnection(connection, frame);
      },
      onBinaryMessageToSource: async (source, frame) => {
        if (!connection || !connection.sockets.has(source as WebSocketLike)) {
          throw new Error("File transfer source socket is no longer attached");
        }
        await this.sendBinaryToClientAndWait(source as WebSocketLike, frame);
      },
      getTransportBufferedAmount: () => {
        if (!connection) {
          return null;
        }
        // Relay-attached sockets are a WebSocketLike that doesn't expose
        // bufferedAmount. Return null when no socket gives a signal so the
        // terminal fallback can't mistake "no signal" for "client keeping up";
        // a direct ws reports its real buffered bytes (0 when drained).
        let maxBuffered: number | null = null;
        for (const socket of connection.sockets) {
          if (typeof socket.bufferedAmount === "number") {
            maxBuffered = Math.max(maxBuffered ?? 0, socket.bufferedAmount);
          }
        }
        return maxBuffered;
      },
      onLifecycleIntent: (intent) => {
        this.onLifecycleIntent?.(intent);
      },
      hubExecutionAgents: admission.hubExecutionAgents,
      hubRelationships: this.hubRelationships ?? undefined,
    });

    const base: SessionConnectionBase = {
      session,
      principalId: admission.principalId,
      credentialId: admission.device?.id ?? null,
      sessionKey: admissionSessionKey(admission, clientId),
      clientId,
      appVersion,
      clientCapabilities,
      connectionLogger,
      sockets: new Set([ws]),
    };
    connection = {
      ...base,
      lifecycle: "reconnectable",
      externalDisconnectCleanupTimeout: null,
    };
    session.updateClientCapabilities(clientCapabilities, ws);
    return connection;
  }

  private createSocketSession(options: SocketSessionOptions): Session {
    return new Session({
      clientId: options.clientId,
      appVersion: options.appVersion,
      clientCapabilities: options.clientCapabilities,
      permissions: options.permissions,
      device: options.device,
      deviceName: options.deviceName,
      clientType: options.clientType,
      platform: options.platform,
      senderPrincipal: options.senderPrincipal,
      bridgeTrusted: options.bridgeTrusted ?? false,
      deviceAccess: this.deviceAccess,
      presence: this.presence,
      listConnections: () => this.listSessions(),
      role: options.role,
      localityTrusted: options.localityTrusted,
      isDaemonClaimed: () => this.auth?.access?.isClaimed() ?? false,
      deviceRoles: this.deviceRoleStore
        ? {
            setRole: (credentialId, role) => this.setCredentialRole(credentialId, role),
          }
        : undefined,
      onMessage: options.onMessage,
      onMessageToSource: options.onMessageToSource,
      onBinaryMessage: options.onBinaryMessage,
      onBinaryMessageToSource: options.onBinaryMessageToSource,
      getTransportBufferedAmount: options.getTransportBufferedAmount,
      onLifecycleIntent: options.onLifecycleIntent,
      logger: options.connectionLogger.child({ module: "session" }),
      onWorkspaceRecovered: async (workspace) => {
        await Promise.all(
          this.listSessions().map((activeSession) =>
            activeSession.refreshRecoveredWorkspaceForExternalMutation(workspace),
          ),
        );
      },
      downloadTokenStore: this.downloadTokenStore,
      pushNotifications: this.pushNotifications,
      spokenAlerts: this.spokenAlerts,
      froggHome: this.froggHome,
      worktreesRoot: this.worktreesRoot,
      agentManager: this.agentManager,
      agentStorage: this.agentStorage,
      projectRegistry: this.projectRegistry,
      workspaceRegistry: this.workspaceRegistry,
      workspaceLabelService: this.workspaceLabelService ?? undefined,
      pluginService: this.pluginService,
      projectTodoService: this.projectTodoService,
      ciRunWatcher: this.ciRunWatcher,
      directorySync: this.directorySync,
      checkoutDiffManager: this.checkoutDiffManager,
      github: this.github,
      workspaceGitService: this.workspaceGitService,
      workspaceAutoName: this.workspaceAutoName,
      daemonConfigStore: this.daemonConfigStore,
      mcpBaseUrl: this.mcpBaseUrl,
      stt: () => this.speech?.resolveStt() ?? null,
      sttLanguage: this.speech?.resolveSttLanguage() ?? "en",
      tts: () => this.speech?.resolveTts() ?? null,
      terminalManager: this.terminalManager,
      providerSnapshotManager: this.providerSnapshotManager,
      providerUsageService: this.providerUsageService,
      providerUpdateService: this.providerUpdateService,
      providerUpdatePreferences: this.providerUpdatePreferences,
      hubExecutionAgents: options.hubExecutionAgents,
      hubRelationships: options.hubRelationships,
      serviceProxy: this.serviceProxy ?? undefined,
      scriptRuntimeStore: this.scriptRuntimeStore ?? undefined,
      workspaceSetupSnapshots: this.workspaceSetupSnapshots,
      workspaceSetupRuntime: this.workspaceSetupRuntime,
      onBranchChanged: this.onBranchChanged ?? undefined,
      getDaemonTcpPort: this.getDaemonTcpPort ?? undefined,
      getWorkspaceServiceBindHost: this.getWorkspaceServiceBindHost ?? undefined,
      serviceProxyPublicBaseUrl: this.serviceProxyPublicBaseUrl,
      resolveScriptHealth: this.resolveScriptHealth ?? undefined,
      voice: {
        turnDetection: () => this.speech?.resolveTurnDetection() ?? null,
      },
      companion: this.companion,
      voiceBridge: {
        registerVoiceSpeakHandler: (agentId, handler) => {
          this.voiceSpeakHandlers.set(agentId, handler);
        },
        unregisterVoiceSpeakHandler: (agentId) => {
          this.voiceSpeakHandlers.delete(agentId);
        },
        registerVoiceCallerContext: (agentId, context) => {
          this.voiceCallerContexts.set(agentId, context);
        },
        unregisterVoiceCallerContext: (agentId) => {
          this.voiceCallerContexts.delete(agentId);
        },
      },
      dictation:
        this.dictation || this.speech
          ? {
              finalTimeoutMs: this.dictation?.finalTimeoutMs,
              stt: () => this.speech?.resolveDictationStt() ?? null,
              sttLanguage: this.speech?.resolveDictationSttLanguage() ?? "en",
              getSpeechReadiness: () => this.speech!.getReadiness(),
            }
          : undefined,
      serverId: this.serverId,
      daemonVersion: this.daemonVersion,
      daemonRuntimeConfig: this.daemonRuntimeConfig,
      getWebSocketRuntimeMetrics: () => this.lastRuntimeMetricsSnapshot,
    });
  }

  private clearPendingConnection(ws: WebSocketLike): PendingConnection | null {
    const pending = this.pendingConnections.get(ws);
    if (!pending) {
      return null;
    }
    if (pending.helloTimeout) {
      clearTimeout(pending.helloTimeout);
      pending.helloTimeout = null;
    }
    this.pendingConnections.delete(ws);
    return pending;
  }

  private handleHello(params: {
    ws: WebSocketLike;
    message: WSHelloMessage;
    pending: PendingConnection;
  }): void {
    // A relay socket carries no HTTP headers and no real client address, so the
    // credential travels in the hello and is checked here. Without this the
    // tunnel itself was the only thing standing between a caller and owner
    // access. Hub sockets bring their own admission from the relationship.
    if (params.pending.identity.transport === "relay" && !params.pending.admission.device) {
      void this.admitRelayHello(params);
      return;
    }
    this.handleVerifiedHello(params);
  }

  private async admitRelayHello(params: {
    ws: WebSocketLike;
    message: WSHelloMessage;
    pending: PendingConnection;
  }): Promise<void> {
    const decision = await authorizeTunnelledCredential(
      this.auth,
      params.message.auth?.token ?? null,
    );
    if (!decision.ok) {
      this.clearPendingConnection(params.ws);
      params.pending.connectionLogger.warn(
        { reason: decision.reason },
        "Rejected relay connection without valid daemon credentials",
      );
      this.closePhysicalSocket({
        ws: params.ws,
        closeCode: WS_CLOSE_DAEMON_AUTH_FAILED,
        closeReason: describeAuthCloseReason(decision.reason),
        logMessage: "Closing unauthenticated relay connection",
      });
      return;
    }
    // The relay client is admitted at its own device's role: a credential is
    // required here, and a viewer's credential stays a viewer over the relay.
    params.pending.admission = {
      ...params.pending.admission,
      ...admissionForPrincipal(decision.principal, "relay"),
    };
    this.handleVerifiedHello(params);
  }

  private handleVerifiedHello(params: {
    ws: WebSocketLike;
    message: WSHelloMessage;
    pending: PendingConnection;
  }): void {
    const { ws, message, pending } = params;

    if (message.protocolVersion !== WS_PROTOCOL_VERSION) {
      this.clearPendingConnection(ws);
      pending.connectionLogger.warn(
        {
          receivedProtocolVersion: message.protocolVersion,
          expectedProtocolVersion: WS_PROTOCOL_VERSION,
        },
        "Rejected hello due to protocol version mismatch",
      );
      try {
        ws.close(WS_CLOSE_INCOMPATIBLE_PROTOCOL, "Incompatible protocol version");
      } catch {
        // ignore close errors
      }
      return;
    }

    const clientId = message.clientId.trim();
    if (clientId.length === 0) {
      this.clearPendingConnection(ws);
      pending.connectionLogger.warn("Rejected hello with empty clientId");
      try {
        ws.close(WS_CLOSE_INVALID_HELLO, "Invalid hello");
      } catch {
        // ignore close errors
      }
      return;
    }

    this.clearPendingConnection(ws);
    pending.admission = this.bindAdmissionToDevice(pending.admission, clientId, message);
    pending.identity.clientId = clientId;
    if (message.appVersion) {
      pending.identity.appVersion = message.appVersion;
    }
    const sessionKey = admissionSessionKey(pending.admission, clientId);
    const existing = this.externalSessionsByKey.get(sessionKey);
    if (existing) {
      this.resumeSession({ ws, message, pending, existing });
      return;
    }

    const connectionLogger = pending.connectionLogger.child({ clientId });
    this.incrementRuntimeCounter("helloNew");
    const connection = this.createSessionConnection({
      ws,
      clientId,
      appVersion: message.appVersion ?? null,
      clientCapabilities: message.capabilities ?? null,
      deviceName: message.deviceName ?? null,
      clientType: message.clientType,
      platform: message.platform ?? null,
      connectionLogger,
      admission: pending.admission,
      bridgeTrusted: isTrustedBridge(pending),
    });
    this.sessions.set(ws, connection);
    if (connection.lifecycle === "reconnectable") {
      this.externalSessionsByKey.set(sessionKey, connection);
    }
    pending.identity.sessionId = connection.session.getSessionId();
    this.syncBrowserToolsClientRegistration(connection);
    this.sendToClient(ws, this.createServerInfoMessage(connection.session));
    connection.connectionLogger.info(
      {
        ...toConnectionLogFields(pending.identity),
        resumed: false,
        totalSessions: this.sessions.size,
      },
      "Client connected via hello",
    );
  }

  /**
   * A password or local-token connection becomes the device registered for its
   * clientId (registered now on first sight), so every session is a named,
   * listable device that can be mentioned and notified.
   */
  private bindAdmissionToDevice(
    admission: SessionAdmission,
    clientId: string,
    message: WSHelloMessage,
  ): SessionAdmission {
    const via = admission.registerVia;
    const access = this.auth?.access;
    if (!via || admission.device || !access) return admission;
    const device = access.registerClientDevice({
      clientId,
      name: message.deviceName?.trim() || message.clientType || "Unnamed device",
      via,
    });
    access.touchDevice(device.id);
    return {
      ...admission,
      principalId: device.principalId,
      principalLabel: device.principalLabel,
      device: { id: device.id, name: device.name, role: device.role },
    };
  }

  private resumeSession(params: {
    ws: WebSocketLike;
    message: WSHelloMessage;
    pending: PendingConnection;
    existing: ReconnectableSessionConnection;
  }): void {
    const { ws, message, pending, existing } = params;
    this.incrementRuntimeCounter("helloResumed");
    if (existing.externalDisconnectCleanupTimeout) {
      clearTimeout(existing.externalDisconnectCleanupTimeout);
      existing.externalDisconnectCleanupTimeout = null;
    }
    const newAppVersion = message.appVersion ?? null;
    if (newAppVersion && newAppVersion !== existing.appVersion) {
      existing.appVersion = newAppVersion;
      existing.session.updateAppVersion(newAppVersion);
    }
    const newClientCapabilities = message.capabilities ?? null;
    // COMPAT(selectiveAgentTimeline): added in v0.1.106. Every capable resumed
    // hello resets membership before server_info so stale retained-session
    // state cannot leak. Remove after 2027-01-12.
    existing.session.updateClientCapabilities(newClientCapabilities, ws);
    if (
      JSON.stringify(existing.clientCapabilities ?? null) !==
      JSON.stringify(newClientCapabilities ?? null)
    ) {
      existing.clientCapabilities = newClientCapabilities;
      this.syncBrowserToolsClientRegistration(existing);
    }
    existing.session.setRole(resolveAdmissionRole(pending.admission));
    existing.session.setLocalityTrusted(pending.admission.localityTrusted ?? false);
    if (!isTrustedBridge(pending)) existing.session.revokeBridgeTrust();
    existing.sockets.add(ws);
    this.sessions.set(ws, existing);
    pending.identity.sessionId = existing.session.getSessionId();
    this.syncBrowserToolsClientRegistration(existing);
    this.sendToClient(ws, this.createServerInfoMessage(existing.session));
    pending.connectionLogger.info(
      {
        ...toConnectionLogFields(pending.identity),
        resumed: true,
        totalSessions: this.sessions.size,
      },
      "Client connected via hello",
    );
  }

  // COMPAT(providerAccounts): added in v1.1.2, remove after 2027-09-17.
  // True when the capability manifest, after config.json overrides, has at least
  // one provider whose accounts are enabled.
  private get providerAccountsEnabled(): boolean {
    try {
      return new ProviderAccountStore({ froggHome: this.froggHome })
        .listCapabilities()
        .some((capability) => capability.enabled);
    } catch {
      return false;
    }
  }

  /** Role features for server_info; owner-only management is advertised to owners. */
  private deviceRoleFeatures(session: Session): Record<string, boolean> {
    return {
      // COMPAT(deviceAccess): added in v1.6.0, remove after 2027-09-22.
      // Advertised whenever the device-access service is wired: the auth.device.*
      // and auth.pairing_* RPCs are what `frogg pair` and the client UI gate on.
      ...(this.deviceAccess ? { deviceAccess: true } : {}),
      // COMPAT(sessionPresence): added in v1.6.0, remove after 2027-09-22.
      ...(this.presence ? { sessionPresence: true, connectedClients: true } : {}),
      // COMPAT(deviceRoles): added in v1.6.0, remove after 2027-09-22.
      deviceRoles: true,
      // COMPAT(deviceRoleManagement): added in v1.6.0, remove after 2027-09-22.
      // Only the owner can set roles, so only an owner is told it can.
      ...(this.deviceRoleStore && session.getRole() === "owner"
        ? { deviceRoleManagement: true }
        : {}),
    };
  }

  private skillsManagementFeature(): { skillsManagement?: true } {
    return this.daemonRuntimeConfig?.skills ? { skillsManagement: true } : {};
  }

  private storageScanFeature(): { storageScan?: true; storageListDir?: true } {
    return this.daemonRuntimeConfig?.hostResources?.scanner
      ? { storageScan: true, storageListDir: true }
      : {};
  }

  private hostResourcesFeature(): { hostResources?: true } {
    return this.daemonRuntimeConfig?.hostResources ? { hostResources: true } : {};
  }

  private branchHygieneFeature(): { branchHygiene?: true; branchReportProgress?: true } {
    return this.daemonRuntimeConfig?.hostResources?.branchHygiene
      ? { branchHygiene: true, branchReportProgress: true }
      : {};
  }

  private storageAlertsFeature(): { storageAlerts?: true } {
    return this.daemonRuntimeConfig?.hostResources?.storageAlerts ? { storageAlerts: true } : {};
  }

  /**
   * Frogg-owned storage changed alert level. Connected clients get the status;
   * push covers the ones that are away, and only from the level the owner asked
   * to hear about, so the quieter setting stays quiet.
   */
  public broadcastBranchHygienePrompt(payload: {
    cwd: string;
    repoRoot: string;
    merged: number;
    staleWorktrees: number;
    cleanable: number;
  }): void {
    this.broadcast(wrapSessionMessage({ type: "project.branches.prompt", payload }));
  }

  public broadcastStorageAlert(alert: StorageAlert, previousLevel: StorageAlertLevel): void {
    this.broadcast(
      wrapSessionMessage({
        type: "status",
        payload: { status: "storage_alert", alert, previousLevel },
      }),
    );
    const notifyAt = this.daemonRuntimeConfig?.getStorageAlerts?.().notifyAt ?? "warn";
    const rising = isAtOrAbove(alert.level, previousLevel);
    if (!rising || !isAtOrAbove(alert.level, notifyAt)) return;
    const notification = formatStorageAlertNotification(alert, getHostname() ?? this.serverId);
    void this.pushNotificationSender
      .send({
        ...notification,
        data: { serverId: this.serverId, kind: "storage_alert" },
      })
      .catch((err) => {
        this.logger.warn({ err }, "Failed to send storage alert push notification");
      });
  }

  /** The Node connector, or the Rust front's when it owns it (native agents). */
  private claudeConnectorFeature(): { claudeConnector?: true } {
    return this.daemonRuntimeConfig?.connector || rustFrontOwnsConnector()
      ? { claudeConnector: true }
      : {};
  }

  private securityPostureFeature(): {
    securityPosture?: true;
    securityAcknowledge?: true;
  } {
    const runtime = this.daemonRuntimeConfig;
    return {
      ...(runtime?.getSecurityPosture ? { securityPosture: true } : {}),
      // COMPAT(securityAcknowledge): added in v1.5.36, remove gate after 2027-09-24.
      ...(runtime?.getSecurityPosture && runtime.setSecurityFindingAcknowledged
        ? { securityAcknowledge: true }
        : {}),
    };
  }

  private serverInfoTailscale(): Pick<ServerInfoStatusPayload, "tailscale"> {
    const status = this.daemonRuntimeConfig?.getTailscaleStatus?.();
    return status ? { tailscale: status } : {};
  }

  private serverInfoSecurity(session: Session): Pick<ServerInfoStatusPayload, "security"> {
    const getPosture = this.daemonRuntimeConfig?.getSecurityPosture;
    if (!getPosture || session.getRole() !== "owner") return {};
    return { security: getPosture() };
  }

  /**
   * Re-send server_info so owners see a changed security posture (password
   * set or cleared, first claim, access settings updated) without reconnecting.
   */
  /** Re-send server_info after a host fact it carries changed (e.g. the Tailscale node). */
  public broadcastServerInfoChanged(): void {
    this.broadcastCapabilitiesUpdate();
  }

  public broadcastSecurityPostureChanged(): void {
    this.broadcastCapabilitiesUpdate();
  }

  private buildServerInfoStatusPayload(session: Session): ServerInfoStatusPayload {
    return {
      status: "server_info",
      brand: brandIdentity,
      serverId: this.serverId,
      hostname: getHostname(),
      version: this.daemonVersion,
      permissions: session.getPermissions(),
      // COMPAT(deviceAccess): added in v1.6.0. Absent for a credential-less
      // (loopback / trusted LAN) connection.
      ...serverInfoDevice(session),
      // COMPAT(deviceRoles): added in v1.6.0, remove optional parsing after 2027-09-22.
      callerRole: session.getRole(),
      // COMPAT(messageSender): added in v1.6.14, remove optional after 2027-12-04.
      ...serverInfoSender(session),
      // COMPAT(desktopManaged): added in v0.1.X, remove optional parsing after 2027-01-16.
      desktopManaged: this.daemonRuntimeConfig?.desktopManaged === true,
      ...(this.serverCapabilities ? { capabilities: this.serverCapabilities } : {}),
      // COMPAT(securityPosture): added in v1.6.0. Owners only: findings name
      // how the daemon can be taken over, which is not every device's business.
      ...this.serverInfoSecurity(session),
      // COMPAT(tailscaleStatus): added in v1.6.14; absent without Tailscale on this machine.
      ...this.serverInfoTailscale(),
      // COMPAT(chats): added in v1.5.57, remove optional after 2027-09-26.
      chatProviders: [...CHAT_SUPPORTED_PROVIDERS],
      features: {
        ...this.deviceRoleFeatures(session),
        // COMPAT(chats): added in v1.5.57, remove gate after 2027-09-26.
        chats: true,
        // COMPAT(messageSender): added in v1.6.14, remove gate after 2027-12-04.
        messageSender: true,
        // COMPAT(messageOnBehalfOf): added in v1.6.14, remove gate after 2027-12-05.
        messageOnBehalfOf: true,
        // COMPAT(messageFromPlugin): added with frogg-next.
        messageFromPlugin: true,
        // COMPAT(securityPosture): added in v1.6.0, remove gate after 2027-09-24.
        ...this.securityPostureFeature(),
        // COMPAT(claudeConnector): added in v1.6.14, remove gate after 2027-12-12.
        ...this.claudeConnectorFeature(),
        // COMPAT(directorySync): added in v0.3.x, remove gate after 2027-02-12.
        directorySync: true,
        // COMPAT(ciJobLogs): added in v1.5.37, remove gate after 2027-09-24.
        ciJobLogs: true,
        // COMPAT(ciJobLogTail): added in v1.6.14, remove gate after 2027-12-06.
        ciJobLogTail: true,
        // COMPAT(directoryZip): added in v1.6.14, remove gate after 2027-10-15.
        directoryZip: true,
        // COMPAT(terminalStartCommand): added in v1.6.14, remove gate after 2027-12-05.
        terminalStartCommand: true,
        // COMPAT(hostResources): added in v1.6.0, remove gate after 2027-09-26.
        ...this.hostResourcesFeature(),
        // COMPAT(storageScan): added in v1.6.14, remove gate after 2028-12-05.
        ...this.storageScanFeature(),
        // COMPAT(archivedChats): added in v1.6.14-next, remove gate after 2028-12-11.
        archivedChats: true,
        // COMPAT(skillsManagement): added in v1.6.6, remove gate after 2027-09-27.
        ...this.skillsManagementFeature(),
        // COMPAT(storageAlerts): added in v1.6.11, remove gate after 2028-10-04.
        ...this.storageAlertsFeature(),
        // COMPAT(branchHygiene): added in v1.7.3, remove gate after 2027-12-16.
        ...this.branchHygieneFeature(),
        // COMPAT(providerAgentDefinitions): added in v0.6.20, remove after 2027-09-13.
        providerAgentDefinitions: true,
        // COMPAT(providerAccounts): added in v1.1.2, remove after 2027-09-17.
        // Advertised only when at least one provider has accounts enabled.
        ...(this.providerAccountsEnabled ? { providerAccounts: true } : {}),
        // COMPAT(providerAccountManagement): added in v1.4.2, remove after 2027-09-17.
        // Rename / sign-out / export / import ride on the same manifest gate as
        // the account RPCs they operate on.
        ...(this.providerAccountsEnabled ? { providerAccountManagement: true } : {}),
        // COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
        ...(this.providerAccountsEnabled ? { providerAccountAllowedModels: true } : {}),
        // COMPAT(providerAccountSetEnabled): added in v1.6.14, remove after 2027-11-19.
        ...(this.providerAccountsEnabled ? { providerAccountSetEnabled: true } : {}),
        // COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19.
        ...(this.providerAccountsEnabled ? { providerAccountPreferences: true } : {}),
        providerUpdates: true,
        // COMPAT(claudePluginUpdates): added in v1.6.14, remove after 2027-11-02.
        claudePluginUpdates: true,
        // COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
        // Rides the same manifest gate as the accounts themselves. Whether the
        // agent's own provider can carry its history across is a per-provider
        // question the transfer answers when it is asked.
        ...(this.providerAccountsEnabled ? { agentProviderAccountTransfer: true } : {}),
        // COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
        agentCleanCut: true,
        // COMPAT(agentShellEscape): added in v1.6.14, remove after 2027-11-02.
        agentShellEscape: true,
        // COMPAT(agentMessageSender): added in v1.7.3, remove gate after 2027-12-16.
        agentMessageSender: true,
        // COMPAT(plugins): added in v1.6.2, remove gate after 2027-09-27.
        ...this.pluginFeatureFlags(),
        // COMPAT(workspaceLabels): added in v0.5.0, remove after 2027-08-14.
        ...(this.workspaceLabelService ? { workspaceLabels: true } : {}),
        // COMPAT(daemonChannelControl): added in v1.6.7, remove after 2027-09-29.
        ...(this.daemonRuntimeConfig?.devDaemon
          ? { daemonChannelControl: true, devDaemonRebuild: true }
          : {}),
        // COMPAT(webUiControl): added in v1.6.7, remove after 2027-09-29.
        ...(this.daemonRuntimeConfig?.webUi ? { webUiControl: true } : {}),
        // COMPAT(projectTodos): added in v1.6.5, remove after 2027-09-27.
        projectTodos: this.projectTodoService !== null,
        // COMPAT(ciRunWatch): added in v1.6.14, remove after 2027-11-25.
        ciRunWatch: true,
        // COMPAT(projectTodoOrder): added in v1.6.14, remove after 2027-12-15.
        projectTodoOrder: this.projectTodoService !== null,
        // COMPAT(workspaceCreatedAt): added in v1.1.0, remove after 2027-03-14.
        workspaceCreatedAt: true,
        // COMPAT(spokenNotifications): added in v0.1.14, remove gate after 2027-09-03.
        ...(this.spokenAlerts?.isAvailable() ? { spokenNotifications: true } : {}),
        // COMPAT(providersSnapshot): keep optional until all clients rely on snapshot flow.
        providersSnapshot: true,
        // COMPAT(providersSnapshotCwd): added in v0.3.2, remove gate after 2027-02-10.
        providersSnapshotCwd: true,
        // COMPAT(checkoutForgeSetAutoMerge): added in v0.2.0-beta.1. Remove the
        // feature gate and legacy fallback after 2027-01-17 once the supported
        // daemon floor is >= v0.2.0.
        checkoutForgeSetAutoMerge: true,
        // COMPAT(checkoutGithubSetAutoMerge): added in v0.1.75 and retained as
        // the fallback for checkoutForgeSetAutoMerge. Stop advertising it after
        // 2027-01-17 once supported floors are >= v0.2.0.
        checkoutGithubSetAutoMerge: true,
        // COMPAT(githubCheckDetails): added in v0.1.92 and retained as the
        // fallback for forgeCheckDetails. Stop advertising it after 2027-01-17
        // once supported floors are >= v0.2.0.
        githubCheckDetails: true,
        // COMPAT(forgeCheckDetails): added in v0.2.0-beta.1. Remove the feature
        // gate and legacy fallback after 2027-01-17 once the supported daemon
        // floor is >= v0.2.0.
        forgeCheckDetails: true,
        // COMPAT(ciRuns): added in v1.5.8, remove gate after 2027-09-19.
        ciRuns: true,
        // COMPAT(releaseStreams): added in v1.6.0, remove gate after 2027-10-01.
        releaseStreams: true,
        // COMPAT(forgeSearch): added in v0.2.0-beta.1. Remove the feature gate
        // and legacy fallback after 2027-01-17 once the supported daemon floor
        // is >= v0.2.0.
        forgeSearch: true,
        // COMPAT(daemonStatusRpc): added in v0.1.76, remove gate after 2026-11-18.
        ...(this.advertiseDaemonStatusRpc ? { daemonStatusRpc: true } : {}),
        // COMPAT(daemonConfigReload): added in v0.4.0, remove gate after 2027-02-14.
        daemonConfigReload: true,
        // COMPAT(relayConfig): added in v0.2.6, remove gate after 2027-01-31.
        ...(this.advertiseRelayConfig ? { relayConfig: true } : {}),
        // COMPAT(relayEndpointConfig): added in v0.6.20, remove gate after 2027-09-30.
        ...(this.advertiseRelayConfig ? { relayEndpointConfig: true } : {}),
        // COMPAT(pushTokenRevocation): added in v0.3.2, remove gate after 2027-02-10.
        pushTokenRevocation: true,
        // COMPAT(skillManagement): added in v0.4.0, remove gate after 2027-08-16.
        skillManagement: true,
        // COMPAT(terminalRestoreModes): added in v0.1.81, remove gate after 2026-11-23.
        "terminal-restore-modes": true,
        // COMPAT(terminalInputModeReplay): added in v0.2.6, remove gate after 2027-02-02.
        "terminal-input-mode-replay": true,
        // COMPAT(terminalSizeOwnership): added in v0.2.6, remove gate after 2027-02-02.
        "terminal-size-ownership": true,
        // COMPAT(rewind): added in v0.1.X, drop the gate when floor >= v0.1.X.
        rewind: true,
        // COMPAT(agentTimelinePromptIndex): added in v0.2.X, drop the gate when floor >= v0.2.X.
        agentTimelinePromptIndex: true,
        // COMPAT(agentHistorySearch): added in v0.3.0, remove gate after 2027-02-07.
        agentHistorySearch: true,
        // COMPAT(checkoutRefresh): added in v0.1.86, remove gate after 2026-11-29.
        checkoutRefresh: true,
        // COMPAT(workspaceMultiplicity): added in v0.1.97, drop the gate when floor >= v0.1.97
        workspaceMultiplicity: true,
        // COMPAT(projectRemove): added in v0.1.97, drop the gate when floor >= v0.1.97.
        projectRemove: true,
        // COMPAT(projectAdd): added in v0.1.97, drop the gate when floor >= v0.1.97.
        projectAdd: true,
        projectImport: true,
        // COMPAT(projectList): added in v0.2.4, drop the gate when floor >= v0.2.4.
        projectList: true,
        // COMPAT(worktreeRestore): keep through 2027-01-11 for clients older than v0.1.105.
        worktreeRestore: true,
        // COMPAT(workspaceRecovery): added in v0.1.105, remove after 2027-01-11 once daemon floor >= v0.1.105.
        workspaceRecovery: true,
        // COMPAT(archiveView): added in v1.6.14, remove gate after 2028-12-05.
        archiveView: true,
        // COMPAT(workspaceFileEditing): added in v0.2.0, remove after 2027-01-18 once daemon floor >= v0.2.0.
        workspaceFileEditing: true,
        // COMPAT(providerUsageList): added in v0.1.98, drop the gate when daemon floor >= v0.1.98.
        providerUsageList: true,
        // COMPAT(providerUsageAccountScoped): added in v1.5.5, remove after 2027-09-17.
        providerUsageAccountScoped: true,
        // COMPAT(agentDetach): added in v0.1.98, remove gate after 2026-12-19 once daemon floor >= v0.1.98.
        agentDetach: true,
        // COMPAT(agentThinkingUpdate): added in v0.2.4, remove gate after 2027-01-28.
        agentThinkingUpdate: true,
        // COMPAT(daemonDiagnostics): added in v0.1.100, remove gate after 2026-12-25 once daemon floor >= v0.1.100.
        daemonDiagnostics: true,
        // COMPAT(daemonSelfUpdate): added in v0.1.93, remove gate after 2026-12-13.
        daemonSelfUpdate:
          this.daemonRuntimeConfig?.desktopManaged !== true &&
          !this.daemonRuntimeConfig?.update?.installInfo.runningRoot,
        // COMPAT(daemonUpdateRuns): added in v0.1.14 (Frogg), remove gate after 2027-03-03.
        daemonUpdateRuns: this.daemonRuntimeConfig?.update !== undefined,
        // COMPAT(daemonService): added in v1.6.14-next.46 (Frogg), remove gate after 2027-06-01.
        daemonService: this.daemonRuntimeConfig?.service !== undefined,
        // COMPAT(daemonUpdateProgressBytes): added in v1.5.11 (Frogg), remove gate after
        // 2027-09-20.
        daemonUpdateProgressBytes: this.daemonRuntimeConfig?.update !== undefined,
        // COMPAT(agentForkContext): added in v0.1.102, remove gate after 2026-12-28.
        agentForkContext: true,
        // COMPAT(agentForkContextCursor): added in v0.1.108, remove gate after 2027-01-14.
        agentForkContextCursor: true,
        // COMPAT(providerSubagents): added in v0.1.107, remove gate after 2027-01-12.
        providerSubagents: true,
        // COMPAT(workspacePinning): added in v0.1.107, remove gate after 2027-01-12.
        workspacePinning: true,
        // COMPAT(hubRelationship): added in v0.1.X, drop the gate when floor >= v0.1.X.
        hubRelationship: true,
        // COMPAT(projectGithubClone): added in v0.1.108, remove gate after 2027-01-15.
        projectGithubClone: true,
        // COMPAT(workspaceGithubRepositorySearch): added in v0.1.108, remove gate after 2027-01-15.
        workspaceGithubRepositorySearch: true,
        // COMPAT(projectCreateDirectory): added in v0.1.108, remove gate after 2027-01-15.
        projectCreateDirectory: true,
        // COMPAT(commitsList): added in v0.1.110, remove gate after 2027-01-16.
        commitsList: true,
        // COMPAT(commitBaseClassification): added in v0.2.0, remove gate after 2027-01-23.
        commitBaseClassification: true,
        // COMPAT(providerRemoval): added in v0.1.105, drop the gate when floor >= v0.1.105.
        providerRemoval: true,
        // COMPAT(importSessionWorkspaceTarget): added in v0.1.110, remove gate after 2027-01-16.
        importSessionWorkspaceTarget: true,
        // COMPAT(forgeProviders): added in v0.2.0-beta.1. Drop the gate after
        // 2027-01-17 once the supported daemon floor is >= v0.2.0.
        forgeProviders: true,
        // COMPAT(selectiveAgentTimeline): added in v0.1.106, remove after 2027-01-12.
        selectiveAgentTimeline: true,
        // COMPAT(canonicalSubmittedPrompts): added in v0.2.6, remove gate after 2027-01-30.
        canonicalSubmittedPrompts: true,
        // COMPAT(stableProjectIdentity): added in v0.1.109, remove gate after 2027-01-15.
        stableProjectIdentity: true,
        // COMPAT(workspaceScriptManagement): added in v0.1.105, remove gate after 2027-01-10.
        workspaceScriptManagement: true,
        // COMPAT(projectCustomIcon): added in v0.2.0, remove after 2027-01-20.
        projectCustomIcon: true,
        // COMPAT(fsEntryOps): added in v0.3.0, remove gate after 2027-02-08.
        fsEntryOps: true,
        // COMPAT(fsEntryDuplicate): added in v0.3.0, remove gate after 2027-02-09.
        fsEntryDuplicate: true,
        // COMPAT(checkoutDiscardChanges): added in v0.3.0, remove gate after 2027-02-08.
        checkoutDiscardChanges: true,
        // COMPAT(agentConfigApply): added in v0.3.2, remove gate after 2027-02-11.
        agentConfigApply: true,
        // COMPAT(claudeExtraArgs): added in v1.6.14, remove gate after 2027-10-15.
        claudeExtraArgs: true,
        // COMPAT(providerAccountLaunchArgs): added in v1.6.14, remove gate after 2027-11-01.
        providerAccountLaunchArgs: true,
      },
    };
  }

  private createServerInfoMessage(session: Session): WSOutboundMessage {
    void this.companion
      ?.refresh?.()
      .then(() => this.companion?.onCapabilityChange?.())
      .catch((error: unknown) =>
        this.logger.warn({ err: error }, "Companion readiness refresh failed"),
      );
    return {
      type: "session",
      message: {
        type: "status",
        payload: this.buildServerInfoStatusPayload(session),
      },
    };
  }

  private createDaemonConfigChangedMessage(config: MutableDaemonConfig): WSOutboundMessage {
    return wrapSessionMessage({
      type: "status",
      payload: {
        status: "daemon_config_changed",
        config,
      },
    });
  }

  private broadcastCapabilitiesUpdate(): void {
    for (const connection of new Set(this.sessions.values())) {
      this.sendToConnection(connection, this.createServerInfoMessage(connection.session));
    }
  }

  private broadcastDaemonConfigChanged(config: MutableDaemonConfig): void {
    this.broadcast(this.createDaemonConfigChangedMessage(config));
  }

  private bindSocketHandlers(ws: WebSocketLike): void {
    ws.on("message", (...args: unknown[]) => {
      const data = args[0] as Buffer | ArrayBuffer | Buffer[] | string;
      this.handleRawMessage(ws, data);
    });

    ws.on("close", async (...args: unknown[]) => {
      const code = args[0];
      const reason = args[1];
      await this.detachSocket(ws, {
        code: typeof code === "number" ? code : undefined,
        reason,
      });
    });

    ws.on("error", async (...args: unknown[]) => {
      const error = args[0];
      const err = error instanceof Error ? error : new Error(String(error));
      const active = this.sessions.get(ws);
      const pending = this.pendingConnections.get(ws);
      const log = active?.connectionLogger ?? pending?.connectionLogger ?? this.logger;
      log.error({ err }, "Client error");
      await this.detachSocket(ws, { error: err });
    });
  }

  public resolveVoiceSpeakHandler(callerAgentId: string): VoiceSpeakHandler | null {
    return this.voiceSpeakHandlers.get(callerAgentId) ?? null;
  }

  public resolveVoiceCallerContext(callerAgentId: string): VoiceCallerContext | null {
    return this.voiceCallerContexts.get(callerAgentId) ?? null;
  }

  /** Agents with a voice caller context (their tool sessions differ from the default). */
  public listVoiceCallerIds(): string[] {
    return [...this.voiceCallerContexts.keys()];
  }

  private async detachSocket(
    ws: WebSocketLike,
    details: {
      code?: number;
      reason?: unknown;
      error?: Error;
    },
  ): Promise<void> {
    this.applicationSocketLease.release(ws);
    const identity = this.socketIdentities.get(ws);
    const identityFields = identity ? toConnectionLogFields(identity) : {};
    const pending = this.clearPendingConnection(ws);
    if (pending) {
      this.incrementRuntimeCounter("pendingDisconnected");
      pending.connectionLogger.info(
        {
          ...identityFields,
          code: details.code,
          reason: stringifyCloseReason(details.reason),
        },
        "Pending client disconnected",
      );
      this.socketIdentities.delete(ws);
      return;
    }

    const connection = this.sessions.get(ws);
    if (!connection) {
      if (identity) {
        this.logger.info(
          {
            ...identityFields,
            code: details.code,
            reason: stringifyCloseReason(details.reason),
          },
          "Client socket closed without active session",
        );
        this.socketIdentities.delete(ws);
      }
      return;
    }

    this.sessions.delete(ws);
    connection.sockets.delete(ws);
    connection.session.clearAgentTimelineSubscription(ws);
    this.socketIdentities.delete(ws);

    if (connection.sockets.size === 0) {
      this.unregisterBrowserToolsClient(connection);
      this.incrementRuntimeCounter("sessionDisconnectedWaitingReconnect");
      if (connection.externalDisconnectCleanupTimeout) {
        clearTimeout(connection.externalDisconnectCleanupTimeout);
      }
      const timeout = setTimeout(() => {
        if (connection.externalDisconnectCleanupTimeout !== timeout) {
          return;
        }
        connection.externalDisconnectCleanupTimeout = null;
        void this.cleanupConnection(connection, "Client disconnected (grace timeout)");
      }, EXTERNAL_SESSION_DISCONNECT_GRACE_MS);
      connection.externalDisconnectCleanupTimeout = timeout;

      connection.connectionLogger.info(
        {
          ...identityFields,
          code: details.code,
          reason: stringifyCloseReason(details.reason),
          reconnectGraceMs: EXTERNAL_SESSION_DISCONNECT_GRACE_MS,
        },
        "Client disconnected; waiting for reconnect",
      );
      return;
    }

    if (connection.sockets.size > 0) {
      this.incrementRuntimeCounter("sessionSocketDisconnectedAttached");
      connection.connectionLogger.info(
        {
          ...identityFields,
          remainingSockets: connection.sockets.size,
          code: details.code,
          reason: stringifyCloseReason(details.reason),
        },
        "Client socket disconnected; session remains attached",
      );
      return;
    }

    await this.cleanupConnection(connection, "Client disconnected");
  }

  private async cleanupConnection(
    connection: SessionConnection,
    logMessage: string,
  ): Promise<void> {
    this.incrementRuntimeCounter("sessionCleanup");
    if (connection.lifecycle === "reconnectable" && connection.externalDisconnectCleanupTimeout) {
      clearTimeout(connection.externalDisconnectCleanupTimeout);
      connection.externalDisconnectCleanupTimeout = null;
    }

    for (const socket of connection.sockets) {
      this.sessions.delete(socket);
      this.socketIdentities.delete(socket);
    }
    connection.sockets.clear();
    if (connection.lifecycle === "reconnectable") {
      const existing = this.externalSessionsByKey.get(connection.sessionKey);
      if (existing === connection) {
        this.externalSessionsByKey.delete(connection.sessionKey);
      }
    }
    this.unregisterBrowserToolsClient(connection);

    connection.connectionLogger.trace(
      { clientId: connection.clientId, totalSessions: this.sessions.size },
      logMessage,
    );
    await connection.session.cleanup();
  }

  private syncBrowserToolsClientRegistration(connection: SessionConnection): void {
    if (!this.browserToolsBroker) {
      return;
    }
    const registrationKey = connection.sessionKey;
    if (!connection.session.allowsPermission("workspace.write")) {
      this.unregisterBrowserToolsClient(registrationKey);
      return;
    }
    const browserHostCapability = getBrowserHostCapability(connection.clientCapabilities);
    if (!browserHostCapability) {
      this.unregisterBrowserToolsClient(registrationKey);
      return;
    }
    const capabilitySignature = JSON.stringify(browserHostCapability);
    const existing = this.browserToolsRegistrations.get(registrationKey);
    if (existing?.capabilitySignature === capabilitySignature) {
      return;
    }
    if (existing) {
      this.browserToolsRegistrations.delete(registrationKey);
      existing.unregister();
    }

    const unregister = this.browserToolsBroker.registerClient({
      id: connection.principalId === "owner" ? connection.clientId : registrationKey,
      hostKind: browserHostCapability.hostKind,
      supportedCommands: browserHostCapability.supportedCommands,
      sendBrowserAutomationRequest: (request) => {
        this.sendToConnection(connection, wrapSessionMessage(request));
      },
    });
    this.browserToolsRegistrations.set(registrationKey, {
      capabilitySignature,
      unregister,
    });
  }

  private unregisterBrowserToolsClient(connection: SessionConnection | string): void {
    const registrationKey = typeof connection === "string" ? connection : connection.sessionKey;
    const registration = this.browserToolsRegistrations.get(registrationKey);
    if (!registration) {
      return;
    }
    this.browserToolsRegistrations.delete(registrationKey);
    registration.unregister();
  }

  private handleInvalidInboundMessage(args: {
    ws: WebSocketLike;
    parsed: unknown;
    parsedMessage: { success: false; error: { message: string } } & Record<string, unknown>;
    pendingConnection: PendingConnection | undefined;
    activeConnection: SessionConnection | undefined;
    log: pino.Logger;
  }): void {
    const { ws, parsed, parsedMessage, pendingConnection, activeConnection, log } = args;
    this.incrementRuntimeCounter("validationFailed");
    if (pendingConnection) {
      pendingConnection.connectionLogger.warn(
        { error: parsedMessage.error.message },
        "Rejected pending message before hello",
      );
      this.clearPendingConnection(ws);
      try {
        ws.close(WS_CLOSE_INVALID_HELLO, "Invalid hello");
      } catch {
        // ignore close errors
      }
      return;
    }

    const requestInfo = extractRequestInfoFromUnknownWsInbound(parsed);
    const isUnknownSchema =
      requestInfo?.requestId != null &&
      typeof parsed === "object" &&
      parsed != null &&
      "type" in parsed &&
      (parsed as { type?: unknown }).type === "session";

    log.warn(
      {
        clientId: activeConnection?.clientId,
        requestId: requestInfo?.requestId,
        requestType: requestInfo?.requestType,
        error: parsedMessage.error.message,
      },
      "WS inbound message validation failed",
    );

    if (requestInfo) {
      let error = isUnknownSchema
        ? `Unknown request, try upgrading the daemon (currently v${this.daemonVersion})`
        : "Invalid message";
      let code = isUnknownSchema ? "unknown_schema" : "invalid_message";
      const retiredError = isUnknownSchema ? retiredRequestError(requestInfo.requestType) : null;
      if (retiredError) {
        error = retiredError;
        code = "unsupported";
      }
      this.sendToClient(
        ws,
        wrapSessionMessage({
          type: "rpc_error",
          payload: {
            requestId: requestInfo.requestId,
            requestType: requestInfo.requestType,
            error,
            code,
          },
        }),
      );
      return;
    }

    const errorMessage = `Invalid message: ${parsedMessage.error.message}`;
    this.sendToClient(
      ws,
      wrapSessionMessage({
        type: "status",
        payload: {
          status: "error",
          message: errorMessage,
        },
      }),
    );
  }

  private maybeHandleBinaryFrame(params: {
    ws: WebSocketLike;
    buffer: Buffer;
    activeConnection: SessionConnection | undefined;
    log: pino.Logger;
  }): boolean {
    const { ws, buffer, activeConnection, log } = params;
    const asBytes = asUint8Array(buffer);
    if (!asBytes) {
      return false;
    }
    const decodedFrame = decodeBinaryFrame(asBytes);
    if (!decodedFrame) {
      return false;
    }
    if (!activeConnection) {
      this.incrementRuntimeCounter("binaryBeforeHelloRejected");
      log.warn("Rejected binary frame before hello");
      this.clearPendingConnection(ws);
      try {
        ws.close(WS_CLOSE_INVALID_HELLO, "Session message before hello");
      } catch {
        // ignore close errors
      }
      return true;
    }
    void Promise.resolve(activeConnection.session.handleBinaryFrame(decodedFrame)).catch(
      (error: unknown) => {
        this.handleRawMessageError({
          ws,
          data: buffer,
          error,
          log: activeConnection.connectionLogger,
        });
      },
    );
    return true;
  }

  private handlePendingConnectionMessage(params: {
    ws: WebSocketLike;
    message: WSInboundMessage;
    pendingConnection: PendingConnection;
  }): void {
    const { ws, message, pendingConnection } = params;
    if (message.type === "hello") {
      this.handleHello({
        ws,
        message,
        pending: pendingConnection,
      });
      return;
    }

    pendingConnection.connectionLogger.warn(
      {
        messageType: message.type,
      },
      "Rejected pending message before hello",
    );
    this.incrementRuntimeCounter("pendingMessageRejectedBeforeHello");
    this.clearPendingConnection(ws);
    try {
      ws.close(WS_CLOSE_INVALID_HELLO, "Session message before hello");
    } catch {
      // ignore close errors
    }
  }

  private handleRawMessage(
    ws: WebSocketLike,
    data: Buffer | ArrayBuffer | Buffer[] | string,
  ): void {
    if (this.connectionLifecycle === "stopping" || this.connectionLifecycle === "starting") {
      return;
    }

    this.applicationSocketLease.renew(ws);

    const activeConnection = this.sessions.get(ws);
    const pendingConnection = this.pendingConnections.get(ws);
    const log =
      activeConnection?.connectionLogger ?? pendingConnection?.connectionLogger ?? this.logger;

    try {
      const buffer = bufferFromWsData(data);
      const binaryHandled = this.maybeHandleBinaryFrame({
        ws,
        buffer,
        activeConnection,
        log,
      });
      if (binaryHandled) {
        return;
      }

      const parsed = JSON.parse(buffer.toString());
      const parsedMessage = WSInboundMessageSchema.safeParse(parsed);
      if (!parsedMessage.success) {
        this.handleInvalidInboundMessage({
          ws,
          parsed,
          parsedMessage,
          pendingConnection,
          activeConnection,
          log,
        });
        return;
      }

      const message = parsedMessage.data;
      this.recordInboundMessageType(message.type);

      if (message.type === "ping") {
        this.applicationSocketLease.claim(ws);
        this.sendToClient(ws, { type: "pong" });
        return;
      }

      if (message.type === "recording_state") {
        return;
      }

      if (pendingConnection) {
        this.handlePendingConnectionMessage({
          ws,
          message,
          pendingConnection,
        });
        return;
      }

      if (!activeConnection) {
        this.incrementRuntimeCounter("missingConnectionForMessage");
        this.logger.error("No connection found for websocket");
        return;
      }

      if (message.type === "hello") {
        this.incrementRuntimeCounter("unexpectedHelloOnActiveConnection");
        activeConnection.connectionLogger.warn("Received hello on active connection");
        try {
          ws.close(WS_CLOSE_INVALID_HELLO, "Unexpected hello");
        } catch {
          // ignore close errors
        }
        return;
      }

      if (message.type === "session") {
        void this.dispatchSessionMessage(ws, activeConnection, message).catch((error: unknown) => {
          this.handleRawMessageError({
            ws,
            data,
            error,
            log: activeConnection.connectionLogger,
          });
        });
      }
    } catch (error) {
      this.handleRawMessageError({ ws, data, error, log });
    }
  }

  private async dispatchSessionMessage(
    ws: WebSocketLike,
    activeConnection: SessionConnection,
    message: Extract<WSInboundMessage, { type: "session" }>,
  ): Promise<void> {
    this.recordInboundSessionRequestType(message.message.type);
    const controlRpc = getControlRpcLogInfo(message.message);
    if (controlRpc) {
      const identity = this.socketIdentities.get(ws);
      let connectionFields: Record<string, unknown>;
      if (identity) {
        connectionFields = toConnectionLogFields(identity);
      } else {
        connectionFields = { clientId: activeConnection.clientId };
      }
      activeConnection.connectionLogger.warn(
        {
          ...connectionFields,
          ...controlRpc,
        },
        "ws_control_rpc_received",
      );
    }
    if (message.message.type === "browser.automation.execute.response") {
      if (!activeConnection.session.allowsInbound(message.message)) {
        await activeConnection.session.handleMessage(message.message, ws);
        return;
      }
      this.browserToolsBroker?.receiveResponse(message.message as BrowserAutomationExecuteResponse);
      return;
    }

    const startMs = performance.now();
    await activeConnection.session.handleMessage(message.message, ws);
    const durationMs = performance.now() - startMs;
    this.recordRequestLatency(message.message.type, durationMs);

    if (durationMs >= SLOW_REQUEST_THRESHOLD_MS) {
      activeConnection.connectionLogger.warn(
        {
          requestType: message.message.type,
          durationMs: Math.round(durationMs),
          inflightRequests: activeConnection.session.getRuntimeMetrics().inflightRequests,
        },
        "ws_slow_request",
      );
    }
  }

  private handleRawMessageError(params: {
    ws: WebSocketLike;
    data: Buffer | ArrayBuffer | Buffer[] | string;
    error: unknown;
    log: pino.Logger;
  }): void {
    const { ws, data, error, log } = params;
    const err = error instanceof Error ? error : new Error(String(error));
    const { rawPayload, parsedPayload } = this.decodeRawMessagePayloadForError(data);

    const trimmedRawPayload =
      typeof rawPayload === "string" && rawPayload.length > 2000
        ? `${rawPayload.slice(0, 2000)}... (truncated)`
        : rawPayload;

    log.error(
      {
        err,
        rawPayload: trimmedRawPayload,
        parsedPayload,
      },
      "Failed to parse/handle message",
    );

    if (this.pendingConnections.has(ws)) {
      this.clearPendingConnection(ws);
      try {
        ws.close(WS_CLOSE_INVALID_HELLO, "Invalid hello");
      } catch {
        // ignore close errors
      }
      return;
    }

    const requestInfo = extractRequestInfoFromUnknownWsInbound(parsedPayload);
    if (requestInfo) {
      this.sendToClient(
        ws,
        wrapSessionMessage({
          type: "rpc_error",
          payload: {
            requestId: requestInfo.requestId,
            requestType: requestInfo.requestType,
            error: "Invalid message",
            code: "invalid_message",
          },
        }),
      );
      return;
    }

    this.sendToClient(
      ws,
      wrapSessionMessage({
        type: "status",
        payload: {
          status: "error",
          message: `Invalid message: ${err.message}`,
        },
      }),
    );
  }

  private decodeRawMessagePayloadForError(data: Buffer | ArrayBuffer | Buffer[] | string): {
    rawPayload: string | null;
    parsedPayload: unknown;
  } {
    let rawPayload: string | null = null;
    let parsedPayload: unknown = null;
    try {
      const buffer = bufferFromWsData(data);
      rawPayload = buffer.toString();
      parsedPayload = JSON.parse(rawPayload);
    } catch (payloadError) {
      rawPayload = rawPayload ?? "<unreadable>";
      parsedPayload = parsedPayload ?? rawPayload;
      const payloadErr =
        payloadError instanceof Error ? payloadError : new Error(String(payloadError));
      this.logger.error({ err: payloadErr }, "Failed to decode raw payload");
    }
    return { rawPayload, parsedPayload };
  }

  private incrementRuntimeCounter(counter: keyof WebSocketRuntimeCounters): void {
    this.runtimeMetrics.incrementCounter(counter);
  }

  private recordInboundMessageType(type: string): void {
    this.runtimeMetrics.recordInboundMessage(type);
  }

  private recordInboundSessionRequestType(type: string): void {
    this.runtimeMetrics.recordInboundSessionRequest(type);
  }

  private recordRequestLatency(type: string, durationMs: number): void {
    this.runtimeMetrics.recordRequestLatency(type, durationMs);
  }

  private collectSessionRuntimeMetrics(): WebSocketRuntimeMetrics {
    const uniqueConnections = new Set<SessionConnection>(this.externalSessionsByKey.values());
    let terminalDirectorySubscriptionCount = 0;
    let terminalSubscriptionCount = 0;
    let workspaceGitWatchedDirectoryCount = 0;
    let workspaceGitWorkspaceRecordCount = 0;
    let workspaceGitSubscriptionCount = 0;
    let inflightRequests = 0;
    let peakInflightRequests = 0;

    for (const connection of uniqueConnections) {
      const sessionMetrics = connection.session.getRuntimeMetrics();
      terminalDirectorySubscriptionCount += sessionMetrics.terminalDirectorySubscriptionCount;
      terminalSubscriptionCount += sessionMetrics.terminalSubscriptionCount;
      workspaceGitWatchedDirectoryCount += sessionMetrics.workspaceGitWatchedDirectoryCount;
      workspaceGitWorkspaceRecordCount += sessionMetrics.workspaceGitWorkspaceRecordCount;
      workspaceGitSubscriptionCount += sessionMetrics.workspaceGitSubscriptionCount;
      inflightRequests += sessionMetrics.inflightRequests;
      peakInflightRequests = Math.max(peakInflightRequests, sessionMetrics.peakInflightRequests);
      connection.session.resetPeakInflight();
    }

    return {
      ...this.checkoutDiffManager.getMetrics(),
      terminalDirectorySubscriptionCount,
      terminalSubscriptionCount,
      workspaceGitWatchedDirectoryCount,
      workspaceGitWorkspaceRecordCount,
      workspaceGitSubscriptionCount,
      inflightRequests,
      peakInflightRequests,
    };
  }

  private flushRuntimeMetrics(options?: { final?: boolean }): void {
    const runtimeMetrics = this.runtimeMetrics.snapshotAndReset();
    const activeConnections = new Set<SessionConnection>(this.sessions.values()).size;
    const activeSockets = this.sessions.size;
    const pendingConnections = this.pendingConnections.size;
    const reconnectGraceSessions = [...this.externalSessionsByKey.values()].filter(
      (connection) =>
        connection.sockets.size === 0 && connection.externalDisconnectCleanupTimeout !== null,
    ).length;
    const sessionMetrics = this.collectSessionRuntimeMetrics();
    const agentSnapshot = this.agentManager.getMetricsSnapshot();
    const gitCommandMetrics = snapshotGitCommandRuntimeMetrics();
    const loggedMetrics = {
      windowMs: runtimeMetrics.windowMs,
      final: Boolean(options?.final),
      sessions: {
        activeConnections,
        externalSessionKeys: this.externalSessionsByKey.size,
        reconnectGraceSessions,
      },
      sockets: {
        activeSockets,
        pendingConnections,
      },
      counters: runtimeMetrics.counters,
      inboundMessageTypesTop: runtimeMetrics.inboundMessageTypesTop,
      inboundSessionRequestTypesTop: runtimeMetrics.inboundSessionRequestTypesTop,
      outboundMessageTypesTop: runtimeMetrics.outboundMessageTypesTop,
      outboundSessionMessageTypesTop: runtimeMetrics.outboundSessionMessageTypesTop,
      outboundAgentStreamTypesTop: runtimeMetrics.outboundAgentStreamTypesTop,
      outboundAgentStreamAgentsTop: runtimeMetrics.outboundAgentStreamAgentsTop,
      outboundBinaryFrameTypesTop: runtimeMetrics.outboundBinaryFrameTypesTop,
      bufferedAmount: runtimeMetrics.bufferedAmount,
      eventLoopDelay: this.snapshotEventLoopDelay(),
      uptimeSeconds: getProcessUptimeSeconds(),
      memory: getProcessMemoryDiagnostics(),
      runtime: sessionMetrics,
      latency: runtimeMetrics.latency,
      agents: agentSnapshot,
      git: {
        commands: gitCommandMetrics,
        workspaceService: this.workspaceGitService.getMetrics(),
      },
    } satisfies WebSocketRuntimeMetricsLogPayload;

    this.lastRuntimeMetricsSnapshot = {
      collectedAt: new Date().toISOString(),
      ...loggedMetrics,
    };
    this.logger.info(loggedMetrics, "ws_runtime_metrics");
  }

  private getClientActivityState(session: Session): ClientPresenceState {
    const activity = session.getClientActivity();
    if (!activity) {
      return {
        appVisible: false,
        focusedAgentId: null,
        focusedTerminalId: null,
        lastActivityAtMs: null,
      };
    }

    return {
      appVisible: activity.appVisible,
      focusedAgentId: activity.focusedAgentId,
      focusedTerminalId: activity.focusedTerminalId,
      lastActivityAtMs: activity.lastActivityAt.getTime(),
    };
  }

  /**
   * Plugin API v2 `onAttention`. `clientActive` mirrors push suppression: true when the push would
   * have been skipped because someone is using an app, whatever the reason's own push eligibility.
   */
  private publishPluginAttention(
    params: { agentId: string; reason: "finished" | "error" | "permission" },
    agent: ManagedAgent,
    assistantMessage: string | null,
    allStates: ClientPresenceState[],
    nowMs: number,
  ): void {
    const service = this.pluginService;
    if (!service) return;
    const presence = computeNotificationPlan({
      allStates,
      focusTarget: { kind: "agent", id: params.agentId },
      pushEligible: true,
      nowMs,
    });
    void (async () => {
      const summary = await service.listAgentSummary(params.agentId);
      if (!summary) return;
      service.publishAttention({
        agentId: params.agentId,
        reason: params.reason,
        agent: summary,
        message: params.reason === "permission" ? null : assistantMessage,
        clientActive: !presence.shouldPush,
      });
    })().catch((err) => {
      this.logger.warn({ err, agentId: agent.id }, "Failed to publish plugin attention");
    });
  }

  private async broadcastAgentAttention(params: {
    agentId: string;
    provider: AgentProvider;
    reason: "finished" | "error" | "permission";
  }): Promise<void> {
    const agent = this.agentManager.getAgent(params.agentId);
    if (!agent?.workspaceId) {
      return;
    }
    const clientEntries: Array<{
      ws: WebSocketLike;
      state: ClientPresenceState;
    }> = [];

    for (const [ws, connection] of this.sessions) {
      if (!(await connection.session.subscribesToAgent(agent))) continue;
      clientEntries.push({
        ws,
        state: this.getClientActivityState(connection.session),
      });
    }

    const allStates = clientEntries.map((e) => e.state);
    const nowMs = Date.now();
    const assistantMessage = await this.agentManager.getLastAssistantMessage(params.agentId);
    const permissionRequest = findLatestPermissionRequest(agent.pendingPermissions);
    const textNotification = buildAgentAttentionNotificationPayload({
      reason: params.reason,
      serverId: this.serverId,
      workspaceId: agent.workspaceId,
      agentId: params.agentId,
      assistantMessage,
      permissionRequest,
    });
    const notification = await this.attachSpokenAlert(textNotification, {
      agentId: params.agentId,
      workspaceId: agent.workspaceId,
      reason: params.reason,
      assistantMessage,
      permissionRequest,
    });

    const focusTarget = { kind: "agent" as const, id: params.agentId };
    const pushEligible = isPushEligibleAttentionReason(params.reason);
    const plan = computeNotificationPlan({
      allStates,
      focusTarget,
      pushEligible,
      nowMs,
    });

    if (this.nativePush) {
      void this.nativePush.deliver(notification, { focusTarget, pushEligible });
    } else if (plan.shouldPush) {
      void this.pushNotificationSender.send(notification).catch((err) => {
        this.logger.warn({ err, agentId: params.agentId }, "Failed to send push notification");
      });
    }

    this.publishPluginAttention(params, agent, assistantMessage, allStates, nowMs);

    for (const [clientIndex, { ws }] of clientEntries.entries()) {
      const shouldNotify = clientIndex === plan.inAppRecipientIndex;
      const timestamp = new Date().toISOString();
      const connection = this.sessions.get(ws);
      const attentionPayload = {
        agentId: params.agentId,
        reason: params.reason,
        timestamp,
        shouldNotify,
        notification,
      };
      const message = wrapSessionMessage(
        connection?.session.supportsForSource(CLIENT_CAPS.selectiveAgentTimeline, ws)
          ? {
              type: "agent_attention_required",
              payload: attentionPayload,
            }
          : {
              type: "agent_stream",
              payload: {
                agentId: params.agentId,
                event: {
                  type: "attention_required",
                  provider: params.provider,
                  reason: params.reason,
                  timestamp,
                  shouldNotify,
                  notification,
                },
                timestamp,
              },
            },
      );

      this.sendToClient(ws, message);
    }
  }

  /**
   * Adds `spokenText` and `audioUrl` when spoken alerts are on. Synthesis runs in the
   * background so the notification itself is never delayed by TTS.
   */
  private async attachSpokenAlert(
    notification: AgentAttentionNotificationPayload,
    params: {
      agentId: string;
      workspaceId: string;
      reason: AgentAttentionReason;
      assistantMessage: string | null;
      permissionRequest: NotificationPermissionRequest | null;
    },
  ): Promise<AgentAttentionNotificationPayload> {
    if (!this.spokenAlerts?.isAvailable()) {
      return notification;
    }
    const [storedAgent, workspace] = await Promise.all([
      this.agentStorage.get(params.agentId),
      this.workspaceRegistry.get(params.workspaceId),
    ]);
    const spokenText = composeSpokenNotificationText({
      reason: params.reason,
      agentTitle: storedAgent?.title ?? null,
      workspaceName: workspace ? resolveWorkspaceDisplayName(workspace) : null,
      assistantMessage: params.assistantMessage,
      permissionRequest: params.permissionRequest,
    });
    const id = randomUUID();
    if (!this.spokenAlerts.prepare({ id, text: spokenText })) {
      return notification;
    }
    return withSpokenNotification(notification, {
      id,
      spokenText,
      audioUrl: notificationAudioPath(id),
    });
  }

  private async broadcastTerminalAttention(params: {
    terminalId: string;
    cwd: string;
    workspaceId?: string;
    terminalName: string;
    reason: TerminalAttentionReason;
  }): Promise<void> {
    const clientEntries: Array<{
      ws: WebSocketLike;
      state: ClientPresenceState;
    }> = [];

    for (const [ws, connection] of this.sessions) {
      if (
        !(await connection.session.subscribesToTerminalDirectory({
          cwd: params.cwd,
          ...(params.workspaceId ? { workspaceId: params.workspaceId } : {}),
        }))
      ) {
        continue;
      }
      clientEntries.push({
        ws,
        state: this.getClientActivityState(connection.session),
      });
    }

    const allStates = clientEntries.map((e) => e.state);
    const nowMs = Date.now();
    const workspaceId = params.workspaceId;

    const plan = computeNotificationPlan({
      allStates,
      focusTarget: { kind: "terminal", id: params.terminalId },
      pushEligible: true,
      nowMs,
    });

    const title = terminalAttentionTitle(params.reason);
    const body = params.terminalName;

    const terminalPayload = {
      title,
      body,
      data: {
        serverId: this.serverId,
        terminalId: params.terminalId,
        cwd: params.cwd,
        ...(workspaceId ? { workspaceId } : {}),
      },
    };
    if (this.nativePush) {
      void this.nativePush.deliver(terminalPayload, {
        focusTarget: { kind: "terminal", id: params.terminalId },
        pushEligible: true,
      });
    } else if (plan.shouldPush) {
      void this.pushNotificationSender.send(terminalPayload).catch((err) => {
        this.logger.warn(
          { err, terminalId: params.terminalId },
          "Failed to send push notification",
        );
      });
    }

    for (const [clientIndex, { ws }] of clientEntries.entries()) {
      const shouldNotify = clientIndex === plan.inAppRecipientIndex;
      const message = wrapSessionMessage({
        type: "terminal_attention_required",
        payload: {
          serverId: this.serverId,
          terminalId: params.terminalId,
          cwd: params.cwd,
          ...(workspaceId ? { workspaceId } : {}),
          reason: params.reason,
          title,
          body,
          shouldNotify,
        },
      });
      this.sendToClient(ws, message);
    }
  }
}

/**
 * Set by the Rust front (proxy.rs BROWSER_HEADER) when the client behind it sent an
 * `Origin`, which its own dial here does not carry. It only ever withdraws trust.
 */
const BROWSER_VIA_FRONT_HEADER = "x-frogg-browser";

interface SocketRequestMetadata {
  host?: string;
  origin?: string;
  browserViaFront?: boolean;
  userAgent?: string;
  remoteAddress?: string;
}

function createWebSocketConnectionIdentity(
  requestMetadata: SocketRequestMetadata,
  metadata: ExternalSocketMetadata | undefined,
): WebSocketConnectionIdentity {
  return {
    connectionId: `conn_${randomUUID().replaceAll("-", "")}`,
    transport: metadata?.transport ?? "direct",
    peer: resolveConnectionPeer(requestMetadata, metadata),
    browserOrigin: requestMetadata.origin !== undefined || requestMetadata.browserViaFront === true,
    ...(requestMetadata.host ? { host: requestMetadata.host } : {}),
    ...(requestMetadata.origin ? { origin: requestMetadata.origin } : {}),
    ...(requestMetadata.userAgent ? { userAgent: requestMetadata.userAgent } : {}),
    ...(requestMetadata.remoteAddress ? { remoteAddress: requestMetadata.remoteAddress } : {}),
    ...(metadata?.relayConnectionId ? { relayConnectionId: metadata.relayConnectionId } : {}),
    ...(metadata?.hubDaemonId ? { hubDaemonId: metadata.hubDaemonId } : {}),
  };
}

/**
 * A connection that may relay prompts for someone outside Frogg (`onBehalfOf`, the
 * Discord triage bridge): owner authority from the daemon's own local token, over
 * a direct loopback socket or local IPC, and not a browser. A paired device, the
 * password, a relay or hub link, or any remote peer never qualifies, so ordinary
 * clients cannot put a name on a message that is not theirs.
 */
export function isTrustedBridge(pending: {
  identity: Pick<WebSocketConnectionIdentity, "transport" | "peer" | "browserOrigin">;
  admission: SessionAdmission;
}): boolean {
  const { identity, admission } = pending;
  return (
    admission.registerVia === "local" &&
    resolveAdmissionRole(admission) === "owner" &&
    identity.transport === "direct" &&
    (identity.peer === "loopback" || identity.peer === "local_ipc") &&
    !identity.browserOrigin
  );
}

function sessionConnectionKey(principalId: string, clientId: string): string {
  return JSON.stringify([principalId, clientId]);
}

function toConnectionLogFields(identity: WebSocketConnectionIdentity): Record<string, string> {
  return {
    connectionId: identity.connectionId,
    transport: identity.transport,
    peer: identity.peer,
    ...(identity.host ? { host: identity.host } : {}),
    ...(identity.origin ? { origin: identity.origin } : {}),
    ...(identity.userAgent ? { userAgent: identity.userAgent } : {}),
    ...(identity.remoteAddress ? { remoteAddress: identity.remoteAddress } : {}),
    ...(identity.relayConnectionId ? { relayConnectionId: identity.relayConnectionId } : {}),
    ...(identity.hubDaemonId ? { hubDaemonId: identity.hubDaemonId } : {}),
    ...(identity.clientId ? { clientId: identity.clientId } : {}),
    ...(identity.sessionId ? { sessionId: identity.sessionId } : {}),
    ...(identity.appVersion ? { appVersion: identity.appVersion } : {}),
  };
}

function resolveConnectionPeer(
  requestMetadata: SocketRequestMetadata,
  metadata: ExternalSocketMetadata | undefined,
): WebSocketConnectionIdentity["peer"] {
  if (metadata !== undefined) return "external";
  if (!requestMetadata.remoteAddress) return "local_ipc";
  return isLoopbackAddress(requestMetadata.remoteAddress) ? "loopback" : "external";
}

function isLoopbackAddress(address: string): boolean {
  const normalized = address.toLowerCase();
  if (normalized === "::1" || normalized === "0:0:0:0:0:0:0:1") return true;
  const ipv4 = normalized.startsWith("::ffff:") ? normalized.slice("::ffff:".length) : normalized;
  return ipv4.startsWith("127.");
}

function extractSocketRequestMetadata(request: unknown): SocketRequestMetadata {
  if (!request || typeof request !== "object") {
    return {};
  }

  const record = request as {
    headers?: {
      host?: unknown;
      origin?: unknown;
      "user-agent"?: unknown;
      [BROWSER_VIA_FRONT_HEADER]?: unknown;
    };
    url?: unknown;
    socket?: {
      remoteAddress?: unknown;
    };
  };

  const host = typeof record.headers?.host === "string" ? record.headers.host : undefined;
  const origin = typeof record.headers?.origin === "string" ? record.headers.origin : undefined;
  const userAgent =
    typeof record.headers?.["user-agent"] === "string" ? record.headers["user-agent"] : undefined;
  const remoteAddress =
    typeof record.socket?.remoteAddress === "string" ? record.socket.remoteAddress : undefined;

  const browserViaFront = record.headers?.[BROWSER_VIA_FRONT_HEADER] !== undefined;
  return {
    ...(host ? { host } : {}),
    ...(origin ? { origin } : {}),
    ...(browserViaFront ? { browserViaFront } : {}),
    ...(userAgent ? { userAgent } : {}),
    ...(remoteAddress ? { remoteAddress } : {}),
  };
}

interface HostAuthority {
  hostname: string;
  port: string | null;
}

function stripIpv6Brackets(hostname: string): string {
  return hostname.startsWith("[") && hostname.endsWith("]") ? hostname.slice(1, -1) : hostname;
}

function parseHostAuthority(host: string): HostAuthority | null {
  const trimmed = host.trim();
  if (!trimmed) {
    return null;
  }

  if (trimmed.startsWith("[")) {
    const end = trimmed.indexOf("]");
    if (end === -1) {
      return null;
    }
    const hostname = stripIpv6Brackets(trimmed.slice(0, end + 1)).toLowerCase();
    const rest = trimmed.slice(end + 1);
    if (!rest) {
      return { hostname, port: null };
    }
    if (!rest.startsWith(":")) {
      return null;
    }
    const port = rest.slice(1);
    return port ? { hostname, port } : null;
  }

  const firstColon = trimmed.indexOf(":");
  if (firstColon === -1) {
    return { hostname: trimmed.toLowerCase(), port: null };
  }
  if (trimmed.indexOf(":", firstColon + 1) !== -1) {
    return { hostname: trimmed.toLowerCase(), port: null };
  }
  const hostname = trimmed.slice(0, firstColon).toLowerCase();
  const port = trimmed.slice(firstColon + 1);
  return hostname && port ? { hostname, port } : null;
}

function defaultPortForOriginProtocol(protocol: string): string | null {
  if (protocol === "http:") {
    return "80";
  }
  if (protocol === "https:") {
    return "443";
  }
  return null;
}

function isLoopbackAlias(hostname: string): boolean {
  const normalized = stripIpv6Brackets(hostname).toLowerCase();
  if (normalized === "localhost" || normalized.endsWith(".localhost")) {
    return true;
  }
  if (normalized === "::1" || normalized === "0:0:0:0:0:0:0:1") {
    return true;
  }
  return /^127(?:\.\d{1,3}){3}$/.test(normalized);
}

export function isWebSocketSameOrigin(
  origin: string | undefined,
  requestHost: string | null,
): boolean {
  if (!origin || !requestHost) {
    return false;
  }

  if (origin === `http://${requestHost}` || origin === `https://${requestHost}`) {
    return true;
  }

  let originUrl: URL;
  try {
    originUrl = new URL(origin);
  } catch {
    return false;
  }
  const originPort = originUrl.port || defaultPortForOriginProtocol(originUrl.protocol);
  if (!originPort) {
    return false;
  }

  const requestAuthority = parseHostAuthority(requestHost);
  if (!requestAuthority) {
    return false;
  }
  const requestPort = requestAuthority.port || defaultPortForOriginProtocol(originUrl.protocol);
  if (originPort !== requestPort) {
    return false;
  }

  return isLoopbackAlias(originUrl.hostname) && isLoopbackAlias(requestAuthority.hostname);
}

function selectWebSocketProtocol(protocols: Set<string>, needsBearer: boolean): string | false {
  if (!needsBearer) {
    return protocols.values().next().value ?? false;
  }

  for (const protocol of protocols) {
    const token = extractWsBearerToken(protocol);
    if (token !== null) {
      return protocol;
    }
  }

  return false;
}

function stringifyCloseReason(reason: unknown): string | null {
  if (typeof reason === "string") {
    return reason.length > 0 ? reason : null;
  }
  if (Buffer.isBuffer(reason)) {
    const text = reason.toString();
    return text.length > 0 ? text : null;
  }
  if (reason == null) {
    return null;
  }
  const text = String(reason);
  return text.length > 0 ? text : null;
}

function getControlRpcLogInfo(
  message: Extract<WSInboundMessage, { type: "session" }>["message"],
): { requestType: string; requestId: string; reason?: string } | null {
  if (message.type === "shutdown_server_request") {
    return {
      requestType: message.type,
      requestId: message.requestId,
      reason: CLIENT_SHUTDOWN_RPC_REASON,
    };
  }
  if (message.type === "restart_server_request") {
    const reason = normalizeClientRestartRpcReason(message.reason);
    return {
      requestType: message.type,
      requestId: message.requestId,
      reason,
    };
  }
  if (message.type === "daemon.update.request") {
    return {
      requestType: message.type,
      requestId: message.requestId,
      reason: "daemon_update",
    };
  }
  return null;
}

function extractRequestInfoFromUnknownWsInbound(
  payload: unknown,
): { requestId: string; requestType?: string } | null {
  if (!payload || typeof payload !== "object") {
    return null;
  }

  const record = payload as {
    type?: unknown;
    requestId?: unknown;
    message?: unknown;
  };

  // Session-wrapped messages
  if (record.type === "session" && record.message && typeof record.message === "object") {
    const msg = record.message as { requestId?: unknown; type?: unknown };
    if (typeof msg.requestId === "string") {
      return {
        requestId: msg.requestId,
        ...(typeof msg.type === "string" ? { requestType: msg.type } : {}),
      };
    }
  }

  // Non-session messages (future-proof)
  if (typeof record.requestId === "string") {
    return {
      requestId: record.requestId,
      ...(typeof record.type === "string" ? { requestType: record.type } : {}),
    };
  }

  return null;
}

/** The hello Node's relationship controller makes for a Hub on the legacy wire. */
function frontHubHello(daemonId: string): WSHelloMessage {
  return {
    type: "hello",
    clientId: `hub:${daemonId}`,
    clientType: "hub",
    protocolVersion: 1,
  };
}
