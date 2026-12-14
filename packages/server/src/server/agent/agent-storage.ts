import { promises as fs, type Dirent } from "node:fs";
import path from "node:path";
import { z } from "zod";
import type { Logger } from "pino";

import { writeJsonFileAtomic } from "../atomic-file.js";
import { AgentFeatureSchema, AgentStatusSchema } from "../messages.js";
import { toStoredAgentRecord } from "./agent-projections.js";
import type { ManagedAgent } from "./agent-manager.js";
import type { AgentSessionConfig, CleanCutMarker } from "./agent-sdk-types.js";
import { AgentOwnerSchema, daemonExecutionKey, type DaemonAgentOwner } from "./agent-owner.js";

const SERIALIZABLE_CONFIG_SCHEMA = z
  .object({
    modeId: z.string().nullable().optional(),
    model: z.string().nullable().optional(),
    thinkingOptionId: z.string().nullable().optional(),
    // COMPAT(perAgentProviderAccounts): added in v1.3.6, remove after 2027-09-17.
    providerAccountId: z.string().nullable().optional(),
    featureValues: z.record(z.string(), z.unknown()).nullable().optional(),
    providerOptions: z.record(z.string(), z.json()).nullable().optional(),
    toolPolicy: z
      .object({
        preapproved: z.array(
          z.object({ kind: z.literal("mcp"), server: z.string(), tool: z.string() }).strict(),
        ),
      })
      .strict()
      .nullable()
      .optional(),
    systemPrompt: z.string().nullable().optional(),
    mcpServers: z.record(z.string(), z.any()).nullable().optional(),
  })
  .nullable()
  .optional();

const PERSISTENCE_HANDLE_SCHEMA = z
  .object({
    provider: z.string(),
    sessionId: z.string(),
    nativeHandle: z.any().optional(),
    metadata: z.record(z.string(), z.any()).optional(),
  })
  .nullable()
  .optional();

/**
 * COMPAT(persistedAgentUsage): added in v1.5.10. Usage used to live only in the
 * running agent, so a daemon restart — or a session the daemon had not loaded —
 * left the context meter and the stale-context warning with nothing to show for
 * a conversation that plainly had a context. The last figures are persisted so
 * they survive both.
 */
const STORED_AGENT_USAGE_SCHEMA = z
  .object({
    inputTokens: z.number().optional(),
    cachedInputTokens: z.number().optional(),
    cacheCreationInputTokens: z.number().optional(),
    outputTokens: z.number().optional(),
    totalCostUsd: z.number().optional(),
    contextWindowMaxTokens: z.number().optional(),
    contextWindowUsedTokens: z.number().optional(),
  })
  .optional();

/**
 * A worktree the agent's provider made inside the session (Claude Code's Agent-tool isolation
 * or `EnterWorktree`), registered through `agent worktree register` so the agent owns it.
 */
export const PROVIDER_WORKTREE_SCHEMA = z.object({
  path: z.string(),
  branch: z.string().nullable(),
  repoRoot: z.string().nullable(),
  createdAt: z.string(),
  /** The provider session that made it, when the registration named one. */
  providerSessionId: z.string().optional(),
});
export type ProviderWorktreeRecord = z.infer<typeof PROVIDER_WORKTREE_SCHEMA>;

/**
 * COMPAT(cleanCutMetadata): added in v1.6.11. A clean cut as recorded on the
 * agent: enough to put the conversations it ended back in the timeline after a
 * restart. Unknown keys pass through so a newer daemon's fields survive.
 */
