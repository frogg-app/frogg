import { describe, expect, it } from "vitest";
import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import { resolveAgentId } from "./client.js";

const AGENT = "28bbbce5-060d-4b67-9587-9113a5f0aa96";
const OTHER = "f7c21a90-55de-4b13-8e77-1d2a3b4c5d6e";
const WORKSPACE = "wks_00112233aabbccdd";
const agents = [
  { id: AGENT, title: "Clarify empty task request", workspaceId: WORKSPACE },
  { id: OTHER, title: "Other" },
];

describe("resolveAgentId", () => {
  it("resolves a full agent ID", () => {
    expect(resolveAgentId(AGENT, agents)).toBe(AGENT);
  });

  it("resolves a short agent ID", () => {
    expect(resolveAgentId("28bbbce", agents)).toBe(AGENT);
  });

  it("resolves the agent's session ID and its workspace's session ID", () => {
    expect(resolveAgentId(toSessionId(AGENT), agents)).toBe(AGENT);
    expect(resolveAgentId(toSessionId(WORKSPACE), agents)).toBe(AGENT);
    expect(resolveAgentId(toWorkspaceShortId(WORKSPACE), agents)).toBe(AGENT);
  });

  it("resolves a session ID typed in the wrong case", () => {
    expect(resolveAgentId(toSessionId(AGENT).toLowerCase(), agents)).toBe(AGENT);
    expect(resolveAgentId(toSessionId(WORKSPACE).replace("s_", "S_"), agents)).toBe(AGENT);
  });

  it("never treats an unknown session ID as a prefix or title", () => {
    expect(resolveAgentId("s_ZZZZZZZZ", agents)).toBeNull();
  });
});
