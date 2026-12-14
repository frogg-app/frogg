import { describe, expect, it } from "vitest";
import { addTurnUsage } from "./usage-totals.js";

describe("addTurnUsage", () => {
  it("sums tokens and counts turns", () => {
    const a = addTurnUsage(undefined, { inputTokens: 10, outputTokens: 2, cachedInputTokens: 4 });
    const b = addTurnUsage(a, { inputTokens: 5, outputTokens: 1 });
    expect(b).toMatchObject({ turns: 2, inputTokens: 15, outputTokens: 3, cachedInputTokens: 4 });
    expect(b.totalCostUsd).toBeUndefined();
  });

  it("adds each increase of a running cost once", () => {
    let t = addTurnUsage(undefined, { totalCostUsd: 0.5 });
    t = addTurnUsage(t, { totalCostUsd: 0.75 });
    expect(t.totalCostUsd).toBeCloseTo(0.75);
    t = addTurnUsage(t, {});
    expect(t.totalCostUsd).toBeCloseTo(0.75);
    // The provider restarted: its running figure starts again from zero.
    t = addTurnUsage(t, { totalCostUsd: 0.2 });
    expect(t.totalCostUsd).toBeCloseTo(0.95);
    expect(t.lastReportedCostUsd).toBe(0.2);
  });
});
