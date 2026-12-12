import { createHash, randomBytes } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { z } from "zod";
import type { FroggToolCatalog, FroggToolDefinition } from "../agent/tools/types.js";
import { createConnectorMcpServer } from "./connector-mcp-server.js";
import { ConnectorService } from "./connector-service.js";
import type { ConnectorScope } from "./connector-store.js";

const BASE = "https://relay.test/d/srv_1";
const REDIRECT = "https://claude.ai/api/mcp/auth_callback";

function fakeCatalog(calls: string[] = []): FroggToolCatalog {
  const tools = new Map<string, FroggToolDefinition>();
  const add = (name: string, structured: unknown, inputSchema?: z.ZodRawShape) =>
    tools.set(name, {
      name,
      title: name,
      description: `${name} tool`,
      inputSchema: inputSchema ?? {},
      handler: async () => {
        calls.push(name);
        return { content: [], structuredContent: structured };
      },
    });
  const now = new Date().toISOString();
  const old = new Date(Date.now() - 3 * 24 * 3_600_000).toISOString();
  add(
    "list_agents",
    {
      agents: [
        {
          id: "a1",
          title: "fresh",
          status: "idle",
          createdAt: now,
          updatedAt: now,
          lastUserMessageAt: null,
          requiresAttention: true,
          attentionReason: "permission",
        },
        {
          id: "a2",
          title: "stale",
          status: "idle",
          createdAt: old,
          updatedAt: old,
          lastUserMessageAt: null,
        },
      ],
    },
    {
      includeArchived: z.boolean().optional(),
      sinceHours: z.number().optional(),
      limit: z.number().optional(),
    },
  );
  add("list_pending_permissions", {
    permissions: [{ agentId: "a1", request: { id: "p1" } }],
  });
  add("get_agent_status", {});
  add("send_agent_prompt", { ok: true }, { agentId: z.string(), prompt: z.string() });
  add("respond_to_permission", { success: true });
  add("create_terminal", {});
  add("browser_click", {});
  return {
    tools,
    getTool: (name) => tools.get(name),
    executeTool: async (name, input) => tools.get(name)!.handler(input, {}),
  };
}

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function createService(catalog = fakeCatalog()) {
  const home = mkdtempSync(path.join(tmpdir(), "connector-"));
  dirs.push(home);
  const service = new ConnectorService({
    froggHome: home,
    getPublicUrl: () => `${BASE}/mcp`,
    createMcpServer: async (grant) =>
      createConnectorMcpServer({
        catalog,
        scopes: grant.scopes,
        version: "test",
      }),
  });
  service.setEnabled(true);
  return { service, home };
}

async function call(service: ConnectorService, pathName: string, init: RequestInit = {}) {
  return service.handle(new Request(`${BASE}${pathName}`, init), BASE, pathName.split("?")[0]!);
}

function pkce() {
  const verifier = randomBytes(32).toString("base64url");
  const challenge = createHash("sha256").update(verifier).digest("base64url");
  return { verifier, challenge };
}

async function register(service: ConnectorService): Promise<string> {
  const res = await call(service, "/oauth/register", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ client_name: "Claude", redirect_uris: [REDIRECT] }),
  });
  expect(res.status).toBe(201);
  return ((await res.json()) as { client_id: string }).client_id;
}

async function authorizeAndApprove(
  service: ConnectorService,
  clientId: string,
  scope: string,
  approveScopes?: ConnectorScope[],
) {
  const { verifier, challenge } = pkce();
  const query = new URLSearchParams({
    response_type: "code",
    client_id: clientId,
    redirect_uri: REDIRECT,
    code_challenge: challenge,
    code_challenge_method: "S256",
    scope,
    state: "st8",
    resource: `${BASE}/mcp`,
  });
  const page = await call(service, `/oauth/authorize?${query}`);
  expect(page.status).toBe(200);
  const html = await page.text();
  const pending = service.getStatus().pendingConsents;
  expect(pending).toHaveLength(1);
  expect(html).toContain(pending[0]!.userCode);
  expect(service.respondToConsent(pending[0]!.consentId, true, approveScopes)).toBe(true);
  const status = (await (
    await call(service, `/oauth/authorize/status?consent=${pending[0]!.consentId}`)
  ).json()) as { redirectTo: string };
  const redirect = new URL(status.redirectTo);
  expect(redirect.searchParams.get("state")).toBe("st8");
  return { code: redirect.searchParams.get("code")!, verifier };
}

