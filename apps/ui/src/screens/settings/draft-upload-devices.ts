import type { UploadsAuditPayload } from "@frogg/client/internal/daemon-client";
import { i18n } from "@/localisation/i18next";
import type { ConfirmDialogInput } from "@/utils/confirm-dialog";
import { formatTimeAgo } from "@/utils/time";
import { formatBytes } from "./daemon-update-progress";

type AuditDevice = UploadsAuditPayload["devices"][number];

export interface DraftUploadDeviceRow {
  deviceKey: string;
  label: string;
  /** "Last seen 3 days ago · 2 files · 1.2 MB", plus whether the app reports its drafts. */
  summary: string;
  files: string[];
  bytes: number;
  /** Null when Release is offered; otherwise why not. */
  releaseBlockedReason: string | null;
}

/**
 * COMPAT(uploadDraftClaims): the devices whose unsent drafts hold files on this host, oldest
 * first, so a device that stopped connecting is at the top. A device holding nothing is left out.
 */
export function buildDraftUploadDeviceRows(
  audit: UploadsAuditPayload,
  now: Date = new Date(),
): DraftUploadDeviceRow[] {
  return audit.devices
    .filter((device) => device.uploads.length > 0)
    .map((device) => toRow(device, now));
}

function toRow(device: AuditDevice, now: Date): DraftUploadDeviceRow {
  const bytes = device.uploads.reduce((total, upload) => total + (upload.size ?? 0), 0);
  const parts = [
    i18n.t("settings.host.resources.draftUploads.lastSeen", {
      time: formatTimeAgo(new Date(device.lastSeenAt), now),
    }),
    i18n.t("settings.host.resources.draftUploads.files", { count: device.uploads.length }),
    formatBytes(bytes),
  ];
  if (!device.reportsDrafts)
    parts.push(i18n.t("settings.host.resources.draftUploads.notReporting"));
  return {
    deviceKey: device.deviceKey,
    label: device.label,
    summary: parts.join(" · "),
    files: device.uploads.map((upload) => upload.fileName ?? upload.uploadId),
    bytes,
    releaseBlockedReason: device.isThisDevice
      ? i18n.t("settings.host.resources.draftUploads.thisDevice")
      : null,
  };
}

/** The same acknowledgement the CLI's `uploads release-device` asks for. */
export function buildReleaseDeviceDialog(row: DraftUploadDeviceRow): ConfirmDialogInput {
  return {
    title: i18n.t("settings.host.resources.draftUploads.releaseConfirmTitle", {
      device: row.label,
    }),
    message: i18n.t("settings.host.resources.draftUploads.releaseConfirmMessage", {
      count: row.files.length,
      size: formatBytes(row.bytes),
      files: row.files.join(", "),
    }),
    confirmLabel: i18n.t("settings.host.resources.draftUploads.release"),
    cancelLabel: i18n.t("common.actions.cancel"),
    destructive: true,
  };
}
