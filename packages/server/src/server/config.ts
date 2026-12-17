import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { resolveFroggNodeEnv } from "./frogg-env.js";
import { z } from "zod";

import { expandTilde } from "../utils/path.js";

import type { FroggDaemonConfig } from "./bootstrap.js";
import type { ClaimScope } from "./device-access-routes.js";
import {
  loadPersistedConfig,
  LogFormatSchema,
  LogLevelSchema,
  type PersistedConfig,
} from "./persisted-config.js";
import type { AgentProvider } from "./agent/agent-sdk-types.js";
import type {
  AgentProviderRuntimeSettingsMap,
  ProviderOverride,
} from "./agent/provider-launch-config.js";
import { ProviderOverrideSchema } from "./agent/provider-launch-config.js";
import { AgentProviderSchema } from "@frogg/protocol/provider-manifest";
import type { MutableCleanCutConfig, MutableStorageAlertsConfig } from "@frogg/protocol/messages";
import { DEFAULT_STORAGE_ALERTS } from "@frogg/protocol/messages";
import { hashDaemonPassword } from "./auth.js";
import { resolveSpeechConfig } from "./speech/speech-config-resolver.js";
import type { RequestedSpeechProviders } from "./speech/speech-types.js";
import {
  DEFAULT_ALLOW_PAIRING_HOSTNAME,
  mergeHostnames,
  parseHostnamesEnv,
  type HostnamesConfig,
} from "./hostnames.js";
import { resolveGitProcessPolicy } from "../utils/git-process-scheduler.js";
import type { DaemonAutoUpdateConfig } from "@frogg/protocol/messages";

const DEFAULT_PORT = brand.daemonPort;
const DEFAULT_APP_BASE_URL = brand.services.pairingUrl ?? "";
/**
 * Bases written into config.json by earlier releases as *their* default. A home
 * carrying one of these is not expressing a preference, so the current default
 * wins; anything else the owner typed is honoured.
 */
const SUPERSEDED_APP_BASE_URLS = new Set(["https://frogg.app/pair"]);

export function resolvePairingBaseUrl(app: {
  pairingBaseUrl?: string;
  baseUrl?: string;
}): string | undefined {
  for (const candidate of [app.pairingBaseUrl, app.baseUrl]) {
    const trimmed = candidate?.trim().replace(/\/+$/, "");
    if (trimmed && (!brand.legacyFrogg || !SUPERSEDED_APP_BASE_URLS.has(trimmed))) return trimmed;
  }
  return undefined;
}

function resolvePersistedPairingBaseUrl(persisted: PersistedConfig): string | undefined {
  return resolvePairingBaseUrl(persisted.app ?? {});
}
const DEFAULT_TRUSTED_PROXIES = ["loopback"];

interface ResolveBundledWebUiDistDirInput {
  moduleUrl?: string | URL;
  resourcesPath?: string;
}

export function resolveBundledWebUiDistDir(input: ResolveBundledWebUiDistDirInput = {}): string {
  const moduleUrl = input.moduleUrl ?? import.meta.url;
  const moduleDir = path.dirname(fileURLToPath(moduleUrl));

  if (path.basename(moduleDir) === "server" && path.basename(path.dirname(moduleDir)) === "src") {
    return path.resolve(moduleDir, "..", "..", "dist", "server", "web-ui");
  }

  if (
    path.basename(moduleDir) === "server" &&
    path.basename(path.dirname(moduleDir)) === "server" &&
    path.basename(path.dirname(path.dirname(moduleDir))) === "dist"
  ) {
    const appDistDir = input.resourcesPath ? path.join(input.resourcesPath, "app-dist") : null;

    if (appDistDir && existsSync(appDistDir)) {
      return appDistDir;
    }

    return path.resolve(moduleDir, "..", "web-ui");
  }

  return path.resolve(moduleDir, "web-ui");
}

const processResourcesPath = "resourcesPath" in process ? process.resourcesPath : undefined;
const BUNDLED_WEB_UI_DIST_DIR = resolveBundledWebUiDistDir({
  resourcesPath: typeof processResourcesPath === "string" ? processResourcesPath : undefined,
});

function parseBooleanEnv(value: string | undefined): boolean | undefined {
  if (value === undefined) {
    return undefined;
  }

  const normalized = value.trim().toLowerCase();
  if (["1", "true", "yes", "on"].includes(normalized)) {
    return true;
  }
  if (["0", "false", "no", "off"].includes(normalized)) {
    return false;
  }

  return undefined;
}

function normalizeLogEnv(value: string | undefined): string | undefined {
  if (value === undefined) {
    return undefined;
  }

  return value.trim().toLowerCase();
}

function resolveGitProcessConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): NonNullable<FroggDaemonConfig["git"]> {
  return resolveGitProcessPolicy({
    env,
    persisted: persisted.daemon?.git,
  });
}

export type CliConfigOverrides = Partial<{
  listen: string;
  relayEnabled: boolean;
  relayUseTls: boolean;
  mcpEnabled: boolean;
  mcpInjectIntoAgents: boolean;
  webUiEnabled: boolean;
  hostnames: HostnamesConfig;
}>;

type TrustedProxiesConfig = true | string[];

function resolveLogConfigFromEnv(
  env: NodeJS.ProcessEnv,
  persisted: PersistedConfig,
): PersistedConfig["log"] {
  const level = parseLogLevelEnv(env.FROGG_LOG_LEVEL ?? env.FROGG_LOG);
  const format = parseLogFormatEnv(env.FROGG_LOG_FORMAT);
  const console = resolveConsoleLogConfigFromEnv(env, persisted.log?.console);
  const file = resolveFileLogConfigFromEnv(env, persisted.log?.file);

  if (level === undefined && format === undefined && !console && !file) {
    return persisted.log;
  }

  return {
    ...persisted.log,
    ...(level !== undefined ? { level } : {}),
    ...(format !== undefined ? { format } : {}),
    ...(console ? { console } : {}),
    ...(file ? { file } : {}),
  };
}