async function exchange(service: ConnectorService, form: Record<string, string>) {
  return call(service, "/oauth/token", {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams(form).toString(),
  });
}

async function mcp(service: ConnectorService, token: string, body: unknown) {
  return call(service, "/mcp", {
    method: "POST",
    headers: {
      authorization: `Bearer ${token}`,
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
    },
    body: JSON.stringify(body),
  });
}

async function listToolNames(service: ConnectorService, token: string) {
  const res = await mcp(service, token, {
    jsonrpc: "2.0",
    id: 1,
    method: "tools/list",
    params: {},
  });
  expect(res.status).toBe(200);
  const body = (await res.json()) as {
    result: {
      tools: Array<{ name: string; annotations?: Record<string, unknown> }>;
    };
  };
  return body.result.tools;
}

describe("connector OAuth broker", () => {
  it("serves discovery metadata", async () => {
    const { service } = createService();
    const prm = (await (
      await call(service, "/.well-known/oauth-protected-resource")
    ).json()) as Record<string, unknown>;
    expect(prm).toMatchObject({
      resource: `${BASE}/mcp`,
      authorization_servers: [BASE],
    });
    const as = (await (
      await call(service, "/.well-known/oauth-authorization-server")
    ).json()) as Record<string, unknown>;
    expect(as).toMatchObject({
      issuer: BASE,
      code_challenge_methods_supported: ["S256"],
      registration_endpoint: `${BASE}/oauth/register`,
    });
  });

  it("returns 401 with resource metadata when no token is presented", async () => {
    const { service } = createService();
    const res = await mcp(service, "nope", {});
    expect(res.status).toBe(401);
    expect(res.headers.get("www-authenticate")).toContain(
      `resource_metadata="${BASE}/.well-known/oauth-protected-resource"`,
    );
  });

  it("is invisible while disabled", async () => {
    const { service } = createService();
    service.setEnabled(false);
    expect((await call(service, "/.well-known/oauth-authorization-server")).status).toBe(404);
  });

  it("rejects non-https redirect URIs at registration", async () => {
    const { service } = createService();
    const res = await call(service, "/oauth/register", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ redirect_uris: ["http://evil.test/cb"] }),
    });
    expect(res.status).toBe(400);
  });

  it("requires PKCE S256", async () => {
    const { service } = createService();
    const clientId = await register(service);
    const res = await call(
      service,
      `/oauth/authorize?${new URLSearchParams({
        response_type: "code",
        client_id: clientId,
        redirect_uri: REDIRECT,
      })}`,
    );
    expect(res.status).toBe(302);
    expect(res.headers.get("location")).toContain("error=invalid_request");
  });

  it("runs the full read-scope flow, rotates refresh tokens and revokes", async () => {
    const { service, home } = createService();
    const clientId = await register(service);
    const { code, verifier } = await authorizeAndApprove(service, clientId, "read");

    const bad = await exchange(service, {
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      code_verifier: "x".repeat(43),
    });
    expect(bad.status).toBe(400);
    // The code was consumed by the failed attempt.
    const { code: code2, verifier: verifier2 } = await authorizeAndApprove(
      service,
      clientId,
      "read",
    );
    expect(verifier).not.toBe(verifier2);
    const ok = await exchange(service, {
      grant_type: "authorization_code",
      client_id: clientId,
      code: code2,
      code_verifier: verifier2,
      redirect_uri: REDIRECT,
    });
    expect(ok.status).toBe(200);
    const tokens = (await ok.json()) as {
      access_token: string;
      refresh_token: string;
      scope: string;
    };
    expect(tokens.scope).toBe("read");
    expect(readFileSync(path.join(home, "connector.json"), "utf8")).not.toContain(
      tokens.access_token,
    );

    const names = (await listToolNames(service, tokens.access_token)).map((tool) => tool.name);
    expect(names).toContain("approvals_inbox");
    expect(names).toContain("list_agents");
    expect(names).not.toContain("send_agent_prompt");
    expect(names.some((name) => name.startsWith("browser_") || name.includes("terminal"))).toBe(
      false,
    );

    const refreshed = await exchange(service, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: tokens.refresh_token,
    });
    expect(refreshed.status).toBe(200);
    const reused = await exchange(service, {
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: tokens.refresh_token,
    });
    expect(reused.status).toBe(400);
    const next = (await refreshed.json()) as { access_token: string };
    expect((await mcp(service, tokens.access_token, {})).status).toBe(401);

    const [client] = service.getStatus().clients;
    expect(client).toMatchObject({ clientName: "Claude", scopes: ["read"] });
    expect(service.revokeClient(client!.grantId)).toBe(true);
    expect((await mcp(service, next.access_token, {})).status).toBe(401);
  });

  it("lets the approver narrow operate to read", async () => {
    const { service } = createService();
    const clientId = await register(service);
    const { code, verifier } = await authorizeAndApprove(service, clientId, "operate", ["read"]);
    const res = await exchange(service, {
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      code_verifier: verifier,
    });
    expect(((await res.json()) as { scope: string }).scope).toBe("read");
  });

  it("serves relay-tunnelled frames", async () => {
    const { service } = createService();
    const frame = await service.handleRelayFrame({
      type: "http_request",
      id: "http_1",
      method: "GET",
      path: "/.well-known/oauth-authorization-server",
      baseUrl: BASE,
      headers: {},
      bodyBase64: null,
    });
    expect(frame.status).toBe(200);
    expect(JSON.parse(Buffer.from(frame.bodyBase64!, "base64").toString())).toMatchObject({
      issuer: BASE,
    });
  });
});

