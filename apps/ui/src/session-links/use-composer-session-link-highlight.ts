import { useEffect, useMemo, useState } from "react";
import { findComposerSessionLink, hasSessionLinkCandidate } from "./index";
import { toSessionLinkHighlight, useSessionLinkHighlightStore } from "./highlight-store";
import { useSessionLinkIndex } from "./use-session-link-index";

/**
 * While the composer the user is working in (`isActive`: focused pane of the focused workspace)
 * names a resolvable `s_…`/`w_…` ID (typed or pasted), light up that row in the sidebar. Drafts of
 * composers that stay mounted out of focus do not drive it; focusing one again restores its
 * highlight. Released when the ID goes, the composer loses focus, or it unmounts.
 */
export function useComposerSessionLinkHighlight(text: string, isActive: boolean): void {
  const index = useSessionLinkIndex();
  const target = useMemo(
    () => (hasSessionLinkCandidate(text) ? findComposerSessionLink(text, index) : null),
    [text, index],
  );
  const [owner] = useState(() => ({}));
  const setComposer = useSessionLinkHighlightStore((state) => state.setComposer);
  const releaseComposer = useSessionLinkHighlightStore((state) => state.releaseComposer);
  useEffect(() => {
    if (isActive && target) {
      setComposer(owner, toSessionLinkHighlight(target));
    } else {
      releaseComposer(owner);
    }
  }, [isActive, owner, releaseComposer, setComposer, target]);
  useEffect(() => () => releaseComposer(owner), [owner, releaseComposer]);
}
