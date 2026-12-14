import { describe, expect, it } from "vitest";
import { AGENT_GROUP_LABEL, PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";
import {
  buildForkParentageLabels,
  requireRunParentageSupport,
  resolveRunParentage,
} from "./run-parentage";

const AGENT_ENV = { FROGG_AGENT_ID: "caller-agent" };

describe("agent run parentage", () => {
  it("makes the calling agent the caller by default", () => {
    expect(resolveRunParentage({}, AGENT_ENV)).toEqual({
      callerAgentId: "caller-agent",
      detached: false,
    });
  });

  it("has no caller outside an agent", () => {
    expect(resolveRunParentage({}, {})).toEqual({ detached: false });
  });

  it("lets --parent name the caller explicitly", () => {
    expect(resolveRunParentage({ parent: " other-agent " }, AGENT_ENV).callerAgentId).toBe(
      "other-agent",
    );
  });

  it("keeps the caller for placement when detached", () => {
    expect(resolveRunParentage({ detached: true }, AGENT_ENV)).toEqual({
      callerAgentId: "caller-agent",
      detached: true,
    });
  });

  it("rejects --parent with --detached, an empty --parent and a bad --group", () => {
    expect(() => resolveRunParentage({ parent: "a", detached: true }, {})).toThrow();
    expect(() => resolveRunParentage({ parent: "  " }, {})).toThrow();
    expect(() => resolveRunParentage({ group: "  " }, {})).toThrow();
    expect(() => resolveRunParentage({ group: "x".repeat(65) }, {})).toThrow();
  });

  it("normalizes the group name", () => {
    expect(resolveRunParentage({ group: " scaffold  base " }, {}).group).toBe("scaffold base");
  });
});

describe("agent run parentage support", () => {
  it("refuses --detached and --group on daemons that would ignore them", () => {
    const detached = resolveRunParentage({ detached: true }, AGENT_ENV);
    expect(() => requireRunParentageSupport(detached, {})).toThrow();
    expect(() => requireRunParentageSupport(detached, { agentCreateDetached: true })).not.toThrow();
    const grouped = resolveRunParentage({ group: "g" }, {});
    expect(() => requireRunParentageSupport(grouped, undefined)).toThrow();
    expect(() => requireRunParentageSupport(grouped, { agentGroups: true })).not.toThrow();
  });

  it("does not need support for --detached without a caller", () => {
    expect(() =>
      requireRunParentageSupport(resolveRunParentage({ detached: true }, {}), {}),
    ).not.toThrow();
  });
});

describe("fork parentage labels", () => {
  it("records the caller as parent and the group", () => {
    expect(buildForkParentageLabels(resolveRunParentage({ group: "forks" }, AGENT_ENV))).toEqual({
      [PARENT_AGENT_ID_LABEL]: "caller-agent",
      [AGENT_GROUP_LABEL]: "forks",
    });
  });

  it("records no parent for a detached fork", () => {
    expect(buildForkParentageLabels(resolveRunParentage({ detached: true }, AGENT_ENV))).toEqual(
      {},
    );
  });
});
