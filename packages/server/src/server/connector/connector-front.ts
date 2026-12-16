// With native agents (FROGG_RS_NATIVE_AGENTS) the Rust front owns the Claude connector
// (apps/daemon-rs/src/connector): its store file, OAuth routes, MCP endpoint, relay frames and
// the daemon.connector.* RPCs. This worker then builds no ConnectorService and mounts no routes;
// a relay frame its own relay transport receives is handed to the front.
import type { RelayHttpRequestFrame, RelayHttpResponseFrame } from "../relay-transport.js";
import { FRONT_SECRET_HEADER } from "../front-channel.js";
import { parseListenString } from "../listen-target.js";
import { ConnectorService, type ConnectorServiceOptions } from "./connector-service.js";

export function rustFrontOwnsConnector(env: NodeJS.ProcessEnv = process.env): boolean {
  return env.FROGG_RS_NATIVE_AGENTS === "1";
}

/** The worker's ConnectorService, or null when the front serves the connector. */
export function createNodeConnectorService(
  options: ConnectorServiceOptions,
): ConnectorService | null {
  return rustFrontOwnsConnector() ? null : new ConnectorService(options);
}

export interface FrontLink {
  /** The front's listen address (`<BRAND>_PUBLIC_LISTEN`). */
  publicListen: string | undefined;
  frontSecret: string | undefined;
}

function failed(frame: RelayHttpRequestFrame, status = 502): RelayHttpResponseFrame {
  return { type: "http_response", id: frame.id, status, headers: {}, bodyBase64: null };
}

function frontUrl(publicListen: string | undefined): string | null {
  if (!publicListen) return null;
  const target = parseListenString(publicListen);
  if (target.type !== "tcp") return null;
  const wildcard = target.host === "0.0.0.0" || target.host === "::" || target.host === "[::]";
  const host = wildcard ? "127.0.0.1" : target.host;
  const literal = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  return `http://${literal}:${target.port}/internal/front/connector-relay`;
}

/** Hands a tunnelled connector request to the front that owns the connector. */
export async function forwardRelayFrameToFront(
  frame: RelayHttpRequestFrame,
  link: FrontLink,
  fetchImpl: typeof fetch = fetch,
): Promise<RelayHttpResponseFrame> {
  const url = frontUrl(link.publicListen);
  if (!url || !link.frontSecret) return failed(frame);
  try {
    const response = await fetchImpl(url, {
      method: "POST",
      headers: { "content-type": "application/json", [FRONT_SECRET_HEADER]: link.frontSecret },
      body: JSON.stringify(frame),
    });
    if (!response.ok) return failed(frame);
    const body = (await response.json()) as RelayHttpResponseFrame;
    return body?.type === "http_response" ? body : failed(frame);
  } catch {
    return failed(frame);
  }
}

/** The relay transport's `handleHttpRequest`: Node's service, or the front's. */
export function serveConnectorRelayFrame(
  service: ConnectorService | null,
  frame: RelayHttpRequestFrame,
  link: FrontLink,
): Promise<RelayHttpResponseFrame> {
  if (rustFrontOwnsConnector()) return forwardRelayFrameToFront(frame, link);
  if (!service) throw new Error("Connector is not ready");
  return service.handleRelayFrame(frame);
}
