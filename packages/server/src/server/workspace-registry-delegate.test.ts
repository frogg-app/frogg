import { mkdtempSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { mkdir } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, describe, expect, it } from "vitest";

import { createRegistryWriteOutbox } from "./workspace-registry-delegate.js";
import {
  createPersistedWorkspaceRecord,
  FileBackedWorkspaceRegistry,
  type WorkspaceMutation,
} from "./workspace-registry.js";

const logger = pino({ level: "silent" });

function record(workspaceId: string, title: string | null = null) {
  return createPersistedWorkspaceRecord({
    workspaceId,
    projectId: "p1",
    cwd: `/w/${workspaceId}`,
    kind: "directory",
    displayName: workspaceId,
    title,
    createdAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-01T00:00:00.000Z",
  });
}

describe("registry write outbox", () => {
  it("resolves write-behind before the front polls, then waits for its ack", async () => {
    const outbox = createRegistryWriteOutbox({ ackTimeoutMs: 1_000 });
    await outbox.submit("workspaces", { upserts: [1], removes: [] });
    const first = await outbox.take(0, 0);
    expect(first.map((write) => write.seq)).toEqual([1]);

    let settled = false;
    const pending = outbox
      .submit("projects", { upserts: [], removes: ["x"] })
      .then(() => (settled = true));
    const second = await outbox.take(1, 0);
    expect(second).toEqual([{ seq: 2, file: "projects", upserts: [], removes: ["x"] }]);
    await Promise.resolve();
    expect(settled).toBe(false);
    outbox.ack(2, null);
    await pending;
    expect(await outbox.take(2, 0)).toEqual([]);
  });

  it("rejects with the front's error and on timeout", async () => {
    const outbox = createRegistryWriteOutbox({ ackTimeoutMs: 20 });
    await outbox.take(0, 0);
    const failed = outbox.submit("workspaces", { upserts: [], removes: [] });
    outbox.ack(1, "disk full");
    await expect(failed).rejects.toThrow("disk full");
    await expect(outbox.submit("workspaces", { upserts: [], removes: [] })).rejects.toThrow(
      /timed out/,
    );
  });

  it("wakes a waiting poll", async () => {
    const outbox = createRegistryWriteOutbox();
    const poll = outbox.take(0, 5_000);
    void outbox.submit("workspaces", { upserts: [], removes: ["a"] });
    expect((await poll).map((write) => write.seq)).toEqual([1]);
  });
});

describe("delegated workspace registry", () => {
  let dir: string | null = null;
  afterEach(() => {
    if (dir) rmSync(dir, { recursive: true, force: true });
    dir = null;
  });

  it("hands record changes to the writer and never writes the file", async () => {
    dir = mkdtempSync(path.join(os.tmpdir(), "registry-delegate-"));
    const file = path.join(dir, "workspaces.json");
    const handed: unknown[] = [];
    const registry = new FileBackedWorkspaceRegistry(file, logger, {
      persistChanges: async (changes) => {
        handed.push(changes);
      },
    });
    await registry.upsert(record("a"));
    await registry.upsert(record("b"));
    await registry.update("a", (existing) => ({ ...existing, title: "T" }));
    await registry.remove("b");
    expect(existsSync(file)).toBe(false);
    expect(handed).toEqual([
      { upserts: [record("a")], removes: [] },
      { upserts: [record("b")], removes: [] },
      { upserts: [record("a", "T")], removes: [] },
      { upserts: [], removes: ["b"] },
    ]);
  });

  it("reloads another writer's changes and publishes them as mutations", async () => {
    dir = mkdtempSync(path.join(os.tmpdir(), "registry-delegate-"));
    const file = path.join(dir, "projects", "workspaces.json");
    await mkdir(path.dirname(file), { recursive: true });
    writeFileSync(file, JSON.stringify([record("a"), record("b")]));
    const registry = new FileBackedWorkspaceRegistry(file, logger, {
      persistChanges: async () => {},
    });
    await registry.initialize();
    const mutations: WorkspaceMutation[] = [];
    registry.subscribeToMutations((mutation) => {
      mutations.push(mutation);
    });

    const archived = { ...record("b"), archivedAt: "2026-02-01T00:00:00.000Z" };
    writeFileSync(file, JSON.stringify([record("a", "New"), archived, record("c")]));
    await registry.reloadFromDisk();
    expect(mutations.map((m) => [m.kind, m.workspaceId])).toEqual([
      ["upsert", "a"],
      ["archive", "b"],
      ["upsert", "c"],
    ]);
    expect((await registry.get("a"))?.title).toBe("New");

    mutations.length = 0;
    writeFileSync(file, JSON.stringify([record("a", "New"), archived]));
    await registry.reloadFromDisk();
    expect(mutations.map((m) => [m.kind, m.workspaceId])).toEqual([["remove", "c"]]);
    await registry.reloadFromDisk();
    expect(mutations).toHaveLength(1);
  });
});
