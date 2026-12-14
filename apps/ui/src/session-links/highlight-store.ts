import { useEffect } from "react";
import { create } from "zustand";
import type { SessionLinkTarget } from "./index";

export interface SessionLinkHighlight {
  serverId: string;
  workspaceId: string;
  /** Sidebar agent-tree node key; null when the target is the workspace row itself. */
  nodeKey: string | null;
}

/**
 * The sidebar row a session-ID link points at. A hovered chat link wins over the composer, so
 * pointing at a link while a different ID sits in the draft lights the link's row.
 *
 * `composer` belongs to one composer at a time (`composerOwner`), the one the user is working in.
 * An owner can only clear its own value, so a composer that goes out of focus or unmounts never
 * wipes the highlight the focused composer set.
 */
interface SessionLinkHighlightState {
  hover: SessionLinkHighlight | null;
  composer: SessionLinkHighlight | null;
  composerOwner: object | null;
  setHover: (target: SessionLinkHighlight | null) => void;
  setComposer: (owner: object, target: SessionLinkHighlight | null) => void;
  releaseComposer: (owner: object) => void;
}

export function toSessionLinkHighlight(target: SessionLinkTarget): SessionLinkHighlight {
  return { serverId: target.serverId, workspaceId: target.workspaceId, nodeKey: target.nodeKey };
}

function sameHighlight(a: SessionLinkHighlight | null, b: SessionLinkHighlight | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.serverId === b.serverId && a.workspaceId === b.workspaceId && a.nodeKey === b.nodeKey;
}

export const useSessionLinkHighlightStore = create<SessionLinkHighlightState>()((set, get) => ({
  hover: null,
  composer: null,
  composerOwner: null,
  setHover: (hover) => {
    if (!sameHighlight(get().hover, hover)) set({ hover });
  },
  setComposer: (owner, composer) => {
    const state = get();
    if (state.composerOwner !== owner || !sameHighlight(state.composer, composer)) {
      set({ composerOwner: owner, composer });
    }
  },
  releaseComposer: (owner) => {
    if (get().composerOwner === owner) set({ composerOwner: null, composer: null });
  },
}));

export function selectActiveHighlight(state: {
  hover: SessionLinkHighlight | null;
  composer: SessionLinkHighlight | null;
}): SessionLinkHighlight | null {
  return state.hover ?? state.composer;
}

/** True when an agent-tree row with `nodeKey` is the highlighted target. */
export function useSessionLinkNodeHighlighted(nodeKey: string | undefined): boolean {
  return useSessionLinkHighlightStore((state) => {
    const active = selectActiveHighlight(state);
    return nodeKey !== undefined && active?.nodeKey === nodeKey;
  });
}

/**
 * True when the workspace row is the highlighted target: the workspace itself, or the single
 * root agent the row stands for (`rootKey`).
 */
export function useSessionLinkWorkspaceHighlighted(
  workspace: { serverId: string; workspaceId: string },
  rootKey: string | undefined,
): boolean {
  return useSessionLinkHighlightStore((state) => {
    const active = selectActiveHighlight(state);
    if (!active) return false;
    if (active.nodeKey === null) {
      return active.serverId === workspace.serverId && active.workspaceId === workspace.workspaceId;
    }
    return rootKey !== undefined && active.nodeKey === rootKey;
  });
}

/** The workspace holding the highlighted target, so its collapsed project group can open. */
export function useSessionLinkHighlightedWorkspace(): {
  serverId: string;
  workspaceId: string;
} | null {
  const serverId = useSessionLinkHighlightStore((state) => selectActiveHighlight(state)?.serverId);
  const workspaceId = useSessionLinkHighlightStore(
    (state) => selectActiveHighlight(state)?.workspaceId,
  );
  return serverId && workspaceId ? { serverId, workspaceId } : null;
}

/**
 * Web only: bring a highlighted sidebar row into view once it has rendered (its project group
 * may only just have opened). Native sidebars are not scrolled.
 */
export function useScrollSidebarRowIntoView(testID: string, active: boolean): void {
  useEffect(() => {
    if (!active || typeof document === "undefined") return;
    const frame = requestAnimationFrame(() => {
      const element = document.querySelector(`[data-testid="${CSS.escape(testID)}"]`);
      element?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    });
    return () => cancelAnimationFrame(frame);
  }, [active, testID]);
}
