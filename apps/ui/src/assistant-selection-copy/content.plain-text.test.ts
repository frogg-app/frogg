// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import {
  createAssistantMessageClipboardContent,
  createAssistantSelectionClipboardContent,
  createGenericSelectionClipboardContent,
} from "./content.web";

// The shape React Native Web renders for an assistant message: flex `div`s carrying
// the Markdown copy markers, list markers as ignored spans, inline code as spans.
const P = (inner: string) =>
  `<div data-frogg-markdown-tag="p"><div dir="auto">${inner}</div></div>`;
const CODE = (text: string) => `<span data-frogg-markdown-tag="code">${text}</span>`;
const STRONG = (text: string) => `<span data-frogg-markdown-tag="strong">${text}</span>`;
const MARKER = (glyph: string) =>
  `<span data-frogg-markdown-ignore="true" data-frogg-markdown-list-marker="true">${glyph}</span>`;
const LI = (content: string, glyph = "•") =>
  `<div data-frogg-markdown-tag="li">${MARKER(glyph)}<div>${content}</div></div>`;
const UL = (...items: string[]) => `<div data-frogg-markdown-tag="ul">${items.join("")}</div>`;
const OL = (start: number, ...items: string[]) =>
  `<div data-frogg-markdown-tag="ol" data-frogg-markdown-list-start="${start}">${items.join("")}</div>`;

const MESSAGE = `
<div data-testid="assistant-message">
  ${P(`The hover outline is committed (${CODE("7abbf31c")}) but not merged.`)}
  ${UL(
    LI(P(`${STRONG("Hover outline:")} when a link in chat is hovered.`)),
    LI(
      P(`${STRONG("Why 7184d92 appeared:")} it's the start of a SHA.`) +
        UL(LI(P(`nested ${CODE("s_")} item`)), LI(P("second nested"))),
    ),
    LI(P("If a UUID still gets through, it is ignored.")),
  )}
  ${P(`Your main checkout at ${CODE("/mnt/projects/acme")} is 15 commits behind.`)}
  <div data-frogg-markdown-tag="h2"><div dir="auto">Next steps</div></div>
  ${OL(3, LI(P("Third"), "3."), LI(P(`See <a href="https://example.com">the docs</a>`), "4."))}
  <div data-frogg-markdown-tag="pre" data-frogg-markdown-language="sh"><span data-frogg-markdown-tag="code">git status
  git log -1
</span><div data-frogg-markdown-ignore="true">Copy</div></div>
</div>`;

const EXPECTED = [
  "The hover outline is committed (7abbf31c) but not merged.",
  [
    "• Hover outline: when a link in chat is hovered.",
    "• Why 7184d92 appeared: it's the start of a SHA.",
    "  • nested s_ item",
    "  • second nested",
    "• If a UUID still gets through, it is ignored.",
  ].join("\n"),
  "Your main checkout at /mnt/projects/acme is 15 commits behind.",
  "Next steps",
  "3. Third\n4. See the docs",
  "git status\n  git log -1",
].join("\n\n");

function mount(html = MESSAGE): HTMLElement {
  document.body.innerHTML = `<div id="root">${html}</div>`;
  return document.querySelector<HTMLElement>('[data-testid="assistant-message"]')!;
}

function select(range: Range): Selection {
  const selection = window.getSelection()!;
  selection.removeAllRanges();
  selection.addRange(range);
  return selection;
}

function textIn(root: Element, needle: string): Text {
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if ((node as Text).data.includes(needle)) return node as Text;
  }
  throw new Error(`no text node containing ${needle}`);
}

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  document.body.innerHTML = "";
});

describe("assistant copy plain text", () => {
  it("serialises a whole message as readable plain text, not Markdown", () => {
    const content = createAssistantMessageClipboardContent(mount());
    expect(content?.plainText).toBe(EXPECTED);
    expect(content?.markdown).toContain("- **Hover outline:**");
    expect(content?.markdown).toContain("`/mnt/projects/acme`");
  });

  it("serialises a full selection the same way", () => {
    const message = mount();
    const range = document.createRange();
    range.selectNodeContents(message);
    expect(createAssistantSelectionClipboardContent(select(range))?.plainText).toBe(EXPECTED);
  });

  it("keeps the list structure for a selection starting mid-list", () => {
    const message = mount();
    const range = document.createRange();
    const start = textIn(message, " it's the start");
    range.setStart(start, 1);
    const end = textIn(message, " is 15 commits");
    range.setEnd(end, end.data.length);
    expect(createAssistantSelectionClipboardContent(select(range))?.plainText).toBe(
      [
        "it's the start of a SHA.\n  • nested s_ item\n  • second nested\n• If a UUID still gets through, it is ignored.",
        "Your main checkout at /mnt/projects/acme is 15 commits behind.",
      ].join("\n\n"),
    );
  });

  it("serialises a selection that runs past the message without a line per glyph", () => {
    const message = mount(`<div id="user">${P("Earlier question")}</div>${MESSAGE}`);
    const range = document.createRange();
    range.setStart(textIn(document.body, "Earlier question"), 0);
    range.setEndAfter(message);
    const content = createGenericSelectionClipboardContent(select(range));
    expect(content?.plainText).toBe(`Earlier question\n\n${EXPECTED}`);
    expect(createAssistantSelectionClipboardContent(window.getSelection())).toBeNull();
  });
});
