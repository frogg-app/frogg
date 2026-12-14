// Agent delete, archive, detach and auto-resume cancellation RPCs.
// Extracted from session.ts.
import { getErrorMessageOr } from "@frogg/protocol/error-utils";
import type { Logger } from "pino";
import type { AgentManager } from "../../agent/agent-manager.js";
import type {
  AgentStorage,
  ProviderWorktreeRecord,
  StoredAgentRecord,
} from "../../agent/agent-storage.js";
import {
  archiveAgentCommand,
  closeAgentCommand,
  detachAgentCommand,
} from "../../agent/lifecycle-command.js";
import type { ProviderWorktreeState, WorktreeRiskReason } from "../../agent/agent-data/index.js";
import type { SessionOutboundMessage } from "../../messages.js";
import { isPathInsideRoot } from "../../../utils/path.js";
import type { AgentUpdatesService } from "../agent-updates/agent-updates-service.js";
import type { ChatMemorySearch } from "../workspace-delete/chat-memory.js";

type DeleteFencedAgentStorage = AgentStorage & {
  beginDelete(agentId: string): void;
};

function beginAgentDeleteIfSupported(agentStorage: AgentStorage, agentId: string): void {
  if ("beginDelete" in agentStorage && typeof agentStorage.beginDelete === "function") {
    (agentStorage as DeleteFencedAgentStorage).beginDelete(agentId);
  }
}

export interface AgentLifecycleSessionDependencies {
  agentManager: AgentManager;
  agentStorage: AgentStorage;
  agentUpdates: AgentUpdatesService;
  logger: Logger;
  emit(message: SessionOutboundMessage): void;
  emitWorkspaceUpdate(workspaceId: string): Promise<void>;
  emitWorkspaceUpdates(workspaceIds: Iterable<string>): Promise<void>;
  resolveDelegationRootWorkspaceId(agentId: string): Promise<string | null>;
  /** A chat's own directory for an agent cwd (`chatOwnDirectory`); null for any other cwd. */
  chatDirectory(cwd: string): string | null;
  /** The Claude memory a chat's own directory keeps (see `findChatMemory`). */
  findChatMemory(chatDirectory: string): ChatMemorySearch;
  /** Removes what `findChatMemory` found; returns what could not be removed. */
  removeChatMemory(memories: ChatMemorySearch["memories"]): Promise<string[]>;
  /** What removing a registered worktree would lose (`inspectProviderWorktree`). */
  inspectProviderWorktree(worktree: ProviderWorktreeRecord): Promise<ProviderWorktreeState>;
  /** Removes a registered worktree (`removeProviderWorktree`); throws when it is still there. */
  removeProviderWorktree(
    worktree: ProviderWorktreeRecord,
    options: { force: boolean },
  ): Promise<void>;
  /**
   * Folders other than agents' that keep a worktree in use, as the stale sweep counts them:
   * project roots and unarchived workspaces. `user` names the holder for a person.
   */
  listReferencedPaths(): Promise<{ path: string; user: string; workspaceId: string | null }[]>;
  /** Commits only this branch reaches (`countBranchOnlyCommits`, the shared test). */
  countBranchOnlyCommits(repoRoot: string, branch: string): Promise<number>;
  /** What still uses a branch (`findBranchUsers`), ignoring what this delete removes. */
  findBranchUsers(input: {
    repoRoot: string;
    branch: string;
    ignoreWorktreePaths: readonly string[];
    ignoreWorkspaceIds: readonly string[];
  }): Promise<string[]>;
  /** `git branch -D` after pruning (`deleteLocalBranch`). */
  deleteLocalBranch(repoRoot: string, branch: string): Promise<void>;
  /** Uploads only these agents hold, which deleting them deletes (`countUploadsOnlyClaimedBy`). */
  countUploadsOnlyClaimedBy(agentIds: ReadonlySet<string>): Promise<number>;
}

/**
 * A branch a removed worktree had checked out, offered for deletion the way a session delete
 * offers its own: never while `usedBy` names something else that still uses it.
 */
export interface DeletableBranch {
  name: string;
  repoRoot: string;
  /** Commits that exist only on it; null when git could not count them. */
  uniqueCommitCount: number | null;
  usedBy: string[];
}

/** A registered worktree whose removal would lose work; deleted only once the user confirms. */
/**
 * A registered worktree a delete removes. `reasons` is empty when removing it loses nothing;
 * otherwise it is at risk and goes only once the user confirms.
 */
