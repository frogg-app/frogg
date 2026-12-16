// The Claude connector over the wire: the owner RPCs, the local `/connector` OAuth flow
// (registration, PKCE, consent approved from a paired session, token exchange, refresh) and
// the bearer-protected MCP endpoint. Node serves it in-process; with native agents
// (`FROGG_RS_NATIVE_AGENTS=1`, parity mode `rust:agents`) the Rust front does.
import { createHash, randomBytes } from "node:crypto";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

const REDIRECT = "http://127.0.0.1:9/callback";

interface McpReply {
  id?: number;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
}

describe("Claude connector", () => {
  let daemon: TestFroggDaemon;
  let client: DaemonClient;
  let base: string;

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({ agentClients: createTestAgentClients() });
    client = new DaemonClient({ url: `ws://127.0.0.1:${daemon.port}/ws`, messageQueueLimit: null });
    await client.connect();
    base = `http://127.0.0.1:${daemon.port}/connector`;
  }, 60_000);

  afterAll(async () => {
    await client?.close().catch(() => undefined);
    await daemon?.close();
  });

  const form = (body: Record<string, string>) =>
    fetch(`${base}/oauth/token`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams(body).toString(),
    });

  const mcp = async (token: string, body: unknown) => {
    const res = await fetch(`${base}/mcp`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${token}`,
        accept: "application/json, text/event-stream",
        "content-type": "application/json",
      },
      body: JSON.stringify(body),
    });
    return { status: res.status, body: (await res.json().catch(() => null)) as McpReply };
  };

  test("is off until the owner switches it on", async () => {
    const off = await fetch(`${base}/.well-known/oauth-protected-resource`);
    expect(off.status).toBe(404);
    expect(await off.json()).toEqual({ error: "Claude connector is disabled on this host" });
    const status = await client.getConnectorStatus();
    expect(status.error).toBeNull();
    expect(status.status).toEqual({ enabled: false, url: null, clients: [], pendingConsents: [] });
    const on = await client.updateConnector({ action: "set_enabled", enabled: true });
    expect(on.error).toBeNull();
    expect(on.status?.enabled).toBe(true);
  });

  test("OAuth with PKCE, consent from a paired session, then MCP", async () => {
    const meta = await fetch(
      `http://127.0.0.1:${daemon.port}/.well-known/oauth-authorization-server/connector`,
    );
    expect(meta.status).toBe(200);
    const metadata = (await meta.json()) as Record<string, unknown>;
    expect(metadata.issuer).toBe(base);
    expect(metadata.code_challenge_methods_supported).toEqual(["S256"]);

    const registered = await fetch(`${base}/oauth/register`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ client_name: "E2E Claude", redirect_uris: [REDIRECT] }),
    });
    expect(registered.status).toBe(201);
    const clientId = ((await registered.json()) as { client_id: string }).client_id;

    const verifier = randomBytes(32).toString("base64url");
    const challenge = createHash("sha256").update(verifier).digest("base64url");
    const query = new URLSearchParams({
      client_id: clientId,
      redirect_uri: REDIRECT,
      response_type: "code",
      code_challenge: challenge,
      code_challenge_method: "S256",
      scope: "read operate",
      state: "s1",
    });
    const page = await fetch(`${base}/oauth/authorize?${query}`);
    expect(page.status).toBe(200);
    expect(page.headers.get("x-frame-options")).toBe("DENY");
    const html = await page.text();

    const pending = (await client.getConnectorStatus()).status?.pendingConsents ?? [];
    expect(pending).toHaveLength(1);
    expect(pending[0]).toMatchObject({ clientName: "E2E Claude", scopes: ["read", "operate"] });
    expect(html).toContain(pending[0]!.userCode);

    // Approve with read only: the approver narrows the grant.
    const approved = await client.updateConnector({
      action: "respond_consent",
      consentId: pending[0]!.consentId,
      approve: true,
      scopes: ["read"],
    });
    expect(approved.error).toBeNull();
    const again = await client.updateConnector({
      action: "respond_consent",
      consentId: pending[0]!.consentId,
      approve: true,
    });
    expect(again.error).toBe("That connection request has expired or was already answered");

    const polled = (await (
      await fetch(`${base}/oauth/authorize/status?consent=${pending[0]!.consentId}`)
    ).json()) as { status: string; redirectTo: string };
    expect(polled.status).toBe("approved");
    const redirect = new URL(polled.redirectTo);
    expect(`${redirect.origin}${redirect.pathname}`).toBe(REDIRECT);
    expect(redirect.searchParams.get("state")).toBe("s1");
    const code = redirect.searchParams.get("code")!;

    const exchanged = await form({
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      code_verifier: verifier,
      redirect_uri: REDIRECT,
    });
    expect(exchanged.status).toBe(200);
    const tokens = (await exchanged.json()) as Record<string, unknown>;
    expect(tokens).toMatchObject({ token_type: "Bearer", expires_in: 3600, scope: "read" });
    const reused = await form({
      grant_type: "authorization_code",
      client_id: clientId,
      code,
      code_verifier: verifier,
    });
    expect(reused.status).toBe(400);

    const unauthorised = await fetch(`${base}/mcp`, { method: "POST" });
    expect(unauthorised.status).toBe(401);
    expect(unauthorised.headers.get("www-authenticate")).toContain(
      `resource_metadata="${base}/.well-known/oauth-protected-resource"`,
    );

    const access = tokens.access_token as string;
    const init = await mcp(access, {
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-06-18",
        capabilities: {},
        clientInfo: { name: "e2e", version: "1" },
      },
    });
    expect(init.status).toBe(200);
    expect(init.body.result).toMatchObject({
      protocolVersion: "2025-06-18",
      serverInfo: { name: "frogg", title: "Frogg" },
    });

    const listed = await mcp(access, { jsonrpc: "2.0", id: 2, method: "tools/list" });
    const tools = (listed.body.result?.tools ?? []) as Array<{ name: string }>;
    const names = tools.map((t) => t.name);
    expect(names).toContain("approvals_inbox");
    expect(names).toContain("list_agents");
    expect(names).not.toContain("send_agent_prompt");
    expect(names.some((n) => n.startsWith("browser_") || n.includes("terminal"))).toBe(false);

    const agents = await mcp(access, {
      jsonrpc: "2.0",
      id: 3,
      method: "tools/call",
      params: { name: "list_agents", arguments: {} },
    });
    expect(agents.body.result?.structuredContent).toMatchObject({ agents: [] });
    const inbox = await mcp(access, {
      jsonrpc: "2.0",
      id: 4,
      method: "tools/call",
      params: { name: "approvals_inbox", arguments: {} },
    });
    expect(inbox.body.result?.structuredContent).toEqual({ permissions: [], needsAttention: [] });
    const denied = await mcp(access, {
      jsonrpc: "2.0",
      id: 5,
      method: "tools/call",
      params: { name: "send_agent_prompt", arguments: { agentId: "a", prompt: "p" } },
    });
    expect(denied.body.result).toMatchObject({ isError: true });

    // Refresh rotates both tokens.
    const refreshed = await form({
      grant_type: "refresh_token",
      client_id: clientId,
      refresh_token: tokens.refresh_token as string,
    });
    expect(refreshed.status).toBe(200);
    const next = (await refreshed.json()) as { access_token: string };
    expect((await mcp(access, { jsonrpc: "2.0", id: 6, method: "ping" })).status).toBe(401);
    expect((await mcp(next.access_token, { jsonrpc: "2.0", id: 7, method: "ping" })).status).toBe(
      200,
    );

    // The owner sees and revokes the client.
    const status = await client.getConnectorStatus();
    const clients = status.status?.clients ?? [];
    expect(clients).toHaveLength(1);
    expect(clients[0]).toMatchObject({ clientName: "E2E Claude", scopes: ["read"] });
    const revoked = await client.updateConnector({
      action: "revoke_client",
      grantId: clients[0]!.grantId,
    });
    expect(revoked.error).toBeNull();
    expect(revoked.status?.clients).toEqual([]);
    expect((await mcp(next.access_token, { jsonrpc: "2.0", id: 8, method: "ping" })).status).toBe(
      401,
    );
  });
});
