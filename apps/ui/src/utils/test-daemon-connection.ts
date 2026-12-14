import { DaemonClient } from "@frogg/client/internal/daemon-client";
import type {
  DaemonClientConfig,
  DaemonClientErrorInfo,
} from "@frogg/client/internal/daemon-client";
import type { HostConnection } from "@/types/host-connection";
import { getOrCreateClientId } from "./client-id";
import { resolveAppVersion } from "./app-version";
import { readDirectDaemonVersion } from "./direct-daemon-version";
import { resolveDiscoveredConnectionAction } from "@/network-scan/connection-action";
import {
  buildDaemonWebSocketUrl,
  buildRelayWebSocketUrl,
  shouldUseTlsForDefaultHostedRelay,
} from "./daemon-endpoints";
import {
  buildDesktopDaemonTransportUrl,
  createDesktopDaemonTransportFactory,
} from "@/desktop/daemon/desktop-daemon-transport";
import type { DesktopDaemonTransportTarget } from "@/desktop/daemon/desktop-daemon";

/** The `server_info` fields a probe reads; `brand` is absent on pre-brand daemons. */
export interface ProbeServerInfo {
  serverId: string;
  hostname: string | null;
  brand?: unknown;
}

export interface DaemonProbeClient {
  readonly lastError: string | null;
  readonly lastErrorInfo?: DaemonClientErrorInfo | null;
  connect(): Promise<void>;
  close(): Promise<void>;
  getLastServerInfoMessage(): ProbeServerInfo | null;
}

export interface DaemonConnectionDependencies<TClient extends DaemonProbeClient> {
  readDirectDaemonVersion?(websocketUrl: string): Promise<string | null>;
  getClientId(): Promise<string>;
  resolveAppVersion(): string | null;
  createDesktopTransportFactory(): DaemonClientConfig["transportFactory"] | null;
  buildDesktopTransportUrl(input: DesktopDaemonTransportTarget): string;
  createClient(config: DaemonClientConfig): TClient;
}

const defaultDaemonConnectionDependencies: DaemonConnectionDependencies<DaemonClient> = {
  readDirectDaemonVersion,
  getClientId: getOrCreateClientId,
  resolveAppVersion,
  createDesktopTransportFactory: createDesktopDaemonTransportFactory,
  buildDesktopTransportUrl: buildDesktopDaemonTransportUrl,
  createClient: (config) => new DaemonClient(config),
};

/**
 * Remote SSH connect budget. The shell gives ssh `ConnectTimeout=10` and
 * abandons setup after 18 s (`SSH_SETUP_TIMEOUT` in `src/transport/task.rs`),
 * so both the client's connect timer and the probe deadline sit above that:
 * ssh's own stderr must reach the UI before the generic "timed out" copy.
 */
export const REMOTE_SSH_CONNECT_TIMEOUT_MS = 20_000;

function buildRemoteSshClientConfig(input: {
  connection: Extract<HostConnection, { type: "remoteSsh" }>;
  base: Omit<DaemonClientConfig, "url">;
  desktopTransportFactory: DaemonClientConfig["transportFactory"] | null;
  buildDesktopTransportUrl: (target: DesktopDaemonTransportTarget) => string;
}): DaemonClientConfig {
  if (!input.desktopTransportFactory) {
    throw new Error("Remote SSH is only available in the desktop app.");
  }
  return {
    ...input.base,
    transportFactory: input.desktopTransportFactory,
    connectTimeoutMs: REMOTE_SSH_CONNECT_TIMEOUT_MS,
    url: input.buildDesktopTransportUrl({
      transportType: "ssh",
      host: input.connection.host,
      ...(input.connection.sshPort !== undefined ? { sshPort: input.connection.sshPort } : {}),
      ...(input.connection.daemonPort !== undefined
        ? { daemonPort: input.connection.daemonPort }
        : {}),
    }),
    ...(input.connection.password ? { password: input.connection.password } : {}),
  };
}

function normalizeNonEmptyString(value: unknown): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

