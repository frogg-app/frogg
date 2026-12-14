import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { NativeUploadScanResult } from "../agent/agent-sdk-types.js";
import { UploadRebuildService, type UploadRebuildAgent } from "./upload-rebuild.js";
import { UploadReferenceStore } from "./upload-references.js";

describe("UploadRebuildService", () => {
  let home: string;
  let store: UploadReferenceStore;
  let agents: UploadRebuildAgent[];
  let scans: Map<string, NativeUploadScanResult>;

  const uploadsRoot = () => path.join(home, "uploads");
  const upload = (id: string) => {
    mkdirSync(path.join(uploadsRoot(), id), { recursive: true });
    writeFileSync(path.join(uploadsRoot(), id, `${id}.txt`), "data");
  };
  const exists = (id: string) => existsSync(path.join(uploadsRoot(), id));
  const newStore = () =>
    new UploadReferenceStore({ froggHome: home, logger: pino({ level: "silent" }) });
  const service = () =>
    new UploadRebuildService({
      store,
      uploadsRoot: uploadsRoot(),
      listAgents: async () => agents,
      scanProviders: async () => scans,
    });

  beforeEach(async () => {
    home = mkdtempSync(path.join(os.tmpdir(), "frogg-upload-rebuild-"));
    // Uploads from before tracking existed.
    for (const id of ["upload_sent", "upload_foreign", "upload_unused", "upload_draft"]) upload(id);
    store = newStore();
    await store.start();
    agents = [{ id: "agent-1", title: "Fix login", provider: "claude", sessionIds: ["s-1"] }];
    scans = new Map([
      [
        "claude",
        {
          mentions: [
            { uploadId: "upload_sent", sessionId: "s-1" },
            { uploadId: "upload_foreign", sessionId: "s-not-ours" },
          ],
          errors: [],
        },
      ],
    ]);
    // A device's draft holds one of them.
    await store.syncDeviceDrafts({ key: "dev-1", label: "Laptop" }, ["upload_draft"]);
  });

  afterEach(() => {
    rmSync(home, { recursive: true, force: true });
  });

  it("plans by what holds each upload; nothing is deleted by age", async () => {
    const plan = await service().plan();
    expect(plan.mode).toBe("backfill");
    expect(Object.fromEntries(plan.uploads.map((entry) => [entry.uploadId, entry.status]))).toEqual(
      {
        upload_draft: "draft",
        upload_foreign: "unknown",
        upload_sent: "conversation",
        upload_unused: "reclaimable",
      },
    );
    expect(exists("upload_unused")).toBe(true);
  });

  it("applies: deletes only what nothing holds, and gives sent files to their agent", async () => {
    const { deletedUploadIds } = await service().apply({ acceptUnaudited: false });

    expect(deletedUploadIds).toEqual(["upload_unused"]);
    expect(exists("upload_unused")).toBe(false);
    for (const id of ["upload_sent", "upload_foreign", "upload_draft"])
      expect(exists(id)).toBe(true);
    // The backfilled claim now goes with its conversation.
    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_sent"]);
  });

  it("deletes nothing while an agent's conversations cannot be searched, unless accepted", async () => {
    agents.push({ id: "agent-acp", title: "Kimi run", provider: "kimi", sessionIds: ["k-1"] });

    const plan = await service().plan();
    expect(plan.unauditable).toEqual([
      expect.objectContaining({ agentId: "agent-acp", provider: "kimi" }),
    ]);
    expect((await service().apply({ acceptUnaudited: false })).deletedUploadIds).toEqual([]);
    expect(exists("upload_unused")).toBe(true);

    expect((await service().apply({ acceptUnaudited: true })).deletedUploadIds).toEqual([
      "upload_unused",
    ]);
  });

  it("treats a provider whose search had errors as unaudited", async () => {
    scans.set("claude", { mentions: [], errors: ["Cannot read x"] });

    const plan = await service().plan();
    expect(plan.unauditable.map((entry) => entry.agentId)).toEqual(["agent-1"]);
    expect(plan.scanErrors).toEqual(["claude: Cannot read x"]);
    expect((await service().apply({ acceptUnaudited: false })).deletedUploadIds).toEqual([]);
  });

  it("recovers an unreadable record without deleting anything", async () => {
    writeFileSync(path.join(home, "upload-references.json"), "{ broken");
    store = newStore();

    const { plan, deletedUploadIds } = await service().apply({ acceptUnaudited: true });

    expect(plan.mode).toBe("recovery");
    expect(plan.uploads.find((entry) => entry.uploadId === "upload_unused")?.status).toBe("kept");
    expect(deletedUploadIds).toEqual([]);
    expect(exists("upload_unused")).toBe(true);
    // Written again, readable, with the sent file credited to its agent.
    expect(
      JSON.parse(readFileSync(path.join(home, "upload-references.json"), "utf8")).version,
    ).toBe(3);
    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_sent"]);
  });

  it("keeps a file claimed between the plan and the apply", async () => {
    const rebuild = service();
    const plan = await rebuild.plan();
    expect(plan.uploads.find((entry) => entry.uploadId === "upload_unused")?.status).toBe(
      "reclaimable",
    );
    // A device lists it in its drafts before the person applies.
    await store.syncDeviceDrafts({ key: "dev-1", label: "Laptop" }, [
      "upload_draft",
      "upload_unused",
    ]);

    expect((await rebuild.apply({ acceptUnaudited: false })).deletedUploadIds).toEqual([]);
    expect(exists("upload_unused")).toBe(true);
  });
});
