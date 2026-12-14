// COMPAT(projectDelete): project.delete and project.delete.inspect.
import type {
  ProjectDeleteInspectResponse,
  ProjectDeleteResponse,
  WorktreeAtRisk,
} from "../../messages.js";
import {
  describeFolderLoss,
  describeWorktreesAtRisk,
} from "../agent-lifecycle/agent-lifecycle-session.js";

type InspectPayload = Omit<ProjectDeleteInspectResponse["payload"], "requestId">;
type DeletePayload = Omit<ProjectDeleteResponse["payload"], "requestId">;

/** The slice of a workspace delete inspect a project delete aggregates into counts. */
export interface ProjectWorkspaceInspect {
  conversationCount: number;
  uploadCount?: number;
  worktreesAtRisk?: WorktreeAtRisk[];
  undeletableAgents: { agentId: string; title: string | null; provider: string }[];
  error: string | null;
}

/** The slice of a workspace delete result a project delete acts on. */
export interface ProjectWorkspaceDeleteResult {
  workspaceDeleted: boolean;
  error: string | null;
  gaps?: string[];
  worktreesAtRisk?: WorktreeAtRisk[];
}

export interface ProjectDeleteDependencies {
  getProject(projectId: string): Promise<{ projectId: string } | null>;
  /** Every workspace of the project, archived ones included, oldest first. */
  listProjectWorkspaceIds(projectId: string): Promise<string[]>;
  /** The workspace delete's own inspect (`WorkspaceDeleteService.inspect`). */
  inspectWorkspace(workspaceId: string): Promise<ProjectWorkspaceInspect>;
  /**
   * What removing the workspace's own folder loses (`inspectArchiveLoss`, the one shared
   * check): null, or the folder with its loss reasons, empty when removal loses nothing.
   */
  inspectFolderLoss(workspaceId: string): Promise<{ path: string; reasons: string[] } | null>;
  /**
   * The workspace delete (`WorkspaceDeleteService.delete`). The project delete never deletes
   * branches: at project scale the dialog warns in general terms and lists nothing, so no
   * branch is ever taken on a count the user did not see.
   */
  deleteWorkspace(
    workspaceId: string,
    options: { forceWorktrees: boolean },
  ): Promise<ProjectWorkspaceDeleteResult>;
  /**
   * How many imported conversations the project has (`probeProjectConversations`); null when
   * their folder could not be counted, which the delete reports as a gap.
   */
  countImportedConversations(projectId: string): Promise<number | null>;
  /** Removes them (`removeProjectConversations`); returns what it left behind. */
  removeImportedConversations(projectId: string): Promise<string[]>;
  /** Removes the project's custom icon; a failure is reported, never silent. */
  removeProjectIcon(projectId: string): Promise<void>;
  removeProjectRecord(projectId: string): Promise<void>;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

/**
 * Deleting a project is deleting every one of its sessions, archived ones included, the way a
 * session delete does, then its imported conversations, icon and record. It cannot be atomic:
 * sessions go one at a time and the first failure stops everything after it, keeping the
 * project record so what is left stays visible, with what is already gone reported honestly.
 */
export class ProjectDeleteService {
  constructor(private readonly deps: ProjectDeleteDependencies) {}

  async inspect(projectId: string): Promise<InspectPayload> {
    const project = await this.requireProject(projectId);
    const workspaceIds = await this.deps.listProjectWorkspaceIds(project.projectId);
    const payload: InspectPayload = {
      projectId: project.projectId,
      sessionCount: workspaceIds.length,
      conversationCount: 0,
      importedConversationCount: await this.deps.countImportedConversations(project.projectId),
      uploadCount: 0,
      atRiskWorktreeCount: 0,
      undeletableAgents: [],
      error: null,
    };
    for (const workspaceId of workspaceIds) {
      const inspect = await this.deps.inspectWorkspace(workspaceId);
      if (inspect.error) throw new Error(inspect.error);
      payload.conversationCount += inspect.conversationCount;
      payload.uploadCount += inspect.uploadCount ?? 0;
      payload.atRiskWorktreeCount += inspect.worktreesAtRisk?.length ?? 0;
      // The session's own folder goes too; holding work it counts like a worktree an agent
      // made, so the dialog's aggregate warning covers everything the delete can lose.
      const folder = await this.deps.inspectFolderLoss(workspaceId);
      if (folder && folder.reasons.length > 0) payload.atRiskWorktreeCount += 1;
      payload.undeletableAgents.push(...inspect.undeletableAgents);
    }
    return payload;
  }

