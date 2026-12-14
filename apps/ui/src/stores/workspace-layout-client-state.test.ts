import { describe, expect, it, vi } from "vitest";

vi.mock("@react-native-async-storage/async-storage", () => {
  const storage = new Map<string, string>();
  return {
    default: {
      getItem: vi.fn(async (key: string) => storage.get(key) ?? null),
      setItem: vi.fn(async (key: string, value: string) => {
        storage.set(key, value);
      }),
      removeItem: vi.fn(async (key: string) => {
        storage.delete(key);
      }),
    },
  };
});

import AsyncStorage from "@react-native-async-storage/async-storage";
import { planClientStateImport } from "@frogg/protocol/client-state-migration";
import {
  collectAllTabs,
  createWorkspaceLayoutStore,
  findPaneContainingTab,
} from "./workspace-layout-store";

// The import runs in the desktop main process, away from these stores. This proves what it
// writes is a layout the real store reads back, with the tabs, order and focus it was given.

const KEY = "workspace-layout-state";
const SOURCE = "srv_SOURCE000001";
const DESTINATION = "srv_DESTIN000002";

async function settle(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

describe("client state import into the workspace layout store", () => {
  it("restores the source's tabs, order and focused tab under the destination server", async () => {
    const source = createWorkspaceLayoutStore();
    const sourceKey = `${SOURCE}:wks_moved`;
    const agentTab = source.getState().openTab({
      workspaceKey: sourceKey,
      target: { kind: "agent", agentId: "agent-moved" },
      intent: "new",
    });
    source.getState().openTab({
      workspaceKey: sourceKey,
      target: { kind: "terminal", terminalId: "term-1" },
      intent: "new",
    });
    source.getState().openTab({
      workspaceKey: sourceKey,
      target: { kind: "file", path: "src/a.ts" },
      intent: "new",
    });
    source.getState().focusTab(sourceKey, agentTab as string);
    await settle();
    const exported = (await AsyncStorage.getItem(KEY)) as string;
    const sourceTabs = collectAllTabs(source.getState().layoutByWorkspace[sourceKey].root);

    // The destination has opened the moved workspace once: an empty, default layout.
    await AsyncStorage.removeItem(KEY);
    const destination = createWorkspaceLayoutStore();
    destination.getState().showExplorerSidebar(`${DESTINATION}:wks_moved`);
    destination.getState().openTab({
      workspaceKey: `${DESTINATION}:wks_beta`,
      target: { kind: "agent", agentId: "beta-agent" },
      intent: "new",
    });
    await settle();
    const current = await AsyncStorage.getItem(KEY);

    const plan = planClientStateImport({
      exported: {
        format: 1,
        channel: "stable",
        origin: "acme://app",
        prefix: "",
        exportedBy: "test",
        mode: "profile-copy",
        entries: { [KEY]: exported },
      },
      map: {
        format: 1,
        migrationId: "mig_test",
        from: { channel: "stable", serverId: SOURCE },
        to: { channel: "beta", serverId: DESTINATION },
        workspaceIds: ["wks_moved"],
        agentIds: ["agent-moved"],
        projectIds: {},
        paths: [],
      },
      ownChannel: "beta",
      ownBuild: "1.6.10-beta.39",
      destination: { [KEY]: current },
    });
    expect(plan.applied).toEqual([KEY]);
    expect(plan.workspaces).toBe(1);

    await AsyncStorage.setItem(KEY, plan.writes[KEY] as string);
    const restored = createWorkspaceLayoutStore();
    await restored.persist.rehydrate();
    const state = restored.getState();
    const layout = state.layoutByWorkspace[`${DESTINATION}:wks_moved`];
    expect(layout).toBeDefined();
    const contentTabs = collectAllTabs(layout.root).filter((tab) => tab.target.kind !== "new_tab");
    expect(contentTabs.map((tab) => tab.target)).toEqual(
      sourceTabs.filter((tab) => tab.target.kind !== "new_tab").map((tab) => tab.target),
    );
    const sourceFocus = findPaneContainingTab(
      source.getState().layoutByWorkspace[sourceKey].root,
      agentTab as string,
    );
    const restoredFocus = findPaneContainingTab(layout.root, agentTab as string);
    expect(restoredFocus?.focusedTabId).toBe(sourceFocus?.focusedTabId);
    expect(restoredFocus?.tabIds).toEqual(sourceFocus?.tabIds);
    expect(state.layoutByWorkspace[`${DESTINATION}:wks_beta`]).toBeDefined();
    expect(state.layoutByWorkspace[`${SOURCE}:wks_moved`]).toBeUndefined();
  });
});
