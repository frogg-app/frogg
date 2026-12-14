import type { Agent } from "@/stores/session-store";
import type { ProviderSubagentDescriptorPayload } from "@frogg/protocol/messages";
import type { SubagentRow } from "@/subagents/select";
import type { SidebarSubagentsDisplay } from "@/stores/sidebar-view-store";
import { providerSubagentKey } from "@/subagents/provider-store";
import { getAgentGroupFromLabels } from "@frogg/protocol/agent-labels";
import { buildWorkspaceTabPersistenceKey, type WorkspaceTabTarget } from "@/workspace-tabs/model";

export interface SidebarAgentNode {
  key: string;
  serverId: string;
  workspaceId: string;
  row: SubagentRow;
  /**
   * COMPAT(perAgentProviderAccounts): the account the agent's provider process runs as,
   * three-valued exactly like the composer pill's selection — `undefined` on daemons too
   * old to report it, which resolves to the provider's active account.
   */
  providerAccountId?: string | null;
  target: WorkspaceTabTarget;
  /** Running, initializing, or waiting on a permission. Finished children are `false`. */
  active: boolean;
  /** Every child, finished ones included; a group's mode decides which of them render. */
  /** The agent that launched this one, when it is a linked (detached) subagent. */
  parentAgentId?: string | null;
  /**
   * Set when the parent lives in another workspace: this workspace lists the node at its top,
   * but as a subagent, so it follows Show > Subagents rather than standing for the workspace.
   */
  parentElsewhere?: boolean;
  /** `agent run --group`: siblings sharing it collapse into one row. */
  group?: string | null;
  children: SidebarAgentNode[];
}

/**
 * "active" (the default) lists only working children; "all" includes finished ones; "none"
 * lists no children at all.
 */
export type SubagentGroupMode = SidebarSubagentsDisplay;

export interface SidebarAgentHost {
  serverId: string;
  agents: ReadonlyMap<string, Agent>;
  providerSubagentsSupported: boolean;
}

/** Identity follows the owning session, including for cross-workspace children. */
export function buildSidebarAgentTrees(input: {
  hosts: readonly SidebarAgentHost[];
  descriptors: ReadonlyMap<string, ProviderSubagentDescriptorPayload>;
  hidden: ReadonlySet<string>;
}): ReadonlyMap<string, SidebarAgentNode[]> {
  const workspaces = new Map<string, SidebarAgentNode[]>();
  for (const host of input.hosts) {
    const nodes = new Map<string, SidebarAgentNode>();
    for (const agent of host.agents.values()) {
      if (agent.archivedAt || !agent.workspaceId) continue;
      nodes.set(agent.id, {
        key: `${host.serverId}\0agent\0${agent.id}`,
        serverId: host.serverId,
        workspaceId: agent.workspaceId,
        row: {
          kind: "frogg",
          id: agent.id,
          provider: agent.provider,
          title: agent.title,
          description: null,
          subtitle: null,
          status: agent.status,
          requiresAttention: agent.requiresAttention,
          createdAt: agent.createdAt,
        },
        target: { kind: "agent", agentId: agent.id },
        providerAccountId: agent.providerAccountId,
        active:
          agent.status === "running" ||
          agent.status === "initializing" ||
          agent.pendingPermissions.length > 0,
        parentAgentId: agent.parentAgentId ?? null,
        group: getAgentGroupFromLabels(agent.labels),
        children: [],
      });
    }
    for (const [id, node] of nodes) {
      const parentId = host.agents.get(id)?.parentAgentId;
      const parent = parentId ? nodes.get(parentId) : undefined;
      // A broken/cyclic relationship must not hide the session or recurse forever.
      const ancestors = new Set([id]);
      let ancestorId = parentId;
      while (ancestorId && !ancestors.has(ancestorId)) {
        ancestors.add(ancestorId);
        ancestorId = host.agents.get(ancestorId)?.parentAgentId;
      }
      if (parent && !ancestorId) parent.children.push(node);
      // Cross-workspace children also appear in their own workspace, matching tab visibility.
      if (!parent || ancestorId || parent.workspaceId !== node.workspaceId) {
        if (parent && !ancestorId) node.parentElsewhere = true;
        const key = buildWorkspaceTabPersistenceKey(node);
        if (!key) continue;
        const roots = workspaces.get(key) ?? [];
        roots.push(node);
        workspaces.set(key, roots);
      }
    }
    appendProviderChildren({
      host,
      nodes,
      descriptors: input.descriptors,
      hidden: input.hidden,
    });
    for (const node of nodes.values()) node.children.sort(byCreatedAt);
  }
  for (const roots of workspaces.values()) roots.sort(byCreatedAt);
  return workspaces;
}

