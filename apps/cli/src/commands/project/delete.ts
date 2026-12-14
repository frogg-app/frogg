import type { Command } from "commander";
import type { CommandError, CommandOptions, SingleResult } from "../../output/index.js";
import { buildDaemonConnectionCommandError, connectToDaemon } from "../../utils/client.js";

interface ProjectDeleteResult {
  projectId: string;
  deletedWorkspaceIds: string[];
  /** What the delete had to leave behind, for the user to see. */
  gaps: string[];
}

const projectDeleteSchema = {
  idField: "projectId" as const,
  columns: [
    { header: "PROJECT ID", field: "projectId" as const, width: 20 },
    {
      header: "DELETED SESSIONS",
      field: (result: ProjectDeleteResult) => result.deletedWorkspaceIds.length,
      width: 18,
    },
  ],
};

export interface ProjectDeleteOptions extends CommandOptions {
  forceWorktrees?: boolean;
}

const FORCE_WORKTREES_HINT =
  "Rerun with --force-worktrees to delete those worktrees and the work in them too.";

export async function runDeleteCommand(
  projectId: string,
  options: ProjectDeleteOptions,
  _command: Command,
): Promise<SingleResult<ProjectDeleteResult>> {
  const client = await connectToDaemon({ host: options.host }).catch((error: unknown) => {
    throw buildDaemonConnectionCommandError({ host: options.host, error });
  });

  try {
    // COMPAT(projectDelete): refuse rather than fall back to project.remove, which only
    // archived the sessions and kept their conversations; a delete that keeps them lies.
    if (client.getLastServerInfoMessage()?.features?.projectDelete !== true) {
      throw {
        code: "DAEMON_UPDATE_REQUIRED",
        message: "Update the host to delete projects: this host's remove keeps every conversation.",
        details: "Remove the project from the app sidebar to hide it until then.",
      } satisfies CommandError;
    }
    const result = await client.deleteProject({
      projectId,
      forceWorktrees: options.forceWorktrees === true,
    });
    for (const gap of result.gaps ?? []) {
      console.error(`Warning: ${gap}`);
    }
    // refusedForWorktrees covers a refusal caused only by a session's own folder, which
    // lists no worktreesAtRisk; either way --force-worktrees is the remedy.
    if (result.refusedForWorktrees || result.worktreesAtRisk?.length) {
      throw {
        code: "WORKTREES_AT_RISK",
        message: result.error ?? "Worktrees hold work that exists nowhere else.",
        details: FORCE_WORKTREES_HINT,
      } satisfies CommandError;
    }
    if (result.error) {
      throw {
        code: "PROJECT_DELETE_FAILED",
        message: result.projectDeleted
          ? result.error
          : `Deleted ${result.deletedWorkspaceIds.length} session(s), then stopped: ${result.error} The project was kept.`,
      } satisfies CommandError;
    }
    return {
      type: "single",
      data: {
        projectId,
        deletedWorkspaceIds: result.deletedWorkspaceIds,
        gaps: result.gaps ?? [],
      },
      schema: projectDeleteSchema,
    };
  } catch (error) {
    if (error && typeof error === "object" && "code" in error) {
      throw error;
    }
    const message = error instanceof Error ? error.message : String(error);
    throw { code: "PROJECT_DELETE_FAILED", message } satisfies CommandError;
  } finally {
    await client.close().catch(() => undefined);
  }
}
