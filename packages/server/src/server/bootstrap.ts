import { createWorkspaceArchiveViewService } from "./session/workspace-archive/workspace-archive-view-service.js";
import { FRONT_QUERY_PREFIX, isFrontQuery, takeFrontChannelSecret } from "./front-channel.js";
import { brand } from "@frogg/branding";
import { pairingScheme } from "@frogg/branding/identity";
import { DaemonHomeGuard, promptImagesRoot } from "./file-explorer/daemon-home-guard.js";
import express from "express";
import { parseDaemonPermissions } from "./authorization/index.js";
import { createServer as createHTTPServer, type IncomingMessage, type ServerResponse } from "http";
import { constants, existsSync, mkdirSync, unlinkSync, writeFileSync } from "fs";
import { open, rm } from "fs/promises";
import { randomUUID } from "node:crypto";
import { daemonHostname as getHostname } from "./daemon-hostname.js";
import path from "node:path";
import { StreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/streamableHttp.js";
import type { Logger } from "pino";
import { z } from "zod";
import { createBranchChangeRouteHandler } from "./script-route-branch-handler.js";

import { parseListenString, type ListenTarget } from "./listen-target.js";

export { parseListenString, type ListenTarget } from "./listen-target.js";
import { createExecutionHttpServer } from "./execution-service/http-server.js";

function resolveBoundListenTarget(
  listenTarget: ListenTarget,
  httpServer: ReturnType<typeof createHTTPServer>,
): ListenTarget {
  if (listenTarget.type !== "tcp") {
    return listenTarget;
  }

  const address = httpServer.address();
  if (!address || typeof address === "string") {
    throw new Error("HTTP server did not expose a TCP address after listening");
  }

  return {
    type: "tcp",
    host: listenTarget.host,
    port: address.port,
  };
}

function formatListenTarget(listenTarget: ListenTarget | null): string | null {
  if (!listenTarget) {
    return null;
  }
  if (listenTarget.type === "tcp") {
    return `${listenTarget.host}:${listenTarget.port}`;
  }
  return listenTarget.path;
}

export async function fanOutReconciledWorkspaceUpdates(input: {
  sessions: Iterable<{
    syncWorkspaceGitObserversForExternalWorkspaceIds(workspaceIds: Iterable<string>): Promise<void>;
    emitWorkspaceUpdatesForExternalWorkspaceIds(workspaceIds: Iterable<string>): Promise<void>;
  }>;
  workspaceIds: readonly string[];
  logger: Pick<Logger, "warn">;
}): Promise<void> {
  await Promise.all(
    Array.from(input.sessions, async (session) => {
      try {
        await session.syncWorkspaceGitObserversForExternalWorkspaceIds(input.workspaceIds);
      } catch (error) {
        input.logger.warn(
          { err: error },
          "Failed to sync workspace Git observers after reconciliation",
        );
      }
      try {
        await session.emitWorkspaceUpdatesForExternalWorkspaceIds(input.workspaceIds);
      } catch (error) {
        input.logger.warn({ err: error }, "Failed to emit workspace updates after reconciliation");
      }
    }),
  );
}

import { VoiceAssistantWebSocketServer } from "./websocket-server.js";
import { WorkspaceSetupRuntime } from "./workspace-setup-runtime.js";
import { createWorkspaceLabelService } from "./workspace-labels/index.js";
import { ProjectTodoService } from "./project-todos/service.js";
import { createGitHubService } from "../services/github-service.js";
import { createFroggWorktree as createRegisteredFroggWorktree } from "./frogg-worktree-service.js";
import { createWorkspaceProvisioningService } from "./session/workspace-provisioning/workspace-provisioning-service.js";
import { createFroggWorktreeWorkflow } from "./worktree-session.js";
import { DownloadTokenStore } from "./file-download/token-store.js";
import type { OpenAiSpeechProviderConfig } from "./speech/providers/openai/config.js";
import type { LocalSpeechProviderConfig } from "./speech/providers/local/config.js";
import type { RequestedSpeechProviders } from "./speech/speech-types.js";
import { createSpeechService, type SpeechService } from "./speech/speech-runtime.js";
import { mountNotificationAudioRoute } from "./notifications/audio-route.js";
import {
  createSpokenAlertService,
  isSpokenNotificationsEnabled,
} from "./notifications/spoken-alerts.js";
import { createTtsCache } from "./notifications/tts-cache.js";
import {
  COMPANION_PLUGIN_ID,
  applyCompanionPluginGate,
  resolveCompanionCapability,
} from "./companion/capability.js";
import {
  resolveCompanionModelConfig,
  isCompanionNativeVoiceAvailable,
  resolveCompanionModelInputs,
} from "./companion/model-config.js";
import { createCompanionFillerBank } from "./companion/fillers.js";
import { CompanionNotebookStore, companionNotebookPath } from "./companion/store.js";
import { createCompanionTools } from "./companion/tools/index.js";
import { createCompanionSubagentRunner } from "./companion/tools/thinking.js";
import { createCompanionBackendFactory } from "./companion/backends/create-backend.js";
import { CompanionMessageReceipts } from "./companion/message-receipts.js";
import { CompanionDeferredJobs } from "./companion/deferred-jobs.js";
import { watchCompanionAgent } from "./companion/watch-agent.js";
import type { CompanionGate, CompanionRuntime } from "./companion/session.js";
import { resolveChatsRoot } from "./agent/chat-profile.js";
import { AgentManager } from "./agent/agent-manager.js";
import { AgentStorage } from "./agent/agent-storage.js";
import type { ProviderSnapshotManager } from "./agent/provider-snapshot-manager.js";
import {
  collectMidTurnAgentIds,
  DAEMON_RESTART_INTERRUPT_REASON,
  resumeInterruptedAgents,
} from "./agent/interrupted-turns.js";
import { attachAgentStoragePersistence } from "./persistence-hooks.js";
import { createAgentMcpServer } from "./agent/mcp-server.js";
import { dispatchMcpMessage } from "./agent/mcp-front-dispatch.js";
import { JSONRPCMessageSchema } from "@modelcontextprotocol/sdk/types.js";
import {
  createFroggToolCatalog,
  type FroggToolHostDependencies,
} from "./agent/tools/frogg-tools.js";
import type { FroggToolRuntimeContext } from "./agent/tools/types.js";
import { createAgentProviderRuntime } from "./agent/provider-runtime.js";
import { bootstrapWorkspaceRegistries } from "./workspace-registry-bootstrap.js";
import { WorkspaceReconciliationService } from "./workspace-reconciliation-service.js";
import {
  FileBackedProjectRegistry,
  FileBackedWorkspaceRegistry,
  type WorkspaceArchiveContext,
} from "./workspace-registry.js";
import { CheckoutDiffManager } from "./checkout-diff-manager.js";
import { DaemonConfigStore, type MutableDaemonConfig } from "./daemon-config-store.js";
import { createFroggWorktreeCommand } from "./worktree/commands.js";
import { removeRetiredSkills } from "./retired-skills.js";
import { SkillCatalog } from "./skills/catalog.js";
import {
  resolveConfigFromPersisted,
  resolvePairingBaseUrl,
  type CliConfigOverrides,
} from "./config.js";
import { BrowserToolsBroker } from "./browser-tools/broker.js";
import { DaemonConfigBrowserToolsPolicy } from "./browser-tools/policy.js";
import { WorkspaceGitServiceImpl } from "./workspace-git-service.js";
import { resolveWorkspaceIdForPath } from "./resolve-workspace-id-for-path.js";
import {
  archiveByScope,
  archivePersistedWorkspaceRecord,
  killTerminalsForWorkspace,
  type ActiveWorkspaceRef,
} from "./workspace-archive-service.js";
import { setupAutoArchiveOnMerge } from "./auto-archive-on-merge/index.js";
import { startAutoArchiveIdleSweep } from "./auto-archive-idle/index.js";
import { setupUsageLimitAutoResume } from "./agent/usage-limit-auto-resume.js";
import { createUsageStatsReporter } from "./usage-stats/reporter.js";
import { createTailscaleMonitor } from "./tailscale/node-status.js";
import { maybeAutoCleanCut, type AutoCleanCutDeps } from "./agent/auto-clean-cut.js";
import { sendPromptToAgent } from "./agent/agent-prompt.js";
import { PluginService } from "./plugins/plugin-service.js";
import {
  registerFrontPluginRoutes,
  type FrontPluginFeatures,
} from "./plugins/front-plugin-routes.js";
import { agentConnectorSummary } from "./plugins/agent-connectors.js";
import { createPluginSpeechBridge } from "./plugins/speech-bridge.js";
import { createPluginAgentBridge } from "./plugins/agent-bridge.js";
import { createPluginTodosBridge, createPluginWorkspacesBridge } from "./plugins/host-bridges.js";
import { PLUGIN_HOST_FEATURES } from "./plugins/host-features.js";
import {
  wrapSessionMessage,
  type SessionOutboundMessage,
  type WorkspaceScriptPayload,
} from "./messages.js";
import { createFrontWorkspaceScriptsForEnv } from "./front-workspace-scripts.js";
import { resolveServiceBindHost } from "./workspace-service-env.js";
import type { TerminalManager } from "../terminal/terminal-manager.js";
import { createConfiguredTerminalManager } from "../terminal/terminal-manager-factory.js";
import { applyTerminalAgentHookSetting } from "../terminal/agent-hooks/terminal-agent-hook-setting.js";
import { loadOrCreateDaemonKeyPair } from "./daemon-keypair.js";
import { buildRelayConnectorUrl, createRelayRuntime, type RelayRuntime } from "./relay-runtime.js";
import { startRelayTransport, type RelayHttpRequestFrame } from "./relay-transport.js";
import { createNativePushOutbox } from "./push/native-push-outbox.js";
import {
  createRegistryWriteOutbox,
  rustOwnsWorkspaceRegistry,
  type RegistryFile,
} from "./workspace-registry-delegate.js";
import { type ConnectorService, LOCAL_CONNECTOR_PREFIX } from "./connector/connector-service.js";
import { createConnectorMcpServer } from "./connector/connector-mcp-server.js";
import {
  createNodeConnectorService,
  rustFrontOwnsConnector,
  serveConnectorRelayFrame,
} from "./connector/connector-front.js";
import type { PushNotificationSender } from "./push/index.js";
import { getOrCreateServerId } from "./server-id.js";
import { resolveDaemonVersion } from "./daemon-version.js";
import { isStableVersion } from "@frogg/protocol/release-version";
import type { AgentClient, AgentProvider } from "./agent/agent-sdk-types.js";
import type {
  FirstAgentContext,
  HostSettingsSection,
  TerminalProfile,
} from "@frogg/protocol/messages";
import type {
  AgentProviderRuntimeSettingsMap,
  ProviderOverride,
} from "./agent/provider-launch-config.js";
import {
  loadPersistedConfig,
  savePersistedConfig,
  type PersistedConfig,
} from "./persisted-config.js";
import { createServiceProxySubsystem, type ServiceProxySubsystem } from "./service-proxy.js";
import { releaseWorkspaceServicePortPlan } from "./workspace-service-port-registry.js";
import { ScriptHealthMonitor } from "./script-health-monitor.js";
import { createScriptStatusEmitter } from "./script-status-projection.js";
import { WorkspaceScriptRuntimeStore } from "./workspace-script-runtime-store.js";
import { createWorkspaceScriptsService } from "./session/workspace-scripts/workspace-scripts-service.js";
import { spawnWorkspaceScript } from "./worktree-bootstrap.js";
import {
  createManagedProcessRegistry,
  createSystemManagedProcessTable,
  type ManagedProcessRegistry,
} from "./managed-processes/managed-processes.js";
import { terminateWithTreeKill } from "../utils/tree-kill.js";
import {
  DEFAULT_ALLOW_PAIRING_HOSTNAME,
  isHostnameAllowed,
  type HostnamesConfig,
} from "./hostnames.js";
import {
  createServiceProxyAuthorizer,
  createRequireBearerMiddleware,
  authorizeAgentMcpRequest,
  extractHttpBearerToken,
  hasRealCredential,
  requestNeedsBearer,
  type DaemonAuthConfig,
} from "./auth.js";
import { createAuthFailureLimiter } from "./auth-rate-limit.js";
import type { WebUiGate } from "./web-ui.js";
import { createAccessPolicy, DEFAULT_TRUST_LAN, isLoopbackIp } from "./access-policy.js";
import { computeSecurityPosture, updateAcknowledgedFindings } from "./security-posture.js";
import { createClaimStore, isDaemonClaimed, type ClaimStore } from "./claim-store.js";
import { deviceRoleStoreFrom } from "./authorization/device-role-store.js";
import { createClaimOfferStore } from "./claim-offer-store.js";
import { buildDirectClaimOffer, type ClaimOfferSource } from "./claim-offer.js";
import { renderPairingQrSvg } from "./pairing-qr.js";
import { renderClaimGatePage } from "./claim-gate-page.js";
import { mountPairingCodeRoutes } from "./pairing-code-route.js";

import { createIdentityPreflightHandler, createIdentityRouteHandler } from "./identity-route.js";
import { mountSetupRoutes } from "./setup-routes.js";
import {
  createDeviceClaimHandler,
  mountDeviceAccessRoutes,
  createFrontDeviceAccessHandler,
  type ClaimScope,
  type DeviceAccessDependencies,
} from "./device-access-routes.js";
import { createPairingCodeStore, type PairingCodeStore } from "./pairing-code-store.js";
import { createDeviceAccessService } from "./device-access-service.js";
import { createPresenceService } from "./presence-service.js";
import { buildOfferEndpoints } from "./connection-offer.js";
import { createPairingRequestStore, type PairingRequestStore } from "./pairing-request-store.js";
import { createLocalTokenFile, type LocalTokenFile } from "./local-token.js";
import { WorkspaceAutoName } from "./workspace-auto-name.js";
import { createGitMutationService } from "./session/git-mutation/git-mutation-service.js";
import { workspaceIdsOnCheckout } from "./workspace-directory.js";
import { configureGitProcessPolicy } from "../utils/run-git-command.js";
import { resolveGitProcessPolicy } from "../utils/git-process-scheduler.js";
import { resolveFirstAgentPromptTitle } from "./agent/create-agent-title.js";
import {
  createAgentCommand,
  type CreateAgentCommandDependencies,
} from "./agent/create-agent/create.js";
import { archiveAgentCommand, cancelAgentRunCommand } from "./agent/lifecycle-command.js";
import { CreateAgentLifecycleDispatch } from "./agent/create-agent-lifecycle-dispatch.js";
import {
  HubRelationshipController,
  type HubRelationshipClock,
  type HubRelationshipRetryPolicy,
} from "./hub/relationship-controller.js";
import {
  DirectHubRelationshipRemote,
  type HubRelationshipRemote,
} from "./hub/relationship-remote.js";
import { DaemonExecutions } from "./hub/daemon-executions.js";
import {
  DaemonAutoUpdater,
  createFileAutoUpdateAttemptStore,
  DEFAULT_AUTO_UPDATE_CONFIG,
} from "./session/daemon/daemon-auto-updater.js";
import { describeDaemonInstall } from "./session/daemon/daemon-update-install.js";
import { DevDaemonService } from "./session/daemon/dev-daemon-service.js";
import { WEB_UI_DEFAULT_HOST, WebUiServer } from "./web-ui-server.js";
import { DaemonUpdateService } from "./session/daemon/daemon-update-service.js";
import { DaemonServiceInstaller } from "./session/daemon/daemon-service-installer.js";
import { StorageScanner } from "./host/storage-scan.js";
import { createHostResources } from "./host/host-resources.js";
import { sweepFroggDebris } from "./host/debris-sweep.js";
import { referencedWorktreePaths, startStaleWorktreeSweep } from "./host/worktree-inventory.js";
import { BranchHygieneService } from "./host/branch-hygiene.js";
import { StorageAlertMonitor } from "./host/storage-alerts.js";
import { ProviderAccountStore } from "./provider-accounts/provider-account-store.js";
import { resolveFroggWorktreesBaseRoot } from "../utils/worktree.js";
import { getActiveImageAttachmentDir } from "./agent/providers/provider-image-output.js";
import type {
  DaemonAutoUpdateConfig,
  MutableCleanCutConfig,
  MutableStorageAlertsConfig,
} from "@frogg/protocol/messages";
import {
  CreateAgentWorktreeTargetSchema,
  DEFAULT_STORAGE_ALERTS,
  SessionInboundMessageSchema,
  type CreateAgentWorktreeTarget,
} from "@frogg/protocol/messages";
import { toWorktreeWireError } from "./worktree-errors.js";

const MCP_DEBUG_BATCH_LIMIT = 10;

/** Every provider config dir: each default and every added account. */
function providerAccountDirs(froggHome: string): string[] {
  try {
    return new ProviderAccountStore({ froggHome })
      .list(undefined, { includeImplicitDefault: true })
      .map((account) => account.configDir);
  } catch {
    return [];
  }
}
const MCP_DEBUG_SECRET = "[redacted]";
const DOWNLOAD_OPEN_FLAGS =
  process.platform === "win32" ? constants.O_RDONLY : constants.O_RDONLY | constants.O_NOFOLLOW;

function formatHostForHttpUrl(host: string): string {
  return host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
}

function resolveAgentMcpClientHost(host: string): string {
  if (host === "0.0.0.0") {
    return "127.0.0.1";
  }
  if (host === "::" || host === "[::]") {
    return "::1";
  }
  return host;
}

function createAgentMcpBaseUrl(listenTarget: ListenTarget | null): string | null {
  if (!listenTarget || listenTarget.type !== "tcp") {
    return null;
  }
  const host = resolveAgentMcpClientHost(listenTarget.host);
  return new URL(
    "/mcp/agents",
    `http://${formatHostForHttpUrl(host)}:${listenTarget.port}`,
  ).toString();
}

function createTerminalActivityUrl(listenTarget: ListenTarget | null): string | null {
  if (!listenTarget || listenTarget.type !== "tcp") {
    return null;
  }
  const host = resolveAgentMcpClientHost(listenTarget.host);
  return new URL(
    "/api/terminal-activity",
    `http://${formatHostForHttpUrl(host)}:${listenTarget.port}`,
  ).toString();
}

const TerminalActivityReportSchema = z.object({
  terminalId: z.string().min(1),
  token: z.string().min(1),
  state: z.enum(["running", "idle", "needs-input"]),
});

const TERMINAL_ACTIVITY_STATE_MAP = {
  running: "working",
  idle: "idle",
  "needs-input": "attention",
} as const;

/**
 * Claim mode on an unclaimed daemon hands ownership to the first client that
 * reaches it, so say so loudly when that client could be anyone on the network.
 */
export function shouldWarnUnclaimedExposure(input: {
  claimMode: boolean;
  claimed: boolean;
  listenTarget: ListenTarget;
}): boolean {
  if (!input.claimMode || input.claimed) return false;
  if (input.listenTarget.type !== "tcp") return false;
  const host = input.listenTarget.host.replace(/^\[|\]$/g, "");
  return host !== "localhost" && !isLoopbackIp(host);
}

const LOOPBACK_REMOTE_ADDRESSES = new Set(["127.0.0.1", "::1", "::ffff:127.0.0.1"]);

function isLoopbackRemoteAddress(remoteAddress: string | undefined): boolean {
  return remoteAddress !== undefined && LOOPBACK_REMOTE_ADDRESSES.has(remoteAddress);
}

export function createTerminalActivityRouteHandler(
  terminalManager: TerminalManager,
): express.RequestHandler {
  return async (req, res) => {
    if (!isLoopbackRemoteAddress(req.socket.remoteAddress)) {
      res.status(403).json({ error: "Forbidden" });
      return;
    }

    const parsed = TerminalActivityReportSchema.safeParse(req.body);
    if (!parsed.success) {
      res.status(400).json({ error: "Invalid terminal activity report" });
      return;
    }

    const validation = terminalManager.validateTerminalActivityToken(
      parsed.data.terminalId,
      parsed.data.token,
    );
    if (validation !== "valid") {
      res.status(403).json({ error: "Forbidden" });
      return;
    }

    try {
      const updated = await terminalManager.setTerminalActivity(
        parsed.data.terminalId,
        TERMINAL_ACTIVITY_STATE_MAP[parsed.data.state],
      );
      if (!updated) {
        res.status(403).json({ error: "Forbidden" });
        return;
      }
      res.status(204).end();
    } catch {
      res.status(500).json({ error: "Failed to update terminal activity" });
    }
  };
}

function describeMcpRequest(value: unknown): Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    return { shape: value === null ? "null" : typeof value };
  }
  const request = value as Record<string, unknown>;
  return {
    shape: "request",
    ...(typeof request.jsonrpc === "string" ? { jsonrpc: request.jsonrpc } : {}),
    ...(typeof request.method === "string" ? { method: request.method } : {}),
    hasId: "id" in request,
    hasParams: "params" in request,
  };
}

