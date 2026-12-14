import { useCallback } from "react";
import { useTranslation } from "react-i18next";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { useHostFeature } from "@/runtime/host-features";
import { useToast } from "@/contexts/toast-context";
import {
  confirmRiskyWorktreeArchive,
  DEFAULT_WORKTREE_ARCHIVE_WARNING_LABELS,
  isWorktreeArchiveRisky,
  type WorktreeArchiveWarningLabels,
} from "@/git/worktree-archive-warning";
import { i18n } from "@/localisation/i18next";
import type { WorkspaceDescriptor } from "@/stores/session-store";
import { useWorkspaceLayoutStore } from "@/stores/workspace-layout-store";
import { buildWorkspaceTabPersistenceKey } from "@/workspace-tabs/model";
import { confirmDialog } from "@/utils/confirm-dialog";
import {
  archiveWorkspaceOptimistically,
  type KeptArchiveDirectory,
} from "@/workspace/workspace-archive";
import { buildArchiveLossDetails } from "@/workspace/delete-presentation";

/** The folder an archive kept, in words for the user; never only a log line. */
export function describeKeptArchiveDirectory(kept: KeptArchiveDirectory): string {
  if (kept.reason === "in_use") {
    return i18n.t("workspace.git.actions.archiveWarning.keptFolderInUse", { path: kept.path });
  }
  return i18n.t("workspace.git.actions.archiveWarning.keptFolderFailed", {
    path: kept.path,
    error: kept.error ?? kept.reason,
  });
}

export function purgeArchivedWorkspaceState(input: {
  serverId: string;
  workspaceId: string;
}): void {
  const workspaceKey = buildWorkspaceTabPersistenceKey(input);
  if (workspaceKey) {
    useWorkspaceLayoutStore.getState().purgeWorkspace(workspaceKey);
  }
}

export interface ArchiveWorkspaceInput {
  serverId: string;
  workspaceId: string;
  workspaceKind: WorkspaceDescriptor["workspaceKind"];
  name: string;
  isDirty?: boolean | null;
  aheadOfOrigin?: number | null;
  diffStat?: { additions: number; deletions: number } | null;
  warningLabels?: WorktreeArchiveWarningLabels;
  onArchiveStarted: () => void;
  onSetHiding?: (hiding: boolean) => void;
}

export interface WorkspaceArchiveController {
  archive: () => void;
}

export function useWorkspaceArchive(input: ArchiveWorkspaceInput): WorkspaceArchiveController {
  const {
    serverId,
    workspaceId,
    workspaceKind,
    name,
    isDirty,
    aheadOfOrigin,
    diffStat,
    warningLabels = DEFAULT_WORKTREE_ARCHIVE_WARNING_LABELS,
    onArchiveStarted,
    onSetHiding,
  } = input;
  const { t } = useTranslation();
  const toast = useToast();
  const supportsArchiveInspect = useHostFeature(serverId, "workspaceArchiveInspect");

  const archiveWorkspaceRecord = useCallback(async () => {
    const client = getHostRuntimeStore().getClient(serverId);
    if (!client) {
      toast.error(t("sidebar.workspace.toasts.hostDisconnected"));
      return;
    }
    onSetHiding?.(true);
    try {
      onArchiveStarted();
      const outcome = await archiveWorkspaceOptimistically({
        client,
        workspace: {
          serverId,
          workspaceId,
        },
      });
      purgeArchivedWorkspaceState({ serverId, workspaceId });
      if (outcome.keptDirectory) {
        toast.show(describeKeptArchiveDirectory(outcome.keptDirectory), {
          variant: "warning",
          durationMs: null,
        });
      }
    } catch (error) {
      toast.error(
        error instanceof Error ? error.message : t("sidebar.workspace.toasts.archiveFailed"),
      );
    } finally {
      onSetHiding?.(false);
    }
  }, [onArchiveStarted, onSetHiding, serverId, t, toast, workspaceId]);

  /**
   * Asks only when the daemon says archiving removes a folder holding work that exists
   * nowhere else. Unpushed commits on a kept branch, a lock, and everything about the record
   * are restorable, so they never prompt; true says archive, false says the user declined or
   * the check failed (already reported).
   */
  const confirmInspectedArchive = useCallback(async (): Promise<boolean> => {
    const client = getHostRuntimeStore().getClient(serverId);
    if (!client) {
      toast.error(t("sidebar.workspace.toasts.hostDisconnected"));
      return false;
    }
    let directory: { path: string; reasons: string[] } | null;
    try {
      const inspected = await client.inspectWorkspaceArchive({ workspaceId });
      if (inspected.error) throw new Error(inspected.error);
      directory = inspected.directory;
    } catch (error) {
      toast.error(
        t("workspace.git.actions.archiveWarning.inspectFailed", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
      return false;
    }
    if (!directory || directory.reasons.length === 0) return true;
    return confirmDialog({
      title: warningLabels.title(name),
      message: [warningLabels.consequence, buildArchiveLossDetails(directory)].join("\n\n"),
      confirmLabel: warningLabels.confirm,
      cancelLabel: warningLabels.cancel,
      destructive: true,
    });
  }, [name, serverId, t, toast, warningLabels, workspaceId]);

  const archive = useCallback(() => {
    void (async () => {
      // Only a worktree whose removal loses work is worth a question. Everything else about
      // an archive is restorable, so a prompt would be noise.
      if (supportsArchiveInspect) {
        if (!(await confirmInspectedArchive())) return;
        await archiveWorkspaceRecord();
        return;
      }
      // COMPAT(workspaceArchiveInspect): a daemon without the inspect gets the old heuristic,
      // which also warned about unpushed commits a kept branch holds; remove with the gate.
      const risky =
        workspaceKind === "worktree" &&
        isWorktreeArchiveRisky({ isDirty, aheadOfOrigin, diffStat }, warningLabels);
      if (risky) {
        const confirmed = await confirmRiskyWorktreeArchive(
          {
            workspaceName: name,
            isDirty,
            aheadOfOrigin,
            diffStat,
          },
          warningLabels,
        );
        if (!confirmed) {
          return;
        }
      }
      await archiveWorkspaceRecord();
    })();
  }, [
    aheadOfOrigin,
    archiveWorkspaceRecord,
    confirmInspectedArchive,
    diffStat,
    isDirty,
    name,
    supportsArchiveInspect,
    warningLabels,
    workspaceKind,
  ]);

  return {
    archive,
  };
}
