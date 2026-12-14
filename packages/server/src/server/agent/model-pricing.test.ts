import { describe, expect, it } from "vitest";

import {
  estimateContextReadCostUsd,
  estimateUsageCostUsd,
  getModelPrice,
} from "./model-pricing.js";

describe("getModelPrice", () => {
  it("knows Claude model ids in their usual spellings", () => {
    expect(getModelPrice("claude", "claude-opus-5-5")?.label).toBe("Opus 5.5");
    expect(getModelPrice("claude", "claude-opus-4-8[1m]")?.label).toBe("Opus 4.8");
    expect(getModelPrice("claude-acp", "claude-sonnet-4-6-20260101")?.label).toBe("Sonnet 4.6");
  });

  it("trusts family aliases only on the claude provider", () => {
    expect(getModelPrice("claude", "haiku")?.label).toBe("Haiku 5.5");
    expect(getModelPrice("opencode", "haiku")).toBeUndefined();
  });

  it("leaves unknown models unpriced", () => {
    expect(getModelPrice("codex", "gpt-5.6")).toBeUndefined();
    expect(getModelPrice("claude", undefined)).toBeUndefined();
  });
});

describe("estimates", () => {
  it("prices a warm re-read at the cache-read rate and a cold one at the one-hour write rate", () => {
    const opus = getModelPrice("claude", "opus")!;
    expect(estimateContextReadCostUsd(opus, 90_000)).toEqual({ warm: 0.018, cold: 0.72 });
  });

  it("switches Haiku 5.5 to its long-context price above 100k tokens", () => {
    const haiku = getModelPrice("claude", "claude-haiku-5-5")!;
    expect(estimateContextReadCostUsd(haiku, 200_000).cold).toBe(0.2);
  });

  it("prices usage from its uncached, cached and output tokens", () => {
    const sonnet = getModelPrice("claude", "claude-sonnet-5-5")!;
    expect(
      estimateUsageCostUsd(sonnet, {
        inputTokens: 1_000,
        cachedInputTokens: 1_000,
        outputTokens: 100,
      }),
    ).toBe(0.0011);
  });
});