function resolveConsoleLogConfigFromEnv(
  env: NodeJS.ProcessEnv,
  persisted: NonNullable<PersistedConfig["log"]>["console"],
): NonNullable<PersistedConfig["log"]>["console"] {
  const level = parseLogLevelEnv(env.FROGG_LOG_CONSOLE_LEVEL);
  const format = parseLogFormatEnv(env.FROGG_LOG_CONSOLE_FORMAT);
  if (level === undefined && format === undefined) return undefined;
  return {
    ...persisted,
    ...(level !== undefined ? { level } : {}),
    ...(format !== undefined ? { format } : {}),
  };
}

function resolveFileLogConfigFromEnv(
  env: NodeJS.ProcessEnv,
  persisted: NonNullable<PersistedConfig["log"]>["file"],
): NonNullable<PersistedConfig["log"]>["file"] {
  const level = parseLogLevelEnv(env.FROGG_LOG_FILE_LEVEL);
  const filePath = nonEmptyEnv(env.FROGG_LOG_FILE_PATH);
  const maxSize = nonEmptyEnv(env.FROGG_LOG_FILE_ROTATE_SIZE);
  const maxFiles = parsePositiveIntegerEnv(env.FROGG_LOG_FILE_ROTATE_COUNT);
  const hasRotateOverride = maxSize !== undefined || maxFiles !== undefined;
  if (level === undefined && filePath === undefined && !hasRotateOverride) return undefined;
  return {
    ...persisted,
    ...(level !== undefined ? { level } : {}),
    ...(filePath !== undefined ? { path: filePath } : {}),
    ...(hasRotateOverride
      ? {
          rotate: {
            ...persisted?.rotate,
            ...(maxSize !== undefined ? { maxSize } : {}),
            ...(maxFiles !== undefined ? { maxFiles } : {}),
          },
        }
      : {}),
  };
}

function parseLogLevelEnv(value: string | undefined): z.infer<typeof LogLevelSchema> | undefined {
  const parsed = LogLevelSchema.safeParse(normalizeLogEnv(value));
  return parsed.success ? parsed.data : undefined;
}

function parseLogFormatEnv(value: string | undefined): z.infer<typeof LogFormatSchema> | undefined {
  const parsed = LogFormatSchema.safeParse(normalizeLogEnv(value));
  return parsed.success ? parsed.data : undefined;
}

function nonEmptyEnv(value: string | undefined): string | undefined {
  const trimmed = value?.trim();
  return trimmed ? trimmed : undefined;
}

function parsePositiveIntegerEnv(value: string | undefined): number | undefined {
  const parsed = Number(value);
  return Number.isInteger(parsed) && parsed > 0 ? parsed : undefined;
}

const OptionalVoiceLlmProviderSchema = z
  .union([z.string(), z.null(), z.undefined()])
  .transform((value): string | null =>
    typeof value === "string" ? value.trim().toLowerCase() : null,
  )
  .pipe(z.union([AgentProviderSchema, z.null()]));

function parseOptionalVoiceLlmProvider(value: unknown): AgentProvider | null {
  const parsed = OptionalVoiceLlmProviderSchema.safeParse(value);
  return parsed.success ? parsed.data : null;
}

function extractProviderOverrides(
  providers: Record<string, unknown> | undefined,
): Record<string, ProviderOverride> | undefined {
  if (!providers) {
    return undefined;
  }

  const providerOverrides = Object.entries(providers).flatMap(([providerId, provider]) => {
    const parsed = ProviderOverrideSchema.safeParse(provider);
    return parsed.success ? [[providerId, parsed.data] as const] : [];
  });

  return providerOverrides.length > 0 ? Object.fromEntries(providerOverrides) : undefined;
}

/** Param key written by the removed upstream Claude multi-account provider mechanism. */
const LEGACY_CLAUDE_ACCOUNT_PARAM = "claudeAccount";

/**
 * Provider entries left behind by the removed upstream Claude multi-account mechanism.
 *
 * Those entries still parse (provider `params` is an opaque record), so they never fail
 * config load; they simply no longer do anything. Report them so the daemon can point the
 * operator at the provider accounts feature that replaced them.
 */
export function findLegacyAccountProviderIds(
  providerOverrides: Record<string, ProviderOverride> | undefined,
): string[] {
  if (!providerOverrides) return [];
  return Object.entries(providerOverrides)
    .filter(([, provider]) => provider.params?.[LEGACY_CLAUDE_ACCOUNT_PARAM] !== undefined)
    .map(([providerId]) => providerId)
    .sort();
}

function extractAgentProviderSettings(
  providerOverrides: Record<string, ProviderOverride> | undefined,
): AgentProviderRuntimeSettingsMap | undefined {
  if (!providerOverrides) {
    return undefined;
  }

  const runtimeSettings = Object.entries(providerOverrides).flatMap(([providerId, provider]) => {
    const parsedProviderId = AgentProviderSchema.safeParse(providerId);
    if (!parsedProviderId.success || (!provider.command && !provider.env)) {
      return [];
    }

    return [
      [
        parsedProviderId.data,
        {
          command: provider.command
            ? {
                mode: "replace" as const,
                argv: provider.command,
              }
            : undefined,
          env: provider.env,
        },
      ] as const,
    ];
  });

  return runtimeSettings.length > 0
    ? (Object.fromEntries(runtimeSettings) as AgentProviderRuntimeSettingsMap)
    : undefined;
}

interface ResolveRelayInput {
  env: NodeJS.ProcessEnv;
  persisted: PersistedConfig;
  cliRelayEnabled: boolean | undefined;
  cliRelayUseTls: boolean | undefined;
  enabledFallback: boolean;
}

interface ResolvedRelay {
  enabled: boolean;
  enabledMutable: boolean;
  endpointMutable: boolean;
  endpoint: string;
  publicEndpoint: string;
  useTls: boolean;
  publicUseTls: boolean;
}

