import { WorkspaceLabelDefinitionSchema } from "@frogg/protocol/messages";
import type { WorkspaceLabelDefinition } from "@frogg/protocol/workspace-labels";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { z } from "zod";
import { STORED_AGENT_SCHEMA, type StoredAgentRecord } from "../agent/agent-storage.js";
import { listUploads, readUploadReferences, type UploadEntry } from "./uploads.js";
import type { ReferenceState } from "../file-upload/upload-references.js";
import { readSessionStoreStamp, type SessionStoreStamp } from "../session-store.js";
import {
  PersistedProjectRecordSchema,
  PersistedWorkspaceRecordSchema,
  type PersistedProjectRecord,
  type PersistedWorkspaceRecord,
} from "../workspace-registry.js";

/** A record as stored (`raw`, written back verbatim apart from rewritten paths) and as parsed. */
export interface SnapshotRecord<T> {
  raw: Record<string, unknown>;
  record: T;
}

export interface SnapshotAgent extends SnapshotRecord<StoredAgentRecord> {
  /** Every file holding this agent's record (a record moved between cwd folders may linger). */
  files: string[];
}

export interface ProviderAccountRef {
  provider: string;
  configDir: string;
  /** The record as `config.json` stores it, copied verbatim when a migration carries it. */
  raw: Record<string, unknown>;
}

/**
 * Everything a migration reads from one home, read strictly: a file it cannot parse, or a record
 * carrying fields this build does not know, is a problem that stops the migration. The daemon
 * itself skips such records; a migration would silently drop data if it did the same.
 */
export interface HomeSnapshot {
  home: string;
  serverId: string | null;
  stamp: SessionStoreStamp | null;
  projects: SnapshotRecord<PersistedProjectRecord>[];
  workspaces: SnapshotRecord<PersistedWorkspaceRecord>[];
  agents: SnapshotAgent[];
  labels: WorkspaceLabelDefinition[];
  accounts: Map<string, ProviderAccountRef>;
  uploads: Map<string, UploadEntry>;
  /** Which agents sent each upload; null when the home has never recorded any. */
  uploadReferences: ReferenceState | null;
  problems: string[];
}

export const CONFIG_FILE = "config.json";
export const PROJECTS_FILE = path.join("projects", "projects.json");
export const WORKSPACES_FILE = path.join("projects", "workspaces.json");
export const LABELS_FILE = path.join("projects", "workspace-labels.json");
const LABELS_TRANSACTION_FILE = path.join("projects", "workspace-labels.transaction.json");

function readJsonFile(filePath: string, problems: string[]): unknown {
  if (!existsSync(filePath)) return undefined;
  try {
    return JSON.parse(readFileSync(filePath, "utf8"));
  } catch (error) {
    problems.push(`${filePath} is not valid JSON (${(error as Error).message})`);
    return undefined;
  }
}

function unknownKeys(raw: Record<string, unknown>, schema: z.ZodObject): string[] {
  const known = new Set(Object.keys(schema.shape));
  return Object.keys(raw).filter((key) => !known.has(key));
}

function readRecordArray<T>(
  filePath: string,
  schema: z.ZodObject,
  problems: string[],
): SnapshotRecord<T>[] {
  const value = readJsonFile(filePath, problems);
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    problems.push(`${filePath} does not hold a list of records`);
    return [];
  }
  const records: SnapshotRecord<T>[] = [];
  value.forEach((raw: unknown, index) => {
    const parsed = schema.safeParse(raw);
    if (!parsed.success || typeof raw !== "object" || raw === null) {
      problems.push(`${filePath} record ${index} has an unexpected shape`);
      return;
    }
    const extra = unknownKeys(raw as Record<string, unknown>, schema);
    if (extra.length > 0) {
      problems.push(
        `${filePath} record ${index} has fields this build does not know (${extra.join(", ")})`,
      );
      return;
    }
    records.push({ raw: raw as Record<string, unknown>, record: parsed.data as T });
  });
  return records;
}

function listAgentFiles(agentsDir: string): string[] {
  if (!existsSync(agentsDir)) return [];
  const files: string[] = [];
  for (const entry of readdirSync(agentsDir, { withFileTypes: true })) {
    const entryPath = path.join(agentsDir, entry.name);
    if (entry.isFile() && entry.name.endsWith(".json")) files.push(entryPath);
    if (!entry.isDirectory()) continue;
    for (const file of readdirSync(entryPath, { withFileTypes: true })) {
      if (file.isFile() && file.name.endsWith(".json")) files.push(path.join(entryPath, file.name));
    }
  }
  return files.sort();
}

