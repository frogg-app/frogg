// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createForkTurnRegistry, findForkTurnForMessage } from "@/agent-stream/fork-turn-registry";
import { resolveTimelineMenuSubject } from "./context-menu-subject.web";

const fixture = `
  <div data-testid="assistant-message" id="first">
    <div data-frogg-markdown-tag="p">Hello <span data-frogg-markdown-tag="strong">bold</span> world.</div>
  </div>
  <div data-fork-turn="turn-1" id="footer-1"></div>
  <div data-testid="assistant-message" id="second">
    <div data-frogg-markdown-tag="p">Second <a href="https://example.com">link</a> answer.</div>
  </div>
  <div id="tool">tool output</div>
  <textarea id="field">draft</textarea>
`;

function mount(): HTMLElement {
  const root = document.createElement("div");
  root.innerHTML = fixture;
  document.body.append(root);
  return root;
}

function el(root: HTMLElement, selector: string): HTMLElement {
  const found = root.querySelector<HTMLElement>(selector);
  if (!found) throw new Error(`missing ${selector}`);
  return found;
}

afterEach(() => {
  window.getSelection()?.removeAllRanges();
  document.body.innerHTML = "";
});

describe("resolveTimelineMenuSubject", () => {
  it("offers the whole message as Markdown when nothing is selected", () => {
    const root = mount();
    const subject = resolveTimelineMenuSubject({
      root,
      target: el(root, "#first [data-frogg-markdown-tag=strong]"),
      canQuote: true,
      forkFor: () => null,
    });
    expect(subject).toMatchObject({
      selectionMarkdown: null,
      quoteMarkdown: null,
      messageMarkdown: "Hello **bold** world.",
    });
  });

  it("captures the selection for Copy and Reply", () => {
    const root = mount();
    const strong = el(root, "#first [data-frogg-markdown-tag=strong]");
    const range = document.createRange();
    range.selectNodeContents(strong);
    window.getSelection()?.addRange(range);
    const subject = resolveTimelineMenuSubject({
      root,
      target: strong,
      canQuote: true,
      forkFor: () => null,
    });
    expect(subject?.selectionMarkdown).toBe("**bold**");
    expect(subject?.quoteMarkdown).toContain("bold");
  });

  it("leaves editable fields, links and empty areas to the native menu", () => {
    const root = mount();
    const args = { root, canQuote: true, forkFor: () => null };
    expect(resolveTimelineMenuSubject({ ...args, target: el(root, "#field") })).toBeNull();
    expect(resolveTimelineMenuSubject({ ...args, target: el(root, "a") })).toBeNull();
    expect(resolveTimelineMenuSubject({ ...args, target: el(root, "#tool") })).toBeNull();
  });
});

describe("findForkTurnForMessage", () => {
  it("resolves the fork of the footer after the message, and none past the last footer", () => {
    const root = mount();
    const registry = createForkTurnRegistry();
    const fork = vi.fn();
    registry.register("turn-1", fork);
    expect(findForkTurnForMessage(root, el(root, "#first"), registry)).toBe(fork);
    expect(findForkTurnForMessage(root, el(root, "#second"), registry)).toBeNull();
  });
});
