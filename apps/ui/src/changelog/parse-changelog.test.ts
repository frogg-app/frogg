import { describe, expect, it } from "vitest";
import { findChangelogEntry, parseChangelog } from "./parse-changelog";

const SAMPLE = `# Changelog

## Unreleased

- **New thing.** Coming soon.

## 1.6.4 — 2026-09-27

- **Fix.** Android build.

## 1.6.2-beta.1 — 2026-09-27

- Beta notes.

## Not a version

ignored

## 1.0.0
`;

describe("parseChangelog", () => {
  it("reads Unreleased and versioned sections newest first, skipping empty and unknown ones", () => {
    expect(parseChangelog(SAMPLE)).toEqual([
      { version: null, date: null, notes: "- **New thing.** Coming soon." },
      {
        version: "1.6.4",
        date: "2026-09-27",
        notes: "- **Fix.** Android build.",
      },
      { version: "1.6.2-beta.1", date: "2026-09-27", notes: "- Beta notes." },
    ]);
  });

  it("finds a version exactly, with or without a v prefix", () => {
    const entries = parseChangelog(SAMPLE);
    expect(findChangelogEntry(entries, "v1.6.4")).toEqual({
      entry: entries[1],
      exact: true,
    });
  });

  it("falls back to Unreleased for a version without its own section", () => {
    const entries = parseChangelog(SAMPLE);
    expect(findChangelogEntry(entries, "1.7.3-beta.4")).toEqual({
      entry: entries[0],
      exact: false,
    });
    expect(findChangelogEntry(entries.slice(1), "9.9.9")).toBeNull();
  });
});

describe("parseChangelog soft wraps", () => {
  it("joins hard-wrapped prose and list continuations, keeping blocks and code fences", () => {
    const [entry] = parseChangelog(
      [
        "## 1.0.0 — 2026-01-01",
        "",
        "- **One.** First line",
        "  continues here.",
        "- Two.",
        "",
        "```",
        "a",
        "b",
        "```",
      ].join("\n"),
    );
    expect(entry?.notes).toBe(
      ["- **One.** First line continues here.", "- Two.", "", "```", "a", "b", "```"].join("\n"),
    );
  });
});

describe("parseChangelog nested bullets", () => {
  it("keeps an indented sub-point as its own nested item", () => {
    const [entry] = parseChangelog(
      ["## 1.6.14-next.53 — 2026-12-12", "", "- Claude connector.", "  - Also from the CLI."].join(
        "\n",
      ),
    );
    expect(entry?.notes).toBe("- Claude connector.\n  - Also from the CLI.");
  });
});
