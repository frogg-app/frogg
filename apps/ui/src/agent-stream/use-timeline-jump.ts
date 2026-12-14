import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { planTimelinePromptJump } from "@/timeline/timeline-sync-plan";
import type { StreamItem } from "@/types/stream";
import type { StreamViewportHandle } from "./strategy";

/**
 * A row in the daemon's timeline. A projected entry spans a seq range (merged
 * assistant chunks); the app keys the item it renders by one seq inside it.
 */
export interface TimelineJumpTarget {
  epoch: string;
  seqStart: number;
  seqEnd: number;
}

interface PendingJump {
  requestId: number;
  target: TimelineJumpTarget;
  fetchSettled: boolean;
  fetchFailed: boolean;
  hasScrolled: boolean;
}

export interface UseTimelineJumpInput {
  agentId: string;
  serverId: string;
  timelineEpoch: string | null;
  loadedItems: readonly StreamItem[];
  viewportRef: RefObject<StreamViewportHandle | null>;
  onJumpError: () => void;
  /** Called when the window around the target loaded but still lacks the target row. */
  onTargetMissing?: (target: TimelineJumpTarget) => void;
  visibleItemIds?: ReadonlySet<string>;
  revealLoadedItem?: (itemId: string) => boolean;
}

export function findLoadedTimelineItem(
  items: readonly StreamItem[],
  target: TimelineJumpTarget,
): StreamItem | undefined {
  return items.find((item) => {
    const seq = item.timelineCursor?.seq;
    return seq !== undefined && seq >= target.seqStart && seq <= target.seqEnd;
  });
}

/**
 * Scrolls the transcript to a daemon timeline row, loading the window around it
 * first when the row is not in the app yet. Shared by the Chat outline and
 * transcript find.
 */
export function useTimelineJump({
  agentId,
  serverId,
  timelineEpoch,
  loadedItems,
  viewportRef,
  onJumpError,
  onTargetMissing,
  visibleItemIds,
  revealLoadedItem,
}: UseTimelineJumpInput): (target: TimelineJumpTarget) => void {
  const [pendingJump, setPendingJump] = useState<PendingJump | null>(null);
  const nextJumpRequestIdRef = useRef(0);

  useEffect(() => {
    nextJumpRequestIdRef.current += 1;
    setPendingJump(null);
  }, [agentId, timelineEpoch]);

  useEffect(() => {
    if (pendingJump === null) return;
    const target = findLoadedTimelineItem(loadedItems, pendingJump.target);
    if (target) {
      if (pendingJump.hasScrolled) return;
      if (visibleItemIds?.has(target.id) === false) {
        revealLoadedItem?.(target.id);
        return;
      }
      viewportRef.current?.scrollToMessage?.(target.id);
      setPendingJump((current) => {
        if (current?.requestId !== pendingJump.requestId) return current;
        return { ...current, hasScrolled: true };
      });
      return;
    }
    if (pendingJump.fetchSettled) {
      setPendingJump(null);
      if (!pendingJump.fetchFailed) onTargetMissing?.(pendingJump.target);
    }
  }, [loadedItems, onTargetMissing, pendingJump, revealLoadedItem, viewportRef, visibleItemIds]);

  return useCallback(
    (target: TimelineJumpTarget) => {
      nextJumpRequestIdRef.current += 1;
      setPendingJump(null);
      const loaded = findLoadedTimelineItem(loadedItems, target);
      if (loaded) {
        if (revealLoadedItem?.(loaded.id)) {
          const requestId = nextJumpRequestIdRef.current;
          setPendingJump({
            requestId,
            target,
            fetchSettled: true,
            fetchFailed: false,
            hasScrolled: false,
          });
          return;
        }
        viewportRef.current?.scrollToMessage?.(loaded.id);
        return;
      }
      const requestId = nextJumpRequestIdRef.current;
      setPendingJump({
        requestId,
        target,
        fetchSettled: false,
        fetchFailed: false,
        hasScrolled: false,
      });
      let fetchFailed = false;
      void getHostRuntimeStore()
        .fetchAgentTimeline(
          serverId,
          agentId,
          planTimelinePromptJump({ epoch: target.epoch, seq: target.seqEnd }),
        )
        .catch((error: unknown) => {
          fetchFailed = true;
          console.warn("Failed to load a timeline window", error);
          onJumpError();
        })
        .finally(() => {
          setPendingJump((current) => {
            if (current?.requestId !== requestId) return current;
            return { ...current, fetchSettled: true, fetchFailed };
          });
        });
    },
    [agentId, loadedItems, onJumpError, revealLoadedItem, serverId, viewportRef],
  );
}
