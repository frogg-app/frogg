import type {
  WorkspaceDeleteInspectPayload,
  WorkspaceDeletePayload,
} from "@frogg/client/internal/daemon-client";
import { i18n } from "@/localisation/i18next";
import {
  buildWorktreeArchiveRiskReasons,
  type WorktreeArchiveRisk,
} from "@/git/worktree-archive-warning";
import type { WorkspaceDescriptor } from "@/stores/session-store";
import type { ConfirmDialogAnswer, ConfirmDialogInput } from "@/utils/confirm-dialog";
import {
  buildDeleteDetails,
  buildDeleteIntro,
  describeDeleteGaps,
  describeRefusedWorktrees,
  riskLabels,
} from "@/workspace/delete-presentation";

export interface WorkspaceDeleteAvailability {
  disabled: boolean;
  /** Why Delete is disabled, shown under the menu item; null when it is enabled. */
  reason: string | null;
}

/**
 * COMPAT(workspaceDelete): Delete sits under Archive and is always shown on daemons with the
 * feature, but stays disabled until the daemon has said what it would delete, and for good
 * when any conversation, archived ones included, belongs to a provider without a delete.
 */
export function resolveWorkspaceDeleteAvailability(input: {
  inspect: WorkspaceDeleteInspectPayload | undefined;
  inspectError: unknown;
}): WorkspaceDeleteAvailability {
  if (input.inspectError) {
    const error =
      input.inspectError instanceof Error ? input.inspectError.message : String(input.inspectError);
    return { disabled: true, reason: i18n.t("sidebar.workspace.delete.inspectFailed", { error }) };
  }
  if (!input.inspect) {
    return { disabled: true, reason: i18n.t("sidebar.workspace.delete.checking") };
  }
  if (input.inspect.error) {
    return {
      disabled: true,
      reason: i18n.t("sidebar.workspace.delete.inspectFailed", { error: input.inspect.error }),
    };
  }
  if (input.inspect.undeletableAgents.length > 0) {
    const providers = [...new Set(input.inspect.undeletableAgents.map((agent) => agent.provider))];
    return {
      disabled: true,
      reason: i18n.t("sidebar.workspace.delete.blocked", { providers: providers.join(", ") }),
    };
  }
  return { disabled: false, reason: null };
}

export function buildWorkspaceDeleteDialog(input: {
  workspaceName: string;
  workspaceKind: WorkspaceDescriptor["workspaceKind"];
  risk: WorktreeArchiveRisk;
  inspect: WorkspaceDeleteInspectPayload;
  /** The session's folder as the app knows it, for a daemon whose inspect does not say. */
  folderPath?: string;
}): ConfirmDialogInput {
  const { inspect } = input;
  const appFolder = input.workspaceKind === "worktree" ? (input.folderPath ?? null) : null;
  const folderPath = inspect.folder !== undefined ? inspect.folder : appFolder;
  const details = buildDeleteDetails({
    folder: folderPath
      ? {
          path: folderPath,
          // The daemon says what removing the folder loses, from the same read archive uses,
          // so a kept branch's unpushed commits never warn.
          // COMPAT(workspaceDeleteFolderRisks): added in v1.6.11, remove the fallback after
          // 2027-11-20. A daemon that does not say leaves the app to
          // its own git state, which still counts unpushed commits.
          risks:
            inspect.folderRisks !== undefined
              ? riskLabels(inspect.folderRisks)
              : buildWorktreeArchiveRiskReasons(input.risk),
        }
      : null,
    worktrees: inspect.worktrees ?? inspect.worktreesAtRisk ?? [],
    keptWorktrees: inspect.keptWorktrees ?? [],
    branches: [...(inspect.branch ? [inspect.branch] : []), ...(inspect.agentBranches ?? [])],
  });
  return {
    title: i18n.t("sidebar.workspace.delete.title", { workspaceName: input.workspaceName }),
    message: [
      buildDeleteIntro(
        i18n.t("sidebar.workspace.delete.message", { count: inspect.conversationCount }),
        inspect.uploadCount,
      ),
      ...details.paragraphs,
    ].join("\n\n"),
    confirmLabel: i18n.t("sidebar.workspace.delete.confirm"),
    cancelLabel: i18n.t("common.actions.cancel"),
    destructive: true,
    ...(details.option ? { option: details.option } : {}),
  };
}

/** The error to show for a delete that did not fully complete, or null when it did. */
export function describeWorkspaceDeleteOutcome(
  result: WorkspaceDeletePayload,
  conversationCount: number,
): string | null {
  if (!result.error) return null;
  if (result.worktreesAtRisk?.length) return describeRefusedWorktrees(result.worktreesAtRisk);
  // Fully done, or refused before anything was deleted: the daemon's words say it all.
  if (result.workspaceDeleted || result.deletedAgentIds.length === 0) return result.error;
  return i18n.t("sidebar.workspace.delete.partial", {
    deleted: result.deletedAgentIds.length,
    total: conversationCount,
    error: result.error,
  });
}

export interface WorkspaceDeleteFlowDeps {
  confirm: (input: ConfirmDialogInput) => Promise<ConfirmDialogAnswer>;
  deleteWorkspace: (options: {
    deleteBranch: boolean;
    deleteAgentBranches: boolean;
    forceWorktrees: boolean;
  }) => Promise<WorkspaceDeletePayload>;
  onStarted: () => void;
  onDeleted: () => void;
  reportError: (message: string) => void;
  reportGaps: (message: string) => void;
}

/**
 * Confirm, then delete; branches only when the user turned the dialog's option on. The
 * dialog lists the agents' worktrees that hold work, so confirming it confirms losing that.
 */
export async function requestWorkspaceDelete(
  input: Parameters<typeof buildWorkspaceDeleteDialog>[0],
  deps: WorkspaceDeleteFlowDeps,
): Promise<void> {
  const answer = await deps.confirm(buildWorkspaceDeleteDialog(input));
  if (!answer.confirmed) return;
  deps.onStarted();
  let result: WorkspaceDeletePayload;
  try {
    result = await deps.deleteWorkspace({
      deleteBranch:
        answer.optionChecked && !!input.inspect.branch && !input.inspect.branch.usedBy?.length,
      deleteAgentBranches:
        answer.optionChecked &&
        (input.inspect.agentBranches ?? []).some((branch) => !branch.usedBy?.length),
      forceWorktrees: (input.inspect.worktreesAtRisk ?? []).length > 0,
    });
  } catch (error) {
    deps.reportError(error instanceof Error ? error.message : String(error));
    return;
  }
  if (result.workspaceDeleted) deps.onDeleted();
  const failure = describeWorkspaceDeleteOutcome(result, input.inspect.conversationCount);
  if (failure) deps.reportError(failure);
  if (result.gaps && result.gaps.length > 0) deps.reportGaps(describeDeleteGaps(result.gaps));
}
