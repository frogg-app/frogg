import type pino from "pino";
import { createHash } from "node:crypto";
import { getErrorMessage } from "@frogg/protocol/error-utils";
import {
  compactProviderSnapshot,
  type CompactProviderSnapshot,
} from "@frogg/protocol/provider-snapshot-codec";
import type { SessionInboundMessage, SessionOutboundMessage } from "../../messages.js";
import {
  isGlobalProviderSnapshotKey,
  resolveSnapshotCwd,
  type ProviderSnapshotManager,
} from "../../agent/provider-snapshot-manager.js";
import {
  filterSelectableAgentModels,
  type AgentFeature,
  type AgentProvider,
  type AgentSessionConfig,
  type ProviderSnapshotAccount,
  type ProviderSnapshotEntry,
} from "../../agent/agent-sdk-types.js";
import type { ProviderAvailability } from "../../agent/agent-manager.js";
import type { ProviderUsageService } from "../../../services/quota-fetcher/service.js";
import { expandTilde } from "../../../utils/path.js";

// COMPAT(customModeIcons): the only mode icons known to clients before v0.1.84. Any
// other icon name is downgraded to "ShieldCheck" for those clients.
const LEGACY_MODE_ICONS = new Set<string>([
  "ShieldCheck",
  "ShieldAlert",
  "ShieldOff",
  "ShieldQuestionMark",
]);

/**
 * The collaborators a provider-catalog request reaches that are NOT part of the
 * provider domain. Two are CLIENT-COMPAT predicates the Session shell owns because
 * agent-lifecycle shares the visibility gate: both read client state (appVersion /
 * capabilities) LIVE, mutated post-construction via updateAppVersion /
 * updateClientCapabilities. The two agent-control reads expose provider availability
 * and draft features the AgentManager owns.
 */
export interface ProviderCatalogSessionHost {
  emit(msg: SessionOutboundMessage): void;
  // COMPAT(providersSnapshot): visibility gating for older clients lives on the shell
  // (agent-lifecycle shares it). Reads appVersion live.
  isProviderVisibleToClient(provider: string): boolean;
  // COMPAT(customModeIcons): reads clientCapabilities live.
  supportsCustomModeIcons(): boolean;
  supportsCompactProviderSnapshots(): boolean;
  // COMPAT(hiddenProviders): reads clientCapabilities live.
  supportsHiddenProviders(): boolean;
  listProviderAvailability(): Promise<ProviderAvailability[]>;
  /**
   * COMPAT(perAgentProviderAccounts): the sign-in accounts to advertise for a
   * provider on the snapshot, so the composer's account picker rides along with
   * the model picker instead of making a second round-trip. Returns undefined
   * when the daemon does not advertise `features.providerAccounts` or the
   * provider has no accounts capability.
   */
  listProviderSnapshotAccounts(
    provider: string,
  ): { accounts: ProviderSnapshotAccount[]; defaultAccountId: string | null } | undefined;
  /**
   * COMPAT(providerUsageAccountScoped): the config directory a usage read should
   * take its credentials from, for a provider and one of its accounts. Resolves
   * the same three-valued `providerAccountId` an agent launches with, so the
   * quota reported next to an agent is the quota of the directory that agent's
   * provider process actually uses. Undefined when nothing narrows it down and
   * the fetcher should read its default location.
   */
  resolveProviderUsageConfigDir(
    provider: string,
    accountId: string | null | undefined,
  ): string | undefined;
  listDraftFeatures(config: AgentSessionConfig): Promise<AgentFeature[]>;
  // COMPAT(agentDelete): whether agent.delete.request works for this provider's agents.
  supportsNativeSessionDelete(provider: string): boolean;
}

export interface ProviderCatalogSessionOptions {
  host: ProviderCatalogSessionHost;
  providerSnapshotManager: ProviderSnapshotManager;
  providerUsageService: ProviderUsageService;
  logger: pino.Logger;
}

interface EncodedProviderSnapshot {
  compactSnapshot: CompactProviderSnapshot;
  snapshotHash: string;
}

function encodeProviderSnapshot(entries: ProviderSnapshotEntry[]): EncodedProviderSnapshot {
  const compactSnapshot = compactProviderSnapshot(entries);
  const snapshotHash = createHash("sha256")
    .update(JSON.stringify(compactSnapshot))
    .digest("base64url");
  return { compactSnapshot, snapshotHash };
}