export interface WorktreeAtRisk {
  agentId: string;
  /** The title of the agent that made it, to name it for a person; null when untitled. */
  agentTitle: string | null;
  path: string;
  branch: string | null;
  reasons: WorktreeRiskReason[];
}

/** A registered worktree a delete keeps because something that stays still uses it. */
export interface KeptWorktree {
  agentId: string;
  path: string;
  usedBy: string[];
}

export interface DeleteConversationOptions {
  /** The user confirmed losing what the at-risk worktrees hold. */
  forceWorktrees?: boolean;
  /** Other agents the same operation deletes (a workspace delete's), so they keep nothing. */
  alsoDeleting?: ReadonlySet<string>;
  /** The workspace the same operation deletes, whose folder then keeps no worktree in use. */
  deletingWorkspaceId?: string;
  /** The user opted in to deleting the removed worktrees' branches nothing else uses. */
  deleteBranches?: boolean;
}

export interface DeleteConversationResult {
  deletedAgentIds: string[];
  error: string | null;
  gaps: string[];
  /** Set when the delete was refused, with nothing deleted, for want of confirmation. */
  worktreesAtRisk?: WorktreeAtRisk[];
  /**
   * Branches the user asked to delete that git would not delete; everything else is gone.
   * Separate from `error` so a session delete carries on with its other conversations.
   */
  branchErrors?: string[];
}

interface WorktreeRemovalPlan {
  /** Worktrees something that stays still uses; never removed. */
  kept: KeptWorktree[];
  keptKeys: Set<string>;
  /** Every worktree this delete removes, with the branch each has checked out now. */
  removing: (WorktreeAtRisk & { repoRoot: string | null })[];
  atRisk: WorktreeAtRisk[];
}

function keptGap(worktree: KeptWorktree): string {
  return `The worktree ${worktree.path} was kept: ${worktree.usedBy.join(", ")} still uses it.`;
}

function withoutRepoRoot({
  repoRoot: _repoRoot,
  ...worktree
}: WorktreeAtRisk & { repoRoot: string | null }): WorktreeAtRisk {
  return worktree;
}

const RISK_WORDS: Partial<Record<string, string>> = {
  uncommitted_changes: "uncommitted changes",
  locked: "locked",
  unreachable_commits: "commits no branch holds",
  unknown_state: "a state git could not read",
};

function worktreeKey(agentId: string, worktreePath: string): string {
  return `${agentId}\0${worktreePath}`;
}

export class AgentLifecycleSession {
  constructor(private readonly deps: AgentLifecycleSessionDependencies) {}

  /**
   * delete_agent_request, the legacy delete older clients send. It runs the same delete as
   * agent.delete.request so there is one delete; only the reply differs: `agent_deleted` on
   * success, `rpc_error` when the delete refuses or fails. That reply has no room for gaps, so
   * they are logged; Frogg's own clients send agent.delete.request to see them. It cannot
   * confirm losing worktrees' work, so such worktrees refuse it. An id with no stored record
   * still answers `agent_deleted`, as it did.
   */
  async delete(agentId: string, requestId: string): Promise<void> {
    await this.deps.agentManager.flush();
    if (!(await this.deps.agentStorage.get(agentId))) {
      await this.removeRecord(agentId, requestId);
      return;
    }
    const { error, gaps } = await this.deleteConversation(agentId, requestId);
    if (gaps.length > 0) {
      this.deps.logger.warn({ agentId, gaps }, `Agent ${agentId} delete left data behind`);
    }
    if (error) {
      this.deps.emit({
        type: "rpc_error",
        payload: {
          requestId,
          requestType: "delete_agent_request",
          error,
          code: "delete_failed",
        },
      });
    }
  }

