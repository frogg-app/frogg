import type { ReactNode } from "react";

export interface MarkdownPreviewFindProps {
  children: ReactNode;
}

// Find is a keyboard affordance of the web/desktop layout, as in the session transcript.
// Native has no Cmd/Ctrl+F and no DOM to mark, so the preview renders unchanged.
export function MarkdownPreviewFind({ children }: MarkdownPreviewFindProps): ReactNode {
  return children;
}
