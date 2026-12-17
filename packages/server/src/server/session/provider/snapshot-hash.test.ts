import { describe, expect, it } from "vitest";

import { canonicalSnapshotJson, snapshotHashInput } from "./snapshot-hash.js";

describe("canonicalSnapshotJson", () => {
  it("sorts keys at every depth and drops undefined members", () => {
    expect(
      canonicalSnapshotJson({ b: 1, a: [{ d: "x", c: undefined, e: null }], f: 1.5, g: "é\n" }),
    ).toBe('{"a":[{"d":"x","e":null}],"b":1,"f":1.5,"g":"é\\n"}');
  });

  it("matches the Rust daemon's hash input for a known snapshot", () => {
    // Same fixture as apps/daemon-rs agents::tests::canonical_json_matches_node.
    expect(
      canonicalSnapshotJson({
        thinkingSets: [{ options: [{ id: "low", label: "Low" }], defaultOptionId: "low" }],
        entries: [{ provider: "codex", status: "ready", models: [{ id: "a", thinkingSet: 0 }] }],
      }),
    ).toBe(
      '{"entries":[{"models":[{"id":"a","thinkingSet":0}],"provider":"codex","status":"ready"}],"thinkingSets":[{"defaultOptionId":"low","options":[{"id":"low","label":"Low"}]}]}',
    );
  });
});

describe("snapshotHashInput", () => {
  it("leaves fetchedAt out", () => {
    const input = snapshotHashInput({
      entries: [{ provider: "claude", fetchedAt: "2026-01-01T00:00:00.000Z", status: "ready" }],
      thinkingSets: [],
    });
    expect(canonicalSnapshotJson(input)).toBe(
      '{"entries":[{"provider":"claude","status":"ready"}],"thinkingSets":[]}',
    );
  });
});
