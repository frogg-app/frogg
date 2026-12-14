import { readdir, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import { join, relative, sep } from "node:path";
import type { Logger } from "pino";
import { z } from "zod";

import type { AgentPromptInput } from "../agent/agent-sdk-types.js";

const UPLOAD_ID_PATTERN = /^[A-Za-z0-9._-]+$/;

/**
 * The claimant for every upload that already existed when tracking began. Nothing records
 * which conversation sent those, so they are kept for good rather than guessed at.
 */
export const PRE_TRACKING_CLAIMANT = "pre-tracking";

/**
 * The claimant for an upload found in a provider's conversations that no agent of this daemon
 * owns (a conversation started outside it, or a copy left by an account transfer). Kept.
 */
export const UNKNOWN_MENTION_CLAIMANT = "unknown-mention";

const DRAFT_CLAIMANT_PREFIX = "draft:";

export function isDraftClaimant(claimant: string): boolean {
  return claimant.startsWith(DRAFT_CLAIMANT_PREFIX);
}

function draftClaimant(deviceKey: string): string {
  return `${DRAFT_CLAIMANT_PREFIX}${deviceKey}`;
}

/** The client a draft upload belongs to, identified by the daemon, never by the client. */
export interface UploadDevice {
  /** Stable per install, shared by its tabs and windows, safe to show (a hash). */
  key: string;
  /** What to call it in an audit, for example "Matt's laptop (desktop)". */
  label: string;
}

const DeviceSchema = z.object({
  label: z.string(),
  lastSeenAt: z.string(),
  // The client syncs its drafts; one that never does keeps its draft claims until released.
  reportsDrafts: z.boolean(),
  // Claimed at upload and not yet seen in one of the device's draft snapshots. A snapshot
  // only releases claims it has confirmed, so a tab that has not seen a new draft yet cannot
  // release that draft's upload.
  fresh: z.array(z.string()),
});

const ReferencesFileV2Schema = z.object({
  version: z.literal(2),
  trackingSince: z.string(),
  uploads: z.record(z.string(), z.array(z.string())),
});

const ReferencesFileSchema = z.object({
  version: z.literal(3),
  // When tracking began; uploads older than this are claimed by PRE_TRACKING_CLAIMANT.
  trackingSince: z.string(),
  // upload id -> claimants: agent ids, "draft:<device key>", or PRE_TRACKING_CLAIMANT
  uploads: z.record(z.string(), z.array(z.string())),
  devices: z.record(z.string(), DeviceSchema),
});

type DeviceRecord = z.infer<typeof DeviceSchema>;

export interface ReferenceState {
  trackingSince: string;
  uploads: Map<string, Set<string>>;
  devices: Map<string, DeviceRecord>;
}

type LoadResult = { kind: "ok"; state: ReferenceState } | { kind: "unreadable"; reason: string };

/** Whether a change may delete files: such changes refuse while the file is unreadable. */
type ChangeKind = "claim" | "release";

/** What a change did: whether anything changed, and which uploads lost their last claimant. */
interface ChangeResult {
  changed: boolean;
  released?: string[];
}

export interface UploadAuditDevice {
  deviceKey: string;
  label: string;
  lastSeenAt: string;
  reportsDrafts: boolean;
  uploads: Array<{ uploadId: string; fileName: string | null; size: number | null }>;
}

export interface UploadAudit {
  trackingSince: string | null;
  /** Why the references file cannot be read; while set, nothing is deleted. */
  unreadable: string | null;
  /** Uploads held by drafts on each device that has uploaded since tracking began. */
  devices: UploadAuditDevice[];
  /** Uploads kept because they predate tracking. */
  preTrackingUploadCount: number;
}

/**
 * Who still needs each upload under `<home>/uploads/<id>/`: the conversations that sent it,
 * and the drafts on each device that hold it unsent.
 *
 * An upload is claimed from the moment it exists: by its device's drafts when it is uploaded,
 * by the agent when a prompt carries it. It is deleted the moment its last claim goes, so no
 * upload is ever unreferenced and kept, and none still needed is ever deleted.
 *
 * Every mistake has to err towards keeping files:
 * - Claims are written before the upload is confirmed and before a prompt reaches the
 *   provider; when they cannot be written the upload or the send fails.
 * - Tracking starts with every upload already on disk claimed by PRE_TRACKING_CLAIMANT.
 * - A device's draft snapshot only releases claims it confirmed earlier (see `fresh`).
 * - A device that stops reporting keeps its claims until a person releases it, after seeing it
 *   and its last-seen time in an audit.
 * - A file that exists but does not parse is never rewritten and never trusted: that state is
 *   derived on every read, anything that would delete refuses, and new claims are skipped
 *   (safe, because recovery freezes every upload present). Recovery: move the file aside.
 */
export class UploadReferenceStore {
  private readonly uploadsRoot: string;
  private readonly filePath: string;
  private readonly logger: Logger;
  private state: ReferenceState | null = null;
  private tail: Promise<void> = Promise.resolve();

  constructor(options: { froggHome: string; logger: Logger }) {
    this.uploadsRoot = join(options.froggHome, "uploads");
    this.filePath = join(options.froggHome, "upload-references.json");
    this.logger = options.logger.child({ module: "upload-references" });
  }

  get path(): string {
    return this.filePath;
  }

  /**
   * Begin tracking now, when the daemon starts, rather than at the first prompt with an
   * attachment: starting freezes every upload already on disk, so starting late would freeze
   * (and leak) the very file whose send started it. Returns when tracking began.
   */
  start(): Promise<string | null> {
    return this.trackingSince();
  }

  /** When tracking began, or null while the file is unreadable. */
  async trackingSince(): Promise<string | null> {
    await this.tail;
    const loaded = await this.load();
    return loaded.kind === "ok" ? loaded.state.trackingSince : null;
  }

  /**
   * Claim a new upload for the drafts of the device that uploaded it. Resolves once the claim
   * is on disk; rejects when it cannot be written, and the upload must then be refused.
   */
  recordUpload(device: UploadDevice, uploadId: string): Promise<void> {
    if (!isValidUploadId(uploadId))
      return Promise.reject(new Error(`Invalid upload id ${uploadId}`));
    return this.mutate("claim", `upload by ${device.key}`, (state) => {
      addClaim(state, uploadId, draftClaimant(device.key));
      const record = seeDevice(state, device, false);
      if (!record.fresh.includes(uploadId)) record.fresh.push(uploadId);
      return { changed: true };
    }).then(() => undefined);
  }

  /**
   * Record the uploads a prompt carries against the agent sending it. Resolves once the claim
   * is on disk; rejects when it cannot be written, and the caller must not send the prompt.
   *
   * The agent's claim replaces the upload's fresh draft claims in the same write: a draft that
   * still holds the upload confirms it again in its device's next snapshot.
   */
  recordPrompt(agentId: string, prompt: AgentPromptInput): Promise<void> {
    const uploadIds = this.uploadIdsInPrompt(prompt);
    if (uploadIds.length === 0) return Promise.resolve();
    return this.mutate("claim", agentId, (state) => {
      for (const uploadId of uploadIds) {
        addClaim(state, uploadId, agentId);
        for (const [deviceKey, device] of state.devices) {
          if (!device.fresh.includes(uploadId)) continue;
          device.fresh = device.fresh.filter((id) => id !== uploadId);
          state.uploads.get(uploadId)?.delete(draftClaimant(deviceKey));
        }
      }
      return { changed: true };
    }).then(() => undefined);
  }

  /** A branch carries its source's history, so it shares every upload the source sent. */
  copyReferences(fromAgentId: string, toAgentId: string): Promise<void> {
    return this.mutate("claim", toAgentId, (state) => {
      let changed = false;
      for (const claimants of state.uploads.values()) {
        if (claimants.has(fromAgentId) && !claimants.has(toAgentId)) {
          claimants.add(toAgentId);
          changed = true;
        }
      }
      return { changed };
    }).then(() => undefined);
  }

  /**
   * Drop the agent's claims and delete the uploads no other claimant references. Throws,
   * deleting nothing, when the file cannot be trusted.
   */
  async deleteUploadsOnlyReferencedBy(agentId: string): Promise<string[]> {
    const released = await this.mutate("release", agentId, (state) => {
      const ids: string[] = [];
      for (const [uploadId, claimants] of state.uploads) {
        if (!claimants.has(agentId)) continue;
        ids.push(uploadId);
      }
      return { changed: ids.length > 0, released: dropClaims(state, ids, agentId) };
    });
    if (released.length > 0) {
      this.logger.info({ agentId, uploadIds: released }, "Deleted uploads of a deleted agent");
    }
    return released;
  }

  /**
   * How many uploads deleting these agents would delete: those they hold and no other
   * claimant (another conversation, a draft, pre-tracking) does. Zero while the file is
   * unreadable, since a delete then keeps every upload.
   */
  async countUploadsOnlyClaimedBy(agentIds: ReadonlySet<string>): Promise<number> {
    await this.tail;
    const loaded = await this.load();
    if (loaded.kind === "unreadable") return 0;
    let count = 0;
    for (const claimants of loaded.state.uploads.values()) {
      if (claimants.size > 0 && [...claimants].every((claimant) => agentIds.has(claimant))) {
        count += 1;
      }
    }
    return count;
  }

  /**
   * The uploads the agent's conversation sent, each with whether another claimant (another
   * conversation, a draft, pre-tracking) also holds it. Empty while the file is unreadable.
   */
  async uploadsClaimedBy(
    agentId: string,
  ): Promise<Array<{ uploadId: string; path: string; shared: boolean }>> {
    await this.tail;
    const loaded = await this.load();
    if (loaded.kind === "unreadable") return [];
    const claimed: Array<{ uploadId: string; path: string; shared: boolean }> = [];
    for (const [uploadId, claimants] of loaded.state.uploads) {
      if (!claimants.has(agentId)) continue;
      claimed.push({
        uploadId,
        path: join(this.uploadsRoot, uploadId),
        shared: claimants.size > 1,
      });
    }
    return claimed;
  }

  /**
   * A device's complete list of the uploads its drafts hold, read from its durable storage.
   * Claims every listed upload this daemon has, and releases the device's earlier claims that
   * are no longer listed, except those it has never confirmed. Returns the deleted uploads.
   */
  async syncDeviceDrafts(device: UploadDevice, uploadIds: readonly string[]): Promise<string[]> {
    const listed = new Set<string>();
    for (const uploadId of uploadIds) {
      if (isValidUploadId(uploadId) && (await this.uploadExists(uploadId))) listed.add(uploadId);
    }
    const claimant = draftClaimant(device.key);
    return this.mutate("release", `drafts of ${device.key}`, (state) => {
      const record = seeDevice(state, device, true);
      for (const uploadId of listed) {
        addClaim(state, uploadId, claimant);
      }
      record.fresh = record.fresh.filter((id) => !listed.has(id));
      const dropped: string[] = [];
      for (const [uploadId, claimants] of state.uploads) {
        if (claimants.has(claimant) && !listed.has(uploadId) && !record.fresh.includes(uploadId)) {
          dropped.push(uploadId);
        }
      }
      return { changed: true, released: dropClaims(state, dropped, claimant) };
    });
  }

  /** The device's drafts no longer hold these uploads (an attachment removed, a draft dropped). */
  releaseDeviceDraftUploads(device: UploadDevice, uploadIds: readonly string[]): Promise<string[]> {
    const claimant = draftClaimant(device.key);
    return this.mutate("release", `release by ${device.key}`, (state) => {
      const record = seeDevice(state, device, true);
      record.fresh = record.fresh.filter((id) => !uploadIds.includes(id));
      return { changed: true, released: dropClaims(state, [...uploadIds], claimant) };
    });
  }

  /**
   * Release every upload a device's drafts hold, for a device that will not report again (gone,
   * reset, or a client too old to report). Only on a person's explicit request.
   */
  releaseDevice(deviceKey: string): Promise<string[]> {
    const claimant = draftClaimant(deviceKey);
    return this.mutate("release", `device ${deviceKey}`, (state) => {
      if (!state.devices.has(deviceKey)) {
        throw new Error(`No uploads are recorded for device ${deviceKey}.`);
      }
      state.devices.delete(deviceKey);
      const ids = [...state.uploads]
        .filter(([, claimants]) => claimants.has(claimant))
        .map(([id]) => id);
      return { changed: true, released: dropClaims(state, ids, claimant) };
    });
  }

  /** Every device's draft uploads with when it was last seen, for a person to review. */
  async audit(): Promise<UploadAudit> {
    await this.tail;
    const loaded = await this.load();
    if (loaded.kind === "unreadable") {
      return {
        trackingSince: null,
        unreadable: loaded.reason,
        devices: [],
        preTrackingUploadCount: 0,
      };
    }
    const { state } = loaded;
    const devices: UploadAuditDevice[] = [];
    for (const [deviceKey, device] of state.devices) {
      const claimant = draftClaimant(deviceKey);
      const uploads: UploadAuditDevice["uploads"] = [];
      for (const [uploadId, claimants] of state.uploads) {
        if (claimants.has(claimant)) uploads.push({ uploadId, ...(await this.describe(uploadId)) });
      }
      devices.push({
        deviceKey,
        label: device.label,
        lastSeenAt: device.lastSeenAt,
        reportsDrafts: device.reportsDrafts,
        uploads,
      });
    }
    devices.sort((left, right) => left.lastSeenAt.localeCompare(right.lastSeenAt));
    return {
      trackingSince: state.trackingSince,
      unreadable: null,
      devices,
      preTrackingUploadCount: [...state.uploads.values()].filter((claimants) =>
        claimants.has(PRE_TRACKING_CLAIMANT),
      ).length,
    };
  }

  /** A copy of the current record, or why it cannot be read. For the rebuild's plan. */
  async snapshot(): Promise<
    { readable: true; state: ReferenceState } | { readable: false; reason: string }
  > {
    await this.tail;
    const loaded = await this.load();
    return loaded.kind === "ok"
      ? { readable: true, state: cloneState(loaded.state) }
      : { readable: false, reason: loaded.reason };
  }

  /**
   * Replace the record with a rebuilt one, then delete the uploads the rebuild says nothing
   * needs. Runs in the same queue as every claim, against the record as it is at that moment,
   * so a claim made while the rebuild was scanning is never lost. The only write that replaces
   * an unreadable file; it is a person's explicit act.
   */
  rebuild(
    compute: (current: ReferenceState | null) => { state: ReferenceState; deleteIds: string[] },
  ): Promise<string[]> {
    const run = this.tail.then(async () => {
      const loaded = await this.load();
      const { state, deleteIds } = compute(loaded.kind === "ok" ? cloneState(loaded.state) : null);
      await this.save(state);
      this.state = state;
      for (const uploadId of deleteIds) {
        if (isValidUploadId(uploadId)) {
          await rm(join(this.uploadsRoot, uploadId), { recursive: true, force: true });
        }
      }
      return deleteIds;
    });
    this.tail = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  private uploadIdsInPrompt(prompt: AgentPromptInput): string[] {
    if (typeof prompt === "string") return [];
    const ids = new Set<string>();
    for (const block of prompt) {
      if (block.type !== "uploaded_file") continue;
      if (this.isOwnedUpload(block.id, block.path)) ids.add(block.id);
    }
    return [...ids];
  }

  /** Only a file inside `<home>/uploads/<id>/` is an upload this daemon owns and may delete. */
  private isOwnedUpload(uploadId: string, filePath: string): boolean {
    if (!isValidUploadId(uploadId)) return false;
    const inside = relative(join(this.uploadsRoot, uploadId), filePath);
    return inside.length > 0 && !inside.startsWith(`..${sep}`) && inside !== "..";
  }

  private async uploadExists(uploadId: string): Promise<boolean> {
    try {
      return (await stat(join(this.uploadsRoot, uploadId))).isDirectory();
    } catch {
      return false;
    }
  }

  private async describe(
    uploadId: string,
  ): Promise<{ fileName: string | null; size: number | null }> {
    try {
      const [fileName] = await readdir(join(this.uploadsRoot, uploadId));
      if (!fileName) return { fileName: null, size: null };
      const { size } = await stat(join(this.uploadsRoot, uploadId, fileName));
      return { fileName, size };
    } catch {
      return { fileName: null, size: null };
    }
  }

  private mutate(
    kind: ChangeKind,
    subject: string,
    change: (state: ReferenceState) => ChangeResult,
  ): Promise<string[]> {
    const run = this.tail.then(() => this.applyChange(kind, subject, change));
    this.tail = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }

  private async applyChange(
    kind: ChangeKind,
    subject: string,
    change: (state: ReferenceState) => ChangeResult,
  ): Promise<string[]> {
    const loaded = await this.load();
    if (loaded.kind === "unreadable") {
      if (kind === "release") {
        throw new Error(
          `${this.filePath} cannot be read (${loaded.reason}), so no upload was deleted. ` +
            "To recover, run `uploads rebuild --yes` on this host (or move that file aside: it is " +
            "recreated with every existing upload kept).",
        );
      }
      // Safe to skip: recovery freezes every upload that exists by then, this one included.
      this.logger.error(
        { subject, reason: loaded.reason },
        "Upload references unreadable; claim not recorded",
      );
      return [];
    }
    // Change a copy, so memory never holds a claim the disk does not.
    const next = cloneState(loaded.state);
    const result = change(next);
    if (!result.changed) return [];
    await this.save(next);
    this.state = next;
    const released = result.released ?? [];
    for (const uploadId of released) {
      await rm(join(this.uploadsRoot, uploadId), { recursive: true, force: true });
    }
    return released;
  }

  private async load(): Promise<LoadResult> {
    if (this.state) return { kind: "ok", state: this.state };
    let raw: string;
    try {
      raw = await readFile(this.filePath, "utf8");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
      const state = await this.startTracking();
      await this.save(state);
      this.state = state;
      return { kind: "ok", state };
    }
    try {
      this.state = parseReferencesFile(JSON.parse(raw));
      return { kind: "ok", state: this.state };
    } catch (error) {
      // Not cached: the file is re-read every time, so moving it aside recovers without a restart.
      return { kind: "unreadable", reason: error instanceof Error ? error.message : String(error) };
    }
  }

  /** Every upload already on disk is claimed by PRE_TRACKING_CLAIMANT and so kept for good. */
  private async startTracking(): Promise<ReferenceState> {
    let entries: string[] = [];
    try {
      entries = (await readdir(this.uploadsRoot, { withFileTypes: true }))
        .filter((entry) => entry.isDirectory())
        .map((entry) => entry.name);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
    if (entries.length > 0) {
      this.logger.info({ count: entries.length }, "Upload tracking started; existing uploads kept");
    }
    return startTrackingState(entries, new Date().toISOString());
  }

  private async save(state: ReferenceState): Promise<void> {
    const temp = `${this.filePath}.tmp`;
    await writeFile(temp, serializeReferenceState(state), "utf8");
    await rename(temp, this.filePath);
  }
}

/** The record tracking starts from: every upload already on disk claimed by PRE_TRACKING_CLAIMANT. */
export function startTrackingState(
  uploadIds: readonly string[],
  trackingSince: string,
): ReferenceState {
  return {
    trackingSince,
    uploads: new Map(uploadIds.map((uploadId) => [uploadId, new Set([PRE_TRACKING_CLAIMANT])])),
    devices: new Map(),
  };
}

/** The references file's contents for a state, as the store writes it. */
export function serializeReferenceState(state: ReferenceState): string {
  const uploads = Object.fromEntries(
    [...state.uploads].map(([uploadId, claimants]) => [uploadId, [...claimants].sort()]),
  );
  const devices = Object.fromEntries(state.devices);
  return `${JSON.stringify({ version: 3, trackingSince: state.trackingSince, uploads, devices }, null, 2)}\n`;
}

function isValidUploadId(uploadId: string): boolean {
  return UPLOAD_ID_PATTERN.test(uploadId) && uploadId !== "." && uploadId !== "..";
}

/** Read a references file (v2 or v3). Throws on anything else, including v1. */
export function parseReferencesFile(raw: unknown): ReferenceState {
  const toUploads = (uploads: Record<string, string[]>) =>
    new Map(Object.entries(uploads).map(([uploadId, claimants]) => [uploadId, new Set(claimants)]));
  const v2 = ReferencesFileV2Schema.safeParse(raw);
  if (v2.success) {
    // Written before draft claims existed: no device has any.
    return {
      trackingSince: v2.data.trackingSince,
      uploads: toUploads(v2.data.uploads),
      devices: new Map(),
    };
  }
  const parsed = ReferencesFileSchema.parse(raw);
  return {
    trackingSince: parsed.trackingSince,
    uploads: toUploads(parsed.uploads),
    devices: new Map(Object.entries(parsed.devices)),
  };
}

export function cloneState(state: ReferenceState): ReferenceState {
  return {
    trackingSince: state.trackingSince,
    uploads: new Map(
      [...state.uploads].map(([uploadId, claimants]) => [uploadId, new Set(claimants)]),
    ),
    devices: new Map(
      [...state.devices].map(([key, device]) => [key, { ...device, fresh: [...device.fresh] }]),
    ),
  };
}

function addClaim(state: ReferenceState, uploadId: string, claimant: string): void {
  const claimants = state.uploads.get(uploadId) ?? new Set<string>();
  claimants.add(claimant);
  state.uploads.set(uploadId, claimants);
}

/** Drops one claimant from the given uploads; returns those left with no claimant at all. */
function dropClaims(
  state: ReferenceState,
  uploadIds: readonly string[],
  claimant: string,
): string[] {
  const released: string[] = [];
  for (const uploadId of uploadIds) {
    const claimants = state.uploads.get(uploadId);
    if (!claimants?.delete(claimant)) continue;
    if (claimants.size === 0) {
      state.uploads.delete(uploadId);
      released.push(uploadId);
    }
  }
  return released;
}

function seeDevice(state: ReferenceState, device: UploadDevice, reports: boolean): DeviceRecord {
  const existing = state.devices.get(device.key);
  const record: DeviceRecord = {
    label: device.label,
    lastSeenAt: new Date().toISOString(),
    reportsDrafts: reports || (existing?.reportsDrafts ?? false),
    fresh: existing?.fresh ?? [],
  };
  state.devices.set(device.key, record);
  return record;
}