function describeMcpDebugPayload(value: unknown): Record<string, unknown> {
  if (!Array.isArray(value)) return describeMcpRequest(value);
  const sampled = value.slice(0, MCP_DEBUG_BATCH_LIMIT).map(describeMcpRequest);
  return {
    shape: "batch",
    count: value.length,
    sampled,
    ...(sampled.length < value.length ? { skipped: value.length - sampled.length } : {}),
  };
}

export type FroggOpenAIConfig = OpenAiSpeechProviderConfig;
export type FroggLocalSpeechConfig = LocalSpeechProviderConfig;

export interface FroggSpeechSttLanguages {
  dictation: string;
  voice: string;
}

export interface FroggSpeechConfig {
  providers: RequestedSpeechProviders;
  /** Spoken agent alerts (TTS of attention notifications). Absent means off. */
  notifications?: { enabled: boolean };
  sttLanguages?: FroggSpeechSttLanguages;
  local?: FroggLocalSpeechConfig;
}

export type DaemonLifecycleIntent =
  | {
      type: "shutdown";
      clientId: string;
      requestId: string;
      reason: string;
    }
  | {
      type: "restart";
      clientId: string;
      requestId: string;
      reason: string;
    };

export interface FroggDaemonConfig {
  /** Internal transport boundary; never persisted or accepted from remote clients. */
  executionService?: { token: string; getPublicListen(): string };
  listen: string;
  /**
   * The address clients reach when a front (the Rust daemon, `apps/daemon-rs`) owns the
   * public listener and this worker binds a private loopback port behind it. Reported in
   * identity, status, self-update and connection offers instead of the bound address.
   */
  publicListen?: string;
  froggHome: string;
  daemonVersion?: string;
  desktopManaged?: boolean;
  worktreesRoot?: string;
  corsAllowedOrigins: string[];
  allowedHosts?: HostnamesConfig;
  hostnames?: HostnamesConfig;
  /**
   * Accept the brand's pairing hostname as a `Host` without listing it in
   * `hostnames`. Default `DEFAULT_ALLOW_PAIRING_HOSTNAME`.
   */
  allowPairingHostname?: boolean;
  /**
   * Host workspace dev servers bind to (`HOST` in their environment). Defaults
   * to the brand's `daemon.workspaceServicesBind`, which is loopback.
   */
  workspaceServicesBindHost?: string;
  trustedProxies?: true | string[];
  /** Treat private-network clients like loopback (self-hosting/security.mdx, "Access policy"). */
  trustLan?: boolean;
  /** LAN untrusted; the first client claims the unclaimed daemon. Overrides trustLan. */
  claimMode?: boolean;
  /** Who may claim in claim mode: any client, or loopback + local token only. Default any. */
  claimScope?: ClaimScope;
  mcpEnabled?: boolean;
  mcpInjectIntoAgents?: boolean;
  browserToolsEnabled?: boolean;
  git?: {
    maxProcessesPerSecond: number;
    maxProcessConcurrency: number;
  };
  autoArchiveAfterMerge?: boolean;
  /** Days after which not-running idle agents are archived; 0 is off. */
  autoArchiveIdleAgentsAfterDays?: number;
  /** Days an idle, clean, unreferenced worktree is kept; 0 disables the sweep. Default 7. */
  worktreeRetentionDays?: number;
  autoResumeOnUsageLimit?: boolean;
  archiveCleanup?: boolean;
  /** Opt-in usage statistics (config.json `daemon.usageStats`). */
  usageStats?: boolean;
  /** Clean cut settings: automatic triggers, idle thresholds and summariser models. */
  cleanCut?: MutableCleanCutConfig;
  /** `features.companion.model`; null means the backend default. */
  companionModel?: string | null;
  hostSettingsHiddenSections?: readonly HostSettingsSection[];
  /** Thresholds for the growing-storage alert. */
  storageAlerts?: MutableStorageAlertsConfig;
  autoUpdate?: DaemonAutoUpdateConfig;
  enableTerminalAgentHooks?: boolean;
  appendSystemPrompt?: string;
  terminalProfiles?: TerminalProfile[];
  staticDir: string;
  mcpDebug: boolean;
  isDev?: boolean;
  agentClients: Partial<Record<AgentProvider, AgentClient>>;
  agentStoragePath: string;
  relayEnabled?: boolean;
  relayEnabledMutable?: boolean;
  relayEndpointMutable?: boolean;
  relayEndpoint?: string;
  relayPublicEndpoint?: string;
  relayUseTls?: boolean;
  relayPublicUseTls?: boolean;
  serviceProxy?: {
    publicBaseUrl: string | null;
    standaloneListen: string | null;
  };
  webUi?: {
    enabled: boolean;
    enabledPinned?: boolean;
    distDir: string | null;
    host?: string;
    port?: number;
  };
  appBaseUrl?: string;
  auth?: DaemonAuthConfig;
  openai?: FroggOpenAIConfig;
  speech?: FroggSpeechConfig;
  voiceLlmProvider?: AgentProvider | null;
  voiceLlmProviderExplicit?: boolean;
  voiceLlmModel?: string | null;
  dictationFinalTimeoutMs?: number;
  downloadTokenTtlMs?: number;
  agentProviderSettings?: AgentProviderRuntimeSettingsMap;
  providerCatalogRefreshTimeoutMs?: number;
  metadataGeneration?: {
    providers?: Array<{
      provider: string;
      model?: string;
      thinkingOptionId?: string;
    }>;
  };
  providerOverrides?: Record<string, ProviderOverride>;
  log?: PersistedConfig["log"];
  onLifecycleIntent?: (intent: DaemonLifecycleIntent) => void;
  pushNotificationSender?: PushNotificationSender;
  managedProcesses?: ManagedProcessRegistry;
  configReload?: {
    env: NodeJS.ProcessEnv;
    cli?: CliConfigOverrides;
    overrideControlledPaths: string[];
    relayEnabledFallback: boolean;
    startupPersisted: PersistedConfig;
  };
}

export interface FroggDaemon {
  config: FroggDaemonConfig;
  agentManager: AgentManager;
  agentStorage: AgentStorage;
  terminalManager: TerminalManager;
  serviceProxy: ServiceProxySubsystem;
  scriptRuntimeStore: WorkspaceScriptRuntimeStore;
  browserToolsBroker: BrowserToolsBroker;
  claimStore: ClaimStore;
  pairingCodes: PairingCodeStore;
  pairingRequests: PairingRequestStore;
  localToken: LocalTokenFile;
  start(): Promise<void>;
  stop(): Promise<void>;
  getListenTarget(): ListenTarget | null;
}

export interface FroggDaemonDependencies {
  hubRelationshipRemote?: HubRelationshipRemote;
  hubRelationshipClock?: HubRelationshipClock;
  hubRelationshipRetryPolicy?: HubRelationshipRetryPolicy;
  createHubDaemonId?: () => string;
  serverFeatureOverrides?: {
    daemonStatusRpc?: boolean;
    relayConfig?: boolean;
  };
}

function createBootstrapManagedProcessRegistry(
  config: Pick<FroggDaemonConfig, "froggHome" | "managedProcesses">,
  logger: Logger,
): ManagedProcessRegistry {
  if (config.managedProcesses) {
    return config.managedProcesses;
  }

  return createManagedProcessRegistry({
    froggHome: config.froggHome,
    processTable: createSystemManagedProcessTable(),
    terminateProcess: terminateWithTreeKill,
    logger,
  });
}

async function reconcileManagedProcessLedger(
  managedProcesses: ManagedProcessRegistry,
  logger: Logger,
): Promise<void> {
  const reapResult = await managedProcesses.reapStale();
  if (reapResult.checked > 0 || reapResult.errors.length > 0) {
    logger.info(reapResult, "Managed helper process ledger reconciled");
  }
}

function createWebUiServer(input: {
  config: FroggDaemonConfig;
  logger: Logger;
  daemonPort: () => number | null;
  gate: WebUiGate;
  trustProxy: () => unknown;
}): WebUiServer {
  const { config, logger } = input;
  const webUi = config.webUi;
  const enabledPinned = webUi?.enabledPinned ?? false;
  return new WebUiServer({
    logger,
    distDir: webUi?.distDir ?? null,
    port: webUi?.port ?? brand.webPort,
    daemonPort: input.daemonPort,
    label: getHostname(),
    gate: input.gate,
    trustProxy: input.trustProxy,
    settings: {
      startOnLaunch: webUi?.enabled ?? false,
      host: webUi?.host ?? WEB_UI_DEFAULT_HOST,
    },
    startOnLaunchPinned: enabledPinned,
    saveSettings: (settings) => {
      const persisted = loadPersistedConfig(config.froggHome, logger);
      savePersistedConfig(
        config.froggHome,
        {
          ...persisted,
          features: {
            ...persisted.features,
            webUi: {
              ...persisted.features?.webUi,
              ...(enabledPinned ? {} : { enabled: settings.startOnLaunch }),
              host: settings.host,
            },
          },
        },
        logger,
      );
    },
  });
}

/**
 * The claim page replaces the app while nobody can authenticate yet (no
 * password, no paired device), for every visitor: loopback included, because
 * the app cannot connect until its device is registered.
 */
function createClaimGate(input: {
  auth: DaemonAuthConfig;
  claimStore: ClaimStore;
  offerSource: ClaimOfferSource;
  daemonVersion: string;
}): WebUiGate {
  const { auth, claimStore, offerSource } = input;
  return {
    shouldGate: () => !auth.password && !claimStore.isClaimed(),
    render: async (req) => {
      const requestHost = typeof req.headers.host === "string" ? req.headers.host : undefined;
      const built = buildDirectClaimOffer(offerSource, {
        requestHost,
        useTls: req.protocol === "https",
      });
      return renderClaimGatePage({
        hostname: offerSource.hostname,
        serverId: offerSource.serverId,
        version: input.daemonVersion,
        pairingUrl: built.url,
        qrSvg: await renderPairingQrSvg(built.url),
        expiresAt: built.expiresAt,
        endpoints: built.endpoints,
      });
    },
  };
}

/**
 * `trustLan` rides along in the mutable config (the schema passes unknown keys
 * through) so `frogg daemon trust-lan` and `frogg daemon reload` apply it live.
 */
function readMutableTrustLan(config: MutableDaemonConfig): boolean {
  const value = (config as Record<string, unknown>).trustLan;
  return typeof value === "boolean" ? value : DEFAULT_TRUST_LAN;
}

/** Warning findings an owner marked as intended (`daemon.security.acknowledgedFindings`). */
function loadAcknowledgedSecurityFindings(froggHome: string, logger: Logger): Set<string> {
  const persisted = loadPersistedConfig(froggHome, logger);
  return new Set(persisted.daemon?.security?.acknowledgedFindings ?? []);
}

function saveAcknowledgedSecurityFindings(froggHome: string, ids: string[], logger: Logger): void {
  const persisted = loadPersistedConfig(froggHome, logger);
  savePersistedConfig(
    froggHome,
    {
      ...persisted,
      daemon: {
        ...persisted.daemon,
        security: {
          ...persisted.daemon?.security,
          acknowledgedFindings: ids.length > 0 ? ids : undefined,
        },
      },
    },
    logger,
  );
}

/**
 * `claimMode` rides along in the mutable config the same way, so flipping it
 * with `frogg daemon claim-mode` or the settings RPC applies without a restart.
 */
function readMutableClaimMode(config: MutableDaemonConfig): boolean {
  const value = (config as Record<string, unknown>).claimMode;
  return typeof value === "boolean" ? value : false;
}

/**
 * After an access-settings change, whether sessions that connected without a
 * device credential have to be dropped. Claim mode always forces LAN trust off
 * (see `createAccessPolicy`), so either of the two settling on "no untrusted
 * client may stay" evicts them; otherwise they keep the trust they had.
 */
export function shouldDropCredentiallessSessions(settings: {
  trustLan: boolean;
  claimMode: boolean;
}): boolean {
  return settings.claimMode || !settings.trustLan;
}

function configuredTrustLan(config: Pick<FroggDaemonConfig, "trustLan">): boolean {
  return config.trustLan ?? DEFAULT_TRUST_LAN;
}

function resolveExpressTrustProxySetting(config: FroggDaemonConfig): true | string[] {
  return config.trustedProxies ?? ["loopback"];
}

function resolveAutoUpdate(config: FroggDaemonConfig): DaemonAutoUpdateConfig {
  return config.autoUpdate ?? DEFAULT_AUTO_UPDATE_CONFIG;
}

const BRAND_PAIRING_URL = brand.services.pairingUrl ?? "";

function createInitialMutableRelayConfig(
  config: FroggDaemonConfig,
): NonNullable<MutableDaemonConfig["relay"]> {
  return {
    enabled: config.relayEnabled ?? true,
    endpoint: config.relayEndpoint ?? "",
    useTls: config.relayUseTls ?? true,
    endpointMutable: config.relayEndpointMutable ?? true,
  };
}

export function createInitialMutableDaemonConfig(config: FroggDaemonConfig): MutableDaemonConfig {
  const providers = config.providerOverrides ?? {};

  const initialConfig: MutableDaemonConfig = {
    relay: createInitialMutableRelayConfig(config),
    mcp: {
      enabled: config.mcpEnabled ?? true,
      injectIntoAgents: config.mcpInjectIntoAgents ?? true,
    },
    ...(config.hostnames !== undefined ? { hostnames: config.hostnames } : {}),
    cors: { allowedOrigins: config.corsAllowedOrigins },
    trustedProxies: config.trustedProxies ?? ["loopback"],
    trustLan: configuredTrustLan(config),
    claimMode: config.claimMode ?? false,
    git: config.git ?? resolveGitProcessPolicy({ env: process.env }),
    app: { baseUrl: config.appBaseUrl ?? BRAND_PAIRING_URL },
    ...(config.providerCatalogRefreshTimeoutMs !== undefined
      ? { catalogRefreshTimeoutMs: config.providerCatalogRefreshTimeoutMs }
      : {}),
    browserTools: { enabled: config.browserToolsEnabled ?? false },
    providers,
    metadataGeneration: {
      providers: config.metadataGeneration?.providers ?? [],
    },
    autoArchiveAfterMerge: config.autoArchiveAfterMerge ?? false,
    autoArchiveIdleAgentsAfterDays: config.autoArchiveIdleAgentsAfterDays ?? 0,
    autoResumeOnUsageLimit: config.autoResumeOnUsageLimit ?? true,
    archiveCleanup: config.archiveCleanup ?? true,
    usageStats: config.usageStats ?? false,
    cleanCut: resolveInitialCleanCut(config),
    companionModel: config.companionModel ?? null,
    hostSettings: {
      hiddenSections: [...(config.hostSettingsHiddenSections ?? brand.hostSettings.hiddenSections)],
    },
    storage: { alerts: config.storageAlerts ?? DEFAULT_STORAGE_ALERTS },
    autoUpdate: resolveAutoUpdate(config),
    enableTerminalAgentHooks: config.enableTerminalAgentHooks ?? false,
    appendSystemPrompt: config.appendSystemPrompt ?? "",
  };

  if (config.terminalProfiles !== undefined) {
    initialConfig.terminalProfiles = config.terminalProfiles;
  }

  return initialConfig;
}

/** The effective alert thresholds, defaulted for a config written before they existed. */
function resolveStorageAlerts(config: MutableDaemonConfig): MutableStorageAlertsConfig {
  return { ...DEFAULT_STORAGE_ALERTS, ...config.storage?.alerts };
}

/** Both automatic triggers on and no overrides when the launcher resolved none. */
function resolveInitialCleanCut(config: FroggDaemonConfig): MutableCleanCutConfig {
  return (
    config.cleanCut ?? {
      auto: { usageLimit: true, daemonRestart: true },
      providers: {},
    }
  );
}

/**
 * Node reconciles on its own, unless the Rust front owns the registry
 * (`FROGG_RS_NATIVE_WORKSPACES`): then the front reconciles and writes, and Node only forwards
 * the project updates its reloads publish and drops the runtime of workspaces it archived.
 */
async function startWorkspaceReconciliation(input: {
  reconciliation: WorkspaceReconciliationService;
  frontOwnsRegistry: boolean;
  workspaceRegistry: {
    subscribeToMutations?: (
      listener: (mutation: { kind: string; workspaceId: string }) => void,
    ) => () => void;
  } | null;
  teardownArchivedWorkspaceRuntime: (workspaceId: string) => void;
  logger: Logger;
}): Promise<void> {
  if (input.frontOwnsRegistry) {
    input.reconciliation.startObserving();
    input.workspaceRegistry?.subscribeToMutations?.((mutation) => {
      if (mutation.kind === "archive") input.teardownArchivedWorkspaceRuntime(mutation.workspaceId);
    });
    return;
  }
  await input.reconciliation.start();
  void input.reconciliation.reconcileNow().catch((error) => {
    input.logger.warn({ err: error }, "Initial workspace reconciliation failed");
  });
}

/**
 * The Claude connector's local routes (`/connector/*` and its RFC 8414/9728 discovery paths).
 * With native agents the Rust front serves them (apps/daemon-rs/src/connector) and this worker
 * mounts nothing.
 */
