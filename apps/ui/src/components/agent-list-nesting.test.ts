import { describe, expect, it } from "vitest";
import { PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";
import { nestAgentsUnderParents } from "./agent-list-nesting";

function agent(id: string, parentId?: string, serverId = "host") {
  return {
    id,
    serverId,
    labels: (parentId ? { [PARENT_AGENT_ID_LABEL]: parentId } : {}) as Record<string, string>,
  };
}

function depths(groups: ReturnType<typeof nestAgentsUnderParents<ReturnType<typeof agent>>>) {
  return groups.flatMap((group) => group.rows).map((row) => row.depth);
}

function ids(groups: ReturnType<typeof nestAgentsUnderParents<ReturnType<typeof agent>>>) {
  return groups.flatMap((group) => group.rows).map((row) => row.agent.id);
}

function shape(groups: ReturnType<typeof nestAgentsUnderParents<ReturnType<typeof agent>>>) {
  return groups.map((group) => ({
    lead: group.lead.id,
    rows: group.rows.map((row) => `${"  ".repeat(row.depth)}${row.agent.id}`),
  }));
}

describe("nestAgentsUnderParents", () => {
  it("places children and grandchildren beneath their parent", () => {
    const groups = nestAgentsUnderParents([
      agent("parent"),
      agent("child", "parent"),
      agent("other"),
      agent("grandchild", "child"),
    ]);
    expect(shape(groups)).toEqual([
      { lead: "parent", rows: ["parent", "  child", "    grandchild"] },
      { lead: "other", rows: ["other"] },
    ]);
  });

  it("orders a family by its first member, so a recent child lifts its parent", () => {
    const groups = nestAgentsUnderParents([agent("child", "parent"), agent("x"), agent("parent")]);
    expect(shape(groups)).toEqual([
      { lead: "child", rows: ["parent", "  child"] },
      { lead: "x", rows: ["x"] },
    ]);
  });

  it("keeps a child whose parent is absent, or on another host, as a root", () => {
    const groups = nestAgentsUnderParents([
      agent("orphan", "missing"),
      agent("parent", undefined, "a"),
      agent("elsewhere", "parent", "b"),
    ]);
    expect(groups).toHaveLength(3);
    expect(depths(groups)).toEqual([0, 0, 0]);
  });

  it("neither hides nor loops on a parent cycle", () => {
    const groups = nestAgentsUnderParents([agent("a", "b"), agent("b", "a")]);
    expect(ids(groups).sort()).toEqual(["a", "b"]);
  });
});
