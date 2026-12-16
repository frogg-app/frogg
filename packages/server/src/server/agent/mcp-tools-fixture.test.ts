import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import { SUPPORTED_PROTOCOL_VERSIONS } from "@modelcontextprotocol/sdk/types.js";

import { dispatchMcpMessage } from "./mcp-front-dispatch.js";
import { createAgentMcpServer, type AgentMcpServerOptions } from "./mcp-server.js";

/**
 * The Rust front answers `tools/list` from `apps/daemon-rs/src/mcp/tools.json`. This test
 * builds the catalog in each shape (top-level and agent-scoped callers, each optional tool
 * group alone) and checks the fixture matches. `FROGG_UPDATE_MCP_FIXTURE=1` rewrites it.
 */
const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/daemon-rs/src/mcp/tools.json",
);

interface ListedTool {
  name: string;
}

function createServer(options: Partial<AgentMcpServerOptions>) {
  return createAgentMcpServer({
    agentManager: {} as never,
    agentStorage: {} as never,
    providerSnapshotManager: {} as never,
    logger: createTestLogger(),
    ...options,
  });
}

async function listTools(options: Partial<AgentMcpServerOptions>): Promise<ListedTool[]> {
  const server = await createServer(options);
  const reply = (await dispatchMcpMessage(server, {
    jsonrpc: "2.0",
    id: 1,
    method: "tools/list",
    params: {},
  })) as { result: { tools: ListedTool[] } };
  return reply.result.tools;
}

function without(tools: ListedTool[], base: ListedTool[]): ListedTool[] {
  const names = new Set(base.map((t) => t.name));
  return tools.filter((t) => !names.has(t.name));
}

async function buildFixture() {
  const groups = {
    speak: { enableVoiceTools: true },
    browser: { browserToolsEnabled: true, browserToolsBroker: {} as never },
    todos: { projectTodos: {} as never },
    connectors: { connectors: {} as never },
  } satisfies Record<string, Partial<AgentMcpServerOptions>>;
  const shapes: Record<string, ListedTool[]> = {};
  const groupTools: Record<string, ListedTool[]> = {};
  for (const [shape, caller] of [
    ["top", {}],
    ["agent", { callerAgentId: "agent-1" }],
  ] as const) {
    const base = await listTools(caller);
    shapes[shape] = base;
    for (const [name, options] of Object.entries(groups)) {
      const tools = without(await listTools({ ...caller, ...options }), base);
      if (groupTools[name]) {
        expect(tools).toEqual(groupTools[name]);
      }
      groupTools[name] = tools;
    }
  }
  // An unknown protocol version gets the latest one back.
  const initialize = (await dispatchMcpMessage(await createServer({}), {
    jsonrpc: "2.0",
    id: 1,
    method: "initialize",
    params: {
      protocolVersion: "1999-01-01",
      capabilities: {},
      clientInfo: { name: "t", version: "1" },
    },
  })) as { result: unknown };
  return {
    initialize: initialize.result,
    protocolVersions: SUPPORTED_PROTOCOL_VERSIONS,
    ...shapes,
    groups: groupTools,
  };
}

describe("agent MCP tools/list fixture", () => {
  it("matches the Rust front's tools.json", async () => {
    const fixture = await buildFixture();
    const text = `${JSON.stringify(fixture, null, 2)}\n`;
    if (process.env.FROGG_UPDATE_MCP_FIXTURE === "1") {
      writeFileSync(FIXTURE, text);
    }
    expect(JSON.parse(readFileSync(FIXTURE, "utf8"))).toEqual(fixture);
  });
});
