// COMPAT(workspaceDelete): workspace.delete and workspace.delete.inspect.
import type { WorkspaceDeleteInspectResponse, WorkspaceDeleteResponse } from "../../messages.js";
import {
  describeWorktreesAtRisk,
  type DeletableBranch,
  type KeptWorktree,
  type DeleteConversationOptions,
  type DeleteConversationResult,
  type WorktreeAtRisk,
} from "../agent-lifecycle/agent-lifecycle-session.js";
import type { KeptDirectory } from "../../workspace-archive-service.js";
import type { PersistedWorkspaceRecord } from "../../workspace-registry.js";
import type { ChatMemorySearch } from "./chat-memory.js";

type InspectPayload = Omit<WorkspaceDeleteInspectResponse["payload"], "requestId">;
type DeletePayload = Omit<WorkspaceDeleteResponse["payload"], "requestId">;

export interface WorkspaceDeleteAgent {
  id: string;
  provider: string;
  title: string | null;
  cwd: string;
}

export interface WorkspaceDeleteDependencies {
  getWorkspace(workspaceId: string): Promise<PersistedWorkspaceRecord | null>;
  /** Every agent in the workspace, archived ones included, oldest first. */
  listWorkspaceAgents(workspaceId: string): Promise<WorkspaceDeleteAgent[]>;
  supportsNativeSessionDelete(provider: string): boolean;
  /**
   * The single-conversation delete, with its create_agent descendants: provider
   * conversation, Frogg's record, then its own uploads. `deletedAgentIds` lists every agent
   * already gone, even when `error` is set.
   */
  deleteAgent(
    agentId: string,
    options: DeleteConversationOptions,
  ): Promise<DeleteConversationResult>;
  /**
   * What deleting these agents and their create_agent descendants would do to their
   * registered worktrees and branches, and every agent it would take (`inspectDelete`).
   */
  inspectAgents(
    agentIds: string[],
    workspaceId: string,
  ): Promise<{
    atRisk: WorktreeAtRisk[];
    worktrees: WorktreeAtRisk[];
    kept: KeptWorktree[];
    deleting: string[];
    branches: DeletableBranch[];
    uploadCount: number;
  }>;
  /**
   * What removing the session's own folder loses (`inspectArchiveLoss`, shared with archive
   * and project delete): uncommitted changes and commits no ref holds, never a kept branch's
   * unpushed commits. Null when there is no Frogg-owned folder on disk to lose,
   * or another active session still uses it.
   */
  inspectFolderLoss(workspaceId: string): Promise<{ path: string; reasons: string[] } | null>;
  /** What still uses a branch (`findBranchUsers`), ignoring what this delete removes. */
  findBranchUsers(input: {
    repoRoot: string;
    branch: string;
    ignoreWorktreePaths: readonly string[];
    ignoreWorkspaceIds: readonly string[];
  }): Promise<string[]>;
  /**
   * Stops the workspace's setup, terminals and agents and removes its Frogg-owned folder
   * (`releaseWorkspaceFolder`, shared with archive); records are left alone. `keptDirectory` is
   * a folder it kept: in use by another session, or one whose teardown or removal failed.
   */
  releaseFolder(
    workspaceId: string,
  ): Promise<{ removedDirectory: boolean; keptDirectory?: KeptDirectory }>;
  removeWorkspaceRecord(workspaceId: string): Promise<void>;
  /**
   * Removes the folders the delete left empty (the conversations' record folders and the
   * worktree's project folder); returns what could not be removed.
   */
  removeLeftoverFolders(
    workspace: PersistedWorkspaceRecord,
    agentCwds: string[],
  ): Promise<string[]>;
  /**
   * A chat's own directory under `<home>/chats/`, which holds whatever its agent wrote and
   * goes with it; null for any other workspace.
   */
  chatDirectory(workspace: PersistedWorkspaceRecord): string | null;
  removeDirectory(directory: string): Promise<void>;
  /**
   * The Claude memory a chat's own directory keeps under each config directory (see
   * `findChatMemory`); found while the directory still exists.
   */
  findChatMemory(chatDirectory: string): ChatMemorySearch;
  /** Removes what `findChatMemory` found; returns what could not be removed. */
  removeChatMemory(memories: ChatMemorySearch["memories"]): Promise<string[]>;
  countBranchOnlyCommits(repoRoot: string, branch: string): Promise<number | null>;
  pathExists(path: string): Promise<boolean>;
  deleteBranch(repoRoot: string, branch: string): Promise<void>;
}

