import { WorkspaceLabelDefinitionSchema } from "@frogg/protocol/messages";
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
} from "node:fs";
import path from "node:path";
import { z } from "zod";
import { STORED_AGENT_SCHEMA } from "../agent/agent-storage.js";
import { claudeProjectMemoryPath } from "../agent/providers/claude/project-memory.js";
import { ProviderAccountsConfigSchema } from "../persisted-config.js";
import { writePrivateFileAtomicSync } from "../private-files.js";
import { probeProjectConversations } from "../project-import/conversations.js";
import {
  acquireSessionStoreLock,
  clearMigrationPendingMarker,
  MIGRATION_PENDING_FILENAME,
  releaseSessionStoreLock,
  writeMigrationPendingMarker,
} from "../session-store.js";
import {
  PersistedProjectRecordSchema,
  PersistedWorkspaceRecordSchema,
} from "../workspace-registry.js";
import { ChannelMigrationError, type MigrationHomes } from "./homes.js";
import {
  claudeTranscriptPath,
  digestTree,
  findClaudeTranscript,
  findStaleReference,
  git,
  listRegisteredWorktrees,
  readWorktreeState,
  type WorktreeState,
} from "./paths.js";
import type { PreparedMigration } from "./plan.js";
import { CONFIG_FILE, LABELS_FILE, PROJECTS_FILE, WORKSPACES_FILE } from "./snapshot.js";
import { rewriteUploadPaths, UPLOAD_REFERENCES_FILE } from "./uploads.js";

export type MigrationPhase =
  | "claim"
  | "stage"
  | "verify"
  | "commit"
  | "retire"
  | "rollback"
  | "done";

export interface MigrationProgress {
  type: "progress";
  phase: MigrationPhase;
  message: string;
}

export type MigrationStep =
  | "backed-up"
  | "agents-written"
  | "transcripts-copied"
  | "conversations-copied"
  | "accounts-added"
  | "directories-moved"
  | "memory-copied"
  | "verified"
  | "uploads-rewritten"
  | "committed";

export interface MigrationResult {
  status: "migrated" | "recovered-rolled-back" | "recovered-completed" | "nothing-to-recover";
  migrationId: string | null;
  message: string;
}

const JOURNAL_FORMAT = 1;
const MIGRATIONS_DIR = "migrations";

const journalSchema = z.object({
  format: z.literal(JOURNAL_FORMAT),
  migrationId: z.string(),
  createdAt: z.string(),
  sourceHome: z.string(),
  destinationHome: z.string(),
  phase: z.enum(["staging", "committed"]),
  /** Destination registry files as they were; null when the file did not exist. */
  backups: z.array(z.object({ file: z.string(), backup: z.string().nullable() })),
  /** Paths this migration created, removed again on rollback. Recorded before creation. */
  created: z.array(z.string()),
  moves: z.array(
    z.object({
      from: z.string(),
      to: z.string(),
      kind: z.enum(["worktree", "chat"]),
      mode: z.enum(["rename", "copy"]),
      done: z.boolean(),
    }),
  ),
  /** Files outside both homes rewritten in place, with the copy rollback restores. */
  rewritten: z.array(z.object({ file: z.string(), backup: z.string() })),
  retire: z.object({
    projects: z.array(z.record(z.string(), z.unknown())),
    workspaces: z.array(z.record(z.string(), z.unknown())),
    files: z.array(z.string()),
    /** The source's upload references after the migration; null leaves the file alone. */
    uploadReferences: z.string().nullable(),
    /** Folders removed after the files above when that leaves them empty. */
    emptyFolders: z.array(z.string()).default([]),
  }),
});
type Journal = z.infer<typeof journalSchema>;

type Report = (progress: MigrationProgress) => void;

function journalPath(destinationHome: string, migrationId: string): string {
  return path.join(destinationHome, MIGRATIONS_DIR, migrationId, "journal.json");
}

function writeJournal(file: string, journal: Journal): void {
  writePrivateFileAtomicSync(file, `${JSON.stringify(journal, null, 2)}\n`);
}

