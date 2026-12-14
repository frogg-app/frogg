import { describe, expect, it } from "vitest";
import {
  appendQuoteBlock,
  formatQuoteBlock,
  hasQuoteLines,
  quotePrefixLength,
  resolveQuoteKeyEdit,
  splitQuoteSegments,
  modelOffsetFromDisplay,
  displayFromModelOffset,
  spliceText,
  toQuoteDisplayLines,
} from "./text";

function caret(index: number) {
  return { start: index, end: index };
}

function key(name: string, shiftKey = false, modifierKey = false) {
  return { key: name, shiftKey, modifierKey };
}

describe("quote lines", () => {
  it("treats `>` alone or `> ` at line start as a quote", () => {
    expect(quotePrefixLength(">")).toBe(1);
    expect(quotePrefixLength("> hi")).toBe(2);
    expect(quotePrefixLength(">hi")).toBe(1);
    expect(quotePrefixLength(" > hi")).toBe(0);
    expect(quotePrefixLength("a > b")).toBe(0);
    expect(hasQuoteLines("hi\n> there")).toBe(true);
    expect(hasQuoteLines("a > b")).toBe(false);
  });

  it("splits display lines into hidden prefix and body", () => {
    expect(toQuoteDisplayLines("> a\nb")).toEqual([
      { prefix: "> ", body: "a", quote: true },
      { prefix: "", body: "b", quote: false },
    ]);
  });
});

describe("appendQuoteBlock", () => {
  it("quotes into an empty composer with the caret on a line below", () => {
    const edit = appendQuoteBlock("", "first line\nsecond line\n");
    expect(edit?.text).toBe("> first line\n> second line\n\n");
    expect(edit?.selection).toEqual(caret(edit!.text.length));
  });

  it("keeps blank lines inside the quote and separates successive quotes", () => {
    const one = appendQuoteBlock("", "a\n\nb")!;
    expect(one.text).toBe("> a\n>\n> b\n\n");
    const two = appendQuoteBlock(`${one.text}my reply`, "c")!;
    expect(two.text).toBe("> a\n>\n> b\n\nmy reply\n\n> c\n\n");
  });

  it("ignores empty selections", () => {
    expect(appendQuoteBlock("x", "  \n")).toBeNull();
    expect(formatQuoteBlock("\r\nx\r\n")).toBe("> x");
  });
});

describe("Enter inside a quote", () => {
  it("exits after the block onto a new normal line", () => {
    const text = "> a\n> b";
    const edit = resolveQuoteKeyEdit(key("Enter"), text, caret(2))!;
    expect(edit.text).toBe("> a\n> b\n\n");
    expect(edit.selection).toEqual(caret(9));
  });

  it("opens a line between the block and text that follows", () => {
    const text = "> a\n\nreply";
    const edit = resolveQuoteKeyEdit(key("Enter"), text, caret(3))!;
    expect(edit.text).toBe("> a\n\n\n\nreply");
    expect(edit.selection).toEqual(caret(5));
  });

  it("drops an empty trailing quote line on exit", () => {
    const edit = resolveQuoteKeyEdit(key("Enter"), "> a\n> ", caret(6))!;
    expect(edit.text).toBe("> a\n\n");
    expect(edit.selection).toEqual(caret(5));
  });

  it("turns a lone `>` back into an empty normal line", () => {
    expect(resolveQuoteKeyEdit(key("Enter"), ">", caret(1))).toEqual({
      text: "",
      selection: caret(0),
    });
    expect(resolveQuoteKeyEdit(key("Enter"), "hi\n>", caret(4))).toEqual({
      text: "hi\n",
      selection: caret(3),
    });
  });

  it("leaves Enter outside quotes and modified Enter to the composer", () => {
    expect(resolveQuoteKeyEdit(key("Enter"), "hello", caret(5))).toBeNull();
    expect(resolveQuoteKeyEdit(key("Enter", true), "hello", caret(5))).toBeNull();
    expect(resolveQuoteKeyEdit(key("Enter", false, true), "> a", caret(3))).toBeNull();
    expect(resolveQuoteKeyEdit(key("Enter"), "> a\n\nreply", caret(10))).toBeNull();
  });
});

