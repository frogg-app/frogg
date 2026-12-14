import { ToastApiProvider } from "@/contexts/toast-api-context";
/** @vitest-environment jsdom */
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render as rtlRender, screen } from "@testing-library/react";
import type { PropsWithChildren, ReactElement } from "react";
import { I18nextProvider } from "react-i18next";
import { createInstance } from "i18next";
import { ProviderSubagentHistoryStatus } from "@/subagents/provider-history";
import { SidebarAgentBranch, SidebarWorkspaceAgents } from "./tree";
import { WorkspaceAgentTreeState } from "./workspace-tree";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";
import { useLinkedHighlightStore } from "./linked-highlight";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Pressable, Text } from "react-native";
import type { SidebarAgentNode } from "./model";
import { en } from "@/localisation/resources/en";

vi.hoisted(() => {
  Object.defineProperty(Element.prototype, "animate", {
    configurable: true,
    value: () => ({ startTime: 0, cancel() {} }),
  });
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    value: () => ({
      addEventListener: () => {},
      addListener: () => {},
      dispatchEvent: () => false,
      matches: false,
      media: "",
      onchange: null,
      removeEventListener: () => {},
      removeListener: () => {},
    }),
  });
});

// This test mounts sidebar rows; full pane registration pulls native Markdown into jsdom.
vi.mock("@/panels/register-panels", () => ({ ensurePanelsRegistered() {} }));
vi.mock("@/components/sidebar/workspace-account", async () => {
  const { createElement } = await import("react");
  return {
    SidebarAccountIndicator: () =>
      createElement("span", { "data-testid": "sidebar-workspace-account" }, "work"),
  };
});
vi.mock("expo-router", () => ({
  useLocalSearchParams: () => ({}),
  usePathname: () => "/",
}));

const i18n = createInstance();
await i18n.init({ lng: "en", resources: { en: { translation: en } } });
const child: SidebarAgentNode = {
  key: "host\0provider\0parent\0child",
  serverId: "host",
  workspaceId: "workspace",
  target: {
    kind: "provider_subagent",
    parentAgentId: "parent",
    subagentId: "child",
  },
  row: {
    kind: "provider",
    id: "child",
    parentAgentId: "parent",
    provider: "codex",
    title: "Worker",
    description: "Inspect the runtime",
    subtitle: "Codex worker",
    status: "running",
    requiresAttention: false,
    createdAt: new Date(),
  },
  active: true,
  children: [],
};
const parent: SidebarAgentNode = {
  ...child,
  key: "host\0agent\0parent",
  target: { kind: "agent", agentId: "parent" },
  row: {
    kind: "frogg",
    id: "parent",
    provider: "codex",
    title: "Build the sidebar",
    description: null,
    subtitle: null,
    status: "running",
    requiresAttention: false,
    createdAt: new Date(),
  },
  children: [child],
};
const leafParent = { ...parent, children: [] };
const toastApi = { show: vi.fn(), copied: vi.fn(), error: vi.fn() };

// Every agent row carries a context menu now, so every row needs the toast and query context
// its actions are built from — not just the tests that open a menu.
function Providers({ children }: PropsWithChildren) {
  return (
    <ToastApiProvider api={toastApi}>
      <QueryClientProvider client={new QueryClient()}>
        <I18nextProvider i18n={i18n}>{children}</I18nextProvider>
      </QueryClientProvider>
    </ToastApiProvider>
  );
}

function render(ui: ReactElement) {
  return rtlRender(ui, { wrapper: Providers });
}
afterEach(cleanup);
// Reanimated's web layout animations schedule DOM cleanup on a timer (under a second); let it
// fire while jsdom still exists, or it throws "document is not defined" after teardown.
afterAll(() => new Promise((resolve) => setTimeout(resolve, 1000)));