/**
 * A client's provider catalog surface: model / mode / feature listing, the providers
 * snapshot push + pull, provider diagnostics, and usage. The snapshot PUSH (start) and
 * every PULL handler gate visibility and downgrade mode icons through the SAME predicates,
 * so an older client sees one consistent provider set across both paths — the COMPAT
 * invariant the shell could only enforce by code proximity before this carve.
 */
export class ProviderCatalogSession {
  private readonly host: ProviderCatalogSessionHost;
  private readonly providerSnapshotManager: ProviderSnapshotManager;
  private readonly providerUsageService: ProviderUsageService;
  private readonly logger: pino.Logger;
  private unsubscribeSnapshotEvents: (() => void) | null = null;

  constructor(options: ProviderCatalogSessionOptions) {
    this.host = options.host;
    this.providerSnapshotManager = options.providerSnapshotManager;
    this.providerUsageService = options.providerUsageService;
    this.logger = options.logger;
  }

  start(): void {
    const handleProviderSnapshotChange = (entries: ProviderSnapshotEntry[], cwd: string) => {
      // COMPAT(providersSnapshot): keep provider visibility gating for older clients.
      const visibleEntries = entries.filter((entry) =>
        this.host.isProviderVisibleToClient(entry.provider),
      );
      const snapshotCwd = isGlobalProviderSnapshotKey(cwd) ? undefined : cwd;
      const clientEntries = this.buildClientEntries(visibleEntries);
      if (this.host.supportsCompactProviderSnapshots()) {
        const encoded = encodeProviderSnapshot(clientEntries);
        this.host.emit({
          type: "providers_snapshot_update",
          payload: {
            ...(snapshotCwd ? { cwd: snapshotCwd } : {}),
            entries: [],
            ...encoded,
            generatedAt: new Date().toISOString(),
          },
        });
        return;
      }
      this.host.emit({
        type: "providers_snapshot_update",
        payload: {
          ...(snapshotCwd ? { cwd: snapshotCwd } : {}),
          entries: clientEntries,
          generatedAt: new Date().toISOString(),
        },
      });
    };
    this.providerSnapshotManager.on("change", handleProviderSnapshotChange);
    this.unsubscribeSnapshotEvents = () => {
      this.providerSnapshotManager.off("change", handleProviderSnapshotChange);
    };
  }

  dispose(): void {
    if (this.unsubscribeSnapshotEvents) {
      this.unsubscribeSnapshotEvents();
      this.unsubscribeSnapshotEvents = null;
    }
  }

  // COMPAT(customModeIcons): rewrite icons unknown to v0.1.83 clients (whose MODE_ICONS
  // map is a closed enum and would render `undefined`, crashing in render). Drop
  // this and the cap gate when floor >= v0.1.84.
  private downgradeModeIconsForClient<T extends { icon?: string }>(modes: T[]): T[] {
    if (this.host.supportsCustomModeIcons()) return modes;
    return modes.map((mode) =>
      mode.icon && !LEGACY_MODE_ICONS.has(mode.icon) ? { ...mode, icon: "ShieldCheck" } : mode,
    );
  }

  // COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
  private decorateEntriesWithAccounts(entries: ProviderSnapshotEntry[]): ProviderSnapshotEntry[] {
    return entries.map((entry) => {
      const accounts = this.host.listProviderSnapshotAccounts(entry.provider);
      return accounts
        ? { ...entry, accounts: accounts.accounts, defaultAccountId: accounts.defaultAccountId }
        : entry;
    });
  }

  // COMPAT(agentDelete): added in v1.6.11, remove gate after 2027-11-10.
  private decorateEntriesWithSessionDelete(
    entries: ProviderSnapshotEntry[],
  ): ProviderSnapshotEntry[] {
    return entries.map((entry) =>
      this.host.supportsNativeSessionDelete(entry.provider)
        ? { ...entry, supportsSessionDelete: true }
        : entry,
    );
  }

  private buildClientEntries(entries: ProviderSnapshotEntry[]): ProviderSnapshotEntry[] {
    return this.downgradeEntryModesForClient(
      this.decorateEntriesWithSessionDelete(
        this.decorateEntriesWithAccounts(this.applyHiddenProviders(entries)),
      ),
    );
  }

