import type { TimelineJumpTarget } from "../use-timeline-jump";

export interface TranscriptFindMatch {
  seqStart: number;
  seqEnd: number;
  occurrences: number;
}

export interface TextRange {
  start: number;
  end: number;
}

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** Case-insensitive, non-overlapping occurrences of `query` in `text`, like find-in-page. */
export function findTextRanges(text: string, query: string): TextRange[] {
  if (query.length === 0) return [];
  const pattern = new RegExp(escapeRegExp(query), "giu");
  const ranges: TextRange[] = [];
  for (const match of text.matchAll(pattern)) {
    ranges.push({ start: match.index, end: match.index + match[0].length });
  }
  return ranges;
}

/**
 * Index to land on when results arrive. A chat is read from the bottom, so a
 * fresh search starts at the newest match; a refresh of the same query (new
 * messages streamed in) stays on the message the reader was already on.
 */
export function resolveMatchIndex(input: {
  matches: readonly TranscriptFindMatch[];
  previous: TranscriptFindMatch | null;
}): number | null {
  const { matches, previous } = input;
  if (matches.length === 0) return null;
  if (previous) {
    const kept = matches.findIndex(
      (match) => match.seqStart <= previous.seqEnd && previous.seqStart <= match.seqEnd,
    );
    if (kept !== -1) return kept;
  }
  return matches.length - 1;
}

/** `delta` -1 moves to the older match, +1 to the newer one; both wrap. */
export function stepMatchIndex(
  current: number | null,
  delta: 1 | -1,
  count: number,
): number | null {
  if (count === 0) return null;
  if (current === null) return delta === -1 ? count - 1 : 0;
  return (current + delta + count) % count;
}

export function toJumpTarget(epoch: string, match: TranscriptFindMatch): TimelineJumpTarget {
  return { epoch, seqStart: match.seqStart, seqEnd: match.seqEnd };
}
