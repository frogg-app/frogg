import {
  parseProviderAccountDefaultId,
  ProviderAccountSchema,
} from "@frogg/protocol/provider-accounts";
import { workspaceLabelKey, type WorkspaceLabelDefinition } from "@frogg/protocol/workspace-labels";
import { createHash, randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { areEquivalentPaths } from "../../utils/path.js";
import { projectDirNameFromCwd, type StoredAgentRecord } from "../agent/agent-storage.js";
import {
  claudeProjectMemoryPath,
  probeClaudeProjectMemory,
} from "../agent/providers/claude/project-memory.js";
import { findLiveDaemonPids, SESSION_STORE_SCHEMA_VERSION } from "../session-store.js";
import type { PersistedProjectRecord, PersistedWorkspaceRecord } from "../workspace-registry.js";
import { deriveProjectKey } from "../project-key.js";
import {
  IMPORTED_CONVERSATION_FILE,
  type ProjectConversationsProbe,
  probeProjectConversations,
  projectConversationsPath,
} from "../project-import/conversations.js";
import { planUploads, type PlanUploads, type UploadWork } from "./plan-uploads.js";
import { digestTree, findClaudeTranscript, git, type PathRewrite, rewritePaths } from "./paths.js";
import type { ChannelHome, MigrationHomes } from "./homes.js";
import type {
  HomeSnapshot,
  ProviderAccountRef,
  SnapshotAgent,
  SnapshotRecord,
} from "./snapshot.js";

/** Bump when the plan's JSON shape changes incompatibly; external tools read it. */
export const MIGRATION_PLAN_FORMAT = 1;

export interface MigrationSide extends ChannelHome {
  /** The build that last opened this home, from its store stamp; null before the stamp existed. */
  version: string | null;
  schemaVersion: number;
  /**
   * The home's daemon server id (`<home>/server-id`); null when its daemon has never run. Desktop
   * apps key per-workspace state by it, so carrying that state across needs both.
   */
  serverId: string | null;
}

export interface VersionCheck {
  status: "ok" | "needs-acknowledgement" | "refused";
  message: string | null;
}

export interface PlanDirectory {
  kind: "worktree" | "chat";
  from: string;
  to: string;
  /** "missing": the record outlived its directory (an archived worktree); only records move. */
  state: "present" | "missing";
}

export type PlanAction = "create" | "already-migrated";

export interface PlanWorkspace {
  workspaceId: string;
  title: string;
  cwd: string;
  archived: boolean;
  action: PlanAction;
  /**
   * The destination project an orphaned workspace (whose own project the source no longer has)
   * joins, matched by remote or by a root at or above its checkout; null for every other workspace.
   */
  reparentedTo: string | null;
}

export interface PlanAgent {
  agentId: string;
  provider: string;
  title: string;
  archived: boolean;
  action: PlanAction;
  /** "copy": a Claude transcript follows the moved cwd; "missing": its history is already gone. */
  transcript: "copy" | "missing" | "not-needed";
}

export interface PlanClaudeMemory {
  /** `<configDir>/projects/<encoded chat folder>/memory` in the source. */
  from: string;
  /**
   * False when another directory's transcripts share the source folder, so the memory may be
   * theirs too: it is copied and the source copy stays.
   */
  retireSource: boolean;
}

export interface PlanUnit {
  /** Stable across plans of the same homes: `worktree:<hash>/<slug>`, `chat:<id>`, `workspace:<id>`, `agent:<id>`. */
  id: string;
  kind: "worktree" | "chat" | "workspace" | "agent";
  title: string;
  directories: PlanDirectory[];
  projectIds: string[];
  workspaces: PlanWorkspace[];
  agents: PlanAgent[];
  /** The Claude memory a chat's folder keeps, copied to the chat's new folder. */
  claudeMemory: PlanClaudeMemory[];
  /** Ids of the provider accounts this unit's agents use that the destination gains. */
  accounts: string[];
  blockers: string[];
  warnings: string[];
  /** Why this unit stays in the source and is never selected (an orphan nothing matches). */
  leftBehind: string | null;
}

/** A provider sign-in the destination lacks, carried over with the same id and config folder. */
export interface PlanAccount {
  id: string;
  provider: string;
  name: string;
  configDir: string;
}

export interface PlanProject {
  sourceProjectId: string;
  name: string;
  rootPath: string;
  action: "create" | "merge";
  destinationProjectId: string;
  unarchiveDestination: boolean;
  /** True when every workspace of the project moves, so the source project goes too. */
  retireSource: boolean;
  /**
   * The conversations imported into the project, copied to the destination project's folder
   * (and removed from the source when the source project retires); null when it has none.
   */
  conversations: { count: number; retireSource: boolean } | null;
}

export interface MigrationSelection {
  all?: boolean;
  chats?: boolean;
  projects?: string[];
  units?: string[];
  /**
   * Orphaned workspace id → the destination project (id, name or root) it joins, overriding the
   * automatic match. A project this run creates counts too.
   */
  attach?: Record<string, string>;
  /** Orphaned workspace ids to leave in the source even when a destination project matches. */
  leaveBehind?: string[];
}

export interface MigrationPlan {
  format: typeof MIGRATION_PLAN_FORMAT;
  migrationId: string;
  source: MigrationSide;
  destination: MigrationSide;
  version: VersionCheck;
  daemonsRunning: { home: string; pid: number; file: string }[];
  /** Problems reading either home; any one stops the migration. */
  problems: string[];
  units: PlanUnit[];
  selected: {
    unitIds: string[];
    projects: PlanProject[];
    labelsAdded: string[];
    blockers: string[];
    warnings: string[];
  };
  /** What happens to the uploads the selected conversations sent. */
  uploads: PlanUploads;
  /** Provider sign-ins the selected agents use, added to the destination's `config.json`. */
  accounts: { added: PlanAccount[] };
  ready: boolean;
}

/** What execution needs beyond the plan: the records as they will be written. */
export interface MigrationWork {
  rewrites: PathRewrite[];
  directories: PlanDirectory[];
  destination: {
    projects: Record<string, unknown>[];
    workspaces: Record<string, unknown>[];
    labels: WorkspaceLabelDefinition[] | null;
    agents: { agentId: string; raw: Record<string, unknown>; file: string }[];
    icons: { from: string; to: string }[];
  };
  source: {
    projects: Record<string, unknown>[];
    workspaces: Record<string, unknown>[];
    agentFiles: string[];
    icons: string[];
  };
  claudeTranscripts: { sessionId: string; configDir: string; fromCwd: string; toCwd: string }[];
  uploads: UploadWork;
  /** Imported conversations, by file name, from a source project's folder to its destination's. */
  conversations: {
    sourceProjectId: string;
    destinationProjectId: string;
    from: string;
    to: string;
    files: string[];
    retireSource: boolean;
  }[];
  claudeMemories: {
    configDir: string;
    fromCwd: string;
    toCwd: string;
    from: string;
    retireSource: boolean;
  }[];
  /** Account records appended to the destination's `config.json`, as the source stores them. */
  accounts: { id: string; provider: string; raw: Record<string, unknown> }[];
}

export interface PreparedMigration {
  plan: MigrationPlan;
  work: MigrationWork;
}

export interface PrepareMigrationInput {
  homes: MigrationHomes;
  source: HomeSnapshot;
  destination: HomeSnapshot;
  selection: MigrationSelection;
  daemonVersion: string;
  acceptOlder?: boolean;
  claudeConfigDir?: string;
}

const MOVING_PROVIDERS = new Set(["claude", "codex"]);

function within(parent: string, child: string): string[] | null {
  const relative = path.relative(parent, child);
  if (!relative || relative.startsWith("..") || path.isAbsolute(relative)) return null;
  return relative.split(path.sep);
}

/** The directory under the source home a path belongs to, or "outside", or "unexpected". */
function movableDirectory(
  sourceHome: string,
  candidate: string,
): { kind: "worktree" | "chat"; dir: string } | "outside" | "unexpected" {
  const parts = within(sourceHome, path.resolve(candidate));
  if (!parts) return "outside";
  if (parts[0] === "worktrees" && parts.length >= 3) {
    return { kind: "worktree", dir: path.join(sourceHome, "worktrees", parts[1], parts[2]) };
  }
  if (parts[0] === "chats" && parts.length >= 2) {
    return { kind: "chat", dir: path.join(sourceHome, "chats", parts[1]) };
  }
  return "unexpected";
}

function parseCore(version: string): [number, number, number] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(version);
  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
}

