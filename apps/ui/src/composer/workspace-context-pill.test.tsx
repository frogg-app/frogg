// @vitest-environment jsdom

import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useSessionStore, type WorkspaceDescriptor } from "@/stores/session-store";
import { seedSessionWorkspaces } from "@/test/seed-session";
import { WorkspaceContextPills } from "./workspace-context-pill";

const SERVER_ID = "workspace-context-pill";
const WORKSPACE_ID = "workspace";

const gitWorkspace: WorkspaceDescriptor = {
  id: WORKSPACE_ID,
  projectId: "project",
  projectDisplayName: "Project",
  projectRootPath: "/repo",
  workspaceDirectory: "/repo",
  projectKind: "git",
  workspaceKind: "local_checkout",
  name: "main",
  status: "done",
  statusEnteredAt: null,
  archivingAt: null,
  diffStat: null,
  scripts: [],
  gitRuntime: { currentBranch: "main" },
};

// What the daemon sends for a directory with no repository in it: a non-git project, and no
// gitRuntime object at all (buildWorkspaceGitRuntimePayload returns null when !snapshot.git.isGit).
const directoryWorkspace: WorkspaceDescriptor = {
  ...gitWorkspace,
  projectRootPath: "/notes",
  workspaceDirectory: "/notes",
  projectKind: "non_git",
  workspaceKind: "directory",
  name: "notes",
  gitRuntime: undefined,
};

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function renderPills(workspace: WorkspaceDescriptor | null, cwd: string): HTMLDivElement {
  seedSessionWorkspaces(
    SERVER_ID,
    workspace ? new Map([[WORKSPACE_ID, workspace]]) : new Map<string, WorkspaceDescriptor>(),
  );
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  act(() =>
    root?.render(
      <WorkspaceContextPills serverId={SERVER_ID} workspaceId={WORKSPACE_ID} cwd={cwd} />,
    ),
  );
  return container;
}

function pill(node: HTMLElement, testID: string): HTMLElement | null {
  return node.querySelector<HTMLElement>(`[data-testid="${testID}"]`);
}

beforeEach(() => {
  vi.stubGlobal("React", React);
  useSessionStore.getState().initializeSession(SERVER_ID, null as unknown as DaemonClient);
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  useSessionStore.getState().clearSession(SERVER_ID);
});

describe("WorkspaceContextPills", () => {
  it("shows the directory and branch pills for a checkout on a named branch", () => {
    const node = renderPills(gitWorkspace, "/repo");

    expect(pill(node, "composer-workspace-directory")?.textContent).toContain("repo");
    expect(pill(node, "composer-workspace-branch")?.textContent).toContain("main");
  });

  it("hides the branch pill when the working directory is not a repository", () => {
    const node = renderPills(directoryWorkspace, "/notes");

    expect(pill(node, "composer-workspace-directory")?.textContent).toContain("notes");
    expect(pill(node, "composer-workspace-branch")).toBeNull();
  });

  it("keeps the branch pill for a repository whose branch does not resolve", () => {
    // Detached HEAD and mid-clone are repositories; the daemon still sends gitRuntime, so the
    // placeholder reports "checked out, branch unknown" rather than losing the slot entirely.
    for (const currentBranch of [null, "HEAD"] as const) {
      const node = renderPills({ ...gitWorkspace, gitRuntime: { currentBranch } }, "/repo");
      expect(pill(node, "composer-workspace-branch")?.textContent).toContain("—");
      act(() => root?.unmount());
      container?.remove();
      root = null;
    }
  });

  it("keeps the branch pill while the workspace snapshot is still unknown", () => {
    const node = renderPills(null, "/repo");

    expect(pill(node, "composer-workspace-directory")?.textContent).toContain("repo");
    expect(pill(node, "composer-workspace-branch")).not.toBeNull();
  });
});
