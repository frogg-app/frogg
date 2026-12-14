import { brand } from "@frogg/branding";
import { Command } from "commander";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { connectToDaemon, getDaemonHost, resolveAgentId } from "../../utils/client.js";
import type {
  CommandOptions,
  ListResult,
  AnyCommandResult,
  OutputSchema,
  CommandError,
} from "../../output/index.js";

export interface AgentReloadResult {
  agentId: string;
  status: "reloaded";
  timelineSize: number;
}

export const reloadSchema: OutputSchema<AgentReloadResult> = {
  idField: "agentId",
  columns: [
    { header: "AGENT ID", field: "agentId" },
    { header: "STATUS", field: "status" },
    { header: "TIMELINE", field: "timelineSize" },
  ],
};

export interface AgentReloadWhenIdleRow {
  agentId: string;
  status: string;
  error: string;
}

export const reloadWhenIdleSchema: OutputSchema<AgentReloadWhenIdleRow> = {
  idField: "agentId",
  columns: [
    { header: "AGENT ID", field: "agentId" },
    { header: "STATUS", field: "status" },
    { header: "ERROR", field: "error" },
  ],
};

export function addReloadOptions(cmd: Command): Command {
  return cmd
    .description(
      "Reload an agent (restarts the underlying process). With --when-idle, wait for each agent to be idle instead of cancelling its run",
    )
    .argument("[id]", "Agent ID, prefix, or name (omit with --all)")
    .option("--all", "Reload every active agent (requires --when-idle)")
    .option("--when-idle", "Reload now if idle, otherwise queue the reload until the agent is idle")
    .option("--wait", "With --when-idle, block until every queued reload has run")
    .option("--timeout <seconds>", "Maximum time to block with --wait (default: 600)");
}

export interface AgentReloadOptions extends CommandOptions {
  host?: string;
  all?: boolean;
  whenIdle?: boolean;
  wait?: boolean;
  timeout?: string;
}

export type AgentReloadCommandResult = AnyCommandResult<AgentReloadResult | AgentReloadWhenIdleRow>;

export async function runReloadCommand(
  agentIdArg: string | undefined,
  options: AgentReloadOptions,
  _command: Command,
): Promise<AgentReloadCommandResult> {
  const host = getDaemonHost({ host: options.host });

  if (options.all && !options.whenIdle) {
    const error: CommandError = {
      code: "INVALID_OPTIONS",
      message: "--all requires --when-idle so no running agent is interrupted",
      details: `Usage: ${brand.cliName} agent reload --all --when-idle [--wait]`,
    };
    throw error;
  }
  if (options.all && agentIdArg) {
    const error: CommandError = {
      code: "INVALID_OPTIONS",
      message: "Pass an agent ID or --all, not both",
    };
    throw error;
  }
  if (options.wait && !options.whenIdle) {
    const error: CommandError = {
      code: "INVALID_OPTIONS",
      message: "--wait only applies with --when-idle",
    };
    throw error;
  }
  if (options.whenIdle) {
    return runReloadWhenIdle(agentIdArg, options, host);
  }

  if (!agentIdArg || agentIdArg.trim().length === 0) {
    const error: CommandError = {
      code: "MISSING_AGENT_ID",
      message: "Agent ID is required",
      details: `Usage: ${brand.cliName} agent reload <id-or-name>`,
    };
    throw error;
  }

  let client: DaemonClient;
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
    const agentsPayload = await client.fetchAgents({
      filter: { includeArchived: true },
    });
    const agents = agentsPayload.entries.map((entry) => entry.agent);
    const agentId = resolveAgentId(agentIdArg, agents);
    if (!agentId) {
      const error: CommandError = {
        code: "AGENT_NOT_FOUND",
        message: `Agent not found: ${agentIdArg}`,
        details: `Use "${brand.cliName} ls" to list available agents`,
      };
      throw error;
    }

    const result = await client.refreshAgent(agentId);

    await client.close();

    return {
      type: "single",
      data: {
        agentId: result.agentId,
        status: "reloaded",
        timelineSize: result.timelineSize ?? 0,
      },
      schema: reloadSchema,
    };
  } catch (err) {
    await client.close().catch(() => {});

    if (err && typeof err === "object" && "code" in err) {
      throw err;
    }

    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "RELOAD_FAILED",
      message: `Failed to reload agent: ${message}`,
    };
    throw error;
  }
}

