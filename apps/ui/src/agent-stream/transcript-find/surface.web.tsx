import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { TranscriptFindBar } from "./find-bar.web";
import {
  clearTranscriptFindHighlights,
  setTranscriptFindHighlights,
  supportsTranscriptFindHighlights,
} from "./highlights.web";
import type { TranscriptFindSurfaceProps } from "./surface";

const DISPLAY_CONTENTS: CSSProperties = { display: "contents" };

/**
 * Wraps the transcript so find can mark the rows it renders. The virtualizer mounts
 * and unmounts rows as the reader scrolls and replies stream in, so marks are redone
 * whenever the transcript's DOM changes, at most once a frame.
 */
export function TranscriptFindSurface({ find, children }: TranscriptFindSurfaceProps): ReactNode {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const [instanceId] = useState(() => `find-${Math.random().toString(36).slice(2)}`);
  const query = find.isOpen ? find.query : "";
  const currentRowId = find.currentItemId;

  useEffect(() => {
    const root = rootRef.current;
    if (!root || query.trim().length === 0 || !supportsTranscriptFindHighlights()) {
      clearTranscriptFindHighlights(instanceId);
      return;
    }
    let frame: number | null = null;
    const apply = () => {
      frame = null;
      setTranscriptFindHighlights({ instanceId, root, query, currentRowId });
    };
    apply();
    const observer = new MutationObserver(() => {
      if (frame === null) frame = window.requestAnimationFrame(apply);
    });
    observer.observe(root, { childList: true, subtree: true, characterData: true });
    return () => {
      observer.disconnect();
      if (frame !== null) window.cancelAnimationFrame(frame);
      clearTranscriptFindHighlights(instanceId);
    };
  }, [currentRowId, instanceId, query]);

  return (
    <>
      <div ref={rootRef} style={DISPLAY_CONTENTS}>
        {children}
      </div>
      {find.isOpen ? <TranscriptFindBar find={find} /> : null}
    </>
  );
}
