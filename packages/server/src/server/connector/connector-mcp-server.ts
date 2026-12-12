// The MCP server exposed to remote Claude clients (claude.ai connector, Claude Duet). A curated,
// annotated slice of the Frogg tool catalog plus two Duet-oriented summaries. Browser, terminal,
// workspace-archive and plugin-connector tools are never exposed here.
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import type { ToolAnnotations } from "@modelcontextprotocol/sdk/types.js";
import { z } from "zod";
import { addModelVisibleStructuredContent } from "../agent/tools/frogg-tool-serialization.js";
import type { FroggToolCatalog, FroggToolResult } from "../agent/tools/types.js";
import type { ProjectTodoService } from "../project-todos/service.js";
import type { ConnectorScope } from "./connector-store.js";

type ToolTier = "read" | "operate";

interface ExposedTool {
  name: string;
  tier: ToolTier;
}

/** Catalog tools exposed to connector clients. Order is the order clients see. */
export const CONNECTOR_CATALOG_TOOLS: readonly ExposedTool[] = [
  { name: "list_agents", tier: "read" },
  { name: "get_agent_status", tier: "read" },
  { name: "get_agent_activity", tier: "read" },
  { name: "list_pending_permissions", tier: "read" },
  { name: "list_workspaces", tier: "read" },
  { name: "list_providers", tier: "read" },
  { name: "list_models", tier: "read" },
  { name: "create_agent", tier: "operate" },
  { name: "send_agent_prompt", tier: "operate" },
  { name: "respond_to_permission", tier: "operate" },
  { name: "cancel_agent", tier: "operate" },
];

export const CONNECTOR_SUMMARY_TOOLS = [
  "changes_since",
  "approvals_inbox",
  "list_todos",
  "get_todo",
] as const;
export const CONNECTOR_OPERATE_TOOLS = ["create_todo"] as const;

/** Project to-dos, addressed by explicit project id (connector callers have no workspace). */
export interface ConnectorTodoHost {
  listProjects(): Promise<Array<{ projectId: string; displayName: string }>>;
  todos: Pick<ProjectTodoService, "list" | "get" | "create">;
}

/** Never exposed, even if a future allowlist edit tries: these act on the host machine directly. */
const FORBIDDEN_PREFIXES = [
  "browser_",
  "terminal",
  "create_terminal",
  "kill_terminal",
  "capture_terminal",
  "send_terminal_keys",
];

const READ_ANNOTATIONS: ToolAnnotations = {
  readOnlyHint: true,
  destructiveHint: false,
  idempotentHint: true,
  openWorldHint: false,
};
const OPERATE_ANNOTATIONS: ToolAnnotations = {
  readOnlyHint: false,
  destructiveHint: true,
  idempotentHint: false,
  openWorldHint: false,
};

function toCallToolResult(result: FroggToolResult) {
  const visible = addModelVisibleStructuredContent(result);
  return {
    content: visible.content as Array<{ type: "text"; text: string }>,
    ...(visible.structuredContent !== undefined
      ? {
          structuredContent: visible.structuredContent as Record<string, unknown>,
        }
      : {}),
    ...(visible.isError !== undefined ? { isError: visible.isError } : {}),
  };
}

function jsonResult(payload: Record<string, unknown>) {
  return toCallToolResult({ content: [], structuredContent: payload });
}

