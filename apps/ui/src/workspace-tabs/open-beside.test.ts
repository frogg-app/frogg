import { describe, expect, it, vi } from "vitest";

vi.mock("@react-native-async-storage/async-storage", () => ({
  default: {
    getItem: vi.fn(async () => null),
    setItem: vi.fn(async () => {}),
    removeItem: vi.fn(async () => {}),
  },
}));

import { collectAllTabs, useWorkspaceLayoutStore } from "@/stores/workspace-layout-store";
import { openPreferredWorkspacePreview } from "@/workspace-tabs/open-beside";
import type { WorkspaceTabTarget } from "@/workspace-tabs/model";

let workspaceCounter = 0;

function openFromTree(workspaceKey: string, target: WorkspaceTabTarget) {
  return openPreferredWorkspacePreview({
    isCompact: false,
    workspaceKey,
    explorerSidebarPaneId: null,
    lastMainPaneId: null,
    target,
    source: "explorerFiles",
    preferences: {} as never,
  });
}

function tabTargets(workspaceKey: string) {
  const layout = useWorkspaceLayoutStore.getState().layoutByWorkspace[workspaceKey];
  return collectAllTabs(layout!.root)
    .map((tab) => tab.target)
    .filter((target) => target.kind === "file" || target.kind === "working_diff");
}

function createWorkspaceWithFile(path: string) {
  const workspaceKey = `open-beside-test-${++workspaceCounter}`;
  useWorkspaceLayoutStore.getState().openTab({
    workspaceKey,
    target: { kind: "file", path },
    intent: "reveal",
  });
  return workspaceKey;
}

describe("openPreferredWorkspacePreview", () => {
  it("opens a file from the tree in a new tab beside an unmodified file tab", () => {
    const workspaceKey = createWorkspaceWithFile("a.md");

    openFromTree(workspaceKey, { kind: "file", path: "b.md" });

    expect(tabTargets(workspaceKey)).toEqual([
      { kind: "file", path: "a.md" },
      { kind: "file", path: "b.md" },
    ]);
  });

  it("focuses the existing tab when the file is already open", () => {
    const workspaceKey = createWorkspaceWithFile("a.md");
    const second = openFromTree(workspaceKey, { kind: "file", path: "b.md" });

    const reopened = openFromTree(workspaceKey, { kind: "file", path: "b.md" });

    expect(reopened).toBe(second);
    expect(tabTargets(workspaceKey)).toHaveLength(2);
  });

  it("reuses the focused working diff tab for another diff selection", () => {
    const workspaceKey = createWorkspaceWithFile("a.md");
    const diff = openFromTree(workspaceKey, {
      kind: "working_diff",
      focusPath: "a.md",
    });

    const next = openFromTree(workspaceKey, {
      kind: "working_diff",
      focusPath: "b.md",
    });

    expect(next).toBe(diff);
    expect(tabTargets(workspaceKey)).toHaveLength(2);
  });
});
