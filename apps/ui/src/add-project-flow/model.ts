import { brand } from "@frogg/branding";
export interface AddProjectHost {
  serverId: string;
  label: string;
  canAddProject: boolean;
  canImportProject?: boolean;
  canBrowse: boolean;
  canCloneGithubRepositories: boolean;
  canSearchGithubRepositories: boolean;
  /** The host can create a plain folder from the directory browser. */
  canCreateFolder: boolean;
}

export interface GithubRepositoryChoice {
  id: string;
  nameWithOwner: string;
  cloneUrl: string;
  cloneProtocol?: "https" | "ssh";
  description: string | null;
  updatedAt: string | null;
}

interface PageState {
  activeIndex: number;
  error: string | null;
}

interface SearchPageState extends PageState {
  query: string;
}

/** What the shared directory browser's primary action does with the chosen directory. */
export type DirectoryBrowserPurpose =
  | { kind: "open" }
  | { kind: "clone"; repository: GithubRepositoryChoice };

export type AddProjectPage =
  | ({ kind: "host" } & SearchPageState)
  | ({ kind: "method"; hostId: string; isSubmitting: boolean } & PageState)
  | ({
      kind: "directory-browser";
      hostId: string;
      directory: string;
      purpose: DirectoryBrowserPurpose;
      /** Name typed into the inline New folder row; null when the row is closed. */
      newFolderName: string | null;
      isSubmitting: boolean;
    } & SearchPageState)
  | ({ kind: "github-search"; hostId: string } & SearchPageState);

export interface AddProjectFlowState {
  hosts: AddProjectHost[];
  pages: AddProjectPage[];
}

export interface OpenAddProjectFlowInput {
  hosts: AddProjectHost[];
  preferredHostId?: string;
}

type SearchPageKind = Extract<AddProjectPage, { query: string }>["kind"];

function searchPage<TKind extends SearchPageKind>(kind: TKind) {
  return { kind, query: "", activeIndex: 0, error: null } as const;
}

function methodPage(hostId: string): AddProjectPage {
  return {
    kind: "method",
    hostId,
    activeIndex: 0,
    error: null,
    isSubmitting: false,
  };
}

export function openAddProjectFlow(input: OpenAddProjectFlowInput): AddProjectFlowState {
  const preferredHost = input.preferredHostId
    ? input.hosts.find((host) => host.serverId === input.preferredHostId)
    : null;
  const onlyHost = input.hosts.length === 1 ? input.hosts[0] : null;
  const initialHost = preferredHost ?? onlyHost;

  return {
    hosts: input.hosts,
    pages: initialHost ? [methodPage(initialHost.serverId)] : [searchPage("host")],
  };
}

export function applyAvailableAddProjectHosts(
  state: AddProjectFlowState,
  hosts: AddProjectHost[],
  preferredHostId?: string,
): AddProjectFlowState {
  const current = currentAddProjectPage(state);
  if (state.pages.length !== 1 || current.kind !== "host") {
    return { ...state, hosts };
  }
  const preferredHost = preferredHostId
    ? hosts.find((host) => host.serverId === preferredHostId)
    : null;
  const onlyHost = hosts.length === 1 ? hosts[0] : null;
  const initialHost = preferredHost ?? onlyHost;
  return {
    ...state,
    hosts,
    pages: initialHost ? [methodPage(initialHost.serverId)] : state.pages,
  };
}

export function currentAddProjectPage(state: AddProjectFlowState): AddProjectPage {
  const page = state.pages[state.pages.length - 1];
  if (!page) {
    throw new Error("Add Project flow must always contain a page");
  }
  return page;
}

export function updateCurrentAddProjectPage(
  state: AddProjectFlowState,
  update: (page: AddProjectPage) => AddProjectPage,
): AddProjectFlowState {
  const index = state.pages.length - 1;
  return {
    ...state,
    pages: state.pages.map((page, pageIndex) => (pageIndex === index ? update(page) : page)),
  };
}

export function pushAddProjectPage(
  state: AddProjectFlowState,
  page: AddProjectPage,
): AddProjectFlowState {
  return { ...state, pages: [...state.pages, page] };
}

export function backAddProjectPage(state: AddProjectFlowState): AddProjectFlowState | null {
  if (state.pages.length === 1) {
    return null;
  }
  return { ...state, pages: state.pages.slice(0, -1) };
}