async function structured(
  catalog: FroggToolCatalog,
  name: string,
  input: unknown,
): Promise<Record<string, unknown>> {
  if (!catalog.getTool(name)) return {};
  const result = await catalog.executeTool(name, input);
  const value = result.structuredContent;
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function toMillis(value: unknown): number {
  if (typeof value !== "string") return 0;
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? 0 : parsed;
}

function agentActivityTime(agent: Record<string, unknown>): number {
  return Math.max(
    toMillis(agent.updatedAt),
    toMillis(agent.lastUserMessageAt),
    toMillis(agent.attentionTimestamp),
    toMillis(agent.archivedAt),
    toMillis(agent.createdAt),
  );
}

async function collectTodos(
  host: ConnectorTodoHost | null | undefined,
  projectId?: string,
): Promise<Array<Record<string, unknown>>> {
  if (!host) return [];
  const projects = await host.listProjects();
  const selected = projectId ? projects.filter((p) => p.projectId === projectId) : projects;
  const out: Array<Record<string, unknown>> = [];
  for (const project of selected) {
    try {
      const { items } = await host.todos.list(project.projectId);
      for (const item of items) {
        out.push({
          ...item,
          projectId: project.projectId,
          projectName: project.displayName,
        });
      }
    } catch {
      // A project whose root is gone has no readable to-dos; skip it.
    }
  }
  return out;
}

function errorResult(message: string) {
  return toCallToolResult({
    content: [{ type: "text", text: message }],
    isError: true,
  });
}

export function isToolAllowedForScopes(tier: ToolTier, scopes: readonly ConnectorScope[]): boolean {
  return tier === "read" ? scopes.includes("read") : scopes.includes("operate");
}

export interface ConnectorMcpServerOptions {
  catalog: FroggToolCatalog;
  scopes: readonly ConnectorScope[];
  version: string;
  todoHost?: ConnectorTodoHost | null;
  now?: () => number;
}

export function createConnectorMcpServer(options: ConnectorMcpServerOptions): McpServer {
  const { catalog, scopes } = options;
  const now = options.now ?? Date.now;
  const server = new McpServer(
    { name: "frogg", title: "Frogg", version: options.version },
    {
      instructions:
        "Frogg runs coding agents on the user's machines. Use approvals_inbox to see what is waiting on the user and changes_since to catch up. Operate-scope tools start agents, send prompts and answer permission requests on the user's behalf; confirm intent before calling them.",
    },
  );

  for (const entry of CONNECTOR_CATALOG_TOOLS) {
    if (FORBIDDEN_PREFIXES.some((prefix) => entry.name.startsWith(prefix))) continue;
    if (!isToolAllowedForScopes(entry.tier, scopes)) continue;
    const tool = catalog.getTool(entry.name);
    if (!tool) continue;
    server.registerTool(
      tool.name,
      {
        title: tool.title,
        description: tool.description,
        inputSchema: tool.inputSchema as z.ZodRawShape | undefined,
        annotations: {
          title: tool.title,
          ...(entry.tier === "read" ? READ_ANNOTATIONS : OPERATE_ANNOTATIONS),
        },
      },
      async (args: unknown) => toCallToolResult(await catalog.executeTool(tool.name, args ?? {})),
    );
  }

  if (!scopes.includes("read")) return server;

  server.registerTool(
    "changes_since",
    {
      title: "What changed since",
      description:
        "Summarise what changed on this Frogg host since a point in time: agents that started, ran, finished or need attention, and to-dos that moved. Pass the `cursor` returned by the previous call to page forward without gaps.",
      inputSchema: {
        since: z
          .string()
          .optional()
          .describe("ISO timestamp or a previous cursor. Defaults to 24 hours ago."),
        limit: z.number().int().positive().max(200).optional().default(50),
      },
      annotations: { title: "What changed since", ...READ_ANNOTATIONS },
    },
    async ({ since, limit = 50 }) => {
      const sinceMs = since ? toMillis(since) : now() - 24 * 60 * 60 * 1000;
      if (since && sinceMs === 0) {
        return toCallToolResult({
          content: [{ type: "text", text: "`since` must be an ISO timestamp" }],
          isError: true,
        });
      }
      const cursor = new Date(now()).toISOString();
      const sinceHours = Math.min(24 * 30, Math.max(1, Math.ceil((now() - sinceMs) / 3_600_000)));
      const { agents = [] } = (await structured(catalog, "list_agents", {
        includeArchived: true,
        sinceHours,
        limit: 200,
      })) as { agents?: Array<Record<string, unknown>> };
      const changedAgents = agents
        .filter((agent) => agentActivityTime(agent) > sinceMs)
        .sort((a, b) => agentActivityTime(b) - agentActivityTime(a))
        .slice(0, limit)
        .map((agent) => ({
          id: agent.id,
          title: agent.title,
          status: agent.status,
          provider: agent.provider,
          cwd: agent.cwd,
          requiresAttention: agent.requiresAttention,
          attentionReason: agent.attentionReason,
          archived: Boolean(agent.archivedAt),
          lastActivityAt: new Date(agentActivityTime(agent)).toISOString(),
        }));
      const todos = await collectTodos(options.todoHost);
      const changedTodos = todos
        .filter((todo) => toMillis(todo.updatedAt) > sinceMs)
        .slice(0, limit)
        .map((todo) => ({
          id: todo.id,
          title: todo.title,
          status: todo.status,
          projectId: todo.projectId,
          projectName: todo.projectName,
          updatedAt: todo.updatedAt,
        }));
      return jsonResult({
        since: new Date(sinceMs).toISOString(),
        cursor,
        agents: changedAgents,
        todos: changedTodos,
      });
    },
  );

  server.registerTool(
    "approvals_inbox",
    {
      title: "Approvals inbox",
      description:
        "Everything waiting on the user: pending permission requests (answer with respond_to_permission when you have operate access) and agents flagged as needing attention.",
      inputSchema: {},
      annotations: { title: "Approvals inbox", ...READ_ANNOTATIONS },
    },
    async () => {
      const { permissions = [] } = (await structured(catalog, "list_pending_permissions", {})) as {
        permissions?: unknown[];
      };
      const { agents = [] } = (await structured(catalog, "list_agents", {
        sinceHours: 24 * 7,
        limit: 200,
      })) as { agents?: Array<Record<string, unknown>> };
      const needsAttention = agents
        .filter((agent) => agent.requiresAttention === true)
        .map((agent) => ({
          id: agent.id,
          title: agent.title,
          status: agent.status,
          attentionReason: agent.attentionReason,
          attentionTimestamp: agent.attentionTimestamp,
        }));
      return jsonResult({ permissions, needsAttention });
    },
  );

  if (options.todoHost) {
    const todoHost = options.todoHost;
    server.registerTool(
      "list_todos",
      {
        title: "List to-dos",
        description:
          "List project to-dos across every project on this host, or one project. Each item carries its projectId for get_todo and create_todo.",
        inputSchema: {
          projectId: z.string().optional().describe("Only this project (from list_workspaces)"),
        },
        annotations: { title: "List to-dos", ...READ_ANNOTATIONS },
      },
      async ({ projectId }) => jsonResult({ todos: await collectTodos(todoHost, projectId) }),
    );
    server.registerTool(
      "get_todo",
      {
        title: "Get to-do",
        description: "Get one to-do with its markdown plan, progress log and claim state.",
        inputSchema: { projectId: z.string(), todoId: z.string() },
        annotations: { title: "Get to-do", ...READ_ANNOTATIONS },
      },
      async ({ projectId, todoId }) => {
        try {
          return jsonResult({
            item: await todoHost.todos.get(projectId, todoId),
          });
        } catch (error) {
          return errorResult(error instanceof Error ? error.message : String(error));
        }
      },
    );
    if (scopes.includes("operate")) {
      server.registerTool(
        "create_todo",
        {
          title: "Create to-do",
          description: "Create a to-do in a project, optionally with a markdown plan.",
          inputSchema: {
            projectId: z.string(),
            title: z.string().min(1),
            description: z.string().optional(),
            plan: z.string().optional().describe("Markdown plan"),
          },
          annotations: { title: "Create to-do", ...OPERATE_ANNOTATIONS },
        },
        async ({ projectId, title, description, plan }) => {
          try {
            return jsonResult({
              item: await todoHost.todos.create(projectId, {
                title,
                description,
                plan,
              }),
            });
          } catch (error) {
            return errorResult(error instanceof Error ? error.message : String(error));
          }
        },
      );
    }
  }

  return server;
}
