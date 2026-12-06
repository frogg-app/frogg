import { describe, expect, it } from "vitest";
import type { SidebarWorkspaceEntry } from "@/hooks/use-sidebar-workspaces-list";
import { applySidebarOrderAnchors, type SidebarOrderAnchors } from "./sidebar-order-anchors";

function entry(
  statusBucket: SidebarWorkspaceEntry["statusBucket"],
  enteredAt: string,
  activityAt: string | null = null,
): SidebarWorkspaceEntry {
  return {
    workspaceKey: "s:w",
    statusBucket,
    statusEnteredAt: new Date(enteredAt),
    activityAt,
  } as SidebarWorkspaceEntry;
}

function run(anchors: SidebarOrderAnchors, value: SidebarWorkspaceEntry) {
  return applySidebarOrderAnchors(anchors, new Map([["s:w", value]])).get("s:w")!;
}

describe("applySidebarOrderAnchors", () => {
  it("keeps a reviewed row in place and in its group until the next turn", () => {
    const anchors: SidebarOrderAnchors = new Map();
    run(anchors, entry("attention", "2026-12-01T00:00:00Z"));
    const live = entry("done", "2026-12-06T00:00:00Z");
    const ordered = run(anchors, live);
    expect(ordered.statusBucket).toBe("attention");
    expect(ordered.statusEnteredAt?.toISOString()).toBe("2026-12-01T00:00:00.000Z");

    const turn = entry("running", "2026-12-06T01:00:00Z");
    expect(run(anchors, turn)).toBe(turn);
  });

  it("ignores activity bumps on an idle row", () => {
    const anchors: SidebarOrderAnchors = new Map();
    run(anchors, entry("done", "2026-12-01T00:00:00Z"));
    const ordered = run(anchors, entry("done", "2026-12-01T00:00:00Z", "2026-12-06T00:00:00Z"));
    expect(ordered.activityAt).toBeNull();
  });

  it("lets a finished turn settle to done at its turn-start position", () => {
    const anchors: SidebarOrderAnchors = new Map();
    run(anchors, entry("running", "2026-12-05T00:00:00Z"));
    const ordered = run(anchors, entry("done", "2026-12-05T02:00:00Z"));
    expect(ordered.statusBucket).toBe("done");
    expect(ordered.statusEnteredAt?.toISOString()).toBe("2026-12-05T00:00:00.000Z");
  });
});
