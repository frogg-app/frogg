import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { AgentPromptInput } from "../agent/agent-sdk-types.js";
import { UploadReferenceStore } from "./upload-references.js";

describe("UploadReferenceStore", () => {
  let home: string;
  let store: UploadReferenceStore;

  function upload(id: string, fileName = "notes.txt"): { id: string; path: string } {
    const dir = path.join(home, "uploads", id);
    mkdirSync(dir, { recursive: true });
    const filePath = path.join(dir, fileName);
    writeFileSync(filePath, "contents");
    return { id, path: filePath };
  }

  function prompt(...uploads: Array<{ id: string; path: string }>): AgentPromptInput {
    return [
      { type: "text", text: "see attached" },
      ...uploads.map((file) => ({
        type: "uploaded_file" as const,
        id: file.id,
        fileName: path.basename(file.path),
        mimeType: "text/plain",
        size: 8,
        path: file.path,
      })),
    ];
  }

  function exists(id: string): boolean {
    return existsSync(path.join(home, "uploads", id));
  }

  beforeEach(async () => {
    home = mkdtempSync(path.join(os.tmpdir(), "frogg-upload-refs-"));
    store = new UploadReferenceStore({ froggHome: home, logger: pino({ level: "silent" }) });
    // Tracking begins before any upload exists, as on a daemon that has always tracked them.
    await store.trackingSince();
  });

  afterEach(() => {
    rmSync(home, { recursive: true, force: true });
  });

  it("deletes an upload only the deleted conversation sent", async () => {
    const own = upload("upload_a");
    await store.recordPrompt("agent-1", prompt(own));

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_a"]);
    expect(exists("upload_a")).toBe(false);
  });

  it("counts the uploads only the agents being deleted hold", async () => {
    const own = upload("upload_own");
    const shared = upload("upload_shared");
    const third = upload("upload_third");
    await store.recordPrompt("agent-1", prompt(own, shared));
    await store.recordPrompt("agent-2", prompt(shared));
    await store.recordPrompt("agent-3", prompt(third));

    expect(await store.countUploadsOnlyClaimedBy(new Set(["agent-1"]))).toBe(1);
    expect(await store.countUploadsOnlyClaimedBy(new Set(["agent-1", "agent-2"]))).toBe(2);
    expect(await store.countUploadsOnlyClaimedBy(new Set(["agent-9"]))).toBe(0);
  });

  it("keeps an upload another conversation also sent", async () => {
    const own = upload("upload_own");
    const shared = upload("upload_shared");
    await store.recordPrompt("agent-1", prompt(own, shared));
    await store.recordPrompt("agent-2", prompt(shared));

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_own"]);
    expect(exists("upload_own")).toBe(false);
    expect(exists("upload_shared")).toBe(true);

    // Once the last conversation that sent it is deleted, it goes too.
    expect(await store.deleteUploadsOnlyReferencedBy("agent-2")).toEqual(["upload_shared"]);
    expect(exists("upload_shared")).toBe(false);
  });

  it("keeps a branch's uploads alive after its source is deleted", async () => {
    const own = upload("upload_a");
    await store.recordPrompt("source", prompt(own));
    await store.copyReferences("source", "branch");

    expect(await store.deleteUploadsOnlyReferencedBy("source")).toEqual([]);
    expect(exists("upload_a")).toBe(true);
  });

  it("deletes nothing for a conversation with no recorded uploads", async () => {
    upload("upload_unrecorded");
    await store.recordPrompt("agent-1", "plain text prompt");

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual([]);
    expect(exists("upload_unrecorded")).toBe(true);
  });

  it("never records a file outside its own upload directory", async () => {
    const outside = path.join(home, "elsewhere.txt");
    writeFileSync(outside, "not an upload");
    await store.recordPrompt(
      "agent-1",
      prompt({ id: "upload_x", path: outside }, { id: "..", path: path.join(home, "uploads") }),
    );

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual([]);
    expect(existsSync(outside)).toBe(true);
  });

  it("survives a restart through its file", async () => {
    const shared = upload("upload_shared");
    await store.recordPrompt("agent-1", prompt(shared));
    await store.recordPrompt("agent-2", prompt(shared));

    const reloaded = new UploadReferenceStore({
      froggHome: home,
      logger: pino({ level: "silent" }),
    });
    expect(await reloaded.deleteUploadsOnlyReferencedBy("agent-1")).toEqual([]);
    expect(exists("upload_shared")).toBe(true);
    expect(JSON.parse(readFileSync(path.join(home, "upload-references.json"), "utf8"))).toEqual({
      version: 3,
      trackingSince: expect.any(String),
      uploads: { upload_shared: ["agent-2"] },
      devices: {},
    });
  });

  it("keeps uploads that existed before tracking, even when sent again later", async () => {
    // Sent by some conversation before tracking began; which one is unknown.
    rmSync(path.join(home, "upload-references.json"));
    const legacy = upload("upload_legacy");
    store = new UploadReferenceStore({ froggHome: home, logger: pino({ level: "silent" }) });
    await store.recordPrompt("agent-new", prompt(legacy));

    expect(await store.deleteUploadsOnlyReferencedBy("agent-new")).toEqual([]);
    expect(exists("upload_legacy")).toBe(true);
  });

  describe("with an unreadable references file", () => {
    const corrupt = "{ not json";
    const file = () => path.join(home, "upload-references.json");

    beforeEach(async () => {
      // Tracking starts cleanly, then the file is damaged.
      await store.recordPrompt("agent-1", prompt(upload("upload_a")));
      writeFileSync(file(), corrupt);
      store = new UploadReferenceStore({ froggHome: home, logger: pino({ level: "silent" }) });
    });

    it("refuses cleanup loudly, on every load, and never rewrites the file", async () => {
      await expect(store.deleteUploadsOnlyReferencedBy("agent-1")).rejects.toThrow(
        /cannot be read .* no upload was deleted/,
      );
      const restarted = new UploadReferenceStore({
        froggHome: home,
        logger: pino({ level: "silent" }),
      });
      await expect(restarted.deleteUploadsOnlyReferencedBy("agent-1")).rejects.toThrow(
        /no upload was deleted/,
      );
      expect(exists("upload_a")).toBe(true);
      expect(readFileSync(file(), "utf8")).toBe(corrupt);
    });

    it("still lets prompts through, recording nothing", async () => {
      await expect(store.recordPrompt("agent-2", prompt(upload("upload_b")))).resolves.toBe(
        undefined,
      );
      expect(readFileSync(file(), "utf8")).toBe(corrupt);
    });

    it("recovers once the file is moved aside, keeping every upload that exists", async () => {
      await store.recordPrompt("agent-2", prompt(upload("upload_b")));
      renameSync(file(), `${file()}.broken`);

      // Everything present at recovery is frozen, including what was sent while unreadable.
      expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual([]);
      expect(await store.deleteUploadsOnlyReferencedBy("agent-2")).toEqual([]);
      expect(exists("upload_a")).toBe(true);
      expect(exists("upload_b")).toBe(true);

      // New uploads are tracked and cleaned up normally again.
      await store.recordPrompt("agent-3", prompt(upload("upload_c")));
      expect(await store.deleteUploadsOnlyReferencedBy("agent-3")).toEqual(["upload_c"]);
    });
  });

  it("rejects, changing nothing, when the claim cannot be written", async () => {
    const own = upload("upload_a");
    await store.recordPrompt("agent-1", prompt(own));
    chmodSync(home, 0o500);
    try {
      await expect(store.recordPrompt("agent-2", prompt(own))).rejects.toThrow();
    } finally {
      chmodSync(home, 0o700);
    }
    // agent-2's claim never reached disk, so memory does not hold it either.
    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_a"]);
  });

  it("tracks a file uploaded after start, even if nothing was sent before it", async () => {
    // A daemon that started tracking at boot, then received its first upload.
    const fresh = mkdtempSync(path.join(os.tmpdir(), "frogg-upload-refs-start-"));
    try {
      const started = new UploadReferenceStore({
        froggHome: fresh,
        logger: pino({ level: "silent" }),
      });
      await started.start();
      mkdirSync(path.join(fresh, "uploads", "upload_first"), { recursive: true });
      const firstPath = path.join(fresh, "uploads", "upload_first", "a.txt");
      writeFileSync(firstPath, "a");
      await started.recordPrompt("agent-1", prompt({ id: "upload_first", path: firstPath }));

      expect(await started.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_first"]);
    } finally {
      rmSync(fresh, { recursive: true, force: true });
    }
  });
});