const STORED_CLEAN_CUT_SCHEMA = z
  .object({
    summary: z.string(),
    previousSessionId: z.string().optional(),
    previousProvider: z.string().optional(),
    previousModel: z.string().optional(),
    provider: z.string().optional(),
    model: z.string().optional(),
    summaryModel: z.string().optional(),
    summaryUsage: z
      .object({
        inputTokens: z.number().optional(),
        cachedInputTokens: z.number().optional(),
        outputTokens: z.number().optional(),
        totalCostUsd: z.number().optional(),
      })
      .optional(),
    previousContextTokens: z.number().optional(),
    reason: z.string().optional(),
    cutAt: z.string().optional(),
    previousTranscriptPath: z.string().optional(),
    previousIdleMs: z.number().optional(),
    previousCacheState: z.string().optional(),
    // COMPAT(cleanCutCost): added in v1.6.11.
    previousContinuationCostUsd: z.object({ warm: z.number(), cold: z.number() }).optional(),
    summaryCostUsd: z.number().optional(),
    nextPreambleCostUsd: z.number().optional(),
  })
  .passthrough();

export const STORED_AGENT_SCHEMA = z.object({
  id: z.string(),
  provider: z.string(),
  cwd: z.string(),
  workspaceId: z.string().optional(),
  createdAt: z.string(),
  updatedAt: z.string(),
  lastActivityAt: z.string().optional(),
  lastUserMessageAt: z.string().nullable().optional(),
  title: z.string().nullable().optional(),
  labels: z.record(z.string(), z.string()).default({}),
  lastStatus: AgentStatusSchema.default("closed"),
  lastModeId: z.string().nullable().optional(),
  config: SERIALIZABLE_CONFIG_SCHEMA,
  runtimeInfo: z
    .object({
      provider: z.string(),
      sessionId: z.string().nullable(),
      model: z.string().nullable().optional(),
      thinkingOptionId: z.string().nullable().optional(),
      modeId: z.string().nullable().optional(),
      extra: z.record(z.string(), z.unknown()).optional(),
    })
    .optional(),
  features: z.array(AgentFeatureSchema).optional(),
  persistence: PERSISTENCE_HANDLE_SCHEMA,
  lastError: z.string().nullable().optional(),
  lastUsage: STORED_AGENT_USAGE_SCHEMA,
  // COMPAT(agentUsageTotals): added in v1.6.10.
  usageTotals: z
    .object({
      turns: z.number(),
      inputTokens: z.number(),
      cachedInputTokens: z.number(),
      cacheCreationInputTokens: z.number(),
      outputTokens: z.number(),
      // COMPAT(agentUsageTotalsCost): added in v1.6.15.
      totalCostUsd: z.number().optional(),
      lastReportedCostUsd: z.number().optional(),
    })
    .optional()
    .catch(undefined),
  /** COMPAT(lastUsageAt): added in v1.5.44. When `lastUsage` was reported. */
  lastUsageAt: z.string().nullable().optional(),
  requiresAttention: z.boolean().optional(),
  attentionReason: z.enum(["finished", "error", "permission"]).nullable().optional(),
  attentionTimestamp: z.string().nullable().optional(),
  internal: z.boolean().optional(),
  archivedAt: z.string().nullable().optional(),
  owner: AgentOwnerSchema.optional(),
  /**
   * Set when the daemon shut down while this agent was mid-turn. Startup uses it
   * to auto-continue the agent. Snapshot projections never carry it forward, so
   * any normal persist after that clears it.
   */
  interruptedTurn: z.object({ at: z.string(), reason: z.string() }).nullable().optional(),
  /** Worktrees the provider made for this agent; recorded, since nothing else ties them to it. */
  providerWorktrees: z.array(PROVIDER_WORKTREE_SCHEMA).optional(),
  /** COMPAT(cleanCutMetadata): added in v1.6.11. Every clean cut on this agent, oldest first. */
  cleanCuts: z.array(STORED_CLEAN_CUT_SCHEMA).optional().catch(undefined),
});

export type SerializableAgentConfig = Pick<
  AgentSessionConfig,
  | "modeId"
  | "model"
  | "thinkingOptionId"
  | "providerAccountId"
  | "featureValues"
  | "providerOptions"
  | "toolPolicy"
  | "systemPrompt"
  | "mcpServers"
>;

export type StoredAgentRecord = z.infer<typeof STORED_AGENT_SCHEMA>;
export type StoredAgentAttention = Pick<
  StoredAgentRecord,
  "requiresAttention" | "attentionReason" | "attentionTimestamp"
