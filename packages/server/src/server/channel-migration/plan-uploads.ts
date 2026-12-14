import os from "node:os";
import path from "node:path";
import type { StoredAgentRecord } from "../agent/agent-storage.js";
import { digestTree, findClaudeTranscript, type PathRewrite } from "./paths.js";
import type { HomeSnapshot } from "./snapshot.js";
import {
  cloneState,
  isDraftClaimant,
  PRE_TRACKING_CLAIMANT,
  serializeReferenceState,
  startTrackingState,
  UNKNOWN_MENTION_CLAIMANT,
  type ReferenceState,
} from "../file-upload/upload-references.js";

/**
 * "move": every conversation that sent it migrates and has its transcript rewritten, so the
 * source copy goes. "copy": a conversation that stays (or one whose transcript cannot be
 * rewritten) still names the source file, so both homes keep one. "keep": no migrating transcript
 * can be rewritten to the copy, so it stays where every reference already points.
 */
export interface PlanUpload {
  uploadId: string;
  bytes: number;
  action: "move" | "copy" | "keep";
  reason: string | null;
  /** Migrating agents whose conversations sent it. */
  agentIds: string[];
}

export interface PlanUploads {
  uploads: PlanUpload[];
  /** Uploads no conversation is recorded as sending (sent before references were kept). */
  unowned: { count: number; bytes: number };
  totals: Record<PlanUpload["action"], { count: number; bytes: number }>;
}

export interface UploadWork {
  copies: { from: string; to: string }[];
  /** Source upload folders removed once the destination has committed. */
  moved: string[];
  /** Transcripts (by their path in the source layout) whose upload paths are rewritten. */
  transcriptRewrites: { file: string; rewrites: PathRewrite[] }[];
  /** The references files to write, or null to leave a file as it is. */
  destinationReferences: string | null;
  sourceReferences: string | null;
}

interface PlanUploadsInput {
  source: HomeSnapshot;
  destination: HomeSnapshot;
  migratingAgents: StoredAgentRecord[];
  claudeConfigDir?: string;
}

/** The transcript files this build can rewrite for an agent: Claude's, where it can find them. */
function rewritableTranscripts(
  agent: StoredAgentRecord,
  source: HomeSnapshot,
  claudeConfigDir: string | undefined,
): string[] {
  const persistence = agent.persistence;
  if (!persistence || persistence.provider !== "claude") return [];
  const sessionId =
    typeof persistence.nativeHandle === "string" ? persistence.nativeHandle : persistence.sessionId;
  const accountId = agent.config?.providerAccountId;
  const configDir =
    (accountId ? source.accounts.get(accountId)?.configDir : undefined) ??
    claudeConfigDir ??
    process.env.CLAUDE_CONFIG_DIR ??
    path.join(os.homedir(), ".claude");
  const transcript = findClaudeTranscript(agent.cwd, sessionId, configDir);
  return transcript ? [transcript] : [];
}

function total(uploads: PlanUpload[], action: PlanUpload["action"]) {
  const matching = uploads.filter((upload) => upload.action === action);
  return { count: matching.length, bytes: matching.reduce((sum, upload) => sum + upload.bytes, 0) };
}

/**
 * PENDING DECISION: which claims on an upload stay with the source.
 * Proposed: every claim except a migrating conversation's. That covers conversations that do
 * not migrate, and the store's non-conversation claimants: PRE_TRACKING_CLAIMANT (the upload
 * predates tracking), UNKNOWN_MENTION_CLAIMANT, and `draft:<device>` (an unsent draft on one of
 * the source's clients). An upload with any staying claim is copied, never moved.
 */
export function claimStaysInSource(
  claimant: string,
  migratingAgentIds: ReadonlySet<string>,
): boolean {
  return !migratingAgentIds.has(claimant);
}

/**
 * PENDING DECISION: the destination's references before migrated claims
 * are added. Proposed: its own record when it has one; otherwise the record its store would
 * start from, with every upload already in the destination claimed by PRE_TRACKING_CLAIMANT,
 * so the destination daemon does not find those uploads untracked.
 */
export function destinationReferenceState(destination: HomeSnapshot, now: string): ReferenceState {
  return destination.uploadReferences
    ? cloneState(destination.uploadReferences)
    : startTrackingState([...destination.uploads.keys()], now);
}

