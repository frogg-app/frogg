import { useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import * as Clipboard from "expo-clipboard";
import { toWorkspaceShortId } from "@frogg/protocol/session-id";
import { useToast } from "@/contexts/toast-context";

// Everything the copy actions actually need. Kept narrower than SidebarWorkspaceEntry so the
// command center can build one from the active route selection without a sidebar row.
export interface CopyableWorkspace {
  workspaceId: string;
  currentBranch: string | null | undefined;
}

export interface WorkspaceClipboardActions {
  /**
   * The workspace's `w_…` ID. Every workspace has one, whereas a branch name only exists when
   * the workspace happens to be a git worktree. The sessions inside it have their own `s_…` IDs.
   */
  copyWorkspaceId: (workspace: CopyableWorkspace) => void;
  copyBranchName: (workspace: CopyableWorkspace) => void;
}

export function useWorkspaceClipboardActions(): WorkspaceClipboardActions {
  const { t } = useTranslation();
  const toast = useToast();

  const copyWorkspaceId = useCallback(
    (workspace: CopyableWorkspace) => {
      // Derived, never stored. Going through the one helper is what makes the ID copied here
      // the same ID every other surface shows for the same session.
      void Clipboard.setStringAsync(toWorkspaceShortId(workspace.workspaceId));
      toast.copied(t("sidebar.workspace.toasts.workspaceIdCopied"));
    },
    [t, toast],
  );

  const copyBranchName = useCallback(
    (workspace: CopyableWorkspace) => {
      if (!workspace.currentBranch) {
        return;
      }
      void Clipboard.setStringAsync(workspace.currentBranch);
      toast.copied(t("sidebar.workspace.toasts.branchNameCopied"));
    },
    [t, toast],
  );

  return useMemo(() => ({ copyWorkspaceId, copyBranchName }), [copyBranchName, copyWorkspaceId]);
}
