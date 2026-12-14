import type { ReactNode } from "react";
import type { TranscriptFind } from "./use-transcript-find";

export interface TranscriptFindSurfaceProps {
  find: TranscriptFind;
  children: ReactNode;
}

// Find is a keyboard affordance of the wide web/desktop layout, like the Chat outline.
// Native has no Cmd/Ctrl+F and no DOM to mark, so the transcript renders unchanged.
export function TranscriptFindSurface({ children }: TranscriptFindSurfaceProps): ReactNode {
  return children;
}
