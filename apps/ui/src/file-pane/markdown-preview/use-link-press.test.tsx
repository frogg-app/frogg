/** @vitest-environment jsdom */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook, waitFor } from "@testing-library/react";
import { useMarkdownPreviewLinkPress } from "./use-link-press";

const mocks = vi.hoisted(() => ({
  entries: new Map<string, { name: string; kind: "file" | "directory" }[]>(),
  openTabs: [] as { target: { kind: string; path?: string; lineStart?: number } }[],
  openFileInWorkspace: vi.fn(),
  toastError: vi.fn(),
  requestDirectoryListing: vi.fn(async () => null),
  openExplorerSidebarView: vi.fn(),
  setExpandedPathsForWorkspace: vi.fn(),
  requestMarkdownAnchor: vi.fn(),
}));

const client = {
  listDirectory: vi.fn(async (_cwd: string, path: string) => {
    const entries = mocks.entries.get(path);
    if (!entries) throw new Error(`ENOENT: no such file or directory, scandir '${path}'`);
    return { entries };
  }),
};

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: Record<string, string>) =>
      values ? `${key} ${JSON.stringify(values)}` : key,
  }),
}));
vi.mock("@/contexts/toast-context", () => ({
  useToast: () => ({ error: mocks.toastError }),
}));
vi.mock("@/constants/layout", () => ({ useIsCompactFormFactor: () => false }));
vi.mock("@/panels/pane-context", () => ({
  usePaneContext: () => ({
    workspaceId: "ws-1",
    openFileInWorkspace: mocks.openFileInWorkspace,
  }),
}));
vi.mock("@/stores/session-store", () => ({
  useSessionStore: (select: (state: unknown) => unknown) =>
    select({ sessions: { srv: { client } } }),
}));
vi.mock("@/hooks/use-file-explorer-actions", () => ({
  buildWorkspaceExplorerStateKey: () => "explorer-key",
  useFileExplorerActions: () => ({ requestDirectoryListing: mocks.requestDirectoryListing }),
}));
vi.mock("@/stores/panel-store", () => ({
  usePanelStore: (select: (state: unknown) => unknown) =>
    select({ setExpandedPathsForWorkspace: mocks.setExpandedPathsForWorkspace }),
}));
vi.mock("@/stores/workspace-layout-store", () => ({
  useWorkspaceLayoutStore: {
    getState: () => ({ layoutByWorkspace: { "srv:ws-1": { root: "root" } } }),
  },
}));
vi.mock("@/stores/workspace-layout-actions", () => ({
  collectAllTabs: () => mocks.openTabs,
}));
vi.mock("@/workspace-tabs/model", () => ({
  buildWorkspaceTabPersistenceKey: () => "srv:ws-1",
}));
vi.mock("@/workspace-tabs/explorer-sidebar", () => ({
  openExplorerSidebarView: mocks.openExplorerSidebarView,
}));
vi.mock("./anchor-requests", () => ({ requestMarkdownAnchor: mocks.requestMarkdownAnchor }));

function press(href: string): boolean {
  return renderPress().result.current(href);
}

function renderPress() {
  return renderHook(() =>
    useMarkdownPreviewLinkPress({
      serverId: "srv",
      workspaceRoot: "/repo",
      documentPath: "docs/index.md",
    }),
  );
}

beforeEach(() => {
  mocks.entries.clear();
  mocks.entries.set("/repo/docs", [
    { name: "guide.md", kind: "file" },
    { name: "app.ts", kind: "file" },
    { name: "sub", kind: "directory" },
  ]);
  mocks.entries.set("/repo", [{ name: "docs", kind: "directory" }]);
  mocks.openTabs = [];
});

afterEach(() => {
  vi.clearAllMocks();
});

