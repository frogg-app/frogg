import { z } from "zod";

/**
 * Carrying a desktop app's open tabs and unsent drafts from one channel's profile to the other's
 * when `migrate` moves sessions between channels. The desktop app exports the source channel's
 * localStorage and imports it into its own; this module is the pure part of the import: which
 * entries move, how ids and paths are rewritten, and how they merge into what the destination
 * already has.
 */

export const CLIENT_STATE_FORMAT = 1;

const LAYOUT_KEY = "workspace-layout-state";
const DRAFTS_KEY = "frogg-drafts";

/**
 * The stores that move, with the persisted version this build writes for each. The stores
 * themselves (`apps/ui`) take their version from here, so an import always knows the shape its
 * own build reads. A store is carried only when source, destination and build agree on it: the
 * app's storage drops a whole store that fails its schema, and zustand's `migrate` never runs on
 * entries merged into a store that already claims the current version.
 */
export const CLIENT_STATE_STORE_VERSIONS = {
  [LAYOUT_KEY]: 3,
  [DRAFTS_KEY]: 5,
} as const;

export const CARRIED_CLIENT_STATE_KEYS = Object.keys(CLIENT_STATE_STORE_VERSIONS) as Array<
  keyof typeof CLIENT_STATE_STORE_VERSIONS
>;

const ChannelSchema = z.enum(["stable", "beta"]);
export type ClientStateChannel = z.infer<typeof ChannelSchema>;

export const ClientStateExportSchema = z.object({
  format: z.literal(CLIENT_STATE_FORMAT),
  channel: ChannelSchema,
  origin: z.string(),
  prefix: z.string(),
  exportedBy: z.string(),
  mode: z.enum(["own-profile", "profile-copy"]),
  /** Logical key (prefix removed) → the value exactly as stored. */
  entries: z.record(z.string(), z.string()),
});
export type ClientStateExport = z.infer<typeof ClientStateExportSchema>;

export const ClientStateMapSchema = z.object({
  format: z.literal(CLIENT_STATE_FORMAT),
  migrationId: z.string().min(1),
  from: z.object({ channel: ChannelSchema, serverId: z.string().min(1) }),
  to: z.object({ channel: ChannelSchema, serverId: z.string().min(1) }),
  workspaceIds: z.array(z.string().min(1)),
  agentIds: z.array(z.string().min(1)),
  projectIds: z.record(z.string().min(1), z.string().min(1)),
  paths: z.array(z.object({ from: z.string().min(1), to: z.string().min(1) })),
});
export type ClientStateMap = z.infer<typeof ClientStateMapSchema>;

export function clientStateBackupKey(migrationId: string): string {
  return `client-state-import-backup:${migrationId}`;
}

export interface ClientStateImportPlan {
  /** Logical key → new value. Empty when the destination already has everything. */
  writes: Record<string, string>;
  /** Previous values of the written keys (null: absent), for the backup key. */
  previous: Record<string, string | null>;
  applied: string[];
  skipped: { key: string; reason: string }[];
  /** Moved workspaces whose layout the import set or added tabs to. */
  workspaces: number;
  /** What the destination cannot use, left out of carried entries. */
  dropped: { draftAttachments: number; browserTabs: number };
}

export class ClientStateImportError extends Error {
  constructor(
    readonly code: "wrong_channel" | "invalid_map",
    message: string,
  ) {
    super(message);
    this.name = "ClientStateImportError";
  }
}

type Json = null | boolean | number | string | Json[] | JsonObject;
interface JsonObject {
  [key: string]: Json;
}

function isObject(value: Json | undefined): value is JsonObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

function versionCore(version: string): [number, number, number] | null {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(version.trim());
  return match ? [Number(match[1]), Number(match[2]), Number(match[3])] : null;
}

/**
 * True when `exportedBy` is a later release than `ownBuild` by its core version. Releases of the
 * same core on different streams (`1.6.10-acme.4`, `1.6.10-beta.39`) count as the same.
 */
