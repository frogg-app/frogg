import { describe, expect, it } from "vitest";
import { buildDraftUploadDeviceRows, buildReleaseDeviceDialog } from "./draft-upload-devices";

const now = new Date("2026-11-12T12:00:00.000Z");
const audit = {
  requestId: "r",
  trackingSince: "2026-11-01T00:00:00.000Z",
  unreadable: null,
  error: null,
  preTrackingUploadCount: 0,
  devices: [
    {
      deviceKey: "old-phone",
      label: "Phone (mobile)",
      lastSeenAt: "2026-11-02T12:00:00.000Z",
      reportsDrafts: false,
      uploads: [
        { uploadId: "u1", fileName: "spec.pdf", size: 1024 },
        { uploadId: "u2", fileName: null, size: 1024 },
      ],
    },
    {
      deviceKey: "this-laptop",
      label: "Laptop (desktop)",
      lastSeenAt: "2026-11-12T11:59:00.000Z",
      reportsDrafts: true,
      isThisDevice: true,
      uploads: [{ uploadId: "u3", fileName: "notes.txt", size: 10 }],
    },
    {
      deviceKey: "empty",
      label: "Tablet (mobile)",
      lastSeenAt: "2026-11-10T00:00:00.000Z",
      reportsDrafts: true,
      uploads: [],
    },
  ],
};

describe("draft upload devices in Settings > Storage", () => {
  it("lists devices holding files, with last seen, count, size and whether they report", () => {
    const rows = buildDraftUploadDeviceRows(audit, now);
    expect(rows.map((row) => row.deviceKey)).toEqual(["old-phone", "this-laptop"]);
    expect(rows[0]?.summary).toContain("Files: 2");
    expect(rows[0]?.summary).toContain("2.0 KiB");
    expect(rows[0]?.summary).toContain("app too old to report its drafts");
    expect(rows[0]?.files).toEqual(["spec.pdf", "u2"]);
    expect(rows[0]?.releaseBlockedReason).toBeNull();
  });

  it("does not offer to release this device's own files", () => {
    const rows = buildDraftUploadDeviceRows(audit, now);
    expect(rows[1]?.releaseBlockedReason).toBe("drafts on this device still hold them");
  });

  it("asks the same acknowledgement as the CLI before releasing", () => {
    const [row] = buildDraftUploadDeviceRows(audit, now);
    const dialog = buildReleaseDeviceDialog(row!);
    expect(dialog.destructive).toBe(true);
    expect(dialog.title).toBe('Release files held by drafts on "Phone (mobile)"?');
    expect(dialog.message).toContain("Files: 2 (2.0 KiB): spec.pdf, u2.");
    expect(dialog.message).toContain("deleted for good");
  });
});