  async delete(projectId: string, options: { forceWorktrees: boolean }): Promise<DeletePayload> {
    const project = await this.requireProject(projectId);
    const result: DeletePayload = {
      projectId: project.projectId,
      deletedWorkspaceIds: [],
      failedWorkspaceId: null,
      projectDeleted: false,
      error: null,
    };
    const gaps: string[] = [];
    const finish = (): DeletePayload =>
      gaps.length > 0 ? { ...result, gaps: [...new Set(gaps)] } : result;

    const workspaceIds = await this.deps.listProjectWorkspaceIds(project.projectId);
    // Checked across every session before the first goes, so a refusal deletes nothing.
    const undeletable: ProjectWorkspaceInspect["undeletableAgents"] = [];
    const atRisk: WorktreeAtRisk[] = [];
    const folderLosses: { path: string; reasons: string[] }[] = [];
    for (const workspaceId of workspaceIds) {
      const inspect = await this.deps.inspectWorkspace(workspaceId);
      if (inspect.error) throw new Error(inspect.error);
      undeletable.push(...inspect.undeletableAgents);
      atRisk.push(...(inspect.worktreesAtRisk ?? []));
      const folder = await this.deps.inspectFolderLoss(workspaceId);
      if (folder && folder.reasons.length > 0) folderLosses.push(folder);
    }
    if (undeletable.length > 0) {
      const providers = [...new Set(undeletable.map((agent) => agent.provider))].join(", ");
      throw new Error(
        `${undeletable.length} conversation(s) use a provider without a delete (${providers}); nothing was deleted.`,
      );
    }
    if ((atRisk.length > 0 || folderLosses.length > 0) && !options.forceWorktrees) {
      result.error = [
        ...(atRisk.length > 0 ? [describeWorktreesAtRisk(atRisk)] : []),
        ...folderLosses.map((folder) => describeFolderLoss(folder)),
      ].join(" ");
      // The flag, not the error's wording, is what tells clients forceWorktrees is the
      // remedy — a session folder alone refuses with no worktreesAtRisk to list.
      result.refusedForWorktrees = true;
      return atRisk.length > 0 ? { ...finish(), worktreesAtRisk: atRisk } : finish();
    }

    for (const workspaceId of workspaceIds) {
      // A delete that throws still stops the loop, but what is already gone and every gap
      // collected so far must reach the response; a thrown error never says "nothing happened".
      let outcome: ProjectWorkspaceDeleteResult;
      try {
        outcome = await this.deps.deleteWorkspace(workspaceId, {
          forceWorktrees: options.forceWorktrees,
        });
      } catch (error) {
        outcome = {
          workspaceDeleted: false,
          error: errorMessage(error, "the session could not be deleted"),
        };
      }
      gaps.push(...(outcome.gaps ?? []));
      if (outcome.workspaceDeleted) result.deletedWorkspaceIds.push(workspaceId);
      if (outcome.error) {
        result.failedWorkspaceId = workspaceId;
        result.error = outcome.error;
        return outcome.worktreesAtRisk?.length
          ? { ...finish(), worktreesAtRisk: outcome.worktreesAtRisk }
          : finish();
      }
    }

    gaps.push(...(await this.deps.removeImportedConversations(project.projectId)));
    try {
      await this.deps.removeProjectIcon(project.projectId);
    } catch (error) {
      gaps.push(`The project's icon was kept: ${errorMessage(error, "it could not be removed")}.`);
    }
    // Every session is gone by here; a record that cannot be removed must not hide that.
    try {
      await this.deps.removeProjectRecord(project.projectId);
    } catch (error) {
      result.error = `The project record was kept: ${errorMessage(error, "it could not be removed")}.`;
      return finish();
    }
    result.projectDeleted = true;
    return finish();
  }

  private async requireProject(projectId: string): Promise<{ projectId: string }> {
    const project = await this.deps.getProject(projectId);
    if (!project) throw new Error(`Project not found: ${projectId}`);
    return project;
  }
}
