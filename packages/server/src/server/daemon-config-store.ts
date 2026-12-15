import {
  loadPersistedConfig,
  savePersistedConfig,
  type PersistedConfig,
} from "./persisted-config.js";
import { ProviderOverrideSchema } from "./agent/provider-launch-config.js";
import {
  MutableDaemonConfigSchema,
  MutableDaemonConfigPatchSchema,
} from "@frogg/protocol/messages";
import type {
  HostSettingsSection,
  MutableCleanCutConfigPatch,
  MutableStorageAlertsConfig,
} from "@frogg/protocol/messages";

export type { MutableDaemonConfig, MutableDaemonConfigPatch } from "@frogg/protocol/messages";

type MutableDaemonConfig = import("@frogg/protocol/messages").MutableDaemonConfig;
type MutableDaemonConfigPatch = import("@frogg/protocol/messages").MutableDaemonConfigPatch;
type ProviderOverride = import("./agent/provider-launch-config.js").ProviderOverride;

interface SupportedMutableConfigPatch {
  relay?: { enabled?: boolean; endpoint?: string; useTls?: boolean };
  mcp?: { injectIntoAgents?: boolean };
  browserTools?: { enabled?: boolean };
  providers?: MutableDaemonConfig["providers"];
  removeProviders?: string[];
  metadataGeneration?: MutableDaemonConfig["metadataGeneration"];
  autoArchiveAfterMerge?: boolean;
  autoArchiveIdleAgentsAfterDays?: number;
  autoResumeOnUsageLimit?: boolean;
  archiveCleanup?: boolean;
  usageStats?: boolean;
  companionModel?: string | null;
  cleanCut?: MutableCleanCutConfigPatch;
  hostSettings?: { hiddenSections?: HostSettingsSection[] };
  storage?: { alerts?: Partial<MutableStorageAlertsConfig> };
  autoUpdate?: Partial<NonNullable<MutableDaemonConfig["autoUpdate"]>>;
  enableTerminalAgentHooks?: boolean;
  appendSystemPrompt?: string;
  terminalProfiles?: MutableDaemonConfig["terminalProfiles"];
  // Access settings: reachable only through patchAccess (auth.settings.update,
  // `access.manage`), never through set_daemon_config.
  trustLan?: boolean;
  claimMode?: boolean;
}

interface LoggerLike {
  child(bindings: Record<string, unknown>): LoggerLike;
  info(...args: unknown[]): void;
}

export interface DaemonConfigChangeDetails {
  removedProviders: readonly string[];
}

export interface DaemonConfigReloadResult {
  appliedPaths: string[];
  restartRequiredPaths: string[];
  overrideControlledPaths: string[];
}

export interface DaemonConfigReloadSource {
  resolve(persisted: PersistedConfig): {
    mutable: MutableDaemonConfig;
    overrideControlledPaths: readonly string[];
  };
}

type ConfigListener = (config: MutableDaemonConfig, details: DaemonConfigChangeDetails) => void;
type ConfigApplyRollback = () => void;
type ConfigApplyListener = (
  config: MutableDaemonConfig,
  previous: MutableDaemonConfig,
  details: DaemonConfigChangeDetails,
) => ConfigApplyRollback;
type FieldChangeHandler = (value: unknown) => void;

interface AppliedFieldChange {
  handler: FieldChangeHandler;
  previousValue: unknown;
}

