import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { SUPPORTED_PROTOCOL_VERSIONS } from "@modelcontextprotocol/sdk/types.js";
import { describe, expect, it } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import { dispatchMcpMessage } from "../agent/mcp-front-dispatch.js";
import { createFroggToolCatalog } from "../agent/tools/frogg-tools.js";
import { createConnectorMcpServer } from "./connector-mcp-server.js";
import type { ConnectorScope } from "./connector-store.js";

/**
 * The Rust front serves the connector MCP endpoint under FROGG_RS_NATIVE_AGENTS and answers
 * `initialize` and `tools/list` from `apps/daemon-rs/src/connector/tools.json`. This test builds
 * the connector server per grant scope set from the real top-level catalog and checks the
 * fixture matches. `FROGG_UPDATE_MCP_FIXTURE=1` rewrites it.
 */
const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/daemon-rs/src/connector/tools.json",
);

const SCOPE_SETS: Record<string, ConnectorScope[]> = {
  read: ["read"],
  operate: ["operate"],
  "read operate": ["read", "operate"],
};

function createServer(scopes: ConnectorScope[]) {
  const catalog = createFroggToolCatalog({
    agentManager: {} as never,
    agentStorage: {} as never,
    providerSnapshotManager: {} as never,
    logger: createTestLogger(),
  });
  return createConnectorMcpServer({
    catalog,
    scopes,
    version: "FIXTURE",
    todoHost: { listProjects: async () => [], todos: {} as never },
  });
}

async function buildFixture() {
  const tools: Record<string, unknown> = {};
  for (const [key, scopes] of Object.entries(SCOPE_SETS)) {
    const reply = (await dispatchMcpMessage(createServer(scopes), {
      jsonrpc: "2.0",
      id: 1,
      method: "tools/list",
      params: {},
    })) as { result: { tools: unknown[] } };
    tools[key] = reply.result.tools;
  }
  const initialize = (await dispatchMcpMessage(createServer(["read"]), {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "1999-01-01",
      capabilities: {},
      clientInfo: { name: "t", version: "1" },
    },
  })) as { result: unknown };
  return { initialize: initialize.result, protocolVersions: SUPPORTED_PROTOCOL_VERSIONS, tools };
}

describe("connector MCP tools/list fixture", () => {
  it("matches the Rust front's connector/tools.json", async () => {
    const fixture = await buildFixture();
    const text = `${JSON.stringify(fixture, null, 2)}\n`;
    if (process.env.FROGG_UPDATE_MCP_FIXTURE === "1") {
      writeFileSync(FIXTURE, text);
    }
    expect(JSON.parse(readFileSync(FIXTURE, "utf8"))).toEqual(fixture);
  });
});