interface ResolvedServiceProxy {
  publicBaseUrl: string | null;
  standaloneListen: string | null;
}

function resolveTlsFromEnv(
  envValue: string | undefined,
  persistedValue: boolean | undefined,
  fallback: boolean,
): boolean {
  if (envValue !== undefined) {
    return parseBooleanEnv(envValue) ?? false;
  }
  return persistedValue ?? fallback;
}

/**
 * TLS is on unless the owner explicitly turns it off. A relay endpoint is
 * always one the owner configured, and a public relay without TLS is the
 * exception (local test relays), so plaintext has to be asked for.
 */
const DEFAULT_RELAY_USE_TLS = true;

/** Env/CLI endpoint or TLS overrides own the endpoint for this launch. */
function isRelayEndpointMutable(input: ResolveRelayInput): boolean {
  return (
    input.env.FROGG_RELAY_ENDPOINT === undefined &&
    input.cliRelayUseTls === undefined &&
    input.env.FROGG_RELAY_USE_TLS === undefined
  );
}

function resolveRelayConfig(input: ResolveRelayInput): ResolvedRelay {
  const environmentEnabled = parseBooleanEnv(input.env.FROGG_RELAY_ENABLED);
  // COMPAT(relayOptInDefault): daemons whose startup config omitted this field
  // retain relay-on removal semantics until 2027-01-31. Modern homes use false.
  const enabled =
    input.cliRelayEnabled ??
    environmentEnabled ??
    input.persisted.daemon?.relay?.enabled ??
    input.enabledFallback;
  // No default endpoint: relay only runs against an endpoint the owner configured.
  // Enabled without an endpoint is valid; the relay runtime stays inactive.
  const endpoint = (
    input.env.FROGG_RELAY_ENDPOINT ??
    input.persisted.daemon?.relay?.endpoint ??
    ""
  ).trim();
  const publicEndpoint =
    input.env.FROGG_RELAY_PUBLIC_ENDPOINT ??
    input.persisted.daemon?.relay?.publicEndpoint ??
    endpoint;
  const useTls =
    input.cliRelayUseTls ??
    resolveTlsFromEnv(
      input.env.FROGG_RELAY_USE_TLS,
      input.persisted.daemon?.relay?.useTls,
      DEFAULT_RELAY_USE_TLS,
    );
  const publicUseTls = resolveTlsFromEnv(
    input.env.FROGG_RELAY_PUBLIC_USE_TLS,
    input.persisted.daemon?.relay?.publicUseTls,
    useTls,
  );
  return {
    enabled,
    enabledMutable: input.cliRelayEnabled === undefined && environmentEnabled === undefined,
    endpointMutable: isRelayEndpointMutable(input),
    endpoint,
    publicEndpoint,
    useTls,
    publicUseTls,
  };
}

interface ResolvedVoiceLlm {
  provider: AgentProvider | null;
  providerExplicit: boolean;
  model: string | null;
}

function resolveServiceProxyPublicBaseUrl(value: string | null): string | null {
  if (value === null) {
    return null;
  }
  try {
    return new URL(value).toString().replace(/\/$/, "");
  } catch {
    throw new Error(`Invalid FROGG_SERVICE_PROXY_PUBLIC_BASE_URL: ${value}`);
  }
}

function resolveServiceProxyConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): ResolvedServiceProxy {
  const enabledShim =
    parseBooleanEnv(env.FROGG_SERVICE_PROXY_ENABLED) ?? persisted.daemon?.serviceProxy?.enabled;
  // COMPAT(serviceProxyEnabled): added 2026-06-02, remove after 2026-12-02.
  // `enabled=false` used to disable the separate service proxy listener. Localhost
  // service proxying is now always enabled; this only suppresses optional layers.
  const optionalLayersEnabled = enabledShim !== false;
  const publicBaseUrl = optionalLayersEnabled
    ? resolveServiceProxyPublicBaseUrl(
        env.FROGG_SERVICE_PROXY_PUBLIC_BASE_URL ??
          persisted.daemon?.serviceProxy?.publicBaseUrl ??
          null,
      )
    : null;
  const standaloneListen = optionalLayersEnabled
    ? (env.FROGG_SERVICE_PROXY_LISTEN ?? persisted.daemon?.serviceProxy?.listen ?? null)
    : null;

  return { publicBaseUrl, standaloneListen };
}

interface ResolvedWebUi {
  enabled: boolean;
  /** `enabled` comes from an in-process CLI flag, so config.json cannot change it. */
  enabledPinned: boolean;
  distDir: string | null;
  host: string;
  port: number;
}

function resolveWebUiConfig(
  froggHome: string,
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
  persisted: ReturnType<typeof loadPersistedConfig>,
): ResolvedWebUi {
  // Installers and service units set FROGG_WEB_UI_ENABLED; it is only the default, so the
  // owner's choice from the app (config.json) holds across restarts.
  const enabled =
    cli?.webUiEnabled ??
    persisted.features?.webUi?.enabled ??
    parseBooleanEnv(env.FROGG_WEB_UI_ENABLED) ??
    false;
  const rawDistDir = env.FROGG_WEB_UI_DIST_DIR ?? persisted.features?.webUi?.distDir;
  const trimmedDistDir = rawDistDir?.trim();
  const distDir = trimmedDistDir
    ? path.resolve(path.isAbsolute(trimmedDistDir) ? trimmedDistDir : froggHome, trimmedDistDir)
    : BUNDLED_WEB_UI_DIST_DIR;
  return {
    enabled,
    enabledPinned: cli?.webUiEnabled !== undefined,
    distDir,
    host: env.FROGG_WEB_UI_HOST?.trim() || persisted.features?.webUi?.host || "127.0.0.1",
    port: Number(env.FROGG_WEB_UI_PORT) || persisted.features?.webUi?.port || brand.webPort,
  };
}

function resolveVoiceLlmConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): ResolvedVoiceLlm {
  const envVoiceLlmProvider = parseOptionalVoiceLlmProvider(env.FROGG_VOICE_LLM_PROVIDER);
  const persistedVoiceLlmProvider = parseOptionalVoiceLlmProvider(
    persisted.features?.voiceMode?.llm?.provider,
  );
  return {
    provider: envVoiceLlmProvider ?? persistedVoiceLlmProvider ?? null,
    providerExplicit: envVoiceLlmProvider !== null || persistedVoiceLlmProvider !== null,
    model: persisted.features?.voiceMode?.llm?.model ?? null,
  };
}

function resolveCorsAllowedOrigins(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): string[] {
  const envCorsOrigins = env.FROGG_CORS_ORIGINS
    ? env.FROGG_CORS_ORIGINS.split(",").map((s) => s.trim())
    : [];
  const persistedCorsOrigins = persisted.daemon?.cors?.allowedOrigins ?? [];
  return Array.from(
    new Set([...persistedCorsOrigins, ...envCorsOrigins].filter((s) => s.length > 0)),
  );
}

function parseTrustedProxiesEnv(value: string | undefined): TrustedProxiesConfig | undefined {
  const trimmed = value?.trim();
  if (!trimmed) {
    return undefined;
  }

  const normalized = trimmed.toLowerCase();
  if (["1", "true", "yes", "on"].includes(normalized)) {
    return true;
  }
  if (["0", "false", "no", "off"].includes(normalized)) {
    return [];
  }

  return trimmed
    .split(",")
    .map((proxy) => proxy.trim())
    .filter((proxy) => proxy.length > 0);
}

function resolveTrustLanConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): boolean {
  return (
    parseBooleanEnv(brandEnv(brand, env, "TRUST_LAN")) ??
    persisted.daemon?.auth?.trustLan ??
    // brand.json `daemon.trustLan`: on upstream, off for any other brand.
    brand.daemon.trustLan
  );
}

function resolveTrustedProxiesConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): TrustedProxiesConfig {
  return (
    parseTrustedProxiesEnv(env.FROGG_TRUSTED_PROXIES) ??
    persisted.daemon?.trustedProxies ??
    DEFAULT_TRUSTED_PROXIES
  );
}

/**
 * Whether the brand's pairing hostname is auto-allowed as a `Host`. It is only
 * useful to an owner who reverse-proxies that name here, so it is opt-outable:
 * `<BRAND>_ALLOW_PAIRING_HOSTNAME` wins, then `daemon.allowPairingHostname`.
 */
function resolveAllowPairingHostname(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): boolean {
  return (
    parseBooleanEnv(brandEnv(brand, env, "ALLOW_PAIRING_HOSTNAME")) ??
    persisted.daemon?.allowPairingHostname ??
    DEFAULT_ALLOW_PAIRING_HOSTNAME
  );
}

/**
 * Host workspace dev servers bind to. Loopback by default (from the brand's
 * `daemon.workspaceServicesBind`), so a dev server is not published onto the
 * network just because the daemon is: another device reaches it through the
 * daemon's authenticated service proxy. `daemon.workspaceServices.bindHost:
 * "0.0.0.0"` restores the wide bind.
 */
function resolveWorkspaceServicesBindHost(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): string {
  const configured =
    brandEnv(brand, env, "WORKSPACE_SERVICES_BIND_HOST") ??
    persisted.daemon?.workspaceServices?.bindHost;
  const trimmed = configured?.trim();
  return trimmed && trimmed.length > 0 ? trimmed : brand.daemon.workspaceServicesBindHost;
}

// `<BRAND>_LISTEN` (`FROGG_LISTEN` upstream) can be:
// - host:port (TCP)
// - /path/to/socket (Unix socket)
// - unix:///path/to/socket (Unix socket)
// With nothing set anywhere, the bind host comes from the brand
// (`brand.json` `daemon.bind`): every interface upstream, loopback for a
// locked-down brand. config.json never carries a default `daemon.listen`, so
// an entry there is always the owner's own choice and wins over the brand.
function resolveListenAddress(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
  persisted: ReturnType<typeof loadPersistedConfig>,
): string {
  return (
    cli?.listen ??
    brandEnv(brand, env, "LISTEN") ??
    persisted.daemon?.listen ??
    // The brand picks the fresh-install bind: upstream binds every interface,
    // a locked-down brand binds loopback only (brand.json daemon.bind).
    `${brand.daemon.bindHost}:${env.PORT ?? DEFAULT_PORT}`
  );
}

/**
 * Claim mode: the LAN is not trusted and the first client to claim the
 * unclaimed daemon becomes its owner. Off by default upstream; a brand can
 * default it on. `<BRAND>_CLAIM_MODE` wins, then config.json.
 */
function resolveClaimModeConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): boolean {
  return (
    parseBooleanEnv(brandEnv(brand, env, "CLAIM_MODE")) ??
    persisted.daemon?.auth?.claimMode ??
    brand.daemon.claimMode
  );
}

/**
 * Who may claim an unclaimed daemon in claim mode: `any` reachable client, or
 * only a `local` one (loopback, holding the daemon's local token).
 * `<BRAND>_CLAIM_SCOPE` wins, then config.json, then brand.json.
 */
function resolveClaimScopeConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): ClaimScope {
  const fromEnv = brandEnv(brand, env, "CLAIM_SCOPE")?.trim().toLowerCase();
  if (fromEnv === "any" || fromEnv === "local") return fromEnv;
  return persisted.daemon?.auth?.claimScope ?? brand.daemon.claimScope;
}

function resolveAuthConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): FroggDaemonConfig["auth"] {
  const envPassword = env.FROGG_PASSWORD?.trim();
  if (envPassword) {
    return { password: hashDaemonPassword(envPassword) };
  }
  return persisted.daemon?.auth?.password
    ? { password: persisted.daemon.auth.password }
    : undefined;
}

