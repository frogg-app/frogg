import { describe, expect, it } from "vitest";

import type { StoredAgentRecord } from "../agent-storage.js";
import { buildAgentDataManifest, type AgentDataManifestDependencies } from "./manifest.js";

function record(overrides: Partial<StoredAgentRecord> = {}): StoredAgentRecord {
  return {
    id: "agent-1",
    provider: "claude",
    cwd: "/repo",
    workspaceId: "ws-1",
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: "2026-11-01T00:00:00.000Z",
    labels: {},
    lastStatus: "idle",
    config: { providerAccountId: "acct-1" },
    persistence: { provider: "claude", sessionId: "s-1" },
    providerWorktrees: [
      {
        path: "/wt/one",
        branch: "worktree-one",
        repoRoot: "/repo",
        createdAt: "2026-11-17T00:00:00.000Z",
      },
    ],
    ...overrides,
  };
}

function deps(
  stored: StoredAgentRecord | null,
  overrides: Partial<AgentDataManifestDependencies> = {},
): AgentDataManifestDependencies {
  const present = new Set(["/home/agents/repo/agent-1.json", "/home/uploads/u1"]);
  return {
    agentStorage: {
      get: async () => stored,
      recordPath: () => "/home/agents/repo/agent-1.json",
      listByWorkspace: async () => (stored ? [stored, { ...stored, id: "agent-2" }] : []),
    },
    listNativeSessionFiles: async (native) => {
      expect(native).toMatchObject({ id: "agent-1", cwd: "/repo", providerAccountId: "acct-1" });
      return [
        { path: "/claude/projects/-repo/s-1.jsonl", label: "transcript" },
        { path: "/claude/file-history/s-1", label: "file-history" },
      ];
    },
    uploadsClaimedBy: async () => [
      { uploadId: "u1", path: "/home/uploads/u1", shared: false },
      { uploadId: "u2", path: "/home/uploads/u2", shared: true },
    ],
    getWorkspace: async () => ({
      cwd: "/worktrees/repo/feature",
      worktreeRoot: "/worktrees/repo/feature",
      isFroggOwnedWorktree: true,
    }),
    findChatMemory: () => null,
    exists: (target) => present.has(target),
    ...overrides,
  };
}

describe("buildAgentDataManifest", () => {
  it("lists every kind of data the agent owns, with existence", async () => {
    const manifest = await buildAgentDataManifest(deps(record()), "agent-1");
    expect(manifest.gaps).toEqual([]);
    expect(manifest.entries).toEqual([
      { kind: "agent_record", path: "/home/agents/repo/agent-1.json", exists: true },
      {
        kind: "provider_session",
        path: "/claude/projects/-repo/s-1.jsonl",
        exists: true,
        label: "transcript",
      },
      {
        kind: "provider_session",
        path: "/claude/file-history/s-1",
        exists: true,
        label: "file-history",
      },
      { kind: "upload", path: "/home/uploads/u1", exists: true, label: "u1" },
      { kind: "upload", path: "/home/uploads/u2", exists: false, label: "u2", shared: true },
      {
        kind: "workspace_worktree",
        path: "/worktrees/repo/feature",
        exists: false,
        shared: true,
      },
      { kind: "provider_worktree", path: "/wt/one", exists: false, label: "worktree-one" },
    ]);
  });

  it("lists a chat's memory and skips a workspace that is not a Frogg worktree", async () => {
    const manifest = await buildAgentDataManifest(
      deps(record({ cwd: "/home/chats/c1", providerWorktrees: [] }), {
        listNativeSessionFiles: async () => [],
        uploadsClaimedBy: async () => [],
        getWorkspace: async () => ({
          cwd: "/home/chats/c1",
          worktreeRoot: null,
          isFroggOwnedWorktree: false,
        }),
        findChatMemory: (cwd) =>
          cwd === "/home/chats/c1"
            ? { directories: ["/claude/projects/-home-chats-c1/memory"], gaps: ["kept one"] }
            : null,
      }),
      "agent-1",
    );
    expect(manifest.entries.map((entry) => entry.kind)).toEqual(["agent_record", "chat_memory"]);
    expect(manifest.gaps).toEqual(["kept one"]);
  });

  it("reports a part that fails as a gap instead of failing the manifest", async () => {
    const manifest = await buildAgentDataManifest(
      deps(record(), {
        listNativeSessionFiles: async () => {
          throw new Error("accounts unreadable");
        },
      }),
      "agent-1",
    );
    expect(manifest.gaps).toEqual([
      "The provider session's files could not be listed: accounts unreadable",
    ]);
    expect(manifest.entries.some((entry) => entry.kind === "provider_worktree")).toBe(true);
  });

  it("throws for an unknown agent", async () => {
    await expect(buildAgentDataManifest(deps(null), "agent-1")).rejects.toThrow(/No agent/);
  });
});
