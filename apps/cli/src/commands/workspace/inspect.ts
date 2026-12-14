import type { Command } from "commander";
import { getParentAgentIdFromLabels } from "@frogg/protocol/agent-labels";
import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import { connectToDaemon, getDaemonHost } from "../../utils/client.js";
import type { CommandError, ListResult, OutputSchema } from "../../output/index.js";
import { fetchAllAgents, resolveWorkspaceIdArg } from "./shared.js";

/** One session in a workspace: which `s_…` belongs to which `w_…`. */
export interface WorkspaceSessionRow {
  workspaceId: string;
  workspaceShortId: string;
  sessionId: string;
  agentId: string;
  shortId: string;
  name: string;
  status: string;
  /** Empty for a top-level session; the parent's short agent ID for a subagent. */
  parent: string;
  archived: boolean;
}

const workspaceSessionSchema: OutputSchema<WorkspaceSessionRow> = {
  idField: "agentId",
  columns: [
    { header: "SESSION", field: "sessionId", width: 12 },
    { header: "AGENT ID", field: "shortId", width: 9 },
    { header: "NAME", field: "name", width: 30 },
    { header: "STATUS", field: "status", width: 10 },
    { header: "PARENT", field: "parent", width: 9 },
  ],
};

export async function runInspectCommand(
  workspaceIdArg: string,
  options: { host?: string; all?: boolean },
  _command: Command,
): Promise<ListResult<WorkspaceSessionRow>> {
  const host = getDaemonHost({ host: options.host });
  const client = await connectToDaemon({ host: options.host }).catch((error: unknown) => {
    const message = error instanceof Error ? error.message : String(error);
    throw {
      code: "DAEMON_NOT_RUNNING",
      message: `Cannot connect to daemon at ${host}: ${message}`,
    } satisfies CommandError;
  });
  try {
    const workspaceId = await resolveWorkspaceIdArg(client, workspaceIdArg);
    const agents = (await fetchAllAgents(client, options.all === true)).filter(
      (agent) => agent.workspaceId === workspaceId,
    );
    // Top-level sessions first, each followed by its subagents.
    const order = (agentId: string, parentId: string | null) =>
      `${parentId ?? agentId}\u0000${parentId ? "1" : "0"}`;
    agents.sort((a, b) =>
      order(a.id, getParentAgentIdFromLabels(a.labels)).localeCompare(
        order(b.id, getParentAgentIdFromLabels(b.labels)),
      ),
    );
    const data = agents.map((agent): WorkspaceSessionRow => {
      const parentId = getParentAgentIdFromLabels(agent.labels);
      return {
        workspaceId,
        workspaceShortId: toWorkspaceShortId(workspaceId),
        sessionId: toSessionId(agent.id),
        agentId: agent.id,
        shortId: agent.id.slice(0, 7),
        name: agent.title ?? "-",
        status: agent.archivedAt ? "archived" : agent.status,
        parent: parentId ? parentId.slice(0, 7) : "",
        archived: Boolean(agent.archivedAt),
      };
    });
    return { type: "list", data, schema: workspaceSessionSchema };
  } finally {
    await client.close().catch(() => undefined);
  }
}
