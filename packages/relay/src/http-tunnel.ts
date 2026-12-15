/**
 * Public HTTPS route for a daemon's Claude connector: `https://<relay>/d/<serverId>/<path>`.
 *
 * The relay turns each HTTP request into an `http_request` frame on the daemon's control socket
 * and waits for the matching `http_response`. Unlike client sessions this traffic is not
 * end-to-end encrypted: TLS terminates at the relay, which is inherent to serving a public
 * HTTPS URL. Only the connector paths below are tunnelled, and only allowlisted headers pass.
 */
import { arrayBufferToBase64, base64ToArrayBuffer } from "./base64.js";

export const HTTP_TUNNEL_TIMEOUT_MS = 55_000;
export const HTTP_TUNNEL_MAX_BODY_BYTES = 1024 * 1024;

/** Paths below /d/<serverId> the daemon serves; everything else is rejected at the edge. */
const TUNNELLED_PATH = /^\/(mcp|oauth\/[a-z/]+|\.well-known\/[a-z-]+(\/.*)?)$/;

const FORWARDED_REQUEST_HEADERS = [
  "accept",
  "authorization",
  "content-type",
  "mcp-protocol-version",
  "mcp-session-id",
  "last-event-id",
  "user-agent",
];

const FORWARDED_RESPONSE_HEADERS = [
  "content-type",
  "cache-control",
  "location",
  "www-authenticate",
  "mcp-session-id",
  "x-frame-options",
  "content-security-policy",
  "access-control-allow-origin",
  "access-control-allow-methods",
  "access-control-allow-headers",
];

export interface HttpTunnelRequestFrame {
  type: "http_request";
  id: string;
  method: string;
  /** Path below the connector base, with query string, e.g. "/oauth/authorize?x=1". */
  path: string;
  /** Public base URL, e.g. https://relay.example/d/srv_abc */
  baseUrl: string;
  headers: Record<string, string>;
  bodyBase64: string | null;
}

export interface HttpTunnelResponseFrame {
  type: "http_response";
  id: string;
  status: number;
  headers: Record<string, string>;
  bodyBase64: string | null;
}

export interface TunnelTarget {
  serverId: string;
  /** Path below the connector base (no query). */
  path: string;
  baseUrl: string;
}

const SERVER_ID = /^[A-Za-z0-9_-]{1,128}$/;

/**
 * Maps a public URL onto a daemon + connector path. Handles both the direct form
 * `/d/<id>/<path>` and RFC 8414 / RFC 9728 well-known discovery, which inserts the well-known
 * segment before the issuer path: `/.well-known/oauth-authorization-server/d/<id>`.
 */
export function resolveTunnelTarget(url: URL): TunnelTarget | null {
  const direct = /^\/d\/([^/]+)(\/.*)$/.exec(url.pathname);
  if (direct) {
    const [, serverId, path] = direct;
    if (!SERVER_ID.test(serverId!) || !TUNNELLED_PATH.test(path!)) return null;
    return {
      serverId: serverId!,
      path: path!,
      baseUrl: `${url.origin}/d/${serverId}`,
    };
  }
  const wellKnown = /^\/\.well-known\/([a-z-]+)\/d\/([^/]+)(\/.*)?$/.exec(url.pathname);
  if (wellKnown) {
    const [, kind, serverId, rest] = wellKnown;
    if (!SERVER_ID.test(serverId!)) return null;
    const path = `/.well-known/${kind}${rest ?? ""}`;
    if (!TUNNELLED_PATH.test(path)) return null;
    return {
      serverId: serverId!,
      path,
      baseUrl: `${url.origin}/d/${serverId}`,
    };
  }
  return null;
}

export async function encodeTunnelRequest(
  request: Request,
  target: TunnelTarget,
  id: string,
): Promise<HttpTunnelRequestFrame | Response> {
  const headers: Record<string, string> = {};
  for (const name of FORWARDED_REQUEST_HEADERS) {
    const value = request.headers.get(name);
    if (value !== null) headers[name] = value;
  }
  let bodyBase64: string | null = null;
  if (request.method !== "GET" && request.method !== "HEAD") {
    const body = await request.arrayBuffer();
    if (body.byteLength > HTTP_TUNNEL_MAX_BODY_BYTES) {
      return new Response("Request body too large", { status: 413 });
    }
    bodyBase64 = body.byteLength > 0 ? arrayBufferToBase64(body) : null;
  }
  return {
    type: "http_request",
    id,
    method: request.method,
    path: `${target.path}${new URL(request.url).search}`,
    baseUrl: target.baseUrl,
    headers,
    bodyBase64,
  };
}

export function parseTunnelResponse(raw: unknown): HttpTunnelResponseFrame | null {
  if (typeof raw !== "object" || raw === null) return null;
  const record = raw as Record<string, unknown>;
  if (record.type !== "http_response" || typeof record.id !== "string") return null;
  if (typeof record.status !== "number" || record.status < 100 || record.status > 599) return null;
  const headers: Record<string, string> = {};
  if (typeof record.headers === "object" && record.headers !== null) {
    for (const [key, value] of Object.entries(record.headers as Record<string, unknown>)) {
      if (typeof value === "string") headers[key.toLowerCase()] = value;
    }
  }
  return {
    type: "http_response",
    id: record.id,
    status: record.status,
    headers,
    bodyBase64: typeof record.bodyBase64 === "string" ? record.bodyBase64 : null,
  };
}

export function decodeTunnelResponse(frame: HttpTunnelResponseFrame): Response {
  const headers = new Headers();
  for (const name of FORWARDED_RESPONSE_HEADERS) {
    const value = frame.headers[name];
    if (value !== undefined) headers.set(name, value);
  }
  const noBody =
    frame.status === 204 || frame.status === 304 || (frame.status >= 100 && frame.status < 200);
  const body = noBody || !frame.bodyBase64 ? null : base64ToArrayBuffer(frame.bodyBase64);
  return new Response(body, { status: frame.status, headers });
}
