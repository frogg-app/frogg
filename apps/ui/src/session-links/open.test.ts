/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { renderHook } from "@testing-library/react";
import type { SessionLinkTarget } from "./index";

const navigateToAgent = vi.fn();
const navigateToWorkspace = vi.fn();
const openPreferredWorkspaceTarget = vi.fn();

vi.mock("@/utils/navigate-to-agent", () => ({ navigateToAgent }));
vi.mock("@/stores/navigation-active-workspace-store", () => ({ navigateToWorkspace }));
vi.mock("@/workspace-tabs/open-beside", () => ({ openPreferredWorkspaceTarget }));
vi.mock("@/constants/layout", () => ({ useIsCompactFormFactor: () => false }));
vi.mock("@/hooks/use-settings", () => ({ useSettings: () => undefined }));
vi.mock("@/stores/panel-store", () => ({
  usePanelStore: { getState: () => ({ showMobileAgent: vi.fn() }) },
}));

const { useOpenSessionLinkTarget } = await import("./open");

function target(overrides: Partial<SessionLinkTarget>): SessionLinkTarget {
  return {
    kind: "agent",
    serverId: "srv",
    workspaceId: "ws-1",
    agentId: "agent-1",
    nodeKey: "srv\0agent\0agent-1",
    sessionId: "s_00000000",
    title: "Fix it",
    projectName: null,
    branch: null,
    status: null,
    archived: false,
    ...overrides,
  };
}

function open(linkTarget: SessionLinkTarget) {
  const { result } = renderHook(() => useOpenSessionLinkTarget());
  result.current(linkTarget);
}

describe("useOpenSessionLinkTarget", () => {
  afterEach(() => vi.clearAllMocks());

  it("opens an archived session where the history page opens it", () => {
    open(target({ archived: true }));
    expect(navigateToAgent).toHaveBeenCalledWith({
      serverId: "srv",
      agentId: "agent-1",
      workspaceId: "ws-1",
      pin: true,
    });
    expect(navigateToWorkspace).not.toHaveBeenCalled();
    expect(openPreferredWorkspaceTarget).not.toHaveBeenCalled();
  });

  it("opens an archived workspace by navigating to it, which shows the recovery screen", () => {
    open(target({ kind: "workspace", agentId: undefined, nodeKey: null, archived: true }));
    expect(navigateToWorkspace).toHaveBeenCalledWith({
      serverId: "srv",
      workspaceId: "ws-1",
      target: undefined,
    });
    expect(navigateToAgent).not.toHaveBeenCalled();
  });

  it("opens a live session in its workspace tab", () => {
    open(target({}));
    expect(openPreferredWorkspaceTarget).toHaveBeenCalledTimes(1);
    expect(navigateToWorkspace).toHaveBeenCalledWith({
      serverId: "srv",
      workspaceId: "ws-1",
      target: { kind: "agent", agentId: "agent-1" },
    });
  });
});
