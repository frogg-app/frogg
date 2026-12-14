import { describe, expect, it } from "vitest";

import {
  ClientStateImportError,
  CLIENT_STATE_STORE_VERSIONS,
  isNewerBuild,
  nextClientStateBackup,
  planClientStateImport,
  type ClientStateExport,
  type ClientStateMap,
} from "./client-state-migration.js";

const SRC = "srv_SOURCE000001";
const DST = "srv_DESTIN000002";
const LAYOUT = "workspace-layout-state";
const DRAFTS = "frogg-drafts";
const LAYOUT_VERSION = CLIENT_STATE_STORE_VERSIONS[LAYOUT];
const DRAFTS_VERSION = CLIENT_STATE_STORE_VERSIONS[DRAFTS];
const OWN_BUILD = "1.6.10-beta.39";

const map: ClientStateMap = {
  format: 1,
  migrationId: "mig_1",
  from: { channel: "stable", serverId: SRC },
  to: { channel: "beta", serverId: DST },
  workspaceIds: ["wks_moved", "wks_checkout"],
  agentIds: ["agent-moved"],
  projectIds: { prj_old: "prj_new" },
  paths: [{ from: "/home/u/.acme/worktrees/h/x", to: "/home/u/.acme-beta/worktrees/h/x" }],
};

interface Tab {
  tabId: string;
  target: Record<string, unknown>;
}

function pane(id: string, tabs: Tab[], focusedTabId?: string) {
  return {
    kind: "pane",
    pane: {
      id,
      tabIds: tabs.map((tab) => tab.tabId),
      focusedTabId: focusedTabId ?? tabs[0]?.tabId ?? null,
      tabs: tabs.map((tab) => ({ ...tab, createdAt: 1 })),
    },
  };
}

function layout(tabs: Tab[], focusedTabId?: string) {
  return { root: pane("p1", tabs, focusedTabId), focusedPaneId: "p1" };
}

const movedTabs: Tab[] = [
  { tabId: "t-agent", target: { kind: "agent", agentId: "agent-moved" } },
  { tabId: "t-term", target: { kind: "terminal", terminalId: "term-1" } },
  { tabId: "t-draft", target: { kind: "draft", draftId: "draft-9" } },
  { tabId: "t-file", target: { kind: "file", path: "/home/u/.acme/worktrees/h/x/src/a.ts" } },
];
const browserTab: Tab = { tabId: "t-web", target: { kind: "browser", browserId: "b1" } };

function persisted(state: unknown, version: number): string {
  return JSON.stringify({ state, version });
}

function exportOf(
  entries: Record<string, string>,
  exportedBy = "1.6.10-acme.4",
): ClientStateExport {
  return {
    format: 1,
    channel: "stable",
    origin: "acme://app",
    prefix: "com.acme.app:",
    exportedBy,
    mode: "profile-copy",
    entries,
  };
}

const sourceLayout = persisted(
  {
    layoutByWorkspace: {
      [`${SRC}:wks_moved`]: layout([...movedTabs, browserTab], "t-file"),
      [`${SRC}:wks_stayed`]: layout([{ tabId: "s1", target: { kind: "agent", agentId: "other" } }]),
      [`${SRC}:wks_checkout`]: layout([
        { tabId: "c1", target: { kind: "file", path: "README.md" } },
      ]),
    },
    splitSizesByWorkspace: { [`${SRC}:wks_moved`]: { g1: [50, 50] } },
    explorerPaneIdByWorkspace: { [`${SRC}:wks_moved`]: "p1", [`${SRC}:wks_stayed`]: "p9" },
    explorerSidebarOpen: true,
  },
  LAYOUT_VERSION,
);

function plan(entries: Record<string, string>, destination: Record<string, string | null> = {}) {
  return planClientStateImport({
    exported: exportOf(entries),
    map,
    ownChannel: "beta",
    ownBuild: OWN_BUILD,
    destination,
  });
}

function parse(value: string | undefined) {
  return JSON.parse(value ?? "null");
}