describe("sidebar subagent interaction", () => {
  it("keeps a meaningful name ahead of a long description", () => {
    const longDescription =
      "Investigate multiple accounts implementation details and report the affected flows";
    const namedChild: SidebarAgentNode = {
      ...child,
      row: {
        ...child.row,
        title: "Fix pr27",
        description: longDescription,
        // No provider subtitle, so the description is the whole second part of the row rather
        // than being joined with it ("… · Codex worker").
        subtitle: null,
      } as SidebarAgentNode["row"],
    };
    // eslint-disable-next-line eslint-plugin-react-perf/jsx-no-new-object-as-prop
    const namedParent = { ...parent, children: [namedChild] };
    render(
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={namedParent}
          discovery={new Map()}
          connectionStatus="online"
          selectedTarget={null}
          onOpen={vi.fn()}
        />
      </I18nextProvider>,
    );
    expect(screen.getByRole("button", { name: "Fix pr27" })).toBeTruthy();
    // Single-line and ellipsized (react-native-web renders `numberOfLines={1}` as nowrap +
    // text-overflow classes, not as an attribute), and it takes only the width the name leaves.
    const description = screen.getByText(longDescription);
    expect(description.className).toContain("r-textOverflow");
    expect(description.className).toContain("r-whiteSpace");
    expect(description.style.flexBasis).toBe("0px");
    expect(description.style.minWidth).toBe("0px");
    // The name shrinks only after the description has given up its width.
    const name = screen.getByText("Fix pr27");
    expect(name.style.flexShrink).toBe("1");
    expect(name.style.flexBasis).not.toBe("0px");
  });

  it("puts the account right-most on the row, with other metadata to its left", () => {
    render(
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={parent}
          discovery={new Map()}
          connectionStatus="online"
          selectedTarget={null}
          onOpen={vi.fn()}
        />
      </I18nextProvider>,
    );
    const row = screen.getByTestId("sidebar-agent-frogg-parent");
    const account = row.querySelector('[data-testid="sidebar-workspace-account"]');
    expect(account).not.toBeNull();
    expect(screen.queryByTestId("sidebar-agent-child-count-parent")).toBeNull();
    expect(row.lastElementChild).toBe(account);
  });

  it("gives an agent row the same kebab and the same reserved columns as a session row", () => {
    render(
      <ToastApiProvider api={toastApi}>
        <QueryClientProvider client={new QueryClient()}>
          <I18nextProvider i18n={i18n}>
            <SidebarAgentBranch
              shownIn="workspace"
              node={leafParent}
              discovery={new Map()}
              connectionStatus="online"
              selectedTarget={null}
              onOpen={vi.fn()}
            />
          </I18nextProvider>
        </QueryClientProvider>
      </ToastApiProvider>,
    );
    const actions = screen.getByTestId("sidebar-agent-actions-parent");
    // The actions column is always held open so the kebab does not shift on hover; the
    // disclosure column is not reserved, so a row with nothing to disclose is label + actions.
    const row = actions.parentElement!;
    expect(row.children).toHaveLength(2);
    expect(screen.queryByTestId("sidebar-agent-kebab-parent")).toBeNull();
    fireEvent.pointerEnter(row);
    expect(screen.getByTestId("sidebar-agent-kebab-parent")).toBeTruthy();
    fireEvent.pointerLeave(row);
    expect(screen.queryByTestId("sidebar-agent-kebab-parent")).toBeNull();
  });

  it("opens the agent's own menu on right click rather than the platform edit menu", () => {
    render(
      <SidebarAgentBranch
        shownIn="workspace"
        node={leafParent}
        discovery={new Map()}
        connectionStatus="online"
        selectedTarget={null}
        onOpen={vi.fn()}
      />,
    );
    const row = screen.getByTestId("sidebar-agent-frogg-parent");
    fireEvent.contextMenu(row, { clientX: 10, clientY: 10 });
    expect(screen.getByTestId("sidebar-agent-context-menu-copy-session-id-parent")).toBeTruthy();
    expect(screen.getByTestId("sidebar-agent-context-menu-archive-parent")).toBeTruthy();
  });

  it("words a top-level agent's actions as an agent and a subagent's as a subagent", () => {
    const renderRow = (node: SidebarAgentNode) =>
      render(
        <SidebarAgentBranch
          shownIn="workspace"
          node={node}
          discovery={new Map()}
          connectionStatus="online"
          selectedTarget={null}
          onOpen={vi.fn()}
        />,
      );
    renderRow(leafParent);
    fireEvent.contextMenu(screen.getByTestId("sidebar-agent-frogg-parent"), {
      clientX: 10,
      clientY: 10,
    });
    const archive = screen.getByTestId("sidebar-agent-context-menu-archive-parent");
    expect(archive.textContent).toContain("Archive agent");
    expect(archive.textContent).not.toContain("subagent");
    cleanup();

    renderRow({ ...leafParent, parentAgentId: "launcher" });
    fireEvent.contextMenu(screen.getByTestId("sidebar-agent-frogg-parent"), {
      clientX: 10,
      clientY: 10,
    });
    expect(screen.getByTestId("sidebar-agent-context-menu-archive-parent").textContent).toContain(
      "Archive subagent",
    );
  });

  it("opens the child's own runtime and has no per-parent disclosure", () => {
    const onOpen = vi.fn();
    render(
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={parent}
          discovery={new Map()}
          connectionStatus="online"
          selectedTarget={child.target}
          onOpen={onOpen}
        />
      </I18nextProvider>,
    );
    const childButton = screen.getByRole("button", { name: "Worker" });
    expect(childButton.getAttribute("aria-selected")).toBe("true");
    fireEvent.click(childButton);
    expect(onOpen).toHaveBeenCalledWith(child);
    expect(screen.queryByRole("button", { name: /Collapse|Expand/ })).toBeNull();
  });

  it("reveals a newly spawned child", () => {
    const onOpen = vi.fn();
    const renderBranch = (node: SidebarAgentNode) => (
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={node}
          discovery={new Map()}
          connectionStatus="online"
          selectedTarget={null}
          onOpen={onOpen}
        />
      </I18nextProvider>
    );
    const view = render(renderBranch({ ...parent, children: [] }));
    expect(screen.queryByRole("button", { name: "Worker" })).toBeNull();
    view.rerender(renderBranch(parent));
    expect(screen.getAllByRole("button", { name: "Worker" })).toHaveLength(1);
  });

  it("exposes discovery failure and retries without opening another session", () => {
    const retry = vi.fn();
    const onOpen = vi.fn();
    const discovery = new Map([[parent.key, { pending: false, failed: true, retry }]]);
    render(
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={parent}
          discovery={discovery}
          connectionStatus="online"
          selectedTarget={null}
          onOpen={onOpen}
        />
      </I18nextProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Could not load subagents · Retry" }));
    expect(retry).toHaveBeenCalledOnce();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("marks disconnected activity as saved and keeps the child accessible", () => {
    render(
      <I18nextProvider i18n={i18n}>
        <SidebarAgentBranch
          shownIn="workspace"
          node={parent}
          discovery={new Map()}
          connectionStatus="offline"
          selectedTarget={null}
          onOpen={vi.fn()}
        />
      </I18nextProvider>,
    );
    expect(screen.getAllByText("Offline · showing saved activity")).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Worker" })).toHaveLength(1);
  });
});

describe("workspace agent disclosure", () => {
  function workspaceTree(roots: SidebarAgentNode[], onWorkspacePress = vi.fn()) {
    const queryClient = new QueryClient();
    return (
      <ToastApiProvider api={toastApi}>
        <QueryClientProvider client={queryClient}>
          <I18nextProvider i18n={i18n}>
            <WorkspaceAgentTreeState roots={roots}>
              <Pressable
                accessibilityRole="button"
                accessibilityLabel="Workspace"
                onPress={onWorkspacePress}
              >
                <Text>Workspace</Text>
              </Pressable>
              <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
            </WorkspaceAgentTreeState>
          </I18nextProvider>
        </QueryClientProvider>
      </ToastApiProvider>
    );
  }

  it("shows only the selectable workspace for a single agent without children", () => {
    const open = vi.fn();
    render(workspaceTree([{ ...parent, children: [] }], open));
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(screen.queryByTestId("sidebar-agents-workspace")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Workspace" }));
    expect(open).toHaveBeenCalledOnce();
  });

  it("puts live children directly below a singleton workspace and drops them when they finish", () => {
    const view = render(workspaceTree([parent]));
    expect(screen.queryByTestId("sidebar-agent-frogg-parent")).toBeNull();
    expect(screen.getAllByRole("button", { name: "Worker" })).toHaveLength(1);
    view.rerender(workspaceTree([{ ...parent, children: [] }]));
    expect(screen.getAllByRole("button")).toHaveLength(1);
    expect(screen.queryByTestId("sidebar-agents-workspace")).toBeNull();
  });

  it("lists every root agent of a multi-agent workspace", () => {
    const second = {
      ...parent,
      key: "second",
      row: { ...parent.row, id: "second", title: "Second agent" },
      children: [],
    };
    render(workspaceTree([parent, second]));
    expect(screen.getAllByRole("button", { name: "Second agent" })).toHaveLength(1);
  });

  it.each(["pending", "failed"])(
    "does not invent a child disclosure when discovery is %s",
    (status) => {
      const node = leafParent;
      const discovery = new Map([
        [
          parent.key,
          {
            pending: status === "pending",
            failed: status === "failed",
            retry: vi.fn(),
          },
        ],
      ]);
      render(
        <I18nextProvider i18n={i18n}>
          <SidebarAgentBranch
            shownIn="workspace"
            node={node}
            discovery={discovery}
            connectionStatus="online"
            selectedTarget={null}
            onOpen={vi.fn()}
          />
        </I18nextProvider>,
      );
      expect(screen.getAllByRole("button")).toHaveLength(1);
    },
  );
});

const finished: SidebarAgentNode = {
  ...child,
  key: "host\0provider\0parent\0done",
  target: {
    kind: "provider_subagent",
    parentAgentId: "parent",
    subagentId: "done",
  },
  row: { ...child.row, id: "done", title: "Reviewer", status: "completed" },
  active: false,
} as SidebarAgentNode;
const mixedParent: SidebarAgentNode = {
  ...parent,
  children: [child, finished],
};
const mixedRoots = [mixedParent];
const finishedRoots = [{ ...parent, children: [finished] }];

describe("Show > Subagents", () => {
  afterEach(() => {
    useSidebarViewStore.setState({ subagentsDisplay: "active" });
  });

  function rows() {
    return {
      worker: screen.queryAllByRole("button", { name: "Worker" }).length,
      reviewer: screen.queryAllByRole("button", { name: "Reviewer" }).length,
    };
  }

  function renderBranch() {
    render(
      <SidebarAgentBranch
        shownIn="workspace"
        node={mixedParent}
        discovery={new Map()}
        connectionStatus="online"
        selectedTarget={null}
        onOpen={vi.fn()}
      />,
    );
  }

  it("lists only active children by default, with no toggle rows", () => {
    renderBranch();
    expect(rows()).toEqual({ worker: 1, reviewer: 0 });
    expect(screen.queryByRole("button", { name: /finished/i })).toBeNull();
  });

  it("lists finished children when the display preference is All", () => {
    useSidebarViewStore.setState({ subagentsDisplay: "all" });
    renderBranch();
    expect(rows()).toEqual({ worker: 1, reviewer: 1 });
  });

  it("lists no children, and no discovery status, when the display preference is None", () => {
    useSidebarViewStore.setState({ subagentsDisplay: "none" });
    render(
      <SidebarAgentBranch
        shownIn="workspace"
        node={mixedParent}
        discovery={new Map([[mixedParent.key, { pending: true, failed: false, retry: vi.fn() }]])}
        connectionStatus="online"
        selectedTarget={null}
        onOpen={vi.fn()}
      />,
    );
    expect(rows()).toEqual({ worker: 0, reviewer: 0 });
    expect(screen.queryByText(/Loading/)).toBeNull();
    cleanup();
    const { container } = render(
      <WorkspaceAgentTreeState roots={mixedRoots}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(container.textContent).toBe("");
  });

  it("says nothing about the connection under a workspace that lists no subagents", () => {
    // No provider, so the host reads as connecting: the line must still not appear with no rows.
    const { container } = render(
      <WorkspaceAgentTreeState roots={finishedRoots}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(container.textContent).toBe("");
  });

  it("applies the same filter to a singleton workspace's subagents", () => {
    render(
      <WorkspaceAgentTreeState roots={finishedRoots}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(rows()).toEqual({ worker: 0, reviewer: 0 });
    cleanup();
    useSidebarViewStore.setState({ subagentsDisplay: "all" });
    render(
      <WorkspaceAgentTreeState roots={mixedRoots}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(rows()).toEqual({ worker: 1, reviewer: 1 });
  });
});

describe("linked subagents", () => {
  afterEach(() => useLinkedHighlightStore.setState({ key: null }));

  // The demo agent lives in its own workspace and is also listed under its launcher here.
  const elsewhere = {
    ...child,
    key: "host\0agent\0demo",
    workspaceId: "other",
    target: { kind: "agent", agentId: "demo" },
    row: { ...parent.row, id: "demo", title: "Demo" },
  } as SidebarAgentNode;

  it("does not mark subagents that live in the workspace they are listed in", () => {
    render(
      <WorkspaceAgentTreeState roots={[parent]}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(screen.getAllByRole("button", { name: "Worker" })).toHaveLength(1);
    expect(screen.queryByTestId("sidebar-agent-linked-child")).toBeNull();
  });

  it("marks an agent listed away from its own workspace and lights its home row on hover", () => {
    render(
      <WorkspaceAgentTreeState roots={[{ ...parent, children: [elsewhere] }]}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
    expect(screen.getByTestId("sidebar-agent-linked-demo")).toBeTruthy();
    const row = screen.getByRole("button", { name: "Demo" }).parentElement!;
    fireEvent.pointerEnter(row);
    expect(useLinkedHighlightStore.getState().key).toBe("host\0agent\0demo");
    fireEvent.pointerLeave(row);
    expect(useLinkedHighlightStore.getState().key).toBeNull();
  });

  it("lists nothing under a linked row, and promotes nothing through it", () => {
    const grandchild = {
      ...child,
      key: "host\0agent\0grand",
      row: { ...child.row, id: "grand", title: "Grandchild" },
      workspaceId: "other",
    } as SidebarAgentNode;
    const linkedActive = { ...elsewhere, children: [grandchild] };
    const linkedIdle = { ...elsewhere, active: false, children: [grandchild] };
    for (const linked of [linkedActive, linkedIdle]) {
      render(
        <WorkspaceAgentTreeState roots={[{ ...parent, children: [linked] }]}>
          <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
        </WorkspaceAgentTreeState>,
      );
      expect(screen.queryByRole("button", { name: "Grandchild" })).toBeNull();
      expect(screen.queryByTestId("sidebar-agent-child-count-demo")).toBeNull();
      cleanup();
    }
  });
});

const pendingHistory = {
  connected: true,
  pending: true,
  failed: false,
  retry: vi.fn(),
};
const failedHistory = { ...pendingHistory, pending: false, failed: true };
const loadedHistory = { ...pendingHistory, pending: false };

describe("provider transcript attachment feedback", () => {
  it("shows pending, failure/retry, and loaded activity without an empty-success state", () => {
    const retry = pendingHistory.retry;
    const view = render(
      <I18nextProvider i18n={i18n}>
        <ProviderSubagentHistoryStatus history={pendingHistory} hasTimeline={false} />
      </I18nextProvider>,
    );
    expect(screen.getAllByText("Loading...")).toHaveLength(1);
    view.rerender(
      <I18nextProvider i18n={i18n}>
        <ProviderSubagentHistoryStatus history={failedHistory} hasTimeline={false} />
      </I18nextProvider>,
    );
    expect(screen.queryByText("Loading...")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Could not load activity · Retry" }));
    expect(retry).toHaveBeenCalledOnce();
    view.rerender(
      <I18nextProvider i18n={i18n}>
        <ProviderSubagentHistoryStatus history={loadedHistory} hasTimeline />
      </I18nextProvider>,
    );
    expect(view.container.textContent).toBe("");
  });
});

describe("agent groups", () => {
  afterEach(() => {
    useSidebarViewStore.setState({ subagentsDisplay: "active" });
  });

  function member(id: string, active: boolean): SidebarAgentNode {
    return {
      ...leafParent,
      key: `host\0agent\0${id}`,
      target: { kind: "agent", agentId: id },
      parentAgentId: "parent",
      group: "scaffold",
      active,
      row: {
        ...leafParent.row,
        id,
        title: `Member ${id}`,
        status: active ? "running" : "idle",
      },
    } as SidebarAgentNode;
  }

  function groupedParent(): SidebarAgentNode {
    return {
      ...parent,
      children: [member("a", true), member("b", false), member("c", false)],
    };
  }

  function renderGrouped() {
    render(
      <SidebarAgentBranch
        shownIn="workspace"
        node={groupedParent()}
        discovery={new Map()}
        connectionStatus="online"
        selectedTarget={null}
        onOpen={vi.fn()}
      />,
    );
  }

  it("collapses grouped siblings into one closed row that expands on press", () => {
    useSidebarViewStore.setState({ subagentsDisplay: "all" });
    renderGrouped();
    expect(screen.getByText("scaffold · 3 (1 running)")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Member a" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show agents in scaffold" }));
    expect(screen.getAllByRole("button", { name: /^Member / })).toHaveLength(3);
  });

  it("counts only active members under Active", () => {
    renderGrouped();
    expect(screen.getByText("scaffold · 1 running")).toBeTruthy();
  });
});

describe("subagents whose parent lives in another workspace", () => {
  afterEach(() => {
    useSidebarViewStore.setState({ subagentsDisplay: "active" });
  });

  function remoteChild(id: string, active: boolean): SidebarAgentNode {
    return {
      ...parent,
      key: `host\0agent\0${id}`,
      target: { kind: "agent", agentId: id },
      parentAgentId: "elsewhere",
      parentElsewhere: true,
      active,
      children: [],
      row: {
        ...parent.row,
        id,
        title: `Remote ${id}`,
        status: active ? "running" : "idle",
      },
    } as SidebarAgentNode;
  }
  const owner = { ...parent, children: [] } as SidebarAgentNode;

  function renderTree(roots: SidebarAgentNode[]) {
    return render(
      <WorkspaceAgentTreeState roots={roots}>
        <SidebarWorkspaceAgents serverId="host" workspaceId="workspace" />
      </WorkspaceAgentTreeState>,
    );
  }

  function remoteRows() {
    return screen.queryAllByRole("button", { name: /^Remote / }).length;
  }

  it("follows the filter instead of counting as another root", () => {
    renderTree([owner, remoteChild("a", true), remoteChild("b", false)]);
    expect(remoteRows()).toBe(1);
    expect(screen.queryByRole("button", { name: "Build the sidebar" })).toBeNull();
    cleanup();
    useSidebarViewStore.setState({ subagentsDisplay: "all" });
    renderTree([owner, remoteChild("a", true), remoteChild("b", false)]);
    expect(remoteRows()).toBe(2);
    cleanup();
    useSidebarViewStore.setState({ subagentsDisplay: "none" });
    const { container } = renderTree([owner, remoteChild("a", true)]);
    expect(container.textContent).toBe("");
  });
});
