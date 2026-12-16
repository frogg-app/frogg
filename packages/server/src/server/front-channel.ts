import { timingSafeEqual } from "node:crypto";

import { brand } from "@frogg/branding";
import { brandEnv } from "@frogg/branding/identity";

import type { BearerDecision, DaemonAuthConfig, RequestLike } from "./auth.js";
import { parseDaemonPermissions, type DaemonPermission } from "./authorization/index.js";

/**
 * The Rust front's session channel. When the front supervises this worker it
 * hands it a per-daemon secret (`<BRAND>_RS_CHANNEL_SECRET`). Each client
 * socket the front dials here carries that secret and how the front already
 * authenticated the client (`x-frogg-front-via`: device, local_token or
 * password). The worker then trusts the front's check and does not run its
 * own: no password hash, no failed-attempt throttle, no locality decision.
 * A device credential is still looked up, because the device record (its
 * principal, grant and role) is what the session acts as.
 */
export const FRONT_SECRET_HEADER = "x-frogg-front-secret";
export const FRONT_VIA_HEADER = "x-frogg-front-via";
/** Names a socket the front dialled; see `WebSocketServer.answerFrontRequest`. */
export const FRONT_CONN_HEADER = "x-frogg-front-conn";

/**
 * Reads the secret once and removes it from the environment, so agents and
 * other children the worker spawns never inherit it.
 */
export function takeFrontChannelSecret(
  env: Record<string, string | undefined> = process.env,
): string | undefined {
  const secret = brandEnv(brand, env, "RS_CHANNEL_SECRET");
  const prefix = brand.envPrefix.replace(/_+$/, "");
  delete env[`${prefix}_RS_CHANNEL_SECRET`];
  delete env.FROGG_RS_CHANNEL_SECRET;
  return secret && secret.length >= 32 ? secret : undefined;
}

function headerValue(req: RequestLike, name: string): string | undefined {
  const value = (req as { headers?: Record<string, unknown> }).headers?.[name];
  return typeof value === "string" ? value : undefined;
}

function isLoopbackSocket(req: RequestLike): boolean {
  const address = req.socket?.remoteAddress?.toLowerCase();
  if (!address) return false;
  if (address === "::1") return true;
  const ipv4 = address.startsWith("::ffff:") ? address.slice("::ffff:".length) : address;
  return ipv4.startsWith("127.");
}

function secretMatches(expected: string, presented: string): boolean {
  const a = Buffer.from(expected);
  const b = Buffer.from(presented);
  return a.length === b.length && timingSafeEqual(a, b);
}

/**
 * The front's decision for this request, or null when the request did not come
 * through the front's channel (then the normal checks apply). A request that
 * presents the secret wrongly, or names a device this worker does not know
 * (revoked since the front looked), is refused rather than falling back.
 */
export function resolveFrontDecision(
  auth: DaemonAuthConfig | undefined,
  req: RequestLike,
  token: string | null,
): BearerDecision | null {
  const presented = headerValue(req, FRONT_SECRET_HEADER);
  if (presented === undefined) return null;
  const expected = auth?.frontSecret;
  if (!expected || !isLoopbackSocket(req) || !secretMatches(expected, presented)) {
    return { ok: false, reason: "invalid_token" };
  }
  switch (headerValue(req, FRONT_VIA_HEADER)) {
    case "device": {
      const device = token === null ? null : (auth?.access?.findDevice(token) ?? null);
      if (!device) return { ok: false, reason: "invalid_token" };
      auth?.access?.touchDevice(device.id);
      return { ok: true, principal: { kind: "device", device } };
    }
    case "local_token":
      return { ok: true, principal: { kind: "local_token" } };
    case "password":
      return { ok: true, principal: { kind: "password" } };
    default:
      return { ok: false, reason: "invalid_token" };
  }
}

/** Names the relay connection of a socket the front dialled for a decrypted relay session. */
export const FRONT_RELAY_CONN_HEADER = "x-frogg-front-relay-conn";

/**
 * The relay connection id when the front dialled this socket for a relay session it
 * terminated itself (`FROGG_RS_NATIVE_RELAY`, `x-frogg-front-via: relay`). The session
 * is then attached as an external relay socket, exactly like Node's own relay transport
 * does, so the device credential in the hello decides its role. Null otherwise.
 */
export function resolveFrontRelayConnection(
  auth: DaemonAuthConfig | undefined,
  req: RequestLike,
): string | null {
  if (headerValue(req, FRONT_VIA_HEADER) !== "relay") return null;
  const presented = headerValue(req, FRONT_SECRET_HEADER);
  const expected = auth?.frontSecret;
  if (!presented || !expected || !isLoopbackSocket(req) || !secretMatches(expected, presented)) {
    return null;
  }
  const id = headerValue(req, FRONT_RELAY_CONN_HEADER)?.trim();
  return id && id.length <= 256 ? id : null;
}

/** Where the front reads live worker state. Never proxied: the front owns no such path. */
export const FRONT_QUERY_PREFIX = "/internal/front/";

/**
 * True when a request to a front query route came from the front itself: the
 * secret, from loopback. Query routes answer only these.
 */
export function isFrontQuery(auth: DaemonAuthConfig | undefined, req: RequestLike): boolean {
  const presented = headerValue(req, FRONT_SECRET_HEADER);
  const expected = auth?.frontSecret;
  return (
    presented !== undefined &&
    expected !== undefined &&
    isLoopbackSocket(req) &&
    secretMatches(expected, presented)
  );
}

/** The Hub relationship of a socket the front dialled for a Hub session it opened. */
export const FRONT_HUB_DAEMON_HEADER = "x-frogg-front-hub-daemon";
export const FRONT_HUB_PRINCIPAL_HEADER = "x-frogg-front-hub-principal";
export const FRONT_HUB_PERMISSIONS_HEADER = "x-frogg-front-hub-permissions";
export const FRONT_HUB_LEGACY_HEADER = "x-frogg-front-hub-legacy";

export interface FrontHubConnection {
  daemonId: string;
  principalId: string;
  permissions: DaemonPermission[];
  /** The Hub speaks the legacy wire: the daemon makes its hello. */
  legacy: boolean;
}

/**
 * The Hub session the front opened (`FROGG_RS_NATIVE_AGENTS`, `x-frogg-front-via: hub`):
 * the front owns the relationship and its socket, and hands Node the Hub's traffic
 * to run in a session with the relationship's principal and permissions, as Node's
 * own relationship controller would attach it. Null otherwise.
 */
export function resolveFrontHubConnection(
  auth: DaemonAuthConfig | undefined,
  req: RequestLike,
): FrontHubConnection | null {
  if (headerValue(req, FRONT_VIA_HEADER) !== "hub") return null;
  if (!isFrontQuery(auth, req)) return null;
  const daemonId = headerValue(req, FRONT_HUB_DAEMON_HEADER)?.trim();
  const principalId = headerValue(req, FRONT_HUB_PRINCIPAL_HEADER)?.trim();
  if (!daemonId || !principalId) return null;
  const listed = (headerValue(req, FRONT_HUB_PERMISSIONS_HEADER) ?? "")
    .split(",")
    .map((permission) => permission.trim())
    .filter((permission) => permission.length > 0);
  return {
    daemonId,
    principalId,
    permissions: parseDaemonPermissions(listed),
    legacy: headerValue(req, FRONT_HUB_LEGACY_HEADER) === "1",
  };
}
