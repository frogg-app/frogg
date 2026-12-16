import os from "node:os";
import path from "node:path";
import { execSync } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { experimental_createMCPClient } from "ai";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { z } from "zod";

import { deriveAgentMcpToken } from "../auth.js";
import { AGENT_WAIT_TIMEOUT_MS } from "./mcp-shared.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { DaemonClient } from "../test-utils/daemon-client.js";
import type { AgentClient, AgentProvider, AgentSessionConfig } from "./agent-sdk-types.js";
import { PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";

interface StructuredContent {
  [key: string]: unknown;
}

interface McpToolResult {
  structuredContent?: StructuredContent;
  content?: Array<{ structuredContent?: StructuredContent } | StructuredContent>;
  isError?: boolean;
}

interface McpClient {
  callTool: (input: { name: string; args?: StructuredContent }) => Promise<McpToolResult>;
  close: () => Promise<void>;
}

function str(val: unknown): string {
  return z.string().parse(val);
}

function recordArr(val: unknown): StructuredContent[] {
  return z.array(z.record(z.string(), z.unknown())).parse(val);
}

function expectAgentFeatureValue(snapshot: StructuredContent, featureId: string, value: unknown) {
  expect(recordArr(snapshot.features)).toEqual(
    expect.arrayContaining([
      expect.objectContaining({
        id: featureId,
        value,
      }),
    ]),
  );
}

function strArrOptional(val: unknown): string[] | undefined {
  return z.array(z.string()).optional().parse(val);
}

function formatHostForHttpUrl(host: string): string {
  return host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
}

/** The caller is bound into the injected bearer, so the URL carries no agent id. */
function buildExpectedAgentMcpUrl(params: { host: string; port: number }): string {
  return new URL(
    "/mcp/agents",
    `http://${formatHostForHttpUrl(params.host)}:${params.port}`,
  ).toString();
}

function getStructuredContent(result: McpToolResult): StructuredContent | null {
  if (result.structuredContent && typeof result.structuredContent === "object") {
    return result.structuredContent;
  }
  const content = result.content?.[0];
  if (content && typeof content === "object" && "structuredContent" in content) {
    if (content.structuredContent) {
      return content.structuredContent;
    }
  }
  if (content && typeof content === "object") {
    return content;
  }
  return null;
}

/**
 * Top-level calls carry the daemon's capability token; agent-scoped calls carry a token bound to
 * that agent, the way an injected agent session authenticates.
 */
async function createMcpClient(url: string, callerAgentId?: string): Promise<McpClient> {
  const secret = daemonHandle.daemon.agentManager.getMcpAuthToken()!;
  const token = callerAgentId ? deriveAgentMcpToken(secret, callerAgentId) : secret;
  const transport = new StreamableHTTPClientTransport(new URL(url), {
    requestInit: { headers: { Authorization: `Bearer ${token}` } },
  });
  const rawClient = await experimental_createMCPClient({ transport });
  const boundCallTool: McpClient["callTool"] = Reflect.get(rawClient, "callTool").bind(rawClient);
  return { callTool: boundCallTool, close: () => rawClient.close() };
}

async function callToolStructured(
  client: McpClient,
  name: string,
  args?: StructuredContent,
): Promise<StructuredContent> {
  const result = await client.callTool({ name, args: args ?? {} });
  const payload = getStructuredContent(result);
  if (!payload) {
    throw new Error(`${name} returned no structured payload`);
  }
  return payload;
}

async function expectToolError(
  client: McpClient,
  name: string,
  args: StructuredContent,
  pattern: RegExp,
): Promise<void> {
  const result = await client.callTool({ name, args });
  expect(result.isError).toBe(true);
  const contentItem = result.content?.[0];
  const contentText: string | undefined =
    contentItem != null && typeof contentItem === "object"
      ? Reflect.get(contentItem, "text")
      : undefined;
  expect(contentText ?? "").toMatch(pattern);
}

async function sleep(ms: number): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor<T>(options: {
  timeoutMs: number;
  intervalMs?: number;
  check: () => Promise<T | null> | T | null;
  label: string;
}): Promise<T> {
  const start = Date.now();
  while (Date.now() - start < options.timeoutMs) {
    const result = await options.check();
    if (result !== null) {
      return result;
    }
    await sleep(options.intervalMs ?? 50);
  }
  throw new Error(`Timed out after ${options.timeoutMs}ms waiting for ${options.label}`);
}

/**
 * Under the Rust front with native agents and MCP, the agent tools create and drive agents
 * in the Rust hub, so agent state is read the way a client reads it, not from Node's manager.
 */
const nativeAgentTools =
  Boolean(process.env.FROGG_TEST_RS_FRONT) &&
  process.env.FROGG_RS_NATIVE_AGENTS === "1" &&
  process.env.FROGG_RS_NATIVE_MCP === "1";

interface AgentView {
  labels?: Record<string, string>;
  model?: string | null;
  title?: string | null;
}

async function fetchAgentView(agentId: string): Promise<AgentView | null> {
  if (!nativeAgentTools) {
    const snapshot = daemonHandle.daemon.agentManager.getAgent(agentId);
    const stored = await daemonHandle.daemon.agentStorage.get(agentId);
    return snapshot
      ? { labels: snapshot.labels, model: snapshot.config.model, title: stored?.title ?? null }
      : null;
  }
  const client = new DaemonClient({ url: `ws://127.0.0.1:${daemonHandle.port}/ws` });
  await client.connect();
  try {
    const fetched = await client.fetchAgent(agentId);
    return fetched
      ? { labels: fetched.agent.labels, model: fetched.agent.model, title: fetched.agent.title }
      : null;
  } finally {
    await client.close();
  }
}

let tempRoot: string;
let daemonHandle: TestFroggDaemon;
let topLevelClient: McpClient;
let agentScopedClient: McpClient;
let parentAgentId: string;
let parentAgentCwd: string;
let worktreeRepoCwd: string;
let launchConfigsByProvider: Record<AgentProvider, AgentSessionConfig[]>;

function createRecordingAgentClients(): Record<AgentProvider, AgentClient> {
  const baseClients = createTestAgentClients();
  launchConfigsByProvider = {};
  const wrappedClients: Record<AgentProvider, AgentClient> = {};

  for (const [provider, client] of Object.entries(baseClients)) {
    const launchConfigs: AgentSessionConfig[] = [];
    launchConfigsByProvider[provider] = launchConfigs;
    const wrappedClient: AgentClient = {
      provider: client.provider,
      capabilities: client.capabilities,
      createSession: async (config, launchContext, options) => {
        launchConfigs.push(config);
        return await client.createSession(config, launchContext, options);
      },
      resumeSession: async (handle, overrides, launchContext) =>
        await client.resumeSession(handle, overrides, launchContext),
      fetchCatalog: async (options) => await client.fetchCatalog(options),
      isAvailable: async () => await client.isAvailable(),
    };
    if (client.resolveCreateConfig) {
      wrappedClient.resolveCreateConfig = (input) => client.resolveCreateConfig!(input);
    }
    if (client.isCreateConfigUnattended) {
      wrappedClient.isCreateConfigUnattended = (input) => client.isCreateConfigUnattended!(input);
    }
    if (client.listCommands) {
      wrappedClient.listCommands = async (config) => await client.listCommands!(config);
    }
    if (client.listFeatures) {
      wrappedClient.listFeatures = async (config) => await client.listFeatures!(config);
    }
    if (client.listImportableSessions) {
      wrappedClient.listImportableSessions = async (options) =>
        await client.listImportableSessions!(options);
    }
    if (client.importSession) {
      wrappedClient.importSession = async (input, context) =>
        await client.importSession!(input, context);
    }
    wrappedClients[provider] = wrappedClient;
  }

  return wrappedClients;
}

/** create_agent only launches into registered projects; register them as a client would. */
async function registerProjects(...cwds: string[]): Promise<void> {
  const client = new DaemonClient({
    url: `ws://127.0.0.1:${daemonHandle.port}/ws`,
  });
  await client.connect();
  try {
    for (const cwd of cwds) await client.addProject(cwd);
  } finally {
    await client.close();
  }
}

async function makeCwd(prefix: string): Promise<string> {
  const cwd = await mkdtemp(path.join(tempRoot, `${prefix}-`));
  if (daemonHandle) await registerProjects(cwd);
  return cwd;
}

async function createTopLevelAgent(args?: Partial<StructuredContent>): Promise<string> {
  const cwd = typeof args?.cwd === "string" ? args.cwd : await makeCwd("agent-cwd");
  const { cwd: _cwd, ...rest } = args ?? {};
  const payload = await callToolStructured(topLevelClient, "create_agent", {
    relationship: { kind: "detached" },
    workspace: { kind: "create", source: { kind: "directory", path: cwd } },
    title: "Parity agent",
    provider: "claude/claude-test-model",
    initialPrompt: "say done and stop",
    settings: { modeId: "bypassPermissions" },
    background: true,
    ...rest,
  });
  return str(payload.agentId);
}

async function createChildAgent(args?: Partial<StructuredContent>): Promise<string> {
  const payload = await callToolStructured(agentScopedClient, "create_agent", {
    relationship: { kind: "subagent" },
    workspace: { kind: "current" },
    title: "Parity child",
    provider: "claude/claude-test-model",
    initialPrompt: "say done and stop",
    notifyOnFinish: false,
    ...args,
  });
  return str(payload.agentId);
}

async function archiveAgentIfPresent(agentId: string | null | undefined): Promise<void> {
  if (!agentId) {
    return;
  }
  try {
    await topLevelClient.callTool({ name: "archive_agent", args: { agentId } });
  } catch {
    // ignore cleanup errors
  }
}

async function killTerminalIfPresent(terminalId: string | null | undefined): Promise<void> {
  if (!terminalId) {
    return;
  }
  try {
    await agentScopedClient.callTool({
      name: "kill_terminal",
      args: { terminalId },
    });
  } catch {
    // ignore cleanup errors
  }
}

async function archiveWorkspaceIfPresent(workspaceId: string | null): Promise<void> {
  if (!workspaceId) return;
  try {
    await topLevelClient.callTool({
      name: "archive_workspace",
      args: { workspaceId },
    });
  } catch {
    // ignore cleanup errors
  }
}

beforeAll(async () => {
  tempRoot = await mkdtemp(path.join(os.tmpdir(), "mcp-parity-e2e-"));
  parentAgentCwd = await makeCwd("parent-agent-cwd");
  worktreeRepoCwd = await makeCwd("worktree-repo");

  daemonHandle = await createTestFroggDaemon({
    agentClients: createRecordingAgentClients(),
  });
  await registerProjects(parentAgentCwd, worktreeRepoCwd);
  topLevelClient = await createMcpClient(`http://127.0.0.1:${daemonHandle.port}/mcp/agents`);

  const parentPayload = await callToolStructured(topLevelClient, "create_agent", {
    relationship: { kind: "detached" },
    workspace: {
      kind: "create",
      source: { kind: "directory", path: parentAgentCwd },
    },
    title: "MCP parity parent",
    provider: "claude/claude-test-model",
    initialPrompt: "say done and stop",
    settings: { modeId: "bypassPermissions" },
    background: true,
  });
  parentAgentId = str(parentPayload.agentId);

  agentScopedClient = await createMcpClient(
    `http://127.0.0.1:${daemonHandle.port}/mcp/agents`,
    parentAgentId,
  );

  execSync("git init -b main", { cwd: worktreeRepoCwd, stdio: "pipe" });
  execSync("git config user.email 'test@example.com'", {
    cwd: worktreeRepoCwd,
    stdio: "pipe",
  });
  execSync("git config user.name 'Test User'", {
    cwd: worktreeRepoCwd,
    stdio: "pipe",
  });
  await writeFile(path.join(worktreeRepoCwd, "README.md"), "# repo\n", "utf8");
  execSync("git add README.md", { cwd: worktreeRepoCwd, stdio: "pipe" });
  execSync("git -c commit.gpgsign=false commit -m 'init'", {
    cwd: worktreeRepoCwd,
    stdio: "pipe",
  });
}, 30_000);

afterAll(async () => {
  await archiveAgentIfPresent(parentAgentId);
  await agentScopedClient?.close();
  await topLevelClient?.close();
  await daemonHandle?.close();
  await rm(tempRoot, { recursive: true, force: true });
});

describe("Suite A: Core Fixes", () => {
  test("AGENT_WAIT_TIMEOUT_MS is 30000", () => {
    expect(AGENT_WAIT_TIMEOUT_MS).toBe(30_000);
  });

  test("create_agent with callerAgentId sets the parent agent label", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createChildAgent();
      const snapshot = await fetchAgentView(agentId);
      expect(snapshot?.labels).toMatchObject({
        [PARENT_AGENT_ID_LABEL]: parentAgentId,
      });
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("create_agent with detached relationship omits the parent agent label", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createChildAgent({ relationship: { kind: "detached" } });
      const snapshot = await fetchAgentView(agentId);
      expect(snapshot?.labels?.[PARENT_AGENT_ID_LABEL]).toBeUndefined();
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("agentManager.createAgent injects frogg MCP using the daemon listen target", async () => {
    let agentId: string | null = null;
    try {
      const listenTarget = daemonHandle.daemon.getListenTarget();
      expect(listenTarget?.type).toBe("tcp");
      const cwd = await makeCwd("manager-direct-agent-cwd");

      const snapshot = await daemonHandle.daemon.agentManager.createAgent(
        {
          provider: "claude",
          cwd,
          title: "Manager direct parity agent",
          modeId: "bypassPermissions",
        },
        undefined,
        { workspaceId: undefined },
      );
      agentId = snapshot.id;

      const expectedUrl = buildExpectedAgentMcpUrl({
        host: listenTarget!.host,
        port: listenTarget!.port,
      });

      const launchConfig = launchConfigsByProvider.claude
        ?.toReversed()
        .find((config) => config.cwd === cwd);
      expect(launchConfig?.mcpServers).toMatchObject({
        frogg: {
          type: "http",
          url: expectedUrl,
          headers: { Authorization: expect.stringMatching(/^Bearer fam1\./) },
        },
      });
      expect(snapshot.config.mcpServers?.frogg).toBeUndefined();

      const liveAgent = daemonHandle.daemon.agentManager.getAgent(agentId);
      expect(liveAgent?.config.mcpServers?.frogg).toBeUndefined();
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("create_agent accepts provider/model syntax", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent({
        provider: "claude/claude-test-model",
      });
      const snapshot = await fetchAgentView(agentId);
      expect(snapshot?.model).toBe("claude-test-model");
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  // Rust providers expose no feature descriptors yet (snapshot `features`).
  test.skipIf(nativeAgentTools)("create_agent accepts provider features over MCP", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent({
        settings: { features: { test_feature: true } },
      });
      const internalSnapshot = daemonHandle.daemon.agentManager.getAgent(agentId);
      expect(internalSnapshot?.config.featureValues).toEqual({
        test_feature: true,
      });

      const status = await callToolStructured(topLevelClient, "get_agent_status", { agentId });
      const snapshot = z.record(z.string(), z.unknown()).parse(status.snapshot);
      expectAgentFeatureValue(snapshot, "test_feature", true);
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  // Rust providers expose no feature descriptors yet (snapshot `features`).
  test.skipIf(nativeAgentTools)(
    "agent-scoped create_agent accepts provider features over MCP",
    async () => {
      let agentId: string | null = null;
      try {
        agentId = await createChildAgent({
          provider: "claude/claude-test-model",
          settings: { features: { test_feature: true } },
        });
        const internalSnapshot = daemonHandle.daemon.agentManager.getAgent(agentId);
        expect(internalSnapshot?.config.featureValues).toEqual({
          test_feature: true,
        });

        const status = await callToolStructured(topLevelClient, "get_agent_status", { agentId });
        const snapshot = z.record(z.string(), z.unknown()).parse(status.snapshot);
        expectAgentFeatureValue(snapshot, "test_feature", true);
      } finally {
        await archiveAgentIfPresent(agentId);
      }
    },
  );

  // Rust providers expose no feature descriptors yet (snapshot `features`).
  test.skipIf(nativeAgentTools)("update_agent updates provider features over MCP", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent({
        settings: { features: { test_feature: false } },
      });
      const updated = await callToolStructured(topLevelClient, "update_agent", {
        agentId,
        settings: { features: { test_feature: true } },
      });
      expect(updated.success).toBe(true);
      const internalSnapshot = daemonHandle.daemon.agentManager.getAgent(agentId);
      expect(internalSnapshot?.config.featureValues).toEqual({
        test_feature: true,
      });

      const status = await callToolStructured(topLevelClient, "get_agent_status", { agentId });
      const snapshot = z.record(z.string(), z.unknown()).parse(status.snapshot);
      expectAgentFeatureValue(snapshot, "test_feature", true);
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("inspect_provider returns draft provider features over MCP", async () => {
    const payload = await callToolStructured(topLevelClient, "inspect_provider", {
      provider: "claude",
      cwd: parentAgentCwd,
      settings: {
        model: "claude-test-model",
        features: { test_feature: true },
      },
    });

    expect(payload.provider).toBe("claude");
    expect(payload.selectedModel).toBe("claude-test-model");
    expect(recordArr(payload.features)).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          type: "toggle",
          id: "test_feature",
          value: true,
        }),
      ]),
    );
  });

  test("create_agent accepts labels param", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent({ labels: { team: "infra" } });
      const snapshot = await fetchAgentView(agentId);
      expect(snapshot?.labels).toMatchObject({ team: "infra" });
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("archive_agent archives an agent", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent();
      const archivedAgentId = agentId;
      await callToolStructured(topLevelClient, "archive_agent", { agentId });
      agentId = null;

      const agents = daemonHandle.daemon.agentManager.listAgents();
      expect(agents.some((agent) => agent.id === archivedAgentId)).toBe(false);
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("an agent a client created is visible to and driven by MCP tools", async () => {
    const cwd = await makeCwd("client-agent");
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${daemonHandle.port}/ws`,
    });
    await client.connect();
    try {
      const agent = await client.createAgent({
        provider: "claude",
        model: "claude-test-model",
        cwd,
        title: "Client agent",
      });
      const status = await callToolStructured(topLevelClient, "get_agent_status", {
        agentId: agent.id,
      });
      expect(status.status).toBe("idle");
      expect((status.snapshot as StructuredContent).id).toBe(agent.id);
      const mode = await callToolStructured(topLevelClient, "set_agent_mode", {
        agentId: agent.id,
        modeId: "plan",
      });
      expect(mode).toEqual({ success: true, newMode: "plan" });
      const cancelled = await callToolStructured(topLevelClient, "cancel_agent", {
        agentId: agent.id,
      });
      expect(cancelled).toEqual({ success: false });
      expect(
        await callToolStructured(topLevelClient, "archive_agent", {
          agentId: agent.id,
        }),
      ).toEqual({ success: true });
      const archived = await client.fetchAgent(agent.id);
      expect(archived?.agent.archivedAt).toBeTruthy();
    } finally {
      await client.close();
    }
  });

  test("an agent created over MCP is visible to clients and listed by list_agents", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent({ title: "Listed parity agent" });
      const view = await fetchAgentView(agentId);
      expect(view?.title).toBe("Listed parity agent");
      const listed = await callToolStructured(topLevelClient, "list_agents", {});
      expect(recordArr(listed.agents).map((agent) => agent.id)).toContain(agentId);
      const activity = await callToolStructured(topLevelClient, "get_agent_activity", {
        agentId,
      });
      expect(activity.agentId).toBe(agentId);
      expect(str(activity.content)).toMatch(/^Showing all \d+ activit/);
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  // Native hub only: the notice is a row in the caller's timeline there.
  test.runIf(nativeAgentTools)("a subagent's finish notice reaches the calling agent", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createChildAgent({ notifyOnFinish: true, title: "Notifying child" });
      const childId = agentId;
      const client = new DaemonClient({ url: `ws://127.0.0.1:${daemonHandle.port}/ws` });
      await client.connect();
      try {
        await waitFor({
          timeoutMs: 15_000,
          intervalMs: 100,
          label: "finish notice in the parent timeline",
          check: async () => {
            const timeline = await client.fetchAgentTimeline(parentAgentId, { limit: 50 });
            const texts = timeline.entries.map((entry) => JSON.stringify(entry.item));
            return texts.some((text) =>
              text.includes(`Agent ${childId} (Notifying child) finished.`),
            )
              ? true
              : null;
          },
        });
      } finally {
        await client.close();
      }
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });

  test("update_agent updates name and labels", async () => {
    let agentId: string | null = null;
    try {
      agentId = await createTopLevelAgent();
      await callToolStructured(topLevelClient, "update_agent", {
        agentId,
        name: "Renamed parity agent",
        labels: { team: "infra", surface: "mcp" },
      });

      const snapshot = await fetchAgentView(agentId);
      expect(snapshot?.title).toBe("Renamed parity agent");
      expect(snapshot?.labels).toMatchObject({
        team: "infra",
        surface: "mcp",
      });
    } finally {
      await archiveAgentIfPresent(agentId);
    }
  });
});

describe("Suite B: Terminal Tools", () => {
  test("create_terminal and list_terminals", async () => {
    let terminalId: string | null = null;
    try {
      const created = await callToolStructured(agentScopedClient, "create_terminal", {
        name: "Parity terminal",
      });
      terminalId = str(created.id);

      const listed = await callToolStructured(agentScopedClient, "list_terminals");
      const terminals = recordArr(listed.terminals);
      expect(terminals).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            id: terminalId,
            name: "Parity terminal",
            cwd: parentAgentCwd,
          }),
        ]),
      );
    } finally {
      await killTerminalIfPresent(terminalId);
    }
  });

  test("send_terminal_keys and capture_terminal", async () => {
    let terminalId: string | null = null;
    try {
      const created = await callToolStructured(agentScopedClient, "create_terminal", {
        name: "Parity capture terminal",
      });
      terminalId = str(created.id);

      await callToolStructured(agentScopedClient, "send_terminal_keys", {
        terminalId,
        keys: "echo hello\r",
        literal: true,
      });
      await sleep(500);

      const captured = await waitFor({
        timeoutMs: 10_000,
        intervalMs: 100,
        label: "terminal output to contain hello",
        check: async () => {
          const payload = await callToolStructured(agentScopedClient, "capture_terminal", {
            terminalId,
            scrollback: true,
          });
          const lines = strArrOptional(payload.lines) ?? [];
          return lines.some((line) => line.includes("hello")) ? payload : null;
        },
      });

      expect(captured.lines).toEqual(expect.arrayContaining([expect.stringContaining("hello")]));
    } finally {
      await killTerminalIfPresent(terminalId);
    }
  });

  test("kill_terminal removes terminal", async () => {
    let terminalId: string | null = null;
    try {
      const created = await callToolStructured(agentScopedClient, "create_terminal", {
        name: "Parity kill terminal",
      });
      terminalId = str(created.id);

      await callToolStructured(agentScopedClient, "kill_terminal", {
        terminalId,
      });
      terminalId = null;

      const listed = await waitFor({
        timeoutMs: 5_000,
        intervalMs: 100,
        label: "terminal removal",
        check: async () => {
          const payload = await callToolStructured(agentScopedClient, "list_terminals");
          const terminals = recordArr(payload.terminals);
          return terminals.some((terminal) => terminal.id === created.id) ? null : payload;
        },
      });
      const terminals = recordArr(listed.terminals);
      expect(terminals.some((terminal) => terminal.id === created.id)).toBe(false);
    } finally {
      await killTerminalIfPresent(terminalId);
    }
  });

  test("kill_terminal with invalid id throws", async () => {
    await expectToolError(
      agentScopedClient,
      "kill_terminal",
      { terminalId: "missing-terminal-id" },
      /not found/i,
    );
  });
});

describe("Suite D: Provider Tools", () => {
  test("list_providers returns providers", async () => {
    const payload = await callToolStructured(topLevelClient, "list_providers");
    const providers = recordArr(payload.providers);
    expect(Array.isArray(providers)).toBe(true);
    expect(providers.length).toBeGreaterThan(0);
    expect(providers[0]).toEqual(
      expect.objectContaining({
        id: expect.any(String),
        label: expect.any(String),
        modes: expect.any(Array),
      }),
    );
  });

  test("list_models returns models for provider", async () => {
    const payload = await callToolStructured(topLevelClient, "list_models", {
      provider: "claude",
    });
    expect(payload.provider).toBe("claude");
    expect(Array.isArray(payload.models)).toBe(true);
  });
});

describe("Suite E: Worktree Workspaces", () => {
  async function createWorktreeWorkspace(slug: string): Promise<StructuredContent> {
    return await callToolStructured(topLevelClient, "create_workspace", {
      isolation: "worktree",
      path: worktreeRepoCwd,
      mode: "branch-off",
      worktreeSlug: slug,
      baseBranch: "main",
    });
  }

  async function activeWorkspaceIds(): Promise<string[]> {
    const listed = await callToolStructured(topLevelClient, "list_workspaces");
    return recordArr(listed.workspaces).map((workspace) => str(workspace.workspaceId));
  }

  test("create_workspace with worktree isolation and list_workspaces", async () => {
    let workspaceId: string | null = null;
    try {
      const created = await createWorktreeWorkspace(`parity-create-${Date.now()}`);
      workspaceId = str(created.workspaceId);
      expect(created).toMatchObject({
        isolation: "worktree",
        kind: "worktree",
      });
      expect(str(created.cwd)).not.toBe(worktreeRepoCwd);
      expect(await activeWorkspaceIds()).toContain(workspaceId);
    } finally {
      await archiveWorkspaceIfPresent(workspaceId);
    }
  });

  test("archive_workspace removes the worktree", async () => {
    const created = await createWorktreeWorkspace(`parity-archive-${Date.now()}`);
    const workspaceId = str(created.workspaceId);
    const archived = await callToolStructured(topLevelClient, "archive_workspace", {
      workspaceId,
    });
    expect(archived).toMatchObject({ workspaceId, removedDirectory: true });
    expect(await activeWorkspaceIds()).not.toContain(workspaceId);
  });

  test("archive_workspace succeeds when the caller's cwd is inside the archived worktree", async () => {
    let workspaceId: string | null = null;
    let worktreeAgentId: string | null = null;
    let worktreeScopedClient: McpClient | null = null;
    try {
      const created = await createWorktreeWorkspace(`parity-archive-self-cwd-${Date.now()}`);
      workspaceId = str(created.workspaceId);
      worktreeAgentId = await createTopLevelAgent({
        cwd: str(created.cwd),
        title: "Worktree scoped parity agent",
      });
      worktreeScopedClient = await createMcpClient(
        `http://127.0.0.1:${daemonHandle.port}/mcp/agents`,
        worktreeAgentId,
      );
      const archived = await callToolStructured(worktreeScopedClient, "archive_workspace", {
        workspaceId,
      });
      expect(archived).toMatchObject({ workspaceId });
      expect(await activeWorkspaceIds()).not.toContain(workspaceId);
      workspaceId = null;
      worktreeAgentId = null;
    } finally {
      await worktreeScopedClient?.close();
      await archiveAgentIfPresent(worktreeAgentId);
      await archiveWorkspaceIfPresent(workspaceId);
    }
  });
});