  // COMPAT(hiddenProviders): added in v1.6.10. Capable clients get hidden
  // providers flagged so Settings can still offer to show them; older clients,
  // which would list them in every picker, never see them at all.
  private applyHiddenProviders(entries: ProviderSnapshotEntry[]): ProviderSnapshotEntry[] {
    const supportsHidden = this.host.supportsHiddenProviders();
    const result: ProviderSnapshotEntry[] = [];
    for (const entry of entries) {
      if (!this.providerSnapshotManager.isProviderHidden(entry.provider)) {
        result.push(entry);
      } else if (supportsHidden) {
        result.push({ ...entry, hidden: true });
      }
    }
    return result;
  }

  private downgradeEntryModesForClient<T extends { modes?: { icon?: string }[] }>(
    entries: T[],
  ): T[] {
    if (this.host.supportsCustomModeIcons()) return entries;
    return entries.map((entry) =>
      entry.modes ? { ...entry, modes: this.downgradeModeIconsForClient(entry.modes) } : entry,
    );
  }

  private emitProviderDisabledResponse(
    kind: "models" | "modes",
    provider: AgentProvider,
    requestId: string,
    fetchedAt: string,
  ): void {
    const payload = {
      provider,
      error: `Provider ${provider} is disabled`,
      fetchedAt,
      requestId,
    };
    if (kind === "models") {
      this.host.emit({ type: "list_provider_models_response", payload });
    } else {
      this.host.emit({ type: "list_provider_modes_response", payload });
    }
  }

  async handleListProviderModelsRequest(
    msg: Extract<SessionInboundMessage, { type: "list_provider_models_request" }>,
  ): Promise<void> {
    const cwd = resolveCatalogRequestCwd(msg.cwd);
    const fetchedAt = new Date().toISOString();

    const entry = await this.getProviderSnapshotEntryForRead(cwd, msg.provider);

    if (!entry) {
      this.host.emit({
        type: "list_provider_models_response",
        payload: {
          provider: msg.provider,
          error: `Unknown provider: ${msg.provider}`,
          fetchedAt,
          requestId: msg.requestId,
        },
      });
      return;
    }

    if (!entry.enabled) {
      this.emitProviderDisabledResponse("models", msg.provider, msg.requestId, fetchedAt);
      return;
    }

    if (entry.status === "ready") {
      this.host.emit({
        type: "list_provider_models_response",
        payload: {
          provider: msg.provider,
          models: filterSelectableAgentModels(entry.models),
          error: null,
          fetchedAt: entry.fetchedAt ?? fetchedAt,
          requestId: msg.requestId,
        },
      });
      return;
    }

    const errorMessage =
      entry.status === "error"
        ? (entry.error ?? `Failed to list models for ${msg.provider}`)
        : `Provider ${msg.provider} is not available`;

    this.host.emit({
      type: "list_provider_models_response",
      payload: {
        provider: msg.provider,
        error: errorMessage,
        fetchedAt,
        requestId: msg.requestId,
      },
    });
  }

  async handleListProviderModesRequest(
    msg: Extract<SessionInboundMessage, { type: "list_provider_modes_request" }>,
  ): Promise<void> {
    const fetchedAt = new Date().toISOString();
    const cwd = resolveCatalogRequestCwd(msg.cwd);
    const entry = await this.getProviderSnapshotEntryForRead(cwd, msg.provider);

    if (!entry) {
      this.host.emit({
        type: "list_provider_modes_response",
        payload: {
          provider: msg.provider,
          error: `Unknown provider: ${msg.provider}`,
          fetchedAt,
          requestId: msg.requestId,
        },
      });
      return;
    }

    if (!entry.enabled) {
      this.emitProviderDisabledResponse("modes", msg.provider, msg.requestId, fetchedAt);
      return;
    }

    if (entry.status === "ready") {
      this.host.emit({
        type: "list_provider_modes_response",
        payload: {
          provider: msg.provider,
          modes: this.downgradeModeIconsForClient(entry.modes ?? []),
          error: null,
          fetchedAt: entry.fetchedAt ?? fetchedAt,
          requestId: msg.requestId,
        },
      });
      return;
    }

    const errorMessage =
      entry.status === "error"
        ? (entry.error ?? `Failed to list modes for ${msg.provider}`)
        : `Provider ${msg.provider} is not available`;

    this.host.emit({
      type: "list_provider_modes_response",
      payload: {
        provider: msg.provider,
        error: errorMessage,
        fetchedAt,
        requestId: msg.requestId,
      },
    });
  }

