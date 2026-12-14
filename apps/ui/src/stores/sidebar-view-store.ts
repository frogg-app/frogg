import AsyncStorage from "@/storage/brand-storage";
import { create } from "zustand";
import { persist, type StateStorage } from "zustand/middleware";
import { z } from "zod";
import { workspaceLabelKey } from "@frogg/protocol/workspace-labels";
import { createValidatedPersistStorage } from "@/storage/validated-persist-storage";

export type SidebarGroupMode = "project" | "status";

/**
 * How rows (and project groups, where the grouping has no fixed order of its own) are ordered.
 *
 * `manual` is the drag order kept in `sidebar-order-store`; every other mode derives the order
 * from workspace data. See `components/sidebar/sidebar-sort.ts`.
 */
export type SidebarSortMode = "recent" | "created" | "name" | "status" | "manual";
export const SIDEBAR_SORT_MODES: readonly SidebarSortMode[] = [
  "recent",
  "created",
  "name",
  "status",
  "manual",
];
export const DEFAULT_SIDEBAR_SORT_MODE: SidebarSortMode = "recent";

/** Which subagents a parent lists: none, only those still working, or finished ones too. */
export const SIDEBAR_SUBAGENTS_DISPLAYS = ["none", "active", "all"] as const;
export type SidebarSubagentsDisplay = (typeof SIDEBAR_SUBAGENTS_DISPLAYS)[number];
export const DEFAULT_SIDEBAR_SUBAGENTS_DISPLAY: SidebarSubagentsDisplay = "active";

const SIDEBAR_VIEW_STORAGE_KEY = "sidebar-view";
const LEGACY_SIDEBAR_GROUP_MODE_STORAGE_KEY = "sidebar-group-mode";
const SIDEBAR_VIEW_STORE_VERSION = 9;

/**
 * The key standing for "this workspace carries no labels at all".
 *
 * `normalizeWorkspaceLabelName` trims, so no real label can ever normalize to the empty string
 * and nothing in `labels` can collide with it. That is the whole reason the empty string is the
 * choice: a sentinel like `"__unlabelled__"` would be a name a person is free to type.
 */
export const SIDEBAR_UNLABELLED_LABEL_KEY = "";

/**
 * What the sidebar's Labels page currently says.
 *
 * The labels pinned to, keyed by `workspaceLabelKey`, exactly as `hostFilters` holds server ids:
 * empty means "every label", non-empty includes workspaces carrying any selected label.
 */
export interface SidebarLabelFilter {
  labels: string[];
}

export function hasActiveSidebarLabelFilter(filter: SidebarLabelFilter): boolean {
  return filter.labels.length > 0;
}

/**
 * Include/exclude toggle over an allowlist, shared by the host and project filters.
 *
 * Both filters answer the same question — "is this one of the things I pinned the sidebar to" —
 * so they share the operation. The label filter does not: its keys go through
 * `workspaceLabelKey` first, which is a different identity.
 */
function toggleFilterEntry(list: readonly string[], key: string): string[] {
  return list.includes(key) ? list.filter((entry) => entry !== key) : [...list, key];
}

interface SidebarViewStoreState {
  groupMode: SidebarGroupMode;
  // Empty means "all hosts". A non-empty list pins the sidebar to those hosts.
  hostFilters: string[];
  /**
   * Empty means "all projects". A non-empty list is an allowlist over
   * `SidebarProjectEntry.viewKey` — the same key the project sections are built from.
   *
   * There is deliberately no `reconcileProjectFilters` counterpart to `reconcileHostFilters`.
   * The project list is narrowed by the host filter and is empty before any host connects, so
   * reconciling against it would silently destroy the filter on every cold start and every
   * host-filter change. Stale keys are resolved away at read time instead — see
   * `resolveActiveProjectFilters`.
   */
  projectFilters: string[];
  labelFilter: SidebarLabelFilter;
  sortMode: SidebarSortMode;
  /** Flips the primary sort key only; tiebreaks stay ascending so the order stays stable. */
  sortReversed: boolean;
  /** "active" by default: a parent lists only the subagents still working or waiting on you. */
  subagentsDisplay: SidebarSubagentsDisplay;
  setGroupMode: (mode: SidebarGroupMode) => void;
  setSortMode: (mode: SidebarSortMode) => void;
  toggleSortReversed: () => void;
  setSubagentsDisplay: (display: SidebarSubagentsDisplay) => void;
  toggleHostFilter: (serverId: string) => void;
  clearHostFilters: () => void;
  toggleProjectFilter: (viewKey: string) => void;
  clearProjectFilters: () => void;
  toggleLabelFilter: (name: string) => void;
  clearLabelFilter: () => void;
  reconcileLabelFilter: (labels: readonly string[]) => void;
  reconcileHostFilters: (serverIds: readonly string[]) => void;
}

