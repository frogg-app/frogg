import { useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import { filePreviewRenderKind } from "@/components/file-pane-render-mode";
import { useIsCompactFormFactor } from "@/constants/layout";
import { useToast } from "@/contexts/toast-context";
import {
  buildWorkspaceExplorerStateKey,
  useFileExplorerActions,
} from "@/hooks/use-file-explorer-actions";
import { useStableEvent } from "@/hooks/use-stable-event";
import { usePaneContext } from "@/panels/pane-context";
import { usePanelStore } from "@/stores/panel-store";
import { useSessionStore } from "@/stores/session-store";
import { collectAllTabs } from "@/stores/workspace-layout-actions";
import { useWorkspaceLayoutStore } from "@/stores/workspace-layout-store";
import { isAbsolutePath } from "@/utils/path";
import { openExplorerSidebarView } from "@/workspace-tabs/explorer-sidebar";
import { buildWorkspaceTabPersistenceKey } from "@/workspace-tabs/model";
import type { WorkspaceFileLocation } from "@/workspace/file-open";
import { requestMarkdownAnchor } from "./anchor-requests";
import { checkLinkTarget, findOpenFileLocation } from "./link-target";
import {
  parseLineAnchor,
  resolveMarkdownPreviewLink,
  type MarkdownPreviewLink,
  type MarkdownPreviewPathTarget,
} from "./links";

/**
 * Link handler for the markdown file Preview: web links open externally, `#heading` scrolls,
 * and file or folder links resolve against the document's folder and open in the workspace.
 * Every other outcome (missing target, unsupported scheme, failed check) is reported.
 */
export function useMarkdownPreviewLinkPress(input: {
  serverId: string;
  workspaceRoot: string;
  documentPath: string;
}): (href: string) => boolean {
  const { serverId, workspaceRoot, documentPath } = input;
  const { t } = useTranslation();
  const toast = useToast();
  const isMobile = useIsCompactFormFactor();
  const { workspaceId, openFileInWorkspace } = usePaneContext();
  const client = useSessionStore((state) => state.sessions[serverId]?.client ?? null);
  const { requestDirectoryListing } = useFileExplorerActions({
    serverId,
    workspaceId,
    workspaceRoot,
  });
  const workspaceKey = buildWorkspaceTabPersistenceKey({ serverId, workspaceId });
  const explorerStateKey = buildWorkspaceExplorerStateKey({ workspaceId, workspaceRoot });
  const setExpandedPathsForWorkspace = usePanelStore((state) => state.setExpandedPathsForWorkspace);

  const showFolder = (target: MarkdownPreviewPathTarget) => {
    if (isAbsolutePath(target.path)) {
      toast.error(t("panels.file.linkFolderOutsideSession", { path: target.path }));
      return;
    }
    // Expand the folder and its parents so the Files view shows it.
    const segments = target.path.split("/");
    const folders = segments.map((_, index) => segments.slice(0, index + 1).join("/"));
    if (explorerStateKey) {
      setExpandedPathsForWorkspace(explorerStateKey, (current) =>
        Array.from(new Set([...current, ".", ...folders])),
      );
    }
    for (const folder of folders) {
      void requestDirectoryListing(folder, { recordHistory: false, setCurrentPath: false });
    }
    openExplorerSidebarView({
      isCompact: isMobile,
      workspaceKey,
      checkout: { serverId, cwd: workspaceRoot, isGit: true },
      view: "files",
    });
  };

  const showFile = (target: MarkdownPreviewPathTarget, anchor: string | null) => {
    const lines = anchor ? parseLineAnchor(anchor) : null;
    let location: WorkspaceFileLocation = { path: target.path, ...lines };
    if (!lines) {
      // Focus a tab already showing this file, whatever line it was opened at.
      const layout = workspaceKey
        ? useWorkspaceLayoutStore.getState().layoutByWorkspace[workspaceKey]
        : undefined;
      location =
        findOpenFileLocation({
          tabs: layout ? collectAllTabs(layout.root) : [],
          absolutePath: target.absolutePath,
          workspaceRoot,
        }) ?? location;
      // Heading anchors only mean something to the markdown Preview; other files drop them.
      if (anchor && filePreviewRenderKind(target.path) === "markdown") {
        requestMarkdownAnchor(location.path, anchor);
      }
    }
    openFileInWorkspace({ location, disposition: "main" });
  };

  const pressRef = useRef(0);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const openPath = useStableEvent(async (link: Extract<MarkdownPreviewLink, { kind: "path" }>) => {
    if (!client) {
      toast.error(
        t("panels.file.linkCheckFailed", {
          path: link.path,
          message: t("workspace.terminal.hostDisconnected"),
        }),
      );
      return;
    }
    const press = ++pressRef.current;
    let check = await checkLinkTarget({ client, target: link, workspaceRoot });
    if (check.status !== "found" && link.rootRelative) {
      // A failed filesystem check still tries the workspace root; the first failure is kept
      // when that is not found either.
      const fallback = await checkLinkTarget({ client, target: link.rootRelative, workspaceRoot });
      if (fallback.status === "found" || check.status === "missing") check = fallback;
    }
    // The check can take seconds: drop it if the Preview closed or a newer link was pressed.
    if (!mountedRef.current || press !== pressRef.current) return;
    if (check.status === "failed") {
      toast.error(t("panels.file.linkCheckFailed", { path: link.path, message: check.message }));
      return;
    }
    if (check.status === "missing") {
      toast.error(t("panels.file.linkTargetNotFound", { path: link.path }));
      return;
    }
    if (check.kind === "directory") showFolder(check.target);
    else showFile(check.target, link.anchor);
  });

  return useStableEvent((href: string) => {
    const link = resolveMarkdownPreviewLink({ href, documentPath, workspaceRoot });
    if (!link) return false;
    if (link.kind === "external") return true;
    if (link.kind === "unsupported") {
      toast.error(t("panels.file.linkUnsupported", { href }));
      return false;
    }
    if (link.kind === "anchor") {
      requestMarkdownAnchor(documentPath, link.anchor);
      return false;
    }
    void openPath(link);
    return false;
  });
}