> &
  Partial<Pick<StoredAgentRecord, "updatedAt">>;
export function parseStoredAgentRecord(value: unknown): StoredAgentRecord {
  return STORED_AGENT_SCHEMA.parse(value);
}

export class AgentStorage {
  private cache: Map<string, StoredAgentRecord> = new Map();
  private pathById: Map<string, string> = new Map();
  private pathsById: Map<string, Set<string>> = new Map();
  private pendingWrites: Map<string, Promise<void>> = new Map();
  private deleting: Set<string> = new Set();
  // Top-level fields a newer build wrote that this one does not know: kept on every rewrite so
  // this build never strips them.
  private unknownFieldsById: Map<string, Record<string, unknown>> = new Map();
  private daemonAgentIdsByExecution: Map<string, string> = new Map();
  private daemonExecutionKeysByAgentId: Map<string, string> = new Map();
  private loaded = false;
  private baseDir: string;
  private loadPromise: Promise<StoredAgentRecord[]> | null = null;
  private logger: Logger;

  constructor(baseDir: string, logger: Logger) {
    this.baseDir = baseDir;
    this.logger = logger.child({ module: "agent", component: "agent-storage" });
  }

  /** The folder every record lives under, one subfolder per cwd. */
  get rootDirectory(): string {
    return this.baseDir;
  }

  async initialize(): Promise<void> {
    await this.load();
  }

  async list(): Promise<StoredAgentRecord[]> {
    await this.load();
    return Array.from(this.cache.values());
  }

  async get(agentId: string): Promise<StoredAgentRecord | null> {
    await this.load();
    return this.cache.get(agentId) ?? null;
  }

  async listByProviderSession(
    provider: string,
    providerHandleId: string,
  ): Promise<StoredAgentRecord[]> {
    await this.load();
    return Array.from(this.cache.values()).filter(
      (record) =>
        record.persistence?.provider === provider &&
        (record.persistence.sessionId === providerHandleId ||
          record.persistence.nativeHandle === providerHandleId),
    );
  }

  async listByWorkspace(workspaceId: string): Promise<StoredAgentRecord[]> {
    await this.load();
    return Array.from(this.cache.values()).filter((record) => record.workspaceId === workspaceId);
  }

  async findByDaemonExecution(owner: DaemonAgentOwner): Promise<StoredAgentRecord | null> {
    await this.load();
    const agentId = this.daemonAgentIdsByExecution.get(daemonExecutionKey(owner));
    return agentId ? (this.cache.get(agentId) ?? null) : null;
  }

  async upsert(record: StoredAgentRecord): Promise<void> {
    await this.load();
    await this.queueRecordWrite(record);
  }

  private queueRecordWrite(record: StoredAgentRecord): Promise<void> {
    return this.queueRecordMutation(record.id, () => record);
  }

  private queueRecordMutation(
    agentId: string,
    mutate: (existing: StoredAgentRecord | null) => StoredAgentRecord,
  ): Promise<void> {
    const prev = this.pendingWrites.get(agentId) ?? Promise.resolve();
    const next = prev.then(async () => {
      if (this.deleting.has(agentId)) {
        return undefined;
      }

      const record = mutate(this.cache.get(agentId) ?? null);
      await this.writeRecord(record);
      return undefined;
    });

    const tracked = next.finally(() => {
      if (this.pendingWrites.get(agentId) === tracked) {
        this.pendingWrites.delete(agentId);
      }
    });

    this.pendingWrites.set(agentId, tracked);
    return tracked;
  }

  private async writeRecord(record: StoredAgentRecord): Promise<void> {
    const agentId = record.id;
    const nextPath = this.buildRecordPath(record);
    const previousPath = this.pathById.get(agentId);

    const unknown = this.unknownFieldsById.get(agentId);
    await writeJsonFileAtomic(nextPath, unknown ? { ...unknown, ...record } : record);
    this.addIndexedPath(agentId, nextPath);

    if (previousPath && previousPath !== nextPath) {
      try {
        await fs.unlink(previousPath);
      } catch {
        // ignore cleanup errors
      }
      this.removeIndexedPath(agentId, previousPath);
    }

    this.cache.set(agentId, record);
    this.indexOwner(record);
    this.pathById.set(agentId, nextPath);
  }

