import type { Logger } from "pino";

import type { StoredAgentRecord } from "../agent/agent-storage.js";

export const AUTO_ARCHIVE_IDLE_SWEEP_INTERVAL_MS = 60 * 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;

type IdleCandidate = Pick<
  StoredAgentRecord,
  "id" | "updatedAt" | "lastActivityAt" | "archivedAt" | "internal"
>;

/**
 * Agents to archive: not archived, not internal, not running now, and whose last
 * activity (falling back to `updatedAt`) is older than `days`. `days <= 0` is off.
 */
export function selectIdleAgentsToArchive(input: {
  records: readonly IdleCandidate[];
  days: number | null | undefined;
  now: number;
  isBusy: (agentId: string) => boolean;
}): string[] {
  const days = input.days ?? 0;
  if (!Number.isFinite(days) || days <= 0) {
    return [];
  }
  const cutoff = input.now - days * DAY_MS;
  const ids: string[] = [];
  for (const record of input.records) {
    if (record.archivedAt || record.internal) continue;
    const lastActivity = Date.parse(record.lastActivityAt ?? record.updatedAt);
    if (!Number.isFinite(lastActivity) || lastActivity >= cutoff) continue;
    if (input.isBusy(record.id)) continue;
    ids.push(record.id);
  }
  return ids;
}

export interface AutoArchiveIdleOptions {
  getDays: () => number | null | undefined;
  listRecords: () => Promise<IdleCandidate[]>;
  isBusy: (agentId: string) => boolean;
  archive: (agentId: string) => Promise<unknown>;
  logger: Logger;
  intervalMs?: number;
  now?: () => number;
}

/** One sweep pass. Returns the ids it archived. */
export async function runAutoArchiveIdleSweep(options: AutoArchiveIdleOptions): Promise<string[]> {
  const days = options.getDays();
  if (!days || days <= 0) return [];
  const ids = selectIdleAgentsToArchive({
    records: await options.listRecords(),
    days,
    now: (options.now ?? Date.now)(),
    isBusy: options.isBusy,
  });
  const archived: string[] = [];
  for (const agentId of ids) {
    // Re-check: an agent may have started since the listing.
    if (options.isBusy(agentId)) continue;
    try {
      await options.archive(agentId);
      archived.push(agentId);
    } catch (error) {
      options.logger.warn({ err: error, agentId }, "Auto-archive of idle agent failed");
    }
  }
  if (archived.length > 0) {
    options.logger.info({ count: archived.length, days }, "Auto-archived idle agents");
  }
  return archived;
}

/** Sweeps on start and then every `intervalMs` (hourly). Returns a stop function. */
export function startAutoArchiveIdleSweep(options: AutoArchiveIdleOptions): () => void {
  const log = options.logger.child({ module: "auto-archive-idle" });
  const opts = { ...options, logger: log };
  let running = false;
  const tick = () => {
    if (running) return;
    running = true;
    void runAutoArchiveIdleSweep(opts)
      .catch((error) => log.warn({ err: error }, "Idle agent sweep failed"))
      .finally(() => {
        running = false;
      });
  };
  tick();
  const timer = setInterval(tick, options.intervalMs ?? AUTO_ARCHIVE_IDLE_SWEEP_INTERVAL_MS);
  timer.unref?.();
  return () => clearInterval(timer);
}