function writeJson(file: string, value: unknown): void {
  writePrivateFileAtomicSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function fail(message: string): never {
  throw new ChannelMigrationError("VERIFY_FAILED", message);
}

/**
 * Take both homes for the migration: the store lock in each (refused while any daemon runs from
 * either), then the pending marker that keeps a daemon from starting until the journal is done.
 */
export function claimHomes(homes: MigrationHomes, ownerPid = process.pid): () => void {
  const claimed: string[] = [];
  try {
    for (const { home } of [homes.source, homes.destination]) {
      mkdirSync(home, { recursive: true, mode: 0o700 });
      acquireSessionStoreLock({ home, ownerPid, purpose: "migration" });
      claimed.push(home);
    }
  } catch (error) {
    for (const home of claimed) releaseSessionStoreLock(home, ownerPid);
    throw new ChannelMigrationError("DAEMON_RUNNING", (error as Error).message);
  }
  return () => {
    for (const home of claimed) releaseSessionStoreLock(home, ownerPid);
  };
}

function markPending(journal: Journal, journalFile: string, cliName: string): void {
  for (const home of [journal.sourceHome, journal.destinationHome]) {
    writeMigrationPendingMarker(home, {
      migrationId: journal.migrationId,
      journal: journalFile,
      cliName,
    });
  }
}

function clearPending(journal: Journal, journalFile: string): void {
  clearMigrationPendingMarker(journal.sourceHome);
  clearMigrationPendingMarker(journal.destinationHome);
  rmSync(path.dirname(journalFile), { recursive: true, force: true });
}

/** Create `target` (a file or directory) by `create`, recording it first so rollback removes it. */
function createRecorded(
  journal: Journal,
  journalFile: string,
  target: string,
  create: () => void,
): void {
  if (existsSync(target)) fail(`${target} appeared during the migration`);
  journal.created.push(target);
  writeJournal(journalFile, journal);
  create();
}

/** Make `dir` and any missing parents, recording each one it creates. */
function ensureDirRecorded(journal: Journal, journalFile: string, dir: string): void {
  if (existsSync(dir)) return;
  ensureDirRecorded(journal, journalFile, path.dirname(dir));
  createRecorded(journal, journalFile, dir, () => mkdirSync(dir, { mode: 0o700 }));
}

function backupRegistries(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
): void {
  const backupDir = path.dirname(journalFile);
  const files = [PROJECTS_FILE, WORKSPACES_FILE, LABELS_FILE, UPLOAD_REFERENCES_FILE];
  // Only a migration that adds accounts touches config.json, so only then is it backed up.
  if (prepared.work.accounts.length > 0) files.push(CONFIG_FILE);
  for (const relative of files) {
    const file = path.join(journal.destinationHome, relative);
    const backup = existsSync(file) ? path.join(backupDir, path.basename(file)) : null;
    if (backup) copyFileSync(file, backup);
    journal.backups.push({ file, backup });
  }
  writeJournal(journalFile, journal);
}

type ProviderAccountsEntry = Record<string, unknown> & { accounts?: Record<string, unknown>[] };

interface AddedAccounts {
  /** The destination's provider entries as they were before the accounts were added. */
  before: Record<string, ProviderAccountsEntry>;
  /** As they were written. */
  after: Record<string, ProviderAccountsEntry>;
}

function readConfig(file: string): Record<string, unknown> {
  if (!existsSync(file)) return {};
  const config = JSON.parse(readFileSync(file, "utf8")) as unknown;
  if (!config || typeof config !== "object" || Array.isArray(config))
    fail(`${file} is not a JSON object`);
  return config as Record<string, unknown>;
}

function providerAccounts(config: Record<string, unknown>): Record<string, ProviderAccountsEntry> {
  return (config.providerAccounts ?? {}) as Record<string, ProviderAccountsEntry>;
}

/**
 * Append the provider accounts the migrating agents use to the destination's config.json, each
 * under its provider with its source id and folder. Nothing else in the file changes: not
 * another account, nor which account is active. config.json was backed up with the registries,
 * so rollback puts it back (or removes it, if the destination had none).
 */
function addAccounts(prepared: PreparedMigration, journal: Journal): AddedAccounts | null {
  const { accounts } = prepared.work;
  if (accounts.length === 0) return null;
  const file = path.join(journal.destinationHome, CONFIG_FILE);
  const config = readConfig(file);
  const before = providerAccounts(config);
  const after = { ...before };
  for (const account of accounts) {
    const entry = after[account.provider] ?? {};
    const existing = entry.accounts ?? [];
    if (existing.some((candidate) => candidate.id === account.id))
      fail(`Provider account "${account.id}" appeared in ${file} during the migration`);
    after[account.provider] = { ...entry, accounts: [...existing, account.raw] };
  }
  writeJson(file, { ...config, providerAccounts: after });
  return { before, after };
}

function verifyAccounts(prepared: PreparedMigration, journal: Journal, added: AddedAccounts): void {
  const file = path.join(journal.destinationHome, CONFIG_FILE);
  const written = providerAccounts(readConfig(file));
  if (JSON.stringify(written) !== JSON.stringify(added.after))
    fail(`${file} does not read back as written`);
  for (const provider of new Set(prepared.work.accounts.map((account) => account.provider))) {
    if (!ProviderAccountsConfigSchema.safeParse({ [provider]: written[provider] }).success)
      fail(`The ${provider} accounts in ${file} do not parse`);
  }
  for (const [provider, entry] of Object.entries(added.before)) {
    const now = written[provider];
    if (now?.activeAccountId !== entry.activeAccountId || now?.enabled !== entry.enabled)
      fail(`${file} changed which ${provider} account is active, or whether it is enabled`);
  }
  for (const account of prepared.work.accounts) {
    const found = written[account.provider]?.accounts?.find(
      (candidate) => candidate.id === account.id,
    );
    if (!found || found.configDir !== account.raw.configDir)
      fail(`${file} lacks provider account "${account.id}"`);
  }
}

interface StagedTranscript {
  from: string;
  to: string;
}

function stageTranscripts(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
): { staged: StagedTranscript[]; retire: string[] } {
  const staged: StagedTranscript[] = [];
  const toRetire: string[] = [];
  for (const transcript of prepared.work.claudeTranscripts) {
    const from = findClaudeTranscript(
      transcript.fromCwd,
      transcript.sessionId,
      transcript.configDir,
    );
    if (!from) fail(`The Claude transcript for session ${transcript.sessionId} disappeared`);
    const to = claudeTranscriptPath(transcript.toCwd, transcript.sessionId, transcript.configDir);
    const pairs: StagedTranscript[] = [{ from, to }];
    const sidecar = path.join(path.dirname(from), transcript.sessionId);
    if (existsSync(sidecar))
      pairs.push({ from: sidecar, to: path.join(path.dirname(to), transcript.sessionId) });
    for (const pair of pairs) {
      toRetire.push(pair.from);
      if (existsSync(pair.to)) {
        if (digestTree(pair.to) !== digestTree(pair.from))
          fail(`${pair.to} already exists with other content`);
        continue;
      }
      ensureDirRecorded(journal, journalFile, path.dirname(pair.to));
      createRecorded(journal, journalFile, pair.to, () =>
        cpSync(pair.from, pair.to, {
          recursive: true,
          preserveTimestamps: true,
          verbatimSymlinks: true,
        }),
      );
      staged.push(pair);
    }
  }
  return { staged, retire: toRetire };
}

/**
 * Copy each moving chat's Claude memory to the folder Claude will key the chat's new directory
 * by. This runs after the chat's folder has moved, so the key is taken from its real path, as
 * Claude takes it. (The transcripts are staged before the move, from the destination path as
 * written, so a destination home reached through a symlink would key them by the symlinked
 * spelling, which Claude would not look in.)
 */
function stageMemories(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
): StagedTranscript[] {
  const staged: StagedTranscript[] = [];
  for (const memory of prepared.work.claudeMemories) {
    const source = claudeProjectMemoryPath(memory.configDir, memory.fromCwd);
    if ("refused" in source) fail(`The chat's Claude memory cannot be moved: ${source.refused}`);
    if (source.directory !== memory.from || !existsSync(memory.from))
      fail(`The Claude memory in ${memory.from} disappeared`);
    const target = claudeProjectMemoryPath(memory.configDir, memory.toCwd);
    if ("refused" in target) fail(`The chat's Claude memory cannot be copied: ${target.refused}`);
    if (memory.retireSource) {
      journal.retire.files.push(memory.from);
      journal.retire.emptyFolders.push(source.projectDir);
    }
    if (existsSync(target.directory)) {
      if (digestTree(target.directory) !== digestTree(memory.from))
        fail(`${target.directory} already exists with other content`);
      continue;
    }
    ensureDirRecorded(journal, journalFile, target.projectDir);
    createRecorded(journal, journalFile, target.directory, () =>
      cpSync(memory.from, target.directory, {
        recursive: true,
        preserveTimestamps: true,
        verbatimSymlinks: true,
      }),
    );
    staged.push({ from: memory.from, to: target.directory });
  }
  writeJournal(journalFile, journal);
  return staged;
}

/**
 * Copy each project's imported conversations into its destination project's folder, file by
 * file, each recorded before it is created. The folders are probed again here, so one that
 * became a symlink since planning is refused rather than followed.
 */
function stageConversations(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
): StagedTranscript[] {
  const staged: StagedTranscript[] = [];
  for (const conversations of prepared.work.conversations) {
    const source = probeProjectConversations(journal.sourceHome, conversations.sourceProjectId);
    if (source.status === "refused")
      fail(`The imported conversations cannot be moved: ${source.reason}`);
    if (source.status === "absent" || source.directory !== conversations.from)
      fail(`The imported conversations in ${conversations.from} disappeared`);
    const target = probeProjectConversations(
      journal.destinationHome,
      conversations.destinationProjectId,
    );
    if (target.status === "refused")
      fail(`The imported conversations cannot be copied: ${target.reason}`);
    if (target.status === "present" && target.directory !== conversations.to)
      fail(`${conversations.to} is not the destination project's conversations folder`);
    const present = new Set(target.status === "present" ? target.files : []);
    for (const file of conversations.files) {
      if (!source.files.includes(file)) fail(`${path.join(conversations.from, file)} disappeared`);
      const pair = {
        from: path.join(conversations.from, file),
        to: path.join(conversations.to, file),
      };
      if (conversations.retireSource) journal.retire.files.push(pair.from);
      staged.push(pair);
      if (present.has(file)) {
        if (digestTree(pair.to) !== digestTree(pair.from))
          fail(`${pair.to} already exists with other content`);
        continue;
      }
      ensureDirRecorded(journal, journalFile, conversations.to);
      createRecorded(journal, journalFile, pair.to, () => copyFileSync(pair.from, pair.to));
    }
    if (conversations.retireSource) journal.retire.emptyFolders.push(conversations.from);
  }
  writeJournal(journalFile, journal);
  return staged;
}

function moveDirectories(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
  before: Map<string, WorktreeState>,
): void {
  for (const dir of prepared.work.directories) {
    if (dir.state === "missing") continue;
    if (dir.kind === "worktree") before.set(dir.to, readWorktreeState(dir.from));
    ensureDirRecorded(journal, journalFile, path.dirname(dir.to));
    if (existsSync(dir.to)) fail(`${dir.to} appeared during the migration`);
    // A worktree is renamed: atomic, undone by renaming back, and git allows one path per
    // worktree anyway. A chat directory is copied, and its source deleted only after commit.
    const move = {
      from: dir.from,
      to: dir.to,
      kind: dir.kind,
      mode: dir.kind === "worktree" ? ("rename" as const) : ("copy" as const),
      done: false,
    };
    journal.moves.push(move);
    writeJournal(journalFile, journal);
    if (move.mode === "rename") {
      try {
        renameSync(dir.from, dir.to);
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EXDEV") throw error;
        move.mode = "copy";
        writeJournal(journalFile, journal);
      }
    }
    if (move.mode === "copy") {
      cpSync(dir.from, dir.to, {
        recursive: true,
        preserveTimestamps: true,
        verbatimSymlinks: true,
      });
    }
    move.done = true;
    writeJournal(journalFile, journal);
    if (dir.kind === "worktree") git(dir.to, ["worktree", "repair"]);
  }
}

function verify(
  prepared: PreparedMigration,
  journal: Journal,
  before: Map<string, WorktreeState>,
  copies: StagedTranscript[],
  accounts: AddedAccounts | null,
): void {
  const { work } = prepared;
  if (accounts) verifyAccounts(prepared, journal, accounts);
  const stale = (value: unknown, what: string): void => {
    const reference = findStaleReference(value, work.rewrites);
    if (reference) fail(`${what} still refers to ${reference}`);
  };
  const projects = z.array(PersistedProjectRecordSchema).safeParse(work.destination.projects);
  if (!projects.success) fail("The merged project list does not parse");
  const workspaces = z.array(PersistedWorkspaceRecordSchema).safeParse(work.destination.workspaces);
  if (!workspaces.success) fail("The merged workspace list does not parse");
  if (work.destination.labels) {
    z.array(WorkspaceLabelDefinitionSchema).parse(work.destination.labels);
  }
  const projectIds = new Set(projects.data.map((project) => project.projectId));
  for (const workspace of workspaces.data) {
    if (!projectIds.has(workspace.projectId)) {
      fail(
        `Workspace ${workspace.workspaceId} would point at missing project ${workspace.projectId}`,
      );
    }
  }
  stale(work.destination.workspaces, "A destination workspace");
  let written = 0;
  for (const agent of work.destination.agents) {
    const parsed = STORED_AGENT_SCHEMA.safeParse(JSON.parse(readFileSync(agent.file, "utf8")));
    if (!parsed.success || parsed.data.id !== agent.agentId)
      fail(`${agent.file} does not read back`);
    stale(parsed.data, `Agent ${agent.agentId}`);
    written += 1;
  }
  if (written !== work.destination.agents.length) fail("Not every agent record was written");
  for (const move of journal.moves) {
    if (move.mode === "copy" && digestTree(move.from) !== digestTree(move.to)) {
      fail(`${move.to} differs from ${move.from} after copying`);
    }
    if (move.kind !== "worktree") continue;
    const after = readWorktreeState(move.to);
    const expected = before.get(move.to);
    if (!expected || after.head !== expected.head || after.status !== expected.status) {
      fail(
        `The worktree at ${move.to} does not show the same commit and changes as before the move`,
      );
    }
    const registered = listRegisteredWorktrees(move.to);
    if (!registered.includes(path.resolve(move.to)))
      fail(`git does not know the worktree at ${move.to}`);
    if (registered.includes(path.resolve(move.from))) {
      fail(`git still lists the worktree at ${move.from}`);
    }
  }
  for (const upload of work.uploads.copies) {
    if (digestTree(upload.from) !== digestTree(upload.to)) {
      fail(`${upload.to} differs from ${upload.from} after copying`);
    }
  }
  for (const copy of copies) {
    if (digestTree(copy.from) !== digestTree(copy.to)) {
      fail(`${copy.to} differs from ${copy.from} after copying`);
    }
  }
}

/**
 * Point each migrating transcript's upload paths at the destination's copies. A transcript that
 * was copied into the destination is rewritten there; one that stays put (a Claude conversation
 * whose folder does not move) is rewritten in place after a backup that rollback restores.
 * Each result is read back and checked against the expected text.
 */
function rewriteTranscripts(
  prepared: PreparedMigration,
  journal: Journal,
  journalFile: string,
  staged: StagedTranscript[],
): void {
  const copied = new Map(staged.map((pair) => [pair.from, pair.to]));
  const backupDir = path.join(path.dirname(journalFile), "rewritten");
  for (const [index, rewrite] of prepared.work.uploads.transcriptRewrites.entries()) {
    const target = copied.get(rewrite.file) ?? rewrite.file;
    const original = readFileSync(target, "utf8");
    const expected = rewriteUploadPaths(original, rewrite.rewrites);
    if (expected === original) continue;
    if (!copied.has(rewrite.file)) {
      const backup = path.join(backupDir, `${index}.jsonl`);
      mkdirSync(backupDir, { recursive: true, mode: 0o700 });
      copyFileSync(target, backup);
      journal.rewritten.push({ file: target, backup });
      writeJournal(journalFile, journal);
    }
    writePrivateFileAtomicSync(target, expected);
    const written = readFileSync(target, "utf8");
    const stale = rewrite.rewrites.find(({ from }) => written.includes(from + path.sep));
    if (written !== expected || stale) fail(`${target} did not take its new upload paths`);
  }
}

function commit(prepared: PreparedMigration, journal: Journal, journalFile: string): void {
  const { destination } = prepared.work;
  writeJson(path.join(journal.destinationHome, PROJECTS_FILE), destination.projects);
  writeJson(path.join(journal.destinationHome, WORKSPACES_FILE), destination.workspaces);
  if (destination.labels)
    writeJson(path.join(journal.destinationHome, LABELS_FILE), destination.labels);
  const references = prepared.work.uploads.destinationReferences;
  if (references) {
    writePrivateFileAtomicSync(
      path.join(journal.destinationHome, UPLOAD_REFERENCES_FILE),
      references,
    );
  }
  journal.phase = "committed";
  writeJournal(journalFile, journal);
}

/** After commit the destination is the live copy: remove what the source still holds. */
function retire(journal: Journal, journalFile: string): void {
  writeJson(path.join(journal.sourceHome, PROJECTS_FILE), journal.retire.projects);
  writeJson(path.join(journal.sourceHome, WORKSPACES_FILE), journal.retire.workspaces);
  if (journal.retire.uploadReferences !== null) {
    writePrivateFileAtomicSync(
      path.join(journal.sourceHome, UPLOAD_REFERENCES_FILE),
      journal.retire.uploadReferences,
    );
  }
  for (const file of journal.retire.files) rmSync(file, { recursive: true, force: true });
  for (const move of journal.moves) {
    if (move.mode === "copy") rmSync(move.from, { recursive: true, force: true });
  }
  removeEmptyParents(journal);
  for (const dir of journal.retire.emptyFolders) {
    if (existsSync(dir) && readdirSync(dir).length === 0) rmSync(dir, { recursive: true });
  }
  clearPending(journal, journalFile);
}

/** Drop agent folders left empty in the source home once their records are gone. */
function removeEmptyParents(journal: Journal): void {
  const agentsDir = path.join(journal.sourceHome, "agents");
  const parents = new Set(
    journal.retire.files
      .map((file) => path.dirname(file))
      .filter((dir) => path.dirname(dir) === agentsDir),
  );
  for (const dir of parents) {
    if (existsSync(dir) && readdirSync(dir).length === 0) rmSync(dir, { recursive: true });
  }
}

function rollback(journal: Journal, journalFile: string): void {
  for (const move of journal.moves.toReversed()) {
    if (!existsSync(move.to)) continue;
    if (move.mode === "copy") {
      rmSync(move.to, { recursive: true, force: true });
    } else {
      if (existsSync(move.from)) fail(`Cannot move ${move.to} back: ${move.from} exists again`);
      renameSync(move.to, move.from);
    }
    if (move.kind === "worktree") git(move.from, ["worktree", "repair"]);
  }
  for (const { file, backup } of journal.rewritten.toReversed()) {
    if (existsSync(backup)) copyFileSync(backup, file);
  }
  for (const target of journal.created.toReversed()) {
    rmSync(target, { recursive: true, force: true });
  }
  for (const { file, backup } of journal.backups) {
    if (backup && existsSync(backup)) copyFileSync(backup, file);
    else if (!backup) rmSync(file, { force: true });
  }
  clearPending(journal, journalFile);
}

/**
 * Run a prepared migration with both homes claimed (`claimHomes`): stage everything into the
 * destination, verify it, commit the destination's registries, then retire the source. Any
 * failure before commit rolls back, leaving both homes as they were. A crash leaves a journal
 * that `recoverMigration` finishes (after commit) or undoes (before).
 */
export function executeMigration(
  prepared: PreparedMigration,
  options: {
    cliName: string;
    report?: Report;
    /** Called after each step; tests throw from it to prove a failure there leaves both homes intact. */
    onStep?: (step: MigrationStep) => void;
  },
): MigrationResult {
  const report = options.report ?? (() => undefined);
  const step = options.onStep ?? (() => undefined);
  const { plan, work } = prepared;
  if (!plan.ready) {
    throw new ChannelMigrationError("NOT_READY", "The migration plan is not ready to run");
  }
  const journalFile = journalPath(plan.destination.home, plan.migrationId);
  const journal: Journal = {
    format: JOURNAL_FORMAT,
    migrationId: plan.migrationId,
    createdAt: new Date().toISOString(),
    sourceHome: plan.source.home,
    destinationHome: plan.destination.home,
    phase: "staging",
    backups: [],
    created: [],
    moves: [],
    rewritten: [],
    retire: {
      projects: work.source.projects,
      workspaces: work.source.workspaces,
      files: [...work.source.agentFiles, ...work.source.icons, ...work.uploads.moved],
      uploadReferences: work.uploads.sourceReferences,
      emptyFolders: [],
    },
  };
  writeJournal(journalFile, journal);
  markPending(journal, journalFile, options.cliName);
  try {
    report({ type: "progress", phase: "stage", message: "Copying records and transcripts" });
    backupRegistries(prepared, journal, journalFile);
    step("backed-up");
    for (const agent of work.destination.agents) {
      ensureDirRecorded(journal, journalFile, path.dirname(agent.file));
      createRecorded(journal, journalFile, agent.file, () => writeJson(agent.file, agent.raw));
    }
    for (const icon of work.destination.icons) {
      ensureDirRecorded(journal, journalFile, path.dirname(icon.to));
      createRecorded(journal, journalFile, icon.to, () => copyFileSync(icon.from, icon.to));
    }
    for (const upload of work.uploads.copies) {
      ensureDirRecorded(journal, journalFile, path.dirname(upload.to));
      createRecorded(journal, journalFile, upload.to, () =>
        cpSync(upload.from, upload.to, { recursive: true, preserveTimestamps: true }),
      );
    }
    step("agents-written");
    const transcripts = stageTranscripts(prepared, journal, journalFile);
    journal.retire.files.push(...transcripts.retire);
    writeJournal(journalFile, journal);
    step("transcripts-copied");
    const conversations = stageConversations(prepared, journal, journalFile);
    step("conversations-copied");
    const accounts = addAccounts(prepared, journal);
    step("accounts-added");
    report({ type: "progress", phase: "stage", message: "Moving worktrees and chat folders" });
    const before = new Map<string, WorktreeState>();
    moveDirectories(prepared, journal, journalFile, before);
    step("directories-moved");
    const memories = stageMemories(prepared, journal, journalFile);
    step("memory-copied");
    report({ type: "progress", phase: "verify", message: "Verifying the copy" });
    verify(
      prepared,
      journal,
      before,
      [...transcripts.staged, ...conversations, ...memories],
      accounts,
    );
    step("verified");
    rewriteTranscripts(prepared, journal, journalFile, transcripts.staged);
    step("uploads-rewritten");
    report({ type: "progress", phase: "commit", message: "Committing the destination" });
    commit(prepared, journal, journalFile);
  } catch (error) {
    report({
      type: "progress",
      phase: "rollback",
      message: `Undoing: ${(error as Error).message}`,
    });
    rollback(journal, journalFile);
    throw new ChannelMigrationError(
      error instanceof ChannelMigrationError ? error.code : "MIGRATION_FAILED",
      `${(error as Error).message}. Nothing was moved: both channels are as they were.`,
    );
  }
  // From here on the destination is authoritative: a failure (or crash) leaves the journal for
  // `recoverMigration`, which finishes retiring the source rather than rolling back.
  step("committed");
  report({ type: "progress", phase: "retire", message: "Removing the source copy" });
  retire(journal, journalFile);
  report({ type: "progress", phase: "done", message: "Done" });
  return {
    status: "migrated",
    migrationId: plan.migrationId,
    message:
      `Moved ${plan.selected.unitIds.length} unit(s) from ${plan.source.name} into ` +
      `${plan.destination.name}. Start ${plan.destination.name} to see them.`,
  };
}

function findJournal(homes: MigrationHomes): string | null {
  for (const { home } of [homes.destination, homes.source]) {
    const marker = path.join(home, MIGRATION_PENDING_FILENAME);
    if (existsSync(marker)) {
      try {
        const journal = (JSON.parse(readFileSync(marker, "utf8")) as { journal?: unknown }).journal;
        if (typeof journal === "string" && existsSync(journal)) return journal;
      } catch {
        // Fall through to scanning the migrations folders.
      }
    }
    const dir = path.join(home, MIGRATIONS_DIR);
    if (!existsSync(dir)) continue;
    for (const entry of readdirSync(dir)) {
      const file = path.join(dir, entry, "journal.json");
      if (existsSync(file)) return file;
    }
  }
  return null;
}

/** Finish a migration that a crash interrupted after commit, or undo one interrupted before. */
export function recoverMigration(homes: MigrationHomes, report?: Report): MigrationResult {
  const journalFile = findJournal(homes);
  if (!journalFile) {
    for (const { home } of [homes.source, homes.destination]) clearMigrationPendingMarker(home);
    return { status: "nothing-to-recover", migrationId: null, message: "No unfinished migration." };
  }
  const journal = journalSchema.parse(JSON.parse(readFileSync(journalFile, "utf8")));
  if (journal.phase === "committed") {
    report?.({ type: "progress", phase: "retire", message: "Finishing an interrupted migration" });
    retire(journal, journalFile);
    return {
      status: "recovered-completed",
      migrationId: journal.migrationId,
      message: `Finished migration ${journal.migrationId}; its sessions are in ${journal.destinationHome}.`,
    };
  }
  report?.({ type: "progress", phase: "rollback", message: "Undoing an interrupted migration" });
  rollback(journal, journalFile);
  return {
    status: "recovered-rolled-back",
    migrationId: journal.migrationId,
    message: `Undid migration ${journal.migrationId}; both channels are as they were before it.`,
  };
}
