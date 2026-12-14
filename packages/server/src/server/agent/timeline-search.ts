import type { AgentTimelineRow } from "./agent-timeline-store-types.js";
import { projectTimelineRows } from "./timeline-projection.js";

export interface TimelineSearchMatch {
  seqStart: number;
  seqEnd: number;
  occurrences: number;
}

export interface TimelineSearchResult {
  epoch: string;
  matches: TimelineSearchMatch[];
}

/**
 * The text a transcript row shows without being expanded: prompts, replies and
 * messages from other sessions (`peer_message`, see
 * providers/claude/peer-message-tool-call.ts). Reasoning and tool output stay out:
 * they render collapsed, so a match there would land the reader on a row with
 * nothing visibly marked.
 */
function visibleTexts(item: AgentTimelineRow["item"]): string[] {
  if (item.type === "user_message" || item.type === "assistant_message") {
    return [item.text];
  }
  if (
    item.type === "tool_call" &&
    item.name === "peer_message" &&
    item.detail.type === "plain_text"
  ) {
    return [item.detail.label, item.detail.text].filter((text): text is string => !!text);
  }
  return [];
}

function countOccurrences(haystack: string, needle: string): number {
  let count = 0;
  let from = haystack.indexOf(needle);
  while (from !== -1) {
    count += 1;
    from = haystack.indexOf(needle, from + needle.length);
  }
  return count;
}

/**
 * Case-insensitive substring search over the whole committed transcript, the way
 * find-in-page works. It runs over projected entries so an assistant reply that
 * streamed in as many chunks matches a phrase that spans chunk boundaries.
 */
export function searchTimelineRows(
  epoch: string,
  rows: readonly AgentTimelineRow[],
  query: string,
): TimelineSearchResult {
  const needle = query.toLowerCase();
  if (needle.trim().length === 0) {
    throw new Error("Search query is empty");
  }
  const matches: TimelineSearchMatch[] = [];
  for (const entry of projectTimelineRows({ rows, mode: "projected" })) {
    let occurrences = 0;
    for (const text of visibleTexts(entry.item)) {
      occurrences += countOccurrences(text.toLowerCase(), needle);
    }
    if (occurrences > 0) {
      matches.push({ seqStart: entry.seqStart, seqEnd: entry.seqEnd, occurrences });
    }
  }
  return { epoch, matches };
}