  private async getProviderSnapshotEntryForRead(
    cwd: string | undefined,
    provider: AgentProvider,
  ): Promise<ProviderSnapshotEntry | undefined> {
    const manager = this.providerSnapshotManager;
    const findEntry = () =>
      manager.getSnapshot(cwd).find((candidate) => candidate.provider === provider);

    let entry = findEntry();
    if (entry && !entry.enabled) {
      return entry;
    }
    if (!entry || entry.status === "loading") {
      // Awaits the in-flight warmup (deduped per-cwd) so old clients still get
      // a resolved answer rather than a loading placeholder.
      await manager.warmUpSnapshotForCwd({ cwd, providers: [provider] });
      entry = findEntry();
    }
    return entry;
  }

  private buildDraftAgentSessionConfig(draftConfig: {
    provider: AgentProvider;
    cwd: string;
    modeId?: string;
    model?: string;
    thinkingOptionId?: string;
    featureValues?: Record<string, unknown>;
  }): AgentSessionConfig {
    return {
      provider: draftConfig.provider,
      cwd: expandTilde(draftConfig.cwd),
      ...(draftConfig.modeId ? { modeId: draftConfig.modeId } : {}),
      ...(draftConfig.model ? { model: draftConfig.model } : {}),
      ...(draftConfig.thinkingOptionId ? { thinkingOptionId: draftConfig.thinkingOptionId } : {}),
      ...(draftConfig.featureValues ? { featureValues: draftConfig.featureValues } : {}),
    };
  }

  async handleListProviderFeaturesRequest(
    msg: Extract<SessionInboundMessage, { type: "list_provider_features_request" }>,
  ): Promise<void> {
    const fetchedAt = new Date().toISOString();
    try {
      const sessionConfig = this.buildDraftAgentSessionConfig(msg.draftConfig);
      const features = await this.host.listDraftFeatures(sessionConfig);
      this.host.emit({
        type: "list_provider_features_response",
        payload: {
          provider: msg.draftConfig.provider,
          features,
          error: null,
          fetchedAt,
          requestId: msg.requestId,
        },
      });
    } catch (error) {
      this.logger.error(
        { err: error, provider: msg.draftConfig.provider, draftConfig: msg.draftConfig },
        `Failed to list features for ${msg.draftConfig.provider}`,
      );
      this.host.emit({
        type: "list_provider_features_response",
        payload: {
          provider: msg.draftConfig.provider,
          error: getErrorMessage(error),
          fetchedAt,
          requestId: msg.requestId,
        },
      });
    }
  }

  async handleListAvailableProvidersRequest(
    msg: Extract<SessionInboundMessage, { type: "list_available_providers_request" }>,
  ): Promise<void> {
    const fetchedAt = new Date().toISOString();
    try {
      const providers = (await this.host.listProviderAvailability()).filter((provider) =>
        this.host.isProviderVisibleToClient(provider.provider),
      );
      this.host.emit({
        type: "list_available_providers_response",
        payload: {
          providers,
          error: null,
          fetchedAt,
          requestId: msg.requestId,
        },
      });
    } catch (error) {
      this.logger.error({ err: error }, "Failed to list provider availability");
      this.host.emit({
        type: "list_available_providers_response",
        payload: {
          providers: [],
          error: getErrorMessage(error),
          fetchedAt,
          requestId: msg.requestId,
        },
      });
    }
  }

  async handleGetProvidersSnapshotRequest(
    msg: Extract<SessionInboundMessage, { type: "get_providers_snapshot_request" }>,
  ): Promise<void> {
    // COMPAT(providersSnapshot): keep legacy provider-list RPCs alongside snapshot flow.
    const snapshotCwd = msg.cwd?.trim() ? resolveSnapshotCwd(expandTilde(msg.cwd)) : undefined;
    const entries = this.providerSnapshotManager
      .getSnapshot(snapshotCwd)
      .filter((entry) => this.host.isProviderVisibleToClient(entry.provider));
    const clientEntries = this.buildClientEntries(entries);

    if (this.host.supportsCompactProviderSnapshots()) {
      const encoded = encodeProviderSnapshot(clientEntries);
      const notModified = msg.ifNoneMatch === encoded.snapshotHash;
      this.host.emit({
        type: "get_providers_snapshot_response",
        payload: {
          ...(snapshotCwd ? { cwd: snapshotCwd } : {}),
          entries: [],
          ...(!notModified ? { compactSnapshot: encoded.compactSnapshot } : {}),
          snapshotHash: encoded.snapshotHash,
          ...(notModified ? { notModified: true } : {}),
          generatedAt: new Date().toISOString(),
          requestId: msg.requestId,
        },
      });
      return;
    }

    this.host.emit({
      type: "get_providers_snapshot_response",
      payload: {
        ...(snapshotCwd ? { cwd: snapshotCwd } : {}),
        entries: clientEntries,
        generatedAt: new Date().toISOString(),
        requestId: msg.requestId,
      },
    });
  }