function pickBestReason(reason: string | null, lastError: string | null): string {
  const genericReason =
    reason &&
    (reason.toLowerCase() === "transport error" || reason.toLowerCase() === "transport closed");
  const genericLastError =
    lastError &&
    (lastError.toLowerCase() === "transport error" ||
      lastError.toLowerCase() === "transport closed" ||
      lastError.toLowerCase() === "unable to connect");

  if (genericReason && lastError && !genericLastError) {
    return lastError;
  }
  if (reason) return reason;
  if (lastError) return lastError;
  return "Unable to connect";
}

function isIncorrectPasswordFailure(input: {
  config: DaemonClientConfig;
  reason: string | null;
  lastError: string | null;
}): boolean {
  if (!input.config.password) {
    return false;
  }
  const details = [input.reason, input.lastError].filter(Boolean).join("\n").toLowerCase();
  return (
    details.includes("401") ||
    details.includes("4001") ||
    details.includes("unauthorized") ||
    details.includes("code 1006")
  );
}

export class DaemonConnectionTestError extends Error {
  reason: string | null;
  lastError: string | null;
  /** The client's structured failure, e.g. `pairing_required` when the daemon refused the credential. */
  lastErrorInfo: DaemonClientErrorInfo | null;

  constructor(
    message: string,
    details: {
      reason: string | null;
      lastError: string | null;
      lastErrorInfo?: DaemonClientErrorInfo | null;
    },
  ) {
    super(message);
    this.name = "DaemonConnectionTestError";
    this.reason = details.reason;
    this.lastError = details.lastError;
    this.lastErrorInfo = details.lastErrorInfo ?? null;
  }
}

export async function buildClientConfig(
  connection: HostConnection,
  serverId?: string,
  options?: {
    capabilities?: DaemonClientConfig["capabilities"];
    trace?: DaemonClientConfig["trace"];
  },
  deps: Pick<
    DaemonConnectionDependencies<DaemonProbeClient>,
    | "getClientId"
    | "resolveAppVersion"
    | "createDesktopTransportFactory"
    | "buildDesktopTransportUrl"
  > = defaultDaemonConnectionDependencies,
): Promise<DaemonClientConfig> {
  const clientId = await deps.getClientId();
  const desktopTransportFactory = deps.createDesktopTransportFactory();
  const base = {
    clientId,
    clientType: "mobile" as const,
    appVersion: deps.resolveAppVersion() ?? undefined,
    suppressSendErrors: true,
    reconnect: { enabled: false },
    ...(options?.capabilities ? { capabilities: options.capabilities } : {}),
    ...(options?.trace ? { trace: options.trace } : {}),
    ...((connection.type === "directSocket" || connection.type === "directPipe") &&
    desktopTransportFactory
      ? { transportFactory: desktopTransportFactory }
      : {}),
  };

  if (connection.type === "directSocket" || connection.type === "directPipe") {
    return {
      ...base,
      url: deps.buildDesktopTransportUrl({
        transportType: connection.type === "directSocket" ? "socket" : "pipe",
        transportPath: connection.path,
      }),
    };
  }

  if (connection.type === "remoteSsh") {
    return buildRemoteSshClientConfig({
      connection,
      base,
      desktopTransportFactory,
      buildDesktopTransportUrl: deps.buildDesktopTransportUrl,
    });
  }

  if (connection.type === "directTcp") {
    return {
      ...base,
      url: buildDaemonWebSocketUrl(connection.endpoint, { useTls: connection.useTls ?? false }),
      ...(connection.password ? { password: connection.password } : {}),
    };
  }

  if (!serverId) {
    throw new Error("serverId is required to probe a relay connection");
  }

  return {
    ...base,
    url: buildRelayWebSocketUrl({
      endpoint: connection.relayEndpoint,
      useTls: connection.useTls ?? shouldUseTlsForDefaultHostedRelay(connection.relayEndpoint),
      serverId,
    }),
    e2ee: { enabled: true, daemonPublicKeyB64: connection.daemonPublicKeyB64 },
  };
}