function resolveWorktreesRoot(
  froggHome: string,
  persisted: ReturnType<typeof loadPersistedConfig>,
): string | undefined {
  const configuredRoot = persisted.worktrees?.root?.trim();
  if (!configuredRoot) {
    return undefined;
  }

  const expandedRoot = expandTilde(configuredRoot);
  return path.isAbsolute(expandedRoot)
    ? path.resolve(expandedRoot)
    : path.resolve(froggHome, expandedRoot);
}

function resolveAppendSystemPrompt(persisted: ReturnType<typeof loadPersistedConfig>): string {
  return persisted.daemon?.appendSystemPrompt ?? "";
}

/** `daemon.autoUpdate` with `FROGG_AUTO_UPDATE` overriding `enabled`; off by default. */
export function resolveAutoUpdateConfig(
  env: NodeJS.ProcessEnv,
  persisted: ReturnType<typeof loadPersistedConfig>,
): DaemonAutoUpdateConfig {
  const persistedAutoUpdate = persisted.daemon?.autoUpdate;
  return {
    enabled: parseBooleanEnv(env.FROGG_AUTO_UPDATE) ?? persistedAutoUpdate?.enabled ?? false,
    channel: persistedAutoUpdate?.channel ?? "stable",
    checkIntervalHours: persistedAutoUpdate?.checkIntervalHours ?? 24,
    quietHours: persistedAutoUpdate?.quietHours ?? null,
  };
}

function resolveBrowserToolsEnabled(persisted: ReturnType<typeof loadPersistedConfig>): boolean {
  return persisted.daemon?.browserTools?.enabled ?? false;
}

/**
 * Both profile lists stay `undefined` when absent rather than defaulting to an
 * empty array: for terminal profiles that is what selects the built-in
 * defaults, so an empty array has to keep meaning "the user removed them all".
 */
function resolveProfileLists(persisted: ReturnType<typeof loadPersistedConfig>) {
  return {
    terminalProfiles: persisted.daemon?.terminalProfiles,
  };
}

/**
 * Host settings sections this daemon tells clients not to offer. The brand ships
 * the default; once written to config.json the host's own value wins, which is
 * how an admin re-enables a section without a new build.
 */
function resolveHostSettingsHiddenSections(persisted: ReturnType<typeof loadPersistedConfig>) {
  return persisted.daemon?.hostSettings?.hiddenSections ?? brand.hostSettings.hiddenSections;
}

/** On by default: a limit-hit session resumes unless the owner opts out. */
function resolveAutoResumeOnUsageLimit(persisted: ReturnType<typeof loadPersistedConfig>): boolean {
  return persisted.daemon?.autoResumeOnUsageLimit !== false;
}

/**
 * `daemon.cleanCut`, with both automatic triggers resolved. They are on by
 * default: a cut only happens once a conversation has sat idle past its
 * threshold, where a summary is the cheaper resume.
 */
export function resolveCleanCutSetting(
  persisted: ReturnType<typeof loadPersistedConfig>,
): MutableCleanCutConfig {
  const cleanCut = persisted.daemon?.cleanCut;
  // COMPAT(cleanCutSettings): `autoCleanCutOnColdCache: false` (v1.6.2) turns
  // off whichever trigger `cleanCut.auto` leaves unset. Remove after 2027-09-27.
  const legacyEnabled = persisted.daemon?.autoCleanCutOnColdCache !== false;
  return {
    auto: {
      usageLimit: cleanCut?.auto?.usageLimit ?? legacyEnabled,
      daemonRestart: cleanCut?.auto?.daemonRestart ?? legacyEnabled,
    },
    ...(cleanCut?.idleThresholdMinutes !== undefined
      ? { idleThresholdMinutes: cleanCut.idleThresholdMinutes }
      : {}),
    ...(cleanCut?.summaryModel ? { summaryModel: cleanCut.summaryModel } : {}),
    providers: cleanCut?.providers ?? {},
  };
}

/**
 * `daemon.storage.alerts`: when to warn that Frogg-owned storage is growing.
 * A partially written block keeps the defaults for the keys it omits, and a
 * critical threshold at or below the warning one is lifted above it so the two
 * levels stay distinct.
 */
export function resolveStorageAlertsSetting(
  persisted: ReturnType<typeof loadPersistedConfig>,
): MutableStorageAlertsConfig {
  const alerts = { ...DEFAULT_STORAGE_ALERTS, ...persisted.daemon?.storage?.alerts };
  return {
    ...alerts,
    criticalBytes: Math.max(alerts.criticalBytes, alerts.warnBytes),
  };
}

/** `features.companion.model`, surfaced as the mutable `companionModel`; null is the default. */
function resolveCompanionModelSetting(
  persisted: ReturnType<typeof loadPersistedConfig>,
): string | null {
  return persisted.features?.companion?.model ?? null;
}