  async handleRefreshProvidersSnapshotRequest(
    msg: Extract<SessionInboundMessage, { type: "refresh_providers_snapshot_request" }>,
  ): Promise<void> {
    if (msg.cwd) {
      await this.providerSnapshotManager.refreshSnapshotForCwd({
        cwd: expandTilde(msg.cwd),
        providers: msg.providers,
      });
    } else {
      await this.providerSnapshotManager.refreshSettingsSnapshot({
        providers: msg.providers,
      });
    }
    this.host.emit({
      type: "refresh_providers_snapshot_response",
      payload: {
        acknowledged: true,
        requestId: msg.requestId,
      },
    });
  }

  async handleProviderDiagnosticRequest(
    msg: Extract<SessionInboundMessage, { type: "provider_diagnostic_request" }>,
  ): Promise<void> {
    try {
      const { diagnostic } = await this.providerSnapshotManager.getProviderDiagnostic(msg.provider);
      this.host.emit({
        type: "provider_diagnostic_response",
        payload: {
          provider: msg.provider,
          diagnostic,
          requestId: msg.requestId,
        },
      });
    } catch (error) {
      const err = error instanceof Error ? error : new Error(String(error));
      this.logger.error(
        { err, provider: msg.provider },
        `Failed to get provider diagnostic for ${msg.provider}`,
      );
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: `Failed to get provider diagnostic: ${err.message}`,
          code: "provider_diagnostic_failed",
        },
      });
    }
  }

  async handleProviderUsageListRequest(
    msg: Extract<SessionInboundMessage, { type: "provider.usage.list.request" }>,
  ): Promise<void> {
    try {
      const usage = await this.providerUsageService.listUsage({
        configDirs: this.resolveUsageConfigDirs(msg),
        ...(msg.maxAgeMs === undefined ? {} : { maxAgeMs: msg.maxAgeMs }),
      });
      this.host.emit({
        type: "provider.usage.list.response",
        payload: {
          requestId: msg.requestId,
          fetchedAt: usage.fetchedAt,
          providers: usage.providers,
        },
      });
    } catch (error) {
      const err = error instanceof Error ? error : new Error(String(error));
      this.logger.error({ err }, "Failed to list provider usage");
      this.host.emit({
        type: "rpc_error",
        payload: {
          requestId: msg.requestId,
          requestType: msg.type,
          error: `Failed to list provider usage: ${err.message}`,
          code: "provider_usage_list_failed",
        },
      });
    }
  }

  /**
   * COMPAT(providerUsageAccountScoped): the per-provider config directories for
   * one usage request. Only the provider the client named is scoped; the rest
   * of the response is read exactly as before, because the client asked about
   * one agent's sign-in and knows nothing about the others'.
   *
   * `provider` absent (every client before v1.5.5) means no scoping at all.
   */
  private resolveUsageConfigDirs(
    msg: Extract<SessionInboundMessage, { type: "provider.usage.list.request" }>,
  ): Record<string, string> | undefined {
    if (!msg.provider) return undefined;
    const configDir = this.host.resolveProviderUsageConfigDir(
      msg.provider,
      // Absent on the wire and explicit `null` mean different directories, and
      // `msg` only distinguishes them by key presence.
      "providerAccountId" in msg ? msg.providerAccountId : undefined,
    );
    return configDir ? { [msg.provider]: configDir } : undefined;
  }
}

function resolveCatalogRequestCwd(cwd?: string | null): string | undefined {
  const trimmed = cwd?.trim();
  return trimmed ? expandTilde(trimmed) : undefined;
}