  beginDelete(agentId: string): void {
    this.deleting.add(agentId);
  }

  async remove(agentId: string): Promise<void> {
    await this.load();
    this.beginDelete(agentId);
    await (this.pendingWrites.get(agentId) ?? Promise.resolve());
    const paths = Array.from(this.pathsById.get(agentId) ?? []);
    await Promise.all(
      paths.map(async (filePath) => {
        try {
          await fs.unlink(filePath);
        } catch (error) {
          const code = (error as NodeJS.ErrnoException).code;
          if (code && code !== "ENOENT") {
            this.logger.warn(
              { err: error, agentId, filePath },
              "Failed to remove agent record file",
            );
          }
        }
      }),
    );

    this.cache.delete(agentId);
    this.unknownFieldsById.delete(agentId);
    this.removeOwnerIndex(agentId);
    this.pathById.delete(agentId);
    this.pathsById.delete(agentId);
  }

  async applySnapshot(
    agent: ManagedAgent,
    options?: { title?: string | null; internal?: boolean },
  ): Promise<void> {
    await this.load();
    const hasTitleOverride =
      options !== undefined && Object.prototype.hasOwnProperty.call(options, "title");
    const hasInternalOverride =
      options !== undefined && Object.prototype.hasOwnProperty.call(options, "internal");
    await this.queueRecordMutation(agent.id, (existing) => {
      const record = toStoredAgentRecord(agent, {
        title: hasTitleOverride ? (options?.title ?? null) : (existing?.title ?? null),
        createdAt: existing?.createdAt,
        internal: hasInternalOverride ? options?.internal : (agent.internal ?? existing?.internal),
      });

      // Preserve soft-delete/archive status across snapshot flushes. The
      // projection runs inside the per-agent write queue so it cannot commit a
      // stale pre-archive record after the archive mutation.
      if (existing && existing.archivedAt !== undefined) {
        record.archivedAt = existing.archivedAt;
      }
      // Registrations live only on the record; the live agent never carries them.
      if (existing?.providerWorktrees) {
        record.providerWorktrees = existing.providerWorktrees;
      }
      if (existing?.cleanCuts) {
        record.cleanCuts = existing.cleanCuts;
      }
      return record;
    });
  }

  async markInterruptedTurn(
    agentIds: readonly string[],
    interruptedTurn: { at: string; reason: string },
  ): Promise<void> {
    await this.load();
    await Promise.all(
      agentIds.map((agentId) =>
        this.queueRecordMutation(agentId, (existing) => {
          if (!existing) {
            throw new Error(`Agent ${agentId} not found`);
          }
          return { ...existing, interruptedTurn };
        }).catch((error) => {
          this.logger.warn({ err: error, agentId }, "Failed to mark interrupted turn");
        }),
      ),
    );
  }

  async clearInterruptedTurn(agentId: string): Promise<void> {
    await this.load();
    const existing = this.cache.get(agentId);
    if (!existing?.interruptedTurn) {
      return;
    }
    await this.queueRecordMutation(agentId, (current) => {
      if (!current) {
        throw new Error(`Agent ${agentId} not found`);
      }
      return { ...current, interruptedTurn: null };
    });
  }

  /**
   * Records a provider-made worktree against the agent, replacing an earlier registration of
   * the same path. Queued with the agent's other writes, so a snapshot flush cannot drop it.
   */
  async addProviderWorktree(agentId: string, worktree: ProviderWorktreeRecord): Promise<void> {
    await this.load();
    await this.queueRecordMutation(agentId, (existing) => {
      if (!existing) {
        throw new Error(`Agent ${agentId} not found`);
      }
      const others = (existing.providerWorktrees ?? []).filter(
        (entry) => entry.path !== worktree.path,
      );
      return { ...existing, providerWorktrees: [...others, worktree] };
    });
  }