function compareCore(left: [number, number, number], right: [number, number, number]): number {
  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) return left[index] - right[index];
  }
  return 0;
}

/**
 * The importer must understand everything it imports. A newer store schema is refused outright.
 * With the same schema, a source last written by a build that is not provably older (a later
 * X.Y.Z, or the same X.Y.Z on the other release line, which version strings cannot order) needs
 * an explicit acknowledgement; whatever the newer build added is then refused, not dropped,
 * because the snapshot rejects fields this build does not know.
 */
export function checkVersions(input: {
  source: MigrationSide;
  destination: MigrationSide;
  acceptOlder: boolean;
}): VersionCheck {
  const { source, destination } = input;
  if (source.schemaVersion > SESSION_STORE_SCHEMA_VERSION) {
    return {
      status: "refused",
      message:
        `${source.name} ${source.version ?? ""} stores sessions with schema v${source.schemaVersion}, ` +
        `newer than this build understands (v${SESSION_STORE_SCHEMA_VERSION}). Update ${destination.name} first.`,
    };
  }
  if (source.schemaVersion < SESSION_STORE_SCHEMA_VERSION || !source.version) {
    return { status: "ok", message: null };
  }
  if (source.version === destination.version) return { status: "ok", message: null };
  const sourceCore = parseCore(source.version);
  const ownCore = destination.version ? parseCore(destination.version) : null;
  if (sourceCore && ownCore && compareCore(sourceCore, ownCore) < 0) {
    return { status: "ok", message: null };
  }
  const message =
    `${source.name} ${source.version} last wrote these sessions and may be newer than this ` +
    `build (${destination.version ?? "unknown"}). Both use session store schema ` +
    `v${SESSION_STORE_SCHEMA_VERSION}, so the records are readable; anything the newer build ` +
    `added that this one does not know stops the migration instead of being dropped.`;
  return { status: input.acceptOlder ? "ok" : "needs-acknowledgement", message };
}

function side(home: ChannelHome, snapshot: HomeSnapshot, ownVersion?: string): MigrationSide {
  return {
    ...home,
    version: ownVersion ?? snapshot.stamp?.lastOpenedBy?.version ?? null,
    // The importer is this build; a home without a stamp was last run before the stamp existed.
    schemaVersion: ownVersion ? SESSION_STORE_SCHEMA_VERSION : (snapshot.stamp?.schemaVersion ?? 1),
    serverId: snapshot.serverId,
  };
}

function workspaceTitle(record: PersistedWorkspaceRecord): string {
  return record.title ?? record.displayName;
}

function projectName(record: PersistedProjectRecord): string {
  return record.customName ?? record.displayName;
}

function sameJson(left: unknown, right: unknown): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

interface UnitBuilder {
  unit: PlanUnit;
  workspaces: SnapshotRecord<PersistedWorkspaceRecord>[];
  agents: SnapshotAgent[];
}

class UnitIndex {
  private readonly units = new Map<string, UnitBuilder>();
  private readonly aliases = new Map<string, string>();

  resolve(id: string): string {
    let current = id;
    while (this.aliases.has(current)) current = this.aliases.get(current) as string;
    return current;
  }

  get(id: string, create: () => PlanUnit): UnitBuilder {
    const resolved = this.resolve(id);
    let builder = this.units.get(resolved);
    if (!builder) {
      builder = { unit: create(), workspaces: [], agents: [] };
      this.units.set(resolved, builder);
    }
    return builder;
  }

  /** Fold `from` into `into`: one workspace or agent tied them together. */
  merge(into: string, from: string): void {
    const target = this.resolve(into);
    const source = this.resolve(from);
    if (target === source) return;
    const a = this.units.get(target);
    const b = this.units.get(source);
    if (!a || !b) return;
    a.unit.directories.push(...b.unit.directories);
    a.unit.blockers.push(...b.unit.blockers);
    a.workspaces.push(...b.workspaces);
    a.agents.push(...b.agents);
    this.units.delete(source);
    this.aliases.set(source, target);
  }

  all(): UnitBuilder[] {
    return Array.from(this.units.values());
  }
}

