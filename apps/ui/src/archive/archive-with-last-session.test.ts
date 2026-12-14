import { describe, expect, it, vi } from "vitest";
import {
  archiveWorkspaceAfterLastSession,
  lastLiveWorkspaceId,
} from "@/archive/archive-with-last-session";

describe("lastLiveWorkspaceId", () => {
  it("names the workspace when no other live session shares it", () => {
    const agents = [
      { id: "a", workspaceId: "w1" },
      { id: "b", workspaceId: "w1", archivedAt: new Date() },
      { id: "c", workspaceId: "w2" },
    ];
    expect(lastLiveWorkspaceId(agents, "a")).toBe("w1");
  });

  it("is null while another live session shares the workspace", () => {
    const agents = [
      { id: "a", workspaceId: "w1" },
      { id: "b", workspaceId: "w1" },
    ];
    expect(lastLiveWorkspaceId(agents, "a")).toBeNull();
  });

  it("is null for an agent without a workspace", () => {
    expect(lastLiveWorkspaceId([{ id: "a" }], "a")).toBeNull();
  });
});

describe("archiveWorkspaceAfterLastSession", () => {
  function client(directory: { path: string; reasons: string[] } | null) {
    return {
      inspectWorkspaceArchive: vi.fn(async () => ({
        requestId: "r",
        workspaceId: "w1",
        directory,
        error: null,
      })),
      archiveWorkspace: vi.fn(async () => ({
        requestId: "r",
        workspaceId: "w1",
        archivedAt: null,
        error: null,
      })),
    };
  }

  it("archives when the inspect says nothing is lost", async () => {
    const c = client(null);
    const done = await archiveWorkspaceAfterLastSession({
      client: c as never,
      serverId: "s",
      workspaceId: "w1",
      canInspect: true,
    });
    expect(done).toBe(true);
    expect(c.archiveWorkspace).toHaveBeenCalledWith("w1");
  });

  it("keeps the workspace when removing its folder would lose work", async () => {
    const c = client({ path: "/wt", reasons: ["uncommitted changes"] });
    const done = await archiveWorkspaceAfterLastSession({
      client: c as never,
      serverId: "s",
      workspaceId: "w1",
      canInspect: true,
    });
    expect(done).toBe(false);
    expect(c.archiveWorkspace).not.toHaveBeenCalled();
  });

  it("keeps the workspace on a daemon that can't inspect", async () => {
    const c = client(null);
    expect(
      await archiveWorkspaceAfterLastSession({
        client: c as never,
        serverId: "s",
        workspaceId: "w1",
        canInspect: false,
      }),
    ).toBe(false);
    expect(c.archiveWorkspace).not.toHaveBeenCalled();
  });
});
