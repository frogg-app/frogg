import { describe, expect, it } from "vitest";
import {
  formatSessionCost,
  hasSessionSpend,
  sessionFiguresOf,
  sessionTokens,
} from "./session-figures";

describe("sessionFiguresOf", () => {
  const lastUsage = { inputTokens: 10, outputTokens: 2, totalCostUsd: 0.1 };

  it("prefers the whole session's totals", () => {
    const figures = sessionFiguresOf(lastUsage, {
      turns: 4,
      inputTokens: 900,
      cachedInputTokens: 400,
      cacheCreationInputTokens: 0,
      outputTokens: 100,
      totalCostUsd: 1.5,
    });
    expect(figures).toMatchObject({ wholeSession: true, turns: 4, costUsd: 1.5 });
    expect(sessionTokens(figures)).toBe(1000);
  });

  it("takes the running cost when the totals carry none", () => {
    const figures = sessionFiguresOf(lastUsage, {
      turns: 1,
      inputTokens: 10,
      cachedInputTokens: 0,
      cacheCreationInputTokens: 0,
      outputTokens: 2,
    });
    expect(figures.costUsd).toBe(0.1);
  });

  it("falls back to the last turn on an older daemon", () => {
    const figures = sessionFiguresOf(lastUsage, undefined);
    expect(figures).toMatchObject({ wholeSession: false, turns: null, costUsd: 0.1 });
    expect(sessionTokens(figures)).toBe(12);
  });

  it("reports nothing before the first turn", () => {
    expect(hasSessionSpend(sessionFiguresOf(undefined, undefined))).toBe(false);
  });
});

describe("formatSessionCost", () => {
  it("rounds to cents and floors tiny spend", () => {
    expect(formatSessionCost(0.004)).toBe("<$0.01");
    expect(formatSessionCost(0.42)).toBe("$0.42");
    expect(formatSessionCost(12.3)).toBe("$12.30");
    expect(formatSessionCost(0)).toBe("$0.00");
  });
});
