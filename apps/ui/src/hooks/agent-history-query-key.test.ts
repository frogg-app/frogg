import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it } from "vitest";
import {
  agentHistoryQueryKey,
  allAgentHistoryQueryKey,
  invalidateAgentHistory,
} from "./agent-history-query-key";

describe("invalidateAgentHistory", () => {
  it("marks every History list for the host stale, whatever its search or filter", async () => {
    const queryClient = new QueryClient();
    const keys = [
      [...agentHistoryQueryKey("host"), "", null],
      [...agentHistoryQueryKey("host"), "", '{"projectKey":"p","includeArchived":true}'],
      [...allAgentHistoryQueryKey(["host", "other"]), "login", null],
    ];
    const otherHost = [...agentHistoryQueryKey("other"), "", null];
    for (const key of [...keys, otherHost]) queryClient.setQueryData(key, { pages: [] });

    await invalidateAgentHistory(queryClient, "host");

    for (const key of keys) expect(queryClient.getQueryState(key)?.isInvalidated).toBe(true);
    expect(queryClient.getQueryState(otherHost)?.isInvalidated).toBe(false);
  });
});
