// HTTP surface of the Claude connector: OAuth 2.1 authorization server (RFC 8414 metadata, RFC
// 7591 dynamic client registration, PKCE S256, RFC 7009 revocation), protected-resource metadata
// (RFC 9728) and the bearer-protected MCP endpoint. Framework-agnostic: it takes a web-standard
// Request plus the public base URL it is served under and returns a Response, so the same code
// serves the local `/connector` route and requests tunnelled through the relay at `/d/<id>`.
import { createHash, timingSafeEqual } from "node:crypto";
import type { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { WebStandardStreamableHTTPServerTransport } from "@modelcontextprotocol/sdk/server/webStandardStreamableHttp.js";
import {
  CONNECTOR_SCOPES,
  normalizeScopes,
  type ConnectorGrant,
  type ConnectorStore,
} from "./connector-store.js";

export interface ConnectorHttpOptions {
  store: ConnectorStore;
  createMcpServer: (grant: ConnectorGrant) => Promise<McpServer>;
  onError?: (error: unknown) => void;
}

export interface ConnectorHttpRequest {
  request: Request;
  /** Public origin + prefix this connector is reachable at, e.g. https://relay.example/d/srv_1 */
  baseUrl: string;
  /** Path below baseUrl, starting with "/" (e.g. "/mcp", "/oauth/token"). */
  path: string;
}

const JSON_HEADERS = {
  "content-type": "application/json",
  "cache-control": "no-store",
};

function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { ...JSON_HEADERS, ...headers },
  });
}

function oauthError(error: string, description: string, status = 400): Response {
  return json({ error, error_description: description }, status);
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (char) => `&#${char.charCodeAt(0)};`);
}

export function isAllowedRedirectUri(raw: string): boolean {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return false;
  }
  if (url.hash) return false;
  if (url.protocol === "https:") return true;
  // Native/CLI clients use loopback redirects (RFC 8252).
  return (
    url.protocol === "http:" &&
    (url.hostname === "localhost" || url.hostname === "127.0.0.1" || url.hostname === "[::1]")
  );
}

export function verifyPkceS256(verifier: string, challenge: string): boolean {
  if (!/^[A-Za-z0-9._~-]{43,128}$/.test(verifier)) return false;
  const computed = Buffer.from(createHash("sha256").update(verifier).digest("base64url"));
  const expected = Buffer.from(challenge);
  return computed.length === expected.length && timingSafeEqual(computed, expected);
}

async function readForm(request: Request): Promise<URLSearchParams> {
  const type = request.headers.get("content-type") ?? "";
  if (type.includes("application/json")) {
    const body = (await request.json().catch(() => ({}))) as Record<string, unknown>;
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(body)) {
      if (typeof value === "string") params.set(key, value);
    }
    return params;
  }
  return new URLSearchParams(await request.text());
}

export function buildAuthorizationServerMetadata(baseUrl: string): Record<string, unknown> {
  return {
    issuer: baseUrl,
    authorization_endpoint: `${baseUrl}/oauth/authorize`,
    token_endpoint: `${baseUrl}/oauth/token`,
    registration_endpoint: `${baseUrl}/oauth/register`,
    revocation_endpoint: `${baseUrl}/oauth/revoke`,
    response_types_supported: ["code"],
    grant_types_supported: ["authorization_code", "refresh_token"],
    code_challenge_methods_supported: ["S256"],
    token_endpoint_auth_methods_supported: ["none"],
    revocation_endpoint_auth_methods_supported: ["none"],
    scopes_supported: [...CONNECTOR_SCOPES],
  };
}

export function buildProtectedResourceMetadata(baseUrl: string): Record<string, unknown> {
  return {
    resource: `${baseUrl}/mcp`,
    authorization_servers: [baseUrl],
    scopes_supported: [...CONNECTOR_SCOPES],
    bearer_methods_supported: ["header"],
    resource_name: "Frogg",
  };
}

function consentPage(input: {
  clientName: string;
  userCode: string;
  scopes: string[];
  statusUrl: string;
}): string {
  const scopeText = input.scopes.includes("operate")
    ? "see your agents and to-dos, and start agents, send prompts and answer approvals"
    : "see your agents, approvals and to-dos (read only)";
  return `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Connect ${escapeHtml(input.clientName)} to Frogg</title>
<style>body{font-family:system-ui,sans-serif;max-width:28rem;margin:4rem auto;padding:0 1rem;color:#1b1f1b}
.code{font:600 2rem ui-monospace,monospace;letter-spacing:.15em;padding:1rem;border-radius:.5rem;background:#eef3ee;text-align:center}
.muted{color:#5b645b}</style></head>
<body><h1>Connect to Frogg</h1>
<p><strong>${escapeHtml(input.clientName)}</strong> wants to ${escapeHtml(scopeText)}.</p>
<p>Open Frogg on a paired device, go to <em>Settings &rarr; Claude connector</em>, and approve the request showing this code:</p>
<div class="code" id="code">${escapeHtml(input.userCode)}</div>
<p class="muted" id="status">Waiting for approval&hellip;</p>
<script>
(async function poll(){
  try {
    const res = await fetch(${JSON.stringify(input.statusUrl)}, {cache:"no-store"});
    const body = await res.json();
    if (body.redirectTo) { location.replace(body.redirectTo); return; }
    if (body.status === "expired") { document.getElementById("status").textContent = "This request expired. Start the connection again."; return; }
  } catch (e) {}
  setTimeout(poll, 2000);
})();
</script></body></html>`;
}

