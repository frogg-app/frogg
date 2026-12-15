import { describe, expect, it } from "vitest";
import { addTurnUsage, sanitizeSessionUsage, toWireSessionUsage } from "./session-usage.js";

describe("session usage", () => {
  it("sums tokens across turns", () => {
    let s = addTurnUsage(undefined, { inputTokens: 100, cachedInputTokens: 40, outputTokens: 10 });
    s = addTurnUsage(s, { inputTokens: 50, outputTokens: 5 });
    expect(s).toMatchObject({
      inputTokens: 150,
      cachedInputTokens: 40,
      outputTokens: 15,
      turns: 2,
    });
    expect(s.totalCostUsd).toBeUndefined();
  });

  it("counts a running cost once and survives a provider restart", () => {
    let s = addTurnUsage(undefined, { totalCostUsd: 0.1 });
    s = addTurnUsage(s, { totalCostUsd: 0.25 });
    expect(s.totalCostUsd).toBeCloseTo(0.25);
    // The provider process restarted: its running figure starts over.
    s = addTurnUsage(s, { totalCostUsd: 0.05 });
    expect(s.totalCostUsd).toBeCloseTo(0.3);
    s = addTurnUsage(s, { totalCostUsd: 0.07 });
    expect(s.totalCostUsd).toBeCloseTo(0.32);
  });

  it("ignores junk and counts a turn with no figures", () => {
    const s = addTurnUsage(undefined, { inputTokens: Number.NaN, outputTokens: -3 });
    expect(s).toMatchObject({ inputTokens: 0, outputTokens: 0, turns: 1 });
  });

  it("keeps the running cost off the wire", () => {
    const s = addTurnUsage(undefined, { inputTokens: 1, totalCostUsd: 0.5 });
    expect(toWireSessionUsage(s)).toEqual({
      inputTokens: 1,
      cachedInputTokens: 0,
      outputTokens: 0,
      totalCostUsd: 0.5,
      turns: 1,
    });
    expect(sanitizeSessionUsage({ inputTokens: 3 })).toBeUndefined();
    expect(sanitizeSessionUsage(s)?.lastReportedCostUsd).toBe(0.5);
  });
});
