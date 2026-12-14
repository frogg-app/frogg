import { describe, expect, it } from "vitest";
import { snapOffsetsToWords } from "./word-snap";

describe("snapOffsetsToWords", () => {
  const text = "The change should update in layout effects.";

  it("restores a first letter lost to where the drag started", () => {
    expect(snapOffsetsToWords(text, 1, 10)).toEqual({ start: 0, end: 10 });
    expect(snapOffsetsToWords(text, 20, 34)).toEqual({ start: 18, end: 34 });
  });

  it("finishes a word cut off at the end", () => {
    expect(snapOffsetsToWords(text, 28, 37)).toEqual({ start: 28, end: 42 });
  });

  it("leaves selections on word boundaries alone", () => {
    expect(snapOffsetsToWords(text, 0, 10)).toEqual({ start: 0, end: 10 });
    expect(snapOffsetsToWords(text, 4, 43)).toEqual({ start: 4, end: 43 });
  });
});
