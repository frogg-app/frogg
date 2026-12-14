// @vitest-environment jsdom

import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useTranscriptFind } from "./use-transcript-find";

const runtime = vi.hoisted(() => ({
  connected: true,
  searchAgentTimeline: vi.fn(),
  on: vi.fn(() => () => undefined),
}));

vi.mock("@/runtime/host-runtime", () => ({
  getHostRuntimeStore: () => ({
    getClient: () => (runtime.connected ? runtime : null),
  }),
}));

const matches = [
  { seqStart: 2, seqEnd: 2, occurrences: 1 },
  { seqStart: 5, seqEnd: 7, occurrences: 2 },
  { seqStart: 9, seqEnd: 9, occurrences: 1 },
];

function renderFind(jumpTo = vi.fn()) {
  const rendered = renderHook(() =>
    useTranscriptFind({
      agentId: "agent-1",
      serverId: "server-1",
      enabled: true,
      loadedItems: [],
      jumpTo,
    }),
  );
  return { ...rendered, jumpTo };
}

describe("useTranscriptFind", () => {
  beforeEach(() => {
    runtime.connected = true;
    runtime.searchAgentTimeline.mockReset();
    runtime.on.mockClear();
  });

  it("lands on the newest match and walks older and newer with wraparound", async () => {
    runtime.searchAgentTimeline.mockResolvedValue({ epoch: "epoch-1", matches });
    const { result, jumpTo } = renderFind();

    act(() => {
      result.current.open();
      result.current.setQuery("parser");
    });
    await waitFor(() => expect(result.current.status).toEqual({ kind: "ready" }));

    expect(runtime.searchAgentTimeline).toHaveBeenCalledWith("agent-1", "parser");
    expect(result.current.matchCount).toBe(3);
    expect(result.current.matchIndex).toBe(2);
    expect(jumpTo).toHaveBeenLastCalledWith({ epoch: "epoch-1", seqStart: 9, seqEnd: 9 });

    act(() => result.current.step(-1));
    expect(result.current.matchIndex).toBe(1);
    expect(jumpTo).toHaveBeenLastCalledWith({ epoch: "epoch-1", seqStart: 5, seqEnd: 7 });

    act(() => result.current.step(1));
    act(() => result.current.step(1));
    expect(result.current.matchIndex).toBe(0);
  });

  it("reports a failed search instead of showing no matches", async () => {
    runtime.searchAgentTimeline.mockRejectedValue(new Error("Agent not found"));
    const { result, jumpTo } = renderFind();

    act(() => {
      result.current.open();
      result.current.setQuery("parser");
    });
    await waitFor(() =>
      expect(result.current.status).toEqual({ kind: "error", message: "Agent not found" }),
    );
    expect(result.current.matchCount).toBe(0);
    expect(jumpTo).not.toHaveBeenCalled();
  });

  it("says the host is offline when there is no client to ask", async () => {
    runtime.connected = false;
    const { result } = renderFind();

    act(() => {
      result.current.open();
      result.current.setQuery("parser");
    });
    await waitFor(() => expect(result.current.status).toEqual({ kind: "disconnected" }));
  });

  it("does not search a blank query or while closed", async () => {
    const { result } = renderFind();

    act(() => result.current.setQuery("parser"));
    act(() => {
      result.current.open();
      result.current.setQuery("   ");
    });
    await new Promise((resolve) => setTimeout(resolve, 300));

    expect(runtime.searchAgentTimeline).not.toHaveBeenCalled();
    expect(result.current.status).toEqual({ kind: "idle" });
  });
});