function emptyUnit(id: string, kind: PlanUnit["kind"], title: string): PlanUnit {
  return {
    id,
    kind,
    title,
    directories: [],
    projectIds: [],
    workspaces: [],
    agents: [],
    claudeMemory: [],
    accounts: [],
    blockers: [],
    warnings: [],
    leftBehind: null,
  };
}

function directoryUnitId(sourceHome: string, dir: string): string {
  const relative = path.relative(sourceHome, dir).split(path.sep);
  return relative[0] === "chats" ? `chat:${relative[1]}` : `worktree:${relative[1]}/${relative[2]}`;
}

/**
 * Group the source home's records into units that must move together. A worktree or chat
 * directory under the source home moves as a whole, with every workspace and agent inside it:
 * several workspaces can share one directory, and moving only some of them would split it.
 * A workspace outside the home moves no files, so it is a unit of its own with its agents.
 */
function buildUnits(source: HomeSnapshot): UnitBuilder[] {
  const index = new UnitIndex();
  const unitOfWorkspace = new Map<string, string>();

  const unitForPath = (candidate: string): string | null => {
    const located = movableDirectory(source.home, candidate);
    if (located === "outside" || located === "unexpected") return null;
    const id = directoryUnitId(source.home, located.dir);
    index.get(id, () => {
      const unit = emptyUnit(id, located.kind, path.basename(located.dir));
      unit.directories.push({
        kind: located.kind,
        from: located.dir,
        to: "",
        state: existsSync(located.dir) ? "present" : "missing",
      });
      return unit;
    });
    return id;
  };

  for (const workspace of source.workspaces) {
    const { record } = workspace;
    const anchors = [record.cwd, record.worktreeRoot].filter((value): value is string => !!value);
    let unitId = anchors.map(unitForPath).find((id) => id !== null) ?? null;
    if (!unitId) {
      unitId = `workspace:${record.workspaceId}`;
      const builder = index.get(unitId, () =>
        emptyUnit(unitId as string, "workspace", workspaceTitle(record)),
      );
      if (anchors.some((anchor) => movableDirectory(source.home, anchor) === "unexpected")) {
        builder.unit.blockers.push(
          `Workspace "${workspaceTitle(record)}" points into ${source.home} somewhere a ` +
            `migration does not know how to move (${record.cwd})`,
        );
      }
    }
    index
      .get(unitId, () => emptyUnit(unitId as string, "workspace", ""))
      .workspaces.push(workspace);
    unitOfWorkspace.set(record.workspaceId, unitId);
  }

  for (const agent of source.agents) {
    const { record } = agent;
    const dirUnit = unitForPath(record.cwd);
    const workspaceUnit = record.workspaceId ? unitOfWorkspace.get(record.workspaceId) : undefined;
    let unitId = dirUnit ?? workspaceUnit ?? `agent:${record.id}`;
    if (dirUnit && workspaceUnit) index.merge(dirUnit, workspaceUnit);
    unitId = index.resolve(unitId);
    const builder = index.get(unitId, () => emptyUnit(unitId, "agent", record.title ?? record.id));
    if (!dirUnit && movableDirectory(source.home, record.cwd) === "unexpected") {
      builder.unit.blockers.push(
        `Agent "${record.title ?? record.id}" runs in ${record.cwd}, inside ${source.home} ` +
          `where a migration does not know how to move it`,
      );
    }
    builder.agents.push(agent);
  }

  for (const builder of index.all()) {
    const projectIds = new Set(builder.workspaces.map((workspace) => workspace.record.projectId));
    builder.unit.projectIds = Array.from(projectIds).sort();
    if (builder.unit.kind === "workspace" && builder.workspaces[0]) {
      builder.unit.title = workspaceTitle(builder.workspaces[0].record);
    }
  }
  return index.all().sort((left, right) => left.unit.id.localeCompare(right.unit.id));
}

function matchesProject(record: PersistedProjectRecord, query: string): boolean {
  const lowered = query.toLowerCase();
  return (
    record.projectId === query ||
    projectName(record).toLowerCase() === lowered ||
    record.displayName.toLowerCase() === lowered ||
    areEquivalentPaths(record.rootPath, query)
  );
}

function selectUnits(
  units: UnitBuilder[],
  source: HomeSnapshot,
  selection: MigrationSelection,
): { ids: Set<string>; errors: string[] } {
  const ids = new Set<string>();
  const errors: string[] = [];
  for (const builder of units) {
    const { unit } = builder;
    if (selection.all) ids.add(unit.id);
    if (selection.chats && unit.directories.some((dir) => dir.kind === "chat")) ids.add(unit.id);
  }
  for (const query of selection.projects ?? []) {
    const matches = source.projects.filter((project) => matchesProject(project.record, query));
    if (matches.length !== 1) {
      errors.push(
        matches.length === 0
          ? `No project in ${source.home} matches "${query}"`
          : `"${query}" matches ${matches.length} projects; use a project id instead`,
      );
      continue;
    }
    const projectId = matches[0].record.projectId;
    for (const builder of units) {
      if (builder.unit.projectIds.includes(projectId)) ids.add(builder.unit.id);
    }
  }
  for (const id of selection.units ?? []) {
    if (units.some((builder) => builder.unit.id === id)) ids.add(id);
    else errors.push(`No unit ${id} in ${source.home}`);
  }
  return { ids, errors };
}

function claudeSessionId(agent: StoredAgentRecord): string | null {
  const persistence = agent.persistence;
  if (!persistence || persistence.provider !== "claude") return null;
  return typeof persistence.nativeHandle === "string"
    ? persistence.nativeHandle
    : persistence.sessionId;
}

function defaultClaudeConfigDir(override?: string): string {
  return override ?? process.env.CLAUDE_CONFIG_DIR ?? path.join(os.homedir(), ".claude");
}

function hostKey(serverId: string | null, key: string | null): string | null {
  if (!key || !serverId) return null;
  return `host:${serverId}:${key}`;
}

