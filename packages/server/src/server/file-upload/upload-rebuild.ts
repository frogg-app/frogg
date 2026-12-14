import { readdir, stat } from "node:fs/promises";
import { join } from "node:path";

import type { NativeUploadScanResult } from "../agent/agent-sdk-types.js";
import {
  PRE_TRACKING_CLAIMANT,
  UNKNOWN_MENTION_CLAIMANT,
  isDraftClaimant,
  type ReferenceState,
  type UploadReferenceStore,
} from "./upload-references.js";

export type UploadRebuildStatus =
  /** A conversation of this daemon mentions it: claimed by that agent. */
  | "conversation"
  /** An unsent draft on some device holds it. */
  | "draft"
  /** Mentioned in a provider's conversations no agent of this daemon owns: kept. */
  | "unknown"
  /** Nothing proves it unused yet (the record was unreadable): kept. */
  | "kept"
  /** Nothing mentions or holds it: deleted when the rebuild is applied. */
  | "reclaimable";

export interface UploadRebuildEntry {
  uploadId: string;
  fileName: string | null;
  size: number | null;
  status: UploadRebuildStatus;
  agentIds: string[];
  devices: string[];
}

export interface UploadRebuildAgent {
  id: string;
  title: string | null;
  provider: string;
  /** The provider session ids this agent's conversation is stored under. */
  sessionIds: string[];
}

export interface UploadRebuildPlan {
  /**
   * backfill: the record is readable, so unsent drafts are known and unused uploads can go.
   * recovery: the record is unreadable, so drafts are unknown until each device reports again;
   * nothing is deleted, and everything not otherwise claimed stays kept.
   */
  mode: "backfill" | "recovery";
  uploads: UploadRebuildEntry[];
  /** Agents whose conversations could not be searched; while any exist nothing is deleted
   * unless a person accepts it. */
  unauditable: Array<{ agentId: string; title: string | null; provider: string; reason: string }>;
  scanErrors: string[];
  /** Devices that have never reported their drafts; their drafts may still hold files. */
  devicesNotReporting: Array<{ label: string; lastSeenAt: string }>;
  trackingSince: string | null;
}

export interface UploadRebuildDeps {
  store: UploadReferenceStore;
  uploadsRoot: string;
  listAgents: () => Promise<UploadRebuildAgent[]>;
  /** Every provider that can search its conversations, with what it found. */
  scanProviders: (uploadIds: string[]) => Promise<Map<string, NativeUploadScanResult>>;
}

/**
 * Rebuilds the upload record from what is actually on this machine: every upload under
 * `<home>/uploads/`, searched for in every conversation the providers keep, plus the drafts the
 * devices have reported. It serves the backfill of uploads that predate tracking and recovery
 * from an unreadable record. Nothing is deleted by age: an upload is deleted only when nothing
 * mentions or holds it, every conversation could be searched (or a person accepted the ones
 * that could not), and the person confirmed the list.
 */
export class UploadRebuildService {
  constructor(private readonly deps: UploadRebuildDeps) {}

  async plan(): Promise<UploadRebuildPlan> {
    return (await this.compute()).plan;
  }

  /**
   * Applies a fresh plan. Returns it with the deleted upload ids. Deletes nothing in recovery
   * mode, nor while any conversation could not be searched unless `acceptUnaudited`.
   */
  async apply(options: {
    acceptUnaudited: boolean;
  }): Promise<{ plan: UploadRebuildPlan; deletedUploadIds: string[] }> {
    const { plan, mentions } = await this.compute();
    const mayDelete =
      plan.mode === "backfill" &&
      (options.acceptUnaudited || (plan.unauditable.length === 0 && plan.scanErrors.length === 0));
    const candidates = new Set(
      mayDelete
        ? plan.uploads
            .filter((entry) => entry.status === "reclaimable")
            .map((entry) => entry.uploadId)
        : [],
    );
    const present = new Set(plan.uploads.map((entry) => entry.uploadId));
    const deletedUploadIds = await this.deps.store.rebuild((current) =>
      rebuildState(current, present, mentions, candidates),
    );
    return { plan, deletedUploadIds };
  }

