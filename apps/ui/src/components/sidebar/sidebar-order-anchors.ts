import type { SidebarWorkspaceEntry } from "@/hooks/use-sidebar-workspaces-list";

/**
 * The status and timestamps the sidebar orders a workspace by, held still between turns.
 *
 * Opening a workspace has side effects the daemon reports back: clearing "ready to review" drops
 * it to done, and resuming an expired session touches its activity time. Ordering on the live
 * values made rows jump on click. A row's anchor only moves when it enters a non-done status
 * (a turn starts, it asks for input, it fails, it finishes with something to review); settling
 * back to done keeps the position and the status group it had.
 */
export type SidebarOrderAnchors = Map<string, SidebarWorkspaceEntry>;

export function applySidebarOrderAnchors(
  anchors: SidebarOrderAnchors,
  entries: ReadonlyMap<string, SidebarWorkspaceEntry>,
): ReadonlyMap<string, SidebarWorkspaceEntry> {
  const result = new Map<string, SidebarWorkspaceEntry>();
  for (const [key, entry] of entries) {
    const anchor = anchors.get(key);
    if (!anchor || entry.statusBucket !== "done") {
      anchors.set(key, entry);
      result.set(key, entry);
      continue;
    }
    // Settled to done since the anchor: keep the anchored position. A row that was ready to
    // review also stays in that group until its next turn; other statuses resolve to done.
    const statusBucket = anchor.statusBucket === "attention" ? "attention" : "done";
    if (
      statusBucket === entry.statusBucket &&
      anchor.statusEnteredAt?.getTime() === entry.statusEnteredAt?.getTime() &&
      anchor.activityAt === entry.activityAt
    ) {
      result.set(key, entry);
      continue;
    }
    result.set(key, {
      ...entry,
      statusBucket,
      statusEnteredAt: anchor.statusEnteredAt,
      activityAt: anchor.activityAt,
    });
  }
  for (const key of anchors.keys()) {
    if (!entries.has(key)) anchors.delete(key);
  }
  return result;
}
