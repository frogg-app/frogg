import { describe, expect, it } from "vitest";
import { PARENT_AGENT_ID_LABEL } from "./agent-labels.js";
import { toSessionId, toWorkspaceShortId } from "./session-id.js";
import {
  findSessionIdMentions,
  findShortIdTarget,
  isDerivableShortId,
  formatAgentNotFound,
  isSessionIdInput,
  resolveSessionReference,
} from "./session-reference.js";

const ROOT = "28bbbce5-060d-4b67-9587-9113a5f0aa96";
const CHILD = "0189d3f1-2c4b-7a61-9f02-3b5c7d8e9f01";
const OTHER = "f7c21a90-55de-4b13-8e77-1d2a3b4c5d6e";
const WORKSPACE = "wks_00112233aabbccdd";

const agents = [
  { id: ROOT, workspaceId: WORKSPACE },
  { id: CHILD, workspaceId: WORKSPACE, labels: { [PARENT_AGENT_ID_LABEL]: ROOT } },
  { id: OTHER, workspaceId: "wks_ffff", archivedAt: "2026-11-01T00:00:00Z" },
];

describe("resolveSessionReference", () => {
  it("resolves an agent's own session ID", () => {
    expect(resolveSessionReference(toSessionId(CHILD), agents)).toEqual({
      kind: "match",
      agentId: CHILD,
      via: "agent",
    });
  });

  it("resolves a w_ workspace ID to the workspace's top-level agent", () => {
    expect(toWorkspaceShortId(WORKSPACE)).toMatch(/^w_[0-9A-Z]{8}$/);
    expect(resolveSessionReference(toWorkspaceShortId(WORKSPACE).toUpperCase(), agents)).toEqual({
      kind: "match",
      agentId: ROOT,
      via: "workspace",
    });
  });

  it("keeps resolving the legacy s_ ID derived from a workspace", () => {
    expect(resolveSessionReference(toSessionId(WORKSPACE), agents)).toEqual({
      kind: "match",
      agentId: ROOT,
      via: "workspace",
    });
  });

  it("matches regardless of case and folds ambiguous glyphs", () => {
    const id = toSessionId(ROOT);
    expect(resolveSessionReference(id.toLowerCase(), agents)).toMatchObject({ agentId: ROOT });
    expect(resolveSessionReference(`S_${id.slice(2)}`, agents)).toMatchObject({ agentId: ROOT });
    expect(resolveSessionReference(id.replace(/1/g, "l"), agents)).toMatchObject({
      agentId: ROOT,
    });
  });

  it("keeps resolving archived agents", () => {
    expect(resolveSessionReference(toSessionId(OTHER), agents)).toMatchObject({ agentId: OTHER });
  });

  it("refuses to guess between several top-level agents in one workspace", () => {
    const twoRoots = [...agents, { id: OTHER, workspaceId: WORKSPACE }];
    expect(resolveSessionReference(toWorkspaceShortId(WORKSPACE), twoRoots)).toEqual({
      kind: "ambiguous",
      agentIds: [ROOT, OTHER],
    });
  });

  it("requires the s_ prefix and the full length", () => {
    const body = toSessionId(ROOT).slice(2);
    expect(resolveSessionReference(body, agents)).toEqual({ kind: "not-found" });
    expect(resolveSessionReference(toSessionId(ROOT).slice(0, 6), agents)).toEqual({
      kind: "not-found",
    });
    expect(resolveSessionReference("s_ZZZZZZZZ", agents)).toEqual({ kind: "not-found" });
    expect(isSessionIdInput("28bbbce")).toBe(false);
  });

  it("names both ID kinds when nothing matches", () => {
    expect(formatAgentNotFound("s_ZZZZZZZZ")).toMatch(/agent or workspace/);
    expect(formatAgentNotFound("w_ZZZZZZZZ")).toMatch(/no workspace/);
    expect(formatAgentNotFound("zzz")).toMatch(/agent ID.*session IDs start with s_/);
  });
});

describe("findSessionIdMentions", () => {
  it("finds standalone IDs in prose, code spans and punctuation", () => {
    const text = "ask s_7GGW058B in w_7GGW058B, or `s_7ggw058b` (s_064X7W9C).";
    expect(findSessionIdMentions(text).map((m) => m.text)).toEqual([
      "s_7GGW058B",
      "w_7GGW058B",
      "s_7ggw058b",
      "s_064X7W9C",
    ]);
  });

  it("reports offsets", () => {
    expect(findSessionIdMentions("x s_7GGW058B")).toEqual([
      { text: "s_7GGW058B", start: 2, end: 12 },
    ]);
  });

  it("ignores near-misses inside longer words", () => {
    for (const text of [
      "xs_7GGW058B",
      "s_7GGW058B9",
      "foo_s_7GGW058B",
      "s_7GGW058",
      "s_7GGW058B_x",
      "xw_7GGW058B",
      "a_7GGW058B",
    ]) {
      expect(findSessionIdMentions(text)).toEqual([]);
    }
  });
});

describe("findShortIdTarget", () => {
  const known = { agentIds: [ROOT, CHILD], workspaceIds: [WORKSPACE, "wks_ffff"] };

  it("finds a workspace by w_ ID however many agents it holds", () => {
    expect(findShortIdTarget(toWorkspaceShortId(WORKSPACE).toUpperCase(), known)).toEqual({
      kind: "workspace",
      workspaceId: WORKSPACE,
    });
    expect(
      findShortIdTarget(toWorkspaceShortId("wks_ffff"), {
        agentIds: [],
        workspaceIds: ["wks_ffff"],
      }),
    ).toEqual({ kind: "workspace", workspaceId: "wks_ffff" });
  });

  it("finds an agent by s_ ID, then a workspace by its legacy s_ ID", () => {
    expect(findShortIdTarget(toSessionId(CHILD), known)).toEqual({ kind: "agent", agentId: CHILD });
    expect(findShortIdTarget(toSessionId(WORKSPACE), known)).toEqual({
      kind: "workspace",
      workspaceId: WORKSPACE,
    });
  });

  it("returns null for unknown IDs and non-short-ID input", () => {
    expect(findShortIdTarget(toSessionId(OTHER), known)).toBeNull();
    expect(findShortIdTarget(toWorkspaceShortId("wks_none"), known)).toBeNull();
    expect(findShortIdTarget(ROOT, known)).toBeNull();
  });

  it("never guesses between two items deriving the same ID", () => {
    const id = toWorkspaceShortId(WORKSPACE);
    // A short ID is a hash, so a collision is simulated by listing the workspace twice.
    expect(findShortIdTarget(id, { agentIds: [], workspaceIds: [WORKSPACE, WORKSPACE] })).toEqual({
      kind: "ambiguous",
    });
    expect(
      findShortIdTarget(toSessionId(ROOT), { agentIds: [ROOT, ROOT], workspaceIds: [] }),
    ).toEqual({ kind: "ambiguous" });
  });
});

describe("isDerivableShortId", () => {
  it("accepts derived IDs in any case and rejects what the alphabet cannot produce", () => {
    expect(isDerivableShortId(toSessionId(ROOT).toLowerCase())).toBe(true);
    expect(isDerivableShortId(toWorkspaceShortId(WORKSPACE))).toBe(true);
    expect(isDerivableShortId("s_computer")).toBe(false);
    expect(isDerivableShortId("w_unusual1")).toBe(false);
    expect(isDerivableShortId("s_abc")).toBe(false);
  });
});
