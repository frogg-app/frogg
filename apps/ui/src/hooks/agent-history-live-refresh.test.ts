import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import { agentHistoryQueryKey } from "./agent-history-query-key";
import { archiveStateChanged, createAgentHistoryLiveRefresh } from "./agent-history-live-refresh";

describe("createAgentHistoryLiveRefresh", () => {
  it("refreshes each host's History once per tick, however many changes arrived", () => {
    const queryClient = new QueryClient();
    const historyKey = [...agentHistoryQueryKey("host"), "", null];
    queryClient.setQueryData(historyKey, { pages: [] });
    const invalidated: unknown[] = [];
    const invalidateQueries = queryClient.invalidateQueries.bind(queryClient);
    const counting: Pick<QueryClient, "invalidateQueries"> = {
      invalidateQueries: (filters, options) => {
        invalidated.push(filters?.queryKey);
        return invalidateQueries(filters, options);
      },
    };
    let run: (() => void) | null = null;
    const refresh = createAgentHistoryLiveRefresh(counting, (next) => {
      run = next;
    });

    refresh.historyChanged("host");
    refresh.historyChanged("host");
    refresh.workspaceChanged("host", "ws-1");
    expect(invalidated).toEqual([]);
    run!();

    expect(invalidated).toEqual([
      ["agentHistory", "host"],
      ["allAgentHistory"],
      ["workspaceRecovery", "host", "ws-1"],
    ]);
    expect(queryClient.getQueryState(historyKey)?.isInvalidated).toBe(true);
  });
});

describe("archiveStateChanged", () => {
  const archived = { archivedAt: new Date("2026-11-01T00:00:00.000Z") };
  const active = { archivedAt: null };

  it("is true for archive, unarchive, appearing and disappearing", () => {
    expect(archiveStateChanged(active, archived)).toBe(true);
    expect(archiveStateChanged(archived, active)).toBe(true);
    expect(archiveStateChanged(undefined, active)).toBe(true);
    expect(archiveStateChanged(archived, undefined)).toBe(true);
  });

  it("is false when nothing about the archive changed", () => {
    expect(archiveStateChanged(active, { archivedAt: undefined })).toBe(false);
    expect(
      archiveStateChanged(archived, { archivedAt: new Date("2026-11-01T00:00:00.000Z") }),
    ).toBe(false);
    expect(archiveStateChanged(undefined, undefined)).toBe(false);
  });
});
