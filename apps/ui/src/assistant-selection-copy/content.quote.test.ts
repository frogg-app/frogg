// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { appendQuoteBlock } from "@/composer/quote/text";
import { createAssistantSelectionClipboardContent } from "./content.web";

function selectText(html: string, from: [number, number], to: [number, number]): Selection {
  document.body.innerHTML = html;
  const spans = document.querySelectorAll("span");
  const range = document.createRange();
  range.setStart(spans[from[0]]!.firstChild!, from[1]);
  range.setEnd(spans[to[0]]!.firstChild!, to[1]);
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  return selection;
}

const MESSAGE =
  '<div data-testid="assistant-message">' +
  '<div data-frogg-markdown-tag="p"><span>First para.</span></div>' +
  '<div data-frogg-markdown-tag="p"><span>The change should</span><span> update</span></div>' +
  "</div>";

describe("selection to quote", () => {
  it("keeps the first selected character", () => {
    const fromStart = createAssistantSelectionClipboardContent(selectText(MESSAGE, [1, 0], [2, 4]));
    expect(fromStart?.markdown).toBe("The change should upd");
    const midWord = createAssistantSelectionClipboardContent(selectText(MESSAGE, [1, 4], [1, 10]));
    expect(midWord?.markdown).toBe("change");
    expect(appendQuoteBlock("", fromStart!.markdown)?.text).toBe("> The change should upd\n\n");
  });
});