  /** Stops the agent and removes Frogg's record of it; nothing the provider or uploads hold. */
  private async removeRecord(agentId: string, requestId: string): Promise<void> {
    this.deps.logger.info({ agentId }, `Deleting agent ${agentId} from registry`);

    const knownWorkspaceId =
      this.deps.agentManager.getAgent(agentId)?.workspaceId ??
      (await this.deps.agentStorage.get(agentId))?.workspaceId ??
      null;

    // File-backed storage still needs an early delete fence before closeAgent().
    beginAgentDeleteIfSupported(this.deps.agentStorage, agentId);

    if (this.deps.agentManager.getAgent(agentId)) {
      try {
        await closeAgentCommand({ agentManager: this.deps.agentManager }, agentId);
      } catch (error) {
        this.deps.logger.warn(
          { err: error, agentId },
          `Failed to close agent ${agentId} during delete`,
        );
      }
    }

    // Drain queued persistence from the just-closed agent before removing its
    // durable snapshot, otherwise an in-flight background write can recreate it.
    await this.deps.agentManager.flush();

    try {
      await this.deps.agentStorage.remove(agentId);
      await this.deps.agentManager.deleteAgentState(agentId);
    } catch (error) {
      this.deps.logger.error({ err: error, agentId }, `Failed to fully delete agent ${agentId}`);
    }

    this.deps.emit({
      type: "agent_deleted",
      payload: {
        agentId,
        requestId,
      },
    });

    await this.deps.agentUpdates.removeAgent(agentId);

    if (knownWorkspaceId) {
      await this.deps.emitWorkspaceUpdate(knownWorkspaceId);
    }
  }

  /**
   * COMPAT(agentDelete): agent.delete.request. Deletes the conversation from the
   * provider first and only then Frogg's record, so a provider without a delete, or
   * one whose delete fails, leaves the agent in place (stopped) with the error shown.
   */
  async deleteWithNativeSession(
    agentId: string,
    requestId: string,
    options: { forceWorktrees?: boolean; deleteBranches?: boolean } = {},
  ): Promise<void> {
    const result = await this.deleteConversation(agentId, requestId, options);
    const { gaps, worktreesAtRisk } = result;
    const error = result.error ?? (result.branchErrors?.join(" ") || null);
    this.deps.emit({
      type: "agent.delete.response",
      payload: {
        requestId,
        agentId,
        error,
        ...(gaps.length > 0 ? { gaps } : {}),
        ...(worktreesAtRisk ? { worktreesAtRisk } : {}),
      },
    });
  }

  /** COMPAT(agentDeleteBranches): agent.delete.inspect, for the delete dialog. */
  async inspectForDelete(agentId: string, requestId: string): Promise<void> {
    try {
      const { atRisk, worktrees, kept, branches, uploadCount } = await this.inspectDelete([
        agentId,
      ]);
      this.deps.emit({
        type: "agent.delete.inspect.response",
        payload: {
          requestId,
          agentId,
          worktreesAtRisk: atRisk,
          worktrees,
          keptWorktrees: kept.map(({ path, usedBy }) => ({ path, usedBy })),
          uploadCount,
          branches: branches.map((branch) => ({
            name: branch.name,
            uniqueCommitCount: branch.uniqueCommitCount,
            usedBy: branch.usedBy,
          })),
          error: null,
        },
      });
    } catch (error) {
      this.deps.emit({
        type: "agent.delete.inspect.response",
        payload: {
          requestId,
          agentId,
          worktreesAtRisk: [],
          branches: [],
          error: getErrorMessageOr(error, "Could not check what the delete would remove"),
        },
      });
    }
  }

