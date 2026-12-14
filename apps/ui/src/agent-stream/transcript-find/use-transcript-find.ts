import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import type { StreamItem } from "@/types/stream";
import { findLoadedTimelineItem, type TimelineJumpTarget } from "../use-timeline-jump";
import { resolveMatchIndex, stepMatchIndex, toJumpTarget, type TranscriptFindMatch } from "./model";

const SEARCH_DEBOUNCE_MS = 200;
const REFRESH_DEBOUNCE_MS = 600;

interface FindResults {
  query: string;
  epoch: string;
  matches: TranscriptFindMatch[];
}

export type TranscriptFindStatus =
  | { kind: "idle" }
  | { kind: "searching" }
  | { kind: "ready" }
  | { kind: "disconnected" }
  | { kind: "error"; message: string };

export interface UseTranscriptFindInput {
  agentId: string;
  serverId: string;
  enabled: boolean;
  loadedItems: readonly StreamItem[];
  jumpTo: (target: TimelineJumpTarget) => void;
}

export interface TranscriptFind {
  enabled: boolean;
  isOpen: boolean;
  /** Bumped on every open request so the bar can refocus and select its input. */
  focusRequest: number;
  query: string;
  status: TranscriptFindStatus;
  matchCount: number;
  /** Zero-based, oldest first; null when there is nothing to show. */
  matchIndex: number | null;
  /** The row of the current match, once it is loaded into the app. */
  currentItemId: string | null;
  open: () => void;
  close: () => void;
  setQuery: (query: string) => void;
  step: (delta: 1 | -1) => void;
}

export function useTranscriptFind({
  agentId,
  serverId,
  enabled,
  loadedItems,
  jumpTo,
}: UseTranscriptFindInput): TranscriptFind {
  const [isOpen, setIsOpen] = useState(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<FindResults | null>(null);
  const [status, setStatus] = useState<TranscriptFindStatus>({ kind: "idle" });
  const [matchIndex, setMatchIndex] = useState<number | null>(null);
  const [refreshTick, setRefreshTick] = useState(0);
  const requestIdRef = useRef(0);
  const resultsRef = useRef(results);
  resultsRef.current = results;
  const matchIndexRef = useRef(matchIndex);
  matchIndexRef.current = matchIndex;
  // Read through a ref: jumpTo changes with every loaded stream item, and the search
  // effect must not re-run on each streamed chunk.
  const jumpToRef = useRef(jumpTo);
  jumpToRef.current = jumpTo;

  const reset = useCallback(() => {
    requestIdRef.current += 1;
    setResults(null);
    setMatchIndex(null);
    setStatus({ kind: "idle" });
  }, []);

  useEffect(() => {
    setIsOpen(false);
    setQuery("");
    reset();
  }, [agentId, reset]);

  const trimmedQuery = query.trim().length > 0 ? query : "";
  const active = enabled && isOpen && trimmedQuery.length > 0;

  useEffect(() => {
    if (!active) {
      reset();
      return;
    }
    const isRefresh = resultsRef.current?.query === trimmedQuery;
    if (!isRefresh) setStatus({ kind: "searching" });
    const timer = setTimeout(
      () => {
        const client = getHostRuntimeStore().getClient(serverId);
        if (!client) {
          setResults(null);
          setMatchIndex(null);
          setStatus({ kind: "disconnected" });
          return;
        }
        const requestId = ++requestIdRef.current;
        client
          .searchAgentTimeline(agentId, trimmedQuery)
          .then((payload) => {
            if (requestId !== requestIdRef.current) return undefined;
            const previousResults = resultsRef.current;
            const previousIndex = matchIndexRef.current;
            const previous =
              isRefresh && previousResults && previousIndex !== null
                ? (previousResults.matches[previousIndex] ?? null)
                : null;
            const nextIndex = resolveMatchIndex({ matches: payload.matches, previous });
            setResults({ query: trimmedQuery, epoch: payload.epoch, matches: payload.matches });
            setMatchIndex(nextIndex);
            setStatus({ kind: "ready" });
            const target = nextIndex === null ? undefined : payload.matches[nextIndex];
            if (!isRefresh && target) jumpToRef.current(toJumpTarget(payload.epoch, target));
            return undefined;
          })
          .catch((error: unknown) => {
            if (requestId !== requestIdRef.current) return;
            console.warn("Transcript search failed", error);
            setResults(null);
            setMatchIndex(null);
            setStatus({
              kind: "error",
              message: error instanceof Error ? error.message : String(error),
            });
          });
      },
      isRefresh ? REFRESH_DEBOUNCE_MS : SEARCH_DEBOUNCE_MS,
    );
    return () => clearTimeout(timer);
    // refreshTick re-runs the search for the same query when the transcript grows.
  }, [active, agentId, refreshTick, reset, serverId, trimmedQuery]);

  useEffect(() => {
    if (!active) return;
    const client = getHostRuntimeStore().getClient(serverId);
    if (!client) return;
    return client.on("agent_stream", (message) => {
      if (
        message.type === "agent_stream" &&
        message.payload.agentId === agentId &&
        message.payload.event.type === "timeline"
      ) {
        setRefreshTick((tick) => tick + 1);
      }
    });
  }, [active, agentId, serverId]);

  const step = useCallback((delta: 1 | -1) => {
    const current = resultsRef.current;
    if (!current) return;
    const next = stepMatchIndex(matchIndexRef.current, delta, current.matches.length);
    const target = next === null ? undefined : current.matches[next];
    if (next === null || !target) return;
    setMatchIndex(next);
    jumpToRef.current(toJumpTarget(current.epoch, target));
  }, []);

  const open = useCallback(() => {
    setIsOpen(true);
    setFocusRequest((request) => request + 1);
  }, []);

  const close = useCallback(() => {
    setIsOpen(false);
  }, []);

  const currentMatch =
    results && matchIndex !== null ? (results.matches[matchIndex] ?? null) : null;
  const currentItemId = useMemo(() => {
    if (!results || !currentMatch) return null;
    return (
      findLoadedTimelineItem(loadedItems, toJumpTarget(results.epoch, currentMatch))?.id ?? null
    );
  }, [currentMatch, loadedItems, results]);

  return {
    enabled,
    isOpen: enabled && isOpen,
    focusRequest,
    query,
    status,
    matchCount: results?.matches.length ?? 0,
    matchIndex,
    currentItemId,
    open,
    close,
    setQuery,
    step,
  };
}