/** The branch a workspace delete may take with it: only a Frogg-owned worktree's own. */
function deletableBranch(
  workspace: PersistedWorkspaceRecord,
): { repoRoot: string; name: string; worktreePath: string } | null {
  if (
    workspace.kind !== "worktree" ||
    !workspace.isFroggOwnedWorktree ||
    !workspace.branch ||
    !workspace.mainRepoRoot
  ) {
    return null;
  }
  return {
    repoRoot: workspace.mainRepoRoot,
    name: workspace.branch,
    worktreePath: workspace.worktreeRoot ?? workspace.cwd,
  };
}

/** The session's own Frogg worktree folder, which the delete removes; null for any other. */
function ownFolder(workspace: PersistedWorkspaceRecord): string | null {
  return workspace.kind === "worktree" && workspace.isFroggOwnedWorktree
    ? (workspace.worktreeRoot ?? workspace.cwd)
    : null;
}

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

/**
 * Deleting a workspace is archiving it with its conversations deleted instead of archived and
 * its record removed instead of kept. It cannot be atomic: conversations go one at a time and
 * the first failure stops everything after it, leaving the workspace in place with what is
 * already gone reported honestly.
 */
export class WorkspaceDeleteService {
  constructor(private readonly deps: WorkspaceDeleteDependencies) {}

  async inspect(workspaceId: string): Promise<InspectPayload> {
    const workspace = await this.requireWorkspace(workspaceId);
    const agents = await this.deps.listWorkspaceAgents(workspaceId);
    const branch = deletableBranch(workspace);
    const { atRisk, worktrees, kept, branches, uploadCount } = await this.deps.inspectAgents(
      agents.map((agent) => agent.id),
      workspaceId,
    );
    const branchUsers = branch ? await this.branchUsers(branch, workspaceId) : [];
    const folder = ownFolder(workspace);
    return {
      workspaceId,
      conversationCount: agents.length,
      ...(atRisk.length > 0 ? { worktreesAtRisk: atRisk } : {}),
      folder,
      // The folder's losses come from the same read archive uses, so the dialog warns about
      // uncommitted changes and commits no ref holds, never a kept branch's unpushed commits.
      ...(folder !== null
        ? { folderRisks: (await this.deps.inspectFolderLoss(workspaceId))?.reasons ?? [] }
        : {}),
      worktrees,
      keptWorktrees: kept.map(({ path, usedBy }) => ({ path, usedBy })),
      uploadCount,
      ...(branches.length > 0
        ? {
            agentBranches: branches.map((agentBranch) => ({
              name: agentBranch.name,
              uniqueCommitCount: agentBranch.uniqueCommitCount,
              usedBy: agentBranch.usedBy,
            })),
          }
        : {}),
      undeletableAgents: this.undeletable(agents).map((agent) => ({
        agentId: agent.id,
        title: agent.title,
        provider: agent.provider,
      })),
      branch: branch
        ? {
            name: branch.name,
            uniqueCommitCount: await this.deps
              .countBranchOnlyCommits(branch.repoRoot, branch.name)
              .catch(() => null),
            ...(branchUsers.length > 0 ? { usedBy: branchUsers } : {}),
          }
        : null,
      error: null,
    };
  }