export function connectAndProbe(
  config: DaemonClientConfig,
  timeoutMs: number,
): Promise<{ client: DaemonClient } & ProbeServerInfo>;
export function connectAndProbe<TClient extends DaemonProbeClient>(
  config: DaemonClientConfig,
  timeoutMs: number,
  deps: Pick<DaemonConnectionDependencies<TClient>, "createClient">,
): Promise<{ client: TClient } & ProbeServerInfo>;
export function connectAndProbe(
  config: DaemonClientConfig,
  timeoutMs: number,
  deps: Pick<
    DaemonConnectionDependencies<DaemonProbeClient>,
    "createClient"
  > = defaultDaemonConnectionDependencies,
): Promise<{ client: DaemonProbeClient } & ProbeServerInfo> {
  const client = deps.createClient(config);

  return new Promise<{ client: DaemonProbeClient } & ProbeServerInfo>((resolve, reject) => {
    const timer = setTimeout(() => {
      void client.close().catch(() => undefined);
      reject(
        new DaemonConnectionTestError("Connection timed out", {
          reason: "Connection timed out",
          lastError: client.lastError ?? null,
          lastErrorInfo: client.lastErrorInfo ?? null,
        }),
      );
    }, timeoutMs);

    void client
      .connect()
      .then(() => {
        clearTimeout(timer);
        const serverInfo = client.getLastServerInfoMessage();
        if (!serverInfo) {
          void client.close().catch(() => undefined);
          reject(
            new DaemonConnectionTestError("Missing server info message", {
              reason: "Missing server info message",
              lastError: client.lastError ?? null,
            }),
          );
          return;
        }
        resolve({
          client,
          serverId: serverInfo.serverId,
          hostname: serverInfo.hostname,
          brand: serverInfo.brand,
        });
        return;
      })
      .catch((error) => {
        clearTimeout(timer);
        const reason = normalizeNonEmptyString(
          error instanceof Error ? error.message : String(error),
        );
        const lastError = normalizeNonEmptyString(client.lastError);
        const message = isIncorrectPasswordFailure({ config, reason, lastError })
          ? "Incorrect password"
          : pickBestReason(reason, lastError);
        const lastErrorInfo = client.lastErrorInfo ?? null;
        void client.close().catch(() => undefined);
        reject(new DaemonConnectionTestError(message, { reason, lastError, lastErrorInfo }));
      });
  });
}

interface ProbeOptions {
  serverId?: string;
  timeoutMs?: number;
  capabilities?: DaemonClientConfig["capabilities"];
  trace?: DaemonClientConfig["trace"];
}

function resolveTimeout(connection: HostConnection, options?: ProbeOptions): number {
  if (options?.timeoutMs) return options.timeoutMs;
  if (connection.type === "relay") return 10_000;
  if (connection.type === "remoteSsh") return REMOTE_SSH_CONNECT_TIMEOUT_MS;
  return 6_000;
}

export function connectToDaemon(
  connection: HostConnection,
  options?: ProbeOptions,
): Promise<{ client: DaemonClient } & ProbeServerInfo>;
export function connectToDaemon<TClient extends DaemonProbeClient>(
  connection: HostConnection,
  options: ProbeOptions | undefined,
  deps: DaemonConnectionDependencies<TClient>,
): Promise<{ client: TClient } & ProbeServerInfo>;
export async function connectToDaemon(
  connection: HostConnection,
  options?: ProbeOptions,
  deps: DaemonConnectionDependencies<DaemonProbeClient> = defaultDaemonConnectionDependencies,
): Promise<{ client: DaemonProbeClient } & ProbeServerInfo> {
  const config = await buildClientConfig(connection, options?.serverId, options, deps);
  try {
    return await connectAndProbe(config, resolveTimeout(connection, options), deps);
  } catch (error) {
    if (connection.type === "directTcp" && deps.readDirectDaemonVersion) {
      const version = await deps.readDirectDaemonVersion(config.url).catch(() => null);
      if (resolveDiscoveredConnectionAction({ version, pairingRequired: null }) === "upgrade") {
        const message = `This host is running daemon ${version}. This app requires daemon 0.6.0 or later. Update the daemon on this host and restart its service, then connect again. If you already installed an update, the old daemon is still running.`;
        throw new DaemonConnectionTestError(message, {
          reason: message,
          lastError: error instanceof Error ? error.message : String(error),
        });
      }
    }
    throw error;
  }
}