/**
 * The children a group shows in a mode. "active" hides finished children but keeps their
 * active descendants reachable by promoting them into the group, though never through a child
 * that lives in another workspace than `shownIn`: that child is only a link, and its subagents
 * are listed at its home.
 */
export function visibleSubagents(
  children: readonly SidebarAgentNode[],
  mode: SubagentGroupMode,
  shownIn?: string,
): SidebarAgentNode[] {
  if (mode === "none") return [];
  if (mode === "all") return children.slice();
  return children.flatMap((node) => {
    if (node.active) return [node];
    if (shownIn !== undefined && node.workspaceId !== shownIn) return [];
    return visibleSubagents(node.children, "active", shownIn);
  });
}

function appendProviderChildren({
  host,
  nodes,
  descriptors,
  hidden,
}: {
  host: SidebarAgentHost;
  nodes: Map<string, SidebarAgentNode>;
  descriptors: ReadonlyMap<string, ProviderSubagentDescriptorPayload>;
  hidden: ReadonlySet<string>;
}) {
  const providerNodes = new Map<string, SidebarAgentNode>();
  const parentKeys = new Map<string, string | null>();
  const placements: {
    node: SidebarAgentNode;
    agent: SidebarAgentNode;
    parentKey: string | null;
  }[] = [];
  for (const [key, descriptor] of descriptors) {
    const parent = nodes.get(descriptor.parentAgentId);
    const expectedKey = providerSubagentKey(host.serverId, descriptor.parentAgentId, descriptor.id);
    if (!host.providerSubagentsSupported || !parent || key !== expectedKey || hidden.has(key))
      continue;
    const node: SidebarAgentNode = {
      key: `${host.serverId}\0provider\0${descriptor.parentAgentId}\0${descriptor.id}`,
      serverId: host.serverId,
      workspaceId: parent.workspaceId,
      row: {
        kind: "provider",
        id: descriptor.id,
        parentAgentId: descriptor.parentAgentId,
        provider: descriptor.provider,
        title: descriptor.title,
        description: descriptor.description,
        subtitle: descriptor.subtitle ?? null,
        status: descriptor.status,
        requiresAttention: false,
        createdAt: new Date(descriptor.createdAt),
      },
      target: {
        kind: "provider_subagent",
        parentAgentId: descriptor.parentAgentId,
        subagentId: descriptor.id,
      },
      // A provider subagent runs inside its parent's process, so it runs as the same account.
      providerAccountId: parent.providerAccountId,
      active: descriptor.status === "running",
      children: [],
    };
    const parentKey = descriptor.parentSubagentId
      ? providerSubagentKey(host.serverId, descriptor.parentAgentId, descriptor.parentSubagentId)
      : null;
    providerNodes.set(key, node);
    parentKeys.set(key, parentKey);
    placements.push({ node, agent: parent, parentKey });
  }
  for (const { node, agent, parentKey } of placements) {
    // Nest under the provider's own parent row when it is shown. An unresolved or cyclic parent
    // degrades to the agent, so a subagent is never hidden.
    const seen = new Set<string>();
    let cursor = parentKey;
    while (cursor && providerNodes.has(cursor) && !seen.has(cursor)) {
      seen.add(cursor);
      cursor = parentKeys.get(cursor) ?? null;
    }
    const providerParent =
      parentKey && !(cursor && seen.has(cursor)) ? providerNodes.get(parentKey) : undefined;
    (providerParent ?? agent).children.push(node);
  }
  for (const node of providerNodes.values()) node.children.sort(byCreatedAt);
}

function byCreatedAt(left: SidebarAgentNode, right: SidebarAgentNode): number {
  return (
    left.row.createdAt.getTime() - right.row.createdAt.getTime() ||
    left.key.localeCompare(right.key)
  );
}