/** Match a source project to the destination's by identity: same remote, else same root. */
function findDestinationProject(
  sourceProject: PersistedProjectRecord,
  rootPath: string,
  destination: HomeSnapshot,
): PersistedProjectRecord | null {
  const sameId = destination.projects.find(
    (project) => project.record.projectId === sourceProject.projectId,
  );
  if (sameId) return sameId.record;
  const remoteKey = sourceProject.projectKey?.startsWith("remote:")
    ? sourceProject.projectKey
    : null;
  const candidates = destination.projects
    .map((project) => project.record)
    .filter((project) =>
      remoteKey ? project.projectKey === remoteKey : areEquivalentPaths(project.rootPath, rootPath),
    )
    .sort(
      (left, right) =>
        Number(!!left.archivedAt) - Number(!!right.archivedAt) ||
        Date.parse(left.createdAt) - Date.parse(right.createdAt),
    );
  return candidates[0] ?? null;
}

function iconPath(home: string, projectId: string): string {
  const key = createHash("sha256").update(projectId).digest("hex");
  return path.join(home, "projects", "icons", `${key}.bin`);
}

type OrphanCandidate = Pick<
  PersistedProjectRecord,
  "projectId" | "rootPath" | "projectKey" | "archivedAt"
>;

interface ProjectResolution {
  plan: PlanProject;
  raw: Record<string, unknown> | null;
  destinationIndex: number | null;
}

/** One planning pass over both snapshots; each method fills in one part of the plan. */
class Planner {
  readonly sourceSide: MigrationSide;
  readonly destinationSide: MigrationSide;
  readonly builders: UnitBuilder[];
  readonly selectedIds: Set<string>;
  readonly selectedBlockers: string[];
  readonly selectedWarnings: string[] = [];
  readonly projects = new Map<string, ProjectResolution>();
  readonly destinationProjects: Record<string, unknown>[];
  readonly destinationWorkspaces: Record<string, unknown>[];
  readonly labelKeys: Set<string>;
  readonly labelsAdded: WorkspaceLabelDefinition[] = [];
  readonly agentWrites: MigrationWork["destination"]["agents"] = [];
  readonly claudeTranscripts: MigrationWork["claudeTranscripts"] = [];
  readonly claudeMemories: MigrationWork["claudeMemories"] = [];
  /** Account id → the account the destination gains, for the selected units. */
  readonly accounts = new Map<string, PlanAccount>();
  readonly sourceAgentFiles: string[] = [];
  readonly icons: { from: string; to: string }[] = [];
  readonly conversations: MigrationWork["conversations"] = [];
  /** Each conversation file this run copies, by destination path, with its content digest. */
  private readonly conversationTargets = new Map<string, string>();
  /** Orphaned workspace id → the destination project it joins. */
  readonly orphanParents = new Map<string, string>();
  /** What the selection asked for, before units left behind were taken out. */
  readonly requestedIds: ReadonlySet<string>;
  /** Units this pass took out of the selection because an orphan keeps them in the source. */
  readonly droppedIds: string[] = [];

  /**
   * @param excluded Units an earlier pass left behind. They are taken out of the selection up
   *   front, so the projects they share are planned as staying (a source project keeps them).
   */
  constructor(
    private readonly input: PrepareMigrationInput,
    excluded: ReadonlySet<string> = new Set(),
  ) {
    const { homes, source, destination, selection } = input;
    this.sourceSide = side(homes.source, source);
    this.destinationSide = side(homes.destination, destination, input.daemonVersion);
    this.builders = buildUnits(source);
    const { ids, errors } = selectUnits(this.builders, source, selection);
    this.requestedIds = new Set(ids);
    for (const id of excluded) ids.delete(id);
    this.selectedIds = ids;
    this.selectedBlockers = [...errors];
    this.destinationProjects = destination.projects.map((project) => ({ ...project.raw }));
    this.destinationWorkspaces = destination.workspaces.map((workspace) => ({ ...workspace.raw }));
    this.labelKeys = new Set(destination.labels.map((label) => workspaceLabelKey(label.name)));
  }

  get source(): HomeSnapshot {
    return this.input.source;
  }

  get destination(): HomeSnapshot {
    return this.input.destination;
  }

  get selectedBuilders(): UnitBuilder[] {
    return this.builders.filter((builder) => this.selectedIds.has(builder.unit.id));
  }

  get selectedWorkspaceIds(): Set<string> {
    return new Set(
      this.selectedBuilders.flatMap((builder) =>
        builder.workspaces.map((ws) => ws.record.workspaceId),
      ),
    );
  }

  get rewrites(): PathRewrite[] {
    return this.selectedBuilders
      .flatMap((builder) => builder.unit.directories)
      .map((dir) => ({ from: dir.from, to: dir.to }));
  }

  /**
   * A workspace whose project the source no longer has (its project was removed) joins the
   * destination project the user attached it to, or else the one it belongs to if one matches:
   * one already there, or one this run creates. Otherwise, or when the user asks, it stays in the
   * source with its whole unit: an orphan on a worktree keeps the worktree, and every workspace
   * on it, where it is rather than splitting it. Leaving a unit behind never blocks
   * the rest of the run.
   */
  resolveOrphans(): void {
    const { attach = {}, leaveBehind = [] } = this.input.selection;
    const known = new Set(this.source.projects.map((project) => project.record.projectId));
    const workspaces = new Map(
      this.builders.flatMap((builder) =>
        builder.workspaces.map(({ record }) => [record.workspaceId, record] as const),
      ),
    );
    const source = this.sourceSide.name;
    const destination = this.destinationSide.name;
    for (const workspaceId of [...Object.keys(attach), ...leaveBehind]) {
      const record = workspaces.get(workspaceId);
      if (!record) {
        this.selectedBlockers.push(`No workspace ${workspaceId} in ${this.source.home}`);
      } else if (known.has(record.projectId)) {
        this.selectedBlockers.push(
          `Workspace ${workspaceId} still has its project ${record.projectId}; only a workspace ` +
            `whose project is gone can be attached or left behind`,
        );
      }
    }
    for (const builder of this.builders) {
      const reasons: string[] = [];
      for (const { record } of builder.workspaces) {
        if (known.has(record.projectId)) continue;
        const title = workspaceTitle(record);
        if (leaveBehind.includes(record.workspaceId)) {
          reasons.push(`Workspace "${title}" (${record.workspaceId}) is left behind as asked`);
          continue;
        }
        const query = attach[record.workspaceId];
        const match = query === undefined ? this.matchOrphan(record) : this.findAttachTarget(query);
        if (match) {
          this.orphanParents.set(record.workspaceId, match.projectId);
          continue;
        }
        if (query !== undefined) continue; // findAttachTarget reported it.
        reasons.push(
          `Workspace "${title}" belongs to project ${record.projectId}, which ${source} no ` +
            `longer has, and no ${destination} project matches it. To move it, attach it to a ` +
            `project with --attach ${record.workspaceId}=<project>`,
        );
      }
      if (reasons.length === 0) continue;
      const others = builder.workspaces.length > 1 && builder.unit.directories.length > 0;
      builder.unit.leftBehind =
        `${reasons.join(". ")}; ` +
        (others
          ? `the whole worktree stays in ${source}, with every workspace on it`
          : `it stays in ${source}`);
    }
    for (const builder of this.builders) {
      const { unit } = builder;
      if (!unit.leftBehind) continue;
      if (this.selectedIds.delete(unit.id)) this.droppedIds.push(unit.id);
      if (this.requestedIds.has(unit.id)) {
        this.selectedWarnings.push(`${unit.id}: ${unit.leftBehind}`);
      }
    }
  }

