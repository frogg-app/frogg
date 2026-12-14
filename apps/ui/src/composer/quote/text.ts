/**
 * Quote blocks in the composer.
 *
 * The composer value stays plain markdown: a quote line is any line starting
 * with `>`, optionally followed by one space. Everything here is pure text and
 * caret arithmetic so the key handling and the display overlay agree on what a
 * quote line is.
 */

export interface TextSelection {
  start: number;
  end: number;
}

export interface QuoteEdit {
  text: string;
  selection: TextSelection;
}

const QUOTE_PREFIX = /^> ?/;

/** Length of the hidden `>` / `> ` prefix of a line, or 0 when it is not a quote line. */
export function quotePrefixLength(line: string): number {
  return QUOTE_PREFIX.exec(line)?.[0].length ?? 0;
}

export function isQuoteLine(line: string): boolean {
  return quotePrefixLength(line) > 0;
}

export function hasQuoteLines(text: string): boolean {
  return /(^|\n)>/.test(text);
}

interface LineInfo {
  start: number;
  end: number;
  line: string;
}

function lineAt(text: string, index: number): LineInfo {
  const start = index === 0 ? 0 : text.lastIndexOf("\n", index - 1) + 1;
  const newline = text.indexOf("\n", index);
  const end = newline === -1 ? text.length : newline;
  return { start, end, line: text.slice(start, end) };
}

/** Turns selected text into `> ` lines; blank lines stay inside the block as `>`. */
export function formatQuoteBlock(selected: string): string {
  const trimmed = selected.replace(/\r\n?/g, "\n").replace(/^\n+|\s+$/g, "");
  if (!trimmed.trim()) return "";
  return trimmed
    .split("\n")
    .map((line) => (line.trim().length === 0 ? ">" : `> ${line}`))
    .join("\n");
}

/**
 * Appends a quote of `selected` to the end of `text`, separated from what is
 * already there by a blank line, and leaves the caret on an empty line below
 * the quote (after a blank line, so the reply does not continue the quote).
 */
export function appendQuoteBlock(text: string, selected: string): QuoteEdit | null {
  const block = formatQuoteBlock(selected);
  if (!block) return null;
  const head = text.replace(/\s+$/, "");
  const next = `${head}${head ? "\n\n" : ""}${block}\n\n`;
  return { text: next, selection: { start: next.length, end: next.length } };
}

/** Shift+Enter inside a quote line: a new line that is still part of the quote. */
export function continueQuote(text: string, selection: TextSelection): QuoteEdit | null {
  const { line } = lineAt(text, selection.start);
  if (!isQuoteLine(line)) return null;
  const insert = "\n> ";
  const next = text.slice(0, selection.start) + insert + text.slice(selection.end);
  const caret = selection.start + insert.length;
  return { text: next, selection: { start: caret, end: caret } };
}

/**
 * Enter inside a quote line: leave the quote. The caret moves to a new normal
 * line after the whole block, with a blank line between the block and it. An
 * empty quote line the caret sits on is dropped first, as in most editors.
 */
export function exitQuote(text: string, selection: TextSelection): QuoteEdit | null {
  if (selection.start !== selection.end) return null;
  let current = lineAt(text, selection.start);
  if (!isQuoteLine(current.line)) return null;

  let source = text;
  if (current.line.slice(quotePrefixLength(current.line)).trim() === "") {
    const removeStart = current.start === 0 ? 0 : current.start - 1;
    source = text.slice(0, removeStart) + text.slice(current.end);
    const previous = lineAt(source, removeStart);
    if (removeStart === 0 || !isQuoteLine(previous.line)) {
      // The empty line was the whole block, or its first line: leave a normal line in its place.
      const restored =
        source.slice(0, removeStart) + (removeStart === 0 ? "" : "\n") + source.slice(removeStart);
      const caret = removeStart === 0 ? 0 : removeStart + 1;
      return { text: restored, selection: { start: caret, end: caret } };
    }
    current = previous;
  }

  let blockEnd = current.end;
  while (blockEnd < source.length) {
    const nextLine = lineAt(source, blockEnd + 1);
    if (!isQuoteLine(nextLine.line)) break;
    blockEnd = nextLine.end;
  }

  const before = source.slice(0, blockEnd);
  const rest = source.slice(blockEnd).replace(/^\n+/, "");
  const next = rest ? `${before}\n\n\n\n${rest}` : `${before}\n\n`;
  const caret = before.length + 2;
  return { text: next, selection: { start: caret, end: caret } };
}

/**
 * Backspace with the caret at the visible start of a quote line (just after
 * its hidden prefix): drop the prefix so the line becomes normal text.
 */