export function isNewerBuild(exportedBy: string, ownBuild: string): boolean {
  const source = versionCore(exportedBy);
  const own = versionCore(ownBuild);
  if (!source || !own) return false;
  for (let index = 0; index < 3; index += 1) {
    if (source[index] !== own[index]) return source[index] > own[index];
  }
  return false;
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/** Rewrites moved directories inside every string of a value. */
class PathRewriter {
  private readonly patterns: { pattern: RegExp; to: string }[];

  constructor(paths: ClientStateMap["paths"]) {
    // Longest first, so a nested moved folder wins over its parent.
    this.patterns = [...paths]
      .sort((left, right) => right.from.length - left.from.length)
      .map(({ from, to }) => ({
        pattern: new RegExp(`${escapeRegExp(from.replace(/\/+$/, ""))}(?=$|[/\\\\:"'\\s])`, "g"),
        to: to.replace(/\/+$/, ""),
      }));
  }

  rewrite(value: Json): Json {
    if (typeof value === "string") {
      let next = value;
      for (const { pattern, to } of this.patterns) {
        pattern.lastIndex = 0;
        next = next.replace(pattern, to);
      }
      return next;
    }
    if (Array.isArray(value)) return value.map((item) => this.rewrite(item));
    if (isObject(value)) {
      return Object.fromEntries(
        Object.entries(value).map(([key, item]) => [key, this.rewrite(item)]),
      );
    }
    return value;
  }
}

// ---------------------------------------------------------------------------
// Drafts
// ---------------------------------------------------------------------------

/** A draft record keeps its input either nested (`{ input: {...} }`) or flat. */
function draftInput(record: JsonObject): JsonObject {
  return isObject(record.input) ? record.input : record;
}

function hasDraftContent(record: Json | undefined): boolean {
  if (!isObject(record)) return false;
  const input = draftInput(record);
  const text = typeof input.text === "string" ? input.text.trim() : "";
  const attachments = Array.isArray(input.attachments) ? input.attachments.length : 0;
  const images = Array.isArray(input.images) ? input.images.length : 0;
  return text.length > 0 || attachments > 0 || images > 0;
}

/**
 * The draft without its attachments: their files live in the source app's own attachments folder,
 * which the destination app does not read. Null when nothing but attachments was in it.
 */
function withoutAttachments(record: JsonObject): { record: JsonObject | null; dropped: number } {
  const next = structuredClone(record);
  const input = draftInput(next);
  let dropped = 0;
  if (Array.isArray(input.attachments)) {
    dropped += input.attachments.length;
    // The current draft schema requires the list; an empty one keeps the record on its main path.
    input.attachments = [];
  }
  if (Array.isArray(input.images)) {
    dropped += input.images.length;
    delete input.images;
  }
  return { record: hasDraftContent(next) ? next : null, dropped };
}

// ---------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------

interface LayoutTab extends JsonObject {
  tabId: string;
  target: JsonObject;
}

/** The docked Explorer pane: its tabs are not content the user opened. */
const DEFAULT_EXPLORER_PANE_ID = "explorer";
const EXPLORER_TAB_KINDS = new Set(["files", "changes_tree"]);

function panesOf(node: Json | undefined, out: JsonObject[] = []): JsonObject[] {
  if (!isObject(node)) return out;
  if (node.kind === "pane" && isObject(node.pane)) out.push(node.pane);
  if (node.kind === "group" && isObject(node.group) && Array.isArray(node.group.children)) {
    for (const child of node.group.children) panesOf(child, out);
  }
  return out;
}

function tabsOfPane(pane: JsonObject): LayoutTab[] {
  return Array.isArray(pane.tabs)
    ? pane.tabs.filter(
        (tab): tab is LayoutTab =>
          isObject(tab) && typeof tab.tabId === "string" && isObject(tab.target),
      )
    : [];
}

function tabsOf(layout: JsonObject): LayoutTab[] {
  return panesOf(layout.root).flatMap(tabsOfPane);
}

function contentPanes(layout: JsonObject, explorerPaneId: string | null): JsonObject[] {
  return panesOf(layout.root).filter(
    (pane) => pane.id !== explorerPaneId && pane.id !== DEFAULT_EXPLORER_PANE_ID,
  );
}

/**
 * A layout that holds nothing the user made: new tabs, Explorer tabs, and draft tabs with nothing
 * typed in them.
 */
function isPlaceholderLayout(
  layout: Json | undefined,
  explorerPaneId: string | null,
  draftHasContent: (draftId: string) => boolean,
): boolean {
  if (!isObject(layout)) return true;
  return contentPanes(layout, explorerPaneId).every((pane) =>
    tabsOfPane(pane).every((tab) => isPlaceholderTab(tab, draftHasContent)),
  );
}

function isPlaceholderTab(tab: LayoutTab, draftHasContent: (draftId: string) => boolean): boolean {
  const kind = String(tab.target.kind);
  if (kind === "new_tab" || EXPLORER_TAB_KINDS.has(kind)) return true;
  if (kind !== "draft") return false;
  return typeof tab.target.draftId !== "string" || !draftHasContent(tab.target.draftId);
}

function targetKey(target: JsonObject): string {
  return JSON.stringify(
    Object.keys(target)
      .sort()
      .map((key) => [key, target[key]]),
  );
}

/** Browser tabs point at the source app's own browser records, which do not move. */
function withoutBrowserTabs(layout: JsonObject): { layout: JsonObject; dropped: number } {
  const next = structuredClone(layout);
  const removed = new Set<string>();
  for (const pane of panesOf(next.root)) {
    const tabs = tabsOfPane(pane);
    const kept = tabs.filter((tab) => tab.target.kind !== "browser");
    if (kept.length === tabs.length) continue;
    for (const tab of tabs) if (tab.target.kind === "browser") removed.add(tab.tabId);
    pane.tabs = kept;
    pane.tabIds = Array.isArray(pane.tabIds)
      ? pane.tabIds.filter((id) => typeof id !== "string" || !removed.has(id))
      : [];
    if (typeof pane.focusedTabId === "string" && removed.has(pane.focusedTabId)) {
      const first = pane.tabIds[0];
      pane.focusedTabId = typeof first === "string" ? first : null;
    }
  }
  if (removed.size > 0 && isObject(next.parentTabIdByTabId)) {
    next.parentTabIdByTabId = Object.fromEntries(
      Object.entries(next.parentTabIdByTabId).filter(
        ([child, parent]) =>
          !removed.has(child) && !(typeof parent === "string" && removed.has(parent)),
      ),
    );
  }
  return { layout: next, dropped: removed.size };
}

/** Appends the source tabs the destination layout lacks to its focused content pane. */
function appendMissingTabs(
  destination: JsonObject,
  source: JsonObject,
  explorerPaneId: string | null,
): JsonObject {
  const next = structuredClone(destination);
  const panes = contentPanes(next, explorerPaneId);
  const focused =
    panes.find((pane) => pane.id === next.focusedPaneId) ??
    panes.find((pane) => Array.isArray(pane.tabIds));
  if (!focused) return destination;
  const tabs = tabsOf(next);
  const targets = new Set(tabs.map((tab) => targetKey(tab.target)));
  const tabIds = new Set(tabs.map((tab) => tab.tabId));
  const paneTabIds = Array.isArray(focused.tabIds) ? focused.tabIds : [];
  const paneTabs = Array.isArray(focused.tabs) ? focused.tabs : [];
  for (const tab of tabsOf(source)) {
    const kind = String(tab.target.kind);
    if (kind === "new_tab" || EXPLORER_TAB_KINDS.has(kind)) continue;
    const key = targetKey(tab.target);
    if (targets.has(key) || tabIds.has(tab.tabId)) continue;
    paneTabIds.push(tab.tabId);
    paneTabs.push(tab);
    targets.add(key);
    tabIds.add(tab.tabId);
  }
  focused.tabIds = paneTabIds;
  focused.tabs = paneTabs;
  return next;
}

function isConsistentPane(pane: {
  tabIds: string[];
  focusedTabId: string | null;
  tabs?: { tabId: string }[];
}): boolean {
  if (pane.focusedTabId !== null && !pane.tabIds.includes(pane.focusedTabId)) return false;
  if (!pane.tabs) return true;
  const present = new Set(pane.tabs.map((tab) => tab.tabId));
  return pane.tabIds.every((id) => present.has(id));
}

/** The structure every persisted layout must keep, checked before anything is written. */
const LayoutNodeSchema: z.ZodType = z.lazy(() =>
  z.union([
    z.object({
      kind: z.literal("pane"),
      pane: z
        .object({
          id: z.string(),
          tabIds: z.array(z.string()),
          focusedTabId: z.string().nullable(),
          tabs: z
            .array(z.object({ tabId: z.string(), target: z.object({ kind: z.string() }) }))
            .optional(),
        })
        .refine(isConsistentPane, "a pane's tab list and tabs disagree"),
    }),
    z.object({
      kind: z.literal("group"),
      group: z.object({
        id: z.string(),
        children: z.array(LayoutNodeSchema),
        sizes: z.array(z.number()),
      }),
    }),
  ]),
);
const LayoutSchema = z.object({ root: LayoutNodeSchema, focusedPaneId: z.string().nullable() });

// ---------------------------------------------------------------------------
// Import plan
// ---------------------------------------------------------------------------

interface Persisted {
  state: JsonObject;
  version: number | null;
}

function parsePersisted(raw: string): Persisted | null {
  try {
    const value = JSON.parse(raw) as Json;
    if (!isObject(value) || !isObject(value.state)) return null;
    return {
      state: value.state,
      version: typeof value.version === "number" ? value.version : null,
    };
  } catch {
    return null;
  }
}

interface Context {
  map: ClientStateMap;
  paths: PathRewriter;
  movedWorkspaces: Set<string>;
  movedAgents: Set<string>;
  destinationDrafts: JsonObject;
  /** Draft ids of the draft tabs carried with the layouts; their drafts move with them. */
  carriedDraftIds: Set<string>;
  dropped: ClientStateImportPlan["dropped"];
}

/** The moved workspace a source layout key belongs to, or null. */
function movedWorkspaceOf(key: string, context: Context): string | null {
  const prefix = `${context.map.from.serverId}:`;
  if (!key.startsWith(prefix)) return null;
  const workspaceId = key.slice(prefix.length);
  return context.movedWorkspaces.has(workspaceId) ? workspaceId : null;
}

/** Takes the per-workspace entries (split sizes, pane registries) of a replaced layout. */
function takeWorkspaceEntries(
  state: JsonObject,
  source: JsonObject,
  sourceKey: string,
  workspaceKey: string,
): void {
  for (const [name, sourceMap] of Object.entries(source)) {
    if (name === "layoutByWorkspace" || !name.endsWith("ByWorkspace") || !isObject(sourceMap)) {
      continue;
    }
    const existing = state[name];
    if (sourceKey in sourceMap) {
      state[name] = {
        ...(isObject(existing) ? existing : {}),
        [workspaceKey]: sourceMap[sourceKey],
      };
    } else if (isObject(existing) && workspaceKey in existing) {
      const { [workspaceKey]: _removed, ...rest } = existing;
      state[name] = rest;
    }
  }
}

function mergeLayouts(
  source: JsonObject,
  destination: JsonObject | null,
  context: Context,
): { state: JsonObject; workspaces: number } {
  const state: JsonObject = destination ? structuredClone(destination) : { layoutByWorkspace: {} };
  const layouts: JsonObject = isObject(state.layoutByWorkspace) ? state.layoutByWorkspace : {};
  state.layoutByWorkspace = layouts;
  const sourceLayouts = isObject(source.layoutByWorkspace) ? source.layoutByWorkspace : {};
  const explorerPaneOf = (workspaceKey: string): string | null => {
    for (const name of ["explorerSidebarPaneIdByWorkspace", "explorerPaneIdByWorkspace"]) {
      const registry = state[name];
      const paneId = isObject(registry) ? registry[workspaceKey] : undefined;
      if (typeof paneId === "string") return paneId;
    }
    return null;
  };
  const draftHasContent = (draftId: string) =>
    hasDraftContent(context.destinationDrafts[`draft:${context.map.to.serverId}:${draftId}`]);
  let workspaces = 0;
  for (const [sourceKey, sourceLayoutValue] of Object.entries(sourceLayouts)) {
    const workspaceId = movedWorkspaceOf(sourceKey, context);
    if (!workspaceId || !isObject(sourceLayoutValue)) continue;
    const workspaceKey = `${context.map.to.serverId}:${workspaceId}`;
    const cleaned = withoutBrowserTabs(context.paths.rewrite(sourceLayoutValue) as JsonObject);
    context.dropped.browserTabs += cleaned.dropped;
    const sourceLayout = cleaned.layout;
    const current = layouts[workspaceKey];
    const explorerPaneId = explorerPaneOf(workspaceKey);
    if (isPlaceholderLayout(current, explorerPaneId, draftHasContent)) {
      layouts[workspaceKey] = sourceLayout;
      takeWorkspaceEntries(state, source, sourceKey, workspaceKey);
      workspaces += 1;
    } else if (isObject(current)) {
      const merged = appendMissingTabs(current, sourceLayout, explorerPaneId);
      if (JSON.stringify(merged) !== JSON.stringify(current)) workspaces += 1;
      layouts[workspaceKey] = merged;
    }
    // The drafts of the source's draft tabs that are now in the layout move with them.
    const landed = new Set(tabsOf(layouts[workspaceKey] as JsonObject).map((tab) => tab.tabId));
    for (const tab of tabsOf(sourceLayout)) {
      if (
        tab.target.kind === "draft" &&
        typeof tab.target.draftId === "string" &&
        landed.has(tab.tabId)
      ) {
        context.carriedDraftIds.add(tab.target.draftId);
      }
    }
  }
  return { state, workspaces };
}

/**
 * The draft store key of a project's new-workspace draft, as the app builds it:
 * `buildNewWorkspaceDraftKey(buildProjectNewWorkspaceDraftId(...))` in `apps/ui/src/stores/draft-keys.ts`.
 */
function projectNewWorkspaceDraftKey(serverId: string, projectId: string): string {
  return `new-workspace:draft:project:${serverId.length}:${serverId}:${projectId}`;
}

/** The destination key of a source draft that belongs to what moved, or null. */
function carriedDraftKey(key: string, context: Context): string | null {
  const { from, to } = context.map;
  const agentPrefix = `agent:${from.serverId}:`;
  if (key.startsWith(agentPrefix)) {
    const agentId = key.slice(agentPrefix.length);
    return context.movedAgents.has(agentId) ? `agent:${to.serverId}:${agentId}` : null;
  }
  const draftPrefix = `draft:${from.serverId}:`;
  if (key.startsWith(draftPrefix)) {
    const draftId = key.slice(draftPrefix.length);
    return context.carriedDraftIds.has(draftId) ? `draft:${to.serverId}:${draftId}` : null;
  }
  const projectPrefix = projectNewWorkspaceDraftKey(from.serverId, "");
  if (key.startsWith(projectPrefix)) {
    const projectId = context.map.projectIds[key.slice(projectPrefix.length)];
    return projectId ? projectNewWorkspaceDraftKey(to.serverId, projectId) : null;
  }
  return null;
}

/** Adds the moved drafts the destination lacks; an existing destination draft always wins whole. */
function mergeDrafts(
  source: JsonObject,
  destination: JsonObject | null,
  context: Context,
): JsonObject {
  const state: JsonObject = destination ? structuredClone(destination) : {};
  const drafts: JsonObject = isObject(state.drafts) ? state.drafts : {};
  const sourceDrafts = isObject(source.drafts) ? source.drafts : {};
  for (const [key, record] of Object.entries(sourceDrafts)) {
    const target = carriedDraftKey(key, context);
    if (!target || target in drafts || !isObject(record)) continue;
    const cleaned = withoutAttachments(context.paths.rewrite(record) as JsonObject);
    context.dropped.draftAttachments += cleaned.dropped;
    if (cleaned.record) drafts[target] = cleaned.record;
  }
  state.drafts = drafts;
  return state;
}

type StoreOutcome = { reason: string } | { value: string | null; workspaces: number };

function versionMismatch(
  source: Persisted,
  target: Persisted | null,
  buildVersion: number,
): string | null {
  if (source.version !== buildVersion) {
    return `the other app stores version ${source.version ?? "none"}; this build writes version ${buildVersion}`;
  }
  if (target && target.version !== buildVersion) {
    return `this app's stored version ${target.version ?? "none"} is not the version ${buildVersion} this build writes`;
  }
  return null;
}

function planStore(
  key: (typeof CARRIED_CLIENT_STATE_KEYS)[number],
  raw: string,
  current: string | null,
  context: Context,
): StoreOutcome {
  const buildVersion = CLIENT_STATE_STORE_VERSIONS[key];
  const source = parsePersisted(raw);
  if (!source) return { reason: "the exported value is not a stored state" };
  const target = current === null ? null : parsePersisted(current);
  if (current !== null && !target) {
    return { reason: "this app's own value is unreadable; left as it is" };
  }
  const mismatch = versionMismatch(source, target, buildVersion);
  if (mismatch) return { reason: mismatch };
  let state: JsonObject;
  let workspaces = 0;
  if (key === LAYOUT_KEY) {
    const merged = mergeLayouts(source.state, target?.state ?? null, context);
    state = merged.state;
    workspaces = merged.workspaces;
    const layouts = isObject(state.layoutByWorkspace) ? state.layoutByWorkspace : {};
    const invalid = Object.entries(layouts).find(
      ([, layout]) => !LayoutSchema.safeParse(layout).success,
    );
    if (invalid) return { reason: `the merged layout of ${invalid[0]} is not valid` };
  } else {
    state = mergeDrafts(source.state, target?.state ?? null, context);
  }
  const value = JSON.stringify({ state, version: buildVersion });
  if (current !== null && JSON.stringify(JSON.parse(current)) === value) {
    return { value: null, workspaces: 0 };
  }
  return { value, workspaces };
}

/**
 * What importing `exported` into a profile whose carried keys currently hold `destination` would
 * write. Pure: the caller reads the destination's values, backs up `previous`, writes `writes`,
 * and reports the rest.
 */
export function planClientStateImport(input: {
  exported: ClientStateExport;
  map: ClientStateMap;
  ownChannel: ClientStateChannel;
  /** This app's version (`app.getVersion()`). */
  ownBuild: string;
  destination: Record<string, string | null>;
}): ClientStateImportPlan {
  const { exported, map, destination } = input;
  if (exported.channel === input.ownChannel || map.to.channel !== input.ownChannel) {
    throw new ClientStateImportError(
      "wrong_channel",
      `This is the ${input.ownChannel} app; it imports the other channel's state into its own`,
    );
  }
  if (exported.channel !== map.from.channel) {
    throw new ClientStateImportError(
      "invalid_map",
      `The export is from ${exported.channel} but the map moves from ${map.from.channel}`,
    );
  }
  const plan: ClientStateImportPlan = {
    writes: {},
    previous: {},
    applied: [],
    skipped: [],
    workspaces: 0,
    dropped: { draftAttachments: 0, browserTabs: 0 },
  };
  const present = CARRIED_CLIENT_STATE_KEYS.filter((key) => exported.entries[key] !== undefined);
  if (isNewerBuild(exported.exportedBy, input.ownBuild)) {
    for (const key of present) {
      plan.skipped.push({
        key,
        reason: `exported by ${exported.exportedBy}, a later release than this ${input.ownBuild}`,
      });
    }
    return plan;
  }
  const draftsValue = destination[DRAFTS_KEY];
  const destinationDrafts = draftsValue ? parsePersisted(draftsValue) : null;
  const context: Context = {
    map,
    paths: new PathRewriter(map.paths),
    movedWorkspaces: new Set(map.workspaceIds),
    movedAgents: new Set(map.agentIds),
    destinationDrafts: isObject(destinationDrafts?.state.drafts)
      ? destinationDrafts.state.drafts
      : {},
    carriedDraftIds: new Set(),
    dropped: plan.dropped,
  };
  // Layouts first: the drafts of the draft tabs they carry move with them.
  for (const key of present) {
    const droppedBefore = { ...plan.dropped };
    const outcome = planStore(
      key,
      exported.entries[key] as string,
      destination[key] ?? null,
      context,
    );
    if ("reason" in outcome || outcome.value === null) {
      // Nothing of this store is written, so nothing of it was left out either.
      Object.assign(plan.dropped, droppedBefore);
      if ("reason" in outcome) plan.skipped.push({ key, reason: outcome.reason });
      continue;
    }
    plan.workspaces += outcome.workspaces;
    plan.writes[key] = outcome.value;
    plan.previous[key] = destination[key] ?? null;
    plan.applied.push(key);
  }
  return plan;
}

/**
 * The backup value to store before writing: the earlier backup of this migration with any key it
 * lacks added, so a second run that applies a store the first one skipped still records the
 * value it replaces. Null when the existing backup already covers every written key.
 */
export function nextClientStateBackup(
  existing: string | null,
  previous: Record<string, string | null>,
  now: string,
): string | null {
  let backup: { createdAt: string; entries: Record<string, string | null> } | null = null;
  if (existing !== null) {
    try {
      const parsed = JSON.parse(existing) as { createdAt?: unknown; entries?: unknown };
      if (
        typeof parsed.createdAt === "string" &&
        parsed.entries &&
        typeof parsed.entries === "object"
      ) {
        backup = {
          createdAt: parsed.createdAt,
          entries: parsed.entries as Record<string, string | null>,
        };
      }
    } catch {
      backup = null;
    }
  }
  const next = backup ?? { createdAt: now, entries: {} };
  let changed = backup === null;
  for (const [key, value] of Object.entries(previous)) {
    if (key in next.entries) continue;
    next.entries[key] = value;
    changed = true;
  }
  return changed ? JSON.stringify(next) : null;
}
