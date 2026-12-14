import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { createTestLogger } from "../../../test-utils/test-logger.js";
import { AgentStorage, type StoredAgentRecord } from "../agent-storage.js";
import {
  listAgentWorktrees,
  listRegisteredWorktrees,
  registerProviderWorktree,
  resolveWorktreeAgent,
  unregisterProviderWorktree,
} from "./index.js";

let root: string;
let repo: string;
let storage: AgentStorage;

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function record(id: string, overrides: Partial<StoredAgentRecord> = {}): StoredAgentRecord {
  return {
    id,
    provider: "claude",
    cwd: repo,
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: "2026-11-01T00:00:00.000Z",
    labels: {},
    lastStatus: "idle",
    config: null,
    ...overrides,
  };
}

beforeEach(async () => {
  root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "provider-worktrees-test-")));
  repo = path.join(root, "repo");
  mkdirSync(repo);
  git(repo, "init", "-q", "-b", "main");
  git(repo, "config", "user.email", "t@example.com");
  git(repo, "config", "user.name", "t");
  writeFileSync(path.join(repo, "a.txt"), "a");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");
  storage = new AgentStorage(path.join(root, "agents"), createTestLogger());
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

describe("provider worktree registration", () => {
  it("registers a worktree against the agent id with its branch and repository", async () => {
    await storage.upsert(record("agent-1"));
    const dir = path.join(root, "wt", "one");
    git(repo, "worktree", "add", "-q", "-b", "worktree-one", dir);

    const result = await registerProviderWorktree(storage, {
      agentId: "agent-1",
      path: dir,
      now: () => new Date("2026-11-17T00:00:00.000Z"),
    });

    expect(result).toEqual({
      agentId: "agent-1",
      worktree: {
        path: dir,
        branch: "worktree-one",
        repoRoot: repo,
        createdAt: "2026-11-17T00:00:00.000Z",
      },
    });
    expect(await listAgentWorktrees(storage, "agent-1")).toEqual([result.worktree]);
    expect(await listRegisteredWorktrees(storage)).toEqual([
      { agentId: "agent-1", live: true, worktree: result.worktree },
    ]);
  });

  it("finds the agent by provider session, preferring a live one", async () => {
    await storage.upsert(
      record("archived", {
        archivedAt: "2026-11-10T00:00:00.000Z",
        updatedAt: "2026-11-12T00:00:00.000Z",
        persistence: { provider: "claude", sessionId: "s-1" },
      }),
    );
    await storage.upsert(record("live", { persistence: { provider: "claude", sessionId: "s-1" } }));
    const dir = path.join(root, "wt", "two");
    git(repo, "worktree", "add", "-q", "--detach", dir);

    const result = await registerProviderWorktree(storage, {
      providerSessionId: "s-1",
      path: dir,
    });

    expect(result.agentId).toBe("live");
    expect(result.worktree).toMatchObject({ branch: null, providerSessionId: "s-1" });
  });

  it("resolves an explicit agent id before the provider session", async () => {
    await storage.upsert(record("a", { persistence: { provider: "claude", sessionId: "s-1" } }));
    await storage.upsert(record("b"));
    const resolved = await resolveWorktreeAgent(storage, {
      agentId: "b",
      providerSessionId: "s-1",
    });
    expect(resolved.id).toBe("b");
  });

  it("refuses unknown agents, missing registrants and non-git paths", async () => {
    await storage.upsert(record("agent-1"));
    await expect(
      registerProviderWorktree(storage, { agentId: "nope", path: repo }),
    ).rejects.toThrow(/No agent nope/);
    await expect(
      registerProviderWorktree(storage, { providerSessionId: "unknown", path: repo }),
    ).rejects.toThrow(/No agent has provider session unknown/);
    await expect(registerProviderWorktree(storage, { path: repo })).rejects.toThrow(/required/);
    const plain = path.join(root, "plain");
    mkdirSync(plain);
    await expect(
      registerProviderWorktree(storage, { agentId: "agent-1", path: plain }),
    ).rejects.toThrow(/not a git worktree/);
  });

  it("unregisters by the path as given, through a symlink, or once the directory is gone", async () => {
    await storage.upsert(record("agent-1"));
    const dir = path.join(root, "wt", "three");
    git(repo, "worktree", "add", "-q", "-b", "worktree-three", dir);
    const link = path.join(root, "link-three");
    symlinkSync(dir, link);
    await registerProviderWorktree(storage, { agentId: "agent-1", path: link });
    expect((await listAgentWorktrees(storage, "agent-1"))[0]?.path).toBe(dir);

    git(repo, "worktree", "remove", "--force", dir);
    const removed = await unregisterProviderWorktree(storage, { agentId: "agent-1", path: dir });
    expect(removed).toEqual({ agentId: "agent-1", removed: true });
    expect(await listAgentWorktrees(storage, "agent-1")).toEqual([]);
    expect(await unregisterProviderWorktree(storage, { agentId: "agent-1", path: dir })).toEqual({
      agentId: "agent-1",
      removed: false,
    });
  });
});
