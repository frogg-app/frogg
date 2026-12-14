import { describe, expect, it } from "vitest";
import { toUploadAuditRows } from "./audit.js";

describe("uploads audit rows", () => {
  it("shows each device with last seen and size, and the uploads kept from before tracking", () => {
    expect(
      toUploadAuditRows({
        requestId: "r",
        trackingSince: "2026-11-01T00:00:00.000Z",
        unreadable: null,
        error: null,
        preTrackingUploadCount: 4,
        devices: [
          {
            deviceKey: "dev-phone",
            label: "Phone (mobile)",
            lastSeenAt: "2026-11-02T00:00:00.000Z",
            reportsDrafts: false,
            uploads: [
              { uploadId: "u1", fileName: "a.pdf", size: 1536 },
              { uploadId: "u2", fileName: null, size: null },
            ],
          },
        ],
      }),
    ).toEqual([
      {
        device: "dev-phone",
        label: "Phone (mobile)",
        lastSeen: "2026-11-02T00:00:00.000Z",
        reports: "no",
        uploads: 2,
        size: "1.5 KB",
      },
      {
        device: "pre-tracking",
        label: "Uploaded before tracking began; kept",
        lastSeen: "2026-11-01T00:00:00.000Z",
        reports: "-",
        uploads: 4,
        size: "-",
      },
    ]);
  });
});
