import { describe, expect, it } from "vitest";
import { PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";
import { toSessionId } from "@frogg/protocol/session-id";
import type { Agent } from "@/stores/session-store";
import { workspaceSoleSessionId } from "./use-workspace-sole-session-id";

function agent(id: string, overrides: Partial<Agent> = {}): Agent {
  return {
    id,
    workspaceId: "ws-1",
    labels: {},
    archivedAt: null,
    ...overrides,
  } as Agent;
}

describe("workspaceSoleSessionId", () => {
  it("returns the session ID of a workspace's only agent", () => {
    expect(workspaceSoleSessionId([agent("a1")], "ws-1")).toBe(toSessionId("a1"));
  });

  it("returns null when the workspace has several agents", () => {
    expect(workspaceSoleSessionId([agent("a1"), agent("a2")], "ws-1")).toBeNull();
  });

  it("returns null when the workspace has no agents", () => {
    expect(workspaceSoleSessionId([agent("a1", { workspaceId: "ws-2" })], "ws-1")).toBeNull();
  });

  it("ignores subagents and agents in other workspaces", () => {
    const agents = [
      agent("a1"),
      agent("child", { labels: { [PARENT_AGENT_ID_LABEL]: "a1" } }),
      agent("other", { workspaceId: "ws-2" }),
    ];
    expect(workspaceSoleSessionId(agents, "ws-1")).toBe(toSessionId("a1"));
  });

  it("prefers the one live agent over archived ones", () => {
    const agents = [agent("old", { archivedAt: new Date("2026-11-01") }), agent("live")];
    expect(workspaceSoleSessionId(agents, "ws-1")).toBe(toSessionId("live"));
  });
});