describe("Shift+Enter inside a quote", () => {
  it("adds a line that stays in the quote", () => {
    const edit = resolveQuoteKeyEdit(key("Enter", true), "> ab", { start: 3, end: 4 })!;
    expect(edit.text).toBe("> a\n> ");
    expect(edit.selection).toEqual(caret(6));
  });
});

describe("Backspace at the start of a quote line", () => {
  it("removes the quote prefix", () => {
    expect(resolveQuoteKeyEdit(key("Backspace"), "x\n> ", caret(4))).toEqual({
      text: "x\n",
      selection: caret(2),
    });
    expect(resolveQuoteKeyEdit(key("Backspace"), "> hi", caret(2))).toEqual({
      text: "hi",
      selection: caret(0),
    });
  });

  it("deletes normally elsewhere", () => {
    expect(resolveQuoteKeyEdit(key("Backspace"), "> hi", caret(3))).toBeNull();
    expect(resolveQuoteKeyEdit(key("Backspace"), "> hi", caret(0))).toBeNull();
    expect(resolveQuoteKeyEdit(key("Backspace"), "hi", caret(1))).toBeNull();
  });
});

describe("splitQuoteSegments", () => {
  it("alternates quotes and replies without separator blank lines", () => {
    expect(
      splitQuoteSegments("> The change\n> spans two lines\n\nOk.\n\n>testing\n\nWhy?"),
    ).toEqual([
      { quote: true, text: "The change\nspans two lines" },
      { quote: false, text: "Ok." },
      { quote: true, text: "testing" },
      { quote: false, text: "Why?" },
    ]);
  });

  it("keeps blank lines inside a quote and plain text untouched", () => {
    expect(splitQuoteSegments("> a\n>\n> b")).toEqual([{ quote: true, text: "a\n\nb" }]);
    expect(splitQuoteSegments("just text\n\nmore")).toEqual([
      { quote: false, text: "just text\n\nmore" },
    ]);
    expect(splitQuoteSegments("a > b")).toEqual([{ quote: false, text: "a > b" }]);
  });
});

describe("display/model caret mapping", () => {
  const lines = toQuoteDisplayLines("> ab\nxy\n>c");

  it("maps visible columns past hidden prefixes", () => {
    expect(modelOffsetFromDisplay(lines, 0, 0)).toBe(2);
    expect(modelOffsetFromDisplay(lines, 0, 2)).toBe(4);
    expect(modelOffsetFromDisplay(lines, 1, 1)).toBe(6);
    expect(modelOffsetFromDisplay(lines, 2, 1)).toBe(10);
  });

  it("maps model offsets back, snapping out of prefixes", () => {
    expect(displayFromModelOffset(lines, 0)).toEqual({ lineIndex: 0, column: 0 });
    expect(displayFromModelOffset(lines, 3)).toEqual({ lineIndex: 0, column: 1 });
    expect(displayFromModelOffset(lines, 5)).toEqual({ lineIndex: 1, column: 0 });
    expect(displayFromModelOffset(lines, 9)).toEqual({ lineIndex: 2, column: 0 });
    expect(displayFromModelOffset(lines, 10)).toEqual({ lineIndex: 2, column: 1 });
  });

  it("splices text at a selection", () => {
    expect(spliceText("abcd", { start: 3, end: 1 }, "\n")).toEqual({
      text: "a\nd",
      selection: caret(2),
    });
  });
});

describe("repeated replies", () => {
  it("always ends with an empty typing line after the last quote, text intact", () => {
    let text = "";
    for (const picked of ["The change should land", "anchor behavior", "updates and where"]) {
      const edit = appendQuoteBlock(text, picked)!;
      expect(edit.selection).toEqual(caret(edit.text.length));
      text = edit.text;
    }
    expect(text).toBe("> The change should land\n\n> anchor behavior\n\n> updates and where\n\n");
    const lines = toQuoteDisplayLines(text);
    expect(lines.at(-1)).toEqual({ prefix: "", body: "", quote: false });
    expect(lines.filter((line) => line.quote).map((line) => line.body)).toEqual([
      "The change should land",
      "anchor behavior",
      "updates and where",
    ]);
    expect(displayFromModelOffset(lines, text.length)).toEqual({
      lineIndex: lines.length - 1,
      column: 0,
    });
  });
});
