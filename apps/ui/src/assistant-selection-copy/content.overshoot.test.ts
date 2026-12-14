// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createAssistantSelectionClipboardContent } from "./content.web";

const message = (text: string) =>
  `<div data-testid="assistant-message"><div data-frogg-markdown-tag="p">${text}</div></div>`;
const reply = message(
  `<span data-frogg-markdown-tag="strong">Bold</span> and <span data-frogg-markdown-tag="code">store.lock</span> here.`,
);

function mount(html: string): HTMLElement {
  const host = document.createElement("div");
  host.innerHTML = html;
  document.body.append(host);
  return host;
}

function select(start: [Node, number], end: [Node, number]): Selection {
  const range = document.createRange();
  range.setStart(...start);
  range.setEnd(...end);
  const selection = window.getSelection();
  if (!selection) throw new Error("Expected a selection");
  selection.removeAllRanges();
  selection.addRange(range);
  return selection;
}

function element(host: HTMLElement, selector: string): HTMLElement {
  const found = host.querySelector<HTMLElement>(selector);
  if (!found) throw new Error(`Expected ${selector}`);
  return found;
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("a selection that overshoots one assistant message", () => {
  it("copies the message as Markdown when only whitespace lies outside it", () => {
    const host = mount(`<div id="gap-before"> </div>${reply}<div id="gap-after"> </div>`);
    const selection = select([element(host, "#gap-before"), 0], [element(host, "#gap-after"), 1]);
    expect(createAssistantSelectionClipboardContent(selection)?.markdown).toBe(
      "**Bold** and `store.lock` here.",
    );
  });

  it("leaves a selection that also takes text from another row to the plain-text path", () => {
    const host = mount(`<div id="user">Earlier question</div>${reply}`);
    const last = element(host, '[data-frogg-markdown-tag="p"]');
    const selection = select(
      [element(host, "#user").firstChild!, 0],
      [last, last.childNodes.length],
    );
    expect(createAssistantSelectionClipboardContent(selection)).toBeNull();
  });

  it("leaves a selection across two assistant messages to the plain-text path", () => {
    const host = mount(`${reply}${message("Second reply.")}`);
    const paragraphs = host.querySelectorAll('[data-frogg-markdown-tag="p"]');
    const selection = select([paragraphs[0]!, 0], [paragraphs[1]!, 1]);
    expect(createAssistantSelectionClipboardContent(selection)).toBeNull();
  });
});