describe("layouts", () => {
  it("carries moved workspaces under the destination server, without browser tabs", () => {
    const result = plan({ [LAYOUT]: sourceLayout });
    expect(result.applied).toEqual([LAYOUT]);
    expect(result.workspaces).toBe(2);
    expect(result.dropped.browserTabs).toBe(1);
    const written = parse(result.writes[LAYOUT]);
    expect(written.version).toBe(LAYOUT_VERSION);
    expect(Object.keys(written.state.layoutByWorkspace).sort()).toEqual([
      `${DST}:wks_checkout`,
      `${DST}:wks_moved`,
    ]);
    // Order, focus and terminal tabs come as they are; the app closes dead terminals itself.
    const moved = written.state.layoutByWorkspace[`${DST}:wks_moved`];
    expect(moved.root.pane.tabIds).toEqual(["t-agent", "t-term", "t-draft", "t-file"]);
    expect(moved.root.pane.focusedTabId).toBe("t-file");
    expect(moved.root.pane.tabs[3].target.path).toBe("/home/u/.acme-beta/worktrees/h/x/src/a.ts");
    // A checkout workspace (no moved directory) keeps its layout, keyed by id, not by path.
    expect(written.state.layoutByWorkspace[`${DST}:wks_checkout`]).toEqual(
      layout([{ tabId: "c1", target: { kind: "file", path: "README.md" } }]),
    );
    expect(written.state.explorerPaneIdByWorkspace).toEqual({ [`${DST}:wks_moved`]: "p1" });
    // App-wide values are not taken from the source.
    expect(written.state.explorerSidebarOpen).toBeUndefined();
    expect(result.previous).toEqual({ [LAYOUT]: null });
  });

  it("replaces a placeholder layout and its pane entries, keeping everything else", () => {
    const destination = persisted(
      {
        layoutByWorkspace: {
          [`${DST}:wks_moved`]: {
            root: pane("pd", [{ tabId: "d0", target: { kind: "draft", draftId: "seeded" } }]),
            focusedPaneId: "pd",
          },
          [`${DST}:wks_beta`]: layout([{ tabId: "b1", target: { kind: "agent", agentId: "b" } }]),
        },
        explorerPaneIdByWorkspace: { [`${DST}:wks_moved`]: "pd-explorer" },
        explorerSidebarOpen: false,
      },
      LAYOUT_VERSION,
    );
    const result = plan({ [LAYOUT]: sourceLayout }, { [LAYOUT]: destination });
    const state = parse(result.writes[LAYOUT]).state;
    expect(state.layoutByWorkspace[`${DST}:wks_moved`].root.pane.tabIds).toEqual([
      "t-agent",
      "t-term",
      "t-draft",
      "t-file",
    ]);
    expect(state.layoutByWorkspace[`${DST}:wks_beta`]).toBeDefined();
    expect(state.explorerPaneIdByWorkspace[`${DST}:wks_moved`]).toBe("p1");
    expect(state.explorerSidebarOpen).toBe(false);
    expect(result.previous[LAYOUT]).toBe(destination);
  });

  it("keeps a destination whose only tab is a draft with text, and appends to it", () => {
    const own = layout([{ tabId: "typed", target: { kind: "draft", draftId: "mine" } }]);
    const result = plan(
      { [LAYOUT]: sourceLayout },
      {
        [LAYOUT]: persisted({ layoutByWorkspace: { [`${DST}:wks_moved`]: own } }, LAYOUT_VERSION),
        [DRAFTS]: persisted(
          { drafts: { [`draft:${DST}:mine`]: { input: { text: "half a thought" } } } },
          DRAFTS_VERSION,
        ),
      },
    );
    const merged = parse(result.writes[LAYOUT]).state.layoutByWorkspace[`${DST}:wks_moved`];
    expect(merged.root.pane.tabIds[0]).toBe("typed");
    expect(merged.root.pane.focusedTabId).toBe("typed");
    expect(merged.root.pane.tabIds).toContain("t-agent");
  });

  it("appends missing tabs to a destination with tabs, keeping its focus and pane entries", () => {
    const own = layout([
      { tabId: "mine", target: { kind: "agent", agentId: "beta-agent" } },
      { tabId: "dup", target: { kind: "agent", agentId: "agent-moved" } },
    ]);
    const drafts = persisted(
      { drafts: { [`draft:${SRC}:draft-9`]: { text: "tab draft" } } },
      DRAFTS_VERSION,
    );
    const result = plan(
      { [LAYOUT]: sourceLayout, [DRAFTS]: drafts },
      {
        [LAYOUT]: persisted({ layoutByWorkspace: { [`${DST}:wks_moved`]: own } }, LAYOUT_VERSION),
      },
    );
    const state = parse(result.writes[LAYOUT]).state;
    const merged = state.layoutByWorkspace[`${DST}:wks_moved`];
    expect(merged.root.pane.tabIds).toEqual(["mine", "dup", "t-term", "t-draft", "t-file"]);
    expect(merged.root.pane.focusedTabId).toBe("mine");
    expect(state.explorerPaneIdByWorkspace).toBeUndefined();
    // The appended draft tab brings its draft, so it does not open empty.
    expect(Object.keys(parse(result.writes[DRAFTS]).state.drafts)).toEqual([
      `draft:${DST}:draft-9`,
    ]);
  });

  it("does not write a layout that would break the persisted structure", () => {
    const broken = persisted(
      {
        layoutByWorkspace: {
          [`${SRC}:wks_moved`]: {
            root: {
              kind: "pane",
              pane: { id: "p", tabIds: ["gone"], focusedTabId: "gone", tabs: [] },
            },
            focusedPaneId: "p",
          },
        },
      },
      LAYOUT_VERSION,
    );
    const result = plan({ [LAYOUT]: broken });
    expect(result.writes).toEqual({});
    expect(result.skipped[0]?.key).toBe(LAYOUT);
  });
});