function resolveStaticLoadConfigSettings(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
  persisted: ReturnType<typeof loadPersistedConfig>,
) {
  return {
    mcpEnabled: cli?.mcpEnabled ?? persisted.daemon?.mcp?.enabled ?? true,
    mcpInjectIntoAgents:
      cli?.mcpInjectIntoAgents ?? persisted.daemon?.mcp?.injectIntoAgents ?? false,
    browserToolsEnabled: resolveBrowserToolsEnabled(persisted),
    autoArchiveAfterMerge: persisted.daemon?.autoArchiveAfterMerge ?? false,
    autoArchiveIdleAgentsAfterDays: persisted.daemon?.autoArchiveIdleAgentsAfterDays ?? 0,
    worktreeRetentionDays: persisted.daemon?.worktreeRetentionDays,
    autoResumeOnUsageLimit: resolveAutoResumeOnUsageLimit(persisted),
    archiveCleanup: persisted.daemon?.archiveCleanup !== false,
    usageStats: persisted.daemon?.usageStats === true,
    cleanCut: resolveCleanCutSetting(persisted),
    companionModel: resolveCompanionModelSetting(persisted),
    hostSettingsHiddenSections: resolveHostSettingsHiddenSections(persisted),
    storageAlerts: resolveStorageAlertsSetting(persisted),
    autoUpdate: resolveAutoUpdateConfig(env, persisted),
    appendSystemPrompt: resolveAppendSystemPrompt(persisted),
    ...resolveProfileLists(persisted),
    hostnames: mergeHostnames([
      persisted.daemon?.hostnames,
      parseHostnamesEnv(env.FROGG_HOSTNAMES ?? env.FROGG_ALLOWED_HOSTS),
      cli?.hostnames,
    ]),
    allowPairingHostname: resolveAllowPairingHostname(env, persisted),
    workspaceServicesBindHost: resolveWorkspaceServicesBindHost(env, persisted),
    trustedProxies: resolveTrustedProxiesConfig(env, persisted),
    trustLan: resolveTrustLanConfig(env, persisted),
    claimMode: resolveClaimModeConfig(env, persisted),
    claimScope: resolveClaimScopeConfig(env, persisted),
    appBaseUrl:
      brandEnv(brand, env, "PAIRING_BASE_URL") ??
      env.FROGG_APP_BASE_URL ??
      resolvePersistedPairingBaseUrl(persisted) ??
      DEFAULT_APP_BASE_URL,
  };
}

interface ResolveConfigFromPersistedOptions {
  env?: NodeJS.ProcessEnv;
  cli?: CliConfigOverrides;
  relayEnabledFallback?: boolean;
}

export function resolveConfigFromPersisted(
  froggHome: string,
  persisted: PersistedConfig,
  options?: ResolveConfigFromPersistedOptions,
): FroggDaemonConfig {
  const resolvedOptions = options ?? {};
  const env = resolvedOptions.env ?? process.env;
  const cli = resolvedOptions.cli;
  const relayEnabledFallback = resolvedOptions.relayEnabledFallback ?? false;

  const listen = resolveListenAddress(env, cli, persisted);
  // Set only by the Rust front (`apps/daemon-rs --supervise`), which binds the public address.
  const publicListen = brandEnv(brand, env, "PUBLIC_LISTEN")?.trim() || undefined;
  const {
    mcpEnabled,
    mcpInjectIntoAgents,
    browserToolsEnabled,
    autoArchiveAfterMerge,
    autoArchiveIdleAgentsAfterDays,
    worktreeRetentionDays,
    autoResumeOnUsageLimit,
    archiveCleanup,
    usageStats,
    cleanCut,
    companionModel,
    hostSettingsHiddenSections,
    storageAlerts,
    autoUpdate,
    appendSystemPrompt,
    terminalProfiles,
    hostnames,
    allowPairingHostname,
    workspaceServicesBindHost,
    trustedProxies,
    trustLan,
    claimMode,
    claimScope,
    appBaseUrl,
  } = resolveStaticLoadConfigSettings(env, cli, persisted);

  const relay = resolveRelayConfig({
    env,
    persisted,
    cliRelayEnabled: cli?.relayEnabled,
    cliRelayUseTls: cli?.relayUseTls,
    enabledFallback: relayEnabledFallback,
  });
  const serviceProxy = resolveServiceProxyConfig(env, persisted);
  const webUi = resolveWebUiConfig(froggHome, env, cli, persisted);

  const { openai, speech } = resolveSpeechConfig({
    froggHome,
    env,
    persisted,
  });

  const voiceLlm = resolveVoiceLlmConfig(env, persisted);
  const providerOverrides = extractProviderOverrides(
    persisted.agents?.providers as Record<string, unknown> | undefined,
  );

  const overrideControlledPaths = resolveOverrideControlledPaths(env, cli, speech.providers);

  return {
    listen,
    ...(publicListen ? { publicListen } : {}),
    froggHome,
    desktopManaged: env.FROGG_DESKTOP_MANAGED === "1",
    worktreesRoot: resolveWorktreesRoot(froggHome, persisted),
    corsAllowedOrigins: resolveCorsAllowedOrigins(env, persisted),
    hostnames,
    allowPairingHostname,
    workspaceServicesBindHost,
    trustedProxies,
    trustLan,
    claimMode,
    claimScope,
    mcpEnabled,
    mcpInjectIntoAgents,
    browserToolsEnabled,
    git: resolveGitProcessConfig(env, persisted),
    autoArchiveAfterMerge,
    autoArchiveIdleAgentsAfterDays,
    worktreeRetentionDays,
    autoResumeOnUsageLimit,
    archiveCleanup,
    usageStats,
    cleanCut,
    companionModel,
    hostSettingsHiddenSections,
    storageAlerts,
    autoUpdate,
    enableTerminalAgentHooks: persisted.daemon?.enableTerminalAgentHooks ?? false,
    appendSystemPrompt,
    terminalProfiles,
    mcpDebug: env.MCP_DEBUG === "1",
    isDev: resolveFroggNodeEnv(env) === "development",
    agentStoragePath: path.join(froggHome, "agents"),
    staticDir: "public",
    agentClients: {},
    relayEnabled: relay.enabled,
    relayEnabledMutable: relay.enabledMutable,
    relayEndpointMutable: relay.endpointMutable,
    relayEndpoint: relay.endpoint,
    relayPublicEndpoint: relay.publicEndpoint,
    relayUseTls: relay.useTls,
    relayPublicUseTls: relay.publicUseTls,
    serviceProxy,
    webUi,
    appBaseUrl,
    auth: resolveAuthConfig(env, persisted),
    openai,
    speech,
    voiceLlmProvider: voiceLlm.provider,
    voiceLlmProviderExplicit: voiceLlm.providerExplicit,
    voiceLlmModel: voiceLlm.model,
    agentProviderSettings: extractAgentProviderSettings(providerOverrides),
    providerCatalogRefreshTimeoutMs: persisted.agents?.catalogRefreshTimeoutMs,
    metadataGeneration: persisted.agents?.metadataGeneration,
    providerOverrides,
    log: resolveLogConfigFromEnv(env, persisted),
    configReload: {
      env: { ...env },
      cli: cli ? { ...cli } : undefined,
      overrideControlledPaths,
      relayEnabledFallback,
      startupPersisted: persisted,
    },
  };
}

