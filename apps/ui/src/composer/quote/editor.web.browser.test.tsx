import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { userEvent } from "vitest/browser";
import { ComposerQuoteEditor } from "./editor.web";
import type { TextRange } from "./editor.types";

const ID = /w_[A-Z0-9]{8}/g;

function findLinks(text: string): TextRange[] {
  return Array.from(text.matchAll(ID), (match) => ({
    start: match.index,
    end: match.index + match[0].length,
  }));
}

interface Mounted {
  root: Root;
  container: HTMLDivElement;
  editor: HTMLElement;
  changes: string[];
}

const mounted: Mounted[] = [];

function createRecorder(): { changes: string[]; onChangeText: (text: string) => void } {
  const changes: string[] = [];
  return { changes, onChangeText: (text) => changes.push(text) };
}

function mount(initialValue: string, { changes, onChangeText } = createRecorder()): Mounted {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => {
    root.render(
      <ComposerQuoteEditor
        initialValue={initialValue}
        onChangeText={onChangeText}
        fontSize={14}
        lineHeight={20}
        color="#fff"
        mutedColor="#888"
        findLinks={findLinks}
        linkColor="#4af"
      />,
    );
  });
  const editor = container.querySelector<HTMLElement>("[contenteditable]");
  if (!editor) throw new Error("quote editor did not render a contenteditable");
  const entry = { root, container, editor, changes };
  mounted.push(entry);
  return entry;
}

function caret(editor: HTMLElement): number {
  return (editor as unknown as { selectionStart: number }).selectionStart;
}

afterEach(() => {
  for (const entry of mounted.splice(0)) {
    act(() => entry.root.unmount());
    entry.container.remove();
  }
});

// Typing that touches a link redraws the line; the caret must land after what was typed.
describe("ComposerQuoteEditor links (web)", () => {
  it("keeps a space typed right after a link, and the text typed after it", async () => {
    const { editor, changes } = mount("w_WMVZFAN4");
    editor.focus();
    await userEvent.keyboard("{End} ");
    expect(changes.at(-1)).toBe("w_WMVZFAN4 ");
    expect(caret(editor)).toBe(11);
    await userEvent.keyboard("a");
    expect(changes.at(-1)).toBe("w_WMVZFAN4 a");
  });

  it("puts the caret after the character that completes a link", async () => {
    const { editor, changes } = mount("see w_WMVZFAN");
    editor.focus();
    await userEvent.keyboard("{End}4");
    expect(changes.at(-1)).toBe("see w_WMVZFAN4");
    expect(caret(editor)).toBe(14);
    await userEvent.keyboard("!");
    expect(changes.at(-1)).toBe("see w_WMVZFAN4!");
  });
});
