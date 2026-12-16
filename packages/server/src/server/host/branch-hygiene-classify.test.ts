import { describe, expect, test } from "vitest";
import {
  classifyBranch,
  classifyWorktree,
  countItems,
  isProtectedBranch,
  parseRefs,
} from "./branch-hygiene-classify.js";

const DAY = 24 * 60 * 60 * 1000;
const now = Date.UTC(2026, 11, 16);
const base = { kind: "local" as const, at: now - DAY, mergedInto: null, openPr: false };

describe("branch hygiene classification", () => {
  test("protects long-lived branches and prefixes", () => {
    for (const b of ["main", "frogg-next", "stable", "release/1.7", "archive/x", "backup/y"]) {
      expect(isProtectedBranch(b)).toBe(true);
    }
    expect(isProtectedBranch("trunk", ["trunk"])).toBe(true);
    expect(isProtectedBranch("feat/x")).toBe(false);
    expect(
      classifyBranch({ ...base, branch: "release/1", mergedInto: "main" }, { now }),
    ).toMatchObject({ category: "protected", cleanable: false });
  });

  test("active wins over merged when checked out, in review or used by an agent", () => {
    expect(
      classifyBranch({ ...base, branch: "a", mergedInto: "main", checkedOut: true }, { now })
        .category,
    ).toBe("active");
    expect(
      classifyBranch({ ...base, branch: "a", mergedInto: "main", openPr: true }, { now }).category,
    ).toBe("active");
    expect(classifyBranch({ ...base, branch: "a", liveAgent: true }, { now }).category).toBe(
      "active",
    );
  });

  test("merged, gone and stale are cleanable", () => {
    expect(
      classifyBranch({ ...base, branch: "a", mergedInto: "origin/main" }, { now }),
    ).toMatchObject({
      id: "local:a",
      category: "merged",
      reason: "patch in origin/main",
      cleanable: true,
    });
    expect(classifyBranch({ ...base, branch: "a", gone: true }, { now }).category).toBe("gone");
    expect(classifyBranch({ ...base, branch: "a", at: now - 40 * DAY }, { now }).category).toBe(
      "stale",
    );
    expect(classifyBranch({ ...base, branch: "a", at: now - 10 * DAY }, { now }).category).toBe(
      "active",
    );
  });

  test("no PR data disables the age rule; gone applies to local only", () => {
    expect(
      classifyBranch({ ...base, branch: "a", at: now - 90 * DAY, openPr: null }, { now }).category,
    ).toBe("active");
    expect(
      classifyBranch(
        { ...base, kind: "remote", remote: "origin", branch: "a", gone: true },
        { now },
      ),
    ).toMatchObject({ id: "remote:origin/a", name: "origin/a", category: "active" });
  });

  test("worktrees", () => {
    const wt = {
      path: "/w/a",
      branch: "a",
      locked: false,
      missing: false,
      dirty: false,
      merged: false,
      referenced: false,
      stale: false,
      lastActivityAt: now,
    };
    expect(classifyWorktree({ ...wt, merged: true })).toMatchObject({
      id: "worktree:/w/a",
      category: "merged",
      cleanable: true,
    });
    expect(classifyWorktree({ ...wt, merged: true, dirty: true }).category).toBe("active");
    expect(classifyWorktree({ ...wt, merged: true, referenced: true }).category).toBe("active");
    expect(classifyWorktree({ ...wt, stale: true, locked: true }).category).toBe("protected");
    expect(classifyWorktree({ ...wt, missing: true }).category).toBe("gone");
    expect(classifyWorktree({ ...wt, stale: true }).category).toBe("stale");
  });

  test("counts and ref parsing", () => {
    const items = [
      classifyBranch({ ...base, branch: "a", mergedInto: "main" }, { now }),
      classifyWorktree({
        path: "/w",
        branch: null,
        locked: false,
        missing: true,
        dirty: false,
        merged: false,
        referenced: false,
        stale: false,
        lastActivityAt: 0,
      }),
    ];
    expect(countItems(items)).toEqual({
      merged: 1,
      gone: 1,
      stale: 0,
      active: 0,
      protected: 0,
      worktrees: 1,
    });
    expect(parseRefs("a\t100\t[gone]\nb\t200\t\n")).toEqual([
      { name: "a", at: 100_000, gone: true },
      { name: "b", at: 200_000, gone: false },
    ]);
  });
});
