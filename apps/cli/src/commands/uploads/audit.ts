import type { Command } from "commander";
import type { UploadsAuditPayload } from "@frogg/client/internal/daemon-client";
import type { CommandError, CommandOptions, ListResult, OutputSchema } from "../../output/index.js";
import { connectForUploads, formatBytes } from "./connect.js";

/** One device's draft uploads, or the uploads kept from before tracking began. */
export interface UploadAuditRow {
  device: string;
  label: string;
  lastSeen: string;
  reports: string;
  uploads: number;
  size: string;
}

export const uploadsAuditSchema: OutputSchema<UploadAuditRow> = {
  idField: "device",
  columns: [
    { header: "DEVICE", field: "device", width: 18 },
    { header: "LABEL", field: "label", width: 30 },
    { header: "LAST SEEN", field: "lastSeen", width: 26 },
    { header: "REPORTS", field: "reports", width: 8 },
    { header: "UPLOADS", field: "uploads", width: 8, align: "right" },
    { header: "SIZE", field: "size", width: 10, align: "right" },
  ],
};

/**
 * The rows `frogg uploads audit` prints. A device that no longer connects, or one too old to
 * report its drafts, keeps its uploads until released with `frogg uploads release-device`.
 */
export function toUploadAuditRows(audit: UploadsAuditPayload): UploadAuditRow[] {
  const rows = audit.devices.map((device) => ({
    device: device.deviceKey,
    label: device.label,
    lastSeen: device.lastSeenAt,
    reports: device.reportsDrafts ? "yes" : "no",
    uploads: device.uploads.length,
    size: formatBytes(device.uploads.reduce((total, upload) => total + (upload.size ?? 0), 0)),
  }));
  if (audit.preTrackingUploadCount > 0) {
    rows.push({
      device: "pre-tracking",
      label: "Uploaded before tracking began; kept",
      lastSeen: audit.trackingSince ?? "-",
      reports: "-",
      uploads: audit.preTrackingUploadCount,
      size: "-",
    });
  }
  return rows;
}

export async function runUploadsAuditCommand(
  options: CommandOptions & { host?: string },
  _command: Command,
): Promise<ListResult<UploadAuditRow>> {
  const client = await connectForUploads(options.host);
  try {
    const audit = await client.auditUploads();
    if (audit.error) throw new Error(audit.error);
    if (audit.unreadable) {
      const error: CommandError = {
        code: "UPLOAD_REFERENCES_UNREADABLE",
        message: `The upload record cannot be read (${audit.unreadable}); no upload is deleted while it lasts.`,
        details: "Recover with: uploads rebuild --yes",
      };
      throw error;
    }
    return { type: "list", data: toUploadAuditRows(audit), schema: uploadsAuditSchema };
  } finally {
    await client.close().catch(() => {});
  }
}