  /** The destination project `--attach` names: one already there, or one this run creates. */
  private findAttachTarget(query: string): OrphanCandidate | null {
    const created = Array.from(this.projects.values()).flatMap((resolution) =>
      resolution.raw ? [resolution.raw as unknown as PersistedProjectRecord] : [],
    );
    const matches = [
      ...this.destination.projects.map((project) => project.record),
      ...created,
    ].filter((project) => matchesProject(project, query));
    if (matches.length === 1) return matches[0];
    this.selectedBlockers.push(
      matches.length === 0
        ? `No ${this.destinationSide.name} project matches "${query}"`
        : `"${query}" matches ${matches.length} ${this.destinationSide.name} projects; use a project id instead`,
    );
    return null;
  }

  /** Destination projects, including the ones this run creates (`resolveProjects` runs first). */
  private matchOrphan(record: PersistedWorkspaceRecord): OrphanCandidate | null {
    const chats = {
      from: path.join(this.source.home, "chats"),
      to: path.join(this.destination.home, "chats"),
    };
    const checkout = record.worktreeRoot ?? record.cwd;
    const paths = [checkout, record.cwd, record.mainRepoRoot]
      .filter((value): value is string => !!value)
      .map((value) => rewritePaths(value, [chats]) as string);
    const remoteKey = readRemoteKey(checkout);
    const created = Array.from(this.projects.values()).flatMap((resolution) =>
      resolution.raw ? [resolution.raw as unknown as OrphanCandidate] : [],
    );
    const candidates = [...this.destination.projects.map((project) => project.record), ...created]
      .filter(
        (project) =>
          (remoteKey !== null && project.projectKey === remoteKey) ||
          paths.some(
            (candidate) =>
              areEquivalentPaths(project.rootPath, candidate) ||
              within(project.rootPath, candidate),
          ),
      )
      .sort(
        (left, right) =>
          Number(right.projectKey === remoteKey) - Number(left.projectKey === remoteKey) ||
          Number(!!left.archivedAt) - Number(!!right.archivedAt) ||
          right.rootPath.length - left.rootPath.length,
      );
    return candidates[0] ?? null;
  }

  /** Each moving directory lands at the same path under the destination home, suffixed if taken. */
  assignDirectories(): void {
    const taken = new Set<string>();
    for (const builder of this.builders) {
      for (const dir of builder.unit.directories) {
        const relative = path.relative(this.source.home, dir.from);
        let target = path.join(this.destination.home, relative);
        if (dir.kind === "worktree") {
          for (let suffix = 2; existsSync(target) || taken.has(target); suffix += 1) {
            target = path.join(this.destination.home, `${relative}-${suffix}`);
          }
        } else if (existsSync(target)) {
          builder.unit.blockers.push(`${target} already exists in ${this.destinationSide.name}`);
        }
        taken.add(target);
        dir.to = target;
      }
    }
  }

  /** How each project the selection touches lands in the destination: merged or created. */
  resolveProjects(): void {
    const { source, destination } = this;
    const projectRewrites = [
      ...this.rewrites,
      { from: path.join(source.home, "chats"), to: path.join(destination.home, "chats") },
    ];
    const selectedWorkspaceIds = this.selectedWorkspaceIds;
    const projectIds = new Set(this.selectedBuilders.flatMap((builder) => builder.unit.projectIds));
    for (const projectId of projectIds) {
      const sourceProject = source.projects.find(
        (project) => project.record.projectId === projectId,
      );
      if (!sourceProject) continue; // An orphan: resolveOrphans placed it.
      const record = sourceProject.record;
      const rootPath = rewritePaths(record.rootPath, projectRewrites) as string;
      const match = findDestinationProject(record, rootPath, destination);
      if (match?.projectId === projectId && !areEquivalentPaths(match.rootPath, rootPath)) {
        this.selectedBlockers.push(
          `Project ${projectId} exists in both channels with different roots (${record.rootPath}, ${match.rootPath})`,
        );
        continue;
      }
      const retireSource = source.workspaces
        .filter((workspace) => workspace.record.projectId === projectId)
        .every((workspace) => selectedWorkspaceIds.has(workspace.record.workspaceId));
      const plan: PlanProject = {
        sourceProjectId: projectId,
        name: projectName(record),
        rootPath: record.rootPath,
        action: match ? "merge" : "create",
        destinationProjectId: match?.projectId ?? projectId,
        unarchiveDestination: !!match?.archivedAt && !record.archivedAt,
        retireSource,
        conversations: null,
      };
      const resolution: ProjectResolution = match
        ? { plan, raw: null, destinationIndex: this.mergeProject(match, record, plan) }
        : { plan, raw: this.createProject(sourceProject, projectRewrites), destinationIndex: null };
      this.projects.set(projectId, resolution);
    }
  }

  private mergeProject(
    match: PersistedProjectRecord,
    record: PersistedProjectRecord,
    plan: PlanProject,
  ): number {
    const index = this.destinationProjects.findIndex(
      (project) => project.projectId === match.projectId,
    );
    const merged = { ...this.destinationProjects[index] };
    if (plan.unarchiveDestination) merged.archivedAt = null;
    if (!match.customName && record.customName) merged.customName = record.customName;
    this.destinationProjects[index] = merged;
    return index;
  }

