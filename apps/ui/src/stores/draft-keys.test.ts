import { describe, expect, it } from "vitest";
import {
  buildDraftStoreKey,
  buildNewWorkspaceDraftKey,
  buildProjectNewWorkspaceDraftId,
  isLegacyNewWorkspaceDraftKey,
  NEW_WORKSPACE_DRAFT_KEY,
} from "./draft-keys";

describe("buildDraftStoreKey", () => {
  it("isolates agent drafts by server and agent ids", () => {
    const keyA = buildDraftStoreKey({
      serverId: "server-a",
      agentId: "agent-1",
    });
    const keyB = buildDraftStoreKey({
      serverId: "server-b",
      agentId: "agent-1",
    });
    const keyC = buildDraftStoreKey({
      serverId: "server-a",
      agentId: "agent-2",
    });

    expect(keyA).not.toBe(keyB);
    expect(keyA).not.toBe(keyC);
    expect(keyB).not.toBe(keyC);
  });

  it("uses draftId keyspace for create flow drafts", () => {
    const key = buildDraftStoreKey({
      serverId: "server-a",
      agentId: "__new_agent__",
      draftId: "draft-123",
    });

    expect(key).toBe("draft:server-a:draft-123");
  });
});

describe("buildProjectNewWorkspaceDraftId", () => {
  it("is stable for the same project so returning resumes that project's draft", () => {
    const first = buildProjectNewWorkspaceDraftId({ serverId: "local", projectId: "project-1" });
    const again = buildProjectNewWorkspaceDraftId({ serverId: "local", projectId: "project-1" });

    expect(first).toBeDefined();
    expect(again).toBe(first);
  });

  it("separates projects and hosts so one draft never overwrites another", () => {
    const projectA = buildProjectNewWorkspaceDraftId({ serverId: "local", projectId: "a" });
    const projectB = buildProjectNewWorkspaceDraftId({ serverId: "local", projectId: "b" });
    const remoteA = buildProjectNewWorkspaceDraftId({ serverId: "remote", projectId: "a" });

    expect(new Set([projectA, projectB, remoteA]).size).toBe(3);
  });

  it("stays injective when ids contain the separator", () => {
    const left = buildProjectNewWorkspaceDraftId({ serverId: "a:b", projectId: "c" });
    const right = buildProjectNewWorkspaceDraftId({ serverId: "a", projectId: "b:c" });

    expect(left).not.toBe(right);
  });

  it("has no draft id until a project is picked", () => {
    expect(buildProjectNewWorkspaceDraftId({ serverId: "local" })).toBeUndefined();
    expect(buildProjectNewWorkspaceDraftId({ projectId: "project-1" })).toBeUndefined();
    expect(
      buildProjectNewWorkspaceDraftId({ serverId: "  ", projectId: "project-1" }),
    ).toBeUndefined();
  });

  it("lands each project on its own fork-style draft key", () => {
    const draftId = buildProjectNewWorkspaceDraftId({ serverId: "local", projectId: "project-1" });
    const key = buildNewWorkspaceDraftKey(draftId);

    expect(key).toBe("new-workspace:draft:project:5:local:project-1");
    // The no-project draft keeps the shared key, so an in-progress draft saved
    // under it before this change is still exactly where the screen reads it.
    expect(buildNewWorkspaceDraftKey(undefined)).toBe(NEW_WORKSPACE_DRAFT_KEY);
    // ...and the singleton-collapse migration must not sweep the new keys away.
    expect(isLegacyNewWorkspaceDraftKey(key)).toBe(false);
  });
});