function mountNodeConnectorRoutes(app: express.Express, handler: express.RequestHandler): void {
  if (rustFrontOwnsConnector()) return;
  const connectorRaw = express.raw({ type: () => true, limit: "1mb" });
  app.all(`${LOCAL_CONNECTOR_PREFIX}/*`, connectorRaw, handler);
  app.get(/^\/\.well-known\/oauth-[a-z-]+\/connector(\/.*)?$/, handler);
}

/** With native agents the Rust front owns the Hub relationship and its socket (`hubexec`). */
function rustFrontOwnsHub(): boolean {
  return process.env.FROGG_RS_NATIVE_AGENTS === "1";
}

async function startNodeHubRelationships(controller: HubRelationshipController): Promise<void> {
  if (rustFrontOwnsHub()) return;
  await controller.start();
}

/**
 * A permission change of the relationship the front owns reaches the Hub's attached
 * session here (`updateAttachedPermissions`).
 */
function registerFrontHubRoutes(
  app: express.Express,
  authConfig: DaemonAuthConfig | undefined,
  getWsServer: () => VoiceAssistantWebSocketServer | null,
): void {
  app.post(`${FRONT_QUERY_PREFIX}hub-permissions`, express.json(), (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const body = (req.body ?? {}) as {
      principalId?: unknown;
      permissions?: unknown;
    };
    const permissions = Array.isArray(body.permissions)
      ? body.permissions.filter((value): value is string => typeof value === "string")
      : [];
    if (typeof body.principalId !== "string") {
      res.status(400).json({ error: "principalId is required" });
      return;
    }
    try {
      getWsServer()?.updatePrincipalPermissions(
        body.principalId,
        parseDaemonPermissions(permissions),
      );
      res.json({ ok: true });
    } catch (error) {
      res.status(400).json({
        error: error instanceof Error ? error.message : String(error),
      });
    }
  });
}

/** With native workspaces and agents the front's snapshot poller archives on merge itself. */
function setupAutoArchiveOnMergeUnlessNative(
  options: Parameters<typeof setupAutoArchiveOnMerge>[0],
): void {
  if (
    process.env.FROGG_RS_NATIVE_WORKSPACES === "1" &&
    process.env.FROGG_RS_NATIVE_AGENTS === "1"
  ) {
    return;
  }
  setupAutoArchiveOnMerge(options);
}

function idleSweepDays(days: number | undefined): number | undefined {
  return process.env.FROGG_RS_NATIVE_AGENTS === "1" ? undefined : days;
}

interface CompanionRuntimeDeps {
  config: FroggDaemonConfig;
  logger: Logger;
  speechService: SpeechService;
  agentManager: AgentManager;
  agentStorage: AgentStorage;
  workspaceRegistry: FileBackedWorkspaceRegistry;
  createAgentCommandDependencies: CreateAgentCommandDependencies;
  emitWorkspaceUpdatesExternal: (workspaceIds: Iterable<string>) => Promise<void>;
  providerSnapshotManager: ProviderSnapshotManager;
  daemonConfigStore: DaemonConfigStore;
  pluginService: PluginService;
  frontPluginFeatures: () => FrontPluginFeatures | null;
  onFrontPluginFeatures: (listener: () => void) => void;
}

/** The Companion's daemon-scoped runtime, or only its plugin gate when the front runs it. */
async function startCompanionRuntime(
  deps: CompanionRuntimeDeps,
): Promise<CompanionRuntime | CompanionGate> {
  const {
    config,
    logger,
    speechService,
    agentManager,
    agentStorage,
    workspaceRegistry,
    createAgentCommandDependencies,
    emitWorkspaceUpdatesExternal,
    providerSnapshotManager,
    daemonConfigStore,
    pluginService,
  } = deps;
  const gated = () =>
    applyCompanionPluginGate(
      { enabled: true, reason: "" },
      {
        unlocked:
          !pluginService.enabled ||
          (deps.frontPluginFeatures()?.companion ?? pluginService.isFeatureUnlocked("companion")),
        source: pluginService.featurePluginSource(COMPANION_PLUGIN_ID),
      },
    );
  // Native agents (FROGG_RS_NATIVE_AGENTS): the front runs the Companion. Node only reports
  // the plugin gate, which the front folds into its own capability.
  if (process.env.FROGG_RS_NATIVE_AGENTS === "1") {
    const gate: CompanionGate = { gateOnly: true, capability: gated() };
    const refresh = () => {
      const next = gated();
      if (next.enabled === gate.capability.enabled && next.reason === gate.capability.reason)
        return;
      gate.capability = next;
      gate.onCapabilityChange?.();
    };
    deps.onFrontPluginFeatures(refresh);
    pluginService.onEvent((event) => {
      if (event.type === "plugins.changed") refresh();
    });
    return gate;
  }
  const companionFillers = createCompanionFillerBank({
    cache: createTtsCache({ dir: path.join(config.froggHome, "tts-cache") }),
    resolveTts: () => speechService.resolveTts(),
    logger,
  });
  const companionPersisted = loadPersistedConfig(config.froggHome, logger);
  const companionModelInputs = await resolveCompanionModelInputs({
    env: process.env,
    persisted: companionPersisted,
  });
  // The plugin system starts after listen, so the Companion begins locked and unlocks on the
  // first plugins.changed once its plugin loads.
  let companionBaseCapability = resolveCompanionCapability(companionModelInputs);
  const gatedCompanionCapability = () =>
    applyCompanionPluginGate(companionBaseCapability, {
      // A build with plugins switched off keeps the Companion as a plain built-in.
      unlocked:
        !pluginService.enabled ||
        (deps.frontPluginFeatures()?.companion ?? pluginService.isFeatureUnlocked("companion")),
      source: pluginService.featurePluginSource(COMPANION_PLUGIN_ID),
    });
  const companion: CompanionRuntime = {
    speechReadiness: () => speechService.getReadiness().realtimeVoice,
    acceptedMessages: new CompanionMessageReceipts(
      path.join(config.froggHome, "companion", "messages.json"),
    ),
    cwd: config.froggHome,
    nativeVoicePreview: isCompanionNativeVoiceAvailable(companionModelInputs),
    capability: gatedCompanionCapability(),
    modelConfig: resolveCompanionModelConfig(companionModelInputs),
    notebook: new CompanionNotebookStore({
      filePath: companionNotebookPath(config.froggHome),
    }),
    fillers: companionFillers,
    createBackend: createCompanionBackendFactory(config.froggHome),
    createTools: ({ deferredJobs, logger: sessionLogger, endConversation, conversationId }) =>
      createCompanionTools({
        readTimeline: (agentId) => {
          const agent = agentManager.getAgent(agentId);
          if (!agent || agent.internal) throw new Error("Agent is unavailable");
          return agentManager.getTimeline(agentId);
        },
        agentManager,
        agentStorage,
        workspaceRegistry,
        deferredJobs,
        endConversation,
        conversationId,
        notebook: companion.notebook,
        logger: sessionLogger,
        createWorktreeWorkspace: async ({ fromWorkspaceId, title }) => {
          const source = await workspaceRegistry.get(fromWorkspaceId);
          if (!source) throw new Error("Workspace is unavailable");
          const result = await createFroggWorktreeCommand(
            {
              froggHome: config.froggHome,
              worktreesRoot: config.worktreesRoot,
              createFroggWorktreeWorkflow: createAgentCommandDependencies.createFroggWorktree,
            },
            {
              cwd: source.cwd,
              projectId: source.projectId,
              action: "branch-off",
              ...(title ? { title } : {}),
            },
          );
          if (!result.ok) throw result.cause;
          const workspace = result.createdWorktree.workspace;
          await emitWorkspaceUpdatesExternal([workspace.workspaceId]);
          return {
            workspaceId: workspace.workspaceId,
            title: workspace.title ?? null,
          };
        },
      }),
    runDeferredJob: createCompanionSubagentRunner({
      resolveWorkspaceCwd: async (workspaceId) => {
        const workspace = await workspaceRegistry.get(workspaceId);
        if (!workspace || workspace.archivedAt) throw new Error("Workspace is unavailable");
        return workspace.cwd;
      },
      agentManager,
      providerSnapshotManager,
      daemonConfig: () => ({
        metadataGeneration: daemonConfigStore.get().metadataGeneration,
      }),
      cwd: config.froggHome,
      logger,
    }),
  };

  let companionRefresh: Promise<void> | null = null;
  let companionRefreshedAt = 0;
  // A picked model should reach the next session, not wait out the cache.
  daemonConfigStore.onFieldChange("companionModel", () => {
    companionRefreshedAt = 0;
  });
  companion.refresh = async () => {
    if (companionRefresh) return companionRefresh;
    if (Date.now() - companionRefreshedAt < 15000) return;
    companionRefresh = (async () => {
      const inputs = await resolveCompanionModelInputs({
        env: process.env,
        persisted: loadPersistedConfig(config.froggHome, logger),
      });
      companion.nativeVoicePreview = isCompanionNativeVoiceAvailable(inputs);
      companion.modelConfig = resolveCompanionModelConfig(inputs);
      companionBaseCapability = resolveCompanionCapability(inputs);
      companion.capability = gatedCompanionCapability();
      companionRefreshedAt = Date.now();
    })();
    try {
      await companionRefresh;
    } finally {
      companionRefresh = null;
    }
  };
  deps.onFrontPluginFeatures(() => refreshCompanionGate());
  pluginService.onEvent((event) => {
    if (event.type === "plugins.changed") refreshCompanionGate();
  });
  function refreshCompanionGate(): void {
    const next = gatedCompanionCapability();
    if (
      next.enabled === companion.capability.enabled &&
      next.reason === companion.capability.reason &&
      next.plugin?.repoUrl === companion.capability.plugin?.repoUrl
    )
      return;
    companion.capability = next;
    companion.onCapabilityChange?.();
  }
  companion.jobs = new CompanionDeferredJobs({
    run: companion.runDeferredJob,
    logger,
    filePath: path.join(config.froggHome, "companion", "jobs.json"),
  });
  companion.watchAgent = (agentId, conversationId, workspaceId) => {
    if (!companion.jobs) return () => {};
    return watchCompanionAgent({
      agentManager,
      jobs: companion.jobs,
      agentId,
      conversationId,
      workspaceId,
    });
  };
  agentManager.subscribe(
    (event) => {
      if (event.type === "agent_state") companion.jobs?.observeAgent(event.agent);
    },
    { replayState: true },
  );
  return companion;
}

