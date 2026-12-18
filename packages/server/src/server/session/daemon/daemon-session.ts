import { brand } from "@frogg/branding";
import { DEFAULT_BRANCH_HYGIENE_SETTINGS } from "../../host/branch-hygiene.js";
import type pino from "pino";
import type { ProviderAvailability } from "../../agent/agent-manager.js";
import type {
  ConnectorStatus,
  SessionInboundMessage,
  SessionOutboundMessage,
} from "../../messages.js";
import { getPidLockInfo } from "../../pid-lock.js";
import { generateLocalPairingOffer } from "../../pairing-offer.js";
import {
  collectDaemonDiagnostics,
  type DaemonWebSocketRuntimeDiagnosticSnapshot,
} from "./diagnostics.js";
import { DaemonSelfUpdateSessionController } from "./daemon-self-update-session-controller.js";
import type { ManagedAgent } from "../../agent/agent-manager.js";
import type { PersistedProjectRecord, PersistedWorkspaceRecord } from "../../workspace-registry.js";
import type { HubRelationshipManagement } from "../../hub/relationship-controller.js";
import type { DaemonConfigReloadResult } from "../../daemon-config-store.js";
import { defaultUpdateChannel, type DaemonUpdateService } from "./daemon-update-service.js";
import type { DevDaemonService } from "./dev-daemon-service.js";
import type { DaemonServiceInstaller } from "./daemon-service-installer.js";
import type { WebUiServer } from "../../web-ui-server.js";
import type { MutableStorageAlertsConfig, SecurityPosture } from "@frogg/protocol/messages";
import { DEFAULT_STORAGE_ALERTS } from "@frogg/protocol/messages";
import type { HostResources } from "../../host/host-resources.js";
import {
  WRITE_CLEANABLE_STORAGE_CATEGORIES,
  type StorageCategoryId,
} from "../../host/owned-storage.js";
import { evaluateStorageAlert } from "../../host/storage-alerts.js";
import type { SkillCatalog } from "../../skills/catalog.js";
import type { TailscaleNodeStatus } from "@frogg/protocol/tailscale";

const CONNECTOR_UNAVAILABLE = "The Claude connector is not available on this daemon";

/** The slice of ConnectorService the session needs. */
export interface DaemonConnectorControl {
  getStatus(): ConnectorStatus;
  setEnabled(enabled: boolean): void;
  respondToConsent(
    consentId: string,
    approve: boolean,
    scopes?: Array<"read" | "operate">,
  ): boolean;
  revokeClient(grantId: string): boolean;
}

export interface DaemonRuntimeConfig {
  listen: string | null;
  worktreesRoot?: string;
  appBaseUrl?: string;
  desktopManaged?: boolean;
  /** Versioned-install self-update; absent on daemons started without bootstrap wiring. */
  update?: DaemonUpdateService;
  /** Background-service status and install (`daemon.service.*`); absent without bootstrap wiring. */
  service?: DaemonServiceInstaller;
  /** Development daemon (`dev:live`) launch/stop; absent without bootstrap wiring. */
  devDaemon?: DevDaemonService;
  /** The web client's own server; absent without bootstrap wiring. */
  webUi?: WebUiServer;
  /** The daemon machine's Tailscale node (tailscale/node-status.ts); null without Tailscale. */
  getTailscaleStatus?(): TailscaleNodeStatus | null;
  /** Claude connector (connector/connector-service.ts); absent without bootstrap wiring. */
  connector?: DaemonConnectorControl;
  /** Live security findings (security-posture.ts); absent without bootstrap wiring. */
  getSecurityPosture?(): SecurityPosture;
  /** Host metrics and owned-storage sizes/cleanup; absent without bootstrap wiring. */
  hostResources?: HostResources;
  /** Skills the host's agents see and which are switched off; absent without bootstrap wiring. */
  skills?: SkillCatalog;
  /** `daemon.storage.alerts`; absent means the protocol defaults. */
  getStorageAlerts?(): MutableStorageAlertsConfig;
  /** Persist a warning as intended (or undo it); throws for a critical finding. */
  setSecurityFindingAcknowledged?(findingId: string, acknowledged: boolean): SecurityPosture;
  getRelayConfig(): {
    enabled: boolean;
    endpoint: string;
    publicEndpoint: string;
    useTls: boolean;
    publicUseTls: boolean;
  } | null;
}

