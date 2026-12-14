import { describe, expect, it } from "vitest";
import { findTextRanges, resolveMatchIndex, stepMatchIndex } from "./model";

const match = (seqStart: number, seqEnd = seqStart) => ({ seqStart, seqEnd, occurrences: 1 });

describe("findTextRanges", () => {
  it("finds every case-insensitive occurrence without overlap", () => {
    expect(findTextRanges("Parser, parser; PARSER", "parser")).toEqual([
      { start: 0, end: 6 },
      { start: 8, end: 14 },
      { start: 16, end: 22 },
    ]);
    expect(findTextRanges("aaaa", "aa")).toEqual([
      { start: 0, end: 2 },
      { start: 2, end: 4 },
    ]);
  });

  it("treats the query as literal text, not a pattern", () => {
    expect(findTextRanges("a.b axb (a.b)", "(a.b)")).toEqual([{ start: 8, end: 13 }]);
  });
});

describe("resolveMatchIndex", () => {
  it("starts a fresh search at the newest match", () => {
    expect(resolveMatchIndex({ matches: [match(1), match(5), match(9)], previous: null })).toBe(2);
    expect(resolveMatchIndex({ matches: [], previous: null })).toBeNull();
  });

  it("stays on the current message when a refresh grows a merged reply", () => {
    const matches = [match(1), match(5, 8), match(12)];
    expect(resolveMatchIndex({ matches, previous: match(5, 6) })).toBe(1);
  });

  it("falls back to the newest match when the current message no longer matches", () => {
    expect(resolveMatchIndex({ matches: [match(1), match(12)], previous: match(5) })).toBe(1);
  });
});

describe("stepMatchIndex", () => {
  it("wraps both ways", () => {
    expect(stepMatchIndex(0, -1, 3)).toBe(2);
    expect(stepMatchIndex(2, 1, 3)).toBe(0);
    expect(stepMatchIndex(1, -1, 3)).toBe(0);
    expect(stepMatchIndex(null, -1, 3)).toBe(2);
    expect(stepMatchIndex(null, 1, 0)).toBeNull();
  });
});