describe("drafts", () => {
  const sourceDrafts = persisted(
    {
      drafts: {
        [`agent:${SRC}:agent-moved`]: {
          input: {
            text: "unsent ✓",
            cwd: "/home/u/.acme/worktrees/h/x",
            attachments: [{ kind: "image", metadata: { id: "a" } }],
          },
          lifecycle: "active",
        },
        [`agent:${SRC}:agent-stayed`]: { input: { text: "stays" } },
        [`agent:${SRC}:agent-only-image`]: { images: [{ uri: "x" }] },
        [`draft:${SRC}:draft-9`]: { text: "tab draft" },
        [`draft:${SRC}:draft-unopened`]: { text: "no tab carried it" },
        [`new-workspace:draft:project:${SRC.length}:${SRC}:prj_old`]: { text: "new workspace" },
        "new-workspace:abc": { text: "no server id" },
      },
      createModalDraft: { text: "modal" },
    },
    DRAFTS_VERSION,
  );

  it("carries the moved drafts by entry, rewritten, without attachments", () => {
    const result = plan(
      { [LAYOUT]: sourceLayout, [DRAFTS]: sourceDrafts },
      {
        [DRAFTS]: persisted(
          {
            drafts: {
              [`agent:${DST}:agent-moved`]: { input: { text: "beta's own" } },
              [`draft:${DST}:own`]: { text: "beta's own draft" },
            },
          },
          DRAFTS_VERSION,
        ),
      },
    );
    const state = parse(result.writes[DRAFTS]).state;
    expect(Object.keys(state.drafts).sort()).toEqual(
      [
        `agent:${DST}:agent-moved`,
        `draft:${DST}:draft-9`,
        `draft:${DST}:own`,
        `new-workspace:draft:project:${DST.length}:${DST}:prj_new`,
      ].sort(),
    );
    // The destination's own record wins whole: nothing of the source's is mixed into it.
    expect(state.drafts[`agent:${DST}:agent-moved`]).toEqual({ input: { text: "beta's own" } });
    expect(state.createModalDraft).toBeUndefined();
  });

  it("strips attachments, rewrites paths, and drops a draft that held only attachments", () => {
    const result = plan({ [LAYOUT]: sourceLayout, [DRAFTS]: sourceDrafts });
    const state = parse(result.writes[DRAFTS]).state;
    expect(state.drafts[`agent:${DST}:agent-moved`]).toEqual({
      input: { text: "unsent ✓", cwd: "/home/u/.acme-beta/worktrees/h/x", attachments: [] },
      lifecycle: "active",
    });
    expect(result.dropped.draftAttachments).toBe(1);
  });
});