describe("useMarkdownPreviewLinkPress", () => {
  it("leaves web links to the external opener", () => {
    expect(press("https://example.com")).toBe(true);
    expect(mocks.openFileInWorkspace).not.toHaveBeenCalled();
  });

  it("opens a linked file as a new tab and queues its heading", async () => {
    expect(press("guide.md#setup")).toBe(false);
    await waitFor(() =>
      expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
        location: { path: "docs/guide.md" },
        disposition: "main",
      }),
    );
    expect(mocks.requestMarkdownAnchor).toHaveBeenCalledWith("docs/guide.md", "setup");
  });

  it("focuses the tab already showing the file, even at a line range", async () => {
    mocks.openTabs = [{ target: { kind: "file", path: "/repo/docs/guide.md", lineStart: 4 } }];
    press("guide.md");
    await waitFor(() =>
      expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
        location: { path: "/repo/docs/guide.md", lineStart: 4, lineEnd: undefined },
        disposition: "main",
      }),
    );
  });

  it("opens other files at a line anchor and drops heading anchors for them", async () => {
    press("app.ts#L10-L12");
    await waitFor(() =>
      expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
        location: { path: "docs/app.ts", lineStart: 10, lineEnd: 12 },
        disposition: "main",
      }),
    );
    press("app.ts#setup");
    await waitFor(() => expect(mocks.openFileInWorkspace).toHaveBeenCalledTimes(2));
    expect(mocks.requestMarkdownAnchor).not.toHaveBeenCalled();
  });

  it("shows a linked folder in the Files view, expanded", async () => {
    press("sub/");
    await waitFor(() => expect(mocks.openExplorerSidebarView).toHaveBeenCalled());
    const update = mocks.setExpandedPathsForWorkspace.mock.calls[0]?.[1] as (
      current: string[],
    ) => string[];
    expect(update(["."])).toEqual([".", "docs", "docs/sub"]);
    expect(mocks.requestDirectoryListing).toHaveBeenCalledWith("docs/sub", {
      recordHistory: false,
      setCurrentPath: false,
    });
  });

  it("falls back to the workspace root for a leading-slash link", async () => {
    press("/docs/guide.md");
    await waitFor(() =>
      expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
        location: { path: "docs/guide.md" },
        disposition: "main",
      }),
    );
  });

  it("tries the workspace root when the filesystem check of a leading-slash link fails", async () => {
    client.listDirectory.mockRejectedValueOnce(new Error("EACCES: permission denied"));
    press("/docs/guide.md");
    await waitFor(() =>
      expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
        location: { path: "docs/guide.md" },
        disposition: "main",
      }),
    );
    expect(mocks.toastError).not.toHaveBeenCalled();
  });

  it("drops a check that finishes after the Preview closed or a newer press", async () => {
    let release: () => void = () => {};
    client.listDirectory.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({ entries: [{ name: "guide.md", kind: "file" }] });
        }),
    );
    const view = renderPress();
    view.result.current("guide.md");
    view.unmount();
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(mocks.openFileInWorkspace).not.toHaveBeenCalled();

    client.listDirectory.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = () => resolve({ entries: [{ name: "guide.md", kind: "file" }] });
        }),
    );
    const active = renderPress();
    active.result.current("guide.md");
    active.result.current("app.ts");
    await waitFor(() => expect(mocks.openFileInWorkspace).toHaveBeenCalledTimes(1));
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(mocks.openFileInWorkspace).toHaveBeenCalledTimes(1);
    expect(mocks.openFileInWorkspace).toHaveBeenCalledWith({
      location: { path: "docs/app.ts" },
      disposition: "main",
    });
  });

  it("says so when the target is missing, the check fails or the scheme is unsupported", async () => {
    press("nope.md");
    await waitFor(() =>
      expect(mocks.toastError).toHaveBeenCalledWith(
        'panels.file.linkTargetNotFound {"path":"docs/nope.md"}',
      ),
    );
    client.listDirectory.mockRejectedValueOnce(new Error("EACCES: permission denied"));
    press("guide.md");
    await waitFor(() =>
      expect(mocks.toastError).toHaveBeenCalledWith(
        'panels.file.linkCheckFailed {"path":"docs/guide.md","message":"EACCES: permission denied"}',
      ),
    );
    expect(press("mailto:a@b.c")).toBe(false);
    expect(mocks.toastError).toHaveBeenLastCalledWith(
      'panels.file.linkUnsupported {"href":"mailto:a@b.c"}',
    );
    expect(mocks.openFileInWorkspace).not.toHaveBeenCalled();
  });
});