export function loadConfig(
  froggHome: string,
  options?: Omit<ResolveConfigFromPersistedOptions, "relayEnabledFallback">,
): FroggDaemonConfig {
  const persisted = loadPersistedConfig(froggHome);
  return resolveConfigFromPersisted(froggHome, persisted, options);
}

function parsePositiveGitOverride(value: string | undefined): boolean {
  if (value === undefined) return false;
  const parsed = Number(value);
  return Number.isInteger(parsed) && parsed > 0;
}

function resolveOverrideControlledPaths(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
  speechProviders: RequestedSpeechProviders,
): string[] {
  return Array.from(
    new Set([
      ...resolveDaemonOverrideControlledPaths(env, cli),
      ...resolveLogOverrideControlledPaths(env),
      ...resolveSpeechOverrideControlledPaths(env, speechProviders),
    ]),
  ).sort();
}

function resolveDaemonOverrideControlledPaths(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
): string[] {
  return [
    ...resolveCoreDaemonOverridePaths(env, cli),
    ...resolveRelayOverridePaths(env, cli),
    ...resolveServiceAndWebUiOverridePaths(env, cli),
  ];
}

/** Override paths for the two network-exposure knobs, split out to keep the core walk simple. */
function resolveNetworkExposureOverridePaths(env: NodeJS.ProcessEnv): string[] {
  const paths: string[] = [];
  if (parseBooleanEnv(brandEnv(brand, env, "ALLOW_PAIRING_HOSTNAME")) !== undefined) {
    paths.push("daemon.allowPairingHostname");
  }
  if (brandEnv(brand, env, "WORKSPACE_SERVICES_BIND_HOST") !== undefined) {
    paths.push("daemon.workspaceServices.bindHost");
  }
  return paths;
}

function resolveCoreDaemonOverridePaths(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
): string[] {
  const paths: string[] = [];
  if (cli?.listen !== undefined || brandEnv(brand, env, "LISTEN") !== undefined) {
    paths.push("daemon.listen");
  }
  if (cli?.mcpEnabled !== undefined) paths.push("daemon.mcp.enabled");
  if (cli?.mcpInjectIntoAgents !== undefined) paths.push("daemon.mcp.injectIntoAgents");
  if (parseBooleanEnv(env.FROGG_AUTO_UPDATE) !== undefined) paths.push("daemon.autoUpdate.enabled");
  // Hostname sources append instead of replacing one another, so a launch value
  // does not prevent a persisted hostname edit from taking effect.
  if (parseTrustedProxiesEnv(env.FROGG_TRUSTED_PROXIES) !== undefined) {
    paths.push("daemon.trustedProxies");
  }
  paths.push(...resolveNetworkExposureOverridePaths(env));
  paths.push(...resolveAuthOverridePaths(env));
  if (parsePositiveGitOverride(env.FROGG_GIT_MAX_PROCESSES_PER_SECOND)) {
    paths.push("daemon.git.maxProcessesPerSecond");
  }
  if (
    parsePositiveGitOverride(env.FROGG_GIT_MAX_PROCESS_CONCURRENCY ?? env.FROGG_GIT_CONCURRENCY)
  ) {
    paths.push("daemon.git.maxProcessConcurrency");
  }
  if (
    brandEnv(brand, env, "PAIRING_BASE_URL") !== undefined ||
    env.FROGG_APP_BASE_URL !== undefined
  ) {
    paths.push("app.baseUrl", "app.pairingBaseUrl");
  }
  return paths;
}

function resolveAuthOverridePaths(env: NodeJS.ProcessEnv): string[] {
  const paths: string[] = [];
  if (parseBooleanEnv(brandEnv(brand, env, "TRUST_LAN")) !== undefined) {
    paths.push("daemon.auth.trustLan");
  }
  if (parseBooleanEnv(brandEnv(brand, env, "CLAIM_MODE")) !== undefined) {
    paths.push("daemon.auth.claimMode");
  }
  const claimScope = brandEnv(brand, env, "CLAIM_SCOPE")?.trim().toLowerCase();
  if (claimScope === "any" || claimScope === "local") {
    paths.push("daemon.auth.claimScope");
  }
  if (env.FROGG_PASSWORD?.trim()) paths.push("daemon.auth.password");
  return paths;
}

function resolveRelayOverridePaths(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
): string[] {
  const paths: string[] = [];
  if (cli?.relayEnabled !== undefined || parseBooleanEnv(env.FROGG_RELAY_ENABLED) !== undefined) {
    paths.push("daemon.relay.enabled");
  }
  if (env.FROGG_RELAY_ENDPOINT !== undefined) paths.push("daemon.relay.endpoint");
  if (env.FROGG_RELAY_PUBLIC_ENDPOINT !== undefined) {
    paths.push("daemon.relay.publicEndpoint");
  }
  if (cli?.relayUseTls !== undefined || env.FROGG_RELAY_USE_TLS !== undefined) {
    paths.push("daemon.relay.useTls");
  }
  if (env.FROGG_RELAY_PUBLIC_USE_TLS !== undefined) {
    paths.push("daemon.relay.publicUseTls");
  }
  return paths;
}