describe("versions", () => {
  it("skips a store the source stores at another version than this build writes", () => {
    const older = plan({ [LAYOUT]: persisted({ layoutByWorkspace: {} }, LAYOUT_VERSION - 1) });
    const newer = plan({ [LAYOUT]: persisted({ layoutByWorkspace: {} }, LAYOUT_VERSION + 1) });
    expect(older.writes).toEqual({});
    expect(newer.writes).toEqual({});
    expect(older.skipped[0]?.reason).toMatch(/stores version/);
    expect(newer.skipped[0]?.reason).toMatch(/stores version/);
  });

  it("skips a store this app holds at another version than its build writes", () => {
    const result = plan(
      { [LAYOUT]: sourceLayout },
      { [LAYOUT]: persisted({ layoutByWorkspace: {} }, LAYOUT_VERSION - 1) },
    );
    expect(result.writes).toEqual({});
    expect(result.skipped[0]?.reason).toMatch(/this app's stored version/);
  });

  it("carries nothing exported by a later release, and allows another stream of the same", () => {
    const later = planClientStateImport({
      exported: exportOf({ [LAYOUT]: sourceLayout }, "1.7.0-acme.1"),
      map,
      ownChannel: "beta",
      ownBuild: OWN_BUILD,
      destination: {},
    });
    expect(later.writes).toEqual({});
    expect(later.skipped.map((entry) => entry.key)).toEqual([LAYOUT]);
    expect(isNewerBuild("1.6.10-acme.4", "1.6.10-beta.39")).toBe(false);
    expect(isNewerBuild("1.6.11-beta.1", "1.6.10-acme.9")).toBe(true);
    expect(isNewerBuild("dev", "1.6.10")).toBe(false);
  });
});

describe("the import as a whole", () => {
  it("changes nothing when run again", () => {
    const entries = { [LAYOUT]: sourceLayout };
    const first = plan(entries);
    const second = plan(entries, first.writes);
    expect(second.writes).toEqual({});
    expect(second.applied).toEqual([]);
  });

  it("skips an unreadable value of its own and never carries other keys", () => {
    const result = plan(
      {
        [LAYOUT]: sourceLayout,
        "@frogg:client-id-v1": "cid_x",
        "panel-state": persisted({ sidebarWidth: 1 }, 16),
      },
      { [LAYOUT]: "{broken" },
    );
    expect(result.writes).toEqual({});
    expect(result.skipped.map((entry) => entry.key)).toEqual([LAYOUT]);
  });

  it("refuses an export of its own channel or a map for the other direction", () => {
    expect(() =>
      planClientStateImport({
        exported: { ...exportOf({}), channel: "beta" },
        map,
        ownChannel: "beta",
        ownBuild: OWN_BUILD,
        destination: {},
      }),
    ).toThrow(ClientStateImportError);
    expect(() =>
      planClientStateImport({
        exported: exportOf({}),
        map,
        ownChannel: "stable",
        ownBuild: OWN_BUILD,
        destination: {},
      }),
    ).toThrow(ClientStateImportError);
  });
});

describe("nextClientStateBackup", () => {
  it("starts a backup, keeps the first value of each key, and adds keys a later run writes", () => {
    const first = nextClientStateBackup(null, { [LAYOUT]: "old" }, "t1") as string;
    expect(JSON.parse(first)).toEqual({ createdAt: "t1", entries: { [LAYOUT]: "old" } });
    expect(nextClientStateBackup(first, { [LAYOUT]: "newer" }, "t2")).toBeNull();
    const second = nextClientStateBackup(first, { [DRAFTS]: null }, "t2") as string;
    expect(JSON.parse(second)).toEqual({
      createdAt: "t1",
      entries: { [LAYOUT]: "old", [DRAFTS]: null },
    });
  });
});
