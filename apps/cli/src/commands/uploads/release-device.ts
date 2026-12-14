import type { Command } from "commander";
import type {
  CommandError,
  CommandOptions,
  SingleResult,
  OutputSchema,
} from "../../output/index.js";
import { connectForUploads, formatBytes } from "./connect.js";

export interface ReleaseDeviceResult {
  device: string;
  label: string;
  lastSeen: string;
  deleted: number;
  size: string;
}

const releaseDeviceSchema: OutputSchema<ReleaseDeviceResult> = {
  idField: "device",
  columns: [
    { header: "DEVICE", field: "device", width: 18 },
    { header: "LABEL", field: "label", width: 30 },
    { header: "LAST SEEN", field: "lastSeen", width: 26 },
    { header: "DELETED", field: "deleted", width: 8, align: "right" },
    { header: "SIZE", field: "size", width: 10, align: "right" },
  ],
};

/**
 * Deletes the files a device's unsent drafts hold, for a device that will not report again.
 * Without --yes it only says what would go; files another conversation also uses are kept.
 */
export async function runUploadsReleaseDeviceCommand(
  deviceKey: string,
  options: CommandOptions & { host?: string; yes?: boolean },
  _command: Command,
): Promise<SingleResult<ReleaseDeviceResult>> {
  const client = await connectForUploads(options.host);
  try {
    const audit = await client.auditUploads();
    if (audit.error) throw new Error(audit.error);
    const device = audit.devices.find((candidate) => candidate.deviceKey === deviceKey);
    if (!device) {
      const error: CommandError = {
        code: "DEVICE_NOT_FOUND",
        message: `No draft uploads are recorded for device ${deviceKey}.`,
        details: "List devices with: uploads audit",
      };
      throw error;
    }
    const bytes = device.uploads.reduce((total, upload) => total + (upload.size ?? 0), 0);
    if (!options.yes) {
      const files = device.uploads.map((upload) => upload.fileName ?? upload.uploadId).join(", ");
      const error: CommandError = {
        code: "CONFIRMATION_REQUIRED",
        message: `This releases ${device.uploads.length} file(s), ${formatBytes(bytes)}, held by unsent drafts on ${device.label} (last seen ${device.lastSeenAt}). Files a conversation also uses are kept; the rest are deleted for good. Re-run with --yes to do it.`,
        details: files ? `Files: ${files}` : undefined,
      };
      throw error;
    }
    const result = await client.releaseUploadDevice(deviceKey);
    if (result.error) throw new Error(result.error);
    return {
      type: "single",
      data: {
        device: deviceKey,
        label: device.label,
        lastSeen: device.lastSeenAt,
        deleted: result.releasedUploadIds.length,
        size: formatBytes(bytes),
      },
      schema: releaseDeviceSchema,
    };
  } finally {
    await client.close().catch(() => {});
  }
}