  /**
   * Records a clean cut against the agent. Queued with its other writes, so a
   * snapshot flush cannot drop it; a missing record (an internal agent) is left alone.
   */
  async appendCleanCut(agentId: string, marker: CleanCutMarker): Promise<void> {
    await this.load();
    if (!this.cache.has(agentId)) return;
    await this.queueRecordMutation(agentId, (existing) => {
      if (!existing) {
        throw new Error(`Agent ${agentId} not found`);
      }
      return { ...existing, cleanCuts: [...(existing.cleanCuts ?? []), { ...marker }] };
    });
  }

  /** Drops the agent's registration of `worktreePath`; returns whether there was one. */
  async removeProviderWorktree(agentId: string, worktreePath: string): Promise<boolean> {
    await this.load();
    let removed = false;
    await this.queueRecordMutation(agentId, (existing) => {
      if (!existing) {
        throw new Error(`Agent ${agentId} not found`);
      }
      const current = existing.providerWorktrees ?? [];
      const kept = current.filter((entry) => entry.path !== worktreePath);
      removed = kept.length !== current.length;
      return { ...existing, providerWorktrees: kept };
    });
    return removed;
  }

  /**
   * Sets the agent's read state ("ready to review"). Queued with its other writes, so a write
   * made meanwhile, such as an archive or a new title, is kept. Returns the record written.
   */
  async setAttention(agentId: string, attention: StoredAgentAttention): Promise<StoredAgentRecord> {
    await this.load();
    let written: StoredAgentRecord | null = null;
    await this.queueRecordMutation(agentId, (existing) => {
      if (!existing) {
        throw new Error(`Agent ${agentId} not found`);
      }
      written = { ...existing, ...attention };
      return written;
    });
    if (!written) {
      throw new Error(`Agent ${agentId} was not written`);
    }
    return written;
  }

  /** The record file for the agent, or null when it has none on disk. */
  recordPath(agentId: string): string | null {
    return this.pathById.get(agentId) ?? null;
  }

  async setTitle(agentId: string, title: string): Promise<void> {
    await this.load();
    await this.waitForPendingWrite(agentId);
    const record = await this.get(agentId);
    if (!record) {
      throw new Error(`Agent ${agentId} not found`);
    }
    await this.upsert({ ...record, title });
  }

  async flush(): Promise<void> {
    await this.load().catch(() => undefined);
    const writes = Array.from(this.pendingWrites.values());
    await Promise.allSettled(writes);
  }

  private async load(): Promise<StoredAgentRecord[]> {
    if (this.loaded) {
      return Array.from(this.cache.values());
    }

    if (!this.loadPromise) {
      this.loadPromise = this.doLoad();
    }

    return this.loadPromise;
  }