describe("connector toolset", () => {
  async function operateToken(service: ConnectorService) {
    const clientId = await register(service);
    const { code, verifier } = await authorizeAndApprove(service, clientId, "operate");
    const res = await exchange(service, {
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      code_verifier: verifier,
    });
    return ((await res.json()) as { access_token: string }).access_token;
  }

  it("annotates read-only and destructive tools", async () => {
    const { service } = createService();
    const tools = await listToolNames(service, await operateToken(service));
    const byName = new Map(tools.map((tool) => [tool.name, tool]));
    expect(byName.get("list_agents")?.annotations).toMatchObject({
      readOnlyHint: true,
    });
    expect(byName.get("send_agent_prompt")?.annotations).toMatchObject({
      readOnlyHint: false,
      destructiveHint: true,
    });
    expect(byName.has("create_terminal")).toBe(false);
    expect(byName.has("browser_click")).toBe(false);
  });

  it("changes_since and approvals_inbox summarise the host", async () => {
    const { service } = createService();
    const token = await operateToken(service);
    const since = new Date(Date.now() - 3_600_000).toISOString();
    const res = await mcp(service, token, {
      jsonrpc: "2.0",
      id: 2,
      method: "tools/call",
      params: { name: "changes_since", arguments: { since } },
    });
    const changes = (
      (await res.json()) as {
        result: {
          structuredContent: { agents: Array<{ id: string }>; cursor: string };
        };
      }
    ).result.structuredContent;
    expect(changes.agents.map((agent) => agent.id)).toEqual(["a1"]);
    expect(Date.parse(changes.cursor)).toBeGreaterThan(Date.parse(since));

    const inbox = await mcp(service, token, {
      jsonrpc: "2.0",
      id: 3,
      method: "tools/call",
      params: { name: "approvals_inbox", arguments: {} },
    });
    const body = (
      (await inbox.json()) as {
        result: {
          structuredContent: {
            permissions: unknown[];
            needsAttention: Array<{ id: string }>;
          };
        };
      }
    ).result.structuredContent;
    expect(body.permissions).toHaveLength(1);
    expect(body.needsAttention.map((agent) => agent.id)).toEqual(["a1"]);
  });
});