export function createConnectorHttpHandler(options: ConnectorHttpOptions) {
  const { store } = options;

  function unauthorized(baseUrl: string, error?: string): Response {
    const parts = [
      `resource_metadata="${baseUrl}/.well-known/oauth-protected-resource"`,
      `scope="${CONNECTOR_SCOPES.join(" ")}"`,
    ];
    if (error) parts.unshift(`error="${error}"`);
    return json({ error: error ?? "unauthorized" }, 401, {
      "www-authenticate": `Bearer ${parts.join(", ")}`,
    });
  }

  async function handleRegister(request: Request): Promise<Response> {
    const body = (await request.json().catch(() => null)) as Record<string, unknown> | null;
    if (!body) return oauthError("invalid_client_metadata", "Body must be JSON");
    const redirectUris = Array.isArray(body.redirect_uris)
      ? body.redirect_uris.filter((uri): uri is string => typeof uri === "string")
      : [];
    if (redirectUris.length === 0 || redirectUris.length > 10) {
      return oauthError("invalid_redirect_uri", "Between one and ten redirect_uris are required");
    }
    const bad = redirectUris.find((uri) => !isAllowedRedirectUri(uri));
    if (bad) {
      return oauthError("invalid_redirect_uri", `Redirect URI must be https or loopback: ${bad}`);
    }
    const method = body.token_endpoint_auth_method;
    if (method !== undefined && method !== "none") {
      return oauthError("invalid_client_metadata", "Only public clients (auth method none)");
    }
    const client = store.registerClient({
      clientName: typeof body.client_name === "string" ? body.client_name : "Unnamed client",
      redirectUris,
    });
    return json(
      {
        client_id: client.clientId,
        client_id_issued_at: Math.floor(client.createdAt / 1000),
        client_name: client.clientName,
        redirect_uris: client.redirectUris,
        grant_types: ["authorization_code", "refresh_token"],
        response_types: ["code"],
        token_endpoint_auth_method: "none",
      },
      201,
    );
  }

  function handleAuthorize(request: Request, baseUrl: string): Response {
    const params = new URL(request.url).searchParams;
    const client = store.getClient(params.get("client_id") ?? "");
    const redirectUri = params.get("redirect_uri") ?? "";
    // Never redirect to an unvalidated URI: errors before this point render inline.
    if (!client) return oauthError("invalid_client", "Unknown client_id");
    if (!client.redirectUris.includes(redirectUri)) {
      return oauthError("invalid_request", "redirect_uri is not registered for this client");
    }
    const fail = (error: string, description: string): Response => {
      const target = new URL(redirectUri);
      target.searchParams.set("error", error);
      target.searchParams.set("error_description", description);
      const state = params.get("state");
      if (state) target.searchParams.set("state", state);
      return new Response(null, {
        status: 302,
        headers: { location: target.toString() },
      });
    };
    if (params.get("response_type") !== "code") {
      return fail("unsupported_response_type", "response_type must be code");
    }
    const challenge = params.get("code_challenge") ?? "";
    if (params.get("code_challenge_method") !== "S256" || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) {
      return fail("invalid_request", "PKCE with code_challenge_method=S256 is required");
    }
    const scopes = normalizeScopes(params.get("scope"));
    if (!scopes) return fail("invalid_scope", `Scopes are: ${CONNECTOR_SCOPES.join(", ")}`);
    const resource = params.get("resource");
    if (resource && resource !== `${baseUrl}/mcp` && resource !== baseUrl) {
      return fail("invalid_target", "Unknown resource");
    }
    const consent = store.createConsent({
      client,
      redirectUri,
      scopes,
      state: params.get("state"),
      codeChallenge: challenge,
      resource,
    });
    return new Response(
      consentPage({
        clientName: client.clientName,
        userCode: consent.userCode,
        scopes,
        statusUrl: `${baseUrl}/oauth/authorize/status?consent=${encodeURIComponent(
          consent.consentId,
        )}`,
      }),
      {
        status: 200,
        headers: {
          "content-type": "text/html; charset=utf-8",
          "cache-control": "no-store",
          "x-frame-options": "DENY",
          "content-security-policy":
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'",
        },
      },
    );
  }

  function handleAuthorizeStatus(request: Request): Response {
    const consentId = new URL(request.url).searchParams.get("consent") ?? "";
    const consent = store.getConsent(consentId);
    if (!consent) return json({ status: "expired" });
    return json({ status: consent.status, redirectTo: consent.redirectTo });
  }

  async function handleToken(request: Request): Promise<Response> {
    const form = await readForm(request);
    const grantType = form.get("grant_type");
    const clientId = form.get("client_id") ?? "";
    if (!store.getClient(clientId)) return oauthError("invalid_client", "Unknown client_id", 401);
    if (grantType === "authorization_code") {
      const code = store.consumeAuthCode(form.get("code") ?? "");
      if (!code || code.clientId !== clientId) {
        return oauthError("invalid_grant", "Authorization code is invalid or expired");
      }
      if (form.get("redirect_uri") && form.get("redirect_uri") !== code.redirectUri) {
        return oauthError("invalid_grant", "redirect_uri mismatch");
      }
      if (!verifyPkceS256(form.get("code_verifier") ?? "", code.codeChallenge)) {
        return oauthError("invalid_grant", "PKCE verification failed");
      }
      const tokens = store.issueTokens(clientId, code.scopes);
      return json(tokenBody(tokens));
    }
    if (grantType === "refresh_token") {
      const tokens = store.refresh(clientId, form.get("refresh_token") ?? "");
      if (!tokens) return oauthError("invalid_grant", "Refresh token is invalid or expired");
      return json(tokenBody(tokens));
    }
    return oauthError("unsupported_grant_type", "Use authorization_code or refresh_token");
  }

  function tokenBody(tokens: ReturnType<ConnectorStore["issueTokens"]>) {
    return {
      access_token: tokens.accessToken,
      token_type: "Bearer",
      expires_in: tokens.expiresIn,
      refresh_token: tokens.refreshToken,
      scope: tokens.scopes.join(" "),
    };
  }

  async function handleRevoke(request: Request): Promise<Response> {
    const form = await readForm(request);
    const token = form.get("token");
    if (token) store.revokeToken(token);
    return new Response(null, { status: 200 });
  }

  async function handleMcp(request: Request, baseUrl: string): Promise<Response> {
    const header = request.headers.get("authorization") ?? "";
    const match = /^Bearer\s+(.+)$/i.exec(header);
    if (!match) return unauthorized(baseUrl);
    const grant = store.authenticate(match[1]!.trim());
    if (!grant) return unauthorized(baseUrl, "invalid_token");
    if (request.method !== "POST") {
      return json(
        {
          jsonrpc: "2.0",
          error: { code: -32000, message: "Method not allowed" },
          id: null,
        },
        405,
      );
    }
    // Stateless JSON mode: one server + transport per request, nothing retained between calls,
    // and no SSE so the response survives the relay's request/response tunnel.
    const server = await options.createMcpServer(grant);
    const transport = new WebStandardStreamableHTTPServerTransport({
      sessionIdGenerator: undefined,
      enableJsonResponse: true,
    });
    await server.connect(transport);
    try {
      return await transport.handleRequest(request);
    } finally {
      void transport.close();
      void server.close();
    }
  }

  return async function handle({
    request,
    baseUrl,
    path,
  }: ConnectorHttpRequest): Promise<Response> {
    if (!store.isEnabled())
      return json({ error: "Claude connector is disabled on this host" }, 404);
    try {
      const method = request.method.toUpperCase();
      if (method === "OPTIONS") {
        return new Response(null, {
          status: 204,
          headers: {
            "access-control-allow-origin": "*",
            "access-control-allow-methods": "GET, POST, OPTIONS",
            "access-control-allow-headers": "authorization, content-type, mcp-protocol-version",
          },
        });
      }
      if (method === "GET" && path.startsWith("/.well-known/oauth-protected-resource")) {
        return json(buildProtectedResourceMetadata(baseUrl));
      }
      if (
        method === "GET" &&
        (path.startsWith("/.well-known/oauth-authorization-server") ||
          path.startsWith("/.well-known/openid-configuration"))
      ) {
        return json(buildAuthorizationServerMetadata(baseUrl));
      }
      if (method === "POST" && path === "/oauth/register") return await handleRegister(request);
      if (method === "GET" && path === "/oauth/authorize") return handleAuthorize(request, baseUrl);
      if (method === "GET" && path === "/oauth/authorize/status")
        return handleAuthorizeStatus(request);
      if (method === "POST" && path === "/oauth/token") return await handleToken(request);
      if (method === "POST" && path === "/oauth/revoke") return await handleRevoke(request);
      if (path === "/mcp") return await handleMcp(request, baseUrl);
      return json({ error: "not_found" }, 404);
    } catch (error) {
      options.onError?.(error);
      return json({ error: "server_error" }, 500);
    }
  };
}

export type ConnectorHttpHandler = ReturnType<typeof createConnectorHttpHandler>;
