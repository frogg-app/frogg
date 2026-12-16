// `/mcp/agents` transport and auth over the wire. The same contract holds whether Node serves
// the endpoint or the Rust front does (`FROGG_RS_NATIVE_MCP=1`, parity mode `rust:mcp`).
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { hashDaemonPassword } from "../auth.js";
import { createClaimStore } from "../claim-store.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

const PASSWORD = "mcp-endpoint-e2e-password";

describe("agent MCP endpoint", () => {
  let daemon: TestFroggDaemon;
  let url: string;
  // A paired operator device: a credential the front can check itself, so under
  // FROGG_RS_NATIVE_MCP these requests are served by Rust end to end.
  let operator: string;

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({
      listen: "127.0.0.1",
      auth: { password: hashDaemonPassword(PASSWORD) },
    });
    url = `http://127.0.0.1:${daemon.port}/mcp/agents`;
    operator = createClaimStore(daemon.froggHome).mintPrincipal({
      label: "mcp-e2e",
      role: "operator",
    }).credential;
  }, 60_000);

  afterAll(async () => {
    await daemon?.close();
  });

  const post = (body: unknown, headers: Record<string, string> = {}) =>
    fetch(url, {
      method: "POST",
      headers: {
        authorization: `Bearer ${operator}`,
        accept: "application/json, text/event-stream",
        "content-type": "application/json",
        ...headers,
      },
      body: typeof body === "string" ? body : JSON.stringify(body),
    });

  test("refuses callers without a valid credential", async () => {
    const missing = await fetch(url, { method: "POST" });
    expect(missing.status).toBe(401);
    expect(await missing.json()).toEqual({ error: "Unauthorized" });
    const wrong = await post({}, { authorization: "Bearer nope" });
    expect(wrong.status).toBe(401);
  });

  test("paired devices: operator admitted, viewer refused with 403", async () => {
    const store = createClaimStore(daemon.froggHome);
    const operatorDevice = store.mintPrincipal({ label: "mcp-op", role: "operator" });
    const viewer = store.mintPrincipal({ label: "mcp-viewer", role: "viewer" });
    const ok = await post(
      { jsonrpc: "2.0", id: 1, method: "ping" },
      {
        authorization: `Bearer ${operatorDevice.credential}`,
      },
    );
    expect(ok.status).toBe(200);
    const refused = await post(
      { jsonrpc: "2.0", id: 1, method: "ping" },
      {
        authorization: `Bearer ${viewer.credential}`,
      },
    );
    expect(refused.status).toBe(403);
    expect(await refused.json()).toEqual({ error: "Unauthorized" });
  });

  test("answers transport errors like the SDK transport", async () => {
    const get = await fetch(url, { headers: { authorization: `Bearer ${operator}` } });
    expect(get.status).toBe(405);
    expect(await get.json()).toEqual({
      jsonrpc: "2.0",
      error: { code: -32000, message: "Method not allowed" },
      id: null,
    });
    const notAcceptable = await post(
      { jsonrpc: "2.0", id: 1, method: "ping" },
      { accept: "application/json" },
    );
    expect(notAcceptable.status).toBe(406);
    const notification = await post({ jsonrpc: "2.0", method: "notifications/initialized" });
    expect(notification.status).toBe(202);
  });

  test("ping replies over SSE", async () => {
    const res = await post({ jsonrpc: "2.0", id: 7, method: "ping" });
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain("text/event-stream");
    const text = await res.text();
    expect(text).toContain("event: message");
    const data = text
      .split("\n")
      .find((line) => line.startsWith("data: "))!
      .slice("data: ".length);
    expect(JSON.parse(data)).toEqual({ jsonrpc: "2.0", id: 7, result: {} });
  });

  test.each([
    ["an operator device", () => operator],
    ["the daemon password", () => PASSWORD],
  ])(
    "an MCP client with %s initializes, lists tools and calls one",
    async (_name, credential) => {
      const client = new Client({ name: "mcp-endpoint-e2e", version: "1.0.0" });
      await client.connect(
        new StreamableHTTPClientTransport(new URL(url), {
          requestInit: { headers: { Authorization: `Bearer ${credential()}` } },
        }),
      );
      try {
        expect(client.getServerVersion()).toEqual({ name: "agent-mcp", version: "2.0.0" });
        const { tools } = await client.listTools();
        const names = tools.map((tool) => tool.name);
        expect(names).toContain("create_agent");
        expect(names).toContain("get_agent_status");
        const result = await client.callTool({
          name: "get_agent_status",
          arguments: { agentId: "00000000-0000-4000-8000-000000000000" },
        });
        expect(result.isError).toBe(true);
      } finally {
        await client.close();
      }
    },
    60_000,
  );
});