export interface DaemonSessionHost {
  emit(msg: SessionOutboundMessage): void;
  emitLifecycleIntent(intent: {
    type: "restart";
    clientId: string;
    requestId: string;
    reason: string;
  }): void;
}

export interface DaemonSessionOptions {
  host: DaemonSessionHost;
  clientId: string;
  froggHome: string;
  serverId: string | undefined;
  daemonVersion: string | undefined;
  daemonRuntimeConfig: DaemonRuntimeConfig | undefined;
  listAgents: () => ManagedAgent[];
  listProjects: () => Promise<PersistedProjectRecord[]>;
  listWorkspaces: () => Promise<PersistedWorkspaceRecord[]>;
  listProviderAvailability: () => Promise<ProviderAvailability[]>;
  getWebSocketRuntimeMetrics?: () => DaemonWebSocketRuntimeDiagnosticSnapshot | null;
  logger: pino.Logger;
  hubRelationships?: HubRelationshipManagement;
  reloadConfig: () => DaemonConfigReloadResult;
}

/**
 * A client's read surface for the daemon process itself: its runtime status
 * (pid-lock start time, listen address, relay config, provider availability) and
 * a fresh local pairing offer for connecting a new client. Owns the `daemon.*`
 * RPCs. Reaches no state beyond the never-mutated runtime values injected at
 * construction and the outbound channel.
 */
export class DaemonSession {
  private readonly host: DaemonSessionHost;
  private readonly clientId: string;
  private readonly froggHome: string;
  private readonly serverId: string | undefined;
  private readonly daemonVersion: string | undefined;
  private readonly daemonRuntimeConfig: DaemonRuntimeConfig | undefined;
  private readonly listAgents: () => ManagedAgent[];
  private readonly listProjects: () => Promise<PersistedProjectRecord[]>;
  private readonly listWorkspaces: () => Promise<PersistedWorkspaceRecord[]>;
  private readonly listProviderAvailability: () => Promise<ProviderAvailability[]>;
  private readonly getWebSocketRuntimeMetrics: () => DaemonWebSocketRuntimeDiagnosticSnapshot | null;
  private readonly logger: pino.Logger;
  private readonly selfUpdate: DaemonSelfUpdateSessionController;
  private readonly hubRelationships: HubRelationshipManagement | null;
  private readonly reloadConfig: () => DaemonConfigReloadResult;

  constructor(options: DaemonSessionOptions) {
    this.host = options.host;
    this.clientId = options.clientId;
    this.froggHome = options.froggHome;
    this.serverId = options.serverId;
    this.daemonVersion = options.daemonVersion;
    this.daemonRuntimeConfig = options.daemonRuntimeConfig;
    this.listAgents = options.listAgents;
    this.listProjects = options.listProjects;
    this.listWorkspaces = options.listWorkspaces;
    this.listProviderAvailability = options.listProviderAvailability;
    this.getWebSocketRuntimeMetrics = options.getWebSocketRuntimeMetrics ?? (() => null);
    this.logger = options.logger;
    this.hubRelationships = options.hubRelationships ?? null;
    this.reloadConfig = options.reloadConfig;
    this.selfUpdate = new DaemonSelfUpdateSessionController({
      clientId: this.clientId,
      daemonVersion: this.daemonVersion ?? null,
      desktopManaged: this.daemonRuntimeConfig?.desktopManaged === true,
      emit: (msg) => this.host.emit(msg),
      emitLifecycleIntent: (intent) => this.host.emitLifecycleIntent(intent),
      sessionLogger: this.logger,
      versionedUpdate: this.daemonRuntimeConfig?.update?.installInfo.runningRoot
        ? this.daemonRuntimeConfig.update
        : undefined,
    });
  }

