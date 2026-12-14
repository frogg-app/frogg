// @vitest-environment jsdom

import { act, renderHook, waitFor } from "@testing-library/react";
import { createRef } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { StreamItem } from "@/types/stream";
import type { StreamViewportHandle } from "./strategy";
import { findLoadedTimelineItem, useTimelineJump } from "./use-timeline-jump";

const runtime = vi.hoisted(() => ({ fetchAgentTimeline: vi.fn() }));

vi.mock("@/runtime/host-runtime", () => ({
  getHostRuntimeStore: () => ({ fetchAgentTimeline: runtime.fetchAgentTimeline }),
}));

const item = (id: string, seq: number) =>
  ({ id, timelineCursor: { epoch: "epoch-1", seq } }) as unknown as StreamItem;

const target = { epoch: "epoch-1", seqStart: 10, seqEnd: 12 };

function renderJump(loadedItems: StreamItem[]) {
  const onJumpError = vi.fn();
  const onTargetMissing = vi.fn();
  const viewportRef = createRef<StreamViewportHandle>() as { current: StreamViewportHandle };
  viewportRef.current = {
    scrollToBottom: vi.fn(),
    prepareForViewportChange: vi.fn(),
    scrollToMessage: vi.fn(),
  };
  const { result } = renderHook(() =>
    useTimelineJump({
      agentId: "agent-1",
      serverId: "server-1",
      timelineEpoch: "epoch-1",
      loadedItems,
      viewportRef,
      onJumpError,
      onTargetMissing,
    }),
  );
  return { jump: result.current, onJumpError, onTargetMissing, viewportRef };
}

describe("useTimelineJump", () => {
  beforeEach(() => {
    runtime.fetchAgentTimeline.mockReset();
  });

  it("matches a merged reply by any seq inside its range", () => {
    expect(findLoadedTimelineItem([item("a", 9), item("b", 12)], target)?.id).toBe("b");
    expect(findLoadedTimelineItem([item("a", 9), item("c", 13)], target)).toBeUndefined();
  });

  it("scrolls straight to a loaded row", () => {
    const { jump, viewportRef } = renderJump([item("b", 11)]);
    act(() => jump(target));
    expect(viewportRef.current.scrollToMessage).toHaveBeenCalledWith("b");
    expect(runtime.fetchAgentTimeline).not.toHaveBeenCalled();
  });

  it("reports a row the loaded window still lacks", async () => {
    runtime.fetchAgentTimeline.mockResolvedValue(undefined);
    const { jump, onJumpError, onTargetMissing } = renderJump([item("a", 1)]);
    act(() => jump(target));
    await waitFor(() => expect(onTargetMissing).toHaveBeenCalledWith(target));
    expect(onJumpError).not.toHaveBeenCalled();
  });

  it("reports a failed fetch once, not also as a missing row", async () => {
    runtime.fetchAgentTimeline.mockRejectedValue(new Error("offline"));
    const { jump, onJumpError, onTargetMissing } = renderJump([item("a", 1)]);
    await act(async () => jump(target));
    await waitFor(() => expect(onJumpError).toHaveBeenCalledTimes(1));
    await new Promise((resolve) => setTimeout(resolve, 10));
    expect(onTargetMissing).not.toHaveBeenCalled();
  });
});