interface SidebarViewPersistedState {
  groupMode: SidebarGroupMode;
  hostFilters: string[];
  projectFilters: string[];
  labelFilter: SidebarLabelFilter;
  sortMode: SidebarSortMode;
  sortReversed: boolean;
  subagentsDisplay: SidebarSubagentsDisplay;
}

const PersistedSidebarSortModeSchema = z.enum(["recent", "created", "name", "status", "manual"]);
const PersistedSidebarGroupModeSchema = z.enum(["project", "status", "label"]);
const SidebarLabelFilterSchema = z.object({
  labels: z.array(z.string()),
});
const SidebarViewPersistedStateSchema = z.strictObject({
  groupMode: PersistedSidebarGroupModeSchema.optional(),
  hostFilters: z.array(z.string()).optional(),
  hostFilter: z.string().nullable().optional(),
  projectFilters: z.array(z.string()).optional(),
  groupModeByServerId: z.record(z.string(), PersistedSidebarGroupModeSchema).optional(),
  labelFilter: SidebarLabelFilterSchema.optional(),
  sortMode: PersistedSidebarSortModeSchema.optional(),
  sortReversed: z.boolean().optional(),
  subagentsDisplay: z.enum(SIDEBAR_SUBAGENTS_DISPLAYS).optional(),
  // COMPAT(sidebarSubagentsDisplay): written by v1.6.10-beta.7, before the three-way choice;
  // read once into `subagentsDisplay`. Remove after 2027-02-28.
  showFinishedSubagents: z.boolean().optional(),
  // Written by builds that briefly inferred a sort for upgraded state; read and ignored.
  sortMigrationPending: z.boolean().optional(),
});

type SidebarViewStorageState = z.infer<typeof SidebarViewPersistedStateSchema>;

function readLegacyGroupMode(persistedState: SidebarViewStorageState): SidebarGroupMode | null {
  const groupModeByServerId = persistedState.groupModeByServerId;
  if (!groupModeByServerId) {
    return null;
  }

  const modes = Object.values(groupModeByServerId);
  if (modes.length === 0) return null;
  return modes.includes("status") ? "status" : "project";
}

// Reads the host filter from any persisted shape: the current `hostFilters` array, or the
// pre-v2 single `hostFilter` string (null/absent meant "all hosts").
function readHostFilters(persistedState: SidebarViewStorageState): string[] {
  const hostFilters = persistedState.hostFilters;
  if (hostFilters) {
    return hostFilters;
  }
  // COMPAT(sidebarHostFilters): added in v0.1.102, remove after 2026-12-30 once pre-v2 persisted
  // sidebar state (a single `hostFilter` string) has aged out.
  const legacyHostFilter = persistedState.hostFilter;
  return legacyHostFilter ? [legacyHostFilter] : [];
}

export function migrateSidebarViewState(persistedState: unknown): SidebarViewPersistedState {
  const result = SidebarViewPersistedStateSchema.safeParse(persistedState);
  if (!result.success) {
    return {
      groupMode: "project",
      hostFilters: [],
      projectFilters: [],
      labelFilter: emptyLabelFilter(),
      ...defaultSort(),
      subagentsDisplay: DEFAULT_SIDEBAR_SUBAGENTS_DISPLAY,
    };
  }
  const state = result.data;

  const legacyGroupMode = readLegacyGroupMode(state);
  if (legacyGroupMode) {
    return {
      groupMode: legacyGroupMode,
      hostFilters: [],
      projectFilters: [],
      labelFilter: emptyLabelFilter(),
      ...defaultSort(),
      subagentsDisplay: DEFAULT_SIDEBAR_SUBAGENTS_DISPLAY,
    };
  }

  return {
    groupMode: state.groupMode === "status" ? "status" : "project",
    hostFilters: readHostFilters(state),
    projectFilters: state.projectFilters ?? [],
    labelFilter: state.labelFilter
      ? normalizeSidebarLabelFilter(state.labelFilter)
      : emptyLabelFilter(),
    // State saved before sorting existed has no sortMode and starts on the default.
    sortMode: state.sortMode ?? DEFAULT_SIDEBAR_SORT_MODE,
    sortReversed: state.sortReversed ?? false,
    subagentsDisplay: readSubagentsDisplay(state),
  };
}

