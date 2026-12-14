import type { Command } from "commander";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import type { CommandError, ListResult } from "../../output/index.js";
import {
  fetchAllAgents,
  fetchAllWorkspaces,
  toWorkspaceRow,
  workspaceSchema,
  type WorkspaceRow,
} from "./shared.js";

export async function runLsCommand(
  options: { host?: string },
  _command: Command,
): Promise<ListResult<WorkspaceRow>> {
  const host = getDaemonHost({ host: options.host });
  const client = await connectToDaemon({ host: options.host }).catch((error: unknown) => {
    const message = error instanceof Error ? error.message : String(error);
    throw {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${host}: ${message}`,
    } satisfies CommandError;
  });
  try {
    const [workspaces, agents] = await Promise.all([
      fetchAllWorkspaces(client),
      fetchAllAgents(client, false),
    ]);
    const sessionCounts = new Map<string, number>();
    for (const agent of agents) {
      if (agent.workspaceId) {
        sessionCounts.set(agent.workspaceId, (sessionCounts.get(agent.workspaceId) ?? 0) + 1);
      }
    }
    return {
      type: "list",
      data: workspaces.map((workspace) =>
        toWorkspaceRow(workspace, sessionCounts.get(workspace.id) ?? 0),
      ),
      schema: workspaceSchema,
    };
  } finally {
    await client.close().catch(() => undefined);
  }
}