function getLogger(logger: LoggerLike | undefined): LoggerLike | undefined {
  return logger?.child({ module: "daemon-config-store" });
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function deepMerge<T extends Record<string, unknown>>(
  current: T,
  patch: Record<string, unknown>,
): T {
  const next: Record<string, unknown> = { ...current };

  for (const [key, patchValue] of Object.entries(patch)) {
    if (patchValue === undefined) {
      continue;
    }
    const currentValue = next[key];
    if (isRecord(currentValue) && isRecord(patchValue)) {
      next[key] = deepMerge(currentValue, patchValue);
      continue;
    }
    next[key] = patchValue;
  }

  return next as T;
}

function omitProvidersFromConfig<T extends { providers?: Record<string, unknown> }>(
  config: T,
  providers: readonly string[],
): T {
  if (providers.length === 0 || !config.providers) {
    return config;
  }

  let changed = false;
  const nextProviders = { ...config.providers };
  for (const provider of providers) {
    if (provider in nextProviders) {
      delete nextProviders[provider];
      changed = true;
    }
  }

  return changed ? ({ ...config, providers: nextProviders } as T) : config;
}

function omitMetadataGenerationProvidersFromConfig<
  T extends {
    metadataGeneration?: { providers?: Array<{ provider?: unknown }> };
  },
>(config: T, providers: readonly string[]): T {
  if (providers.length === 0 || !config.metadataGeneration?.providers) {
    return config;
  }

  const removedProviderIds = new Set(providers);
  const nextProviders = config.metadataGeneration.providers.filter((entry) => {
    return typeof entry.provider !== "string" || !removedProviderIds.has(entry.provider);
  });
  if (nextProviders.length === config.metadataGeneration.providers.length) {
    return config;
  }

  return {
    ...config,
    metadataGeneration: {
      ...config.metadataGeneration,
      providers: nextProviders,
    },
  } as T;
}

function omitProvidersFromOverrides(
  overrides: Record<string, ProviderOverride> | undefined,
  providers: readonly string[],
): Record<string, ProviderOverride> | undefined {
  if (!overrides) {
    return undefined;
  }

  const nextOverrides = { ...overrides };
  for (const provider of providers) {
    delete nextOverrides[provider];
  }

  return Object.keys(nextOverrides).length > 0 ? nextOverrides : undefined;
}

function getValueAtPath(config: MutableDaemonConfig, path: string): unknown {
  return path
    .split(".")
    .reduce<unknown>((value, segment) => (isRecord(value) ? value[segment] : undefined), config);
}

function isEqualValue(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

const RELOADABLE_PATHS = [
  "daemon.relay.enabled",
  "daemon.relay.endpoint",
  "daemon.relay.useTls",
  "daemon.mcp.enabled",
  "daemon.mcp.injectIntoAgents",
  "daemon.browserTools.enabled",
  "daemon.hostnames",
  "daemon.cors.allowedOrigins",
  "daemon.trustedProxies",
  "daemon.auth.trustLan",
  "daemon.auth.claimMode",
  "daemon.git.maxProcessesPerSecond",
  "daemon.git.maxProcessConcurrency",
  "daemon.autoArchiveAfterMerge",
  "daemon.autoArchiveIdleAgentsAfterDays",
  "daemon.autoResumeOnUsageLimit",
  "daemon.archiveCleanup",
  "daemon.usageStats",
  "daemon.autoCleanCutOnColdCache",
  "daemon.cleanCut",
  "features.companion.model",
  "daemon.hostSettings.hiddenSections",
  "daemon.storage.alerts",
  "daemon.autoUpdate",
  "daemon.enableTerminalAgentHooks",
  "daemon.appendSystemPrompt",
  "daemon.terminalProfiles",
  "app.baseUrl",
  "app.pairingBaseUrl",
  "agents.providers",
  "agents.catalogRefreshTimeoutMs",
  "agents.metadataGeneration",
] as const;

const PERSISTED_TO_MUTABLE_PATH = new Map<string, string>([
  ["daemon.relay.enabled", "relay.enabled"],
  ["daemon.relay.endpoint", "relay.endpoint"],
  ["daemon.relay.useTls", "relay.useTls"],
  ["daemon.mcp.enabled", "mcp.enabled"],
  ["daemon.mcp.injectIntoAgents", "mcp.injectIntoAgents"],
  ["daemon.browserTools.enabled", "browserTools.enabled"],
  ["daemon.hostnames", "hostnames"],
  ["daemon.cors.allowedOrigins", "cors.allowedOrigins"],
  ["daemon.trustedProxies", "trustedProxies"],
  ["daemon.auth.trustLan", "trustLan"],
  ["daemon.auth.claimMode", "claimMode"],
  ["daemon.git.maxProcessesPerSecond", "git.maxProcessesPerSecond"],
  ["daemon.git.maxProcessConcurrency", "git.maxProcessConcurrency"],
  ["daemon.autoArchiveAfterMerge", "autoArchiveAfterMerge"],
  ["daemon.autoArchiveIdleAgentsAfterDays", "autoArchiveIdleAgentsAfterDays"],
  ["daemon.autoResumeOnUsageLimit", "autoResumeOnUsageLimit"],
  ["daemon.archiveCleanup", "archiveCleanup"],
  ["daemon.usageStats", "usageStats"],
  ["daemon.autoCleanCutOnColdCache", "cleanCut"],
  ["daemon.cleanCut", "cleanCut"],
  ["features.companion.model", "companionModel"],
  ["daemon.hostSettings.hiddenSections", "hostSettings.hiddenSections"],
  ["daemon.storage.alerts", "storage.alerts"],
  ["daemon.autoUpdate", "autoUpdate"],
  ["daemon.enableTerminalAgentHooks", "enableTerminalAgentHooks"],
  ["daemon.appendSystemPrompt", "appendSystemPrompt"],
  ["daemon.terminalProfiles", "terminalProfiles"],
  ["app.baseUrl", "app.baseUrl"],
  ["app.pairingBaseUrl", "app.pairingBaseUrl"],
  ["agents.providers", "providers"],
  ["agents.catalogRefreshTimeoutMs", "catalogRefreshTimeoutMs"],
  ["agents.metadataGeneration", "metadataGeneration"],
]);

function pathBelongsTo(path: string, owner: string): boolean {
  return path === owner || path.startsWith(`${owner}.`);
}

function diffPaths(previous: unknown, next: unknown, prefix = ""): string[] {
  if (isEqualValue(previous, next)) return [];
  if (!isRecord(previous) || !isRecord(next)) {
    if (isRecord(previous)) return leafPaths(previous, prefix);
    if (isRecord(next)) return leafPaths(next, prefix);
    return prefix ? [prefix] : [];
  }

  const keys = new Set([...Object.keys(previous), ...Object.keys(next)]);
  return Array.from(keys).flatMap((key) => {
    const path = prefix ? `${prefix}.${key}` : key;
    return diffPaths(previous[key], next[key], path);
  });
}

function leafPaths(record: Record<string, unknown>, prefix: string): string[] {
  return Object.entries(record).flatMap(([key, value]) => {
    const path = prefix ? `${prefix}.${key}` : key;
    return isRecord(value) ? leafPaths(value, path) : [path];
  });
}

function compactOwnedPaths(paths: readonly string[], owners: readonly string[]): string[] {
  const compacted = new Set<string>();
  for (const path of paths) {
    const owner = owners.find((candidate) => pathBelongsTo(path, candidate));
    compacted.add(owner ?? path);
  }
  return Array.from(compacted).sort();
}

function pickRelayPatch(
  relay: MutableDaemonConfigPatch["relay"],
): Pick<SupportedMutableConfigPatch, "relay"> {
  const picked: NonNullable<SupportedMutableConfigPatch["relay"]> = {};
  if (relay?.enabled !== undefined) picked.enabled = relay.enabled;
  if (relay?.endpoint !== undefined) picked.endpoint = relay.endpoint.trim();
  if (relay?.useTls !== undefined) picked.useTls = relay.useTls;
  return Object.keys(picked).length > 0 ? { relay: picked } : {};
}

function pickSupportedPatchFields(patch: MutableDaemonConfigPatch): SupportedMutableConfigPatch {
  return {
    ...pickRelayPatch(patch.relay),
    ...(patch.mcp?.injectIntoAgents !== undefined
      ? { mcp: { injectIntoAgents: patch.mcp.injectIntoAgents } }
      : {}),
    ...(patch.browserTools?.enabled !== undefined
      ? { browserTools: { enabled: patch.browserTools.enabled } }
      : {}),
    ...(patch.providers !== undefined ? { providers: patch.providers } : {}),
    ...(patch.removeProviders !== undefined ? { removeProviders: patch.removeProviders } : {}),
    ...(patch.metadataGeneration?.providers !== undefined
      ? {
          metadataGeneration: { providers: patch.metadataGeneration.providers },
        }
      : {}),
    ...(patch.hostSettings?.hiddenSections !== undefined
      ? { hostSettings: { hiddenSections: patch.hostSettings.hiddenSections } }
      : {}),
    ...(patch.storage?.alerts !== undefined ? { storage: { alerts: patch.storage.alerts } } : {}),
    ...(patch.autoArchiveAfterMerge !== undefined
      ? { autoArchiveAfterMerge: patch.autoArchiveAfterMerge }
      : {}),
    ...(patch.autoArchiveIdleAgentsAfterDays !== undefined
      ? { autoArchiveIdleAgentsAfterDays: patch.autoArchiveIdleAgentsAfterDays }
      : {}),
    ...(patch.autoResumeOnUsageLimit !== undefined
      ? { autoResumeOnUsageLimit: patch.autoResumeOnUsageLimit }
      : {}),
    ...(patch.archiveCleanup !== undefined ? { archiveCleanup: patch.archiveCleanup } : {}),
    ...(patch.usageStats !== undefined ? { usageStats: patch.usageStats } : {}),
    ...(patch.companionModel !== undefined ? { companionModel: patch.companionModel } : {}),
    ...(patch.cleanCut !== undefined ? { cleanCut: patch.cleanCut } : {}),
    ...(patch.autoUpdate !== undefined ? { autoUpdate: patch.autoUpdate } : {}),
    ...(patch.enableTerminalAgentHooks !== undefined
      ? { enableTerminalAgentHooks: patch.enableTerminalAgentHooks }
      : {}),
    ...(patch.appendSystemPrompt !== undefined
      ? { appendSystemPrompt: patch.appendSystemPrompt }
      : {}),
    ...(patch.terminalProfiles !== undefined ? { terminalProfiles: patch.terminalProfiles } : {}),
  };
}

interface CleanCutShape {
  auto?: { usageLimit?: boolean; daemonRestart?: boolean };
  idleThresholdMinutes?: number;
  summaryModel?: MutableCleanCutConfigPatch["summaryModel"] & object;
  providers?: Record<string, Omit<CleanCutShape, "auto" | "providers">>;
}

/** Sets or, for `null`, removes one clean cut value. */
function applyCleanCutValue(
  target: Omit<CleanCutShape, "auto" | "providers">,
  patch: Pick<MutableCleanCutConfigPatch, "idleThresholdMinutes" | "summaryModel">,
): void {
  if (patch.idleThresholdMinutes === null) delete target.idleThresholdMinutes;
  else if (patch.idleThresholdMinutes !== undefined) {
    target.idleThresholdMinutes = patch.idleThresholdMinutes;
  }
  if (patch.summaryModel === null) delete target.summaryModel;
  else if (patch.summaryModel !== undefined) target.summaryModel = patch.summaryModel;
}

/**
 * Applies a clean cut patch to the mutable or the persisted shape. `null`
 * clears a value; a provider left with no overrides is dropped rather than
 * kept as an empty object.
 */
export function mergeCleanCutPatch<T extends CleanCutShape>(
  current: T | undefined,
  patch: MutableCleanCutConfigPatch,
): T {
  const next = { ...current } as T;
  if (patch.auto) {
    next.auto = {
      ...current?.auto,
      ...(patch.auto.usageLimit !== undefined ? { usageLimit: patch.auto.usageLimit } : {}),
      ...(patch.auto.daemonRestart !== undefined
        ? { daemonRestart: patch.auto.daemonRestart }
        : {}),
    };
  }
  applyCleanCutValue(next, patch);
  if (patch.providers) {
    const providers = { ...current?.providers };
    for (const [providerId, providerPatch] of Object.entries(patch.providers)) {
      if (providerPatch === null) {
        delete providers[providerId];
        continue;
      }
      const entry = { ...providers[providerId] };
      applyCleanCutValue(entry, providerPatch);
      if (Object.keys(entry).length > 0) providers[providerId] = entry;
      else delete providers[providerId];
    }
    next.providers = providers;
  }
  return next;
}

export function applyMutableProviderConfigToOverrides(
  baseOverrides: Record<string, ProviderOverride> | undefined,
  mutableProviders: MutableDaemonConfig["providers"] | undefined,
): Record<string, ProviderOverride> | undefined {
  if (!baseOverrides && (!mutableProviders || Object.keys(mutableProviders).length === 0)) {
    return undefined;
  }

  const nextOverrides: Record<string, ProviderOverride> = { ...baseOverrides };
  for (const [providerId, providerConfig] of Object.entries(mutableProviders ?? {})) {
    nextOverrides[providerId] = {
      ...nextOverrides[providerId],
      ...ProviderOverrideSchema.strip().parse(providerConfig),
    };
  }

  return nextOverrides;
}

export class DaemonConfigStore {
  private current: MutableDaemonConfig;
  private readonly froggHome: string;
  private readonly logger: LoggerLike | undefined;
  private readonly changeListeners = new Set<ConfigListener>();
  private readonly applyListeners = new Set<ConfigApplyListener>();
  private readonly fieldChangeHandlers = new Map<string, Set<FieldChangeHandler>>();
  private readonly relayEnabledMutable: boolean;
  private readonly relayEndpointMutable: boolean;
  private readonly reloadSource: DaemonConfigReloadSource | undefined;
  private readonly startupPersisted: PersistedConfig;
  private lastKnownPersisted: PersistedConfig;

  constructor(
    froggHome: string,
    initial: MutableDaemonConfig,
    logger?: LoggerLike,
    options: {
      relayEnabledMutable?: boolean;
      relayEndpointMutable?: boolean;
      reloadSource?: DaemonConfigReloadSource;
      startupPersisted?: PersistedConfig;
    } = {},
  ) {
    this.froggHome = froggHome;
    this.logger = getLogger(logger);
    this.current = MutableDaemonConfigSchema.parse({
      ...initial,
      relay: initial.relay ?? { enabled: true },
    });
    this.relayEnabledMutable = options.relayEnabledMutable ?? true;
    this.relayEndpointMutable = options.relayEndpointMutable ?? true;
    this.reloadSource = options.reloadSource;
    this.startupPersisted = options.startupPersisted ?? loadPersistedConfig(froggHome, this.logger);
    this.lastKnownPersisted = this.startupPersisted;
  }

  public get(): MutableDaemonConfig {
    return this.current;
  }

  public patch(partial: MutableDaemonConfigPatch): MutableDaemonConfig {
    const parsedPatch = pickSupportedPatchFields(MutableDaemonConfigPatchSchema.parse(partial));
    return this.applySupportedPatch(parsedPatch);
  }

  /** `daemon.auth.trustLan` / `daemon.auth.claimMode`, persisted and applied live. */
  public patchAccess(input: { trustLan?: boolean; claimMode?: boolean }): MutableDaemonConfig {
    return this.applySupportedPatch({
      ...(input.trustLan === undefined ? {} : { trustLan: input.trustLan }),
      ...(input.claimMode === undefined ? {} : { claimMode: input.claimMode }),
    });
  }

  private applySupportedPatch(parsedPatch: SupportedMutableConfigPatch): MutableDaemonConfig {
    if (parsedPatch.relay?.enabled !== undefined && !this.relayEnabledMutable) {
      throw new Error(
        "Relay is controlled by a daemon launch override. Remove FROGG_RELAY_ENABLED or the relay CLI flag before changing it here.",
      );
    }
    if (
      (parsedPatch.relay?.endpoint !== undefined || parsedPatch.relay?.useTls !== undefined) &&
      !this.relayEndpointMutable
    ) {
      throw new Error(
        "Relay endpoint is controlled by a daemon launch override. Remove FROGG_RELAY_ENDPOINT, FROGG_RELAY_USE_TLS, or the relay TLS CLI flag before changing it here.",
      );
    }
    const { removeProviders = [], cleanCut: cleanCutPatch, ...otherPatch } = parsedPatch;
    const removedProviders = Array.from(new Set(removeProviders));
    // The persisted file gets both triggers whenever either is set, so the
    // legacy switch it replaces stops applying to the other one.
    const configPatch: Omit<SupportedMutableConfigPatch, "removeProviders"> = cleanCutPatch
      ? {
          ...otherPatch,
          cleanCut: cleanCutPatch.auto
            ? {
                ...cleanCutPatch,
                auto: {
                  ...this.current.cleanCut?.auto,
                  ...cleanCutPatch.auto,
                },
              }
            : cleanCutPatch,
        }
      : otherPatch;
    const merged = deepMerge(this.current, otherPatch);
    if (cleanCutPatch) merged.cleanCut = mergeCleanCutPatch(this.current.cleanCut, cleanCutPatch);
    const next = MutableDaemonConfigSchema.parse(
      omitMetadataGenerationProvidersFromConfig(
        omitProvidersFromConfig(merged, removedProviders),
        removedProviders,
      ),
    );

    const configChanged = !isEqualValue(this.current, next);

    if (!configChanged && removedProviders.length === 0) {
      return this.current;
    }

    const { previous: persistedBeforePatch, knownNext } = this.persistConfig(
      configPatch,
      removedProviders,
    );
    if (!configChanged) {
      this.lastKnownPersisted = knownNext;
      return this.current;
    }

    try {
      this.applyReplacement(next, { removedProviders });
      this.lastKnownPersisted = knownNext;
    } catch (error) {
      savePersistedConfig(this.froggHome, persistedBeforePatch, this.logger);
      throw error;
    }

    return this.current;
  }

  public reload(): DaemonConfigReloadResult {
    if (!this.reloadSource) {
      throw new Error("Daemon config reload is unavailable for this daemon instance");
    }

    const persisted = loadPersistedConfig(this.froggHome, this.logger);
    const resolved = this.reloadSource.resolve(persisted);
    const desired = MutableDaemonConfigSchema.parse(resolved.mutable);
    const changedSinceLastApply = diffPaths(this.lastKnownPersisted, persisted);
    const overrideControlledPaths = compactOwnedPaths(
      changedSinceLastApply.filter((path) =>
        resolved.overrideControlledPaths.some((owner) => pathBelongsTo(path, owner)),
      ),
      resolved.overrideControlledPaths,
    );
    const appliedPaths = RELOADABLE_PATHS.filter((persistedPath) => {
      if (resolved.overrideControlledPaths.some((owner) => pathBelongsTo(persistedPath, owner))) {
        return false;
      }
      const mutablePath = PERSISTED_TO_MUTABLE_PATH.get(persistedPath);
      return (
        mutablePath !== undefined &&
        !isEqualValue(
          getValueAtPath(this.current, mutablePath),
          getValueAtPath(desired, mutablePath),
        )
      );
    });
    const restartRequiredPaths = compactOwnedPaths(
      diffPaths(this.startupPersisted, persisted).filter((path) => {
        if (path === "$schema" || path === "version") return false;
        if (RELOADABLE_PATHS.some((owner) => pathBelongsTo(path, owner))) return false;
        return !resolved.overrideControlledPaths.some((owner) => pathBelongsTo(path, owner));
      }),
      [],
    );

    const removedProviders = Object.keys(this.current.providers).filter(
      (provider) => !(provider in desired.providers),
    );
    this.applyReplacement(desired, { removedProviders });
    this.lastKnownPersisted = persisted;

    return {
      appliedPaths: [...appliedPaths].sort(),
      restartRequiredPaths,
      overrideControlledPaths,
    };
  }

  private applyReplacement(
    next: MutableDaemonConfig,
    changeDetails: DaemonConfigChangeDetails,
  ): void {
    const changedFieldPaths = Array.from(this.fieldChangeHandlers.keys()).filter((path) => {
      return !isEqualValue(getValueAtPath(this.current, path), getValueAtPath(next, path));
    });
    if (isEqualValue(this.current, next) && changeDetails.removedProviders.length === 0) return;

    const previous = this.current;
    const appliedFieldChanges: AppliedFieldChange[] = [];
    const applyRollbacks: ConfigApplyRollback[] = [];
    this.current = next;
    try {
      for (const path of changedFieldPaths) {
        const handlers = this.fieldChangeHandlers.get(path);
        if (!handlers) {
          continue;
        }
        const value = getValueAtPath(next, path);
        const previousValue = getValueAtPath(previous, path);
        for (const handler of handlers) {
          appliedFieldChanges.push({ handler, previousValue });
          handler(value);
        }
      }
      for (const listener of this.applyListeners) {
        applyRollbacks.push(listener(next, previous, changeDetails));
      }
    } catch (error) {
      this.current = previous;
      const rollbackErrors: unknown[] = [];
      for (const rollback of applyRollbacks.toReversed()) {
        try {
          rollback();
        } catch (rollbackError) {
          rollbackErrors.push(rollbackError);
        }
      }
      for (const change of appliedFieldChanges.toReversed()) {
        try {
          change.handler(change.previousValue);
        } catch (rollbackError) {
          rollbackErrors.push(rollbackError);
        }
      }
      if (rollbackErrors.length > 0) {
        const rollbackFailure = new Error(
          "Daemon config apply failed and one or more live owners could not roll back",
          { cause: error },
        );
        Object.assign(rollbackFailure, { rollbackErrors });
        throw rollbackFailure;
      }
      throw error;
    }

    for (const listener of this.changeListeners) {
      try {
        listener(next, changeDetails);
      } catch (error) {
        this.logger?.info({ error }, "Daemon config change notification failed");
      }
    }
  }

  public onFieldChange(path: string, handler: FieldChangeHandler): () => void {
    const handlers = this.fieldChangeHandlers.get(path) ?? new Set<FieldChangeHandler>();
    handlers.add(handler);
    this.fieldChangeHandlers.set(path, handlers);

    return () => {
      const currentHandlers = this.fieldChangeHandlers.get(path);
      if (!currentHandlers) {
        return;
      }
      currentHandlers.delete(handler);
      if (currentHandlers.size === 0) {
        this.fieldChangeHandlers.delete(path);
      }
    };
  }

  public onChange(listener: ConfigListener): () => void {
    this.changeListeners.add(listener);
    return () => {
      this.changeListeners.delete(listener);
    };
  }

  public onApply(listener: ConfigApplyListener): () => void {
    // A live owner must either throw before changing its state or return a
    // rollback that restores the previous config. Notifications belong in
    // onChange so they run only after every live owner commits.
    this.applyListeners.add(listener);
    return () => {
      this.applyListeners.delete(listener);
    };
  }

  private persistConfig(
    patch: Omit<SupportedMutableConfigPatch, "removeProviders">,
    removeProviders: readonly string[],
  ): { previous: PersistedConfig; knownNext: PersistedConfig } {
    const persisted = loadPersistedConfig(this.froggHome, this.logger);
    const merge = (source: PersistedConfig) =>
      mergeMutablePatchIntoPersistedConfig({
        persisted: source,
        patch,
        removeProviders,
        persistRelayEnabled: this.relayEnabledMutable,
        persistRelayEndpoint: this.relayEndpointMutable,
      });
    const nextPersisted = merge(persisted);
    const knownNext = merge(this.lastKnownPersisted);
    savePersistedConfig(this.froggHome, nextPersisted, this.logger);
    return { previous: persisted, knownNext };
  }
}

function mergeMutablePatchIntoPersistedConfig(params: {
  persisted: PersistedConfig;
  patch: Omit<SupportedMutableConfigPatch, "removeProviders">;
  removeProviders: readonly string[];
  persistRelayEnabled: boolean;
  persistRelayEndpoint: boolean;
}): PersistedConfig {
  const { persisted, patch, removeProviders, persistRelayEnabled, persistRelayEndpoint } = params;
  const daemon = mergeMutableDaemonPatch(persisted.daemon, patch, {
    persistRelayEnabled,
    persistRelayEndpoint,
  });
  const agents = mergeMutableAgentPatch(persisted.agents, patch, removeProviders);
  return {
    ...persisted,
    ...(daemon ? { daemon } : { daemon: undefined }),
    ...(agents ? { agents } : { agents: undefined }),
    ...(patch.companionModel !== undefined
      ? {
          features: withCompanionModel(persisted.features, patch.companionModel),
        }
      : {}),
  } as PersistedConfig;
}

/** `features.companion.model`; null clears it back to the backend default. */
function withCompanionModel(
  features: PersistedConfig["features"],
  model: string | null,
): PersistedConfig["features"] {
  const { model: _previous, ...companion } = features?.companion ?? {};
  return {
    ...features,
    companion: model === null ? companion : { ...companion, model },
  };
}

function mergeMutableAgentPatch(
  persistedAgents: PersistedConfig["agents"],
  patch: Omit<SupportedMutableConfigPatch, "removeProviders">,
  removeProviders: readonly string[],
): PersistedConfig["agents"] {
  if (
    patch.providers === undefined &&
    patch.metadataGeneration === undefined &&
    removeProviders.length === 0
  ) {
    return persistedAgents;
  }

  const next = { ...persistedAgents } as Record<string, unknown>;
  const persistedProviderOverrides = omitProvidersFromOverrides(
    persistedAgents?.providers as Record<string, ProviderOverride> | undefined,
    removeProviders,
  );
  const providerOverrides = applyMutableProviderConfigToOverrides(
    persistedProviderOverrides,
    patch.providers,
  );
  if (providerOverrides) next["providers"] = providerOverrides;
  else delete next["providers"];

  if (patch.metadataGeneration?.providers !== undefined) {
    next["metadataGeneration"] = {
      providers: patch.metadataGeneration.providers,
    };
  } else if (removeProviders.length > 0 && persistedAgents?.metadataGeneration?.providers) {
    const removed = new Set(removeProviders);
    next["metadataGeneration"] = {
      providers: persistedAgents.metadataGeneration.providers.filter(
        (entry) => !removed.has(entry.provider),
      ),
    };
  }

  return Object.keys(next).length > 0 ? (next as PersistedConfig["agents"]) : undefined;
}

function mergeMutableRelayPatch(
  persistedRelay: NonNullable<PersistedConfig["daemon"]>["relay"],
  patch: SupportedMutableConfigPatch["relay"],
  relayPersistence: {
    persistRelayEnabled: boolean;
    persistRelayEndpoint: boolean;
  },
): NonNullable<PersistedConfig["daemon"]>["relay"] {
  const updates: Record<string, unknown> = {};
  if (relayPersistence.persistRelayEnabled && patch?.enabled !== undefined) {
    updates["enabled"] = patch.enabled;
  }
  if (relayPersistence.persistRelayEndpoint && patch?.endpoint !== undefined) {
    updates["endpoint"] = patch.endpoint;
  }
  if (relayPersistence.persistRelayEndpoint && patch?.useTls !== undefined) {
    updates["useTls"] = patch.useTls;
  }
  return Object.keys(updates).length > 0 ? { ...persistedRelay, ...updates } : persistedRelay;
}

const SCALAR_DAEMON_KEYS = [
  "autoArchiveAfterMerge",
  "autoArchiveIdleAgentsAfterDays",
  "autoResumeOnUsageLimit",
  "archiveCleanup",
  "usageStats",
] as const;

function pickDefinedScalars(
  patch: Pick<SupportedMutableConfigPatch, (typeof SCALAR_DAEMON_KEYS)[number]>,
): Partial<NonNullable<PersistedConfig["daemon"]>> {
  const out: Record<string, unknown> = {};
  for (const key of SCALAR_DAEMON_KEYS) {
    if (patch[key] !== undefined) out[key] = patch[key];
  }
  return out;
}

function mergeMutableDaemonPatch(
  persistedDaemon: PersistedConfig["daemon"],
  patch: Omit<SupportedMutableConfigPatch, "removeProviders">,
  relayPersistence: {
    persistRelayEnabled: boolean;
    persistRelayEndpoint: boolean;
  },
): PersistedConfig["daemon"] {
  const next = { ...persistedDaemon } as NonNullable<PersistedConfig["daemon"]>;
  const relay = mergeMutableRelayPatch(next.relay, patch.relay, relayPersistence);
  if (relay !== next.relay) next.relay = relay;
  if (patch.mcp?.injectIntoAgents !== undefined) {
    next.mcp = { ...next.mcp, injectIntoAgents: patch.mcp.injectIntoAgents };
  }
  if (patch.browserTools?.enabled !== undefined) {
    next.browserTools = {
      ...next.browserTools,
      enabled: patch.browserTools.enabled,
    };
  }
  if (patch.hostSettings?.hiddenSections !== undefined) {
    next.hostSettings = { hiddenSections: patch.hostSettings.hiddenSections };
  }
  if (patch.storage?.alerts !== undefined) {
    next.storage = {
      alerts: { ...next.storage?.alerts, ...patch.storage.alerts },
    };
  }
  Object.assign(next, pickDefinedScalars(patch));
  if (patch.cleanCut !== undefined) {
    next.cleanCut = mergeCleanCutPatch(next.cleanCut, patch.cleanCut);
    // COMPAT(cleanCutSettings): the explicit triggers replace the v1.6.2 switch.
    if (
      next.cleanCut.auto?.usageLimit !== undefined &&
      next.cleanCut.auto.daemonRestart !== undefined
    ) {
      delete next.autoCleanCutOnColdCache;
    }
  }
  if (patch.autoUpdate !== undefined) {
    next.autoUpdate = { ...next.autoUpdate, ...patch.autoUpdate };
  }
  if (patch.enableTerminalAgentHooks !== undefined) {
    next.enableTerminalAgentHooks = patch.enableTerminalAgentHooks;
  }
  if (patch.appendSystemPrompt !== undefined) next.appendSystemPrompt = patch.appendSystemPrompt;
  if (patch.terminalProfiles !== undefined) next.terminalProfiles = patch.terminalProfiles;
  if (patch.trustLan !== undefined || patch.claimMode !== undefined) {
    next.auth = {
      ...next.auth,
      ...(patch.trustLan === undefined ? {} : { trustLan: patch.trustLan }),
      ...(patch.claimMode === undefined ? {} : { claimMode: patch.claimMode }),
    };
  }
  return Object.keys(next).length > 0 ? next : undefined;
}
