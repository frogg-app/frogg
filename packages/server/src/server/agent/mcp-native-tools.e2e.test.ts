/**
 * MCP tools the Rust front answers natively (provider and workspace tools, the create_agent
 * forms with legacy worktree fields or a branch apart from its slug, and the worktree setup an
 * MCP-created agent reports). Each test runs against Node and against the front; the expected
 * values are Node's, so they hold the native paths to it.
 */
import os from "node:os";
import path from "node:path";
import { execSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { experimental_createMCPClient } from "ai";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";

import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { DaemonClient } from "../test-utils/daemon-client.js";

type Structured = Record<string, unknown>;

interface McpToolResult {
  structuredContent?: Structured;
  content?: Array<{ text?: string }>;
  isError?: boolean;
}

interface McpClient {
  callTool: (input: { name: string; args?: Structured }) => Promise<McpToolResult>;
  close: () => Promise<void>;
}

const rustFront = Boolean(process.env.FROGG_TEST_RS_FRONT);
const nativeAgents =
  rustFront &&
  process.env.FROGG_RS_NATIVE_AGENTS === "1" &&
  process.env.FROGG_RS_NATIVE_MCP === "1";
const nativeWorkspaces = rustFront && process.env.FROGG_RS_NATIVE_WORKSPACES === "1";

const TEST_MODES = [
  { id: "bypassPermissions", label: "Bypass", description: "No permissions" },
  { id: "default", label: "Default", description: "Ask for permissions" },
  { id: "full-access", label: "Full access", description: "No prompts" },
  { id: "auto", label: "Auto", description: "Ask/allow based on policy" },
  { id: "always-ask", label: "Always Ask", description: "Always prompt" },
];

let tempRoot: string;
let daemon: TestFroggDaemon;
let mcp: McpClient;
let repo: string;

async function call(name: string, args: Structured = {}): Promise<McpToolResult> {
  return await mcp.callTool({ name, args });
}

async function structured(name: string, args: Structured = {}): Promise<Structured> {
  const result = await call(name, args);
  if (result.isError || !result.structuredContent) {
    throw new Error(`${name} failed: ${result.content?.[0]?.text ?? "no payload"}`);
  }
  return result.structuredContent;
}

async function toolError(name: string, args: Structured = {}): Promise<string> {
  const result = await call(name, args);
  expect(result.isError).toBe(true);
  return result.content?.[0]?.text ?? "";
}

async function withClient<T>(run: (client: DaemonClient) => Promise<T>): Promise<T> {
  const client = new DaemonClient({ url: `ws://127.0.0.1:${daemon.port}/ws` });
  await client.connect();
  try {
    return await run(client);
  } finally {
    await client.close();
  }
}

async function fetchTimeline(agentId: string) {
  return await withClient((client) =>
    client.fetchAgentTimeline(agentId, { direction: "tail", limit: 0 }),
  );
}

function git(cwd: string, command: string): string {
  return execSync(`git ${command}`, { cwd, stdio: "pipe" }).toString().trim();
}

async function waitFor<T>(label: string, check: () => Promise<T | null>): Promise<T> {
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    const value = await check();
    if (value !== null) return value;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

async function archiveWorkspace(workspaceId: unknown): Promise<void> {
  if (typeof workspaceId !== "string") return;
  await call("archive_workspace", { workspaceId }).catch(() => undefined);
}

beforeAll(async () => {
  tempRoot = await mkdtemp(path.join(os.tmpdir(), "mcp-native-tools-"));
  repo = path.join(tempRoot, "repo");
  execSync(`mkdir -p ${repo}`);
  git(repo, "init -b main");
  git(repo, "config user.email test@example.com");
  git(repo, "config user.name Test");
  await writeFile(path.join(repo, "README.md"), "# repo\n", "utf8");
  await writeFile(
    path.join(repo, "frogg.json"),
    JSON.stringify({ worktree: { setup: ["echo ran > setup-ran.txt"] } }),
    "utf8",
  );
  git(repo, "add .");
  git(repo, "-c commit.gpgsign=false commit -m init");

  daemon = await createTestFroggDaemon({
    agentClients: createTestAgentClients(),
  });
  await withClient((client) => client.addProject(repo));
  const token = daemon.daemon.agentManager.getMcpAuthToken()!;
  const transport = new StreamableHTTPClientTransport(
    new URL(`http://127.0.0.1:${daemon.port}/mcp/agents`),
    { requestInit: { headers: { Authorization: `Bearer ${token}` } } },
  );
  const raw = await experimental_createMCPClient({ transport });
  mcp = {
    callTool: Reflect.get(raw, "callTool").bind(raw),
    close: () => raw.close(),
  };
}, 60_000);

afterAll(async () => {
  await mcp?.close();
  await daemon?.close();
  await rm(tempRoot, { recursive: true, force: true });
});

describe("provider tools", () => {
  test("list_providers reports the fake providers as Node's snapshot does", async () => {
    const { providers } = (await structured("list_providers")) as {
      providers: Structured[];
    };
    const byId = new Map(providers.map((p) => [p.id, p]));
    expect(byId.get("claude")).toEqual({
      id: "claude",
      label: "Claude",
      description:
        "Anthropic's multi-tool assistant with MCP support, streaming, and deep reasoning",
      enabled: true,
      modes: TEST_MODES,
      status: "available",
    });
    expect(byId.get("omp")).toMatchObject({
      enabled: false,
      status: "unavailable",
      modes: [],
    });
    expect(providers.map((p) => p.id).slice(0, 3)).toEqual(["claude", "codex", "copilot"]);
  });

  test("list_models returns the selectable models and names unknown providers", async () => {
    expect(await structured("list_models", { provider: "codex" })).toEqual({
      provider: "codex",
      models: [
        {
          provider: "codex",
          id: "gpt-5.4-mini",
          label: "gpt-5.4-mini",
          isDefault: true,
        },
      ],
    });
    expect(await toolError("list_models", { provider: "nope" })).toBe(
      "Provider nope is not configured",
    );
    expect(await toolError("list_models", { provider: "omp" })).toBe("Provider 'omp' is disabled");
  });

  test("inspect_provider resolves provider/model and draft features", async () => {
    const payload = await structured("inspect_provider", {
      provider: "codex/gpt-5.4-mini",
      cwd: repo,
      settings: { features: { test_feature: true } },
    });
    expect(payload).toMatchObject({
      provider: "codex",
      label: "Codex",
      enabled: true,
      status: "available",
      modes: TEST_MODES,
      selectedModel: "gpt-5.4-mini",
      features: [expect.objectContaining({ id: "test_feature", value: true })],
    });
    expect(await toolError("inspect_provider", { provider: "claude" })).toBe("cwd is required");
  });
});

describe("workspace tools", () => {
  test("create_workspace (local), rename_workspace and list_workspaces", async () => {
    const created = await structured("create_workspace", {
      isolation: "local",
      path: repo,
      title: "Local one",
    });
    try {
      expect(created).toMatchObject({
        cwd: repo,
        isolation: "local",
        title: "Local one",
      });
      const renamed = await structured("rename_workspace", {
        workspaceId: created.workspaceId,
        title: "  Renamed  ",
      });
      expect(renamed).toEqual({
        success: true,
        workspaceId: created.workspaceId,
        title: "Renamed",
      });
      const { workspaces } = (await structured("list_workspaces")) as {
        workspaces: Structured[];
      };
      expect(workspaces.find((w) => w.workspaceId === created.workspaceId)).toMatchObject({
        title: "Renamed",
      });
    } finally {
      await archiveWorkspace(created.workspaceId);
    }
    expect(
      await toolError("rename_workspace", {
        workspaceId: created.workspaceId,
        title: "x",
      }),
    ).toBe(`Workspace ${String(created.workspaceId)} is archived`);
    expect(
      await toolError("rename_workspace", {
        workspaceId: "ws_missing",
        title: "x",
      }),
    ).toBe("Workspace ws_missing not found");
    expect(await toolError("rename_workspace", { title: "x" })).toBe(
      "workspaceId is required outside an agent-scoped session",
    );
  });

  test("create_workspace validates worktree options like Node", async () => {
    expect(
      await toolError("create_workspace", {
        isolation: "local",
        path: repo,
        branch: "main",
      }),
    ).toBe("Worktree options require isolation worktree");
    expect(
      await toolError("create_workspace", {
        isolation: "worktree",
        path: repo,
        mode: "checkout-branch",
      }),
    ).toBe("branch is required for checkout-branch mode");
    expect(await toolError("archive_workspace", { workspaceId: "ws_missing" })).toBe(
      "Workspace not found: ws_missing",
    );
  });

  test("create_workspace branches off with its own branch name, then archives", async () => {
    const slug = `native-ws-${Date.now()}`;
    const created = await structured("create_workspace", {
      isolation: "worktree",
      path: repo,
      worktreeSlug: slug,
      branchName: `${slug}-branch`,
      baseBranch: "main",
    });
    expect(created).toMatchObject({ isolation: "worktree", kind: "worktree" });
    const cwd = String(created.cwd);
    expect(path.basename(cwd)).toBe(slug);
    expect(git(cwd, "rev-parse --abbrev-ref HEAD")).toBe(`${slug}-branch`);
    const archived = await structured("archive_workspace", {
      workspaceId: created.workspaceId,
    });
    expect(archived).toMatchObject({
      workspaceId: created.workspaceId,
      removedDirectory: true,
    });
  });
});

describe("create_agent placement", () => {
  test("a top-level call without a workspace uses the daemon's cwd", async () => {
    expect(
      await toolError("create_agent", {
        title: "Top",
        provider: "claude/haiku",
        initialPrompt: "say done and stop",
        background: true,
      }),
    ).toBe(`Project is not registered: ${process.cwd()}`);
  });

  test("legacy top-level worktree fields create the worktree", async () => {
    const slug = `legacy-${Date.now()}`;
    const created = await structured("create_agent", {
      title: "Legacy worktree",
      provider: "claude/haiku",
      initialPrompt: "say done and stop",
      cwd: repo,
      worktreeName: slug,
      baseBranch: "main",
      background: true,
    });
    try {
      expect(path.basename(String(created.cwd))).toBe(slug);
      expect(git(String(created.cwd), "rev-parse --abbrev-ref HEAD")).toBe(slug);
    } finally {
      await call("archive_agent", { agentId: created.agentId }).catch(() => undefined);
      await archiveWorkspace(created.workspaceId);
    }
  });

  // Node branches off with the slug and the branch apart; the front does when it owns
  // workspaces (with native agents and Node's workspaces, the call goes to Node).
  test("branch-off with a slug apart from its branch", async () => {
    const slug = `slug-${Date.now()}`;
    const created = await structured("create_agent", {
      relationship: { kind: "detached" },
      workspace: {
        kind: "create",
        source: {
          kind: "worktree",
          cwd: repo,
          target: {
            kind: "branch-off",
            worktreeSlug: slug,
            branchName: `${slug}-b`,
          },
        },
      },
      title: "Slug apart",
      provider: "claude/haiku",
      initialPrompt: "say done and stop",
      background: true,
    });
    try {
      expect(path.basename(String(created.cwd))).toBe(slug);
      expect(git(String(created.cwd), "rev-parse --abbrev-ref HEAD")).toBe(`${slug}-b`);
    } finally {
      await call("archive_agent", { agentId: created.agentId }).catch(() => undefined);
      await archiveWorkspace(created.workspaceId);
    }
  });

  // Native agents over Node's workspaces run setup as a workspace setup instead.
  test.skipIf(nativeAgents && !nativeWorkspaces)(
    "an MCP-created worktree agent runs setup and reports it in its timeline",
    async () => {
      const slug = `setup-${Date.now()}`;
      const created = await structured("create_agent", {
        title: "Setup reporter",
        provider: "claude/haiku",
        initialPrompt: "say done and stop",
        cwd: repo,
        worktreeName: slug,
        baseBranch: "main",
        background: true,
      });
      const agentId = String(created.agentId);
      try {
        const item = await waitFor("the setup tool call", async () => {
          const timeline = await fetchTimeline(agentId);
          const found = JSON.stringify(timeline.entries).includes('"frogg_worktree_setup"');
          const done = JSON.stringify(timeline.entries).match(
            /"name":"frogg_worktree_setup"[^}]*"status":"completed"/,
          );
          return found && done ? done[0] : null;
        });
        expect(item).toContain("completed");
        expect(existsSync(path.join(String(created.cwd), "setup-ran.txt"))).toBe(true);
      } finally {
        await call("archive_agent", { agentId }).catch(() => undefined);
        await archiveWorkspace(created.workspaceId);
      }
    },
  );
});
