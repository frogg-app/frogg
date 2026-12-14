import { brandIdentity } from "@frogg/branding";
import type { IncomingMessage } from "node:http";
import type { RequestHandler } from "express";

/**
 * `GET /api/identity`: unauthenticated, tiny, and safe to expose, so LAN
 * scanners and the desktop app can list daemons before pairing. It reveals
 * nothing a `hello` handshake would not, and it never includes credentials or
 * the claim token.
 */
export const IDENTITY_PRODUCT = "frogg";

export interface DaemonIdentity {
  product: typeof IDENTITY_PRODUCT;
  brand?: typeof brandIdentity;
  serverId: string;
  hostname: string;
  version: string;
  listen: string | null;
  /** Unique authenticated WebSocket client sessions currently connected. */
  connectedClients: number;
  /**
   * Whether *this requester* must pair (or use a password) before it can
   * connect. False for loopback, for the LAN while `lanTrusted`, and for
   * everyone once the daemon is claimed or has a password.
   */
  pairingRequired: boolean;
  /**
   * Whether *this requester* must present a credential (a device credential,
   * the password or the local token) before the daemon accepts it. Unlike
   * `pairingRequired` this stays true on a claimed or password-protected
   * daemon, so a client can tell "connect straight away" from "needs a
   * credential first".
   */
  credentialRequired: boolean;
  /**
   * Whether a WebSocket from *this requester's* `Origin` would be accepted. A browser page
   * served from another origin can read this route but not connect, so scanners use it to
   * avoid offering a connect that will fail. Requests without an `Origin` report true.
   */
  originAllowed: boolean;
  /** The daemon's `daemon.auth.trustLan` mode: private-network clients connect without pairing. */
  lanTrusted: boolean;
}

type RequestLike = Pick<IncomingMessage, "headers" | "socket">;

export interface IdentityRouteDependencies {
  serverId: string;
  version: string;
  hostname: () => string;
  listen: () => string | null;
  isClaimed: () => boolean;
  connectedClients: () => number;
  trustLan: () => boolean;
  /** This requester needs a bearer (see `requestNeedsBearer` in auth.ts). */
  needsCredential: (req: RequestLike) => boolean;
  /** The WebSocket upgrade's origin check, for this request's `Origin` and `Host`. */
  acceptsOrigin?: (origin: string | undefined, host: string | null) => boolean;
}

export function describeDaemonIdentity(
  deps: IdentityRouteDependencies,
  req: RequestLike,
): DaemonIdentity {
  return {
    product: IDENTITY_PRODUCT,
    brand: brandIdentity,
    serverId: deps.serverId,
    hostname: deps.hostname(),
    version: deps.version,
    listen: deps.listen(),
    connectedClients: deps.connectedClients(),
    // Every device registers, whatever its network, so an unclaimed daemon asks everyone.
    pairingRequired: !deps.isClaimed(),
    credentialRequired: deps.needsCredential(req),
    originAllowed:
      deps.acceptsOrigin?.(readHeader(req, "origin"), readHeader(req, "host") ?? null) ?? true,
    lanTrusted: deps.trustLan(),
  };
}

function readHeader(req: RequestLike, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value[0] : value;
}

/**
 * CORS for discovery: any origin may read it, and Chromium's Private Network
 * Access preflight (`Access-Control-Request-Private-Network: true`, sent when a
 * public-address-space page fetches a LAN address) is answered with
 * `Access-Control-Allow-Private-Network: true`. Newer Chromium (Local Network
 * Access, 138+) gates the request on a user permission instead and never sends
 * the preflight, so the desktop shell probes from Rust; these headers still
 * serve browsers in preflight mode.
 */
function setDiscoveryCorsHeaders(res: Parameters<RequestHandler>[1]): void {
  res.setHeader("Access-Control-Allow-Origin", "*");
  res.setHeader("Access-Control-Allow-Methods", "GET, OPTIONS");
  res.setHeader("Access-Control-Allow-Private-Network", "true");
}

export function createIdentityRouteHandler(deps: IdentityRouteDependencies): RequestHandler {
  return (req, res) => {
    res.setHeader("Cache-Control", "no-store");
    // Public, read-only discovery data: LAN scanners running inside the desktop webview or a
    // browser fetch it cross-origin, so it must not depend on the CORS allowlist.
    setDiscoveryCorsHeaders(res);
    res.json(describeDaemonIdentity(deps, req));
  };
}

/**
 * `OPTIONS /api/identity`. Register it before the daemon's CORS middleware
 * (which answers every OPTIONS with a bare 204), e.g.
 * `app.options("/api/identity", createIdentityPreflightHandler())`.
 */
export function createIdentityPreflightHandler(): RequestHandler {
  return (_req, res) => {
    setDiscoveryCorsHeaders(res);
    res.setHeader("Access-Control-Max-Age", "600");
    res.status(204).end();
  };
}
