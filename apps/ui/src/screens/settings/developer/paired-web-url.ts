import { brand } from "@frogg/branding";
import { buildDirectPairingDeepLink, type DeviceRole } from "@frogg/protocol/device-access";
import { parseHostPort } from "@frogg/protocol/daemon-endpoints";
import type { AuthPairingCodeCreateResponse } from "@frogg/protocol/device-access-rpc";
import { connectionNetworkHost } from "@/hosts/daemon-conflicts";
import type { HostProfile } from "@/types/host-connection";

/**
 * Opening a daemon's web client from the app should land the browser already paired: a
 * password-protected daemon refuses a tokenless browser even on loopback, and the browser cannot
 * read the local token the app uses. The app is already authorised on that daemon, so it mints a
 * single-use, short-lived pairing code (`auth.pairing_code.create`, the mechanism `<cli> pair`
 * uses, which works with the relay off and on a claimed daemon) and hands it to the web client as
 * a `#pair/direct?…` fragment. A fragment never reaches the web server, so the code is not in any
 * request log. Anything that fails falls back to the plain URL.
 */

/** Long enough for a browser to start and redeem it; the code is single-use regardless. */
export const WEB_PAIRING_CODE_TTL_SECONDS = 120;
export const WEB_PAIRING_TIMEOUT_MS = 5_000;

/** The one `DaemonClient` method this needs. */
export interface PairingCodeMinter {
  createPairingCode(input: {
    role?: DeviceRole;
    ttlSeconds?: number;
  }): Promise<AuthPairingCodeCreateResponse["payload"]>;
}

export interface WebPairingCode {
  code: string;
  fingerprint: string;
  serverId: string;
  role: DeviceRole | null;
}

/** The host name the browser reaches the web client at, without IPv6 brackets. */
function webUrlHostname(webUrl: string): string | null {
  try {
    const hostname = new URL(webUrl).hostname;
    return hostname.replace(/^\[(.*)\]$/, "$1") || null;
  } catch {
    return null;
  }
}

/**
 * `webUrl` with a `#pair/direct?…` fragment naming the daemon on `daemonPort` at the same host the
 * browser opens the web client from. Null when the URL or the code cannot form a valid link.
 */
export function buildPairedWebUrl(
  webUrl: string,
  daemonPort: number,
  pairing: WebPairingCode,
): string | null {
  const host = webUrlHostname(webUrl);
  if (!host) return null;
  try {
    const deepLink = buildDirectPairingDeepLink(
      {
        host,
        port: daemonPort,
        fingerprint: pairing.fingerprint,
        pairingCode: pairing.code,
        serverId: pairing.serverId,
        ...(pairing.role ? { role: pairing.role } : {}),
      },
      brand.scheme,
    );
    const params = deepLink.slice(deepLink.indexOf("?") + 1);
    const base = webUrl.split("#")[0] ?? webUrl;
    return `${base}#pair/direct?${params}`;
  } catch {
    return null;
  }
}

class PairingTimeoutError extends Error {}

async function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new PairingTimeoutError("Pairing code timed out")), ms);
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

async function mintCode(
  client: PairingCodeMinter,
  role: DeviceRole | undefined,
  timeoutMs: number,
): Promise<WebPairingCode | null> {
  const payload = await withTimeout(
    client.createPairingCode({
      ...(role ? { role } : {}),
      ttlSeconds: WEB_PAIRING_CODE_TTL_SECONDS,
    }),
    timeoutMs,
  );
  if (payload.error || !payload.code) return null;
  return {
    code: payload.code,
    fingerprint: payload.fingerprint,
    serverId: payload.serverId,
    role: payload.role,
  };
}

/**
 * The URL to open: `webUrl` carrying a fresh pairing code from `client` when one can be minted,
 * otherwise `webUrl` itself. An owner code is asked for first, since the person opening it is the
 * one already driving the daemon from the app; a caller that is not an owner gets the daemon's
 * default role instead. Never throws, and never logs the code.
 */