export function chooseAddProjectHost(
  state: AddProjectFlowState,
  hostId: string,
): AddProjectFlowState {
  return pushAddProjectPage(state, methodPage(hostId));
}

/**
 * Where browsing starts. Brands that provision their hosts (a WSL sandbox with
 * every checkout under one root) name that directory; everything else gets the
 * daemon's home directory, which it expands from `~`.
 */
export function brandProjectDirectory(): string {
  return brand.projects.defaultDirectory;
}

export const HOME_DIRECTORY = "~";

/**
 * A brand directory is a starting point, not a requirement: a host that has no
 * `/srv/projects` should land the user in their home directory rather than on
 * an error row. Only the untouched default falls back — once the user has
 * navigated somewhere, a failed listing is theirs to see and retry.
 */
export function shouldFallBackToHomeDirectory(input: {
  listingFailed: boolean;
  browsedDirectory: string | null;
  brandDirectory: string;
}): boolean {
  if (!input.listingFailed) return false;
  if (input.brandDirectory === HOME_DIRECTORY) return false;
  return input.browsedDirectory === input.brandDirectory;
}

/**
 * Opens the shared directory browser. Local directories and clone destinations
 * both pick a directory here; `startDirectory` lets a clone resume where the
 * last one went.
 */
export function openDirectoryBrowserPage(
  state: AddProjectFlowState,
  hostId: string,
  purpose: DirectoryBrowserPurpose = { kind: "open" },
  startDirectory: string = brandProjectDirectory(),
): AddProjectFlowState {
  return pushAddProjectPage(state, {
    ...searchPage("directory-browser"),
    // No row is highlighted until the user moves or filters, so Enter uses
    // the directory being shown.
    activeIndex: -1,
    directory: startDirectory,
    hostId,
    purpose,
    newFolderName: null,
    isSubmitting: false,
  });
}

export function openGithubSearchPage(
  state: AddProjectFlowState,
  hostId: string,
): AddProjectFlowState {
  return pushAddProjectPage(state, { ...searchPage("github-search"), hostId });
}

export function setAddProjectPageInput(
  state: AddProjectFlowState,
  value: string,
): AddProjectFlowState {
  return updateCurrentAddProjectPage(state, (current) => {
    if (current.kind === "method") return current;
    if (current.kind === "directory-browser") {
      return { ...current, query: value, activeIndex: -1, error: null };
    }
    return { ...current, query: value, activeIndex: 0, error: null };
  });
}

/** Moves the browser to `path`, clearing the filter, highlight and any open New folder row. */
export function browseAddProjectDirectory(
  state: AddProjectFlowState,
  path: string,
): AddProjectFlowState {
  return updateCurrentAddProjectPage(state, (current) =>
    current.kind === "directory-browser"
      ? {
          ...current,
          directory: path,
          query: "",
          activeIndex: -1,
          error: null,
          newFolderName: null,
        }
      : current,
  );
}

/** Opens (`""`), edits, or closes (`null`) the browser's inline New folder row. */
export function setNewFolderName(
  state: AddProjectFlowState,
  name: string | null,
): AddProjectFlowState {
  return updateCurrentAddProjectPage(state, (current) =>
    current.kind === "directory-browser"
      ? { ...current, newFolderName: name, error: null }
      : current,
  );
}

export function setAddProjectActiveIndex(
  state: AddProjectFlowState,
  activeIndex: number,
): AddProjectFlowState {
  return updateCurrentAddProjectPage(state, (current) => ({
    ...current,
    activeIndex,
  }));
}

export function moveAddProjectActiveIndex(
  activeIndex: number,
  optionCount: number,
  direction: "next" | "previous",
): number {
  if (optionCount === 0) return 0;
  const delta = direction === "next" ? 1 : -1;
  const next = activeIndex + delta;
  if (next < 0) return optionCount - 1;
  if (next >= optionCount) return 0;
  return next;
}

export function moveAddProjectSelection(
  activeIndex: number,
  selectable: readonly boolean[],
  direction: "next" | "previous",
): number {
  if (!selectable.some(Boolean)) return 0;
  let next = activeIndex;
  for (let count = 0; count < selectable.length; count += 1) {
    next = moveAddProjectActiveIndex(next, selectable.length, direction);
    if (selectable[next]) return next;
  }
  return activeIndex;
}
