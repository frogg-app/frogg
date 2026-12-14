export interface FileMentionRange {
  start: number;
  end: number;
  query: string;
}

interface FindActiveFileMentionInput {
  text: string;
  cursorIndex: number;
}

interface ApplyFileMentionReplacementInput {
  text: string;
  mention: FileMentionRange;
  relativePath: string;
}

const INVALID_MENTION_QUERY_CHARS = /[\s\n\r\t"']/;

export function findActiveFileMention(input: FindActiveFileMentionInput): FileMentionRange | null {
  const clampedCursor = Math.max(0, Math.min(input.cursorIndex, input.text.length));
  const beforeCursor = input.text.slice(0, clampedCursor);

  for (
    let atIndex = beforeCursor.lastIndexOf("@");
    atIndex >= 0;
    atIndex = atIndex === 0 ? -1 : beforeCursor.lastIndexOf("@", atIndex - 1)
  ) {
    const query = beforeCursor.slice(atIndex + 1);
    if (INVALID_MENTION_QUERY_CHARS.test(query)) {
      continue;
    }
    return {
      start: atIndex,
      end: clampedCursor,
      query,
    };
  }

  return null;
}

export function formatQuotedFileMentionPath(relativePath: string): string {
  const safePath = relativePath.replace(/"/g, '\\"');
  return `"${safePath}"`;
}

export function applyFileMentionReplacement(input: ApplyFileMentionReplacementInput): string {
  const before = input.text.slice(0, input.mention.start);
  const after = input.text.slice(input.mention.end);
  return `${before}${formatQuotedFileMentionPath(input.relativePath)}${after}`;
}

interface ApplyDirectoryMentionDrillInput {
  text: string;
  mention: FileMentionRange;
  directoryPath: string;
}

/**
 * Picking a folder keeps the mention open as `@folder/` so the next suggestions list its
 * contents. Returns null when the path cannot stay an open mention (it holds a space or
 * quote), in which case the caller inserts it as a finished quoted mention instead.
 */
export function applyDirectoryMentionDrill(
  input: ApplyDirectoryMentionDrillInput,
): { text: string; cursorIndex: number } | null {
  const trimmed = input.directoryPath.replace(/[\\/]+$/, "");
  if (!trimmed || INVALID_MENTION_QUERY_CHARS.test(trimmed)) return null;
  const before = input.text.slice(0, input.mention.start);
  const after = input.text.slice(input.mention.end);
  const mention = `@${trimmed}/`;
  return {
    text: `${before}${mention}${after}`,
    cursorIndex: before.length + mention.length,
  };
}

/**
 * While the daemon answers a new query the previous results stay on screen; keep only the
 * ones that still match what was typed, so a stale root listing never stands in for a filter.
 */
export function filterStaleFileSuggestions<T extends { path: string }>(
  entries: T[],
  query: string,
): T[] {
  const needle = query.toLowerCase().replace(/\\/g, "/");
  if (!needle) return entries;
  return entries.filter((entry) => entry.path.toLowerCase().replace(/\\/g, "/").includes(needle));
}
