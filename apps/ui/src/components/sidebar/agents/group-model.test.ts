import { describe, expect, it } from "vitest";
import { groupSidebarAgentRows, sidebarAgentGroupSummaryKey } from "./group-model";
import { visibleSubagents, type SidebarAgentNode } from "./model";

function node(
  id: string,
  input: { group?: string; parent?: string; active?: boolean } = {},
): SidebarAgentNode {
  return {
    key: `s\0agent\0${id}`,
    serverId: "s",
    workspaceId: "ws",
    row: {
      kind: "frogg",
      id,
      provider: "codex",
      title: id,
      description: null,
      subtitle: null,
      status: input.active ? "running" : "idle",
      requiresAttention: false,
      createdAt: new Date(0),
    },
    target: { kind: "agent", agentId: id },
    active: input.active ?? false,
    parentAgentId: input.parent ?? "parent",
    group: input.group ?? null,
    children: [],
  };
}

describe("groupSidebarAgentRows", () => {
  it("collapses siblings sharing a group into one item where the first member was", () => {
    const items = groupSidebarAgentRows([
      node("a"),
      node("b", { group: "scaffold", active: true }),
      node("c"),
      node("d", { group: "scaffold" }),
    ]);
    expect(items.map((item) => (item.kind === "agent" ? item.node.row.id : item.name))).toEqual([
      "a",
      "scaffold",
      "c",
    ]);
    const group = items[1];
    expect(group.kind === "group" && group.members.map((m) => m.row.id)).toEqual(["b", "d"]);
    expect(group.kind === "group" && group.running).toBe(1);
  });

  it("keeps same-named groups under different parents apart", () => {
    const items = groupSidebarAgentRows([
      node("a", { group: "g", parent: "p1" }),
      node("b", { group: "g", parent: "p2" }),
    ]);
    expect(items).toHaveLength(2);
  });

  it("follows the Show > Subagents filter it is given", () => {
    const children = [node("a", { group: "g", active: true }), node("b", { group: "g" })];
    const all = groupSidebarAgentRows(visibleSubagents(children, "all"));
    expect(all[0].kind === "group" && all[0].members).toHaveLength(2);

    const active = groupSidebarAgentRows(visibleSubagents(children, "active"));
    expect(active[0].kind === "group" && active[0].members).toHaveLength(1);

    const idle = [node("a", { group: "g" }), node("b", { group: "g" })];
    expect(groupSidebarAgentRows(visibleSubagents(idle, "active"))).toEqual([]);
    expect(groupSidebarAgentRows(visibleSubagents(children, "none"))).toEqual([]);
  });
});

describe("sidebarAgentGroupSummaryKey", () => {
  const members = [node("a"), node("b")];
  it("picks the summary by how many members run", () => {
    expect(sidebarAgentGroupSummaryKey({ members, running: 0 })).toBe("subagents.group.summary");
    expect(sidebarAgentGroupSummaryKey({ members, running: 1 })).toBe(
      "subagents.group.summaryRunning",
    );
    expect(sidebarAgentGroupSummaryKey({ members, running: 2 })).toBe(
      "subagents.group.summaryAllRunning",
    );
  });
});
