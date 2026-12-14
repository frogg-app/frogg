/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { createInstance } from "i18next";
import { Text } from "react-native";
import { toSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import { en } from "@/localisation/resources/en";
import type { Agent, WorkspaceDescriptor } from "@/stores/session-store";
import { buildSessionLinkIndex, type SessionLinkTarget } from "./index";
import { useSessionLinkHighlightStore } from "./highlight-store";
import { SessionLinkedText } from "./session-linked-text";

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

// The hover card's fade runs a DOM observer that outlives jsdom.
vi.mock("react-native-reanimated", () => ({
  default: { View: "div" },
  FadeIn: { duration: () => undefined },
  FadeOut: { duration: () => undefined },
}));

const AGENT_ID = "3f2a9c1e-4b5d-4e6f-8a7b-9c0d1e2f3a4b";
const index = buildSessionLinkIndex({
  hosts: [
    {
      serverId: "srv",
      workspaces: new Map([
        [
          "ws-1",
          {
            id: "ws-1",
            name: "feature-x",
            projectDisplayName: "frogg",
            status: "done",
          } as unknown as WorkspaceDescriptor,
        ],
      ]),
      agents: new Map([
        [
          AGENT_ID,
          {
            id: AGENT_ID,
            workspaceId: "ws-1",
            title: "Fix it",
            status: "idle",
            pendingPermissions: [],
          } as unknown as Agent,
        ],
      ]),
    },
  ],
});

const openTarget = vi.fn();
vi.mock("./use-session-link-index", () => ({ useSessionLinkIndex: () => index }));
const ARCHIVED_WORKSPACE_ID = toWorkspaceShortId("ws-archived");
const archivedTarget: SessionLinkTarget = {
  kind: "workspace",
  serverId: "srv",
  workspaceId: "ws-archived",
  nodeKey: null,
  sessionId: ARCHIVED_WORKSPACE_ID,
  title: "Old work",
  projectName: "frogg",
  branch: "feat/old",
  status: "done",
  archived: true,
};
const lookUp = vi.fn((ids: readonly string[]) =>
  ids.includes(ARCHIVED_WORKSPACE_ID)
    ? new Map([[ARCHIVED_WORKSPACE_ID, archivedTarget]])
    : new Map<string, SessionLinkTarget>(),
);
vi.mock("./use-session-reference-lookup", () => ({
  useSessionReferenceLookup: (ids: readonly string[]) => lookUp(ids),
}));
vi.mock("./open", () => ({ useOpenSessionLinkTarget: () => openTarget }));

function renderText(text: string) {
  const i18n = createInstance();
  void i18n.init({ lng: "en", resources: { en: { translation: en } } });
  return render(
    <I18nextProvider i18n={i18n}>
      <Text>
        <SessionLinkedText text={text} />
      </Text>
    </I18nextProvider>,
  );
}

describe("SessionLinkedText", () => {
  afterEach(() => {
    cleanup();
    openTarget.mockReset();
    useSessionLinkHighlightStore.setState({ hover: null, composer: null });
  });

  const agentSessionId = toSessionId(AGENT_ID);

  it("links a known session ID written in the wrong case, and opens it on click", () => {
    renderText(`look at ${agentSessionId.toLowerCase()} please`);
    const link = screen.getByTestId(`session-link-${agentSessionId}`);
    expect(link.textContent).toBe(agentSessionId.toLowerCase());
    fireEvent.click(link);
    expect(openTarget).toHaveBeenCalledWith(expect.objectContaining({ agentId: AGENT_ID }));
  });

  it("highlights the sidebar row while hovered", () => {
    renderText(`ws ${toWorkspaceShortId("ws-1")}`);
    const link = screen.getByTestId(`session-link-${toWorkspaceShortId("ws-1")}`);
    fireEvent.mouseEnter(link);
    expect(useSessionLinkHighlightStore.getState().hover).toEqual({
      serverId: "srv",
      workspaceId: "ws-1",
      nodeKey: null,
    });
    fireEvent.mouseLeave(link);
    expect(useSessionLinkHighlightStore.getState().hover).toBeNull();
  });

  it("leaves unknown IDs and near-misses as plain text", () => {
    const text = `s_ZZZZZZZZ x${agentSessionId} deadbeef`;
    const { container } = renderText(text);
    expect(container.textContent).toBe(text);
    expect(screen.queryAllByTestId(/^session-link-/)).toHaveLength(0);
  });

  it("links an archived reference the hosts found, shows it archived and opens it", async () => {
    renderText(`old ${ARCHIVED_WORKSPACE_ID.toLowerCase()} and ${agentSessionId}`);
    // Only the ID the store does not hold is looked up.
    expect(lookUp).toHaveBeenLastCalledWith([ARCHIVED_WORKSPACE_ID]);
    const link = screen.getByTestId(`session-link-${ARCHIVED_WORKSPACE_ID}`);
    fireEvent.mouseEnter(link);
    expect(await screen.findByText("Archived")).toBeTruthy();
    fireEvent.click(link);
    expect(openTarget).toHaveBeenCalledWith(archivedTarget);
  });
});
