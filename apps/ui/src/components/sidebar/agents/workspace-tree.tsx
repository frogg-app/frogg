import { createContext, useContext, useMemo, type ReactNode } from "react";
import { buildWorkspaceTabPersistenceKey } from "@/workspace-tabs/model";
import { useSidebarAgents } from "./provider";
import type { SidebarAgentNode } from "./model";
import { visibleSubagents } from "./model";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";

function isParentElsewhere(node: SidebarAgentNode): boolean {
  return node.parentElsewhere === true;
}

/**
 * The roots the workspace owns: its agents with no parent, or a parent that is gone. A
 * workspace holding only subagents of agents elsewhere is owned by those subagents.
 */
function ownedRoots(roots: readonly SidebarAgentNode[]): readonly SidebarAgentNode[] {
  const owned = roots.filter((node) => !isParentElsewhere(node));
  return owned.length > 0 ? owned : roots;
}

const EMPTY_NODES: SidebarAgentNode[] = [];
interface WorkspaceAgentTree {
  /** Every agent the workspace owns a row for, before the single-root collapse below. */
  roots: SidebarAgentNode[];
  /** Every row the tree covers, finished subagents included. */
  nodes: SidebarAgentNode[];
  /** The rows the sidebar shows: active subagents unless finished ones are switched on. */
  visible: SidebarAgentNode[];
  singleRootKey: string | undefined;
}
const WorkspaceAgentTreeContext = createContext<WorkspaceAgentTree>({
  roots: EMPTY_NODES,
  nodes: EMPTY_NODES,
  visible: EMPTY_NODES,
  singleRootKey: undefined,
});

/** A single root is represented by the workspace itself; only its live children need rows. */
export function WorkspaceAgentTreeScope({
  serverId,
  workspaceId,
  children,
}: {
  serverId: string;
  workspaceId: string;
  children: ReactNode;
}) {
  const { trees } = useSidebarAgents();
  const key = buildWorkspaceTabPersistenceKey({ serverId, workspaceId });
  const roots = key ? (trees.get(key) ?? EMPTY_NODES) : EMPTY_NODES;
  return <WorkspaceAgentTreeState roots={roots}>{children}</WorkspaceAgentTreeState>;
}

export function WorkspaceAgentTreeState({
  roots,
  children,
}: {
  roots: SidebarAgentNode[];
  children: ReactNode;
}) {
  // A single owned root is the workspace row itself, so its subagents are the group. Several
  // owned roots are the session's own agents, which stay listed whatever their status.
  // Subagents of an agent in another workspace are listed here too, but always as subagents:
  // they follow Show > Subagents and never count as a root.
  const display = useSidebarViewStore((state) => state.subagentsDisplay);
  const owned = useMemo(() => ownedRoots(roots), [roots]);
  const singleRoot = owned.length === 1;
  const shownIn = roots[0]?.workspaceId;
  const nodes = useMemo(
    () =>
      singleRoot
        ? [
            ...owned[0].children,
            ...roots.filter((node) => node !== owned[0] && isParentElsewhere(node)),
          ]
        : roots,
    [singleRoot, owned, roots],
  );
  const visible = useMemo(() => {
    if (singleRoot) return visibleSubagents(nodes, display, shownIn);
    return roots.flatMap((node) =>
      isParentElsewhere(node) && !owned.includes(node)
        ? visibleSubagents([node], display, shownIn)
        : [node],
    );
  }, [singleRoot, owned, nodes, roots, display, shownIn]);
  const singleRootKey = singleRoot ? owned[0].key : undefined;
  const value = useMemo(
    () => ({ roots, nodes, visible, singleRootKey }),
    [roots, nodes, visible, singleRootKey],
  );
  return (
    <WorkspaceAgentTreeContext.Provider value={value}>
      {children}
    </WorkspaceAgentTreeContext.Provider>
  );
}

export function useSidebarWorkspaceTarget(workspace: { serverId: string; workspaceId: string }) {
  const { trees } = useSidebarAgents();
  const key = buildWorkspaceTabPersistenceKey(workspace);
  const roots = key ? trees.get(key) : undefined;
  const owned = roots ? ownedRoots(roots) : EMPTY_NODES;
  return owned.length === 1 ? owned[0].target : undefined;
}

/** The node key of a workspace's single root agent: the agent the workspace row stands for. */
export function useSidebarWorkspaceRootKey(workspace: { serverId: string; workspaceId: string }) {
  const { trees } = useSidebarAgents();
  const key = buildWorkspaceTabPersistenceKey(workspace);
  const roots = key ? trees.get(key) : undefined;
  const owned = roots ? ownedRoots(roots) : EMPTY_NODES;
  return owned.length === 1 ? owned[0].key : undefined;
}

export function useWorkspaceAgentTree() {
  return useContext(WorkspaceAgentTreeContext);
}
