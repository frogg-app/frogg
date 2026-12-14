import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import { useTranslation } from "react-i18next";
import { TranscriptFindBar } from "@/agent-stream/transcript-find/find-bar.web";
import {
  clearTranscriptFindHighlights,
  findTextRangesIn,
  setFindHighlightRanges,
  supportsTranscriptFindHighlights,
} from "@/agent-stream/transcript-find/highlights.web";
import { stepMatchIndex } from "@/agent-stream/transcript-find/model";
import type { TranscriptFind } from "@/agent-stream/transcript-find/use-transcript-find";
import type { KeyboardActionDefinition } from "@/keyboard/keyboard-action-dispatcher";
import { useKeyboardActionHandler } from "@/hooks/use-keyboard-action-handler";
import { usePaneFocus } from "@/panels/pane-context";
import type { MarkdownPreviewFindProps } from "./find";

const DISPLAY_CONTENTS: CSSProperties = { display: "contents" };
// Same pause as transcript find, so a long document is not re-walked on every keystroke.
const SEARCH_DEBOUNCE_MS = 200;

function isScrollable(overflow: string): boolean {
  return overflow === "auto" || overflow === "scroll";
}

/**
 * Brings the match itself into view in every scrolling ancestor, vertically and
 * horizontally (a wide code block or table), centring it on an axis only when it
 * is not already fully visible there.
 */
export function scrollRangeIntoView(range: Range): void {
  for (let element = range.startContainer.parentElement; element; element = element.parentElement) {
    const style = getComputedStyle(element);
    const scrollsY = isScrollable(style.overflowY) && element.scrollHeight > element.clientHeight;
    const scrollsX = isScrollable(style.overflowX) && element.scrollWidth > element.clientWidth;
    if (!scrollsY && !scrollsX) continue;
    const match = range.getBoundingClientRect();
    const view = element.getBoundingClientRect();
    if (scrollsY && (match.top < view.top || match.bottom > view.bottom)) {
      element.scrollTop += match.top - view.top - (view.height - match.height) / 2;
    }
    if (scrollsX && (match.left < view.left || match.right > view.right)) {
      element.scrollLeft += match.left - view.left - (view.width - match.width) / 2;
    }
  }
}

/**
 * Find in the rendered markdown, with the session transcript's find bar and marks.
 * The whole document is in the DOM, so matching runs here over its text rather than
 * on the daemon. A search lands on the first match; Enter moves down the document.
 */
export function MarkdownPreviewFind({ children }: MarkdownPreviewFindProps): ReactNode {
  const { t } = useTranslation();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const [instanceId] = useState(() => `preview-find-${Math.random().toString(36).slice(2)}`);
  const { isInteractive } = usePaneFocus();
  const [isOpen, setIsOpen] = useState(false);
  const [focusRequest, setFocusRequest] = useState(0);
  const [query, setQuery] = useState("");
  const [ranges, setRanges] = useState<Range[]>([]);
  const [matchIndex, setMatchIndex] = useState<number | null>(null);
  const [searchedQuery, setSearchedQuery] = useState("");
  // Bumped when the reader asks to move (a new search or a step); a document that
  // re-renders under them refreshes the marks but leaves their scroll position alone.
  const [scrollRequest, setScrollRequest] = useState(0);
  const currentRangeRef = useRef<Range | undefined>(undefined);
  currentRangeRef.current = matchIndex === null ? undefined : ranges[matchIndex];
  const activeQuery = isOpen && query.trim().length > 0 ? query : "";

  useEffect(() => {
    const root = rootRef.current;
    if (!root || activeQuery.length === 0) {
      setRanges([]);
      setMatchIndex(null);
      setSearchedQuery("");
      return;
    }
    let frame: number | null = null;
    const collect = (isRefresh: boolean) => {
      frame = null;
      const next = findTextRangesIn(root, activeQuery, { separateBlocks: true });
      setRanges(next);
      setSearchedQuery(activeQuery);
      setMatchIndex((previous) => {
        if (next.length === 0) return null;
        if (!isRefresh || previous === null) return 0;
        // Stay on the same occurrence when its text survived the re-render, so a
        // match added above it does not move the reader's place.
        const kept = currentRangeRef.current;
        const same = kept
          ? next.findIndex(
              (range) =>
                range.startContainer === kept.startContainer &&
                range.startOffset === kept.startOffset,
            )
          : -1;
        return same === -1 ? Math.min(previous, next.length - 1) : same;
      });
      if (!isRefresh) setScrollRequest((request) => request + 1);
    };
    const observer = new MutationObserver(() => {
      if (frame === null) frame = window.requestAnimationFrame(() => collect(true));
    });
    const timer = setTimeout(() => {
      collect(false);
      observer.observe(root, { childList: true, subtree: true, characterData: true });
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      clearTimeout(timer);
      observer.disconnect();
      if (frame !== null) window.cancelAnimationFrame(frame);
    };
  }, [activeQuery]);

  useEffect(() => {
    if (ranges.length === 0 || !supportsTranscriptFindHighlights()) {
      clearTranscriptFindHighlights(instanceId);
      return;
    }
    const current = matchIndex === null ? undefined : ranges[matchIndex];
    setFindHighlightRanges({
      instanceId,
      matches: ranges.filter((range) => range !== current),
      current: current ? [current] : [],
    });
  }, [instanceId, matchIndex, ranges]);

  useEffect(() => () => clearTranscriptFindHighlights(instanceId), [instanceId]);

  useEffect(() => {
    if (scrollRequest === 0 || !currentRangeRef.current) return;
    scrollRangeIntoView(currentRangeRef.current);
  }, [scrollRequest]);

  const open = useCallback(() => {
    setIsOpen(true);
    setFocusRequest((request) => request + 1);
  }, []);
  const close = useCallback(() => setIsOpen(false), []);
  const matchCount = ranges.length;
  const step = useCallback(
    (delta: 1 | -1) => {
      setMatchIndex((current) => stepMatchIndex(current, delta, matchCount));
      setScrollRequest((request) => request + 1);
    },
    [matchCount],
  );

  const [handlerId] = useState(() => `markdown-preview-find:${instanceId}`);
  const handleKeyboardAction = useCallback(
    (action: KeyboardActionDefinition): boolean => {
      if (action.id !== "agent.find") return false;
      open();
      return true;
    },
    [open],
  );
  useKeyboardActionHandler({
    handlerId,
    actions: ["agent.find"],
    enabled: isInteractive,
    priority: 100,
    handle: handleKeyboardAction,
  });

  let status: "idle" | "searching" | "ready" = "idle";
  if (activeQuery.length > 0) status = searchedQuery === activeQuery ? "ready" : "searching";
  const find = useMemo<TranscriptFind>(
    () => ({
      enabled: true,
      isOpen,
      focusRequest,
      query,
      status: { kind: status },
      matchCount,
      matchIndex,
      currentItemId: null,
      open,
      close,
      setQuery,
      step,
    }),
    [close, focusRequest, isOpen, matchCount, matchIndex, open, query, status, step],
  );

  return (
    <>
      <div ref={rootRef} style={DISPLAY_CONTENTS}>
        {children}
      </div>
      {isOpen ? (
        <TranscriptFindBar
          find={find}
          enterStep={1}
          placeholder={t("panels.file.findPlaceholder")}
        />
      ) : null}
    </>
  );
}