function readSubagentsDisplay(persistedState: SidebarViewStorageState): SidebarSubagentsDisplay {
  if (persistedState.subagentsDisplay) return persistedState.subagentsDisplay;
  if (persistedState.showFinishedSubagents === undefined) return DEFAULT_SIDEBAR_SUBAGENTS_DISPLAY;
  return persistedState.showFinishedSubagents ? "all" : "active";
}

type PersistedSort = Pick<SidebarViewPersistedState, "sortMode" | "sortReversed">;

function defaultSort(): PersistedSort {
  return {
    sortMode: DEFAULT_SIDEBAR_SORT_MODE,
    sortReversed: false,
  };
}

/**
 * Re-keys a persisted filter through `workspaceLabelKey`, so the invariant on `labels` holds for
 * state that was written by an older build of this page rather than by the current one.
 */
function normalizeSidebarLabelFilter(filter: SidebarLabelFilter): SidebarLabelFilter {
  const labels = new Set(filter.labels.map(workspaceLabelKey));
  return { labels: [...labels] };
}

export function createSidebarViewStorage(
  backingStorage: StateStorage = AsyncStorage,
): StateStorage {
  return {
    getItem: async (name) => {
      const value = await backingStorage.getItem(name);
      if (value !== null || name !== SIDEBAR_VIEW_STORAGE_KEY) {
        return value;
      }
      return backingStorage.getItem(LEGACY_SIDEBAR_GROUP_MODE_STORAGE_KEY);
    },
    setItem: (name, value) => backingStorage.setItem(name, value),
    removeItem: (name) => backingStorage.removeItem(name),
  };
}

export const useSidebarViewStore = create<SidebarViewStoreState>()(
  persist(
    (set) => ({
      groupMode: "project",
      hostFilters: [],
      projectFilters: [],
      labelFilter: emptyLabelFilter(),
      ...defaultSort(),
      subagentsDisplay: DEFAULT_SIDEBAR_SUBAGENTS_DISPLAY,
      setGroupMode: (mode) => set({ groupMode: mode }),
      setSortMode: (mode) => set({ sortMode: mode }),
      toggleSortReversed: () => set((state) => ({ sortReversed: !state.sortReversed })),
      setSubagentsDisplay: (display) => set({ subagentsDisplay: display }),
      toggleHostFilter: (serverId) =>
        set((state) => ({
          hostFilters: toggleFilterEntry(state.hostFilters, serverId),
        })),
      clearHostFilters: () => set({ hostFilters: [] }),
      toggleProjectFilter: (viewKey) =>
        set((state) => ({
          projectFilters: toggleFilterEntry(state.projectFilters, viewKey),
        })),
      clearProjectFilters: () => set({ projectFilters: [] }),
      toggleLabelFilter: (name) =>
        set((state) => {
          const key = workspaceLabelKey(name);
          const labels = state.labelFilter.labels.includes(key)
            ? state.labelFilter.labels.filter((label) => label !== key)
            : [...state.labelFilter.labels, key];
          return { labelFilter: { ...state.labelFilter, labels } };
        }),
      clearLabelFilter: () => set({ labelFilter: emptyLabelFilter() }),
      reconcileLabelFilter: (labels) =>
        set((state) => {
          const available = new Set(labels.map(workspaceLabelKey));
          const next = state.labelFilter.labels.filter(
            (label) => label === SIDEBAR_UNLABELLED_LABEL_KEY || available.has(label),
          );
          if (next.length === state.labelFilter.labels.length) return state;
          return { labelFilter: { labels: next } };
        }),
      reconcileHostFilters: (serverIds) =>
        set((state) => {
          if (state.hostFilters.length === 0) {
            return state;
          }
          const allowed = new Set(serverIds);
          const next = state.hostFilters.filter((id) => allowed.has(id));
          if (next.length === state.hostFilters.length) {
            return state;
          }
          return { hostFilters: next };
        }),
    }),
    {
      name: SIDEBAR_VIEW_STORAGE_KEY,
      version: SIDEBAR_VIEW_STORE_VERSION,
      storage: createValidatedPersistStorage(
        createSidebarViewStorage(),
        SidebarViewPersistedStateSchema,
      ),
      partialize: (state) => ({
        groupMode: state.groupMode,
        hostFilters: state.hostFilters,
        projectFilters: state.projectFilters,
        labelFilter: state.labelFilter,
        sortMode: state.sortMode,
        sortReversed: state.sortReversed,
        subagentsDisplay: state.subagentsDisplay,
      }),
      migrate: migrateSidebarViewState,
    },
  ),
);

function emptyLabelFilter(): SidebarLabelFilter {
  return { labels: [] };
}