  /**
   * The whole conversation delete, also run once per conversation by a workspace delete.
   * Deleting is for redaction and reclaiming space, so it takes the agent's create_agent
   * descendants with it (or detaches them, where archiving would) and reports in `gaps`
   * anything it had to leave behind.
   *
   * `deletedAgentIds` lists every agent already gone when it returns, including after a
   * failure: descendants go first, so a failure never leaves a child pointing at a deleted
   * parent. `error` set with the root in `deletedAgentIds` means only its uploads were left.
   *
   * Registered worktrees holding work that would be lost refuse the whole delete, before
   * anything changes, until the user confirms (`forceWorktrees`); then they all go. Only a
   * worktree something that stays still uses is kept, and reported.
   */
  async deleteConversation(
    agentId: string,
    requestId: string,
    options: DeleteConversationOptions = {},
  ): Promise<DeleteConversationResult> {
    const deletedAgentIds: string[] = [];
    const gaps: string[] = [];
    const fail = (error: unknown, fallback: string) => {
      this.deps.logger.error({ err: error, agentId }, `Failed to delete agent ${agentId}`);
      return { deletedAgentIds, error: getErrorMessageOr(error, fallback), gaps: unique(gaps) };
    };
    let plan: Awaited<ReturnType<AgentManager["planDeleteCascade"]>>;
    let worktrees: WorktreeRemovalPlan;
    let branches: DeletableBranch[] = [];
    try {
      await this.deps.agentManager.flush();
      plan = await this.deps.agentManager.planDeleteCascade(agentId);
      const blocked = plan.deletions.filter(
        (record) => !this.deps.agentManager.supportsNativeSessionDelete(record.provider),
      );
      const blockedRoot = blocked.find((record) => record.id === agentId);
      if (blockedRoot) {
        throw new Error(
          `"${blockedRoot.provider}" conversations cannot be deleted: the provider has no delete. Archive the agent instead.`,
        );
      }
      if (blocked.length > 0) {
        const providers = [...new Set(blocked.map((record) => record.provider))].join(", ");
        throw new Error(
          `This conversation has subagents whose provider cannot delete conversations (${providers}); nothing was deleted.`,
        );
      }
      worktrees = await this.planWorktreeRemoval(plan.deletions, {
        deleting: new Set([...(options.alsoDeleting ?? []), ...plan.deletions.map((r) => r.id)]),
        deletingWorkspaceId: options.deletingWorkspaceId,
      });
      gaps.push(...worktrees.kept.map(keptGap));
      if (options.deleteBranches) {
        branches = await this.planBranches(worktrees, options.deletingWorkspaceId);
      }
      if (worktrees.atRisk.length > 0 && !options.forceWorktrees) {
        return {
          deletedAgentIds,
          error: describeWorktreesAtRisk(worktrees.atRisk),
          gaps: unique(gaps),
          worktreesAtRisk: worktrees.atRisk,
        };
      }
      for (const childId of plan.detachIds) {
        await detachAgentCommand({ agentManager: this.deps.agentManager }, childId);
      }
    } catch (error) {
      return fail(error, "Failed to delete agent");
    }
    const forced = new Set(
      options.forceWorktrees
        ? worktrees.atRisk.map((worktree) => worktreeKey(worktree.agentId, worktree.path))
        : [],
    );
    for (const record of plan.deletions) {
      try {
        gaps.push(
          ...(await this.deleteOneConversation(record.id, {
            keep: worktrees.keptKeys,
            force: forced,
          })),
        );
      } catch (error) {
        return fail(error, "Failed to delete agent");
      }
      // Descendants get their own request id: a legacy client resolves its delete on the
      // first agent_deleted carrying its request id, which must be the root's, sent last.
      await this.removeRecord(
        record.id,
        record.id === agentId ? requestId : `${requestId}:cascade:${record.id}`,
      );
      deletedAgentIds.push(record.id);
      // Last, so a failure here never leaves a half-deleted conversation; the agent is gone
      // and the error says which part was left behind.
      try {
        gaps.push(...(await this.deleteOwnUploads(record)));
      } catch (error) {
        return fail(
          new Error(
            `The conversation was deleted, but its uploads were not: ${getErrorMessageOr(error, "unknown error")}`,
          ),
          "Failed to delete uploads",
        );
      }
    }
    gaps.push(...(await this.removeChatMemoryOf(plan.deletions)));
    // Last, once the worktrees that had them checked out are gone, as a session delete does.
    const branchOutcome = await this.deleteBranches(
      branches,
      worktrees,
      options.deletingWorkspaceId,
    );
    gaps.push(...branchOutcome.gaps);
    return {
      deletedAgentIds,
      error: null,
      gaps: unique(gaps),
      ...(branchOutcome.errors.length > 0 ? { branchErrors: branchOutcome.errors } : {}),
    };
  }

  /**
   * What deleting these agents (each with its create_agent descendants) would do to their
   * registered worktrees, for a delete's confirmation: those holding work that would be lost,
   * and the branches the delete can offer to remove.
   */
  async inspectDelete(
    agentIds: readonly string[],
    options: { deletingWorkspaceId?: string } = {},
  ): Promise<{
    atRisk: WorktreeAtRisk[];
    /** Every worktree the delete removes, at risk or not. */
    worktrees: WorktreeAtRisk[];
    kept: KeptWorktree[];
    deleting: string[];
    branches: DeletableBranch[];
    /** Attached files only these conversations hold, which the delete removes. */
    uploadCount: number;
  }> {
    await this.deps.agentManager.flush();
    const records = new Map<string, StoredAgentRecord>();
    for (const agentId of agentIds) {
      for (const record of (await this.deps.agentManager.planDeleteCascade(agentId)).deletions) {
        records.set(record.id, record);
      }
    }
    const plan = await this.planWorktreeRemoval([...records.values()], {
      deleting: new Set(records.keys()),
      deletingWorkspaceId: options.deletingWorkspaceId,
    });
    return {
      atRisk: plan.atRisk,
      worktrees: plan.removing.map(withoutRepoRoot),
      kept: plan.kept,
      deleting: [...records.keys()],
      branches: await this.planBranches(plan, options.deletingWorkspaceId),
      uploadCount: await this.deps.countUploadsOnlyClaimedBy(new Set(records.keys())),
    };
  }