  private createProject(
    sourceProject: SnapshotRecord<PersistedProjectRecord>,
    projectRewrites: PathRewrite[],
  ): Record<string, unknown> {
    const raw = rewritePaths(sourceProject.raw, projectRewrites) as Record<string, unknown>;
    const prefix = `host:${this.source.serverId}:`;
    const key = sourceProject.record.projectKey;
    // A key scoped to the source daemon's host names that daemon; rescope it to the destination's.
    if (key?.startsWith(prefix)) {
      const local = rewritePaths(key.slice(prefix.length), projectRewrites) as string;
      raw.projectKey = hostKey(this.destination.serverId, local);
    }
    this.destinationProjects.push(raw);
    return raw;
  }

  /**
   * A project's imported conversations follow it into the destination project's folder, keyed
   * by the destination project's id (a merge can change it). Only the folder the daemon owns
   * for the project is read, never through a symlink, and only the conversation files in it
   * move; a file the destination already holds is kept when identical and blocks otherwise.
   */
  planConversations(): void {
    for (const { plan } of this.projects.values()) {
      const label = `Project "${plan.name}"`;
      let source: ProjectConversationsProbe;
      try {
        source = probeProjectConversations(this.source.home, plan.sourceProjectId);
      } catch (error) {
        this.selectedWarnings.push(
          `${label}'s imported conversations stay in ${this.sourceSide.name}: ${(error as Error).message}`,
        );
        continue;
      }
      if (source.status === "refused") {
        this.selectedWarnings.push(
          `${label}'s imported conversations stay in ${this.sourceSide.name}: ${source.reason}`,
        );
        continue;
      }
      if (source.status === "absent" || source.files.length === 0) continue;
      if (source.others.length > 0) {
        this.selectedWarnings.push(
          `${label}: ${source.others.join(", ")} in ${source.directory} is not an imported ` +
            `conversation and stays where it is`,
        );
      }
      const destination = this.probeDestinationConversations(plan.destinationProjectId);
      const to = projectConversationsPath(this.destination.home, plan.destinationProjectId);
      if ("refused" in destination) {
        this.selectedBlockers.push(
          `${label}'s imported conversations cannot be copied: ${destination.refused}`,
        );
        continue;
      }
      for (const file of source.files) {
        const target = path.join(to, file);
        const digest = digestTree(path.join(source.directory, file));
        // Two source projects can merge into one destination project.
        const existing = destination.has(file)
          ? digestTree(target)
          : this.conversationTargets.get(target);
        if (existing !== undefined && existing !== digest) {
          this.selectedBlockers.push(`${target} already exists with other content`);
        }
        this.conversationTargets.set(target, digest);
      }
      plan.conversations = { count: source.files.length, retireSource: plan.retireSource };
      this.conversations.push({
        sourceProjectId: plan.sourceProjectId,
        destinationProjectId: plan.destinationProjectId,
        from: source.directory,
        to,
        files: source.files,
        retireSource: plan.retireSource,
      });
    }
  }

  /** The conversation files the destination project already has, or why its folder is refused. */
  private probeDestinationConversations(projectId: string): Set<string> | { refused: string } {
    try {
      const probe = probeProjectConversations(this.destination.home, projectId);
      if (probe.status === "refused") return { refused: probe.reason };
      if (probe.status === "absent") return new Set();
      const unexpected = probe.others.filter((name) => IMPORTED_CONVERSATION_FILE.test(name));
      if (unexpected.length > 0) {
        return { refused: `${unexpected.join(", ")} in ${probe.directory} is not a file` };
      }
      return new Set(probe.files);
    } catch (error) {
      return { refused: (error as Error).message };
    }
  }

  /** A custom icon follows a created project, or fills in a merged project that has none. */
  planIcons(): void {
    for (const resolution of this.projects.values()) {
      const sourceProject = this.source.projects.find(
        (project) => project.record.projectId === resolution.plan.sourceProjectId,
      )?.record;
      if (!sourceProject?.customIconRevision) continue;
      const from = iconPath(this.source.home, sourceProject.projectId);
      if (!existsSync(from)) continue;
      const to = iconPath(this.destination.home, resolution.plan.destinationProjectId);
      if (resolution.raw) {
        this.icons.push({ from, to });
        continue;
      }
      const index = resolution.destinationIndex as number;
      if (this.destinationProjects[index].customIconRevision) continue;
      this.destinationProjects[index] = {
        ...this.destinationProjects[index],
        customIconRevision: sourceProject.customIconRevision,
      };
      this.icons.push({ from, to });
    }
  }

  planUnits(): void {
    for (const builder of this.builders) {
      const selected = this.selectedIds.has(builder.unit.id);
      for (const workspace of builder.workspaces)
        this.planWorkspace(builder.unit, workspace, selected);
      for (const agent of builder.agents) this.planAgent(builder.unit, agent, selected);
      this.planChatMemory(builder, selected);
      if (!selected) continue;
      const { unit } = builder;
      this.selectedBlockers.push(...unit.blockers.map((blocker) => `${unit.id}: ${blocker}`));
      this.selectedWarnings.push(...unit.warnings.map((warning) => `${unit.id}: ${warning}`));
    }
  }

  private planWorkspace(
    unit: PlanUnit,
    workspace: SnapshotRecord<PersistedWorkspaceRecord>,
    selected: boolean,
  ): void {
    const { record } = workspace;
    const reparentedTo = this.orphanParents.get(record.workspaceId) ?? null;
    const projectId =
      reparentedTo ??
      this.projects.get(record.projectId)?.plan.destinationProjectId ??
      record.projectId;
    const raw = rewritePaths({ ...workspace.raw, projectId }, unitRewrites(unit)) as Record<
      string,
      unknown
    >;
    const existing = this.destination.workspaces.find(
      (candidate) => candidate.record.workspaceId === record.workspaceId,
    );
    if (existing && !sameJson(existing.raw, raw)) {
      unit.blockers.push(
        `Workspace ${record.workspaceId} already exists in ${this.destinationSide.name} with different contents`,
      );
    }
    unit.workspaces.push({
      workspaceId: record.workspaceId,
      title: workspaceTitle(record),
      cwd: record.cwd,
      archived: !!record.archivedAt,
      action: existing ? "already-migrated" : "create",
      reparentedTo,
    });
    if (!selected) return;
    if (!existing) this.destinationWorkspaces.push(raw);
    for (const label of record.labels ?? []) {
      const key = workspaceLabelKey(label);
      const definition = this.source.labels.find(
        (candidate) => workspaceLabelKey(candidate.name) === key,
      );
      if (this.labelKeys.has(key) || !definition) continue;
      this.labelKeys.add(key);
      this.labelsAdded.push(definition);
    }
  }

