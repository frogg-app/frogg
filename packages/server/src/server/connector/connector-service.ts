// Wires the Claude connector together: the persistent OAuth store, the HTTP handler, and the two
// ways requests arrive (tunnelled through the relay at /d/<serverId>, or the local /connector route).
import type { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import type { RelayHttpRequestFrame, RelayHttpResponseFrame } from "../relay-transport.js";
import { createConnectorHttpHandler, type ConnectorHttpHandler } from "./connector-http.js";
import {
  ConnectorStore,
  type ConnectedClientSummary,
  type ConnectorConsent,
  type ConnectorGrant,
  type ConnectorScope,
} from "./connector-store.js";

export const LOCAL_CONNECTOR_PREFIX = "/connector";

export interface ConnectorStatus {
  enabled: boolean;
  /** Public MCP URL to paste into Claude, or null when no relay/public endpoint is configured. */
  url: string | null;
  clients: ConnectedClientSummary[];
  pendingConsents: Array<
    Pick<
      ConnectorConsent,
      "consentId" | "userCode" | "clientName" | "scopes" | "createdAt" | "expiresAt"
    >
  >;
}

export interface ConnectorServiceOptions {
  froggHome: string | null;
  createMcpServer: (grant: ConnectorGrant) => Promise<McpServer>;
  getPublicUrl: () => string | null;
  onError?: (error: unknown) => void;
}

export class ConnectorService {
  readonly store: ConnectorStore;
  private readonly handler: ConnectorHttpHandler;
  private readonly getPublicUrl: () => string | null;

  constructor(options: ConnectorServiceOptions) {
    this.store = new ConnectorStore({ froggHome: options.froggHome });
    this.getPublicUrl = options.getPublicUrl;
    this.handler = createConnectorHttpHandler({
      store: this.store,
      createMcpServer: options.createMcpServer,
      onError: options.onError,
    });
  }

  getStatus(): ConnectorStatus {
    return {
      enabled: this.store.isEnabled(),
      url: this.getPublicUrl(),
      clients: this.store.listConnectedClients(),
      pendingConsents: this.store.listPendingConsents().map((consent) => ({
        consentId: consent.consentId,
        userCode: consent.userCode,
        clientName: consent.clientName,
        scopes: consent.scopes,
        createdAt: consent.createdAt,
        expiresAt: consent.expiresAt,
      })),
    };
  }

  setEnabled(enabled: boolean): void {
    this.store.setEnabled(enabled);
  }

  respondToConsent(consentId: string, approve: boolean, scopes?: ConnectorScope[]): boolean {
    return this.store.respondToConsent(consentId, approve, scopes) !== null;
  }

  revokeClient(grantId: string): boolean {
    return this.store.revokeGrant(grantId);
  }

  handle(request: Request, baseUrl: string, path: string): Promise<Response> {
    return this.handler({ request, baseUrl, path });
  }

  /** Serve a frame tunnelled from the relay's public /d/<serverId> route. */
  async handleRelayFrame(frame: RelayHttpRequestFrame): Promise<RelayHttpResponseFrame> {
    // frame.path is absolute below the base; URL(path, base) would drop the base's own path.
    const url = new URL(`${frame.baseUrl}${frame.path}`);
    const basePath = new URL(frame.baseUrl).pathname;
    const method = frame.method.toUpperCase();
    const request = new Request(url, {
      method,
      headers: frame.headers,
      body:
        frame.bodyBase64 && method !== "GET" && method !== "HEAD"
          ? Buffer.from(frame.bodyBase64, "base64")
          : undefined,
    });
    const response = await this.handle(
      request,
      frame.baseUrl,
      url.pathname.slice(basePath.length) || "/",
    );
    const headers: Record<string, string> = {};
    response.headers.forEach((value, key) => {
      headers[key] = value;
    });
    const body = Buffer.from(await response.arrayBuffer());
    return {
      type: "http_response",
      id: frame.id,
      status: response.status,
      headers,
      bodyBase64: body.length > 0 ? body.toString("base64") : null,
    };
  }
}