  /** The branches the removed worktrees have checked out, with what still uses each. */
  private async planBranches(
    plan: WorktreeRemovalPlan,
    deletingWorkspaceId: string | undefined,
  ): Promise<DeletableBranch[]> {
    const branches = new Map<string, DeletableBranch>();
    for (const worktree of plan.removing) {
      if (!worktree.repoRoot || !worktree.branch) continue;
      const key = worktreeKey(worktree.repoRoot, worktree.branch);
      if (branches.has(key)) continue;
      branches.set(key, {
        name: worktree.branch,
        repoRoot: worktree.repoRoot,
        uniqueCommitCount: await this.deps
          .countBranchOnlyCommits(worktree.repoRoot, worktree.branch)
          .catch(() => null),
        usedBy: await this.branchUsers(
          worktree.repoRoot,
          worktree.branch,
          plan,
          deletingWorkspaceId,
        ),
      });
    }
    return [...branches.values()];
  }

  private async branchUsers(
    repoRoot: string,
    branch: string,
    plan: WorktreeRemovalPlan,
    deletingWorkspaceId: string | undefined,
  ): Promise<string[]> {
    try {
      return await this.deps.findBranchUsers({
        repoRoot,
        branch,
        ignoreWorktreePaths: plan.removing.map((worktree) => worktree.path),
        ignoreWorkspaceIds: deletingWorkspaceId ? [deletingWorkspaceId] : [],
      });
    } catch (error) {
      // Unknown counts as in use: a branch is never deleted on a guess.
      return [`whatever git could not list (${getErrorMessageOr(error, "git failed")})`];
    }
  }

  /** Deletes the planned branches nothing uses now; returns gaps and what git refused. */
  private async deleteBranches(
    branches: readonly DeletableBranch[],
    plan: WorktreeRemovalPlan,
    deletingWorkspaceId: string | undefined,
  ): Promise<{ gaps: string[]; errors: string[] }> {
    const gaps: string[] = [];
    const errors: string[] = [];
    for (const branch of branches) {
      const users = await this.branchUsers(branch.repoRoot, branch.name, plan, deletingWorkspaceId);
      if (users.length > 0) {
        gaps.push(`Branch ${branch.name} was kept: ${users.join(", ")} still uses it.`);
        continue;
      }
      try {
        await this.deps.deleteLocalBranch(branch.repoRoot, branch.name);
      } catch (error) {
        errors.push(
          `The conversation was deleted, but branch ${branch.name} was not: ${getErrorMessageOr(error, "git failed")}`,
        );
      }
    }
    return { gaps, errors };
  }

  /**
   * Sorts the agents' registered worktrees: kept when an agent, project or workspace that
   * stays has its folder in one, at risk when removing it would lose work, removed otherwise.
   */
  private async planWorktreeRemoval(
    records: readonly StoredAgentRecord[],
    scope: { deleting: ReadonlySet<string>; deletingWorkspaceId?: string },
  ): Promise<WorktreeRemovalPlan> {
    const plan: WorktreeRemovalPlan = { kept: [], keptKeys: new Set(), removing: [], atRisk: [] };
    if (!records.some((record) => (record.providerWorktrees ?? []).length > 0)) return plan;
    const users: { path: string; user: string }[] = [];
    for (const other of await this.deps.agentStorage.list()) {
      if (scope.deleting.has(other.id)) continue;
      users.push({ path: other.cwd, user: `agent ${other.id}` });
      for (const worktree of other.providerWorktrees ?? []) {
        users.push({ path: worktree.path, user: `agent ${other.id}` });
      }
    }
    for (const reference of await this.deps.listReferencedPaths()) {
      if (scope.deletingWorkspaceId && reference.workspaceId === scope.deletingWorkspaceId) {
        continue;
      }
      users.push(reference);
    }
    for (const record of records) {
      for (const worktree of record.providerWorktrees ?? []) {
        const usedBy = unique(
          users
            .filter((entry) => isPathInsideRoot(worktree.path, entry.path))
            .map((entry) => entry.user),
        );
        if (usedBy.length > 0) {
          plan.kept.push({ agentId: record.id, path: worktree.path, usedBy });
          plan.keptKeys.add(worktreeKey(record.id, worktree.path));
          continue;
        }
        const state = await this.deps.inspectProviderWorktree(worktree);
        const removing = {
          agentId: record.id,
          agentTitle: record.title?.trim() || null,
          path: worktree.path,
          branch: state.kind === "missing" ? worktree.branch : state.branch,
          reasons: state.kind === "at_risk" ? state.reasons : [],
          repoRoot: state.kind === "missing" ? worktree.repoRoot : state.repoRoot,
        };
        plan.removing.push(removing);
        if (removing.reasons.length > 0) plan.atRisk.push(withoutRepoRoot(removing));
      }
    }
    return plan;
  }

