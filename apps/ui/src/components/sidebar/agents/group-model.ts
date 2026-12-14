import type { SidebarAgentNode } from "./model";

/** One collapsed row standing for siblings that share an `agent run --group` name. */
export interface SidebarAgentGroup {
  kind: "group";
  key: string;
  name: string;
  members: SidebarAgentNode[];
  /** Members that are running, initializing or waiting on a permission. */
  running: number;
}

export type SidebarAgentListItem = { kind: "agent"; node: SidebarAgentNode } | SidebarAgentGroup;

/**
 * Collapses rows that share a parent and a group name into one group, placed where its first
 * member was. Grouping runs on rows the Show > Subagents filter already chose, so "active" lists
 * a group only while one of its members is active and counts only those members.
 */
export function groupSidebarAgentRows(
  visible: readonly SidebarAgentNode[],
): SidebarAgentListItem[] {
  const items: SidebarAgentListItem[] = [];
  const groups = new Map<string, SidebarAgentGroup>();
  for (const node of visible) {
    if (!node.group) {
      items.push({ kind: "agent", node });
      continue;
    }
    const key = `${node.serverId}\0group\0${node.parentAgentId ?? ""}\0${node.group}`;
    let group = groups.get(key);
    if (!group) {
      group = { kind: "group", key, name: node.group, members: [], running: 0 };
      groups.set(key, group);
      items.push(group);
    }
    group.members.push(node);
    if (node.active) group.running += 1;
  }
  return items;
}

export type SidebarAgentGroupSummaryKey =
  | "subagents.group.summary"
  | "subagents.group.summaryAllRunning"
  | "subagents.group.summaryRunning";

/** "<group> · N", "<group> · N running" or "<group> · N (M running)". */
export function sidebarAgentGroupSummaryKey(
  group: Pick<SidebarAgentGroup, "members" | "running">,
): SidebarAgentGroupSummaryKey {
  if (group.running === 0) return "subagents.group.summary";
  if (group.running === group.members.length) return "subagents.group.summaryAllRunning";
  return "subagents.group.summaryRunning";
}