export async function createFroggDaemon(
  config: FroggDaemonConfig,
  rootLogger: Logger,
  dependencies: FroggDaemonDependencies = {},
): Promise<FroggDaemon> {
  configureGitProcessPolicy(config.git ?? resolveGitProcessPolicy({ env: process.env }));
  const logger = rootLogger.child({ module: "bootstrap" });
  const obsoleteTimelineDirectory = path.join(config.froggHome, "agent-timelines");
  await rm(obsoleteTimelineDirectory, { recursive: true, force: true }).catch((error) => {
    logger.warn(
      { err: error, path: obsoleteTimelineDirectory },
      "Failed to remove obsolete agent timeline data",
    );
  });
  const bootstrapStart = performance.now();
  const elapsed = () => `${(performance.now() - bootstrapStart).toFixed(0)}ms`;
  const daemonVersion = config.daemonVersion ?? resolveDaemonVersion(import.meta.url);
  const initialMutableConfig = createInitialMutableDaemonConfig(config);
  const daemonConfigStore = new DaemonConfigStore(config.froggHome, initialMutableConfig, logger, {
    relayEnabledMutable: config.relayEnabledMutable ?? true,
    relayEndpointMutable: config.relayEndpointMutable ?? true,
    startupPersisted: config.configReload?.startupPersisted,
    reloadSource: {
      resolve: (persisted) => {
        const reloaded = resolveConfigFromPersisted(config.froggHome, persisted, {
          env: config.configReload?.env ?? process.env,
          cli: config.configReload?.cli,
          relayEnabledFallback: config.configReload?.relayEnabledFallback,
        });
        return {
          mutable: createInitialMutableDaemonConfig(reloaded),
          overrideControlledPaths: reloaded.configReload?.overrideControlledPaths ?? [],
        };
      },
    },
  });
  void removeRetiredSkills()
    .then((removed) => {
      if (removed.length > 0) logger.info({ removed }, "Removed skills older daemons installed");
      return undefined;
    })
    .catch((error) => {
      logger.warn({ err: error }, "Failed to remove skills older daemons installed");
    });
  const browserToolsPolicy = new DaemonConfigBrowserToolsPolicy(daemonConfigStore);
  const browserToolsBroker = new BrowserToolsBroker({});

  const serverId = getOrCreateServerId(config.froggHome, { logger });
  const daemonKeyPair = await loadOrCreateDaemonKeyPair(config.froggHome, logger);
  // Paired principals/credentials and the first-run claim gate (getting-started/connect-and-pair.mdx).
  const claimStore = createClaimStore(config.froggHome);
  const claimOffers = createClaimOfferStore();
  const pairingCodes = createPairingCodeStore();
  const pairingRequests = createPairingRequestStore();
  // The local CLI and desktop shell read this 0600 file and send it as a
  // bearer, so privileged local routes need a credential rather than trusting
  // "the socket looked local".
  const localToken = createLocalTokenFile(config.froggHome);
  localToken.ensure();
  const authFailureLimiter = createAuthFailureLimiter();
  const authConfig: DaemonAuthConfig = {
    ...config.auth,
    limiter: authFailureLimiter,
    localToken,
    frontSecret: takeFrontChannelSecret(),
    access: createAccessPolicy({
      claimStore,
      getTrustedProxies: () => daemonConfigStore.get().trustedProxies ?? ["loopback"],
      getTrustLan: () => readMutableTrustLan(daemonConfigStore.get()),
      getClaimMode: () => readMutableClaimMode(daemonConfigStore.get()),
    }),
  };
  const managedProcesses = createBootstrapManagedProcessRegistry(config, logger);
  // Reconcile the helper-process ledger in the background so it never blocks the
  // daemon from coming up; terminating a live leftover can take a few seconds.
  // Best-effort, so a failure is logged here rather than crashing startup.
  void reconcileManagedProcessLedger(managedProcesses, logger).catch((error) => {
    logger.warn({ err: error }, "Failed to reconcile managed helper process ledger");
  });
  let relayRuntime: RelayRuntime | null = null;
  // FROGG_RS_NATIVE_PUSH: the front owns tokens and decides; Node queues its attention here.
  const nativePush =
    process.env.FROGG_RS_NATIVE_PUSH === "1" && authConfig.frontSecret
      ? createNativePushOutbox()
      : null;
  let connectorService: ConnectorService | null = null;
  // FROGG_RS_NATIVE_WORKSPACES: the front is the registry's single writer; Node queues its
  // record changes here (workspace-registry-delegate.ts).
  const registryOutbox =
    rustOwnsWorkspaceRegistry() && authConfig.frontSecret ? createRegistryWriteOutbox() : null;

  const staticDir = config.staticDir;
  const downloadTokenTtlMs = config.downloadTokenTtlMs ?? 60000;

  const downloadTokenStore = new DownloadTokenStore({
    ttlMs: downloadTokenTtlMs,
  });

  // Capability token authenticating the daemon's own agents to the loopback
  // Agent MCP endpoint (/mcp/agents). Random per daemon run, injected only into
  // local agent configs and the daemon's own MCP client — never sent to remote
  // clients — so it cannot be replayed off-box. This lets the injected MCP
  // authenticate even when the daemon password is set via the app (hash only,
  // no plaintext available). Mirrors the /api/files/download capability-token
  // pattern.
  const agentMcpAuthToken = randomUUID();

  const listenTarget = parseListenString(config.listen);
  const publicListenTarget = () => {
    if (config.executionService) {
      return parseListenString(config.executionService.getPublicListen());
    }
    if (config.publicListen) return parseListenString(config.publicListen);
    return boundListenTarget ?? listenTarget;
  };
  const publicTcpPort = () => {
    const target = publicListenTarget();
    return target.type === "tcp" ? target.port : null;
  };
  // Where workspace dev servers bind, independent of the daemon's own listen
  // host: binding the daemon wide must not publish every dev server with it.
  const workspaceServiceBindHost = () => config.workspaceServicesBindHost ?? null;
  const publicOrigins = () => {
    const target = publicListenTarget();
    return target.type === "tcp"
      ? [
          `http://${formatHostForHttpUrl(target.host)}:${target.port}`,
          `http://localhost:${target.port}`,
          `http://127.0.0.1:${target.port}`,
        ]
      : [];
  };

  const app = express();
  app.set("trust proxy", resolveExpressTrustProxySetting(config));
  daemonConfigStore.onFieldChange("trustedProxies", (value) => {
    app.set("trust proxy", value ?? ["loopback"]);
  });
  let boundListenTarget: ListenTarget | null = null;
  const acknowledgedSecurityFindings = loadAcknowledgedSecurityFindings(config.froggHome, logger);
  const getSecurityPosture = () =>
    computeSecurityPosture({
      claimMode: authConfig.access?.claimMode() ?? false,
      trustLan: authConfig.access?.trustLan() ?? DEFAULT_TRUST_LAN,
      hasPassword: Boolean(authConfig.password),
      claimed: isDaemonClaimed(claimStore, authConfig.password),
      listenTarget: boundListenTarget ?? listenTarget,
      brand: brand.daemon,
      acknowledged: acknowledgedSecurityFindings,
    });
  const setSecurityFindingAcknowledged = (findingId: string, acknowledge: boolean) => {
    const ids = updateAcknowledgedFindings({
      acknowledged: acknowledgedSecurityFindings,
      findingId,
      acknowledge,
    });
    saveAcknowledgedSecurityFindings(config.froggHome, ids, logger);
    wsServer?.broadcastSecurityPostureChanged();
    return getSecurityPosture();
  };
  let workspaceRegistry: FileBackedWorkspaceRegistry | null = null;
  const terminalManager = createConfiguredTerminalManager({
    getTerminalActivityUrl: () => createTerminalActivityUrl(boundListenTarget),
  });
  applyTerminalAgentHookSetting({ store: daemonConfigStore, logger });

  const serviceProxyPublicBaseUrl = config.serviceProxy?.publicBaseUrl
    ? config.serviceProxy.publicBaseUrl
    : null;
  const serviceProxy = createServiceProxySubsystem({
    logger,
    publicBaseUrl: serviceProxyPublicBaseUrl,
  });
  const scriptRuntimeStore = new WorkspaceScriptRuntimeStore();
  // Behind a front with native workspaces and terminals, the front owns workspace scripts.
  const frontWorkspaceScripts = createFrontWorkspaceScriptsForEnv(authConfig.frontSecret);
  scriptRuntimeStore.front = frontWorkspaceScripts;
  const workspaceSetupRuntime = new WorkspaceSetupRuntime();
  let configuredHostnames = config.hostnames ?? config.allowedHosts;
  // `app.pairingBaseUrl` is the current name and `app.baseUrl` the pre-rename
  // one; both are watched so an edit to either applies without a restart.
  const persistedApp: { pairingBaseUrl?: string; baseUrl?: string } = {};
  let appBaseUrl = config.appBaseUrl ?? BRAND_PAIRING_URL;
  const applyAppBaseUrl = () => {
    appBaseUrl = resolvePairingBaseUrl(persistedApp) ?? BRAND_PAIRING_URL;
  };
  // Restart-scoped, like the listen address: it decides which names this
  // daemon answers to at all, so it is read once rather than live-edited.
  const hostnameCheckOptions = {
    allowPairingHostname: config.allowPairingHostname ?? DEFAULT_ALLOW_PAIRING_HOSTNAME,
  };
  daemonConfigStore.onFieldChange("hostnames", (value) => {
    configuredHostnames = value as HostnamesConfig | undefined;
  });
  daemonConfigStore.onFieldChange("app.baseUrl", (value) => {
    persistedApp.baseUrl = typeof value === "string" ? value : undefined;
    applyAppBaseUrl();
  });
  daemonConfigStore.onFieldChange("app.pairingBaseUrl", (value) => {
    persistedApp.pairingBaseUrl = typeof value === "string" ? value : undefined;
    applyAppBaseUrl();
  });
  let wsServer: VoiceAssistantWebSocketServer | null = null;
  let autoUpdater: DaemonAutoUpdater | null = null;
  let stopWorktreeSweep: (() => void) | null = null;
  let stopBranchHygiene: (() => void) | null = null;
  let storageAlertMonitor: StorageAlertMonitor | null = null;
  let serviceProxyListenTarget: ListenTarget | null = null;
  const scriptHealthMonitor = new ScriptHealthMonitor({
    serviceProxy,
    onChange: createScriptStatusEmitter({
      sessions: () =>
        wsServer?.listSessions().map((session) => ({
          emit: (message) => session.emitServerMessage(message),
        })) ?? [],
      serviceProxy,
      runtimeStore: scriptRuntimeStore,
      daemonPort: publicTcpPort,
      resolveWorkspaceDirectory: async (workspaceId) =>
        (await workspaceRegistry?.get(workspaceId))?.cwd ?? null,
      logger,
      serviceProxyPublicBaseUrl,
    }),
  });
  const handleNodeBranchChange = createBranchChangeRouteHandler({
    serviceProxy,
    onRoutesChanged: (workspaceId) => {
      scriptHealthMonitor.invalidateWorkspace(workspaceId);
    },
    logger,
  });
  const handleBranchChange: typeof handleNodeBranchChange = (workspaceId, oldBranch, newBranch) => {
    if (frontWorkspaceScripts) {
      frontWorkspaceScripts.notify({ op: "branch", workspaceId, newBranch });
      return;
    }
    handleNodeBranchChange(workspaceId, oldBranch, newBranch);
  };

  const authorizeServiceProxyRequest = createServiceProxyAuthorizer(authConfig);

  // Service proxy classifies service hosts before daemon auth/route fallthrough.
  // Registered service hosts proxy directly; known service namespaces without a
  // route return 404 and never reach daemon APIs.
  app.use(serviceProxy.middleware({ authorize: authorizeServiceProxyRequest }));

  // Host allowlist / DNS rebinding protection (vite-like semantics).
  // For non-TCP (unix sockets), skip host validation.
  if (listenTarget.type === "tcp") {
    app.use((req, res, next) => {
      const hostHeader = typeof req.headers.host === "string" ? req.headers.host : undefined;
      if (
        publicListenTarget().type === "tcp" &&
        !isHostnameAllowed(hostHeader, configuredHostnames, hostnameCheckOptions)
      ) {
        res.status(403).json({ error: "Invalid Host header" });
        return;
      }
      next();
    });
  }

  // CORS - allow same-origin + configured origins
  const fixedAllowedOrigins = createFixedAllowedOrigins({
    scheme: brand.scheme,
    listenTarget,
  });
  const allowedOrigins = new Set([...config.corsAllowedOrigins, ...fixedAllowedOrigins]);
  daemonConfigStore.onFieldChange("cors.allowedOrigins", (value) => {
    allowedOrigins.clear();
    for (const origin of [...((value as string[] | undefined) ?? []), ...fixedAllowedOrigins]) {
      allowedOrigins.add(origin);
    }
  });

  const isCorsOriginAllowed = (origin: string, host: string | undefined): boolean =>
    allowedOrigins.has("*") ||
    allowedOrigins.has(origin) ||
    publicOrigins().includes(origin) ||
    webUiServer.isWebClientOrigin(origin, host);
  app.use((req, res, next) => {
    const origin = req.headers.origin;
    if (origin && isCorsOriginAllowed(origin, req.headers.host)) {
      res.setHeader("Access-Control-Allow-Origin", origin);
      res.setHeader("Access-Control-Allow-Methods", "GET, POST, DELETE, OPTIONS");
      res.setHeader("Access-Control-Allow-Headers", "Content-Type, Authorization");
      res.setHeader("Access-Control-Allow-Credentials", "true");
    }
    if (req.method === "OPTIONS") {
      res.status(204).end();
      return;
    }
    next();
  });

  // Remote MCP connector (OAuth 2.1). Does its own OAuth bearer auth, so it is mounted
  // before the daemon bearer middleware. Disabled (404) until switched on in settings. The relay
  // tunnels the same handler at https://<relay>/d/<serverId>; this local route serves tunnels and
  // reverse proxies pointed straight at the daemon.
  const serveLocalConnector: express.RequestHandler = (req, res) => {
    void (async () => {
      const service = connectorService;
      if (!service) {
        res.status(503).json({ error: "Connector is starting" });
        return;
      }
      const origin = `${req.protocol}://${req.get("host") ?? "localhost"}`;
      const baseUrl = `${origin}${LOCAL_CONNECTOR_PREFIX}`;
      const wellKnown = /^\/\.well-known\/([a-z-]+)\/connector(\/.*)?$/.exec(req.path);
      const connectorPath = wellKnown
        ? `/.well-known/${wellKnown[1]}${wellKnown[2] ?? ""}`
        : req.path.slice(LOCAL_CONNECTOR_PREFIX.length) || "/";
      const headers = new Headers();
      for (const [key, value] of Object.entries(req.headers)) {
        if (typeof value === "string") headers.set(key, value);
      }
      const body =
        Buffer.isBuffer(req.body) && req.body.length > 0 ? new Uint8Array(req.body) : undefined;
      const response = await service.handle(
        new Request(`${origin}${req.originalUrl}`, {
          method: req.method,
          headers,
          body: req.method === "GET" || req.method === "HEAD" ? undefined : body,
        }),
        baseUrl,
        connectorPath,
      );
      res.status(response.status);
      response.headers.forEach((value, key) => res.setHeader(key, value));
      res.end(Buffer.from(await response.arrayBuffer()));
    })().catch((err: unknown) => {
      logger.error({ err }, "Connector request failed");
      if (!res.headersSent) res.status(500).json({ error: "server_error" });
    });
  };
  mountNodeConnectorRoutes(app, serveLocalConnector);

  // Local, harmless, and token-gated; deliberately skips daemon auth.
  app.post(
    "/api/terminal-activity",
    express.json(),
    createTerminalActivityRouteHandler(terminalManager),
  );

  // Serve the bundled browser web UI when enabled. Mounted after service-proxy
  // classification and host/CORS handling, but before daemon bearer auth, so
  // static app files load without the daemon password while API/WebSocket calls
  // remain protected.
  const claimOfferSource: ClaimOfferSource = {
    serverId,
    hostname: getHostname(),
    daemonPublicKeyB64: daemonKeyPair.publicKeyB64,
    appBaseUrl: () => appBaseUrl,
    listenTarget: publicListenTarget,
    relay: () => {
      const live = relayRuntime?.getConfig();
      const publicEndpoint = live?.publicEndpoint ?? config.relayPublicEndpoint ?? "";
      const endpoint = live?.endpoint ?? config.relayEndpoint ?? "";
      return {
        // Enabled without a configured endpoint means relay is unavailable.
        enabled:
          (live?.enabled ?? daemonConfigStore.get().relay?.enabled ?? false) &&
          endpoint.length > 0 &&
          publicEndpoint.length > 0,
        publicEndpoint,
        publicUseTls: live?.publicUseTls ?? config.relayPublicUseTls ?? false,
      };
    },
    offers: claimOffers,
  };
  // The pairing landing page for this daemon's own `/code/<code>` links, so
  // `pair.frogg.app` can be reverse-proxied here. Public, and mounted before
  // the web UI so the SPA fallback does not swallow it.
  mountPairingCodeRoutes(app, {
    serverId,
    offers: claimOffers,
    pairingBaseUrl: () => appBaseUrl,
  });

  // The web client has its own server and port (web-ui-server.ts); the daemon's port serves none.
  const webUiServer = createWebUiServer({
    config,
    logger,
    daemonPort: publicTcpPort,
    trustProxy: () => app.get("trust proxy"),
    gate: createClaimGate({
      auth: authConfig,
      claimStore,
      offerSource: claimOfferSource,
      daemonVersion,
    }),
  });

  // Live state the Rust front reads over its session channel (front-channel.ts).
  // Registered before the bearer gate: these answer only the front's secret.
  app.get(`${FRONT_QUERY_PREFIX}daemon-config`, (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    res.json({ config: daemonConfigStore.get() });
  });
  // The owner-only part of `/api/setup/status` (setup-routes.ts); the front
  // has already checked the caller is an owner.
  app.get(`${FRONT_QUERY_PREFIX}security`, (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    res.json({
      passwordEnabled: Boolean(authConfig.password),
      trustLan: authConfig.access?.trustLan() ?? DEFAULT_TRUST_LAN,
      posture: getSecurityPosture(),
    });
  });

  // Whether a browser origin gets CORS headers, for routes the front answers itself.
  app.get(`${FRONT_QUERY_PREFIX}cors`, (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const origin = typeof req.query.origin === "string" ? req.query.origin : "";
    const host = typeof req.query.host === "string" ? req.query.host : undefined;
    res.json({
      allowed: origin.length > 0 && isCorsOriginAllowed(origin, host),
    });
  });

  // The claim and pairing stores for the front (device-access-routes.ts); the
  // handler is bound once those dependencies exist, further down.
  let frontDeviceAccess: express.RequestHandler | null = null;
  app.post(
    `${FRONT_QUERY_PREFIX}device-access`,
    express.json({ limit: "8kb" }),
    (req, res, next) => {
      if (!isFrontQuery(authConfig, req) || !frontDeviceAccess) {
        res.status(404).end();
        return;
      }
      frontDeviceAccess(req, res, next);
    },
  );

  // Pushes for the front to decide and deliver (FROGG_RS_NATIVE_PUSH), long-polled.
  app.get(`${FRONT_QUERY_PREFIX}push`, (req, res) => {
    if (!isFrontQuery(authConfig, req) || !nativePush) {
      res.status(404).end();
      return;
    }
    const after = Number(req.query.after);
    void nativePush.take(Number.isFinite(after) ? after : 0, 5_000).then((deliveries) => {
      if (!res.headersSent) res.json({ deliveries });
      return undefined;
    });
  });

  // Registry writes for the front to apply (FROGG_RS_NATIVE_WORKSPACES), long-polled and
  // acknowledged; and its own writes, which Node reloads and publishes.
  app.get(`${FRONT_QUERY_PREFIX}registry`, (req, res) => {
    if (!isFrontQuery(authConfig, req) || !registryOutbox) {
      res.status(404).end();
      return;
    }
    const after = Number(req.query.after);
    const wait = Number(req.query.wait);
    const waitMs = Number.isFinite(wait) ? Math.min(Math.max(wait, 0), 5_000) : 5_000;
    void registryOutbox.take(Number.isFinite(after) ? after : 0, waitMs).then((writes) => {
      if (!res.headersSent) res.json({ writes });
      return undefined;
    });
  });
  app.post(`${FRONT_QUERY_PREFIX}registry-ack`, express.json({ limit: "1mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req) || !registryOutbox) {
      res.status(404).end();
      return;
    }
    const body = req.body as { seq?: unknown; error?: unknown };
    if (typeof body?.seq === "number") {
      registryOutbox.ack(body.seq, typeof body.error === "string" ? body.error : null);
    }
    res.json({ ok: true });
  });
  app.post(`${FRONT_QUERY_PREFIX}registry-changed`, express.json({ limit: "1mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req) || !registryOutbox) {
      res.status(404).end();
      return;
    }
    void (async () => {
      // Projects first, so a workspace update never names a project Node has not seen.
      const body = req.body as { expectsInitialAgent?: unknown } | undefined;
      const expectsInitialAgent = Array.isArray(body?.expectsInitialAgent)
        ? body.expectsInitialAgent.filter((id): id is string => typeof id === "string")
        : [];
      await projectRegistry.reloadFromDisk();
      await workspaceRegistry?.reloadFromDisk({ expectsInitialAgent });
    })()
      .then(() => res.json({ ok: true }))
      .catch((error: unknown) => {
        logger.error({ err: error }, "Failed to reload the workspace registry");
        if (!res.headersSent) res.status(500).json({ ok: false });
      });
  });

  // Workspace scripts the front owns (FROGG_RS_NATIVE_WORKSPACES): the config it projects
  // with, its payload pushes, and the operations Node-side callers queue for it.
  app.get(`${FRONT_QUERY_PREFIX}scripts-config`, (req, res) => {
    if (!isFrontQuery(authConfig, req) || !frontWorkspaceScripts) {
      res.status(404).end();
      return;
    }
    res.json({
      daemonPort: publicTcpPort(),
      publicBaseUrl: serviceProxyPublicBaseUrl,
      bindHost: resolveServiceBindHost(workspaceServiceBindHost()),
      servicePorts: loadPersistedConfig(config.froggHome).worktrees?.servicePorts ?? null,
    });
  });
  app.post(`${FRONT_QUERY_PREFIX}script-status`, express.json({ limit: "4mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req) || !frontWorkspaceScripts) {
      res.status(404).end();
      return;
    }
    const body = req.body as { workspaceId?: unknown; scripts?: unknown };
    if (typeof body?.workspaceId !== "string" || !Array.isArray(body.scripts)) {
      res.status(400).json({ error: "Invalid script status" });
      return;
    }
    const scripts = body.scripts as WorkspaceScriptPayload[];
    frontWorkspaceScripts.setCached(body.workspaceId, scripts);
    wsServer?.broadcast(
      wrapSessionMessage({
        type: "script_status_update",
        payload: { workspaceId: body.workspaceId, scripts },
      }),
    );
    res.json({ ok: true });
  });
  app.get(`${FRONT_QUERY_PREFIX}scripts-ops`, (req, res) => {
    if (!isFrontQuery(authConfig, req) || !frontWorkspaceScripts) {
      res.status(404).end();
      return;
    }
    const after = Number(req.query.after);
    const wait = Number(req.query.wait);
    const waitMs = Number.isFinite(wait) ? Math.min(Math.max(wait, 0), 5_000) : 5_000;
    void frontWorkspaceScripts.take(Number.isFinite(after) ? after : 0, waitMs).then((ops) => {
      if (!res.headersSent) res.json({ ops });
      return undefined;
    });
  });
  app.post(`${FRONT_QUERY_PREFIX}scripts-ops-ack`, express.json({ limit: "4mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req) || !frontWorkspaceScripts) {
      res.status(404).end();
      return;
    }
    const body = req.body as {
      seq?: unknown;
      result?: unknown;
      error?: unknown;
    };
    if (typeof body?.seq === "number") {
      frontWorkspaceScripts.ack(
        body.seq,
        body.result,
        typeof body.error === "string" ? body.error : null,
      );
    }
    res.json({ ok: true });
  });

  // Connector HTTP the relay tunnels over the control socket, when the front owns the relay
  // (FROGG_RS_NATIVE_RELAY): the front forwards each `http_request` frame here.
  app.post(`${FRONT_QUERY_PREFIX}relay-http`, express.json({ limit: "16mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const frame = req.body as RelayHttpRequestFrame;
    const service = connectorService;
    if (!service || frame?.type !== "http_request" || typeof frame.id !== "string") {
      res.status(503).json({
        type: "http_response",
        id: frame?.id ?? "",
        status: 502,
        headers: {},
        bodyBase64: null,
      });
      return;
    }
    service.handleRelayFrame(frame).then(
      (response) => res.json(response),
      (error: unknown) => {
        logger.warn({ err: error }, "relay_http_request_failed");
        res.json({
          type: "http_response",
          id: frame.id,
          status: 502,
          headers: {},
          bodyBase64: null,
        });
      },
    );
  });

  // The front's native agent MCP endpoint (FROGG_RS_NATIVE_MCP); bound with the MCP route.
  let frontMcpInfo: express.RequestHandler | null = null;
  let frontMcpRpc: express.RequestHandler | null = null;
  let frontMcpHost: express.RequestHandler | null = null;
  app.get(`${FRONT_QUERY_PREFIX}mcp`, (req, res, next) => {
    if (!isFrontQuery(authConfig, req) || !frontMcpInfo) {
      res.status(404).end();
      return;
    }
    frontMcpInfo(req, res, next);
  });
  app.post(`${FRONT_QUERY_PREFIX}mcp-rpc`, express.json({ limit: "16mb" }), (req, res, next) => {
    if (!isFrontQuery(authConfig, req) || !frontMcpRpc) {
      res.status(404).end();
      return;
    }
    frontMcpRpc(req, res, next);
  });
  app.post(`${FRONT_QUERY_PREFIX}mcp-host`, express.json({ limit: "1mb" }), (req, res, next) => {
    if (!isFrontQuery(authConfig, req) || !frontMcpHost) {
      res.status(404).end();
      return;
    }
    frontMcpHost(req, res, next);
  });

  // The front's plugin host (FROGG_RS_NATIVE_PLUGINS): to-dos, their changes, feature unlocks.
  let frontPluginTodos: ProjectTodoService | null = null;
  let frontPluginFeatures: FrontPluginFeatures | null = null;
  let onFrontPluginFeatures: (() => void) | null = null;
  registerFrontPluginRoutes(app, {
    isFrontQuery: (req) => isFrontQuery(authConfig, req),
    todos: () => frontPluginTodos,
    onFeatures: (features) => {
      frontPluginFeatures = features;
      onFrontPluginFeatures?.();
    },
  });

  registerFrontHubRoutes(app, authConfig, () => wsServer);
  // Native agents (FROGG_RS_NATIVE_AGENTS) create agents in Rust; Node still owns
  // workspaces, so the front asks here for the worktree or workspace a new agent
  // goes in, and for an auto-archived agent's worktree to be archived.
  app.post(`${FRONT_QUERY_PREFIX}agent-workspace`, express.json({ limit: "4mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const body = req.body as {
      op?: unknown;
      conn?: unknown;
      message?: unknown;
      caller?: {
        id: string;
        cwd: string;
        workspaceId?: string | null;
      } | null;
      createdWorktree?: unknown;
      /** op `import`: the imported session's cwd and requested workspace. */
      cwd?: unknown;
      workspaceId?: unknown;
      /** op `import-done`: the held import and its failure, if it failed. */
      token?: unknown;
      error?: unknown;
    };
    const session = wsServer?.frontWorkspaceSession(
      typeof body.conn === "string" ? body.conn : undefined,
    );
    if (!session) {
      res.status(409).json({ error: "No session" });
      return;
    }
    void (async () => {
      if (body.op === "archive-worktree") {
        await session.archiveFrontAgentWorktree(
          body.createdWorktree as Parameters<typeof session.archiveFrontAgentWorktree>[0],
        );
        res.json({ ok: true });
        return;
      }
      if (body.op === "import-done") {
        session.finishFrontImportWorkspace(
          String(body.token ?? ""),
          typeof body.error === "string" ? body.error : null,
        );
        res.json({ ok: true });
        return;
      }
      if (body.op === "import") {
        try {
          res.json(
            await session.provisionFrontImportWorkspace({
              cwd: String(body.cwd ?? ""),
              ...(typeof body.workspaceId === "string" ? { workspaceId: body.workspaceId } : {}),
            }),
          );
        } catch (error) {
          res.status(422).json({ error: error instanceof Error ? error.message : String(error) });
        }
        return;
      }
      const parsed = SessionInboundMessageSchema.safeParse(body.message);
      if (!parsed.success || parsed.data.type !== "create_agent_request") {
        res.status(400).json({ error: "Invalid create_agent_request" });
        return;
      }
      try {
        res.json(await session.provisionFrontAgentWorkspace(parsed.data, body.caller ?? null));
      } catch (error) {
        const wire = toWorktreeWireError(error);
        res.status(422).json({ error: wire.message, code: wire.code });
      }
    })().catch((error: unknown) => {
      logger.warn({ err: error }, "Front agent workspace request failed");
      if (!res.headersSent) res.status(500).end();
    });
  });

  // Workspace runtime state Node still owns while the front runs the workspace RPCs
  // (FROGG_RS_NATIVE_WORKSPACES): see `Session.answerFrontWorkspaceRuntime`. `archiving` and
  // `fanout` reach every session; the rest run in the named front socket's session (or any).
  app.post(`${FRONT_QUERY_PREFIX}workspace-runtime`, express.json({ limit: "4mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const body = (req.body ?? {}) as Record<string, unknown>;
    const ids = Array.isArray(body.workspaceIds)
      ? body.workspaceIds.filter((v): v is string => typeof v === "string")
      : [];
    void (async () => {
      if (body.op === "archiving") {
        const sessions = wsServer?.listSessions() ?? [];
        for (const session of sessions) {
          if (typeof body.archivingAt === "string") {
            session.markWorkspaceArchivingForExternalMutation(ids, body.archivingAt);
          } else {
            session.clearWorkspaceArchivingForExternalMutation(ids);
          }
        }
        for (const session of sessions) {
          await session.emitWorkspaceUpdatesForExternalWorkspaceIds(ids).catch(() => undefined);
        }
        res.json({ ok: true });
        return;
      }
      if (body.op === "fanout") {
        await fanOutReconciledWorkspaceUpdates({
          sessions: wsServer?.listSessions() ?? [],
          workspaceIds: ids,
          logger,
        });
        res.json({ ok: true });
        return;
      }
      const session = wsServer?.frontWorkspaceSession(
        typeof body.conn === "string" ? body.conn : undefined,
      );
      if (!session) {
        res.status(409).json({ error: "No session" });
        return;
      }
      res.json(await session.answerFrontWorkspaceRuntime(body));
    })().catch((error: unknown) => {
      logger.warn({ err: error, op: body.op }, "Front workspace runtime request failed");
      if (!res.headersSent) res.status(500).json({ error: String(error) });
    });
  });

  // Runs one session read in the session of a socket the front dialled, so the
  // front can answer it itself (front-channel.ts, `answerFrontRequest`).
  app.post(`${FRONT_QUERY_PREFIX}session-request`, express.json({ limit: "1mb" }), (req, res) => {
    if (!isFrontQuery(authConfig, req)) {
      res.status(404).end();
      return;
    }
    const body = req.body as { conn?: unknown; message?: unknown };
    const parsed = SessionInboundMessageSchema.safeParse(body?.message);
    if (typeof body?.conn !== "string" || !parsed.success) {
      res.status(400).json({ error: "Invalid session request" });
      return;
    }
    void (async () => {
      const messages = await wsServer?.answerFrontRequest(body.conn as string, parsed.data);
      if (!messages) {
        res.status(409).json({ error: "Unknown session" });
        return;
      }
      res.json({ messages });
    })().catch((error: unknown) => {
      logger.warn({ err: error }, "Front session request failed");
      if (!res.headersSent) res.status(500).end();
    });
  });

  app.use(
    createRequireBearerMiddleware(authConfig, (context) => {
      logger.warn(context, "Rejected HTTP request without valid daemon credentials");
    }),
  );

  app.use(express.json());

  // Serve static files from public directory
  app.use("/public", express.static(staticDir));

  // Health check endpoint
  app.get("/api/health", (_req, res) => {
    res.json({ status: "ok", timestamp: new Date().toISOString() });
  });

  // Unauthenticated daemon identity for LAN scanners and the pairing flow. The preflight is
  // registered before the generic CORS middleware, which answers every OPTIONS with a bare 204.
  app.options("/api/identity", createIdentityPreflightHandler());
  app.get(
    "/api/identity",
    createIdentityRouteHandler({
      serverId,
      version: daemonVersion,
      hostname: getHostname,
      listen: () => formatListenTarget(publicListenTarget()),
      connectedClients: () => wsServer?.getConnectedClientCount() ?? 0,
      isClaimed: () => isDaemonClaimed(claimStore, authConfig.password),
      trustLan: () => authConfig.access?.trustLan() ?? DEFAULT_TRUST_LAN,
      needsCredential: (req) => requestNeedsBearer(authConfig, req),
    }),
  );
  // Presence and the device-access RPCs share the stores the HTTP pairing
  // routes use, so a device revoked over HTTP disappears from a session too.
  const presenceService = createPresenceService();
  const deviceAccessService = createDeviceAccessService({
    claimStore,
    pairingCodes,
    pairingRequests,
    serverId,
    daemonPublicKeyB64: daemonKeyPair.publicKeyB64,
    endpoints: () => {
      const target = publicListenTarget();
      if (target.type !== "tcp") return [];
      return buildOfferEndpoints({
        listenHost: target.host,
        port: target.port,
      }).map((endpoint) => {
        const separator = endpoint.lastIndexOf(":");
        return {
          host: endpoint.slice(0, separator),
          port: Number(endpoint.slice(separator + 1)),
        };
      });
    },
    deepLinkScheme: pairingScheme(brand),
    settings: {
      read: () => ({
        claimMode: readMutableClaimMode(daemonConfigStore.get()),
        trustLan: readMutableTrustLan(daemonConfigStore.get()),
        passwordEnabled: Boolean(authConfig.password),
      }),
      update: async (input) => {
        daemonConfigStore.patchAccess(input);
        // Withdrawing LAN trust has to reach the clients it already let in,
        // or it takes effect only at their next reconnect.
        if (
          shouldDropCredentiallessSessions({
            trustLan: readMutableTrustLan(daemonConfigStore.get()),
            claimMode: readMutableClaimMode(daemonConfigStore.get()),
          })
        ) {
          wsServer?.dropCredentiallessSessions();
        }
        wsServer?.broadcastSecurityPostureChanged();
      },
      setPasswordHash: async (hash) => {
        // Enabling a password locks the daemon: clients admitted on locality
        // alone must re-authenticate rather than keep a grandfathered session.
        if (hash) wsServer?.dropCredentiallessSessions();
        const persisted = loadPersistedConfig(config.froggHome, logger);
        savePersistedConfig(
          config.froggHome,
          {
            ...persisted,
            daemon: {
              ...persisted.daemon,
              auth: {
                ...persisted.daemon?.auth,
                ...(hash === null ? { password: undefined } : { password: hash }),
              },
            },
          },
          logger,
        );
        authConfig.password = hash ?? undefined;
        wsServer?.broadcastSecurityPostureChanged();
      },
      overrideControlledPaths: () => config.configReload?.overrideControlledPaths ?? [],
    },
    connectedCredentialIds: () => new Set(wsServer?.listConnectedDeviceIds() ?? []),
    onDeviceRevoked: (credentialId) => wsServer?.dropDeviceSessions(credentialId),
  });

  const deviceAccessDeps: DeviceAccessDependencies = {
    serverId,
    daemonKeyPair: daemonKeyPair.keyPair,
    daemonPublicKeyB64: daemonKeyPair.publicKeyB64,
    claimStore,
    offers: claimOffers,
    pairingCodes,
    pairingRequests,
    auth: authConfig,
    claimMode: () => authConfig.access?.claimMode() ?? false,
    claimScope: () => config.claimScope ?? "any",
    isLocalToken: (token) => localToken.matches(token),
    onPaired: ({ minted }) => {
      logger.info({ principalId: minted.principalId }, "Daemon claimed by a paired device");
      wsServer?.broadcastSecurityPostureChanged();
    },
    logger,
  };
  mountDeviceAccessRoutes(app, deviceAccessDeps);
  frontDeviceAccess = createFrontDeviceAccessHandler(deviceAccessDeps, {
    offerSource: claimOfferSource,
  });
  mountSetupRoutes(app, {
    claimStore,
    offerSource: claimOfferSource,
    hasPassword: () => Boolean(authConfig.password),
    hasLocalCredential: async (req) => {
      const token = extractHttpBearerToken(req.header("authorization"));
      // An offer mints an owner credential: only an owner may ask for one.
      return hasRealCredential(authConfig, req, token, "owner");
    },
    claimHandler: createDeviceClaimHandler(deviceAccessDeps),
    getSecurityPosture,
    trustLan: () => authConfig.access?.trustLan() ?? DEFAULT_TRUST_LAN,
    logger,
  });

  app.get("/api/status", (_req, res) => {
    res.json({
      status: "server_info",
      serverId,
      hostname: getHostname(),
      version: daemonVersion,
      listen: formatListenTarget(publicListenTarget()),
    });
  });

  const downloadHomeGuard = new DaemonHomeGuard({
    froggHome: config.froggHome,
    worktreesRoot: config.worktreesRoot,
  });
  const handleFileDownload = async (req: express.Request, res: express.Response): Promise<void> => {
    const token =
      typeof req.query.token === "string" && req.query.token.trim().length > 0
        ? req.query.token.trim()
        : null;

    if (!token) {
      res.status(400).json({ error: "Missing download token" });
      return;
    }

    const entry = downloadTokenStore.consumeToken(token);
    if (!entry) {
      res.status(403).json({ error: "Invalid or expired token" });
      return;
    }

    // Re-check at serve time: the path may have been swapped for a symlink
    // into the daemon home since the token was issued.
    if (await downloadHomeGuard.isProtected(entry.absolutePath).catch(() => true)) {
      res.status(403).json({ error: "Access to the daemon home is not allowed" });
      return;
    }

    let fileHandle: Awaited<ReturnType<typeof open>> | null = null;
    try {
      fileHandle = await open(entry.absolutePath, DOWNLOAD_OPEN_FLAGS);
      const fileStats = await fileHandle.stat();
      if (!fileStats.isFile()) {
        res.status(404).json({ error: "File not found" });
        return;
      }

      const safeFileName = entry.fileName.replace(/["\r\n]/g, "_");
      res.setHeader("Content-Type", entry.mimeType);
      res.setHeader("Content-Disposition", `attachment; filename="${safeFileName}"`);
      res.setHeader("Content-Length", fileStats.size.toString());

      const stream = fileHandle.createReadStream();
      fileHandle = null;
      stream.on("error", (err) => {
        logger.error({ err }, "Failed to stream download");
        if (!res.headersSent) {
          res.status(500).json({ error: "Failed to read file" });
        } else {
          res.end();
        }
      });
      stream.pipe(res);
    } catch (err) {
      logger.error({ err }, "Failed to download file");
      if (!res.headersSent) {
        res.status(404).json({ error: "File not found" });
      }
    } finally {
      await fileHandle?.close().catch(() => undefined);
    }
  };

  app.get("/api/files/download", (req, res) => {
    void handleFileDownload(req, res);
  });

  const httpServer = createExecutionHttpServer(app, config.executionService);

  // Script proxy WebSocket upgrade handler — must be registered before the
  // VoiceAssistantWebSocketServer attaches its own "upgrade" listener so that
  // script-bound upgrades are forwarded first. The handler is a no-op for
  // requests that don't match a registered script route.
  httpServer.on(
    "upgrade",
    serviceProxy.upgradeHandler({
      passthroughUnknown: true,
      authorize: authorizeServiceProxyRequest,
    }),
  );

  if (config.serviceProxy?.standaloneListen) {
    serviceProxyListenTarget = parseListenString(config.serviceProxy.standaloneListen);
  }

  const agentStorage = new AgentStorage(config.agentStoragePath, logger);
  const delegateTo = (file: RegistryFile) =>
    registryOutbox
      ? {
          persistChanges: (changes: { upserts: unknown[]; removes: string[] }) =>
            registryOutbox.submit(file, changes),
        }
      : undefined;
  const projectRegistry = new FileBackedProjectRegistry(
    path.join(config.froggHome, "projects", "projects.json"),
    logger,
    delegateTo("projects"),
  );
  workspaceRegistry = new FileBackedWorkspaceRegistry(
    path.join(config.froggHome, "projects", "workspaces.json"),
    logger,
    delegateTo("workspaces"),
  );
  const workspaceLabelService = createWorkspaceLabelService({
    froggHome: config.froggHome,
    workspaceRegistry,
  });
  const github = createGitHubService();
  const workspaceGitService = new WorkspaceGitServiceImpl({
    logger,
    froggHome: config.froggHome,
    worktreesRoot: config.worktreesRoot,
    deps: {
      forgeOverrides: { github },
    },
  });
  const workspaceProvisioning = createWorkspaceProvisioningService({
    serverId,
    projectRegistry,
    workspaceRegistry,
    workspaceGitService,
    logger,
  });
  const agentProviderRuntime = await createAgentProviderRuntime({
    froggHome: config.froggHome,
    logger,
    snapshotManager: {
      refreshTimeoutMs: config.providerCatalogRefreshTimeoutMs,
      runtimeSettings: config.agentProviderSettings,
      providerOverrides: config.providerOverrides,
      workspaceGitService,
      managedProcesses,
      isDev: config.isDev === true,
      extraClients: config.agentClients,
    },
  });
  const providerSnapshotManager = agentProviderRuntime.snapshotManager;
  daemonConfigStore.onFieldChange("catalogRefreshTimeoutMs", (value) => {
    providerSnapshotManager.setRefreshTimeoutMs(typeof value === "number" ? value : undefined);
  });
  daemonConfigStore.onFieldChange("git.maxProcessesPerSecond", () => {
    const git = daemonConfigStore.get().git;
    if (git) configureGitProcessPolicy(git);
  });
  daemonConfigStore.onFieldChange("git.maxProcessConcurrency", () => {
    const git = daemonConfigStore.get().git;
    if (git) configureGitProcessPolicy(git);
  });
  const initialAgentManagerState = providerSnapshotManager.getAgentManagerProviderState();
  const skillCatalog = new SkillCatalog({
    froggHome: config.froggHome,
    brand: {
      id: brand.id,
      fullName: brand.fullName,
      cliName: brand.cliName,
      envPrefix: brand.envPrefix,
      docsUrl: brand.links.docs ?? brand.links.website ?? "",
    },
    logger,
  });
  await initializeSkillsUnlessNative(skillCatalog);

  const agentManager = new AgentManager({
    resolveSkillLaunchPolicy: () => skillCatalog.launchPolicy(),
    clients: initialAgentManagerState.clients,
    providerDefinitions: initialAgentManagerState.providerDefinitions,
    registry: agentStorage,
    // COMPAT(perAgentProviderAccounts): per-agent sign-in account -> env overlay.
    resolveAgentProviderAccountEnv: (provider, accountId) =>
      providerSnapshotManager.resolveAgentProviderAccountEnv(provider, accountId),
    // COMPAT(providerAccountAllowedModels): per-account model restrictions.
    resolveProviderAccountAllowedModels: (provider, accountId) =>
      providerSnapshotManager.resolveProviderAccountAllowedModels(provider, accountId),
    // COMPAT(providerAccountPreferences): per-account appended system prompt.
    resolveProviderAccountSystemPrompt: (provider, accountId) =>
      providerSnapshotManager.resolveProviderAccountSystemPrompt(provider, accountId),
    // COMPAT(agentProviderAccountTransfer): where an account's history lives.
    resolveProviderAccountConfigDir: (provider, accountId) =>
      providerSnapshotManager.resolveProviderAccountConfigDir(provider, accountId),
    appendSystemPrompt: config.appendSystemPrompt,
    onWorkspaceFilesMayHaveChanged: ({ cwd }) => {
      workspaceGitService.onWorkspaceFilesMayHaveChanged(cwd);
    },
    onWorkspaceStateMayHaveChanged: ({ cwd }) => {
      workspaceGitService.onWorkspaceStateMayHaveChanged(cwd);
    },
    mcpAuthToken: agentMcpAuthToken,
    chatsRoot: resolveChatsRoot(config.froggHome),
    promptImagesRoot: promptImagesRoot(config.froggHome),
    logger,
  });

  const detachAgentStoragePersistence = attachAgentStoragePersistence(
    logger,
    agentManager,
    agentStorage,
  );
  await agentStorage.initialize();
  logger.info({ elapsed: elapsed() }, "Agent storage initialized");
  await bootstrapWorkspaceRegistries({
    serverId,
    froggHome: config.froggHome,
    agentStorage,
    projectRegistry,
    workspaceRegistry,
    workspaceGitService,
    logger,
  });
  await workspaceLabelService.initialize();
  logger.info({ elapsed: elapsed() }, "Workspace registries bootstrapped");
  const todoWorkspaceRegistry = workspaceRegistry;
  const projectTodoService = new ProjectTodoService({
    projectRegistry,
    workspaceRegistry: todoWorkspaceRegistry,
    isAgentRunning: (agentId) => {
      const agent = agentManager.getAgent(agentId);
      return agent !== null && agent.lifecycle !== "closed";
    },
    resolveAgentProjectIds: async (agentId) => {
      const workspaceId =
        agentManager.getAgent(agentId)?.workspaceId ??
        (await agentStorage.get(agentId))?.workspaceId;
      const workspace = workspaceId ? await todoWorkspaceRegistry.get(workspaceId) : null;
      return workspace ? [workspace.projectId] : [];
    },
    logger: logger.child({ module: "project-todos" }),
  });
  // Archiving an agent releases every to-do claim it holds.
  agentManager.setAgentArchivedCallback((agentId) => projectTodoService.releaseAgent(agentId));
  frontPluginTodos = projectTodoService;
  const teardownArchivedWorkspaceRuntime = (workspaceId: string): void => {
    scriptRuntimeStore.removeForWorkspace(workspaceId);
    releaseWorkspaceServicePortPlan(workspaceId);
  };
  const workspaceReconciliation = new WorkspaceReconciliationService({
    serverId,
    projectRegistry,
    workspaceRegistry,
    logger,
    workspaceGitService,
    onProjectUpdate: (update) => wsServer?.publishProjectUpdate(update),
    onWorkspaceArchived: teardownArchivedWorkspaceRuntime,
    onWorkspacesChanged: async (workspaceIds) => {
      await fanOutReconciledWorkspaceUpdates({
        sessions: wsServer?.listSessions() ?? [],
        workspaceIds,
        logger,
      });
    },
  });
  await startWorkspaceReconciliation({
    reconciliation: workspaceReconciliation,
    frontOwnsRegistry: registryOutbox !== null,
    workspaceRegistry,
    teardownArchivedWorkspaceRuntime,
    logger,
  });
  const checkoutDiffManager = new CheckoutDiffManager({
    logger,
    froggHome: config.froggHome,
    workspaceGitService,
  });
  const archiveWorkspaceRecordExternal = async (
    workspaceId: string,
    context?: WorkspaceArchiveContext,
  ) => {
    const existingWorkspace = await archivePersistedWorkspaceRecord({
      workspaceId,
      workspaceRegistry,
      context,
    });
    if (!existingWorkspace || existingWorkspace.archivedAt) return;
    teardownArchivedWorkspaceRuntime(workspaceId);
  };
  // external path→workspace adapter, not ownership: archive-by-path requests that
  // arrive with a worktree path and no workspaceId (old clients / CLI).
  const findWorkspaceIdForCwdExternal = async (cwd: string): Promise<string | null> => {
    return resolveWorkspaceIdForPath(cwd, await workspaceRegistry.list());
  };
  const ensureWorkspaceForCreateExternal = async (
    cwd: string,
    firstAgentContext?: FirstAgentContext,
  ): Promise<string> => {
    const workspace = await workspaceProvisioning.createWorkspaceForDirectory(
      cwd,
      resolveFirstAgentPromptTitle(firstAgentContext),
    );
    // A folder's existing workspace keeps its name; only a new one is named from the prompt.
    if (firstAgentContext && !workspaceProvisioning.reusedExistingWorkspace(workspace)) {
      workspaceAutoName.scheduleForDirectory({
        workspaceId: workspace.workspaceId,
        cwd: workspace.cwd,
        firstAgentContext,
      });
    }
    return workspace.workspaceId;
  };
  const listActiveWorkspacesExternal = async (): Promise<ActiveWorkspaceRef[]> => {
    const workspaces = await workspaceRegistry.list();
    return workspaces
      .filter((workspace) => !workspace.archivedAt)
      .map((workspace) => ({
        workspaceId: workspace.workspaceId,
        cwd: workspace.cwd,
        kind: workspace.kind,
        worktreeRoot: workspace.worktreeRoot,
        isFroggOwnedWorktree: workspace.isFroggOwnedWorktree,
        mainRepoRoot: workspace.mainRepoRoot,
      }));
  };
  const markWorkspaceArchivingExternal = (workspaceIds: Iterable<string>, archivingAt: string) => {
    const workspaceIdList = Array.from(workspaceIds);
    for (const session of wsServer?.listSessions() ?? []) {
      session.markWorkspaceArchivingForExternalMutation(workspaceIdList, archivingAt);
    }
  };
  const clearWorkspaceArchivingExternal = (workspaceIds: Iterable<string>) => {
    const workspaceIdList = Array.from(workspaceIds);
    for (const session of wsServer?.listSessions() ?? []) {
      session.clearWorkspaceArchivingForExternalMutation(workspaceIdList);
    }
  };
  const emitWorkspaceUpdatesExternal = async (workspaceIds: Iterable<string>) => {
    const workspaceIdList = Array.from(workspaceIds);
    await Promise.all(
      (wsServer?.listSessions() ?? []).map((session) =>
        session.emitWorkspaceUpdatesForExternalWorkspaceIds(workspaceIdList),
      ),
    );
  };
  const ensureWorkspaceForCreateAndBroadcastExternal = async (
    cwd: string,
    firstAgentContext?: FirstAgentContext,
  ): Promise<string> => {
    const workspaceId = await ensureWorkspaceForCreateExternal(cwd, firstAgentContext);
    await emitWorkspaceUpdatesExternal([workspaceId]);
    return workspaceId;
  };
  const emitWorkspaceUpdateForCwdExternal = async (cwd: string) => {
    const workspaceIds = workspaceIdsOnCheckout(await workspaceRegistry.list(), cwd);
    await emitWorkspaceUpdatesExternal(workspaceIds);
  };
  const emitExternalSessionMessage = (message: SessionOutboundMessage) => {
    wsServer?.broadcast(wrapSessionMessage(message));
  };
  const workspaceAutoName = new WorkspaceAutoName({
    agentManager,
    workspaceRegistry,
    workspaceGitService,
    providerSnapshotManager,
    readDaemonConfig: () => ({
      metadataGeneration: daemonConfigStore.get().metadataGeneration,
    }),
    gitMutation: createGitMutationService({
      workspaceGitService,
      logger,
    }),
    emitWorkspaceUpdateForCwd: emitWorkspaceUpdateForCwdExternal,
    emitWorkspaceUpdateForWorkspaceId: async (workspaceId) => {
      await emitWorkspaceUpdatesExternal([workspaceId]);
    },
    logger,
  });

  const autoCleanCutDeps: AutoCleanCutDeps = {
    agentManager,
    providerSnapshotManager,
    getCleanCutSettings: () => daemonConfigStore.get().cleanCut,
    logger,
  };
  const usageLimitAutoResume = setupUsageLimitAutoResume({
    agentManager,
    isEnabled: () => daemonConfigStore.get().autoResumeOnUsageLimit !== false,
    resume: async (agentId, prompt, { limitDetectedAt }) => {
      await maybeAutoCleanCut(autoCleanCutDeps, {
        agentId,
        lastProviderTurnAt: limitDetectedAt,
        trigger: "usage_limit",
      });
      await sendPromptToAgent({
        agentManager,
        agentStorage,
        agentId,
        prompt,
        unarchive: false,
        logger,
      });
    },
    logger,
  });
  daemonConfigStore.onFieldChange("autoResumeOnUsageLimit", (value) => {
    if (value === false) usageLimitAutoResume.cancelAll();
  });

  const usageStats = createUsageStatsReporter({
    froggHome: config.froggHome,
    version: daemonVersion,
    product: `${brand.id}-daemon`,
    collectorUrl: brand.services.collectorUrl,
    isEnabled: () => daemonConfigStore.get().usageStats === true,
    enabledProviders: () =>
      Object.values(daemonConfigStore.get().providers).filter((p) => p.enabled !== false).length,
    logger,
  });
  // FROGG_RS_NATIVE_HOST: the Rust front sends usage statistics (hostsvc/usage_stats.rs).
  if (process.env.FROGG_RS_NATIVE_HOST !== "1") usageStats.start();

  // A changed node (a re-login, a new key expiry) reaches connected apps through server_info.
  const tailscaleMonitor = createTailscaleMonitor();
  // FROGG_RS_NATIVE_SERVER_INFO: the front owns the Tailscale node and stamps it on server_info.
  if (process.env.FROGG_RS_NATIVE_SERVER_INFO !== "1") {
    tailscaleMonitor.start(() => wsServer?.broadcastServerInfoChanged());
  }
  daemonConfigStore.onFieldChange("usageStats", (value) => {
    if (process.env.FROGG_RS_NATIVE_HOST !== "1") usageStats.setEnabled(value === true);
  });

  // Assigned once the speech service exists, further down.
  let pluginSpeechService: SpeechService | null = null;
  const pluginService = new PluginService({
    froggHome: config.froggHome,
    logger,
    policy: brand.plugins,
    // Beta builds are the developer channel: local plugin folders link out of the box.
    localLinking: !isStableVersion(daemonVersion),
    agents: createPluginAgentBridge({
      agentManager,
      agentStorage,
      logger,
      workspaceGit: workspaceGitService,
      workspaces: workspaceRegistry,
    }),
    speech: createPluginSpeechBridge({
      resolve: () => pluginSpeechService,
      logger,
    }),
    host: {
      version: daemonVersion,
      features: PLUGIN_HOST_FEATURES,
      workspaces: createPluginWorkspacesBridge({
        projects: projectRegistry,
        workspaces: workspaceRegistry,
      }),
      todos: createPluginTodosBridge({ todos: projectTodoService }),
    },
  });

  setupAutoArchiveOnMergeUnlessNative({
    froggHome: config.froggHome,
    froggWorktreesBaseRoot: config.worktreesRoot,
    daemonConfigStore,
    workspaceGitService,
    github,
    agentManager,
    agentStorage,
    terminalManager,
    logger,
    findWorkspaceIdForCwd: findWorkspaceIdForCwdExternal,
    listActiveWorkspaces: listActiveWorkspacesExternal,
    getAutoArchivedChangeRequestUrl: async (workspaceId) =>
      (await workspaceRegistry.get(workspaceId))?.autoArchivedChangeRequestUrl ?? null,
    archiveWorkspaceRecord: archiveWorkspaceRecordExternal,
    markWorkspaceArchiving: markWorkspaceArchivingExternal,
    clearWorkspaceArchiving: clearWorkspaceArchivingExternal,
    emitWorkspaceUpdatesForWorkspaceIds: emitWorkspaceUpdatesExternal,
  });

  const stopAutoArchiveIdleSweep = startAutoArchiveIdleSweep({
    // The native agents hub (FROGG_RS_NATIVE_AGENTS) runs its own sweep.
    getDays: () => idleSweepDays(daemonConfigStore.get().autoArchiveIdleAgentsAfterDays),
    listRecords: () => agentStorage.list(),
    isBusy: (agentId) => {
      const agent = agentManager.getAgent(agentId);
      if (!agent) return false;
      return (
        agent.lifecycle === "running" ||
        agent.lifecycle === "initializing" ||
        agent.pendingPermissions.size > 0 ||
        agentManager.hasInFlightRun(agentId)
      );
    },
    archive: (agentId) => archiveAgentCommand({ agentManager, agentStorage, logger }, agentId),
    logger,
  });

  const createFroggWorktreeForTools = async (
    input: Parameters<typeof createFroggWorktreeWorkflow>[1],
    serviceOptions?: Parameters<typeof createFroggWorktreeWorkflow>[2],
  ) => {
    return createFroggWorktreeWorkflow(
      {
        froggHome: config.froggHome,
        worktreesRoot: config.worktreesRoot,
        createFroggWorktree: async (workflowInput, workflowOptions) => {
          return createRegisteredFroggWorktree(workflowInput, {
            github,
            ...(workflowOptions?.resolveDefaultBranch
              ? {
                  resolveDefaultBranch: workflowOptions.resolveDefaultBranch,
                }
              : {}),
            workspaceGitService,
            workspaceProvisioning,
          });
        },
        warmWorkspaceGitData: async (workspace) => {
          await Promise.all(
            wsServer
              ?.listSessions()
              .map((session) => session.warmWorkspaceGitDataForWorkspace(workspace)) ?? [],
          );
        },
        autoNameWorkspaceBranchForFirstAgent: (autoNameInput) =>
          workspaceAutoName.scheduleForWorktree(autoNameInput),
        emitWorkspaceUpdateForWorkspaceId: async (workspaceId) => {
          await emitWorkspaceUpdatesExternal([workspaceId]);
        },
        cacheWorkspaceSetupSnapshot: () => {},
        startWorkspaceSetup: (workspaceId, operation) =>
          workspaceSetupRuntime.start(workspaceId, operation),
        emit: emitExternalSessionMessage,
        sessionLogger: logger,
        terminalManager,
        archiveWorkspaceRecord: archiveWorkspaceRecordExternal,
        serviceProxy,
        scriptRuntimeStore,
        getDaemonTcpPort: publicTcpPort,
        getWorkspaceServiceBindHost: workspaceServiceBindHost,
        serviceProxyPublicBaseUrl,
        onScriptsChanged: null,
      },
      input,
      serviceOptions,
    );
  };

  const createAgentCommandDependencies: CreateAgentCommandDependencies = {
    agentManager,
    agentStorage,
    logger,
    froggHome: config.froggHome,
    worktreesRoot: config.worktreesRoot,
    terminalManager,
    providerSnapshotManager,
    createFroggWorktree: createFroggWorktreeForTools,
    ensureWorkspaceForCreate: ensureWorkspaceForCreateAndBroadcastExternal,
  };
  const createAgent = (input: Parameters<typeof createAgentCommand>[1]) =>
    createAgentCommand(createAgentCommandDependencies, input);
  const archiveWorkspaceByIdExternal = (workspaceId: string, requestId: string) =>
    archiveByScope(
      {
        froggHome: config.froggHome,
        froggWorktreesBaseRoot: config.worktreesRoot,
        github,
        workspaceGitService,
        agentManager,
        agentStorage,
        findWorkspaceIdForCwd: findWorkspaceIdForCwdExternal,
        listActiveWorkspaces: listActiveWorkspacesExternal,
        getWorkspace: (workspaceIdToGet) => workspaceRegistry.get(workspaceIdToGet),
        archiveWorkspaceRecord: archiveWorkspaceRecordExternal,
        emitWorkspaceUpdatesForWorkspaceIds: emitWorkspaceUpdatesExternal,
        markWorkspaceArchiving: markWorkspaceArchivingExternal,
        clearWorkspaceArchiving: clearWorkspaceArchivingExternal,
        killTerminalsForWorkspace: (workspaceIdToKill) =>
          killTerminalsForWorkspace({ terminalManager, sessionLogger: logger }, workspaceIdToKill),
        stopWorkspaceSetup: (workspaceIdToStop) => workspaceSetupRuntime.stop(workspaceIdToStop),
        sessionLogger: logger,
      },
      { scope: { kind: "workspace", workspaceId }, requestId },
    );
  const hubAgentLifecycle = new CreateAgentLifecycleDispatch({
    froggHome: config.froggHome,
    worktreesRoot: config.worktreesRoot,
    agentManager,
    agentStorage,
    github,
    workspaceGitService,
    createFroggWorktreeWorkflow: createFroggWorktreeForTools,
    archiveAgentForClose: (agentId) =>
      archiveAgentCommand({ agentManager, agentStorage, logger }, agentId),
    findWorkspaceIdForCwd: findWorkspaceIdForCwdExternal,
    listActiveWorkspaces: listActiveWorkspacesExternal,
    archiveWorkspaceRecord: archiveWorkspaceRecordExternal,
    emit: emitExternalSessionMessage,
    emitAgentRemove: async () => undefined,
    emitWorkspaceUpdatesForWorkspaceIds: emitWorkspaceUpdatesExternal,
    markWorkspaceArchiving: markWorkspaceArchivingExternal,
    clearWorkspaceArchiving: clearWorkspaceArchivingExternal,
    killTerminalsForWorkspace: (workspaceId) =>
      killTerminalsForWorkspace({ terminalManager, sessionLogger: logger }, workspaceId),
    logger,
  });
  const hubRelationships = new HubRelationshipController({
    froggHome: config.froggHome,
    hostname: getHostname(),
    serverId,
    daemonPublicKey: daemonKeyPair.publicKeyB64,
    logger,
    remote: dependencies.hubRelationshipRemote ?? new DirectHubRelationshipRemote(),
    clock: dependencies.hubRelationshipClock,
    retryPolicy: dependencies.hubRelationshipRetryPolicy,
    createDaemonId: dependencies.createHubDaemonId,
    attachSocket: async (socket, options) => {
      if (!wsServer) throw new Error("WebSocket server is not running");
      await wsServer.attachExternalSocket(
        socket,
        { transport: "hub", hubDaemonId: options.daemonId },
        {
          principalId: options.principalId,
          permissions: options.permissions,
          hubExecutionAgents: options.agents,
        },
        options.sessionProtocol === "legacy"
          ? {
              type: "hello",
              clientId: `hub:${options.daemonId}`,
              clientType: "hub",
              protocolVersion: 1,
            }
          : undefined,
      );
    },
    updateAttachedPermissions: (principalId, permissions) => {
      if (!wsServer) throw new Error("WebSocket server is not running");
      wsServer.updatePrincipalPermissions(principalId, permissions);
    },
    createExecutionAgents: (daemonId) =>
      new DaemonExecutions({
        daemonId,
        agentManager,
        agentStorage,
        createAgent,
        interruptAgent: (agentId) => cancelAgentRunCommand({ agentManager, logger }, agentId),
        archiveWorkspace: archiveWorkspaceByIdExternal,
        cleanupFailedCreate: (input) =>
          hubAgentLifecycle.cleanupCreatedWorktreeAfterFailedAgentCreate(input),
      }),
  });

  logger.info({ elapsed: elapsed() }, "Loading persisted agent registry");
  const persistedRecords = await agentStorage.list();
  logger.info(
    { elapsed: elapsed() },
    `Agent registry loaded (${persistedRecords.length} record${
      persistedRecords.length === 1 ? "" : "s"
    }); agents will initialize on demand`,
  );
  logger.info(
    "Voice mode configured for agent-scoped resume flow (no dedicated voice assistant provider)",
  );
  logger.info({ elapsed: elapsed() }, "Preparing voice and MCP runtime");

  const createAgentToolHostDependencies = (
    runtime: FroggToolRuntimeContext,
  ): FroggToolHostDependencies => ({
    agentManager,
    agentStorage,
    terminalManager,
    getDaemonTcpPort: publicTcpPort,
    providerSnapshotManager,
    github,
    workspaceGitService,
    findWorkspaceIdForCwd: findWorkspaceIdForCwdExternal,
    listActiveWorkspaces: listActiveWorkspacesExternal,
    archiveWorkspaceRecord: archiveWorkspaceRecordExternal,
    emitWorkspaceUpdatesForWorkspaceIds: emitWorkspaceUpdatesExternal,
    workspaceRegistry,
    projectRegistry,
    createDirectoryWorkspace: async (cwd, title, projectId) => {
      const workspace = await workspaceProvisioning.createWorkspaceForDirectory(
        cwd,
        title,
        projectId,
      );
      await emitWorkspaceUpdatesExternal([workspace.workspaceId]);
      return workspace;
    },
    workspaceScripts: createWorkspaceScriptsService({
      serviceProxy,
      scriptRuntimeStore,
      terminalManager,
      workspaceRegistry,
      projectRegistry,
      workspaceGitService,
      getDaemonTcpPort: publicTcpPort,
      getWorkspaceServiceBindHost: workspaceServiceBindHost,
      serviceProxyPublicBaseUrl,
      resolveScriptHealth: (hostname) => scriptHealthMonitor.getHealthForHostname(hostname),
      logger,
      // MCP operations do not belong to one WebSocket session, so lifecycle
      // status updates fan out to every connected client.
      emit: (message) => wsServer?.broadcast(wrapSessionMessage(message)),
      spawnWorkspaceScript,
      globalServicePorts: loadPersistedConfig(config.froggHome).worktrees?.servicePorts,
    }),
    markWorkspaceArchiving: markWorkspaceArchivingExternal,
    clearWorkspaceArchiving: clearWorkspaceArchivingExternal,
    ensureWorkspaceForCreate: createAgentCommandDependencies.ensureWorkspaceForCreate,
    createFroggWorktree: createAgentCommandDependencies.createFroggWorktree,
    browserToolsEnabled: browserToolsPolicy.isEnabled(),
    browserToolsBroker,
    projectTodos: projectTodoService,
    connectors: pluginService,
    froggHome: config.froggHome,
    worktreesRoot: config.worktreesRoot,
    callerAgentId: runtime.callerAgentId,
    enableVoiceTools: runtime.enableVoiceTools,
    voiceOnly: runtime.voiceOnly,
    resolveSpeakHandler: (agentId) => wsServer?.resolveVoiceSpeakHandler(agentId) ?? null,
    resolveCallerContext: (agentId) => wsServer?.resolveVoiceCallerContext(agentId) ?? null,
    logger,
  });
  const createAgentToolCatalog = (runtime: FroggToolRuntimeContext) =>
    createFroggToolCatalog(createAgentToolHostDependencies(runtime));
  const setAgentProviderToolsEnabled = (enabled: boolean) => {
    agentProviderRuntime.setFroggToolCatalog(enabled ? createAgentToolCatalog({}) : null);
  };
  agentManager.setFroggToolCatalogFactory(createAgentToolCatalog);
  // Hidden capability summary so agents know which connectors this host runs.
  agentManager.setConnectorContextResolver(() =>
    agentConnectorSummary(pluginService.listAgentConnectors()),
  );
  agentManager.setFroggToolsEnabled(config.mcpInjectIntoAgents !== false);
  setAgentProviderToolsEnabled(config.mcpEnabled !== false && config.mcpInjectIntoAgents !== false);

  connectorService = createNodeConnectorService({
    froggHome: config.froggHome,
    getPublicUrl: () =>
      relayRuntime?.getConnectorUrl() ??
      buildRelayConnectorUrl(
        {
          enabled: daemonConfigStore.get().relay?.enabled ?? false,
          publicEndpoint: config.relayPublicEndpoint ?? "",
          publicUseTls: config.relayPublicUseTls ?? true,
        },
        serverId,
      ),
    // A connector client is not an agent: no caller id, so no cwd/mode inheritance, and the
    // connector toolset never includes browser or terminal tools.
    createMcpServer: async (grant) =>
      createConnectorMcpServer({
        catalog: await createFroggToolCatalog(createAgentToolHostDependencies({})),
        scopes: grant.scopes,
        version: daemonVersion,
        todoHost: {
          todos: projectTodoService,
          listProjects: async () =>
            (await projectRegistry.list())
              .filter((project) => !project.archivedAt)
              .map((project) => ({
                projectId: project.projectId,
                displayName: project.displayName,
              })),
        },
      }),
    onError: (err) => logger.error({ err }, "Connector request failed"),
  });

  let mcpEnabled = config.mcpEnabled ?? true;
  let agentMcpBaseUrl: string | null = null;
  {
    const agentMcpRoute = "/mcp/agents";

    const createAgentMcpSession = async (callerAgentId?: string) => {
      const agentMcpServer = await createAgentMcpServer(
        createAgentToolHostDependencies({ callerAgentId }),
      );

      // Stateless mode: each HTTP request builds a fresh server + transport that is
      // torn down when the response closes, so no per-session state is retained between
      // requests. The agent control plane only lists and calls tools, neither of which
      // needs cross-request state, so sessions would only pin memory for the life of the
      // daemon (agents that exit without a clean DELETE never get reaped).
      const transport = new StreamableHTTPServerTransport({
        sessionIdGenerator: undefined,
        // NOTE: We enforce a Vite-like host allowlist at the app/websocket layer.
        // StreamableHTTPServerTransport's built-in check requires exact Host header matches.
        enableDnsRebindingProtection: false,
      });
      Object.assign(transport, {
        onerror: (err: Error) => {
          logger.error({ err }, "Agent MCP transport error");
        },
      });

      await agentMcpServer.connect(transport);
      return { server: agentMcpServer, transport };
    };

    const runAgentMcpRequest = async (
      req: express.Request,
      res: express.Response,
    ): Promise<void> => {
      if (!mcpEnabled) {
        res.status(404).json({ error: "Agent MCP endpoint disabled" });
        return;
      }
      // This route is exempt from the global bearer middleware, so it
      // authenticates here: a per-agent token derived from the run secret, the
      // run secret itself, a paired device with an operator role, or the daemon
      // password. Never locality alone — this endpoint drives agents.
      const mcpAuth = await authorizeAgentMcpRequest({
        auth: authConfig,
        req,
        capabilityToken: agentMcpAuthToken,
        authorizationHeader: req.header("authorization"),
      });
      if (!mcpAuth.ok) {
        res.status(mcpAuth.status).json({
          error: mcpAuth.status === 429 ? "Too many failed attempts" : "Unauthorized",
        });
        return;
      }
      if (config.mcpDebug) {
        logger.debug(
          {
            method: req.method,
            url: req.originalUrl,
            sessionId: req.header("mcp-session-id"),
            authorization: req.header("authorization") ? MCP_DEBUG_SECRET : undefined,
            body: describeMcpDebugPayload(req.body),
          },
          "Agent MCP request",
        );
      }
      try {
        // Stateless: GET (standalone SSE) and DELETE (session termination) have no
        // meaning without sessions. The MCP client tolerates 405 on the GET stream
        // and never issues a DELETE because it is never handed a session id.
        if (req.method !== "POST") {
          res.status(405).json({
            jsonrpc: "2.0",
            error: {
              code: -32000,
              message: "Method not allowed",
            },
            id: null,
          });
          return;
        }
        // The caller identity comes from the presented credential, never from
        // the query string: `?callerAgentId=` was spoofable by any caller.
        const { server, transport } = await createAgentMcpSession(
          mcpAuth.callerAgentId ?? undefined,
        );
        res.on("close", () => {
          void transport.close();
          void server.close();
        });

        await transport.handleRequest(
          req as unknown as IncomingMessage,
          res as unknown as ServerResponse,
          req.body,
        );
      } catch (err) {
        logger.error({ err }, "Failed to handle Agent MCP request");
        if (!res.headersSent) {
          res.status(500).json({
            jsonrpc: "2.0",
            error: {
              code: -32603,
              message: "Internal MCP server error",
            },
            id: null,
          });
        }
      }
    };

    const handleAgentMcpRequest: express.RequestHandler = (req, res) => {
      void runAgentMcpRequest(req, res);
    };

    // The Rust front's native `/mcp/agents` (FROGG_RS_NATIVE_MCP): what it needs to
    // authenticate callers, and the tool methods it hands back to Node.
    frontMcpInfo = (_req, res) => {
      // `injectUrl`: what native agents get as their `frogg` MCP server (null when off).
      // `toolGroups`: the optional tool groups this host registers, so the front can
      // answer tools/list itself; `voiceCallers`: agents whose tool sessions carry a voice
      // context, which the front leaves to Node.
      res.json({
        enabled: mcpEnabled,
        capabilityToken: agentMcpAuthToken,
        injectUrl: agentMcpBaseUrl,
        toolGroups: {
          browser: browserToolsPolicy.isEnabled(),
          todos: true,
          connectors: true,
        },
        voiceCallers: wsServer?.listVoiceCallerIds() ?? [],
      });
    };
    // What native tool bodies still need from Node: a Node-owned caller agent's
    // placement, and a directory workspace minted for a cwd (`ensureWorkspaceForCreate`).
    const createFrontMcpWorktree = async (
      cwd: string,
      target: CreateAgentWorktreeTarget,
      prompt: string,
    ) => {
      const create = createAgentCommandDependencies.createFroggWorktree;
      if (!create) throw new Error("Worktree service is not configured");
      const base = {
        cwd,
        firstAgentContext: prompt ? { prompt } : {},
        runSetup: false,
        froggHome: config.froggHome,
        worktreesRoot: config.worktreesRoot,
      } as const;
      switch (target.mode) {
        case "branch-off":
          return create(
            {
              ...base,
              worktreeSlug: target.newBranch,
              action: "branch-off",
              ...(target.base ? { refName: target.base } : {}),
            },
            target.base ? { resolveDefaultBranch: async () => target.base! } : undefined,
          );
        case "checkout-branch":
          return create({
            ...base,
            action: "checkout",
            refName: target.branch,
          });
        case "checkout-pr":
          return create({
            ...base,
            action: "checkout",
            githubPrNumber: target.prNumber,
          });
      }
    };
    frontMcpHost = (req, res) => {
      const body = req.body as {
        op?: unknown;
        callerAgentId?: unknown;
        cwd?: unknown;
        workspaceId?: unknown;
        target?: unknown;
        prompt?: unknown;
      };
      void (async () => {
        // Native create_agent (FROGG_RS_NATIVE_AGENTS): the workspace an agent goes in.
        if (body.op === "workspace" && typeof body.workspaceId === "string") {
          const workspace = (await listActiveWorkspacesExternal()).find(
            (candidate) => candidate.workspaceId === body.workspaceId,
          );
          res.json(
            workspace
              ? { workspaceId: workspace.workspaceId, cwd: workspace.cwd }
              : { error: `Workspace ${body.workspaceId} not found` },
          );
          return;
        }
        if (body.op === "create-worktree" && typeof body.cwd === "string") {
          const target = CreateAgentWorktreeTargetSchema.safeParse(body.target);
          if (!target.success) {
            res.status(400).json({ error: "Invalid worktree target" });
            return;
          }
          try {
            const created = await createFrontMcpWorktree(
              body.cwd,
              target.data,
              typeof body.prompt === "string" ? body.prompt : "",
            );
            res.json({
              workspaceId: created.workspace.workspaceId,
              cwd: created.workspace.cwd,
            });
          } catch (error) {
            res.json({
              error: error instanceof Error ? error.message : String(error),
            });
          }
          return;
        }
        if (body.op === "caller" && typeof body.callerAgentId === "string") {
          const agent = agentManager.getAgent(body.callerAgentId);
          res.json({
            caller: agent ? { cwd: agent.cwd, workspaceId: agent.workspaceId ?? null } : null,
          });
          return;
        }
        if (body.op === "todo-changed") {
          const change = req.body as { projectId?: unknown; item?: unknown };
          if (
            typeof change.projectId !== "string" ||
            !change.item ||
            typeof change.item !== "object"
          ) {
            res.status(400).json({ error: "Invalid to-do change" });
            return;
          }
          projectTodoService.announceExternalUpsert(
            change.projectId,
            change.item as Parameters<typeof projectTodoService.announceExternalUpsert>[1],
          );
          res.json({ ok: true });
          return;
        }
        if (body.op === "ensure-workspace" && typeof body.cwd === "string") {
          try {
            const workspaceId = await ensureWorkspaceForCreateAndBroadcastExternal(body.cwd);
            res.json({ workspaceId });
          } catch (error) {
            res.json({
              error: error instanceof Error ? error.message : String(error),
            });
          }
          return;
        }
        res.status(400).json({ error: "Invalid MCP host op" });
      })().catch((err: unknown) => {
        logger.error({ err }, "Front MCP host op failed");
        if (!res.headersSent) res.status(500).end();
      });
    };
    frontMcpRpc = (req, res) => {
      const body = req.body as { callerAgentId?: unknown; message?: unknown };
      const parsed = JSONRPCMessageSchema.safeParse(body?.message);
      if (!parsed.success) {
        res.status(400).json({ error: "Invalid JSON-RPC message" });
        return;
      }
      const callerAgentId = typeof body.callerAgentId === "string" ? body.callerAgentId : undefined;
      const abort = new AbortController();
      res.on("close", () => abort.abort());
      void (async () => {
        const server = await createAgentMcpServer(
          createAgentToolHostDependencies({ callerAgentId }),
        );
        const reply = await dispatchMcpMessage(server, parsed.data, abort.signal);
        if (!res.headersSent) res.json({ reply });
      })().catch((err: unknown) => {
        logger.error({ err }, "Failed to handle front Agent MCP request");
        if (!res.headersSent) res.status(500).end();
      });
    };

    app.post(agentMcpRoute, handleAgentMcpRequest);
    app.get(agentMcpRoute, handleAgentMcpRequest);
    app.delete(agentMcpRoute, handleAgentMcpRequest);
    logger.info({ route: agentMcpRoute, enabled: mcpEnabled }, "Agent MCP route mounted");
  }

  const speechService = createSpeechService({
    logger,
    openaiConfig: config.openai,
    speechConfig: config.speech,
  });
  pluginSpeechService = speechService;
  logger.info({ elapsed: elapsed() }, "Speech service created");

  const spokenAlerts = createSpokenAlertService({
    enabled: isSpokenNotificationsEnabled(config.speech),
    resolveTts: () => speechService.resolveTts(),
    cache: createTtsCache({ dir: path.join(config.froggHome, "tts-cache") }),
    logger,
  });
  mountNotificationAudioRoute({ app, spokenAlerts, logger });

  const companion = await startCompanionRuntime({
    config,
    logger,
    speechService,
    agentManager,
    agentStorage,
    workspaceRegistry,
    createAgentCommandDependencies,
    emitWorkspaceUpdatesExternal,
    providerSnapshotManager,
    daemonConfigStore,
    pluginService,
    frontPluginFeatures: () => frontPluginFeatures,
    onFrontPluginFeatures: (listener) => {
      onFrontPluginFeatures = listener;
    },
  });

  logger.info({ elapsed: elapsed() }, "Bootstrap complete, ready to start listening");

  const start = async () => {
    let mainStarted = false;
    try {
      if (serviceProxyListenTarget) {
        const boundServiceProxyTarget = await serviceProxy.startStandalone({
          listenTarget: serviceProxyListenTarget,
        });
        serviceProxyListenTarget = boundServiceProxyTarget;
        logger.info(
          {
            listen: formatListenTarget(serviceProxyListenTarget),
            publicBaseUrl: serviceProxyPublicBaseUrl,
            elapsed: elapsed(),
          },
          "Service proxy listening",
        );
      }

      // Start main HTTP server
      await new Promise<void>((resolve, reject) => {
        const onError = (err: Error) => {
          httpServer.off("listening", onListening);
          reject(err);
        };
        const onListening = () => {
          httpServer.off("error", onError);
          mainStarted = true;
          const logAndResolve = async () => {
            boundListenTarget = resolveBoundListenTarget(listenTarget, httpServer);
            const mcpBaseUrl = createAgentMcpBaseUrl(boundListenTarget);
            agentMcpBaseUrl =
              !mcpEnabled || config.mcpInjectIntoAgents === false ? null : mcpBaseUrl;
            agentManager.setMcpBaseUrl(agentMcpBaseUrl);
            agentManager.setFroggToolsEnabled(mcpEnabled && config.mcpInjectIntoAgents !== false);
            daemonConfigStore.onFieldChange("mcp.enabled", (value) => {
              mcpEnabled = value !== false;
              const inject = daemonConfigStore.get().mcp.injectIntoAgents !== false;
              agentManager.setMcpBaseUrl(mcpEnabled && inject ? mcpBaseUrl : null);
              agentManager.setFroggToolsEnabled(mcpEnabled && inject);
              setAgentProviderToolsEnabled(mcpEnabled && inject);
            });
            daemonConfigStore.onFieldChange("mcp.injectIntoAgents", (value) => {
              agentManager.setMcpBaseUrl(mcpEnabled && value ? mcpBaseUrl : null);
              agentManager.setFroggToolsEnabled(mcpEnabled && value !== false);
              setAgentProviderToolsEnabled(mcpEnabled && value !== false);
            });
            daemonConfigStore.onFieldChange("appendSystemPrompt", (value) => {
              agentManager.setAppendSystemPrompt(typeof value === "string" ? value : "");
            });
            const relayEnabled = config.relayEnabled ?? true;
            const relayEndpoint = config.relayEndpoint ?? "";
            const relayPublicEndpoint = config.relayPublicEndpoint ?? relayEndpoint;
            const relayUseTls = config.relayUseTls ?? true;
            const relayPublicUseTls = config.relayPublicUseTls ?? relayUseTls;
            if (boundListenTarget.type === "tcp") {
              logger.info(
                {
                  host: boundListenTarget.host,
                  port: boundListenTarget.port,
                  authRequired: !!config.auth?.password,
                  elapsed: elapsed(),
                },
                `Server listening on http://${boundListenTarget.host}:${boundListenTarget.port}`,
              );
            } else {
              logger.info(
                {
                  path: boundListenTarget.path,
                  authRequired: !!config.auth?.password,
                  elapsed: elapsed(),
                },
                `Server listening on ${boundListenTarget.path}`,
              );
            }
            if (config.auth?.password) {
              logger.info("Daemon password authentication enabled");
            }
            if (
              shouldWarnUnclaimedExposure({
                claimMode: authConfig.access?.claimMode() ?? false,
                claimed: isDaemonClaimed(claimStore, authConfig.password),
                listenTarget: boundListenTarget,
              })
            ) {
              logger.warn(
                { listen: formatListenTarget(boundListenTarget) },
                "Claim mode is on and this daemon is unclaimed while listening beyond loopback: the first client to reach it becomes its owner. Claim it now, or set a password.",
              );
            }

            // Self-update lives next to the listener: the CLI verifies the restarted
            // daemon on this exact address (self-hosting/updates.mdx).
            const updateService = new DaemonUpdateService({
              install: describeDaemonInstall({
                desktopManaged: config.desktopManaged === true,
              }),
              daemonVersion,
              froggHome: config.froggHome,
              listen: formatListenTarget(publicListenTarget()),
              getListen: () => formatListenTarget(publicListenTarget()),
              retainAcrossGatewayRestart: Boolean(config.executionService),
              logger,
            });
            const devDaemonService = new DevDaemonService({ logger });
            const runningVersionRoot = updateService.installInfo.runningRoot;
            const hostResources = createHostResources({
              froggHome: config.froggHome,
              worktreesRoot: config.worktreesRoot,
              versionsDir: runningVersionRoot ? path.dirname(runningVersionRoot) : null,
              listStagingParents: async () =>
                (await projectRegistry.list()).map((project) => path.dirname(project.rootPath)),
              listProtectedPaths: () => {
                const active = getActiveImageAttachmentDir();
                return active ? [active] : [];
              },
              listProviderAccountDirs: () => providerAccountDirs(config.froggHome),
              worktrees: {
                froggHome: config.froggHome,
                worktreesBaseRoot: resolveFroggWorktreesBaseRoot({
                  froggHome: config.froggHome,
                  worktreesRoot: config.worktreesRoot,
                }),
                retentionDays: config.worktreeRetentionDays,
                listRepoRoots: async () =>
                  (await projectRegistry.list()).map((project) => project.rootPath),
                listAccountDirs: () => providerAccountDirs(config.froggHome),
                // A project may itself be registered at a linked worktree.
                listReferencedPaths: async () =>
                  referencedWorktreePaths({
                    projectRoots: (await projectRegistry.list()).map((p) => p.rootPath),
                    agentCwds: agentManager.listAgents().map((agent) => agent.cwd),
                  }),
              },
              logger,
            });
            hostResources.scanner = new StorageScanner({
              froggHome: config.froggHome,
              worktreesBaseRoot: resolveFroggWorktreesBaseRoot({
                froggHome: config.froggHome,
                worktreesRoot: config.worktreesRoot,
              }),
              inventory: hostResources.worktrees,
              listProjects: async () =>
                (await projectRegistry.list()).map((project) => ({
                  projectId: project.projectId,
                  rootPath: project.rootPath,
                  displayName: project.displayName,
                  archivedAt: project.archivedAt ?? null,
                })),
              listWorkspaces: async () =>
                (await workspaceRegistry!.list()).map((workspace) => ({
                  workspaceId: workspace.workspaceId,
                  cwd: workspace.cwd,
                  worktreeRoot: workspace.worktreeRoot ?? null,
                  title: workspace.title ?? null,
                  displayName: workspace.displayName,
                  baseBranch: workspace.baseBranch ?? null,
                  mainRepoRoot: workspace.mainRepoRoot ?? null,
                  archivedAt: workspace.archivedAt ?? null,
                })),
              listAgents: async () =>
                (await agentStorage.list()).map((record) => ({
                  id: record.id,
                  provider: record.provider,
                  cwd: record.cwd,
                  title: record.title ?? null,
                  archived: Boolean(record.archivedAt),
                  lastActivityAt: record.lastActivityAt
                    ? Date.parse(record.lastActivityAt) || null
                    : null,
                  recordPath: agentStorage.recordPath(record.id),
                })),
              listLiveAgentIds: () => agentManager.listAgents().map((agent) => agent.id),
              listReferencedPaths: async () => [
                ...(await projectRegistry.list()).map((project) => project.rootPath),
                ...agentManager.listAgents().map((agent) => agent.cwd),
              ],
              logger: logger.child({ module: "storage-scan" }),
            });
            stopWorktreeSweep = startStaleWorktreeSweep(hostResources.worktrees, {
              enabled: config.worktreeRetentionDays !== 0,
              logger,
            });
            // Archive policy (D2): archive prunes build output straight away;
            // a checkout idle in the archive past 7 days is shelved (snapshot
            // ref, then removed). Runs alongside the stale sweep's cadence. The Rust
            // front runs it when it owns the registry (workspaces/archive_policy.rs).
            const startArchivePolicy = () => {
              if (registryOutbox) return;
              const archiveView = createWorkspaceArchiveViewService({
                froggHome: config.froggHome,
                worktreesRoot: config.worktreesRoot,
                listWorkspaces: () => workspaceRegistry!.list(),
                removeWorkspaceRecord: (workspaceId) => workspaceRegistry!.remove(workspaceId),
                archiveWorkspaceRecord: (workspaceId, archivedAt) =>
                  workspaceRegistry!.archive(workspaceId, archivedAt),
                listAgentRecords: () => agentStorage.list(),
              });
              // One-time: archive "ghost" workspaces (every agent archived, workspace
              // still active) left by older Rust clients. A marker keeps it to one run.
              const ghostMarker = path.join(config.froggHome, "migrations", "archive-ghosts-v1");
              void (async () => {
                if (existsSync(ghostMarker)) return;
                const migrated = await archiveView.migrateGhosts();
                mkdirSync(path.dirname(ghostMarker), { recursive: true });
                writeFileSync(
                  ghostMarker,
                  JSON.stringify({ at: new Date().toISOString(), migrated }),
                );
                if (migrated.length > 0) {
                  logger.info({ migrated }, "Archived ghost workspaces left by agent-only archive");
                }
              })().catch((err: unknown) =>
                logger.warn({ err }, "Ghost workspace migration failed"),
              );
              const runAutoShelve = () =>
                void archiveView
                  .autoShelve()
                  .then((shelved) => {
                    if (shelved.length > 0)
                      logger.info({ shelved }, "Auto-shelved archived worktrees");
                    return shelved;
                  })
                  .catch((err: unknown) => logger.warn({ err }, "Archive auto-shelve failed"));
              const first = setTimeout(runAutoShelve, 10 * 60 * 1000);
              const every = setInterval(runAutoShelve, 6 * 60 * 60 * 1000);
              first.unref?.();
              every.unref?.();
              const stopSweep = stopWorktreeSweep;
              stopWorktreeSweep = () => {
                stopSweep?.();
                clearTimeout(first);
                clearInterval(every);
              };
            };
            startArchivePolicy();
            // Non-blocking: a slow or failing sweep never delays or breaks startup.
            void (async () =>
              sweepFroggDebris({
                logger,
                stagingParents: await hostResources.storage.listStagingParents().catch(() => []),
                protectedPaths: [getActiveImageAttachmentDir()].filter(
                  (p): p is string => p !== null,
                ),
              }))();

            autoUpdater = new DaemonAutoUpdater({
              service: updateService,
              getConfig: () => daemonConfigStore.get().autoUpdate,
              hasRunningAgents: () =>
                !config.executionService &&
                agentManager.listAgents().some((agent) => agent.lifecycle === "running"),
              lastResult: () => updateService.status().lastResult,
              attempts: createFileAutoUpdateAttemptStore(config.froggHome, logger),
              logger,
            });

            wsServer = new VoiceAssistantWebSocketServer(
              httpServer,
              logger,
              serverId,
              agentManager,
              agentStorage,
              downloadTokenStore,
              config.froggHome,
              daemonConfigStore,
              mcpBaseUrl,
              {
                getAllowedOrigins: () => new Set([...allowedOrigins, ...publicOrigins()]),
                isTrustedOrigin: (origin, requestHost) =>
                  webUiServer.isWebClientOrigin(origin, requestHost),
                getHostnames: () => configuredHostnames,
                hostnameCheckOptions,
                daemonStatusRpc: dependencies.serverFeatureOverrides?.daemonStatusRpc,
                relayConfig: dependencies.serverFeatureOverrides?.relayConfig,
                startPaused: true,
                ...(nativePush ? { nativePush } : {}),
              },
              workspaceAutoName,
              authConfig,
              speechService,
              terminalManager,
              {
                finalTimeoutMs: config.dictationFinalTimeoutMs,
              },
              daemonVersion,
              (intent) => {
                try {
                  config.onLifecycleIntent?.(intent);
                } catch (error) {
                  logger.error({ err: error, intent }, "Failed to handle daemon lifecycle intent");
                }
              },
              projectRegistry,
              workspaceRegistry,
              checkoutDiffManager,
              serviceProxy,
              scriptRuntimeStore,
              handleBranchChange,
              publicTcpPort,
              workspaceServiceBindHost,
              (hostname) => scriptHealthMonitor.getHealthForHostname(hostname),
              workspaceGitService,
              github,
              config.pushNotificationSender,
              providerSnapshotManager,
              {
                get listen() {
                  return formatListenTarget(publicListenTarget());
                },
                worktreesRoot: config.worktreesRoot,
                get appBaseUrl() {
                  return appBaseUrl;
                },
                desktopManaged: config.desktopManaged === true,
                update: updateService,
                service: new DaemonServiceInstaller({
                  froggHome: config.froggHome,
                  cliLauncher: updateService.installInfo.cliLauncher,
                  desktopManaged: config.desktopManaged === true,
                  logger,
                }),
                devDaemon: devDaemonService,
                webUi: webUiServer,
                hostResources,
                skills: skillCatalog,
                getStorageAlerts: () => resolveStorageAlerts(daemonConfigStore.get()),
                getSecurityPosture,
                connector: connectorService ?? undefined,
                getTailscaleStatus: () => tailscaleMonitor.get(),
                setSecurityFindingAcknowledged,
                getRelayConfig: () =>
                  relayRuntime?.getConfig() ?? {
                    enabled: daemonConfigStore.get().relay?.enabled ?? relayEnabled,
                    endpoint: relayEndpoint,
                    publicEndpoint: relayPublicEndpoint,
                    useTls: relayUseTls,
                    publicUseTls: relayPublicUseTls,
                  },
              },
              serviceProxyPublicBaseUrl,
              browserToolsBroker,
              hubRelationships,
              workspaceSetupRuntime,
              workspaceLabelService,
              spokenAlerts,
              companion,
            );
            wsServer.setProjectTodoService(projectTodoService);
            wsServer.setDeviceAccessServices({
              deviceAccess: deviceAccessService,
              presence: presenceService,
            });
            wsServer.setDeviceRoleStore(deviceRoleStoreFrom(claimStore));
            wsServer.setPluginService(pluginService);
            wsServer.beginAcceptingConnections();
            startPluginsUnlessNative(pluginService, logger);
            {
              const server = wsServer;
              updateService.setBroadcaster((msg) => server.broadcast(wrapSessionMessage(msg)));
            }
            {
              const server = wsServer;
              storageAlertMonitor = new StorageAlertMonitor({
                storage: hostResources.storage,
                getAlerts: () => resolveStorageAlerts(daemonConfigStore.get()),
                onLevelChange: (alert, previousLevel) =>
                  server.broadcastStorageAlert(alert, previousLevel),
                logger: logger.child({ module: "storage-alerts" }),
              });
              hostResources.storageAlerts = storageAlertMonitor;
              storageAlertMonitor.start();
            }
            {
              const server = wsServer;
              const branchHygiene = new BranchHygieneService({
                froggHome: config.froggHome,
                worktrees: hostResources.worktrees,
                listRepoRoots: async () =>
                  (await projectRegistry.list())
                    .filter((project) => !project.archivedAt)
                    .map((project) => project.rootPath),
                listLiveAgentCwds: () => agentManager.listAgents().map((agent) => agent.cwd),
                logger: logger.child({ module: "branch-hygiene" }),
              });
              branchHygiene.onPrompt((prompt) => server.broadcastBranchHygienePrompt(prompt));
              hostResources.branchHygiene = branchHygiene;
              branchHygiene.start();
              stopBranchHygiene = () => branchHygiene.stop();
            }
            autoUpdater.start();
            // Fire-and-forget: continue agents a previous daemon stop cut off mid-turn.
            // FROGG_RESUME_INTERRUPTED_TURNS=0 turns it off for a daemon that shares provider
            // sessions with another one (the development daemon), which must never drive them.
            if (process.env.FROGG_RESUME_INTERRUPTED_TURNS !== "0")
              void resumeInterruptedAgents({
                agentManager,
                agentStorage,
                logger,
                beforeResume: async (agentId, interruptedAt) => {
                  await maybeAutoCleanCut(autoCleanCutDeps, {
                    agentId,
                    lastProviderTurnAt: interruptedAt,
                    trigger: "daemon_restart",
                  });
                },
              }).catch((err) => logger.error({ err }, "Interrupted-turn resume failed"));
            // Under FROGG_RS_NATIVE_RELAY the Rust front resolves relay config (config.json,
            // FROGG_RELAY_*, launch flags) and runs the relay itself, with or without this
            // worker. The runtime here keeps the connector URL and host settings, which persist
            // to config.json for the front to pick up; it opens no sockets.
            const nativeRelayTransport: typeof startRelayTransport | undefined =
              process.env.FROGG_RS_NATIVE_RELAY === "1" && authConfig.frontSecret
                ? () => ({ stop: async () => undefined })
                : undefined;
            relayRuntime = createRelayRuntime({
              config: {
                enabled: relayEnabled,
                endpoint: relayEndpoint,
                publicEndpoint: relayPublicEndpoint,
                useTls: relayUseTls,
                publicUseTls: relayPublicUseTls,
              },
              logger,
              attachSocket: async (ws, metadata) => {
                if (!wsServer) throw new Error("WebSocket server is not ready");
                await wsServer.attachExternalSocket(ws, metadata);
              },
              serverId,
              daemonKeyPair: daemonKeyPair.keyPair,
              ...(nativeRelayTransport ? { startTransport: nativeRelayTransport } : {}),
              handleHttpRequest: (frame) =>
                serveConnectorRelayFrame(connectorService, frame, {
                  publicListen: config.publicListen,
                  frontSecret: authConfig.frontSecret,
                }),
            });
            daemonConfigStore.onFieldChange("relay.enabled", (value) => {
              relayRuntime?.setEnabled(value === true);
            });
            const applyRelayEndpoint = () => {
              const relay = daemonConfigStore.get().relay;
              relayRuntime?.setEndpoint({
                endpoint: relay?.endpoint ?? "",
                useTls: relay?.useTls ?? true,
              });
            };
            daemonConfigStore.onFieldChange("relay.endpoint", applyRelayEndpoint);
            daemonConfigStore.onFieldChange("relay.useTls", applyRelayEndpoint);
            await startNodeHubRelationships(hubRelationships);
          };

          logAndResolve().then(resolve, reject);
        };
        httpServer.once("error", onError);
        httpServer.once("listening", onListening);

        if (listenTarget.type === "tcp") {
          httpServer.listen(listenTarget.port, listenTarget.host);
        } else {
          if (listenTarget.type === "socket" && existsSync(listenTarget.path)) {
            unlinkSync(listenTarget.path);
          }
          httpServer.listen(listenTarget.path);
        }
      });

      // Start speech service after listening so synchronous Sherpa native
      // model loading doesn't block the server from accepting connections.
      speechService.start();
      scriptHealthMonitor.start();
      await webUiServer.startOnLaunch();
    } catch (error) {
      await serviceProxy.stopStandalone().catch(() => undefined);
      await agentProviderRuntime.shutdown().catch(() => undefined);
      if (mainStarted) {
        httpServer.closeAllConnections();
        await new Promise<void>((resolve) => httpServer.close(() => resolve()));
      }
      throw error;
    }
  };

  const stop = async () => {
    autoUpdater?.stop();
    await pluginService.stop().catch(() => undefined);
    stopWorktreeSweep?.();
    stopBranchHygiene?.();
    stopAutoArchiveIdleSweep();
    storageAlertMonitor?.stop();
    if (!rustFrontOwnsHub()) await hubRelationships.stop();
    workspaceReconciliation.dispose();
    scriptHealthMonitor.stop();
    // Freeze both ingress and registration before taking the agent closure snapshot.
    wsServer?.prepareForShutdown();
    agentManager.prepareForShutdown();
    usageLimitAutoResume.dispose();
    usageStats.stop();
    tailscaleMonitor.stop();
    const midTurnAgentIds = collectMidTurnAgentIds(agentManager.listAgents());
    await closeAllAgents(logger, agentManager);
    await agentManager.flushForShutdown().catch(() => undefined);
    detachAgentStoragePersistence();
    // Close snapshots rebuild records without the flag, so mark after they land.
    if (midTurnAgentIds.length > 0) {
      await agentStorage.flush().catch(() => undefined);
      await agentStorage
        .markInterruptedTurn(midTurnAgentIds, {
          at: new Date().toISOString(),
          reason: DAEMON_RESTART_INTERRUPT_REASON,
        })
        .catch((err) => logger.warn({ err }, "Failed to mark interrupted agent turns"));
      logger.info({ agentIds: midTurnAgentIds }, "Marked mid-turn agents for resume on restart");
    }
    await agentStorage.flush().catch(() => undefined);
    await agentProviderRuntime.shutdown();
    terminalManager.killAll();
    await speechService.stop();
    await relayRuntime?.stop().catch(() => undefined);
    if (wsServer) {
      await wsServer.close();
    }
    await serviceProxy.stopStandalone();
    await webUiServer.stop();
    // Force-drop remaining sockets so httpServer.close() resolves promptly.
    // We've already closed wsServer (which sent ws-layer close frames) and
    // stopped every other service, so anything still attached is a TCP
    // socket whose higher-level shutdown hasn't fully released it (e.g.
    // upgraded WS sockets in the closing handshake, or HTTP keep-alive
    // sockets in CLOSE_WAIT). closeIdleConnections() does not catch
    // upgraded sockets, so we use closeAllConnections() here.
    httpServer.closeAllConnections();
    await new Promise<void>((resolve) => {
      httpServer.close(() => resolve());
    });
    // Clean up socket files
    if (listenTarget.type === "socket" && existsSync(listenTarget.path)) {
      unlinkSync(listenTarget.path);
    }
  };

  return {
    config,
    agentManager,
    agentStorage,
    terminalManager,
    serviceProxy,
    scriptRuntimeStore,
    browserToolsBroker,
    claimStore,
    pairingCodes,
    pairingRequests,
    localToken,
    start,
    stop,
    getListenTarget: () => boundListenTarget,
  };
}

export function createFixedAllowedOrigins(input: {
  scheme: string;
  listenTarget: ListenTarget;
}): string[] {
  return [
    // The Electron renderer is served from the brand's own scheme.
    `${input.scheme}://app`,
    // Keep the upstream scheme so a stock client can connect to a branded daemon.
    "frogg://app",
    // Frogg Next's Electron renderer, the prerelease app, connects to any daemon by default.
    "frogg-next://app",
    // The Frogg Tauri shell: WebKit reports `tauri://localhost`, WebView2 (Windows)
    // `http://tauri.localhost` (or https on newer builds).
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    ...(input.listenTarget.type === "tcp"
      ? [
          `http://${input.listenTarget.host}:${input.listenTarget.port}`,
          `http://localhost:${input.listenTarget.port}`,
          `http://127.0.0.1:${input.listenTarget.port}`,
        ]
      : []),
  ];
}

async function closeAllAgents(logger: Logger, agentManager: AgentManager): Promise<void> {
  const agents = agentManager.listAgents();
  await Promise.all(
    agents.map(async (agent) => {
      try {
        await agentManager.closeAgent(agent.id);
      } catch (err) {
        logger.error({ err, agentId: agent.id }, "Failed to close agent");
      }
    }),
  );
}

/**
 * FROGG_RS_NATIVE_PLUGINS: the Rust front runs plugins in its own host process
 * (plugins/plugin-host.ts), so this service stays unstarted and nothing loads twice.
 */
function startPluginsUnlessNative(service: PluginService, logger: Logger): void {
  if (process.env.FROGG_RS_NATIVE_PLUGINS === "1") return;
  void service.start().catch((err) => logger.error({ err }, "Plugin system failed to start"));
}

/**
 * FROGG_RS_NATIVE_AGENTS: the front renders the skills and owns skills.json (skills/mod.rs);
 * rendering here too would race its writes into the same directory.
 */
async function initializeSkillsUnlessNative(catalog: SkillCatalog): Promise<void> {
  if (process.env.FROGG_RS_NATIVE_AGENTS === "1") return;
  await catalog.initialize();
}