  /**
   * The Claude memory of each chat these conversations ran in, once no conversation is left in
   * that chat: memory is keyed by the chat's folder, so a sibling still there keeps it. The
   * folder itself stays with the chat's workspace; a workspace delete removes it.
   */
  private async removeChatMemoryOf(records: readonly StoredAgentRecord[]): Promise<string[]> {
    const directories = new Set<string>();
    for (const record of records) {
      const directory = this.deps.chatDirectory(record.cwd);
      if (directory) directories.add(directory);
    }
    if (directories.size === 0) return [];
    const gaps: string[] = [];
    try {
      const remaining = await this.deps.agentStorage.list();
      for (const directory of directories) {
        if (remaining.some((record) => this.deps.chatDirectory(record.cwd) === directory)) {
          continue;
        }
        const { memories, gaps: searchGaps } = this.deps.findChatMemory(directory);
        gaps.push(...searchGaps, ...(await this.deps.removeChatMemory(memories)));
      }
    } catch (error) {
      gaps.push(`The chat's Claude memory was kept: ${getErrorMessageOr(error, "unknown error")}`);
    }
    return gaps;
  }

  /**
   * One conversation's registered worktrees, then the provider's copy of it; returns what it
   * had to leave behind. Worktrees go first, with the agent stopped: a worktree git will not
   * remove stops the delete with the conversation still there to retry, never an unowned
   * worktree after its agent is gone. Only worktrees in `force` are removed whatever they hold.
   */
  private async deleteOneConversation(
    agentId: string,
    worktrees: { keep: ReadonlySet<string>; force: ReadonlySet<string> },
  ): Promise<string[]> {
    // A running provider process could write the conversation straight back.
    if (this.deps.agentManager.getAgent(agentId)) {
      await closeAgentCommand({ agentManager: this.deps.agentManager }, agentId);
    }
    await this.deps.agentManager.flush();
    const record = await this.deps.agentStorage.get(agentId);
    if (!record) {
      throw new Error(`Agent ${agentId} has no stored record to delete.`);
    }
    for (const worktree of record.providerWorktrees ?? []) {
      const key = worktreeKey(record.id, worktree.path);
      if (worktrees.keep.has(key)) continue;
      try {
        await this.deps.removeProviderWorktree(worktree, { force: worktrees.force.has(key) });
      } catch (error) {
        throw new Error(
          `The worktree ${worktree.path} could not be removed, so the conversation was not deleted: ${getErrorMessageOr(error, "git failed")}`,
          { cause: error },
        );
      }
      await this.deps.agentStorage.removeProviderWorktree(record.id, worktree.path);
    }
    const { gaps } = await this.deps.agentManager.deleteNativeSession({
      id: record.id,
      provider: record.provider,
      cwd: record.cwd,
      persistence: record.persistence,
      providerAccountId: record.config?.providerAccountId,
    });
    return gaps;
  }

  private async deleteOwnUploads(record: StoredAgentRecord): Promise<string[]> {
    const trackingSince = await this.deps.agentManager.uploadTrackingSince();
    await this.deps.agentManager.deleteAgentOwnUploads(record.id);
    if (trackingSince && record.createdAt < trackingSince) {
      return [
        `Files attached before upload tracking began (${trackingSince}) were kept: nothing records which conversation sent them.`,
      ];
    }
    return [];
  }