function readAgents(home: string, problems: string[]): SnapshotAgent[] {
  const byId = new Map<string, SnapshotAgent>();
  for (const file of listAgentFiles(path.join(home, "agents"))) {
    const raw = readJsonFile(file, problems);
    if (raw === undefined) continue;
    const parsed = STORED_AGENT_SCHEMA.safeParse(raw);
    if (!parsed.success || typeof raw !== "object" || raw === null) {
      problems.push(`${file} has an unexpected agent record shape`);
      continue;
    }
    const extra = unknownKeys(raw as Record<string, unknown>, STORED_AGENT_SCHEMA);
    if (extra.length > 0) {
      problems.push(`${file} has fields this build does not know (${extra.join(", ")})`);
      continue;
    }
    const existing = byId.get(parsed.data.id);
    if (existing) {
      // The daemon keeps the newest copy; a migration cannot tell which one is right.
      if (JSON.stringify(existing.raw) !== JSON.stringify(raw)) {
        problems.push(`Agent ${parsed.data.id} is stored twice with different contents`);
      }
      existing.files.push(file);
      continue;
    }
    byId.set(parsed.data.id, {
      raw: raw as Record<string, unknown>,
      record: parsed.data,
      files: [file],
    });
  }
  return Array.from(byId.values());
}

function readLabels(home: string, problems: string[]): WorkspaceLabelDefinition[] {
  if (existsSync(path.join(home, LABELS_TRANSACTION_FILE))) {
    problems.push(
      `${path.join(home, LABELS_TRANSACTION_FILE)} records an unfinished label change; ` +
        `start and stop that channel's daemon once so it completes`,
    );
  }
  const filePath = path.join(home, LABELS_FILE);
  const value = readJsonFile(filePath, problems);
  if (value === undefined) return [];
  const parsed = z.array(WorkspaceLabelDefinitionSchema).safeParse(value);
  if (!parsed.success) {
    problems.push(`${filePath} has an unexpected shape`);
    return [];
  }
  return parsed.data;
}

const accountsSchema = z.record(
  z.string(),
  z
    .object({
      accounts: z
        .array(z.object({ id: z.string(), provider: z.string(), configDir: z.string() }).loose())
        .optional(),
    })
    .loose(),
);

function readAccounts(home: string, problems: string[]): Map<string, ProviderAccountRef> {
  const accounts = new Map<string, ProviderAccountRef>();
  const config = readJsonFile(path.join(home, CONFIG_FILE), problems) as
    | { providerAccounts?: unknown }
    | undefined;
  const parsed = accountsSchema.safeParse(config?.providerAccounts ?? {});
  if (!parsed.success) {
    problems.push(`${path.join(home, CONFIG_FILE)} has unexpected providerAccounts`);
    return accounts;
  }
  for (const entry of Object.values(parsed.data)) {
    for (const account of entry.accounts ?? []) {
      accounts.set(account.id, {
        provider: account.provider,
        configDir: account.configDir,
        raw: account,
      });
    }
  }
  return accounts;
}

function readServerId(home: string): string | null {
  try {
    const value = readFileSync(path.join(home, "server-id"), "utf8").trim();
    return value || null;
  } catch {
    return null;
  }
}

export function readHomeSnapshot(home: string): HomeSnapshot {
  const problems: string[] = [];
  let stamp: SessionStoreStamp | null = null;
  try {
    stamp = readSessionStoreStamp(home);
  } catch (error) {
    problems.push((error as Error).message);
  }
  return {
    home,
    serverId: readServerId(home),
    stamp,
    projects: readRecordArray(
      path.join(home, PROJECTS_FILE),
      PersistedProjectRecordSchema,
      problems,
    ),
    workspaces: readRecordArray(
      path.join(home, WORKSPACES_FILE),
      PersistedWorkspaceRecordSchema,
      problems,
    ),
    agents: readAgents(home, problems),
    labels: readLabels(home, problems),
    accounts: readAccounts(home, problems),
    uploads: listUploads(home),
    uploadReferences: readUploadReferences(home, problems),
    problems,
  };
}