function parseTimeoutMs(raw: string | undefined): number | undefined {
  if (raw === undefined) {
    return undefined;
  }
  const seconds = Number(raw);
  if (!Number.isFinite(seconds) || seconds <= 0) {
    const error: CommandError = {
      code: "INVALID_TIMEOUT",
      message: `Invalid --timeout: ${raw} (expected a positive number of seconds)`,
    };
    throw error;
  }
  return Math.round(seconds * 1000);
}

async function runReloadWhenIdle(
  agentIdArg: string | undefined,
  options: AgentReloadOptions,
  host: string,
): Promise<ListResult<AgentReloadWhenIdleRow>> {
  if (!options.all && (!agentIdArg || agentIdArg.trim().length === 0)) {
    const error: CommandError = {
      code: "MISSING_AGENT_ID",
      message: "Agent ID or --all is required",
      details: `Usage: ${brand.cliName} agent reload (<id-or-name> | --all) --when-idle [--wait]`,
    };
    throw error;
  }
  const timeoutMs = parseTimeoutMs(options.timeout);

  let client: DaemonClient;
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
    if (client.getLastServerInfoMessage()?.features?.reloadWhenIdle !== true) {
      const error: CommandError = {
        code: "UNSUPPORTED",
        message: "The daemon does not support reloading agents when idle; update the daemon",
      };
      throw error;
    }

    let agentIds: string[] | undefined;
    if (!options.all) {
      const agentsPayload = await client.fetchAgents({
        filter: { includeArchived: true },
      });
      const agents = agentsPayload.entries.map((entry) => entry.agent);
      const agentId = resolveAgentId(agentIdArg!, agents);
      if (!agentId) {
        const error: CommandError = {
          code: "AGENT_NOT_FOUND",
          message: `Agent not found: ${agentIdArg}`,
          details: `Use "${brand.cliName} ls" to list available agents`,
        };
        throw error;
      }
      agentIds = [agentId];
    }

    const payload = await client.reloadAgentsWhenIdle({
      ...(agentIds ? { agentIds } : {}),
      ...(options.wait ? { wait: true } : {}),
      ...(timeoutMs !== undefined ? { timeoutMs } : {}),
    });
    await client.close();
    if (payload.error) {
      const error: CommandError = {
        code: "RELOAD_FAILED",
        message: payload.error,
      };
      throw error;
    }

    const rows = payload.results.map((result) => ({
      agentId: result.agentId,
      status: result.status,
      error: result.error ?? "",
    }));
    if (!options.json && options.format !== "json" && options.format !== "yaml" && !options.quiet) {
      process.stderr.write(`${summarizeReloadWhenIdle(rows)}\n`);
    }
    return { type: "list", data: rows, schema: reloadWhenIdleSchema };
  } catch (err) {
    await client.close().catch(() => {});
    if (err && typeof err === "object" && "code" in err) {
      throw err;
    }
    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "RELOAD_FAILED",
      message: `Failed to reload agents: ${message}`,
    };
    throw error;
  }
}

export function summarizeReloadWhenIdle(rows: readonly { status: string }[]): string {
  const count = (status: string) => rows.filter((row) => row.status === status).length;
  const parts = [`${count("reloaded")} reloaded now`, `${count("queued")} queued until idle`];
  if (count("failed") > 0) parts.push(`${count("failed")} failed`);
  if (count("skipped") > 0) parts.push(`${count("skipped")} skipped`);
  return parts.join(", ");
}