  async archive(agentId: string, requestId: string): Promise<void> {
    this.deps.logger.info({ agentId }, `Archiving agent ${agentId}`);

    const { archivedAt } = await this.archiveForClose(agentId);

    this.deps.emit({
      type: "agent_archived",
      payload: {
        agentId,
        archivedAt,
        requestId,
      },
    });
  }

  async archiveForClose(agentId: string): Promise<{ agentId: string; archivedAt: string }> {
    const { archivedAt, record: archivedRecord } = await archiveAgentCommand(
      {
        agentManager: this.deps.agentManager,
        agentStorage: this.deps.agentStorage,
        logger: this.deps.logger,
      },
      agentId,
    );

    if (this.deps.agentUpdates.hasSubscription()) {
      const payload = await this.deps.agentUpdates.emitStoredRecord(archivedRecord);
      if (payload.workspaceId) {
        await this.deps.emitWorkspaceUpdate(payload.workspaceId);
      }
    }

    return { agentId, archivedAt };
  }

  async cancelAutoResume(agentId: string, requestId: string): Promise<void> {
    const found = this.deps.agentManager.getAgent(agentId) !== null;
    if (found) this.deps.agentManager.setAgentAutoResume(agentId, null);
    this.deps.emit({
      type: "agent.cancel_auto_resume.response",
      payload: {
        requestId,
        agentId,
        accepted: found,
        error: found ? null : "Agent not found",
      },
    });
  }

  async detach(agentId: string, requestId: string): Promise<void> {
    this.deps.logger.info({ agentId, requestId }, "Detaching agent from parent");

    try {
      const result = await detachAgentCommand({ agentManager: this.deps.agentManager }, agentId);
      const affectedWorkspaceIds = new Set<string>();

      if (!result.live) {
        const payload = await this.deps.agentUpdates.emitStoredRecord(result.record);
        if (payload.workspaceId) {
          affectedWorkspaceIds.add(payload.workspaceId);
        }
      } else if (result.record.workspaceId) {
        affectedWorkspaceIds.add(result.record.workspaceId);
      }

      if (result.previousParentAgentId) {
        const rootWorkspaceId = await this.deps.resolveDelegationRootWorkspaceId(
          result.previousParentAgentId,
        );
        if (rootWorkspaceId) {
          affectedWorkspaceIds.add(rootWorkspaceId);
        }
      }

      await this.deps.emitWorkspaceUpdates(affectedWorkspaceIds);

      this.deps.emit({
        type: "agent.detach.response",
        payload: {
          requestId,
          agentId,
          accepted: true,
          error: null,
        },
      });
    } catch (error) {
      const message = getErrorMessageOr(error, "Failed to detach agent");
      this.deps.logger.error({ err: error, agentId, requestId }, "Failed to detach agent");
      this.deps.emit({
        type: "agent.detach.response",
        payload: {
          requestId,
          agentId,
          accepted: false,
          error: message,
        },
      });
    }
  }
}

/** The refusal for worktrees holding work, naming each and the agent that made it. */
export function describeWorktreesAtRisk(
  // The wire shape (agentTitle optional, reasons open), so a payload read back off a response
  // can be described too; the records this file builds satisfy it as they are.
  worktrees: readonly {
    agentId: string;
    agentTitle?: string | null;
    path: string;
    reasons: readonly string[];
  }[],
): string {
  const list = worktrees
    .map((worktree) => {
      const maker = worktree.agentTitle
        ? `"${worktree.agentTitle}"`
        : `agent ${worktree.agentId.slice(0, 7)}`;
      const reasons = worktree.reasons.map((reason) => RISK_WORDS[reason] ?? reason).join(", ");
      return `${worktree.path}, made by ${maker} (${reasons})`;
    })
    .join("; ");
  return `Nothing was deleted: these worktrees hold work the delete would lose: ${list}.`;
}

/** A session's own folder a delete would remove, with what removing it loses. */
export function describeFolderLoss(folder: { path: string; reasons: readonly string[] }): string {
  const reasons = folder.reasons.map((reason) => RISK_WORDS[reason] ?? reason).join(", ");
  return `Nothing was deleted: the session folder ${folder.path} holds work the delete would lose (${reasons}).`;
}

function unique(values: string[]): string[] {
  return [...new Set(values)];
}
