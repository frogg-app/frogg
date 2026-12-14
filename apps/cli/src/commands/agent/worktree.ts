import path from "node:path";
import { brand } from "@frogg/branding";
import { Command } from "commander";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import { addJsonAndDaemonHostOptions } from "../../utils/command-options.js";
import {
  withOutput,
  type CommandError,
  type CommandOptions,
  type OutputSchema,
  type SingleResult,
} from "../../output/index.js";
import { resolveRunCallerAgentId } from "./run-parentage.js";

/**
 * `agent worktree register|unregister`: ties a worktree an agent's provider made (Claude Code's
 * Agent-tool isolation, `EnterWorktree`) to that agent, so the daemon counts it as the agent's
 * and does not sweep it while the agent is live. The agent comes from `$<PREFIX>_AGENT_ID`, set
 * in every agent's environment, or from `--provider-session`.
 */

export interface AgentWorktreeOptions extends CommandOptions {
  path: string;
  providerSession?: string;
}

export interface AgentWorktreeResult {
  agentId: string;
  path: string;
  status: "registered" | "unregistered" | "not-registered";
  branch: string | null;
}

const worktreeSchema: OutputSchema<AgentWorktreeResult> = {
  idField: "path",
  columns: [
    { header: "AGENT ID", field: "agentId" },
    { header: "PATH", field: "path" },
    { header: "BRANCH", field: (item) => item.branch ?? "" },
    { header: "STATUS", field: "status" },
  ],
};

export function createAgentWorktreeCommand(): Command {
  const worktree = new Command("worktree").description(
    "Register worktrees an agent's provider made, so they belong to the agent",
  );
  for (const mode of ["register", "unregister"] as const) {
    addJsonAndDaemonHostOptions(
      worktree
        .command(mode)
        .description(
          mode === "register"
            ? "Record a provider-made worktree against the current agent"
            : "Drop a worktree's registration from the current agent",
        )
        .requiredOption("--path <path>", "The worktree's directory")
        .option(
          "--provider-session <id>",
          `Find the agent by its provider session id when ${brand.envPrefix}_AGENT_ID is not set`,
        ),
    ).action(
      withOutput((options: CommandOptions, command: Command) =>
        runAgentWorktreeCommand(mode, options as AgentWorktreeOptions, command),
      ),
    );
  }
  return worktree;
}

export interface AgentWorktreeRequest {
  path: string;
  agentId?: string;
  providerSessionId?: string;
}

/** The slice of the daemon client the command uses. */
export interface AgentWorktreeClient {
  getLastServerInfoMessage(): { features?: { agentSessionData?: boolean } } | null;
  registerAgentWorktree: DaemonClient["registerAgentWorktree"];
  unregisterAgentWorktree: DaemonClient["unregisterAgentWorktree"];
}

/** The request from the options and the agent's environment; throws when no agent is named. */
export function resolveAgentWorktreeRequest(
  options: Pick<AgentWorktreeOptions, "path" | "providerSession">,
  env: Record<string, string | undefined> = process.env,
): AgentWorktreeRequest {
  const agentId = resolveRunCallerAgentId(env)?.trim() || undefined;
  const providerSessionId = options.providerSession?.trim() || undefined;
  if (!agentId && !providerSessionId) {
    throw {
      code: "MISSING_ARGUMENT",
      message: `No agent to register against: ${brand.envPrefix}_AGENT_ID is not set and --provider-session was not given`,
    } satisfies CommandError;
  }
  return {
    path: path.resolve(options.path),
    ...(agentId ? { agentId } : {}),
    ...(providerSessionId ? { providerSessionId } : {}),
  };
}

export async function applyAgentWorktree(
  client: AgentWorktreeClient,
  mode: "register" | "unregister",
  request: AgentWorktreeRequest,
): Promise<AgentWorktreeResult> {
  if (client.getLastServerInfoMessage()?.features?.agentSessionData !== true) {
    throw {
      code: "DAEMON_UPDATE_REQUIRED",
      message: "Update the host to register agent worktrees.",
    } satisfies CommandError;
  }
  if (mode === "register") {
    const payload = await client.registerAgentWorktree(request);
    if (payload.error || !payload.agentId || !payload.worktree) {
      throw {
        code: "WORKTREE_REGISTER_FAILED",
        message: payload.error ?? "The daemon did not register the worktree",
      } satisfies CommandError;
    }
    return {
      agentId: payload.agentId,
      path: payload.worktree.path,
      status: "registered",
      branch: payload.worktree.branch,
    };
  }
  const payload = await client.unregisterAgentWorktree(request);
  if (payload.error || !payload.agentId) {
    throw {
      code: "WORKTREE_UNREGISTER_FAILED",
      message: payload.error ?? "The daemon did not unregister the worktree",
    } satisfies CommandError;
  }
  return {
    agentId: payload.agentId,
    path: request.path,
    status: payload.removed ? "unregistered" : "not-registered",
    branch: null,
  };
}

export async function runAgentWorktreeCommand(
  mode: "register" | "unregister",
  options: AgentWorktreeOptions,
  _command: Command,
): Promise<SingleResult<AgentWorktreeResult>> {
  const request = resolveAgentWorktreeRequest(options);
  const host = getDaemonHost({ host: options.host });
  let client: DaemonClient;
  try {
    client = await connectToDaemon({ host: options.host });
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    throw {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${host}: ${message}`,
    } satisfies CommandError;
  }
  try {
    const data = await applyAgentWorktree(client, mode, request);
    return { type: "single", data, schema: worktreeSchema };
  } finally {
    await client.close().catch(() => undefined);
  }
}
