import { brand } from "@frogg/branding";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { z } from "zod";

import {
  AgentProviderRuntimeSettingsMapSchema,
  migrateProviderSettings,
  ProviderOverridesSchema,
} from "./agent/provider-launch-config.js";
import type { AgentProviderRuntimeSettingsMap } from "./agent/provider-launch-config.js";
import { DEFAULT_GIT_PROCESS_POLICY } from "../utils/git-process-scheduler.js";
import { ensurePrivateFile, writePrivateFileAtomicSync } from "./private-files.js";
import {
  CleanCutProviderSettingsSchema,
  CleanCutSummaryModelSchema,
  DEFAULT_STORAGE_ALERTS,
  HostSettingsSectionSchema,
  MutableResourcesConfigSchema,
  MutableStorageAlertsConfigSchema,
  TerminalProfileSchema,
} from "@frogg/protocol/messages";
import { FroggServicePortAllocationSchema } from "@frogg/protocol/frogg-config-schema";
import { ProviderAccountSchema } from "@frogg/protocol/provider-accounts";

export const LogLevelSchema = z.enum(["trace", "debug", "info", "warn", "error", "fatal"]);
export const LogFormatSchema = z.enum(["pretty", "json"]);

const LogConfigSchema = z
  .object({
    // Legacy global log settings (kept for backwards compatibility).
    level: LogLevelSchema.optional(),
    format: LogFormatSchema.optional(),

    console: z
      .object({
        level: LogLevelSchema.optional(),
        format: LogFormatSchema.optional(),
      })
      .strict()
      .optional(),

    file: z
      .object({
        level: LogLevelSchema.optional(),
        path: z.string().min(1).optional(),
        rotate: z
          .object({
            maxSize: z.string().min(1).optional(),
            maxFiles: z.number().int().positive().optional(),
          })
          .strict()
          .optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const OpenAiSpeechEndpointSchema = z
  .object({
    apiKey: z.string().trim().min(1).optional(),
    baseUrl: z.string().trim().min(1).optional(),
  })
  .strict();

const OpenAiProviderSchema = z
  .object({
    apiKey: z.string().min(1).optional(),
    baseUrl: z.string().trim().min(1).optional(),
    stt: OpenAiSpeechEndpointSchema.optional(),
    tts: OpenAiSpeechEndpointSchema.optional(),
  })
  .strict();

const AnthropicProviderSchema = z
  .object({
    apiKey: z.string().min(1).optional(),
    baseUrl: z.string().trim().min(1).optional(),
  })
  .strict();

const LocalSpeechProviderSchema = z
  .object({
    modelsDir: z.string().min(1).optional(),
  })
  .strict();

const ProvidersSchema = z
  .object({
    openai: OpenAiProviderSchema.optional(),
    local: LocalSpeechProviderSchema.optional(),
    anthropic: AnthropicProviderSchema.optional(),
  })
  .strict();

const WorktreesConfigSchema = z
  .object({
    root: z.string().min(1).optional(),
    servicePorts: FroggServicePortAllocationSchema.optional(),
  })
  .strict();

/** bcrypt (written by older daemons) or the scrypt format new hashes use. */
const PasswordHashSchema = z
  .string()
  .regex(
    /^(\$2[aby]\$\d{2}\$[./A-Za-z0-9]{53}|scrypt\$\d+\$\d+\$\d+\$[A-Za-z0-9_-]+\$[A-Za-z0-9_-]+)$/,
    { message: "Expected a bcrypt or scrypt password hash" },
  );

const DaemonAuthSchema = z
  .object({
    password: PasswordHashSchema.optional(),
    // Treat private-network clients like loopback (no bearer, no claim gate). Default true.
    trustLan: z.boolean().optional(),
    // Untrust the LAN and let the first client claim the daemon. Default from brand.json.
    claimMode: z.boolean().optional(),
    // Who may claim an unclaimed daemon: any client, or only a loopback client
    // holding the local token. Default from brand.json.
    claimScope: z.enum(["any", "local"]).optional(),
  })
  .strict();

const SpeechProviderIdSchema = z
  .string()
  .trim()
  .toLowerCase()
  .pipe(z.enum(["openai", "local"]));

const FeatureDictationSchema = z
  .object({
    enabled: z.boolean().optional(),
    stt: z
      .object({
        provider: SpeechProviderIdSchema.optional(),
        model: z.string().min(1).optional(),
        language: z.string().trim().min(1).optional(),
        confidenceThreshold: z.number().optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const FeatureVoiceModeSchema = z
  .object({
    enabled: z.boolean().optional(),
    llm: z
      .object({
        provider: z.string().optional(),
        model: z.string().min(1).optional(),
      })
      .strict()
      .optional(),
    stt: z
      .object({
        provider: SpeechProviderIdSchema.optional(),
        model: z.string().min(1).optional(),
        language: z.string().trim().min(1).optional(),
      })
      .strict()
      .optional(),
    turnDetection: z
      .object({
        provider: SpeechProviderIdSchema.optional(),
      })
      .strict()
      .optional(),
    tts: z
      .object({
        provider: SpeechProviderIdSchema.optional(),
        model: z.string().min(1).optional(),
        voice: z.enum(["alloy", "echo", "fable", "onyx", "nova", "shimmer"]).optional(),
        speakerId: z.number().int().optional(),
        speed: z.number().optional(),
      })
      .strict()
      .optional(),
  })
  .strict();

const FeatureCompanionSchema = z
  .object({
    backend: z.enum(["subscription", "claude", "codex", "api"]).optional(),
    nativeVoicePreview: z.boolean().optional(),
    enabled: z.boolean().optional(),
    model: z.string().trim().min(1).optional(),
  })
  .strict();

const FeatureWebUiSchema = z
  .object({
    /** Start the web client's server when the daemon starts. */
    enabled: z.boolean().optional(),
    distDir: z.string().min(1).optional(),
    /** Interface the web client binds; 127.0.0.1 by default. */
    host: z.string().min(1).optional(),
    /** Port of the web client; the brand's web port by default. */
    port: z.number().int().min(1).max(65535).optional(),
    /** scrypt hash of the web client's own password, set from the app (Rust daemon). */
    passwordHash: z.string().min(1).optional(),
  })
  .strict();

const StructuredGenerationProviderConfigSchema = z
  .object({
    provider: z.string().min(1),
    model: z.string().min(1).optional(),
    thinkingOptionId: z.string().min(1).optional(),
  })
  .strict();

const AgentMetadataGenerationSchema = z
  .object({
    providers: z.array(StructuredGenerationProviderConfigSchema).optional(),
  })
  .strict();

/**
 * Multi-sign-in state, keyed by provider id. `enabled` overrides the shipped
 * capability manifest (`PROVIDER_ACCOUNT_CAPABILITIES`), so turning accounts on
 * for another provider is a config edit. The account list and the active
 * account id are persisted here by the provider-account store.
 */
const ProviderAccountsProviderSchema = z
  .object({
    enabled: z.boolean().optional(),
    activeAccountId: z.string().min(1).nullable().optional(),
    accounts: z.array(ProviderAccountSchema).optional(),
    defaultRemoved: z.boolean().optional(),
  })
  .strict();

export const ProviderAccountsConfigSchema = z.record(z.string(), ProviderAccountsProviderSchema);

const BUILTIN_PROVIDER_IDS = ["claude", "codex", "copilot", "opencode", "pi", "omp"] as const;

function isLegacyProviderEntry(value: unknown): boolean {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }

  const command = (value as Record<string, unknown>).command;
  if (!command || typeof command !== "object" || Array.isArray(command)) {
    return false;
  }

  return typeof (command as Record<string, unknown>).mode === "string";
}

function normalizeAgentProviders(value: unknown): unknown {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return value;
  }

  const rawProviders = value as Record<string, unknown>;
  const hasLegacyEntries = Object.values(rawProviders).some((entry) =>
    isLegacyProviderEntry(entry),
  );
  if (!hasLegacyEntries) {
    return value;
  }

  const legacyEntries: Record<string, unknown> = {};
  const normalizedEntries: Record<string, unknown> = {};

  for (const [providerId, providerValue] of Object.entries(rawProviders)) {
    if (isLegacyProviderEntry(providerValue)) {
      legacyEntries[providerId] = providerValue;
      continue;
    }
    normalizedEntries[providerId] = providerValue;
  }

  const parsedLegacyEntries = AgentProviderRuntimeSettingsMapSchema.safeParse(legacyEntries);
  if (!parsedLegacyEntries.success) {
    return value;
  }

  return {
    ...normalizedEntries,
    ...migrateProviderSettings(parsedLegacyEntries.data, [...BUILTIN_PROVIDER_IDS]),
  };
}

/**
 * How aggressively the daemon keeps provider CLIs current. Checking is cheap and
 * on by default; installing on the user's behalf is opt-in.
 */
export const ProviderUpdatesConfigSchema = z
  .object({
    // Poll for newer provider releases in the background.
    checkEnabled: z.boolean().optional(),
    // Install newer releases automatically when a check finds one.
    autoUpdate: z.boolean().optional(),
    // Minimum gap between background checks.
    checkIntervalMinutes: z.number().int().positive().max(10_080).optional(),
    // Providers excluded from checking and auto-update, by provider id.
    ignoredProviders: z.array(z.string()).optional(),
  })
  .strict();

export type ProviderUpdatesConfig = z.infer<typeof ProviderUpdatesConfigSchema>;

export const PersistedConfigSchema = z
  .object({
    $schema: z.string().optional(),

    // v1 schema marker
    version: z.literal(1).optional(),

    // v1 config layout
    daemon: z
      .object({
        listen: z.string().optional(),
        hostnames: z.union([z.literal(true), z.array(z.string())]).optional(),
        allowedHosts: z.union([z.literal(true), z.array(z.string())]).optional(),
        // Whether the brand's pairing hostname is accepted as a `Host` without
        // being listed in `hostnames`. Useful when that name is reverse-proxied
        // here; an owner who does not proxy it can turn it off.
        allowPairingHostname: z.boolean().optional(),
        // Read by the Rust daemon only (`frogg-daemond`, standalone.rs): `true` always starts
        // the Node worker behind it. The rollback switch from a daemon with no worker.
        legacyWorker: z.boolean().optional(),
        // Where workspace dev servers bind. Defaults to loopback (from
        // brand.json `daemon.workspaceServicesBind`); reach them from another
        // device through the daemon's authenticated service proxy.
        workspaceServices: z
          .object({
            bindHost: z.string().trim().min(1).optional(),
          })
          .strict()
          .optional(),
        trustedProxies: z.union([z.literal(true), z.array(z.string())]).optional(),
        mcp: z
          .object({
            enabled: z.boolean().optional(),
            injectIntoAgents: z.boolean().optional(),
          })
          .passthrough()
          .optional(),
        browserTools: z
          .object({
            enabled: z.boolean().optional(),
          })
          .passthrough()
          .optional(),
        git: z
          .object({
            maxProcessesPerSecond: z.number().int().positive().optional(),
            maxProcessConcurrency: z.number().int().positive().optional(),
          })
          .strict()
          .optional(),
        autoArchiveAfterMerge: z.boolean().optional(),
        /** Archive not-running agents idle longer than this many days. 0 or unset is off. */
        autoArchiveIdleAgentsAfterDays: z.number().int().min(0).max(3650).optional(),
        /** Rust daemon: close an idle agent's provider process after this many minutes. 0 is off. */
        agentProcessIdleUnloadMinutes: z.number().min(0).optional(),
        /** Rust daemon: warn clients when more provider processes than this are live. 0 is off. */
        agentProcessWarnThreshold: z.number().int().min(0).optional(),
        worktreeRetentionDays: z.number().int().min(0).max(3650).optional(),
        /** Rust daemon: remove a worktree's Cargo output after this many idle days. 0 is off. */
        buildOutputRetentionDays: z.number().min(0).max(3650).optional(),
        autoResumeOnUsageLimit: z.boolean().optional(),
        /** Archive writes the chat out, bundles the session and removes a safe checkout. On unless false. */
        archiveCleanup: z.boolean().optional(),
        /** Opt-in usage statistics from this daemon to the brand's collector. Off unless set. */
        usageStats: z.boolean().optional(),
        // COMPAT(cleanCutSettings): the v1.6.2 switch, superseded by `cleanCut.auto`
        // in v1.6.5. `false` still turns off both automatic triggers while
        // `cleanCut.auto` leaves them unset. Remove after 2027-09-27.
        autoCleanCutOnColdCache: z.boolean().optional(),
        cleanCut: z
          .object({
            auto: z
              .object({
                usageLimit: z.boolean().optional(),
                daemonRestart: z.boolean().optional(),
              })
              .strict()
              .optional(),
            idleThresholdMinutes: CleanCutProviderSettingsSchema.shape.idleThresholdMinutes,
            summaryModel: CleanCutSummaryModelSchema.optional(),
            providers: z.record(z.string(), CleanCutProviderSettingsSchema).optional(),
          })
          .optional(),
        hostSettings: z
          .object({
            hiddenSections: z.array(HostSettingsSectionSchema).optional(),
          })
          .strict()
          .optional(),
        // COMPAT(storageAlerts): added in v1.6.11. Thresholds for the
        // growing-storage alert; absent means the defaults below.
        storage: z
          .object({
            alerts: MutableStorageAlertsConfigSchema.partial().optional(),
          })
          .strict()
          .optional(),
        /** Rust daemon: what agents and worktree setups may take of the host. */
        resources: MutableResourcesConfigSchema.partial().optional(),
        autoUpdate: z
          .object({
            enabled: z.boolean().optional(),
            channel: z.enum(["stable", "beta"]).optional(),
            checkIntervalHours: z.number().positive().optional(),
            quietHours: z
              .tuple([z.number().int().min(0).max(23), z.number().int().min(0).max(23)])
              .nullable()
              .optional(),
          })
          .strict()
          .optional(),
        enableTerminalAgentHooks: z.boolean().optional(),
        appendSystemPrompt: z.string().optional(),
        terminalProfiles: z.array(TerminalProfileSchema).optional(),
        cors: z
          .object({
            allowedOrigins: z.array(z.string()).optional(),
          })
          .strict()
          .optional(),
        relay: z
          .object({
            enabled: z.boolean().optional(),
            endpoint: z.string().optional(),
            publicEndpoint: z.string().optional(),
            useTls: z.boolean().optional(),
            publicUseTls: z.boolean().optional(),
          })
          .strict()
          .optional(),
        serviceProxy: z
          .object({
            // COMPAT(serviceProxyEnabled): added 2026-06-02, remove after 2026-12-02.
            // Parsed only to suppress optional public/listen layers for old configs;
            // localhost service proxying remains always enabled.
            enabled: z.boolean().optional(),
            listen: z.string().optional(),
            publicBaseUrl: z.url().optional(),
          })
          .strict()
          .optional(),
        auth: DaemonAuthSchema.optional(),
        security: z
          .object({
            // Warning finding ids the owner marked as intended, so they raise no dot.
            acknowledgedFindings: z.array(z.string().min(1)).optional(),
          })
          .strict()
          .optional(),
      })
      .strict()
      .transform(({ allowedHosts, ...daemon }) => {
        const hostnames = daemon.hostnames ?? allowedHosts;
        return hostnames === undefined ? daemon : { ...daemon, hostnames };
      })
      .optional(),

    app: z
      .object({
        // Where pairing links point. `baseUrl` is the pre-rename name and still
        // works; `pairingBaseUrl` wins when both are set.
        baseUrl: z.string().optional(),
        pairingBaseUrl: z.string().optional(),
      })
      .strict()
      .optional(),

    providers: ProvidersSchema.optional(),
    providerAccounts: ProviderAccountsConfigSchema.optional(),
    providerUpdates: ProviderUpdatesConfigSchema.optional(),
    worktrees: WorktreesConfigSchema.optional(),
    agents: z
      .object({
        providers: z.preprocess(normalizeAgentProviders, ProviderOverridesSchema).optional(),
        catalogRefreshTimeoutMs: z.number().int().positive().max(2_147_483_647).optional(),
        metadataGeneration: AgentMetadataGenerationSchema.optional(),
      })
      .strict()
      .optional(),
    features: z
      .object({
        // Umbrella switch for dictation + voice mode; `false` turns both off.
        voice: z
          .object({
            enabled: z.boolean().optional(),
            // Spoken agent alerts; defaults to the umbrella value.
            notifications: z.object({ enabled: z.boolean().optional() }).strict().optional(),
          })
          .strict()
          .optional(),
        dictation: FeatureDictationSchema.optional(),
        voiceMode: FeatureVoiceModeSchema.optional(),
        companion: FeatureCompanionSchema.optional(),
        webUi: FeatureWebUiSchema.optional(),
      })
      .strict()
      .optional(),

    log: LogConfigSchema.optional(),
  })
  .strict();

type PersistedConfigSchemaOutput = z.infer<typeof PersistedConfigSchema>;

export type PersistedConfig = Omit<PersistedConfigSchemaOutput, "agents"> & {
  agents?: Omit<NonNullable<PersistedConfigSchemaOutput["agents"]>, "providers"> & {
    providers?: AgentProviderRuntimeSettingsMap;
  };
};

const CONFIG_FILENAME = "config.json";
const DEFAULT_PERSISTED_CONFIG = PersistedConfigSchema.parse({
  version: 1,
  daemon: {
    // No `listen` here on purpose: a hardcoded default would pin every fresh
    // install to every interface and make `brand.json` `daemon.bind` inert.
    // The listen address is resolved from the brand unless the owner sets one.
    mcp: { enabled: true, injectIntoAgents: false },
    browserTools: { enabled: false },
    git: DEFAULT_GIT_PROCESS_POLICY,
    autoArchiveAfterMerge: false,
    autoResumeOnUsageLimit: true,
    archiveCleanup: true,
    cleanCut: { auto: { usageLimit: true, daemonRestart: true } },
    // The brand decides which host settings sections a fresh install offers;
    // the admin of this host owns the value from here on.
    hostSettings: { hiddenSections: brand.hostSettings.hiddenSections },
    storage: { alerts: DEFAULT_STORAGE_ALERTS },
    enableTerminalAgentHooks: false,
    appendSystemPrompt: "",
    autoUpdate: {
      enabled: false,
      channel: "stable",
      checkIntervalHours: 24,
      quietHours: null,
    },
    cors: {
      allowedOrigins: brand.services.allowedOrigins,
    },
    relay: {
      enabled: false,
    },
  },
  app: {
    pairingBaseUrl: brand.services.pairingUrl ?? "",
  },
  log: { level: "info", format: "json" },
}) as PersistedConfig;

interface LoggerLike {
  child(bindings: Record<string, unknown>): LoggerLike;
  info(...args: unknown[]): void;
}

function getConfigPath(froggHome: string): string {
  return path.join(froggHome, CONFIG_FILENAME);
}

function getLogger(logger: LoggerLike | undefined): LoggerLike | undefined {
  return logger?.child({ module: "config" });
}

const PASEO_APP_ORIGIN = "https://app.paseo.sh";

// Paseo-era releases seeded config.json with Paseo's hosted app as a CORS origin
// and app base URL. Neither was an owner preference, so both are dropped on load.
function stripPaseoDefaults(root: Record<string, unknown>): void {
  const daemon = root.daemon;
  if (daemon && typeof daemon === "object" && !Array.isArray(daemon)) {
    const cors = (daemon as Record<string, unknown>).cors;
    if (cors && typeof cors === "object" && !Array.isArray(cors)) {
      const origins = (cors as Record<string, unknown>).allowedOrigins;
      if (Array.isArray(origins) && origins.includes(PASEO_APP_ORIGIN)) {
        const nextCors: Record<string, unknown> = {
          ...(cors as Record<string, unknown>),
          allowedOrigins: origins.filter((origin) => origin !== PASEO_APP_ORIGIN),
        };
        if ((nextCors.allowedOrigins as unknown[]).length === 0) delete nextCors.allowedOrigins;
        const nextDaemon: Record<string, unknown> = {
          ...(daemon as Record<string, unknown>),
        };
        if (Object.keys(nextCors).length > 0) nextDaemon.cors = nextCors;
        else delete nextDaemon.cors;
        root.daemon = nextDaemon;
      }
    }
  }

  const app = root.app;
  if (app && typeof app === "object" && !Array.isArray(app)) {
    const appRecord = app as Record<string, unknown>;
    if (
      typeof appRecord.baseUrl === "string" &&
      appRecord.baseUrl.trim().replace(/\/+$/, "") === PASEO_APP_ORIGIN
    ) {
      const nextApp = { ...appRecord };
      delete nextApp.baseUrl;
      if (Object.keys(nextApp).length > 0) root.app = nextApp;
      else delete root.app;
    }
  }
}

// Removed config fields are stripped before parsing so the strict schema does not
// reject a config written by an older release. The stripped values are discarded,
// not migrated — there is no back-compat for the removed `providers.openai.voice`
// block (use `providers.openai.stt` / `providers.openai.tts`).
function stripRemovedConfigFields(parsed: unknown): unknown {
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return parsed;
  }

  const root = { ...(parsed as Record<string, unknown>) };
  stripPaseoDefaults(root);
  // Plugin support was removed; drop the keys older daemons wrote.
  delete root.pluginsEnabled;
  delete root.plugins;
  // Frogg agent profiles were removed in favour of the providers' own agents.
  const daemon = root.daemon;
  if (daemon && typeof daemon === "object" && !Array.isArray(daemon)) {
    const daemonRecord = { ...(daemon as Record<string, unknown>) };
    delete daemonRecord.agentProfiles;
    root.daemon = daemonRecord;
  }
  // COMPAT(skillsRemoved): the daemon no longer installs skills. Remove after 2027-09-24.
  const agents = root.agents;
  if (agents && typeof agents === "object" && !Array.isArray(agents)) {
    const agentsRecord = { ...(agents as Record<string, unknown>) };
    delete agentsRecord.skills;
    root.agents = agentsRecord;
  }
  const providers = root.providers;
  if (!providers || typeof providers !== "object" || Array.isArray(providers)) {
    return root;
  }

  const providersRecord = { ...(providers as Record<string, unknown>) };

  const local = providersRecord.local;
  if (local && typeof local === "object" && !Array.isArray(local)) {
    const localRecord = { ...(local as Record<string, unknown>) };
    delete localRecord.autoDownload;
    providersRecord.local = localRecord;
  }

  const openai = providersRecord.openai;
  if (openai && typeof openai === "object" && !Array.isArray(openai)) {
    const openaiRecord = { ...(openai as Record<string, unknown>) };
    // COMPAT(openaiVoiceConfig): added 2026-06-30, remove after 2026-12-30.
    // Drop a `providers.openai.voice` block left by an older release so the strict
    // schema doesn't reject it. The value is discarded, not migrated — there is no
    // back-compat; configure `providers.openai.stt` / `providers.openai.tts` instead.
    delete openaiRecord.voice;
    providersRecord.openai = openaiRecord;
  }

  root.providers = providersRecord;
  return root;
}

export function loadPersistedConfig(froggHome: string, logger?: LoggerLike): PersistedConfig {
  const log = getLogger(logger);
  const configPath = getConfigPath(froggHome);

  if (!existsSync(configPath)) {
    try {
      writePrivateFileAtomicSync(
        configPath,
        JSON.stringify(DEFAULT_PERSISTED_CONFIG, null, 2) + "\n",
      );
      log?.info(`Initialized config file at ${configPath}`);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      throw new Error(`[Config] Failed to initialize ${configPath}: ${message}`, { cause: err });
    }
  }

  let raw: string;
  try {
    ensurePrivateFile(configPath);
    raw = readFileSync(configPath, "utf-8");
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new Error(`[Config] Failed to read ${configPath}: ${message}`, {
      cause: err,
    });
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new Error(`[Config] Invalid JSON in ${configPath}: ${message}`, {
      cause: err,
    });
  }

  const migrated = stripRemovedConfigFields(parsed);
  const result = PersistedConfigSchema.safeParse(migrated);
  if (!result.success) {
    const issues = result.error.issues
      .map((i) => `  - ${i.path.join(".")}: ${i.message}`)
      .join("\n");
    throw new Error(`[Config] Invalid config in ${configPath}:\n${issues}`);
  }

  log?.info(`Loaded from ${configPath}`);
  return result.data as PersistedConfig;
}

export function savePersistedConfig(
  froggHome: string,
  config: PersistedConfig,
  logger?: LoggerLike,
): void {
  const log = getLogger(logger);
  const configPath = getConfigPath(froggHome);

  const result = PersistedConfigSchema.safeParse(config);
  if (!result.success) {
    const issues = result.error.issues
      .map((i) => `  - ${i.path.join(".")}: ${i.message}`)
      .join("\n");
    throw new Error(`[Config] Invalid config to save:\n${issues}`);
  }

  try {
    writePrivateFileAtomicSync(configPath, JSON.stringify(result.data, null, 2) + "\n");
    log?.info(`Saved to ${configPath}`);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    throw new Error(`[Config] Failed to write ${configPath}: ${message}`, {
      cause: err,
    });
  }
}

/** Explicit formatting keeps ordinary reads free of writes and preserves legacy values. */
export function formatPersistedConfig(froggHome: string): string {
  const configPath = getConfigPath(froggHome);
  loadPersistedConfig(froggHome);
  const raw = readFileSync(configPath, "utf-8");
  const parsed: unknown = JSON.parse(raw);
  const result = PersistedConfigSchema.safeParse(stripRemovedConfigFields(parsed));
  if (!result.success) throw new Error(`[Config] Invalid config in ${configPath}`);
  const formatted = JSON.stringify(parsed, null, 2) + "\n";
  if (raw !== formatted) writePrivateFileAtomicSync(configPath, formatted);
  return configPath;
}
