import { describe, expect, it } from "vitest";
import type { CleanCutFailure } from "@frogg/client/internal/daemon-client";
import type { ProviderSnapshotEntry } from "@frogg/protocol/agent-types";
import { resolveCleanCutSummariserOptions } from "./clean-cut-failure";

function entry(overrides: Partial<ProviderSnapshotEntry>): ProviderSnapshotEntry {
  return { provider: "claude", status: "ready", enabled: true, ...overrides };
}

const claude = entry({
  label: "Claude",
  accounts: [
    { id: "peter", name: "Peter", authenticated: true },
    { id: "sam", name: "Sam", authenticated: true },
    { id: "lapsed", name: "Lapsed", authenticated: false },
  ],
});
const codex = entry({ provider: "codex", label: "Codex" });

function failure(overrides: Partial<CleanCutFailure> = {}): CleanCutFailure {
  return {
    code: "auth_expired",
    provider: "claude",
    providerAccountId: "peter",
    accountName: "Peter",
    message: "expired",
    ...overrides,
  };
}

describe("resolveCleanCutSummariserOptions", () => {
  it("offers the failed provider's other signed-in accounts first, then other providers", () => {
    const options = resolveCleanCutSummariserOptions([codex, claude], failure());
    expect(options.map((option) => option.summariser)).toEqual([
      { provider: "claude", providerAccountId: null },
      { provider: "claude", providerAccountId: "sam" },
      { provider: "codex", providerAccountId: null },
    ]);
  });

  it("excludes the default row when the default account failed", () => {
    const options = resolveCleanCutSummariserOptions(
      [claude],
      failure({ providerAccountId: null }),
    );
    expect(options.map((option) => option.summariser.providerAccountId)).toEqual(["peter", "sam"]);
  });

  it("skips disabled, hidden and not-ready providers", () => {
    const options = resolveCleanCutSummariserOptions(
      [
        entry({ provider: "a", enabled: false }),
        entry({ provider: "b", hidden: true }),
        entry({ provider: "c", status: "error" }),
      ],
      failure(),
    );
    expect(options).toEqual([]);
  });

  it("excludes a provider without accounts when it is the one that failed", () => {
    const options = resolveCleanCutSummariserOptions(
      [codex],
      failure({ provider: "codex", providerAccountId: null }),
    );
    expect(options).toEqual([]);
  });
});
