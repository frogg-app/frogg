import { useMemo } from "react";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";
import { visibleSubagents, type SidebarAgentNode, type SubagentGroupMode } from "./model";

/**
 * The rows one parent lists under it, as Show > Subagents in the sidebar's display menu picks:
 * none, active children only (the default), or finished ones too. There is no per-parent
 * disclosure: a parent with nothing running lists nothing, so the tree stays as short as the
 * work in flight.
 *
 * `filterFinished: false` is for a list of root agents, which are always shown.
 */
export function useVisibleSubagents(
  children: readonly SidebarAgentNode[],
  {
    filterFinished = true,
    shownIn,
  }: {
    filterFinished?: boolean;
    /** The workspace these rows are listed in. */ shownIn?: string;
  } = {},
): SidebarAgentNode[] {
  const display = useSidebarViewStore((state) => state.subagentsDisplay);
  const mode: SubagentGroupMode = filterFinished ? display : "all";
  return useMemo(() => visibleSubagents(children, mode, shownIn), [children, mode, shownIn]);
}
