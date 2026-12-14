import type { Command } from "commander";
import type { UploadsRebuildPayload } from "@frogg/client/internal/daemon-client";
import type { CommandOptions, ListResult, OutputSchema } from "../../output/index.js";
import { connectForUploads, formatBytes } from "./connect.js";

type Plan = NonNullable<UploadsRebuildPayload["plan"]>;

export interface UploadRebuildRow {
  upload: string;
  file: string;
  size: string;
  status: string;
  heldBy: string;
}

const uploadsRebuildSchema: OutputSchema<UploadRebuildRow> = {
  idField: "upload",
  columns: [
    { header: "UPLOAD", field: "upload", width: 44 },
    { header: "FILE", field: "file", width: 24 },
    { header: "SIZE", field: "size", width: 10, align: "right" },
    { header: "STATUS", field: "status", width: 13 },
    { header: "HELD BY", field: "heldBy", width: 30 },
  ],
};

export function toUploadRebuildRows(plan: Plan, deleted: readonly string[]): UploadRebuildRow[] {
  return plan.uploads.map((upload) => ({
    upload: upload.uploadId,
    file: upload.fileName ?? "-",
    size: upload.size === null ? "-" : formatBytes(upload.size),
    status: deleted.includes(upload.uploadId) ? "deleted" : upload.status,
    heldBy:
      [
        ...upload.agentIds.map((id) => `agent ${id.slice(0, 8)}`),
        ...upload.devices.map((device) => `draft on ${device}`),
      ].join(", ") || "-",
  }));
}

/**
 * What a person must see before anything is deleted: what will go and why it may still be in
 * use somewhere this host cannot see. Printed to stderr so --json output stays the table.
 */
export function describeRebuild(
  plan: Plan,
  outcome: { applied: boolean; deleted: readonly string[]; acceptUnaudited: boolean },
): string[] {
  const lines: string[] = [];
  const reclaimable = plan.uploads.filter((upload) => upload.status === "reclaimable");
  const bytes = reclaimable.reduce((total, upload) => total + (upload.size ?? 0), 0);
  if (plan.mode === "recovery") {
    lines.push(
      "The upload record could not be read, so this is a recovery: nothing is deleted this time.",
      "Devices re-report their drafts when they connect; run this again afterwards to clean up.",
    );
  }
  for (const agent of plan.unauditable) {
    lines.push(
      `Could not search ${agent.provider} agent ${agent.title ?? agent.agentId}: ${agent.reason}.`,
    );
  }
  for (const error of plan.scanErrors) lines.push(`Search problem: ${error}`);
  for (const device of plan.devicesNotReporting) {
    lines.push(
      `${device.label} (last seen ${device.lastSeenAt}) does not report its drafts; they may hold some of these files.`,
    );
  }
  lines.push(
    "A device that has not connected since this daemon was updated may also hold some of these files in unsent drafts.",
  );
  if (outcome.applied) {
    lines.push(`Rebuilt the upload record; deleted ${outcome.deleted.length} file(s).`);
    if (outcome.deleted.length === 0 && reclaimable.length > 0 && !outcome.acceptUnaudited) {
      lines.push(
        "Nothing was deleted because some conversations could not be searched; add --accept-unaudited to delete anyway.",
      );
    }
  } else if (plan.mode === "backfill" && reclaimable.length > 0) {
    const blocked = plan.unauditable.length > 0 || plan.scanErrors.length > 0;
    lines.push(
      `${reclaimable.length} file(s), ${formatBytes(bytes)}, are mentioned nowhere and held by no draft. Re-run with --yes to delete them${blocked ? " (and --accept-unaudited, given the agents above)" : ""}.`,
    );
  }
  return lines;
}

export async function runUploadsRebuildCommand(
  options: CommandOptions & { host?: string; yes?: boolean; acceptUnaudited?: boolean },
  _command: Command,
): Promise<ListResult<UploadRebuildRow>> {
  const client = await connectForUploads(options.host);
  try {
    const result = await client.rebuildUploads({
      apply: options.yes === true,
      acceptUnaudited: options.acceptUnaudited === true,
    });
    if (result.error || !result.plan) throw new Error(result.error ?? "No rebuild plan returned");
    for (const line of describeRebuild(result.plan, {
      applied: result.applied,
      deleted: result.deletedUploadIds,
      acceptUnaudited: options.acceptUnaudited === true,
    })) {
      process.stderr.write(`${line}\n`);
    }
    return {
      type: "list",
      data: toUploadRebuildRows(result.plan, result.deletedUploadIds),
      schema: uploadsRebuildSchema,
    };
  } finally {
    await client.close().catch(() => {});
  }
}
