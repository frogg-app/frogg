import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { AgentPromptInput } from "../agent/agent-sdk-types.js";
import {
  UploadReferenceStore,
  type UploadAuditDevice,
  type UploadDevice,
} from "./upload-references.js";

function summarizeDevice(device: UploadAuditDevice) {
  return {
    key: device.deviceKey,
    reports: device.reportsDrafts,
    uploads: device.uploads.map((entry) => entry.uploadId),
  };
}

const laptop: UploadDevice = { key: "dev-laptop", label: "Laptop (desktop)" };
const phone: UploadDevice = { key: "dev-phone", label: "Phone (mobile)" };

describe("UploadReferenceStore draft claims", () => {
  let home: string;
  let store: UploadReferenceStore;

  const newStore = () =>
    new UploadReferenceStore({ froggHome: home, logger: pino({ level: "silent" }) });

  function upload(id: string): { id: string; path: string } {
    mkdirSync(path.join(home, "uploads", id), { recursive: true });
    const filePath = path.join(home, "uploads", id, "spec.pdf");
    writeFileSync(filePath, "pdf");
    return { id, path: filePath };
  }

  function prompt(file: { id: string; path: string }): AgentPromptInput {
    return [
      { type: "text", text: "see attached" },
      {
        type: "uploaded_file",
        id: file.id,
        fileName: "spec.pdf",
        mimeType: "application/pdf",
        size: 3,
        path: file.path,
      },
    ];
  }

  const exists = (id: string) => existsSync(path.join(home, "uploads", id));

  /** Upload a file from a device, as the daemon does before confirming the upload. */
  async function uploadFrom(device: UploadDevice, id: string) {
    const file = upload(id);
    await store.recordUpload(device, id);
    return file;
  }

  beforeEach(async () => {
    home = mkdtempSync(path.join(os.tmpdir(), "frogg-draft-claims-"));
    store = newStore();
    await store.start();
  });

  afterEach(() => {
    rmSync(home, { recursive: true, force: true });
  });

  it("keeps a file held only by an unsent draft", async () => {
    await uploadFrom(laptop, "upload_a");

    // A conversation deleted elsewhere has nothing to do with it.
    await store.deleteUploadsOnlyReferencedBy("some-agent");
    expect(exists("upload_a")).toBe(true);
  });

  it("hands a sent file from the draft to the agent, then deletes it with the agent", async () => {
    const file = await uploadFrom(laptop, "upload_a");
    await store.recordPrompt("agent-1", prompt(file));

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_a"]);
    expect(exists("upload_a")).toBe(false);
  });

  it("keeps a sent file the draft still holds when the agent is deleted", async () => {
    const file = await uploadFrom(laptop, "upload_a");
    await store.recordPrompt("agent-1", prompt(file));
    // The device's next snapshot shows a draft still holds it (say the send was retried).
    await store.syncDeviceDrafts(laptop, ["upload_a"]);

    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual([]);
    expect(exists("upload_a")).toBe(true);
  });

  it("deletes a file once a later snapshot shows the draft no longer holds it", async () => {
    await uploadFrom(laptop, "upload_a");
    await store.syncDeviceDrafts(laptop, ["upload_a"]);

    // Discarded offline: the next connect's snapshot no longer lists it.
    expect(await store.syncDeviceDrafts(laptop, [])).toEqual(["upload_a"]);
    expect(exists("upload_a")).toBe(false);
  });

  it("never lets a snapshot release a file it has not confirmed (stale tab, load race)", async () => {
    await uploadFrom(laptop, "upload_new");

    // Another tab, or a tab still loading, reports drafts that do not include it yet.
    expect(await store.syncDeviceDrafts(laptop, [])).toEqual([]);
    expect(exists("upload_new")).toBe(true);

    // Once a snapshot has listed it, a later one without it does release it.
    await store.syncDeviceDrafts(laptop, ["upload_new"]);
    expect(await store.syncDeviceDrafts(laptop, [])).toEqual(["upload_new"]);
  });

  it("deletes a removed attachment at once, even before any snapshot listed it", async () => {
    await uploadFrom(laptop, "upload_a");

    expect(await store.releaseDeviceDraftUploads(laptop, ["upload_a"])).toEqual(["upload_a"]);
    expect(exists("upload_a")).toBe(false);
  });

  it("keeps another device's files whatever this device reports", async () => {
    await uploadFrom(phone, "upload_phone");
    await store.syncDeviceDrafts(phone, ["upload_phone"]);

    await store.syncDeviceDrafts(laptop, []);
    expect(exists("upload_phone")).toBe(true);
  });

  it("lists a device that stopped reporting, and releases it only on request", async () => {
    // A client too old to report: it uploads but never syncs.
    await uploadFrom(phone, "upload_old_client");
    // Cleared browser storage: the laptop comes back as a new device.
    await uploadFrom(laptop, "upload_before_reset");
    await store.syncDeviceDrafts(laptop, ["upload_before_reset"]);
    await store.syncDeviceDrafts({ key: "dev-laptop-reset", label: "Laptop (desktop)" }, []);

    const audit = await store.audit();
    expect(audit.unreadable).toBeNull();
    expect(audit.devices.map(summarizeDevice)).toEqual(
      expect.arrayContaining([
        { key: "dev-phone", reports: false, uploads: ["upload_old_client"] },
        { key: "dev-laptop", reports: true, uploads: ["upload_before_reset"] },
        { key: "dev-laptop-reset", reports: true, uploads: [] },
      ]),
    );
    expect(audit.devices.find((device) => device.deviceKey === "dev-phone")?.uploads[0]).toEqual({
      uploadId: "upload_old_client",
      fileName: "spec.pdf",
      size: 3,
    });

    expect(await store.releaseDevice("dev-laptop")).toEqual(["upload_before_reset"]);
    expect(exists("upload_before_reset")).toBe(false);
    expect(exists("upload_old_client")).toBe(true);
    await expect(store.releaseDevice("dev-unknown")).rejects.toThrow(/No uploads are recorded/);
  });

  it("keeps a released device's file a conversation also sent", async () => {
    const file = await uploadFrom(phone, "upload_shared");
    await store.syncDeviceDrafts(phone, ["upload_shared"]);
    await store.recordPrompt("agent-1", prompt(file));

    expect(await store.releaseDevice("dev-phone")).toEqual([]);
    expect(exists("upload_shared")).toBe(true);
  });

  it("only claims listed uploads this host actually has", async () => {
    await store.syncDeviceDrafts(laptop, ["upload_on_other_host", "../escape"]);

    const audit = await store.audit();
    expect(audit.devices[0]?.uploads).toEqual([]);
  });

  it("survives a restart with device claims and freshness intact", async () => {
    await uploadFrom(laptop, "upload_fresh");
    const restarted = newStore();

    expect(await restarted.syncDeviceDrafts(laptop, [])).toEqual([]);
    expect(exists("upload_fresh")).toBe(true);
  });

  it("refuses to release anything while the record is unreadable, and records nothing", async () => {
    await uploadFrom(laptop, "upload_a");
    await store.syncDeviceDrafts(laptop, ["upload_a"]);
    writeFileSync(path.join(home, "upload-references.json"), "{ broken");
    store = newStore();

    await expect(store.syncDeviceDrafts(laptop, [])).rejects.toThrow(/no upload was deleted/);
    await expect(store.releaseDevice("dev-laptop")).rejects.toThrow(/no upload was deleted/);
    await expect(store.recordUpload(laptop, "upload_b")).resolves.toBeUndefined();
    expect((await store.audit()).unreadable).toMatch(/JSON/);
    expect(exists("upload_a")).toBe(true);
    expect(readFileSync(path.join(home, "upload-references.json"), "utf8")).toBe("{ broken");
  });

  it("reads a record written before draft claims existed", async () => {
    writeFileSync(
      path.join(home, "upload-references.json"),
      JSON.stringify({
        version: 2,
        trackingSince: "2026-11-01T00:00:00.000Z",
        uploads: { upload_v2: ["agent-1"] },
      }),
    );
    upload("upload_v2");
    store = newStore();

    expect(await store.trackingSince()).toBe("2026-11-01T00:00:00.000Z");
    expect(await store.deleteUploadsOnlyReferencedBy("agent-1")).toEqual(["upload_v2"]);
  });
});