  private async doLoad(): Promise<StoredAgentRecord[]> {
    this.cache.clear();
    this.pathById.clear();
    this.pathsById.clear();
    this.daemonAgentIdsByExecution.clear();
    this.daemonExecutionKeysByAgentId.clear();

    try {
      const records = await this.scanDisk();
      this.loaded = true;
      return records;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        this.loaded = true;
        return [];
      }
      this.logger.error({ err: error }, "Failed to load agents");
      this.loaded = true;
      return [];
    }
  }

  private async scanDisk(): Promise<StoredAgentRecord[]> {
    const records: StoredAgentRecord[] = [];
    let entries: Dirent[] = [];
    try {
      entries = await fs.readdir(this.baseDir, { withFileTypes: true });
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") {
        return [];
      }
      throw error;
    }

    const rootRecordPaths = entries
      .filter((entry) => entry.isFile() && entry.name.endsWith(".json"))
      .map((entry) => path.join(this.baseDir, entry.name));

    const projectDirs = entries
      .filter((entry) => entry.isDirectory())
      .map((entry) => path.join(this.baseDir, entry.name));

    const projectFileLists = await Promise.all(
      projectDirs.map(async (projectDir) => {
        try {
          const files = await fs.readdir(projectDir, { withFileTypes: true });
          return files
            .filter((file) => file.isFile() && file.name.endsWith(".json"))
            .map((file) => path.join(projectDir, file.name));
        } catch {
          return [];
        }
      }),
    );

    const allFilePaths = [...rootRecordPaths, ...projectFileLists.flat()];
    const loaded = await Promise.all(
      allFilePaths.map(async (filePath) => {
        const record = await this.readRecordFile(filePath);
        return record ? { record, filePath } : null;
      }),
    );

    for (const item of loaded) {
      if (!item) continue;
      const { record, filePath } = item;
      records.push(record);
      this.cache.set(record.id, record);
      this.indexOwner(record);
      this.pathById.set(record.id, filePath);
      this.addIndexedPath(record.id, filePath);
    }

    return records;
  }

  private async readRecordFile(filePath: string): Promise<StoredAgentRecord | null> {
    try {
      const content = await fs.readFile(filePath, "utf8");
      const parsed = JSON.parse(content);
      const record = parseStoredAgentRecord(parsed);
      const unknown = Object.entries(parsed as Record<string, unknown>).filter(
        ([key]) => !(key in record),
      );
      if (unknown.length > 0) this.unknownFieldsById.set(record.id, Object.fromEntries(unknown));
      return record;
    } catch (error) {
      this.logger.error({ err: error, filePath }, "Skipping invalid agent record");
      return null;
    }
  }

  private buildRecordPath(record: StoredAgentRecord): string {
    const projectDir = projectDirNameFromCwd(record.cwd);
    return path.join(this.baseDir, projectDir, `${record.id}.json`);
  }

  private addIndexedPath(agentId: string, filePath: string): void {
    const paths = this.pathsById.get(agentId) ?? new Set<string>();
    paths.add(filePath);
    this.pathsById.set(agentId, paths);
  }

  private removeIndexedPath(agentId: string, filePath: string): void {
    const paths = this.pathsById.get(agentId);
    if (!paths) {
      return;
    }
    paths.delete(filePath);
    if (paths.size === 0) {
      this.pathsById.delete(agentId);
    }
  }

  private indexOwner(record: StoredAgentRecord): void {
    this.removeOwnerIndex(record.id);
    if (record.owner?.kind === "daemon") {
      const key = daemonExecutionKey(record.owner);
      const previousAgentId = this.daemonAgentIdsByExecution.get(key);
      if (previousAgentId && previousAgentId !== record.id) {
        this.daemonExecutionKeysByAgentId.delete(previousAgentId);
      }
      this.daemonAgentIdsByExecution.set(key, record.id);
      this.daemonExecutionKeysByAgentId.set(record.id, key);
    }
  }

  private removeOwnerIndex(agentId: string): void {
    const key = this.daemonExecutionKeysByAgentId.get(agentId);
    if (!key) return;
    if (this.daemonAgentIdsByExecution.get(key) === agentId) {
      this.daemonAgentIdsByExecution.delete(key);
    }
    this.daemonExecutionKeysByAgentId.delete(agentId);
  }

  private async waitForPendingWrite(agentId: string): Promise<void> {
    await (this.pendingWrites.get(agentId) ?? Promise.resolve()).catch(() => undefined);
  }
}

export function projectDirNameFromCwd(cwd: string): string {
  // path.win32.parse handles drive letters, UNC roots, and Unix roots on all platforms
  const { root } = path.win32.parse(cwd);
  const withoutRoot = cwd.slice(root.length).replace(/[\\/]+$/, "");
  // Sanitize root: strip colons and separators, keep letters (e.g. "C:\" → "C", "\\server\share\" → "server-share")
  const sanitizedRoot = root.replace(/[:\\/]+/g, "-").replace(/^-+|-+$/g, "");
  const prefix = sanitizedRoot ? sanitizedRoot + "-" : "";
  if (!withoutRoot) {
    return sanitizedRoot || "root";
  }
  return prefix + withoutRoot.replace(/[\\/]+/g, "-");
}
