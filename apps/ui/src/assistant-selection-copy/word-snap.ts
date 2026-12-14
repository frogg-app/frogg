const WORD_CHAR = /[\p{L}\p{N}_'’-]/u;

/**
 * Widens a selection that starts or ends inside a word to the whole word.
 *
 * Pressing on a letter's right half starts a drag after that letter, so quotes
 * picked by hand tend to lose the first letter ("he change") or stop mid-word.
 * `start` and `end` are offsets into `text`, one text node's content.
 */
export function snapOffsetsToWords(
  text: string,
  start: number,
  end: number,
): { start: number; end: number } {
  let nextStart = start;
  while (
    nextStart > 0 &&
    WORD_CHAR.test(text[nextStart - 1] ?? "") &&
    WORD_CHAR.test(text[nextStart] ?? "")
  ) {
    nextStart -= 1;
  }
  let nextEnd = end;
  while (
    nextEnd < text.length &&
    nextEnd > 0 &&
    WORD_CHAR.test(text[nextEnd - 1] ?? "") &&
    WORD_CHAR.test(text[nextEnd] ?? "")
  ) {
    nextEnd += 1;
  }
  return { start: nextStart, end: nextEnd };
}

/** Applies {@link snapOffsetsToWords} to a live selection whose ends sit in text nodes. */
export function snapSelectionToWords(selection: Selection | null): void {
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return;
  const range = selection.getRangeAt(0);
  const { startContainer, endContainer } = range;
  let changed = false;
  if (startContainer.nodeType === Node.TEXT_NODE) {
    const text = startContainer.textContent ?? "";
    const { start } = snapOffsetsToWords(text, range.startOffset, range.startOffset);
    if (start !== range.startOffset) {
      range.setStart(startContainer, start);
      changed = true;
    }
  }
  if (endContainer.nodeType === Node.TEXT_NODE) {
    const text = endContainer.textContent ?? "";
    const { end } = snapOffsetsToWords(text, range.endOffset, range.endOffset);
    if (end !== range.endOffset) {
      range.setEnd(endContainer, end);
      changed = true;
    }
  }
  if (changed) {
    selection.removeAllRanges();
    selection.addRange(range);
  }
}