  async handleHubRelationshipRequest(
    msg: Extract<
      SessionInboundMessage,
      {
        type:
          | "hub.management.daemon.connect.request"
          | "hub.management.daemon.get_status.request"
          | "hub.management.daemon.disconnect.request"
          | "hub.management.daemon.permissions.update.request";
      }
    >,
  ): Promise<void> {
    try {
      if (!this.hubRelationships) throw new Error("Hub relationship management is unavailable");
      if (msg.type === "hub.management.daemon.connect.request") {
        const status = await this.hubRelationships.connect({
          hubUrl: msg.hubUrl,
          token: msg.token,
          permissions: msg.permissions,
        });
        this.host.emit({
          type: "hub.management.daemon.connect.response",
          payload: { requestId: msg.requestId, status },
        });
        return;
      }
      if (msg.type === "hub.management.daemon.permissions.update.request") {
        const status = await this.hubRelationships.updatePermissions({
          grant: msg.grant,
          revoke: msg.revoke,
        });
        this.host.emit({
          type: "hub.management.daemon.permissions.update.response",
          payload: { requestId: msg.requestId, status },
        });
        return;
      }
      if (msg.type === "hub.management.daemon.disconnect.request") {
        const result = await this.hubRelationships.disconnect({
          force: msg.force ?? false,
        });
        this.host.emit({
          type: "hub.management.daemon.disconnect.response",
          payload: { requestId: msg.requestId, ...result },
        });
        return;
      }
      this.host.emit({
        type: "hub.management.daemon.get_status.response",
        payload: {
          requestId: msg.requestId,
          status: this.hubRelationships.status(),
        },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to handle Hub relationship request");
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: error instanceof Error ? error.message : String(error),
          code: "handler_error",
        },
      });
    }
  }

  async handleHostGetMetricsRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.host.get_metrics.request" }>,
  ): Promise<void> {
    const host = this.daemonRuntimeConfig?.hostResources;
    try {
      if (!host) throw new Error("Host metrics are not available on this daemon");
      const metrics = await host.metrics.sample();
      this.host.emit({
        type: "daemon.host.get_metrics.response",
        payload: { requestId: msg.requestId, metrics, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error }, "Failed to sample host metrics");
      this.host.emit({
        type: "daemon.host.get_metrics.response",
        payload: {
          requestId: msg.requestId,
          metrics: null,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleSkillsListRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.skills.list.request" }>,
  ): Promise<void> {
    const catalog = this.daemonRuntimeConfig?.skills;
    try {
      if (!catalog) throw new Error("Skills are not available on this daemon");
      const skills = await catalog.list();
      this.host.emit({
        type: "daemon.skills.list.response",
        payload: { requestId: msg.requestId, skills, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error }, "Failed to list skills");
      this.host.emit({
        type: "daemon.skills.list.response",
        payload: {
          requestId: msg.requestId,
          skills: [],
          error: errorMessage(error),
        },
      });
    }
  }

  async handleSkillsSetEnabledRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.skills.set_enabled.request" }>,
  ): Promise<void> {
    const catalog = this.daemonRuntimeConfig?.skills;
    try {
      if (!catalog) throw new Error("Skills are not available on this daemon");
      const skill = await catalog.setEnabled(msg.skillId, msg.enabled);
      if (!skill) throw new Error(`Unknown skill: ${msg.skillId}`);
      this.host.emit({
        type: "daemon.skills.set_enabled.response",
        payload: { requestId: msg.requestId, skill, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error, skillId: msg.skillId }, "Failed to switch skill");
      this.host.emit({
        type: "daemon.skills.set_enabled.response",
        payload: {
          requestId: msg.requestId,
          skill: null,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleSkillsGetContentRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.skills.get_content.request" }>,
  ): Promise<void> {
    const catalog = this.daemonRuntimeConfig?.skills;
    try {
      if (!catalog) throw new Error("Skills are not available on this daemon");
      const content = await catalog.readContent(msg.skillId);
      if (content === null) throw new Error(`Unknown skill: ${msg.skillId}`);
      this.host.emit({
        type: "daemon.skills.get_content.response",
        payload: {
          requestId: msg.requestId,
          skillId: msg.skillId,
          content,
          error: null,
        },
      });
    } catch (error) {
      this.host.emit({
        type: "daemon.skills.get_content.response",
        payload: {
          requestId: msg.requestId,
          skillId: msg.skillId,
          content: null,
          error: errorMessage(error),
        },
      });
    }
  }

  private getStorageAlerts(): MutableStorageAlertsConfig {
    return this.daemonRuntimeConfig?.getStorageAlerts?.() ?? DEFAULT_STORAGE_ALERTS;
  }

  private branchHygiene() {
    const service = this.daemonRuntimeConfig?.hostResources?.branchHygiene;
    if (!service) throw new Error("Branch hygiene is not available on this daemon");
    return service;
  }

  async handleBranchesGetReportRequest(
    msg: Extract<SessionInboundMessage, { type: "project.branches.get_report.request" }>,
  ): Promise<void> {
    let settings = DEFAULT_BRANCH_HYGIENE_SETTINGS;
    try {
      const service = this.branchHygiene();
      const report = await service.report(msg.cwd, {
        refresh: msg.refresh ?? true,
        onProgress: (progress) =>
          this.host.emit({
            type: "project.branches.report_progress",
            payload: { requestId: msg.requestId, cwd: msg.cwd, ...progress },
          }),
      });
      settings = await service.getSettings(report.repoRoot);
      this.host.emit({
        type: "project.branches.get_report.response",
        payload: { requestId: msg.requestId, cwd: msg.cwd, error: null, report, settings },
      });
    } catch (error) {
      this.host.emit({
        type: "project.branches.get_report.response",
        payload: {
          requestId: msg.requestId,
          cwd: msg.cwd,
          error: errorMessage(error),
          report: null,
          settings,
        },
      });
    }
  }

  async handleBranchesDeleteRequest(
    msg: Extract<SessionInboundMessage, { type: "project.branches.delete.request" }>,
  ): Promise<void> {
    try {
      const results = await this.branchHygiene().delete(msg.cwd, msg.ids, {
        confirmRemote: msg.confirmRemote === true,
      });
      this.host.emit({
        type: "project.branches.delete.response",
        payload: { requestId: msg.requestId, cwd: msg.cwd, error: null, results },
      });
    } catch (error) {
      this.host.emit({
        type: "project.branches.delete.response",
        payload: {
          requestId: msg.requestId,
          cwd: msg.cwd,
          error: errorMessage(error),
          results: [],
        },
      });
    }
  }

  async handleBranchesUpdateSettingsRequest(
    msg: Extract<SessionInboundMessage, { type: "project.branches.update_settings.request" }>,
  ): Promise<void> {
    try {
      const settings = await this.branchHygiene().updateSettings(msg.cwd, msg.settings);
      this.host.emit({
        type: "project.branches.update_settings.response",
        payload: { requestId: msg.requestId, cwd: msg.cwd, error: null, settings },
      });
    } catch (error) {
      this.host.emit({
        type: "project.branches.update_settings.response",
        payload: {
          requestId: msg.requestId,
          cwd: msg.cwd,
          error: errorMessage(error),
          settings: DEFAULT_BRANCH_HYGIENE_SETTINGS,
        },
      });
    }
  }

  private storageScanner() {
    const scanner = this.daemonRuntimeConfig?.hostResources?.scanner;
    if (!scanner) throw new Error("Storage scanning is not available on this daemon");
    return scanner;
  }

  async handleStorageGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.get_status.request" }>,
  ): Promise<void> {
    try {
      const status = await this.storageScanner().status();
      this.host.emit({
        type: "daemon.storage.get_status.response",
        payload: { requestId: msg.requestId, ...status, error: null },
      });
    } catch (error) {
      this.host.emit({
        type: "daemon.storage.get_status.response",
        payload: {
          requestId: msg.requestId,
          hostname: "",
          disk: null,
          lowSpace: false,
          lowSpaceThresholdBytes: 0,
          error: errorMessage(error),
        },
      });
    }
  }

  /** Progress frames go to this client only, and always precede the response. */
  async handleStorageScanRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.scan.request" }>,
  ): Promise<void> {
    try {
      const report = await this.storageScanner().scan({
        refresh: msg.refresh === true,
        onProgress: (progress) =>
          this.host.emit({
            type: "daemon.storage.scan_progress",
            payload: { scanId: msg.requestId, ...progress },
          }),
      });
      this.host.emit({
        type: "daemon.storage.scan.response",
        payload: { requestId: msg.requestId, report, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error }, "Storage scan failed");
      this.host.emit({
        type: "daemon.storage.scan.response",
        payload: {
          requestId: msg.requestId,
          report: null,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleStorageListDirRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.list_dir.request" }>,
  ): Promise<void> {
    try {
      const listed = await this.storageScanner().listDir(msg.path);
      this.host.emit({
        type: "daemon.storage.list_dir.response",
        payload: { requestId: msg.requestId, ...listed, error: null },
      });
    } catch (error) {
      this.host.emit({
        type: "daemon.storage.list_dir.response",
        payload: {
          requestId: msg.requestId,
          path: msg.path,
          entries: [],
          error: errorMessage(error),
        },
      });
    }
  }

  async handleStoragePreviewCleanupRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.preview_cleanup.request" }>,
  ): Promise<void> {
    try {
      const preview = await this.storageScanner().previewCleanup(msg.targets);
      const items = preview.map(({ kind, path, bytes, safe, reason }) => ({
        kind,
        path,
        bytes,
        safe,
        reason,
      }));
      this.host.emit({
        type: "daemon.storage.preview_cleanup.response",
        payload: {
          requestId: msg.requestId,
          items,
          totalBytes: items.reduce((sum, item) => sum + (item.safe ? item.bytes : 0), 0),
          error: null,
        },
      });
    } catch (error) {
      this.host.emit({
        type: "daemon.storage.preview_cleanup.response",
        payload: {
          requestId: msg.requestId,
          items: [],
          totalBytes: 0,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleStorageRunCleanupRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.run_cleanup.request" }>,
  ): Promise<void> {
    try {
      const result = await this.storageScanner().runCleanup(msg.targets, {
        onProgress: (progress) =>
          this.host.emit({
            type: "daemon.storage.cleanup_progress",
            payload: { cleanupId: msg.requestId, ...progress },
          }),
      });
      this.host.emit({
        type: "daemon.storage.run_cleanup.response",
        payload: { requestId: msg.requestId, ...result, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error }, "Storage cleanup failed");
      this.host.emit({
        type: "daemon.storage.run_cleanup.response",
        payload: {
          requestId: msg.requestId,
          removed: [],
          skipped: [],
          bytesFreed: 0,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleStorageListRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.list.request" }>,
  ): Promise<void> {
    const host = this.daemonRuntimeConfig?.hostResources;
    try {
      if (!host) throw new Error("Storage reporting is not available on this daemon");
      const report = await host.storage.list({ refresh: msg.refresh === true });
      this.host.emit({
        type: "daemon.storage.list.response",
        payload: {
          requestId: msg.requestId,
          computedAt: report.computedAt,
          categories: report.categories,
          alert: evaluateStorageAlert(report, this.getStorageAlerts()),
          error: null,
        },
      });
    } catch (error) {
      this.logger.warn({ err: error }, "Failed to measure owned storage");
      this.host.emit({
        type: "daemon.storage.list.response",
        payload: {
          requestId: msg.requestId,
          computedAt: null,
          categories: [],
          error: errorMessage(error),
        },
      });
    }
  }

  /**
   * Clearing the scratch space the work leaves behind (stale worktrees, agent
   * worktrees, temp) needs write permission; the rest of the cleanable
   * categories describe the daemon and still need `daemon.manage`.
   */
  async handleStorageCleanRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.storage.clean.request" }>,
    options: { canManageDaemon: boolean } = { canManageDaemon: true },
  ): Promise<void> {
    const host = this.daemonRuntimeConfig?.hostResources;
    try {
      if (!host) throw new Error("Storage cleanup is not available on this daemon");
      if (
        !options.canManageDaemon &&
        !WRITE_CLEANABLE_STORAGE_CATEGORIES.has(msg.categoryId as StorageCategoryId)
      ) {
        throw new Error(`Clearing ${msg.categoryId} needs daemon management permission`);
      }
      const result = await host.storage.cleanup(msg.categoryId);
      await host.storageAlerts?.check({ refresh: true });
      this.host.emit({
        type: "daemon.storage.clean.response",
        payload: { requestId: msg.requestId, ...result, error: null },
      });
    } catch (error) {
      this.logger.warn({ err: error, categoryId: msg.categoryId }, "Storage cleanup failed");
      this.host.emit({
        type: "daemon.storage.clean.response",
        payload: {
          requestId: msg.requestId,
          categoryId: msg.categoryId,
          bytesFreed: 0,
          removedCount: 0,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.get_status.request" }>,
  ): Promise<void> {
    try {
      const pidInfo = await getPidLockInfo(this.froggHome);
      const providers = (await this.listProviderAvailability()).map((p) => ({
        provider: p.provider,
        available: p.available,
        error: p.error ?? null,
      }));
      this.host.emit({
        type: "daemon.get_status.response",
        payload: {
          requestId: msg.requestId,
          serverId: this.serverId ?? "",
          version: this.daemonVersion ?? null,
          pid: process.pid,
          nodePath: process.execPath,
          startedAt: pidInfo?.startedAt ?? null,
          listen: this.daemonRuntimeConfig?.listen ?? null,
          relay: this.daemonRuntimeConfig?.getRelayConfig() ?? null,
          providers,
        },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to handle daemon status request");
      this.host.emit({
        type: "daemon.get_status.response",
        payload: {
          requestId: msg.requestId,
          serverId: this.serverId ?? "",
          version: this.daemonVersion ?? null,
          pid: process.pid,
          nodePath: process.execPath,
          startedAt: null,
          listen: null,
          relay: null,
          providers: [],
        },
      });
    }
  }

  handleConnectorGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.connector.get_status.request" }>,
  ): Promise<void> {
    const connector = this.daemonRuntimeConfig?.connector;
    this.host.emit({
      type: "daemon.connector.get_status.response",
      payload: connector
        ? { requestId: msg.requestId, status: connector.getStatus(), error: null }
        : { requestId: msg.requestId, status: null, error: CONNECTOR_UNAVAILABLE },
    });
    return Promise.resolve();
  }

  handleConnectorUpdateRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.connector.update.request" }>,
  ): Promise<void> {
    const connector = this.daemonRuntimeConfig?.connector;
    const reply = (error: string | null) =>
      this.host.emit({
        type: "daemon.connector.update.response",
        payload: { requestId: msg.requestId, status: connector?.getStatus() ?? null, error },
      });
    if (!connector) {
      reply(CONNECTOR_UNAVAILABLE);
      return Promise.resolve();
    }
    const change = msg.change;
    if (change.action === "set_enabled") {
      connector.setEnabled(change.enabled);
      reply(null);
    } else if (change.action === "respond_consent") {
      const ok = connector.respondToConsent(change.consentId, change.approve, change.scopes);
      reply(ok ? null : "That connection request has expired or was already answered");
    } else {
      reply(connector.revokeClient(change.grantId) ? null : "Unknown connected client");
    }
    return Promise.resolve();
  }

  handleGetSecurityPostureRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.get_security_posture.request" }>,
  ): Promise<void> {
    const getPosture = this.daemonRuntimeConfig?.getSecurityPosture;
    this.host.emit({
      type: "daemon.get_security_posture.response",
      payload: getPosture
        ? { requestId: msg.requestId, posture: getPosture(), error: null }
        : {
            requestId: msg.requestId,
            posture: null,
            error: "Security posture is not available on this daemon",
          },
    });
    return Promise.resolve();
  }

  handleSetSecurityFindingAcknowledgedRequest(
    msg: Extract<
      SessionInboundMessage,
      { type: "daemon.set_security_finding_acknowledged.request" }
    >,
  ): Promise<void> {
    const setAcknowledged = this.daemonRuntimeConfig?.setSecurityFindingAcknowledged;
    let payload: { posture: SecurityPosture | null; error: string | null };
    if (!setAcknowledged) {
      payload = {
        posture: null,
        error: "Security findings cannot be acknowledged on this daemon",
      };
    } else {
      try {
        payload = {
          posture: setAcknowledged(msg.findingId, msg.acknowledged),
          error: null,
        };
      } catch (error) {
        payload = {
          posture: null,
          error: error instanceof Error ? error.message : String(error),
        };
      }
    }
    this.host.emit({
      type: "daemon.set_security_finding_acknowledged.response",
      payload: { requestId: msg.requestId, ...payload },
    });
    return Promise.resolve();
  }

  async handleGetPairingOfferRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.get_pairing_offer.request" }>,
  ): Promise<void> {
    try {
      const relay = this.daemonRuntimeConfig?.getRelayConfig();
      const pairing = await generateLocalPairingOffer({
        froggHome: this.froggHome,
        relayEnabled: relay?.enabled ?? false,
        relayEndpoint: relay?.endpoint,
        relayPublicEndpoint: relay?.publicEndpoint,
        relayUseTls: relay?.useTls,
        relayPublicUseTls: relay?.publicUseTls,
        appBaseUrl: this.daemonRuntimeConfig?.appBaseUrl,
        includeQr: true,
        logger: this.logger,
      });
      this.host.emit({
        type: "daemon.get_pairing_offer.response",
        payload: {
          requestId: msg.requestId,
          url: pairing.url ?? "",
          qr: pairing.qr ?? null,
          relayEnabled: pairing.relayEnabled,
        },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to handle daemon pairing offer request");
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: "daemon.get_pairing_offer.request",
          error: error instanceof Error ? error.message : String(error),
        },
      });
    }
  }

  handleConfigReloadRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.config.reload.request" }>,
  ): void {
    try {
      this.host.emit({
        type: "daemon.config.reload.response",
        payload: { requestId: msg.requestId, ...this.reloadConfig() },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to reload daemon config");
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: error instanceof Error ? error.message : String(error),
          code: "handler_error",
        },
      });
    }
  }

  async handleDiagnosticsRequest(
    msg: Extract<SessionInboundMessage, { type: "diagnostics.request" }>,
  ): Promise<void> {
    try {
      const diagnostic = await collectDaemonDiagnostics({
        froggHome: this.froggHome,
        serverId: this.serverId,
        daemonVersion: this.daemonVersion,
        daemonRuntimeConfig: this.daemonRuntimeConfig,
        listAgents: this.listAgents,
        listProjects: this.listProjects,
        listWorkspaces: this.listWorkspaces,
        listProviderAvailability: this.listProviderAvailability,
        getWebSocketRuntimeMetrics: this.getWebSocketRuntimeMetrics,
        logger: this.logger,
      });
      this.host.emit({
        type: "diagnostics.response",
        payload: {
          requestId: msg.requestId,
          diagnostic,
        },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to handle diagnostics request");
      this.host.emit({
        type: "diagnostics.response",
        payload: {
          requestId: msg.requestId,
          diagnostic: `${brand.name} diagnostics\n  Error: ${
            error instanceof Error ? error.message : String(error)
          }`,
        },
      });
    }
  }

  async handleUpdateRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.update.request" }>,
  ): Promise<void> {
    await this.selfUpdate.dispatch(msg);
  }

  async handleUpdateCheckRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.update.check.request" }>,
  ): Promise<void> {
    const update = this.daemonRuntimeConfig?.update;
    const payload = update
      ? await update.check({ channel: msg.channel })
      : {
          ...this.updateUnavailable(),
          channel: msg.channel ?? defaultUpdateChannel(this.daemonVersion),
          latestVersion: null,
          updateAvailable: false,
          releaseUrl: null,
          error: null,
        };
    this.host.emit({
      type: "daemon.update.check.response",
      payload: { requestId: msg.requestId, ...payload },
    });
  }

  async handleUpdateStartRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.update.start.request" }>,
  ): Promise<void> {
    const update = this.daemonRuntimeConfig?.update;
    const payload = update
      ? await update.start({ version: msg.version, channel: msg.channel })
      : {
          accepted: false,
          runId: null,
          targetVersion: null,
          error: this.updateUnavailable().reason,
        };
    this.host.emit({
      type: "daemon.update.start.response",
      payload: { requestId: msg.requestId, ...payload },
    });
  }

  handleUpdateGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.update.get_status.request" }>,
  ): void {
    const update = this.daemonRuntimeConfig?.update;
    const payload = update
      ? update.status()
      : {
          ...this.updateUnavailable(),
          installDir: null,
          run: null,
          lastResult: null,
        };
    this.host.emit({
      type: "daemon.update.get_status.response",
      payload: { requestId: msg.requestId, ...payload },
    });
  }

  handleServiceGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.service.get_status.request" }>,
  ): void {
    const service = this.daemonRuntimeConfig?.service;
    let payload: {
      status: ReturnType<DaemonServiceInstaller["status"]> | null;
      error: string | null;
    };
    try {
      payload = service
        ? { status: service.status(), error: null }
        : { status: null, error: SERVICE_UNAVAILABLE };
    } catch (error) {
      payload = { status: null, error: error instanceof Error ? error.message : String(error) };
    }
    this.host.emit({
      type: "daemon.service.get_status.response",
      payload: { requestId: msg.requestId, ...payload },
    });
  }

  /** Replies before handing off: under systemd the install restarts this very process. */
  handleServiceInstallRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.service.install.request" }>,
  ): void {
    const service = this.daemonRuntimeConfig?.service;
    const start = service
      ? service.prepare()
      : { accepted: false, restarting: false, error: SERVICE_UNAVAILABLE };
    this.host.emit({
      type: "daemon.service.install.response",
      payload: { requestId: msg.requestId, ...start },
    });
    if (!service || !start.accepted) return;
    // Let the response flush before systemd stops this process.
    setTimeout(() => {
      try {
        service.handOff();
      } catch (error) {
        this.logger.error({ err: error }, "service install hand-off failed");
      }
    }, SERVICE_HANDOFF_DELAY_MS);
  }

  async handleDevDaemonGetStatusRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.dev_daemon.get_status.request" }>,
  ): Promise<void> {
    const service = this.daemonRuntimeConfig?.devDaemon;
    try {
      if (!service) throw new Error(DEV_DAEMON_UNAVAILABLE);
      const status = await service.status(await this.listWorkspaces());
      this.host.emit({
        type: "daemon.dev_daemon.get_status.response",
        payload: { requestId: msg.requestId, ...status, error: null },
      });
    } catch (error) {
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: errorMessage(error),
        },
      });
    }
  }

  async handleDevDaemonStartRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.dev_daemon.start.request" }>,
  ): Promise<void> {
    const service = this.daemonRuntimeConfig?.devDaemon;
    const error = service ? await service.start(msg.cwd) : DEV_DAEMON_UNAVAILABLE;
    this.host.emit({
      type: "daemon.dev_daemon.start.response",
      payload: { requestId: msg.requestId, error },
    });
  }

  async handleDevDaemonRebuildRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.dev_daemon.rebuild.request" }>,
  ): Promise<void> {
    const service = this.daemonRuntimeConfig?.devDaemon;
    const error = service ? await service.rebuild(msg.target, msg.cwd) : DEV_DAEMON_UNAVAILABLE;
    this.host.emit({
      type: "daemon.dev_daemon.rebuild.response",
      payload: { requestId: msg.requestId, error },
    });
  }

  async handleDevDaemonStopRequest(
    msg: Extract<SessionInboundMessage, { type: "daemon.dev_daemon.stop.request" }>,
  ): Promise<void> {
    const service = this.daemonRuntimeConfig?.devDaemon;
    const error = service ? await service.stop(msg.cwd) : DEV_DAEMON_UNAVAILABLE;
    this.host.emit({
      type: "daemon.dev_daemon.stop.response",
      payload: { requestId: msg.requestId, error },
    });
  }

  async handleWebUiRequest(
    msg: Extract<
      SessionInboundMessage,
      {
        type:
          | "daemon.web_ui.get_status.request"
          | "daemon.web_ui.update.request"
          | "daemon.web_ui.start.request"
          | "daemon.web_ui.stop.request";
      }
    >,
  ): Promise<void> {
    const server = this.daemonRuntimeConfig?.webUi;
    if (!server) {
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: "The web client is not available on this daemon.",
          code: "unsupported",
        },
      });
      return;
    }
    let error: string | null = null;
    try {
      switch (msg.type) {
        case "daemon.web_ui.update.request":
          error = await server.update({
            startOnLaunch: msg.startOnLaunch,
            host: msg.host,
          });
          break;
        case "daemon.web_ui.start.request":
          error = await server.start();
          break;
        case "daemon.web_ui.stop.request":
          await server.stop();
          break;
        case "daemon.web_ui.get_status.request":
          break;
      }
    } catch (err) {
      error = errorMessage(err);
    }
    const payload = { requestId: msg.requestId, ...server.status(), error };
    switch (msg.type) {
      case "daemon.web_ui.get_status.request":
        this.host.emit({ type: "daemon.web_ui.get_status.response", payload });
        return;
      case "daemon.web_ui.update.request":
        this.host.emit({ type: "daemon.web_ui.update.response", payload });
        return;
      case "daemon.web_ui.start.request":
        this.host.emit({ type: "daemon.web_ui.start.response", payload });
        return;
      case "daemon.web_ui.stop.request":
        this.host.emit({ type: "daemon.web_ui.stop.response", payload });
        return;
    }
  }

  private updateUnavailable(): {
    updatable: false;
    reason: string;
    currentVersion: string;
  } {
    return {
      updatable: false,
      reason: "Self-update is not available on this daemon.",
      currentVersion: this.daemonVersion ?? "unknown",
    };
  }
}

const DEV_DAEMON_UNAVAILABLE = "Development daemon management is not available on this daemon.";

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
const SERVICE_UNAVAILABLE = "Background-service management is not available on this daemon.";
const SERVICE_HANDOFF_DELAY_MS = 300;