  private async compute(): Promise<{ plan: UploadRebuildPlan; mentions: Map<string, Mention> }> {
    const uploads = await this.listUploads();
    const uploadIds = uploads.map((upload) => upload.uploadId);
    const snapshot = await this.deps.store.snapshot();
    const current = snapshot.readable ? snapshot.state : null;
    const agents = await this.deps.listAgents();
    const scans = await this.deps.scanProviders(uploadIds);

    const agentBySession = new Map<string, UploadRebuildAgent>();
    for (const agent of agents) {
      for (const sessionId of agent.sessionIds) agentBySession.set(sessionId, agent);
    }
    const mentions = new Map<string, Mention>();
    const mention = (uploadId: string) => {
      const existing = mentions.get(uploadId) ?? { agentIds: new Set<string>(), unknown: false };
      mentions.set(uploadId, existing);
      return existing;
    };
    const scanErrors: string[] = [];
    const failedProviders = new Map<string, string>();
    for (const [provider, scan] of scans) {
      for (const error of scan.errors) scanErrors.push(`${provider}: ${error}`);
      if (scan.errors.length > 0) failedProviders.set(provider, scan.errors[0] ?? "scan failed");
      for (const found of scan.mentions) {
        const agent = found.sessionId ? agentBySession.get(found.sessionId) : undefined;
        if (agent) mention(found.uploadId).agentIds.add(agent.id);
        else mention(found.uploadId).unknown = true;
      }
    }
    const unauditable = agents
      .filter((agent) => !scans.has(agent.provider) || failedProviders.has(agent.provider))
      .map((agent) => ({
        agentId: agent.id,
        title: agent.title,
        provider: agent.provider,
        reason:
          failedProviders.get(agent.provider) ??
          `${agent.provider} cannot search its conversations`,
      }));

    const deviceLabels = new Map(
      [...(current?.devices ?? new Map())].map(([key, device]) => [key, device.label]),
    );
    const plan: UploadRebuildPlan = {
      mode: current ? "backfill" : "recovery",
      uploads: uploads.map((upload) => {
        const found = mentions.get(upload.uploadId);
        const claimants = [...(current?.uploads.get(upload.uploadId) ?? [])];
        const agentIds = new Set(found?.agentIds ?? []);
        for (const claimant of claimants) {
          if (isAgentClaimant(claimant)) agentIds.add(claimant);
        }
        const devices = claimants
          .filter(isDraftClaimant)
          .map((claimant) => deviceLabels.get(claimant.slice("draft:".length)) ?? claimant);
        return {
          uploadId: upload.uploadId,
          fileName: upload.fileName,
          size: upload.size,
          agentIds: [...agentIds],
          devices,
          status: classify({
            agentIds,
            devices,
            unknown: Boolean(found?.unknown) || claimants.includes(UNKNOWN_MENTION_CLAIMANT),
            recovery: current === null,
          }),
        };
      }),
      unauditable,
      scanErrors,
      devicesNotReporting: [...(current?.devices.values() ?? [])]
        .filter((device) => !device.reportsDrafts)
        .map((device) => ({ label: device.label, lastSeenAt: device.lastSeenAt })),
      trackingSince: current?.trackingSince ?? null,
    };
    return { plan, mentions };
  }

  private async listUploads(): Promise<
    Array<{ uploadId: string; fileName: string | null; size: number | null }>
  > {
    let entries;
    try {
      entries = await readdir(this.deps.uploadsRoot, { withFileTypes: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [];
      throw error;
    }
    const uploads = [];
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      let fileName: string | null = null;
      let size: number | null = null;
      try {
        [fileName = null] = await readdir(join(this.deps.uploadsRoot, entry.name));
        if (fileName) size = (await stat(join(this.deps.uploadsRoot, entry.name, fileName))).size;
      } catch {
        // Listed without a name or size; it is still an upload to account for.
      }
      uploads.push({ uploadId: entry.name, fileName, size });
    }
    return uploads.sort((left, right) => left.uploadId.localeCompare(right.uploadId));
  }
}

export interface Mention {
  agentIds: Set<string>;
  unknown: boolean;
}

function isAgentClaimant(claimant: string): boolean {
  return (
    claimant !== PRE_TRACKING_CLAIMANT &&
    claimant !== UNKNOWN_MENTION_CLAIMANT &&
    !isDraftClaimant(claimant)
  );
}

function classify(input: {
  agentIds: Set<string>;
  devices: string[];
  unknown: boolean;
  recovery: boolean;
}): UploadRebuildStatus {
  if (input.agentIds.size > 0) return "conversation";
  if (input.devices.length > 0) return "draft";
  if (input.unknown) return "unknown";
  return input.recovery ? "kept" : "reclaimable";
}

/**
 * The rebuilt record, computed against the record as it is when applied. Claims made since
 * the plan (a send, a device's sync) are kept, and such an upload is not deleted.
 */
export function rebuildState(
  current: ReferenceState | null,
  present: ReadonlySet<string>,
  mentions: ReadonlyMap<string, Mention>,
  candidates: ReadonlySet<string>,
): { state: ReferenceState; deleteIds: string[] } {
  const uploads = new Map<string, Set<string>>();
  const deleteIds: string[] = [];
  for (const uploadId of present) {
    const claimants = new Set<string>();
    const existing = current?.uploads.get(uploadId) ?? new Set<string>();
    // Every live claim survives the rebuild; only the blanket pre-tracking freeze is replaced.
    for (const claimant of existing) {
      if (claimant !== PRE_TRACKING_CLAIMANT) claimants.add(claimant);
    }
    const found = mentions.get(uploadId);
    for (const agentId of found?.agentIds ?? []) claimants.add(agentId);
    if (found?.unknown) claimants.add(UNKNOWN_MENTION_CLAIMANT);
    if (claimants.size === 0) {
      if (candidates.has(uploadId)) {
        deleteIds.push(uploadId);
        continue;
      }
      // Not proven unused (recovery, unaudited conversations, or new since the plan): kept.
      claimants.add(PRE_TRACKING_CLAIMANT);
    }
    uploads.set(uploadId, claimants);
  }
  // An upload the plan did not list (made while it scanned) keeps its claims untouched.
  for (const [uploadId, claimants] of current?.uploads ?? []) {
    if (!present.has(uploadId)) uploads.set(uploadId, new Set(claimants));
  }
  return {
    state: {
      trackingSince: current?.trackingSince ?? new Date().toISOString(),
      uploads,
      devices: current?.devices ?? new Map(),
    },
    deleteIds,
  };
}
