import { getParentAgentIdFromLabels } from "@frogg/protocol/agent-labels";

interface NestableAgent {
  serverId: string;
  id: string;
  labels: Record<string, string>;
}

export interface NestedAgentRow<T> {
  agent: T;
  depth: number;
}

export interface NestedAgentGroup<T> {
  /** The member that appears first in the input, so a group keeps the caller's ordering. */
  lead: T;
  rows: NestedAgentRow<T>[];
}

function agentKey(agent: { serverId: string; id: string }): string {
  return `${agent.serverId}:${agent.id}`;
}

/**
 * Groups child sessions under their parent, the way the harnesses list subagents beneath the
 * session that spawned them. Groups are ordered by the first appearance of any member, so a
 * recency or relevance sort still decides where a family sits. A child whose parent is not in
 * the list is a root of its own: nesting must never hide a session.
 */
export function nestAgentsUnderParents<T extends NestableAgent>(
  agents: readonly T[],
): NestedAgentGroup<T>[] {
  const byKey = new Map(agents.map((agent) => [agentKey(agent), agent]));
  const parentOf = new Map<string, string>();
  for (const agent of agents) {
    const parentId = getParentAgentIdFromLabels(agent.labels);
    if (!parentId) continue;
    const self = agentKey(agent);
    const parentKey = `${agent.serverId}:${parentId}`;
    if (!byKey.has(parentKey)) continue;
    // An edge that would close a cycle is dropped; its child stays a root instead.
    let cursor: string | undefined = parentKey;
    while (cursor && cursor !== self) cursor = parentOf.get(cursor);
    if (cursor !== self) parentOf.set(self, parentKey);
  }

  const children = new Map<string, T[]>();
  for (const agent of agents) {
    const parentKey = parentOf.get(agentKey(agent));
    if (!parentKey) continue;
    const siblings = children.get(parentKey) ?? [];
    siblings.push(agent);
    children.set(parentKey, siblings);
  }

  const groups: NestedAgentGroup<T>[] = [];
  const placedRoots = new Set<string>();
  for (const agent of agents) {
    let root = agentKey(agent);
    for (let parent = parentOf.get(root); parent; parent = parentOf.get(root)) root = parent;
    if (placedRoots.has(root)) continue;
    placedRoots.add(root);
    const rows: NestedAgentRow<T>[] = [];
    const visit = (node: T, depth: number) => {
      rows.push({ agent: node, depth });
      for (const child of children.get(agentKey(node)) ?? []) visit(child, depth + 1);
    };
    visit(byKey.get(root)!, 0);
    groups.push({ lead: agent, rows });
  }
  return groups;
}