  async delete(
    workspaceId: string,
    options: { deleteBranch: boolean; deleteAgentBranches?: boolean; forceWorktrees?: boolean },
  ): Promise<DeletePayload> {
    const result: DeletePayload = {
      workspaceId,
      deletedAgentIds: [],
      failedAgentId: null,
      workspaceDeleted: false,
      removedDirectory: false,
      branchDeleted: false,
      error: null,
    };
    const gaps: string[] = [];
    // The agents' branches git refused; reported however the delete ends.
    const branchErrors: string[] = [];
    const finish = (): DeletePayload => {
      if (branchErrors.length > 0) {
        result.error = [result.error, ...branchErrors].filter(Boolean).join(" ");
      }
      return gaps.length > 0 ? { ...result, gaps: [...new Set(gaps)] } : result;
    };
    const workspace = await this.requireWorkspace(workspaceId);
    const branch = deletableBranch(workspace);
    if (options.deleteBranch && !branch) {
      throw new Error("This workspace has no worktree branch of its own to delete.");
    }
    const agents = await this.deps.listWorkspaceAgents(workspaceId);
    const blocked = this.undeletable(agents);
    if (blocked.length > 0) {
      const providers = [...new Set(blocked.map((agent) => agent.provider))].join(", ");
      throw new Error(
        `${blocked.length} conversation(s) use a provider without a delete (${providers}); nothing was deleted.`,
      );
    }
    // Checked for every conversation before the first goes, so a refusal deletes nothing.
    const { atRisk, deleting } = await this.deps.inspectAgents(
      agents.map((agent) => agent.id),
      workspaceId,
    );
    if (atRisk.length > 0 && !options.forceWorktrees) {
      result.error = describeWorktreesAtRisk(atRisk);
      return { ...finish(), worktreesAtRisk: atRisk };
    }
    // The folder goes before anything is deleted: a teardown or removal that fails stops the
    // delete with the session and every conversation as they were. Never an archive.
    const { removedDirectory, keptDirectory } = await this.deps.releaseFolder(workspaceId);
    result.removedDirectory = removedDirectory;
    if (keptDirectory?.reason === "in_use") {
      gaps.push(
        `The worktree folder ${keptDirectory.path} was kept: another session still uses it.`,
      );
    } else if (keptDirectory) {
      result.error = `Nothing was deleted: the worktree folder ${keptDirectory.path} could not be removed (${keptDirectory.error ?? "unknown error"}).`;
      return finish();
    }
    const deleteOptions: DeleteConversationOptions = {
      forceWorktrees: options.forceWorktrees === true,
      alsoDeleting: new Set(deleting),
      deletingWorkspaceId: workspaceId,
      deleteBranches: options.deleteAgentBranches === true,
    };

    for (const agent of agents) {
      // Deleting a parent takes its descendants with it; they are already gone.
      if (result.deletedAgentIds.includes(agent.id)) continue;
      const outcome = await this.deps.deleteAgent(agent.id, deleteOptions);
      result.deletedAgentIds.push(...outcome.deletedAgentIds);
      gaps.push(...outcome.gaps);
      branchErrors.push(...(outcome.branchErrors ?? []));
      if (outcome.error) {
        result.failedAgentId = agent.id;
        result.error = outcome.error;
        return finish();
      }
    }

    const chatDirectory = this.deps.chatDirectory(workspace);
    // Claude keys a chat's memory by its folder's real path, so find it before the folder goes.
    const chatMemory = chatDirectory ? this.deps.findChatMemory(chatDirectory) : null;
    if (chatDirectory) {
      await this.deps.removeDirectory(chatDirectory);
      result.removedDirectory = true;
    }
    if (chatMemory) {
      gaps.push(...chatMemory.gaps, ...(await this.deps.removeChatMemory(chatMemory.memories)));
    }
    await this.deps.removeWorkspaceRecord(workspaceId);
    result.workspaceDeleted = true;
    gaps.push(
      ...(await this.deps.removeLeftoverFolders(
        workspace,
        agents.map((agent) => agent.cwd),
      )),
    );

    if (options.deleteBranch && branch) {
      // An archived worktree's folder is usually gone already; that counts as removed.
      // Checked again now: something may have started using it since the dialog.
      const users = await this.branchUsers(branch, workspaceId);
      if (users.length > 0) {
        gaps.push(`Branch ${branch.name} was kept: ${users.join(", ")} still uses it.`);
        return finish();
      }
      const folderGone = removedDirectory || !(await this.deps.pathExists(branch.worktreePath));
      if (!folderGone) {
        result.error = `The workspace was deleted, but branch ${branch.name} was kept: its worktree folder is still in use, so git cannot delete the branch.`;
        return finish();
      }
      try {
        await this.deps.deleteBranch(branch.repoRoot, branch.name);
        result.branchDeleted = true;
      } catch (error) {
        result.error = `The workspace was deleted, but branch ${branch.name} was not: ${errorMessage(error, "git failed")}`;
      }
    }
    return finish();
  }

  /** What still uses the session's own branch, besides the session and its folder. */
  private async branchUsers(
    branch: NonNullable<ReturnType<typeof deletableBranch>>,
    workspaceId: string,
  ): Promise<string[]> {
    try {
      return await this.deps.findBranchUsers({
        repoRoot: branch.repoRoot,
        branch: branch.name,
        ignoreWorktreePaths: [branch.worktreePath],
        ignoreWorkspaceIds: [workspaceId],
      });
    } catch (error) {
      // Unknown counts as in use: a branch is never deleted on a guess.
      return [`whatever git could not list (${errorMessage(error, "git failed")})`];
    }
  }

  private undeletable(agents: WorkspaceDeleteAgent[]): WorkspaceDeleteAgent[] {
    return agents.filter((agent) => !this.deps.supportsNativeSessionDelete(agent.provider));
  }

  private async requireWorkspace(workspaceId: string): Promise<PersistedWorkspaceRecord> {
    const workspace = await this.deps.getWorkspace(workspaceId);
    if (!workspace) throw new Error(`Workspace not found: ${workspaceId}`);
    return workspace;
  }
}