export function removeQuotePrefix(text: string, selection: TextSelection): QuoteEdit | null {
  if (selection.start !== selection.end) return null;
  const { start, line } = lineAt(text, selection.start);
  const prefix = quotePrefixLength(line);
  if (prefix === 0) return null;
  const offset = selection.start - start;
  if (offset === 0 || offset > prefix) return null;
  const next = text.slice(0, start) + text.slice(start + prefix);
  return { text: next, selection: { start, end: start } };
}

export interface QuoteKey {
  key: string;
  shiftKey: boolean;
  modifierKey: boolean;
}

/** The quote edit a key press makes, or null to let the composer handle it as usual. */
export function resolveQuoteKeyEdit(
  key: QuoteKey,
  text: string,
  selection: TextSelection,
): QuoteEdit | null {
  if (key.modifierKey) return null;
  if (key.key === "Enter") {
    return key.shiftKey ? continueQuote(text, selection) : exitQuote(text, selection);
  }
  if (key.key === "Backspace" && !key.shiftKey) {
    return removeQuotePrefix(text, selection);
  }
  return null;
}

export interface QuoteDisplaySegment {
  /** Hidden prefix (`>` or `> `), empty for normal lines. */
  prefix: string;
  body: string;
  quote: boolean;
}

/** Splits text into display lines for the overlay that draws quotes as quotes. */
export function toQuoteDisplayLines(text: string): QuoteDisplaySegment[] {
  return text.split("\n").map((line) => {
    const prefix = quotePrefixLength(line);
    return { prefix: line.slice(0, prefix), body: line.slice(prefix), quote: prefix > 0 };
  });
}

/** Width of a quote's left bar and the gap between it and the quoted text, in px. */
export const QUOTE_BAR_WIDTH = 3;
export const QUOTE_TEXT_GAP = 10;
/** Vertical gap between a quote block and the text around it, in px. */
export const QUOTE_BLOCK_GAP = 10;

export interface QuoteSegment {
  quote: boolean;
  /** For quotes, the lines without their `>` prefixes. */
  text: string;
}

/**
 * Splits a message into alternating quote and plain segments for display.
 * Blank lines that only separate a quote from its neighbours are dropped, so
 * the segments can sit with a small fixed gap instead of paragraph spacing.
 */
export function splitQuoteSegments(text: string): QuoteSegment[] {
  const segments: QuoteSegment[] = [];
  for (const line of text.replace(/\r\n?/g, "\n").split("\n")) {
    const prefix = quotePrefixLength(line);
    const quote = prefix > 0;
    const body = line.slice(prefix);
    const last = segments[segments.length - 1];
    if (last && last.quote === quote) {
      last.text += `\n${body}`;
    } else {
      segments.push({ quote, text: body });
    }
  }
  return segments
    .map((segment) =>
      segment.quote
        ? { quote: true, text: segment.text.replace(/^\s*\n|\n\s*$/g, "") }
        : { quote: false, text: segment.text.replace(/^(\s*\n)+|(\n\s*)+$/g, "") },
    )
    .filter((segment) => segment.text.trim().length > 0);
}

/** Model offset of a caret shown at `column` of the visible body of display line `lineIndex`. */
export function modelOffsetFromDisplay(
  lines: readonly QuoteDisplaySegment[],
  lineIndex: number,
  column: number,
): number {
  let offset = 0;
  for (let index = 0; index < lineIndex && index < lines.length; index += 1) {
    const line = lines[index]!;
    offset += line.prefix.length + line.body.length + 1;
  }
  const line = lines[Math.min(lineIndex, lines.length - 1)];
  if (!line) return 0;
  return offset + line.prefix.length + Math.max(0, Math.min(column, line.body.length));
}

/** The display line and visible column for a model offset; offsets inside a hidden prefix snap to column 0. */
export function displayFromModelOffset(
  lines: readonly QuoteDisplaySegment[],
  offset: number,
): { lineIndex: number; column: number } {
  let start = 0;
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index]!;
    const end = start + line.prefix.length + line.body.length;
    if (offset <= end || index === lines.length - 1) {
      const column = offset - start - line.prefix.length;
      return { lineIndex: index, column: Math.max(0, Math.min(column, line.body.length)) };
    }
    start = end + 1;
  }
  return { lineIndex: 0, column: 0 };
}

/** Replaces `selection` in `text` with `insert`, caret after the insertion. */
export function spliceText(text: string, selection: TextSelection, insert: string): QuoteEdit {
  const start = Math.min(selection.start, selection.end);
  const end = Math.max(selection.start, selection.end);
  const next = text.slice(0, start) + insert + text.slice(end);
  const caret = start + insert.length;
  return { text: next, selection: { start: caret, end: caret } };
}
