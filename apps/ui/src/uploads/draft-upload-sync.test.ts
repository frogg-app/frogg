import { describe, expect, it, vi } from "vitest";
import {
  collectUploadedFileIds,
  countDraftsHoldingUpload,
  readDurableDraftUploadIds,
  syncDraftUploads,
  type DraftUploadSyncDeps,
} from "./draft-upload-sync";

const file = (id: string) => ({
  kind: "file",
  attachment: { type: "uploaded_file", id, fileName: "a.pdf", mimeType: "x", size: 1, path: "/p" },
});

function persisted(drafts: Record<string, unknown>): string {
  return JSON.stringify({ state: { drafts, createModalDraft: null }, version: 3 });
}

function deps(overrides: Partial<DraftUploadSyncDeps> = {}): DraftUploadSyncDeps {
  return {
    flush: vi.fn(async () => {}),
    readRaw: vi.fn(async () => persisted({})),
    hasHydrated: () => true,
    memoryUploadIds: () => [],
    ...overrides,
  };
}

describe("collectUploadedFileIds", () => {
  it("finds uploaded files wherever a draft format keeps them", () => {
    expect(
      collectUploadedFileIds({
        drafts: {
          "agent:host:a": {
            input: { text: "x", attachments: [file("upload_1"), file("upload_2")] },
          },
          // An older format with the attachment somewhere else entirely.
          legacy: { files: [{ type: "uploaded_file", id: "upload_3" }] },
        },
        createModalDraft: { input: { attachments: [file("upload_1")] } },
      }).sort(),
    ).toEqual(["upload_1", "upload_2", "upload_3"]);
  });
});

describe("readDurableDraftUploadIds", () => {
  it("reads durable storage after flushing this tab, not this tab's memory", async () => {
    const flush = vi.fn(async () => {});
    const ids = await readDurableDraftUploadIds(
      deps({
        flush,
        // Another tab attached upload_other; this tab's memory has not seen it.
        readRaw: async () => persisted({ d: { input: { attachments: [file("upload_other")] } } }),
        memoryUploadIds: () => [],
      }),
    );
    expect(flush).toHaveBeenCalled();
    expect(ids).toEqual(["upload_other"]);
  });

  it("sends nothing before this tab has loaded its drafts", async () => {
    const readRaw = vi.fn(async () => persisted({}));
    expect(await readDurableDraftUploadIds(deps({ hasHydrated: () => false, readRaw }))).toBeNull();
    expect(readRaw).not.toHaveBeenCalled();
  });

  it("sends nothing when storage cannot be read as drafts", async () => {
    expect(await readDurableDraftUploadIds(deps({ readRaw: async () => "{ broken" }))).toBeNull();
  });

  it("sends nothing when storage is empty but this tab still holds uploads", async () => {
    expect(
      await readDurableDraftUploadIds(
        deps({ readRaw: async () => null, memoryUploadIds: () => ["upload_1"] }),
      ),
    ).toBeNull();
  });

  it("reports no uploads when there are truly no drafts (cleared storage)", async () => {
    expect(await readDurableDraftUploadIds(deps({ readRaw: async () => null }))).toEqual([]);
  });
});

describe("syncDraftUploads", () => {
  it("sends the same complete list to every host that tracks draft uploads", async () => {
    const sync = vi.fn(async () => ({ error: null }));
    await syncDraftUploads(
      deps({ readRaw: async () => persisted({ d: { input: { attachments: [file("u1")] } } }) }),
      [
        { serverId: "a", syncUploadDrafts: sync },
        { serverId: "b", syncUploadDrafts: sync },
      ],
    );
    expect(sync).toHaveBeenCalledTimes(2);
    expect(sync).toHaveBeenCalledWith(["u1"]);
  });

  it("sends nothing at all when the list cannot be trusted", async () => {
    const sync = vi.fn(async () => ({ error: null }));
    await syncDraftUploads(deps({ hasHydrated: () => false }), [
      { serverId: "a", syncUploadDrafts: sync },
    ]);
    expect(sync).not.toHaveBeenCalled();
  });
});

describe("countDraftsHoldingUpload", () => {
  it("counts every draft holding the upload", () => {
    const drafts = {
      one: { input: { attachments: [file("u1")] } },
      two: { input: { attachments: [file("u1"), file("u2")] } },
    };
    expect(countDraftsHoldingUpload("u1", drafts)).toBe(2);
    expect(countDraftsHoldingUpload("u2", drafts)).toBe(1);
    expect(countDraftsHoldingUpload("u3", drafts)).toBe(0);
  });
});