/** Why an upload a migrating conversation sent is copied rather than moved, if it is. */
function copyReason(staying: string[], senders: string[], rewritable: string[]): string | null {
  if (staying.some((claimant) => claimant === PRE_TRACKING_CLAIMANT)) {
    return "It predates upload tracking, so the source keeps it";
  }
  if (staying.some(isDraftClaimant)) return "A draft on one of the source's clients still holds it";
  if (staying.some((claimant) => claimant === UNKNOWN_MENTION_CLAIMANT)) {
    return "A conversation outside this daemon mentions it";
  }
  if (staying.length > 0) return "A conversation that stays also sent it";
  if (rewritable.length < senders.length) {
    return "A migrating conversation's transcript cannot be rewritten (not Claude)";
  }
  return null;
}

/**
 * Decide what happens to each upload the migrating conversations sent, from the source's
 * upload references. An upload claimed by nothing but tracking that predates it is never moved:
 * it is only counted.
 */
export function planUploads(input: PlanUploadsInput): {
  plan: PlanUploads;
  work: UploadWork;
  blockers: string[];
} {
  const { source, destination } = input;
  const migrating = new Set(input.migratingAgents.map((agent) => agent.id));
  const transcripts = new Map(
    input.migratingAgents.map((agent) => [
      agent.id,
      rewritableTranscripts(agent, source, input.claudeConfigDir),
    ]),
  );
  const blockers: string[] = [];
  const uploads: PlanUpload[] = [];
  const work: UploadWork = {
    copies: [],
    moved: [],
    transcriptRewrites: [],
    destinationReferences: null,
    sourceReferences: null,
  };
  const sourceState = source.uploadReferences ? cloneState(source.uploadReferences) : null;
  const destinationState = destinationReferenceState(destination, new Date().toISOString());
  const rewritesByTranscript = new Map<string, PathRewrite[]>();
  let claimsChanged = false;

  for (const [uploadId, claimants] of source.uploadReferences?.uploads ?? []) {
    const senders = [...claimants].filter((claimant) => migrating.has(claimant)).sort();
    const entry = source.uploads.get(uploadId);
    if (senders.length === 0 || !entry) continue;
    const staying = [...claimants].filter((claimant) => claimStaysInSource(claimant, migrating));
    const rewritable = senders.filter((agentId) => (transcripts.get(agentId) ?? []).length > 0);
    const plan: PlanUpload = {
      uploadId,
      bytes: entry.bytes,
      action: "keep",
      reason: null,
      agentIds: senders,
    };
    uploads.push(plan);
    if (rewritable.length === 0) {
      plan.reason = "No migrating transcript naming it can be rewritten; it stays where it is";
      continue;
    }
    plan.reason = copyReason(staying, senders, rewritable);
    plan.action = plan.reason ? "copy" : "move";
    const to = path.join(destination.home, "uploads", uploadId);
    const existing = destination.uploads.get(uploadId);
    if (existing && digestTree(existing.dir) !== digestTree(entry.dir)) {
      blockers.push(`Upload ${uploadId} already exists in the destination with other content`);
      continue;
    }
    if (!existing) work.copies.push({ from: entry.dir, to });
    if (plan.action === "move") work.moved.push(entry.dir);
    for (const agentId of rewritable) {
      for (const file of transcripts.get(agentId) ?? []) {
        const list = rewritesByTranscript.get(file) ?? [];
        list.push({ from: entry.dir, to });
        rewritesByTranscript.set(file, list);
      }
    }
    // The destination's claims are the conversations now naming its copy. In the source, every
    // other claim stays (a conversation that could not be rewritten keeps the file alive there).
    destinationState.uploads.set(
      uploadId,
      new Set([...(destinationState.uploads.get(uploadId) ?? []), ...rewritable]),
    );
    const remaining = sourceState?.uploads.get(uploadId);
    for (const agentId of rewritable) remaining?.delete(agentId);
    if (plan.action === "move") sourceState?.uploads.delete(uploadId);
    claimsChanged = true;
  }

  work.transcriptRewrites = [...rewritesByTranscript].map(([file, rewrites]) => ({
    file,
    rewrites,
  }));
  if (sourceState && claimsChanged) {
    work.destinationReferences = serializeReferenceState(destinationState);
    work.sourceReferences = serializeReferenceState(sourceState);
  }
  const unowned = [...source.uploads.values()].filter((upload) => {
    const claimants = source.uploadReferences?.uploads.get(upload.id);
    return !claimants || [...claimants].every((claimant) => claimant === PRE_TRACKING_CLAIMANT);
  });
  return {
    plan: {
      uploads: uploads.sort((left, right) => left.uploadId.localeCompare(right.uploadId)),
      unowned: {
        count: unowned.length,
        bytes: unowned.reduce((sum, upload) => sum + upload.bytes, 0),
      },
      totals: {
        move: total(uploads, "move"),
        copy: total(uploads, "copy"),
        keep: total(uploads, "keep"),
      },
    },
    work,
    blockers,
  };
}
