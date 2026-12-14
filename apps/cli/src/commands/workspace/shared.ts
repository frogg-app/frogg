import type { AgentSnapshotPayload, WorkspaceDescriptorPayload } from "@frogg/protocol/messages";
import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import {
  isSessionIdInput,
  isWorkspaceShortIdInput,
  normalizeSessionIdInput,
} from "@frogg/protocol/session-reference";
import type { connectToDaemon } from "../../utils/client.js";
import type { CommandError, OutputSchema } from "../../output/index.js";

type DaemonClient = Awaited<ReturnType<typeof connectToDaemon>>;

export interface WorkspaceRow {
  workspaceId: string;
  /** The `w_…` ID the app shows for this workspace. */
  shortId: string;
  project: string;
  name: string;
  isolation: "local" | "worktree";
  /** Sessions (agents and the subagents they started) in this workspace, archived excluded. */
  sessions: number;
  cwd: string;
}

export const workspaceSchema: OutputSchema<WorkspaceRow> = {
  idField: "workspaceId",
  columns: [
    { header: "WORKSPACE ID", field: "workspaceId", width: 20 },
    { header: "ID", field: "shortId", width: 12 },
    { header: "PROJECT", field: "project", width: 20 },
    { header: "NAME", field: "name", width: 22 },
    { header: "ISOLATION", field: "isolation", width: 10 },
    { header: "SESSIONS", field: "sessions", width: 8 },
    { header: "CWD", field: "cwd", width: 42 },
  ],
};

export function toWorkspaceRow(
  workspace: WorkspaceDescriptorPayload,
  sessions: number = 0,
): WorkspaceRow {
  return {
    workspaceId: workspace.id,
    shortId: toWorkspaceShortId(workspace.id),
    project: workspace.projectDisplayName,
    name: workspace.name,
    isolation: workspace.workspaceKind === "worktree" ? "worktree" : "local",
    sessions,
    cwd: workspace.workspaceDirectory,
  };
}

export async function fetchAllWorkspaces(
  client: DaemonClient,
): Promise<WorkspaceDescriptorPayload[]> {
  const workspaces: WorkspaceDescriptorPayload[] = [];
  let cursor: string | undefined;
  do {
    const payload = await client.fetchWorkspaces({
      page: { limit: 200, ...(cursor ? { cursor } : {}) },
    });
    workspaces.push(...payload.entries);
    cursor = payload.pageInfo.nextCursor ?? undefined;
  } while (cursor);
  return workspaces;
}

export async function fetchAllAgents(
  client: DaemonClient,
  includeArchived: boolean,
): Promise<AgentSnapshotPayload[]> {
  const payload = await client.fetchAgents({ filter: { includeArchived } });
  return payload.entries.map((entry) => entry.agent);
}

/**
 * The `wks_…` ID a user-typed workspace reference names. Accepts the full ID, the `w_…` the
 * app shows, or (COMPAT(workspaceSessionId)) the `s_…` the app showed before `w_…` existed.
 * Anything else passes through for the daemon to judge.
 */
export async function resolveWorkspaceIdArg(client: DaemonClient, input: string): Promise<string> {
  const trimmed = input.trim();
  let shortForm: ((workspaceId: string) => string) | null = null;
  if (isWorkspaceShortIdInput(trimmed)) {
    shortForm = toWorkspaceShortId;
  } else if (isSessionIdInput(trimmed)) {
    shortForm = toSessionId;
  }
  if (!shortForm) {
    return trimmed;
  }
  const wanted = normalizeSessionIdInput(trimmed);
  const match = (await fetchAllWorkspaces(client)).find(
    (workspace) => shortForm(workspace.id) === wanted,
  );
  if (!match) {
    throw {
      code: "WORKSPACE_NOT_FOUND",
      message: `Workspace not found: ${trimmed}`,
    } satisfies CommandError;
  }
  return match.id;
}