function resolveServiceAndWebUiOverridePaths(
  env: NodeJS.ProcessEnv,
  cli: CliConfigOverrides | undefined,
): string[] {
  const paths: string[] = [];
  const serviceProxyEnabled = parseBooleanEnv(env.FROGG_SERVICE_PROXY_ENABLED);
  if (serviceProxyEnabled !== undefined) paths.push("daemon.serviceProxy.enabled");
  if (env.FROGG_SERVICE_PROXY_LISTEN !== undefined || serviceProxyEnabled === false) {
    paths.push("daemon.serviceProxy.listen");
  }
  if (env.FROGG_SERVICE_PROXY_PUBLIC_BASE_URL !== undefined || serviceProxyEnabled === false) {
    paths.push("daemon.serviceProxy.publicBaseUrl");
  }

  // FROGG_WEB_UI_ENABLED is only a default (resolveWebUiConfig); the CLI flag pins it.
  if (cli?.webUiEnabled !== undefined) paths.push("features.webUi.enabled");
  if (env.FROGG_WEB_UI_DIST_DIR !== undefined) paths.push("features.webUi.distDir");
  return paths;
}

function resolveLogOverrideControlledPaths(env: NodeJS.ProcessEnv): string[] {
  const paths: string[] = [];
  if (parseLogLevelEnv(env.FROGG_LOG_LEVEL ?? env.FROGG_LOG) !== undefined) {
    paths.push("log.level");
  }
  if (parseLogFormatEnv(env.FROGG_LOG_FORMAT) !== undefined) paths.push("log.format");
  if (parseLogLevelEnv(env.FROGG_LOG_CONSOLE_LEVEL) !== undefined) {
    paths.push("log.console.level");
  }
  if (parseLogFormatEnv(env.FROGG_LOG_CONSOLE_FORMAT) !== undefined) {
    paths.push("log.console.format");
  }
  if (parseLogLevelEnv(env.FROGG_LOG_FILE_LEVEL) !== undefined) paths.push("log.file.level");
  if (nonEmptyEnv(env.FROGG_LOG_FILE_PATH) !== undefined) paths.push("log.file.path");
  if (nonEmptyEnv(env.FROGG_LOG_FILE_ROTATE_SIZE) !== undefined) {
    paths.push("log.file.rotate.maxSize");
  }
  if (parsePositiveIntegerEnv(env.FROGG_LOG_FILE_ROTATE_COUNT) !== undefined) {
    paths.push("log.file.rotate.maxFiles");
  }
  return paths;
}

function isEnabledSpeechProvider(
  provider: RequestedSpeechProviders[keyof RequestedSpeechProviders],
  expected: "local" | "openai",
): boolean {
  return provider.enabled !== false && provider.provider === expected;
}

function resolveSpeechOverrideControlledPaths(
  env: NodeJS.ProcessEnv,
  providers: RequestedSpeechProviders,
): string[] {
  const paths: string[] = [];
  const add = (envName: string, ...configPaths: string[]) => {
    if (env[envName] !== undefined) paths.push(...configPaths);
  };

  add("FROGG_VOICE", "features.voice.enabled");
  add("FROGG_VOICE_NOTIFICATIONS", "features.voice.notifications.enabled");
  add("FROGG_DICTATION_ENABLED", "features.dictation.enabled");
  add("FROGG_DICTATION_STT_PROVIDER", "features.dictation.stt.provider");
  if (
    env.FROGG_DICTATION_LOCAL_STT_MODEL !== undefined &&
    isEnabledSpeechProvider(providers.dictationStt, "local")
  ) {
    paths.push("features.dictation.stt.model");
  }
  add("FROGG_DICTATION_LANGUAGE", "features.dictation.stt.language");
  add("FROGG_VOICE_MODE_ENABLED", "features.voiceMode.enabled");
  add("FROGG_VOICE_LLM_PROVIDER", "features.voiceMode.llm.provider");
  add("FROGG_VOICE_STT_PROVIDER", "features.voiceMode.stt.provider");
  if (
    env.FROGG_VOICE_LOCAL_STT_MODEL !== undefined &&
    isEnabledSpeechProvider(providers.voiceStt, "local")
  ) {
    paths.push("features.voiceMode.stt.model");
  }
  add("FROGG_VOICE_LANGUAGE", "features.voiceMode.stt.language");
  add("FROGG_VOICE_TURN_DETECTION_PROVIDER", "features.voiceMode.turnDetection.provider");
  add("FROGG_VOICE_TTS_PROVIDER", "features.voiceMode.tts.provider");
  if (
    env.FROGG_VOICE_LOCAL_TTS_MODEL !== undefined &&
    isEnabledSpeechProvider(providers.voiceTts, "local")
  ) {
    paths.push("features.voiceMode.tts.model");
  }
  add("FROGG_VOICE_LOCAL_TTS_SPEAKER_ID", "features.voiceMode.tts.speakerId");
  add("FROGG_VOICE_LOCAL_TTS_SPEED", "features.voiceMode.tts.speed");
  add("FROGG_LOCAL_MODELS_DIR", "providers.local.modelsDir");
  const openAiDictationStt = isEnabledSpeechProvider(providers.dictationStt, "openai");
  const openAiVoiceStt = isEnabledSpeechProvider(providers.voiceStt, "openai");
  if (env.STT_CONFIDENCE_THRESHOLD !== undefined && (openAiDictationStt || openAiVoiceStt)) {
    paths.push("features.dictation.stt.confidenceThreshold");
  }
  if (env.STT_MODEL !== undefined) {
    if (openAiDictationStt) paths.push("features.dictation.stt.model");
    if (openAiVoiceStt) paths.push("features.voiceMode.stt.model");
  }
  if (isEnabledSpeechProvider(providers.voiceTts, "openai")) {
    add("TTS_MODEL", "features.voiceMode.tts.model");
    add("TTS_VOICE", "features.voiceMode.tts.voice");
  }
  if (env.FROGG_DICTATION_LANGUAGE !== undefined && env.FROGG_VOICE_LANGUAGE === undefined) {
    paths.push("features.voiceMode.stt.language");
  }
  return paths;
}
