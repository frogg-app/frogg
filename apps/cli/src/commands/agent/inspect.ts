import {
  agentSessionId,
  formatAgentNotFound,
  workspaceShortId,
} from "@frogg/protocol/session-reference";
import { brand } from "@frogg/branding";
import type { Command } from "commander";
import { FORKED_FROM_AGENT_ID_LABEL, PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";
import type { AgentSnapshotPayload } from "@frogg/protocol/messages";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import type { CommandOptions, ListResult, OutputSchema, CommandError } from "../../output/index.js";

export function addInspectOptions(cmd: Command): Command {
  return cmd
    .description("Show detailed information about an agent")
    .argument("<id>", "Agent ID (or prefix)");
}

/** Agent inspect data for display (matches CLI spec format) */
interface AgentInspect {
  Id: string;
  /** The `s_…` ID the agent's sidebar row shows; resolves wherever an agent ID does. */
  SessionId: string;
  /** The `w_…` ID of the agent's workspace, when it has one. */
  Workspace: string | null;
  Name: string;
  Provider: string;
  Model: string;
  Thinking: string;
  Status: string;
  Archived: boolean;
  ArchivedAt: string | null;
  Mode: string;
  Cwd: string;
  CreatedAt: string;
  UpdatedAt: string;
  LastUsage: {
    InputTokens: number;
    OutputTokens: number;
    CachedTokens: number;
    CacheWriteTokens: number;
    CostUsd: number;
  } | null;
  // Summed over every completed turn; null on daemons older than v1.6.10.
  TotalUsage: {
    Turns: number;
    InputTokens: number;
    OutputTokens: number;
    CachedTokens: number;
    CacheWriteTokens: number;
  } | null;
  Capabilities: {
    Streaming: boolean;
    Persistence: boolean;
    DynamicModes: boolean;
    McpServers: boolean;
  } | null;
  AvailableModes: Array<{
    id: string;
    label: string;
  }> | null;
  PendingPermissions: Array<{
    id: string;
    tool: string;
  }>;
  Worktree: string | null;
  ParentAgentId: string | null;
  ForkedFrom: string | null;
}

/** Key-value row for table display */
interface InspectRow {
  key: string;
  value: string;
}

/** Schema for key-value display with custom serialization for JSON/YAML */
function createInspectSchema(agent: AgentInspect): OutputSchema<InspectRow> {
  return {
    idField: "key",
    columns: [
      { header: "KEY", field: "key" },
      {
        header: "VALUE",
        field: "value",
        color: (_, item) => {
          if (item.key === "Status") {
            if (item.value === "running") return "green";
            if (item.value === "idle") return "yellow";
            if (item.value === "error") return "red";
          }
          return undefined;
        },
      },
    ],
    // For JSON/YAML, return the structured agent object
    serialize: (_item) => agent,
  };
}

/** Shorten home directory in path */
function shortenPath(path: string): string {
  const home = process.env.HOME;
  if (home && path.startsWith(home)) {
    return "~" + path.slice(home.length);
  }
  return path;
}

/** Format cost in USD */
function formatCost(costUsd: number): string {
  if (costUsd === 0) return "$0.00";
  if (costUsd < 0.01) return `$${costUsd.toFixed(4)}`;
  return `$${costUsd.toFixed(2)}`;
}

function normalizeModelId(value: string | null | undefined): string | null {
  if (typeof value !== "string") return null;
  const normalized = value.trim();
  if (!normalized || normalized.toLowerCase() === "default") return null;
  return normalized;
}

function resolveModel(snapshot: AgentSnapshotPayload): string | null {
  return normalizeModelId(snapshot.runtimeInfo?.model) ?? normalizeModelId(snapshot.model);
}

function buildLastUsage(snapshot: AgentSnapshotPayload): AgentInspect["LastUsage"] {
  if (!snapshot.lastUsage) return null;
  return {
    InputTokens: snapshot.lastUsage.inputTokens ?? 0,
    OutputTokens: snapshot.lastUsage.outputTokens ?? 0,
    CachedTokens: snapshot.lastUsage.cachedInputTokens ?? 0,
    CacheWriteTokens: snapshot.lastUsage.cacheCreationInputTokens ?? 0,
    CostUsd: snapshot.lastUsage.totalCostUsd ?? 0,
  };
}

function buildTotalUsage(snapshot: AgentSnapshotPayload): AgentInspect["TotalUsage"] {
  const totals = snapshot.usageTotals;
  if (!totals) return null;
  return {
    Turns: totals.turns,
    InputTokens: totals.inputTokens,
    OutputTokens: totals.outputTokens,
    CachedTokens: totals.cachedInputTokens,
    CacheWriteTokens: totals.cacheCreationInputTokens,
  };
}

function buildCapabilities(snapshot: AgentSnapshotPayload): AgentInspect["Capabilities"] {
  if (!snapshot.capabilities) return null;
  return {
    Streaming: snapshot.capabilities.supportsStreaming ?? false,
    Persistence: snapshot.capabilities.supportsSessionPersistence ?? false,
    DynamicModes: snapshot.capabilities.supportsDynamicModes ?? false,
    McpServers: snapshot.capabilities.supportsMcpServers ?? false,
  };
}

/** Convert agent snapshot to inspection data */
function toInspectData(snapshot: AgentSnapshotPayload): AgentInspect {
  return {
    Id: snapshot.id,
    SessionId: agentSessionId(snapshot),
    Workspace: workspaceShortId(snapshot),
    Name: snapshot.title ?? "-",
    Provider: snapshot.provider,
    Model: resolveModel(snapshot) ?? "-",
    Thinking: snapshot.effectiveThinkingOptionId ?? "auto",
    Status: snapshot.status,
    Archived: snapshot.archivedAt != null,
    ArchivedAt: snapshot.archivedAt ?? null,
    Mode: snapshot.currentModeId ?? "default",
    Cwd: snapshot.cwd,
    CreatedAt: snapshot.createdAt,
    UpdatedAt: snapshot.updatedAt,
    LastUsage: buildLastUsage(snapshot),
    TotalUsage: buildTotalUsage(snapshot),
    Capabilities: buildCapabilities(snapshot),
    AvailableModes: snapshot.availableModes
      ? snapshot.availableModes.map((m) => ({ id: m.id, label: m.label }))
      : null,
    PendingPermissions: (snapshot.pendingPermissions ?? []).map((p) => ({
      id: p.id,
      tool: p.name ?? "unknown",
    })),
    Worktree: snapshot.labels?.["frogg.worktree"] ?? null,
    ParentAgentId: snapshot.labels?.[PARENT_AGENT_ID_LABEL] ?? null,
    ForkedFrom: snapshot.labels?.[FORKED_FROM_AGENT_ID_LABEL] ?? null,
  };
}

/** Convert agent to key-value rows for table display */
function toInspectRows(agent: AgentInspect): InspectRow[] {
  const rows: InspectRow[] = [
    { key: "Id", value: agent.Id },
    { key: "SessionId", value: agent.SessionId },
    ...(agent.Workspace ? [{ key: "Workspace", value: agent.Workspace }] : []),
    { key: "Name", value: agent.Name },
    { key: "Provider", value: agent.Provider },
    { key: "Model", value: agent.Model },
    { key: "Thinking", value: agent.Thinking },
    { key: "Status", value: agent.Status },
    { key: "Archived", value: String(agent.Archived) },
    { key: "ArchivedAt", value: agent.ArchivedAt ?? "null" },
    { key: "Mode", value: agent.Mode },
    { key: "Cwd", value: shortenPath(agent.Cwd) },
    { key: "CreatedAt", value: agent.CreatedAt },
    { key: "UpdatedAt", value: agent.UpdatedAt },
  ];

  if (agent.LastUsage) {
    rows.push({
      key: "LastUsage",
      value: `InputTokens: ${agent.LastUsage.InputTokens}, OutputTokens: ${agent.LastUsage.OutputTokens}, CachedTokens: ${agent.LastUsage.CachedTokens}, CacheWriteTokens: ${agent.LastUsage.CacheWriteTokens}, CostUsd: ${formatCost(agent.LastUsage.CostUsd)}`,
    });
  }

  if (agent.TotalUsage) {
    rows.push({
      key: "TotalUsage",
      value: `Turns: ${agent.TotalUsage.Turns}, InputTokens: ${agent.TotalUsage.InputTokens}, OutputTokens: ${agent.TotalUsage.OutputTokens}, CachedTokens: ${agent.TotalUsage.CachedTokens}, CacheWriteTokens: ${agent.TotalUsage.CacheWriteTokens}`,
    });
  }

  if (agent.Capabilities) {
    rows.push({
      key: "Capabilities",
      value: `Streaming: ${agent.Capabilities.Streaming}, Persistence: ${agent.Capabilities.Persistence}, DynamicModes: ${agent.Capabilities.DynamicModes}, McpServers: ${agent.Capabilities.McpServers}`,
    });
  }

  if (agent.AvailableModes && agent.AvailableModes.length > 0) {
    rows.push({
      key: "AvailableModes",
      value: agent.AvailableModes.map((m) => `${m.id} (${m.label})`).join(", "),
    });
  }

  rows.push({
    key: "PendingPermissions",
    value:
      agent.PendingPermissions.length > 0
        ? agent.PendingPermissions.map((p) => `${p.id} (${p.tool})`).join(", ")
        : "[]",
  });

  rows.push({ key: "Worktree", value: agent.Worktree ?? "null" });
  rows.push({ key: "ParentAgentId", value: agent.ParentAgentId ?? "null" });
  rows.push({ key: "ForkedFrom", value: agent.ForkedFrom ?? "null" });

  return rows;
}

export type AgentInspectResult = ListResult<InspectRow>;

export interface AgentInspectOptions extends CommandOptions {
  host?: string;
}

export async function runInspectCommand(
  agentIdArg: string,
  options: AgentInspectOptions,
  _command: Command,
): Promise<AgentInspectResult> {
  const host = getDaemonHost({ host: options.host });

  // Validate arguments
  if (!agentIdArg || agentIdArg.trim().length === 0) {
    const error: CommandError = {
      code: "MISSING_AGENT_ID",
      message: "Agent ID is required",
      details: `Usage: ${brand.cliName} agent inspect <id>`,
    };
    throw error;
  }

  let client;
  try {
    client = await connectToDaemon({ host: options.host });
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${host}: ${message}`,
      details: `Start the daemon with: ${brand.cliName} daemon start`,
    };
    throw error;
  }

  try {
    const fetchResult = await client.fetchAgent({ agentId: agentIdArg });
    if (!fetchResult) {
      const error: CommandError = {
        code: "AGENT_NOT_FOUND",
        message: formatAgentNotFound(agentIdArg),
        details: `Use "${brand.cliName} ls" to list available agents`,
      };
      throw error;
    }

    await client.close();

    const inspectData = toInspectData(fetchResult.agent);

    return {
      type: "list",
      data: toInspectRows(inspectData),
      schema: createInspectSchema(inspectData),
    };
  } catch (err) {
    await client.close().catch(() => {});

    // Re-throw CommandError as-is
    if (err && typeof err === "object" && "code" in err) {
      throw err;
    }

    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "INSPECT_FAILED",
      message: `Failed to inspect agent: ${message}`,
    };
    throw error;
  }
}
