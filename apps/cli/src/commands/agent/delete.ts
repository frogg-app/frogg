import { brand } from "@frogg/branding";
import type { Command } from "commander";
import { type DaemonClient, WorktreesAtRiskError } from "@frogg/client/internal/daemon-client";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import { isSameOrDescendantPath } from "../../utils/paths.js";

export function addDeleteOptions(cmd: Command): Command {
  return cmd
    .description(
      "Delete an agent's conversation everywhere: subagents, the provider's copy, uploads and worktrees",
    )
    .argument("[id]", "Agent ID (or prefix) - optional if --all or --cwd specified")
    .option("--all", "Delete all agents")
    .option("--cwd <path>", "Delete all agents in directory")
    .option(
      "--force-worktrees",
      "Also delete worktrees the agents made that hold uncommitted or unreachable work",
    )
    .option(
      "--delete-branches",
      "Also delete the branches the removed worktrees had checked out, unless something else uses them",
    );
}
import type {
  CommandOptions,
  SingleResult,
  OutputSchema,
  CommandError,
} from "../../output/index.js";

export interface DeleteResult {
  deletedCount: number;
  agentIds: string[];
  /** What the deletes had to leave behind, each prefixed with its agent's short id. */
  gaps: string[];
}

export const deleteSchema: OutputSchema<DeleteResult> = {
  idField: (item) => item.agentIds.join("\n"),
  columns: [{ header: "DELETED", field: "deletedCount" }],
};

export interface AgentDeleteOptions extends CommandOptions {
  all?: boolean;
  cwd?: string;
  forceWorktrees?: boolean;
  deleteBranches?: boolean;
}

export type AgentDeleteResult = SingleResult<DeleteResult>;

interface DeleteFailure {
  id: string;
  message: string;
  worktreesAtRisk: boolean;
}

const FORCE_WORKTREES_HINT =
  "Rerun with --force-worktrees to delete those worktrees and the work in them too.";

/** Warns about what was left; a named agent that could not be deleted fails the command. */
function reportDeleteOutcome(
  id: string | undefined,
  gaps: readonly string[],
  failures: readonly DeleteFailure[],
): void {
  for (const gap of gaps) {
    console.error(`Warning: ${gap}`);
  }
  const first = failures[0];
  if (id && first) {
    const error: CommandError = {
      code: first.worktreesAtRisk ? "WORKTREES_AT_RISK" : "DELETE_AGENT_FAILED",
      message: `Failed to delete agent ${first.id.slice(0, 7)}: ${first.message}`,
      ...(first.worktreesAtRisk ? { details: FORCE_WORKTREES_HINT } : {}),
    };
    throw error;
  }
  for (const failure of failures) {
    console.error(`Warning: Failed to delete agent ${failure.id.slice(0, 7)}: ${failure.message}`);
  }
  if (failures.some((failure) => failure.worktreesAtRisk)) {
    console.error(FORCE_WORKTREES_HINT);
  }
}

export async function runDeleteCommand(
  id: string | undefined,
  options: AgentDeleteOptions,
  _command: Command,
): Promise<AgentDeleteResult> {
  const host = getDaemonHost({ host: options.host });

  if (!id && !options.all && !options.cwd) {
    const error: CommandError = {
      code: "MISSING_ARGUMENT",
      message: "Agent ID required unless --all or --cwd is specified",
      details: `Usage: ${brand.cliName} agent delete <id> | --all | --cwd <path>`,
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
    if (client.getLastServerInfoMessage()?.features?.agentDelete !== true) {
      const error: CommandError = {
        code: "DAEMON_UPDATE_REQUIRED",
        message:
          "Update the host to delete agents: this host's delete keeps the provider's conversation and uploads.",
        details: `Use \`${brand.cliName} agent archive\` to hide an agent until then.`,
      };
      throw error;
    }
    const fetchPayload = await client.fetchAgents({ filter: { includeArchived: true } });
    let agents = fetchPayload.entries.map((entry) => entry.agent);
    const deletedIds: string[] = [];

    if (options.all) {
      agents = agents.filter((a) => !a.archivedAt);
    } else if (options.cwd) {
      agents = agents.filter((a) => {
        if (a.archivedAt) return false;
        return isSameOrDescendantPath(options.cwd!, a.cwd);
      });
    } else if (id) {
      const fetchResult = await client.fetchAgent({ agentId: id });
      if (!fetchResult) {
        const error: CommandError = {
          code: "AGENT_NOT_FOUND",
          message: `No agent found matching: ${id}`,
          details: `Use \`${brand.cliName} ls\` to list available agents`,
        };
        throw error;
      }
      agents = [fetchResult.agent];
    }

    // One at a time: deleting a parent takes its create_agent children with it, so a
    // child later in the list may already be gone.
    const gaps: string[] = [];
    const failures: DeleteFailure[] = [];
    for (const agent of agents) {
      if (agent.status === "running") {
        await client.cancelAgent(agent.id).catch(() => {});
      }
      try {
        const result = await client.deleteAgent(agent.id, {
          forceWorktrees: options.forceWorktrees === true,
          deleteBranches: options.deleteBranches === true,
        });
        deletedIds.push(agent.id);
        gaps.push(...result.gaps.map((gap) => `${agent.id.slice(0, 7)}: ${gap}`));
      } catch (err) {
        const gone =
          agents.length > 1 &&
          (await client.fetchAgent({ agentId: agent.id }).catch(() => undefined)) === null;
        if (gone) {
          deletedIds.push(agent.id);
          continue;
        }
        failures.push({
          id: agent.id,
          message: err instanceof Error ? err.message : String(err),
          worktreesAtRisk: err instanceof WorktreesAtRiskError,
        });
      }
    }
    reportDeleteOutcome(id, gaps, failures);

    await client.close();

    return {
      type: "single",
      data: {
        deletedCount: deletedIds.length,
        agentIds: deletedIds,
        gaps,
      },
      schema: deleteSchema,
    };
  } catch (err) {
    await client.close().catch(() => {});
    if (err && typeof err === "object" && "code" in err) {
      throw err;
    }
    const message = err instanceof Error ? err.message : String(err);
    const error: CommandError = {
      code: "DELETE_AGENT_FAILED",
      message: `Failed to delete agent(s): ${message}`,
    };
    throw error;
  }
}
