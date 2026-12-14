import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { projectDirNameFromCwd } from "../../agent/agent-storage.js";
import { leftoverFolders, removeEmptyFolders } from "./leftover-folders.js";

describe("leftover folders of a workspace delete", () => {
  let home: string;

  beforeEach(() => {
    home = mkdtempSync(path.join(os.tmpdir(), "frogg-leftover-"));
  });

  afterEach(() => {
    rmSync(home, { recursive: true, force: true });
  });

  it("lists the agents folder of each cwd and the worktree's project folder", () => {
    const worktreePath = path.join(home, "worktrees", "abc123", "feature");
    expect(
      leftoverFolders({
        agentsRoot: path.join(home, "agents"),
        agentCwds: [worktreePath, worktreePath],
        worktreesBaseRoot: path.join(home, "worktrees"),
        worktreePath,
      }),
    ).toEqual([
      path.join(home, "agents", projectDirNameFromCwd(worktreePath)),
      path.join(home, "worktrees", "abc123"),
    ]);
  });

  it("never lists the worktrees root or a folder outside it", () => {
    const options = {
      agentsRoot: path.join(home, "agents"),
      agentCwds: [],
      worktreesBaseRoot: path.join(home, "worktrees"),
    };
    expect(
      leftoverFolders({
        ...options,
        worktreePath: path.join(home, "worktrees", "abc123"),
      }),
    ).toEqual([]);
    expect(leftoverFolders({ ...options, worktreePath: "/repo/.worktrees/feature" })).toEqual([]);
    expect(leftoverFolders({ ...options, worktreePath: null })).toEqual([]);
  });

  it("removes only empty folders and ignores missing ones", async () => {
    const empty = path.join(home, "empty");
    const used = path.join(home, "used");
    mkdirSync(empty);
    mkdirSync(used);
    writeFileSync(path.join(used, "other.json"), "{}");

    const failures = await removeEmptyFolders([empty, used, path.join(home, "missing")]);

    expect(failures).toEqual([]);
    expect(existsSync(empty)).toBe(false);
    expect(existsSync(path.join(used, "other.json"))).toBe(true);
  });
});
