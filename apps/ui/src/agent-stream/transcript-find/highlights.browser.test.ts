import { afterEach, describe, expect, it } from "vitest";
import {
  clearTranscriptFindHighlights,
  findTextRangesIn,
  setFindHighlightRanges,
  setTranscriptFindHighlights,
  supportsTranscriptFindHighlights,
} from "./highlights.web";

const MATCH = "frogg-transcript-find";
const CURRENT = "frogg-transcript-find-current";

function mount(html: string): HTMLElement {
  const root = document.createElement("div");
  root.innerHTML = html;
  document.body.append(root);
  return root;
}

function marked(name: string): string[] {
  const highlight = CSS.highlights.get(name);
  return highlight ? [...highlight].map((range) => range.toString()) : [];
}

afterEach(() => {
  clearTranscriptFindHighlights("a");
  clearTranscriptFindHighlights("b");
  document.body.innerHTML = "";
});

describe("transcript find highlights", () => {
  it("is supported by the browser the tests and the desktop app run on", () => {
    expect(supportsTranscriptFindHighlights()).toBe(true);
  });

  it("marks matches across inline formatting and sets the current row apart", () => {
    const root = mount(`
      <div data-history-row-id="row-1"><p>Fix the <strong>par</strong>ser now</p></div>
      <div data-history-row-id="row-2"><p>Parser fixed. parser tests pass.</p></div>
      <div data-testid="not-a-row">parser</div>
    `);

    setTranscriptFindHighlights({ instanceId: "a", root, query: "parser", currentRowId: "row-2" });

    expect(marked(MATCH)).toEqual(["parser"]);
    expect(marked(CURRENT)).toEqual(["Parser", "parser"]);
  });

  it("keeps two panes' matches and drops only the closed one", () => {
    const left = mount(`<div data-history-row-id="l">alpha</div>`);
    const right = mount(`<div data-history-row-id="r">alpha beta</div>`);

    setTranscriptFindHighlights({
      instanceId: "a",
      root: left,
      query: "alpha",
      currentRowId: null,
    });
    setTranscriptFindHighlights({
      instanceId: "b",
      root: right,
      query: "beta",
      currentRowId: null,
    });
    expect(marked(MATCH)).toEqual(["alpha", "beta"]);

    clearTranscriptFindHighlights("a");
    expect(marked(MATCH)).toEqual(["beta"]);
  });

  it("marks ranges found over a whole document with one set apart as current", () => {
    const root = mount(`<h1>Find <em>me</em></h1><p>find me again, FIND ME</p>`);
    const ranges = findTextRangesIn(root, "find me");
    expect(ranges.map((range) => range.toString())).toEqual(["Find me", "find me", "FIND ME"]);

    setFindHighlightRanges({
      instanceId: "a",
      matches: [ranges[0] as Range, ranges[2] as Range],
      current: [ranges[1] as Range],
    });
    expect(marked(MATCH)).toEqual(["Find me", "FIND ME"]);
    expect(marked(CURRENT)).toEqual(["find me"]);
  });
});