export async function resolvePairedWebUrl(input: {
  webUrl: string;
  daemonPort: number;
  client: PairingCodeMinter | null;
  timeoutMs?: number;
}): Promise<string> {
  const { webUrl, daemonPort, client } = input;
  if (!client) return webUrl;
  const timeoutMs = input.timeoutMs ?? WEB_PAIRING_TIMEOUT_MS;
  for (const role of ["owner", undefined] as const) {
    try {
      const pairing = await mintCode(client, role, timeoutMs);
      if (pairing) return buildPairedWebUrl(webUrl, daemonPort, pairing) ?? webUrl;
    } catch (error) {
      // A refusal falls through to the default role; a daemon that does not answer is not asked
      // twice.
      if (error instanceof PairingTimeoutError) return webUrl;
    }
  }
  return webUrl;
}

/** The one `DaemonClient` method a launching daemon needs to pair the dev web client. */
export interface DevDaemonPairingSource {
  createDevDaemonPairingCode(): Promise<{
    code: string | null;
    fingerprint: string | null;
    serverId: string | null;
    role: DeviceRole | null;
    error: string | null;
  }>;
}

/**
 * A minter backed by the daemon that launched the development daemon: it asks that daemon
 * (`daemon.dev_daemon.create_pairing_code`) to mint an owner code on the dev daemon, for when the
 * app has no session to the dev daemon itself. The requested role is ignored; it is always owner.
 */
export function devDaemonAnchorMinter(source: DevDaemonPairingSource): PairingCodeMinter {
  return {
    async createPairingCode() {
      const payload = await source.createDevDaemonPairingCode();
      const complete = payload.code && payload.fingerprint && payload.serverId;
      return {
        requestId: "",
        code: complete ? payload.code : null,
        expiresAt: null,
        role: payload.role,
        serverId: payload.serverId ?? "",
        fingerprint: payload.fingerprint ?? "",
        endpoints: [],
        error: payload.error ?? (complete ? null : "No pairing code"),
      };
    },
  };
}

/**
 * Which minter pairs the browser: a live session to the target daemon when there is one, else,
 * for a development daemon row (`viaDevDaemonAnchor`), the connected daemon that launched it.
 * Null opens the plain URL.
 */
export function choosePairingMinter(input: {
  sourceClient: PairingCodeMinter | null;
  viaDevDaemonAnchor?: boolean;
  anchorClient: DevDaemonPairingSource | null;
}): PairingCodeMinter | null {
  if (input.sourceClient) return input.sourceClient;
  if (input.viaDevDaemonAnchor && input.anchorClient) {
    return devDaemonAnchorMinter(input.anchorClient);
  }
  return null;
}

/**
 * The host whose live session can mint a code for the daemon on `daemonPort`, on the machine of
 * `anchor`: `anchor` itself when `anchorIsTarget`, else any connected host with a direct TCP
 * connection to that machine and port. Null when this app has no session with that daemon, in
 * which case the web client opens unpaired.
 */
export function findPairingSourceServerId(input: {
  anchor: HostProfile;
  daemonPort: number;
  anchorIsTarget?: boolean;
  hosts: readonly HostProfile[];
  isConnected: (serverId: string) => boolean;
}): string | null {
  const { anchor, daemonPort, hosts, isConnected } = input;
  if (input.anchorIsTarget) return isConnected(anchor.serverId) ? anchor.serverId : null;
  const anchorMachines = new Set(
    anchor.connections
      .map((connection) => connectionNetworkHost(connection))
      .filter((machine): machine is string => machine !== null),
  );
  if (anchorMachines.size === 0) return null;
  const ordered = [anchor, ...hosts.filter((host) => host.serverId !== anchor.serverId)];
  for (const host of ordered) {
    if (!isConnected(host.serverId)) continue;
    const matches = host.connections.some((connection) => {
      if (connection.type !== "directTcp") return false;
      const machine = connectionNetworkHost(connection);
      if (!machine || !anchorMachines.has(machine)) return false;
      try {
        return parseHostPort(connection.endpoint).port === daemonPort;
      } catch {
        return false;
      }
    });
    if (matches) return host.serverId;
  }
  return null;
}

/** The daemon port of `host`'s preferred direct TCP connection; null for sockets, SSH or relay. */
export function hostDirectTcpPort(host: HostProfile): number | null {
  const connection =
    host.connections.find((candidate) => candidate.id === host.preferredConnectionId) ??
    host.connections[0];
  if (connection?.type !== "directTcp") return null;
  try {
    return parseHostPort(connection.endpoint).port;
  } catch {
    return null;
  }
}