  private planAgent(unit: PlanUnit, agent: SnapshotAgent, selected: boolean): void {
    const { record } = agent;
    const title = record.title ?? record.id;
    const raw = rewritePaths(agent.raw, unitRewrites(unit)) as Record<string, unknown>;
    const newCwd = raw.cwd as string;
    const existing = this.destination.agents.find((candidate) => candidate.record.id === record.id);
    if (existing && !sameJson(existing.raw, raw)) {
      unit.blockers.push(
        `Agent ${record.id} already exists in ${this.destinationSide.name} with different contents`,
      );
    }
    const moving = newCwd !== record.cwd;
    if (unit.directories.length > 0 && !MOVING_PROVIDERS.has(record.provider)) {
      unit.blockers.push(
        record.provider === "opencode"
          ? `Agent "${title}" is an OpenCode session. OpenCode keeps the old directory in its own ` +
              `session store, so a session whose directory moves cannot be migrated cleanly`
          : `Agent "${title}" uses ${record.provider}, which has not been verified to resume after its directory moves`,
      );
    }
    this.checkAccount(unit, record, title, selected);
    const transcript = moving
      ? this.planTranscript(unit, record, title, newCwd, selected)
      : "not-needed";
    unit.agents.push({
      agentId: record.id,
      provider: record.provider,
      title,
      archived: !!record.archivedAt,
      action: existing ? "already-migrated" : "create",
      transcript,
    });
    if (!selected) return;
    this.sourceAgentFiles.push(...agent.files);
    if (existing) return;
    this.agentWrites.push({
      agentId: record.id,
      raw,
      file: path.join(
        this.destination.home,
        "agents",
        projectDirNameFromCwd(newCwd),
        `${record.id}.json`,
      ),
    });
  }

  /**
   * An agent pinned to an account runs under that account's config folder. The folders live in
   * the user's home, shared by both channels; only the record naming one lives in a channel's
   * `config.json`. So an account the destination lacks is carried over with the same id and
   * folder, and the migration is blocked only where carrying it would be wrong.
   */
  private checkAccount(
    unit: PlanUnit,
    record: StoredAgentRecord,
    title: string,
    selected: boolean,
  ): void {
    const accountId = record.config?.providerAccountId;
    if (!accountId) return;
    // The provider's default account is its shared primary config folder, which every channel
    // resolves without a stored record (one may exist only as a rename, a per-channel setting
    // that is not carried).
    if (parseProviderAccountDefaultId(accountId) === record.provider) return;
    const uses = `Agent "${title}" uses the ${record.provider} account "${accountId}"`;
    const source = this.sourceSide.name;
    const destination = this.destinationSide.name;
    const sourceAccount = this.source.accounts.get(accountId);
    const destinationAccount = this.destination.accounts.get(accountId);
    if (destinationAccount) {
      if (destinationAccount.configDir === sourceAccount?.configDir) return;
      unit.blockers.push(
        `${uses}, which ${destination} has with another sign-in folder ` +
          `(${destinationAccount.configDir}). Move the agent to another account in ${source} first`,
      );
      return;
    }
    if (!sourceAccount || sourceAccount.provider !== record.provider) {
      unit.blockers.push(
        `${uses}, which neither channel has. Move the agent to another account in ${source} first`,
      );
      return;
    }
    const parsed = ProviderAccountSchema.safeParse(sourceAccount.raw);
    if (!parsed.success) {
      unit.blockers.push(`${uses}, whose record in ${source} cannot be read`);
      return;
    }
    const { configDir } = sourceAccount;
    if (!existsSync(configDir)) {
      unit.blockers.push(
        `${uses}, whose sign-in folder ${configDir} is gone. Sign in to it again in ${source}, ` +
          `or move the agent to another account there, first`,
      );
      return;
    }
    const sharing = Array.from(this.destination.accounts).find(
      ([, account]) =>
        account.provider === record.provider && areEquivalentPaths(account.configDir, configDir),
    );
    if (sharing) {
      const [sharingId, sharingAccount] = sharing;
      const name =
        typeof sharingAccount.raw.name === "string" ? ` ("${sharingAccount.raw.name}")` : "";
      unit.blockers.push(
        `${uses}, whose sign-in folder ${configDir} ${destination} already has as account ` +
          `"${sharingId}"${name}. Remove that account in ${destination}, or move the agent to ` +
          `another account in ${source}, and the migration carries "${accountId}" over`,
      );
      return;
    }
    if (!unit.accounts.includes(accountId)) unit.accounts.push(accountId);
    if (selected && !this.accounts.has(accountId)) {
      this.accounts.set(accountId, {
        id: accountId,
        provider: record.provider,
        name: parsed.data.name,
        configDir,
      });
    }
  }

  private planTranscript(
    unit: PlanUnit,
    record: StoredAgentRecord,
    title: string,
    newCwd: string,
    selected: boolean,
  ): PlanAgent["transcript"] {
    const sessionId = claudeSessionId(record);
    if (!sessionId) return "not-needed";
    const configDir = this.claudeConfigDir(record);
    if (!findClaudeTranscript(record.cwd, sessionId, configDir)) {
      unit.warnings.push(
        `Agent "${title}" has no Claude transcript left (Claude Code deletes old ones); it moves without history`,
      );
      return "missing";
    }
    if (selected) {
      this.claudeTranscripts.push({ sessionId, configDir, fromCwd: record.cwd, toCwd: newCwd });
    }
    return "copy";
  }

  private claudeConfigDir(record: StoredAgentRecord): string {
    const accountId = record.config?.providerAccountId;
    return (
      (accountId ? this.source.accounts.get(accountId)?.configDir : undefined) ??
      defaultClaudeConfigDir(this.input.claudeConfigDir)
    );
  }

