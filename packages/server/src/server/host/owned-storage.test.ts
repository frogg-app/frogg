import { existsSync, mkdirSync, mkdtempSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { OwnedStorageService } from "./owned-storage.js";
import type { WorktreeEntry, WorktreeInventory, WorktreeOwner } from "./worktree-inventory.js";

let root: string;
let froggHome: string;
let tmpRoot: string;

function write(file: string, bytes: number, ageMs = 0): void {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, "x".repeat(bytes));
  const when = new Date(Date.now() - ageMs);
  utimesSync(file, when, when);
  utimesSync(path.dirname(file), when, when);
}

function service(): OwnedStorageService {
  return new OwnedStorageService({
    froggHome,
    tmpRoot,
    homeDir: path.join(root, "home"),
    logger: pino({ level: "silent" }),
  });
}

beforeEach(() => {
  root = mkdtempSync(path.join(os.tmpdir(), "owned-storage-test-"));
  froggHome = path.join(root, "frogg-home");
  tmpRoot = path.join(root, "tmp");
  mkdirSync(froggHome);
  mkdirSync(tmpRoot);
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

describe("OwnedStorageService", () => {
  it("sizes categories and marks only safe ones cleanable", async () => {
    write(path.join(froggHome, "daemon.log"), 10);
    write(path.join(froggHome, "20260101-0000-01-daemon.log"), 20);
    write(path.join(froggHome, "agents", "a", "timeline.json"), 30);
    write(path.join(froggHome, "worktrees", "p", "w", "file"), 40);

    const report = await service().list();
    const byId = new Map(report.categories.map((c) => [c.id, c]));
    expect(byId.get("logs")).toMatchObject({ bytes: 30, cleanable: true, reclaimableBytes: 20 });
    expect(byId.get("agents")).toMatchObject({
      bytes: 30,
      cleanable: false,
      reclaimableBytes: null,
    });
    expect(byId.get("worktrees")).toMatchObject({
      bytes: 40,
      cleanable: true,
      reclaimableBytes: 0,
    });
    expect(byId.get("models")).toMatchObject({ cleanable: false });
    expect(byId.get("daemon_versions")).toMatchObject({ exists: false, path: null });
  });

  it("rejects cleanup of size-only and unknown categories", async () => {
    write(path.join(froggHome, "worktrees", "p", "w", "file"), 40);
    await expect(service().cleanup("models")).rejects.toThrow(/not cleanable/);
    await expect(service().cleanup("../etc")).rejects.toThrow(/not cleanable/);
    expect(existsSync(path.join(froggHome, "worktrees", "p", "w", "file"))).toBe(true);
  });

  it("only removes git worktrees the inventory reports stale", async () => {
    write(path.join(froggHome, "worktrees", "p", "w", "file"), 40);
    await expect(service().cleanup("worktrees")).resolves.toMatchObject({ removedCount: 0 });
    expect(existsSync(path.join(froggHome, "worktrees", "p", "w", "file"))).toBe(true);
  });

  it("cleans rotated logs but keeps the live log", async () => {
    write(path.join(froggHome, "daemon.log"), 10);
    write(path.join(froggHome, "20260101-0000-01-daemon.log"), 20);
    write(path.join(froggHome, "daemon.log.3"), 5);
    write(path.join(froggHome, "notes-daemon.log"), 7);

    const result = await service().cleanup("logs");
    expect(result).toEqual({ categoryId: "logs", bytesFreed: 25, removedCount: 2 });
    expect(existsSync(path.join(froggHome, "daemon.log"))).toBe(true);
    expect(existsSync(path.join(froggHome, "notes-daemon.log"))).toBe(true);
  });

  it("cleans only stale temp debris, not a live owner's", async () => {
    const dead = path.join(tmpRoot, "frogg-attachments-999999-abc123");
    const mine = path.join(tmpRoot, `frogg-attachments-${process.pid}-abc123`);
    write(path.join(dead, "a.png"), 50, 60 * 60 * 1000);
    write(path.join(mine, "b.png"), 60, 60 * 60 * 1000);

    const storage = service();
    const temp = (await storage.list()).categories.find((c) => c.id === "temp");
    expect(temp).toMatchObject({ bytes: 110, reclaimableBytes: 50 });

    const result = await storage.cleanup("temp");
    expect(result.bytesFreed).toBe(50);
    expect(existsSync(dead)).toBe(false);
    expect(existsSync(mine)).toBe(true);
  });

  it("counts registered agent worktrees with the external ones and cleans both", async () => {
    const entry = (owner: WorktreeOwner, bytes: number): WorktreeEntry => ({
      path: path.join(root, owner),
      repoRoot: root,
      owner,
      agentId: owner === "agent" ? "agent-1" : null,
      branch: null,
      locked: false,
      missing: false,
      dirty: false,
      merged: true,
      referenced: false,
      lastActivityAt: 0,
      bytes,
      stale: true,
    });
    const cleaned: Array<readonly WorktreeOwner[] | undefined> = [];
    const worktreeInventory = {
      list: async () => [entry("frogg", 1), entry("agent", 10), entry("external", 100)],
      removeStale: async (owners?: readonly WorktreeOwner[]) => {
        cleaned.push(owners);
        return { bytesFreed: 0, removed: [] };
      },
    } as unknown as WorktreeInventory;
    const storage = new OwnedStorageService({
      froggHome,
      tmpRoot,
      homeDir: path.join(root, "home"),
      worktreeInventory,
      logger: pino({ level: "silent" }),
    });

    const report = await storage.list();
    expect(report.categories.find((c) => c.id === "agent_worktrees")).toMatchObject({
      bytes: 110,
      entryCount: 2,
      reclaimableBytes: 110,
    });
    await storage.cleanup("agent_worktrees");
    expect(cleaned).toEqual([["agent", "external"]]);
  });

  it("caches the report until refresh or cleanup", async () => {
    const storage = service();
    const first = await storage.list();
    write(path.join(froggHome, "uploads", "f"), 9);
    expect(await storage.list()).toBe(first);
    const refreshed = await storage.list({ refresh: true });
    expect(refreshed.categories.find((c) => c.id === "uploads")?.bytes).toBe(9);
  });
});