  /**
   * A moving chat's Claude memory, keyed by the chat's folder, follows it. Only the config
   * directories its Claude agents ran under are looked in: copying memory into an account the
   * chat never used would invent state there. (A chat delete sweeps every account instead,
   * because a redaction must not depend on which account wrote the memory.) Worktrees have
   * none to move: Claude keys their memory by the main repository, which stays put.
   */
  private planChatMemory(builder: UnitBuilder, selected: boolean): void {
    const { unit } = builder;
    const configDirs = new Set(
      builder.agents
        .filter((agent) => agent.record.provider === "claude")
        .map((agent) => path.resolve(this.claudeConfigDir(agent.record))),
    );
    for (const dir of unit.directories) {
      if (dir.kind !== "chat" || dir.state !== "present") continue;
      for (const configDir of configDirs) {
        const probe = probeClaudeProjectMemory(configDir, dir.from);
        if (probe.status === "absent") continue;
        if (probe.status === "refused") {
          unit.warnings.push(`The chat's Claude memory stays behind: ${probe.reason}`);
          continue;
        }
        const from = probe.memory.directory;
        if (probe.sharedWith) {
          unit.warnings.push(
            `The chat's Claude memory in ${from} is copied but also kept: ${probe.sharedWith} uses the same folder`,
          );
        }
        const target = claudeProjectMemoryPath(configDir, dir.to);
        if ("refused" in target) {
          unit.blockers.push(`The chat's Claude memory cannot be copied: ${target.refused}`);
          continue;
        }
        if (existsSync(target.directory) && digestTree(target.directory) !== digestTree(from)) {
          unit.blockers.push(`${target.directory} already exists with other content`);
        }
        const retireSource = !probe.sharedWith;
        unit.claudeMemory.push({ from, retireSource });
        if (selected) {
          this.claudeMemories.push({
            configDir,
            fromCwd: dir.from,
            toCwd: dir.to,
            from,
            retireSource,
          });
        }
      }
    }
  }

  work(): Omit<MigrationWork, "uploads"> {
    const retired = new Set(
      Array.from(this.projects.values())
        .filter((resolution) => resolution.plan.retireSource)
        .map((resolution) => resolution.plan.sourceProjectId),
    );
    const selectedWorkspaceIds = this.selectedWorkspaceIds;
    return {
      rewrites: this.rewrites,
      directories: this.selectedBuilders.flatMap((builder) => builder.unit.directories),
      destination: {
        projects: this.destinationProjects,
        workspaces: this.destinationWorkspaces,
        labels:
          this.labelsAdded.length > 0 ? [...this.destination.labels, ...this.labelsAdded] : null,
        agents: this.agentWrites,
        icons: this.icons,
      },
      source: {
        projects: this.source.projects
          .filter((project) => !retired.has(project.record.projectId))
          .map((project) => project.raw),
        workspaces: this.source.workspaces
          .filter((workspace) => !selectedWorkspaceIds.has(workspace.record.workspaceId))
          .map((workspace) => workspace.raw),
        agentFiles: this.sourceAgentFiles,
        icons: Array.from(retired)
          .map((projectId) => iconPath(this.source.home, projectId))
          .filter((file) => existsSync(file)),
      },
      claudeTranscripts: this.claudeTranscripts,
      conversations: this.conversations,
      claudeMemories: this.claudeMemories,
      accounts: Array.from(this.accounts.values()).map((account) => ({
        id: account.id,
        provider: account.provider,
        raw: (this.source.accounts.get(account.id) as ProviderAccountRef).raw,
      })),
    };
  }
}

/** The remote project key of a checkout (as the daemon derives it), or null without a remote. */
function readRemoteKey(checkout: string): string | null {
  if (!existsSync(checkout)) return null;
  let remoteUrl: string;
  try {
    remoteUrl = git(checkout, ["config", "--get", "remote.origin.url"]).trim();
  } catch {
    return null;
  }
  if (!remoteUrl) return null;
  const key = deriveProjectKey({
    rootPath: checkout,
    remoteUrl,
    worktreeRoot: checkout,
    mainRepoRoot: null,
  });
  return key.startsWith("remote:") ? key : null;
}

function unitRewrites(unit: PlanUnit): PathRewrite[] {
  return unit.directories.map((dir) => ({ from: dir.from, to: dir.to }));
}

export function prepareMigration(input: PrepareMigrationInput): PreparedMigration {
  // A unit an orphan keeps in the source changes which projects retire, so plan again without
  // it until no further unit drops out. Each pass only removes units, so this ends.
  const excluded = new Set<string>();
  let planner: Planner;
  for (;;) {
    planner = new Planner(input, excluded);
    planner.assignDirectories();
    planner.resolveProjects();
    planner.resolveOrphans();
    if (planner.droppedIds.length === 0) break;
    for (const id of planner.droppedIds) excluded.add(id);
  }
  planner.planIcons();
  planner.planConversations();
  planner.planUnits();
  const uploads = planUploads({
    source: input.source,
    destination: input.destination,
    migratingAgents: planner.selectedBuilders.flatMap((builder) =>
      builder.agents.map((agent) => agent.record),
    ),
    claudeConfigDir: input.claudeConfigDir,
  });
  planner.selectedBlockers.push(...uploads.blockers);

  const version = checkVersions({
    source: planner.sourceSide,
    destination: planner.destinationSide,
    acceptOlder: input.acceptOlder ?? false,
  });
  const daemonsRunning = [input.source.home, input.destination.home].flatMap((home) =>
    findLiveDaemonPids(home).map((daemon) => Object.assign({ home }, daemon)),
  );
  const problems = [...input.source.problems, ...input.destination.problems];
  const ready =
    problems.length === 0 &&
    daemonsRunning.length === 0 &&
    version.status === "ok" &&
    planner.selectedIds.size > 0 &&
    planner.selectedBlockers.length === 0;

  return {
    plan: {
      format: MIGRATION_PLAN_FORMAT,
      migrationId: `mig_${randomUUID().replaceAll("-", "").slice(0, 16)}`,
      source: planner.sourceSide,
      destination: planner.destinationSide,
      version,
      daemonsRunning,
      problems,
      units: planner.builders.map((builder) => builder.unit),
      selected: {
        unitIds: Array.from(planner.selectedIds).sort(),
        projects: Array.from(planner.projects.values()).map((resolution) => resolution.plan),
        labelsAdded: planner.labelsAdded.map((label) => label.name),
        blockers: planner.selectedBlockers,
        warnings: planner.selectedWarnings,
      },
      uploads: uploads.plan,
      accounts: { added: Array.from(planner.accounts.values()) },
      ready,
    },
    work: { ...planner.work(), uploads: uploads.work },
  };
}
