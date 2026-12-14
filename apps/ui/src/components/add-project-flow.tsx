import { ProjectImportDialog } from "@/project-import/dialog";
import {
  browsedDirectoryPath,
  buildDirectoryBrowserRows,
  buildDirectoryPlaces,
  type DirectoryBrowserRow,
} from "@/add-project-flow/directory-browser";
import { DirectoryBrowserView } from "@/components/directory-browser-view";
import { i18n } from "@/localisation/i18next";
import { router } from "expo-router";
import { createPortal } from "react-dom";
import {
  ArrowLeft,
  Folder,
  FolderOpen,
  FolderPlus,
  Github,
  Plus,
  Server,
} from "lucide-react-native";
import {
  createElement,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ComponentType,
} from "react";
import {
  Modal,
  Pressable,
  ScrollView,
  Text,
  View,
  useWindowDimensions,
  type PressableStateCallbackType,
} from "react-native";
import {
  EditingTextInput as TextInput,
  type EditingTextInputHandle,
} from "@/components/ui/text-input";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import {
  applyAvailableAddProjectHosts,
  backAddProjectPage,
  browseAddProjectDirectory,
  chooseAddProjectHost,
  currentAddProjectPage,
  moveAddProjectSelection,
  openAddProjectFlow,
  brandProjectDirectory,
  HOME_DIRECTORY,
  openDirectoryBrowserPage,
  openGithubSearchPage,
  setAddProjectActiveIndex,
  setAddProjectPageInput,
  setNewFolderName,
  shouldFallBackToHomeDirectory,
  updateCurrentAddProjectPage,
  type AddProjectFlowState,
  type AddProjectHost,
  type AddProjectPage,
  type GithubRepositoryChoice,
} from "@/add-project-flow/model";
import {
  buildAddProjectMethods,
  addProjectMethodEmptyText,
  buildManualGithubRepositoryChoices,
  filterAddProjectHosts,
  invalidFolderNameReason,
  joinDirectoryPath,
  parentDirectory,
  pathBaseName,
  type AddProjectMethodId,
} from "@/add-project-flow/options";
import { Button } from "@/components/ui/button";
import { Shortcut } from "@/components/ui/shortcut";
import { useKeyboardShortcutsAvailable } from "@/keyboard/availability";
import { getIsElectronRuntime } from "@/constants/layout";
import { isNative, isWeb } from "@/constants/platform";
import { pickDirectory } from "@/desktop/pick-directory";
import { useAppSettings } from "@/hooks/use-settings";
import { useToast } from "@/contexts/toast-context";
import { useFetchQuery } from "@/data/query";
import { getOpenProjectFailureReason } from "@/hooks/open-project";
import { useIsLocalDaemon, useLocalDaemonServerId } from "@/hooks/use-is-local-daemon";
import { useCloneGithubProject, useOpenProject } from "@/hooks/use-open-project";
import {
  getOverlayRoot,
  OverlayLayerProvider,
  useGlobalWebOverlayLayer,
  useWebOverlayRegistration,
} from "@/lib/overlay-root";
import {
  useHosts,
  useHostRuntimeClient,
  useHostRuntimeConnectionStatuses,
} from "@/runtime/host-runtime";
import { useHostFeatureMap } from "@/runtime/host-features";
import { useRecommendedProjectPaths } from "@/stores/session-store-hooks";
import type { AddProjectFlowRequest } from "@/stores/add-project-flow-store";
import type { Theme } from "@/styles/theme";
import { shortenPath } from "@/utils/shorten-path";
import { buildSettingsAddHostRoute } from "@/utils/host-routes";

interface AddProjectFlowProps {
  request: AddProjectFlowRequest;
  onClose: () => void;
}

interface FlowRowOption {
  id: string;
  title: string;
  subtitle: string | null;
  icon: ComponentType<{ size?: number; color?: string }>;
  disabled?: boolean;
  testID: string;
  select: () => void;
}

type DirectoryBrowserPage = Extract<AddProjectPage, { kind: "directory-browser" }>;

interface FlowIconProps {
  icon: ComponentType<{ size?: number; color?: string }>;
  size?: number;
  color?: string;
}

function FlowIcon({ icon: Icon, size, color }: FlowIconProps) {
  return <Icon size={size} color={color} />;
}

const MutedFlowIcon = withUnistyles(FlowIcon, (theme) => ({
  color: theme.colors.foregroundMuted,
}));
const ThemedArrowLeft = withUnistyles(ArrowLeft);
const ThemedTextInput = withUnistyles(TextInput, (theme) => ({
  placeholderTextColor: theme.colors.foregroundMuted,
}));

const foregroundColorMapping = (theme: Theme) => ({
  color: theme.colors.foreground,
});
const foregroundMutedColorMapping = (theme: Theme) => ({
  color: theme.colors.foregroundMuted,
});

const lastCloneParentByHost = new Map<string, string>();
const NAVIGATION_HINT_KEYS = ["Up", "Down"];
const SELECT_HINT_KEYS = ["Enter"];
const USE_DIRECTORY_HINT_KEYS = ["mod", "Enter"];
const ESCAPE_HINT_KEYS = ["Esc"];

function FlowBackButton({ onPress }: { onPress: () => void }) {
  return (
    <Pressable
      onPress={onPress}
      hitSlop={8}
      style={styles.backButton}
      accessibilityRole="button"
      accessibilityLabel="Back"
      testID="add-project-flow-back"
    >
      {({ hovered, pressed }) => (
        <ThemedArrowLeft
          size={18}
          uniProps={hovered || pressed ? foregroundColorMapping : foregroundMutedColorMapping}
        />
      )}
    </Pressable>
  );
}

function methodIcon(method: AddProjectMethodId): FlowRowOption["icon"] {
  if (method === "github") return Github;
  if (method === "browse") return FolderOpen;
  if (method === "import") return FolderPlus;
  return Folder;
}

function progressText(page: AddProjectPage): string {
  if (page.kind === "directory-browser" && page.purpose.kind === "clone") {
    return "Cloning project...";
  }
  return "Adding project...";
}

function emptyText(page: AddProjectPage, host: AddProjectHost | null): string {
  if (page.kind === "host") return "No connected hosts";
  if (page.kind === "directory-browser") return i18n.t("directoryBrowser.empty");
  if (page.kind === "github-search") return "Enter a GitHub URL or owner/repo";
  if (page.kind === "method") return addProjectMethodEmptyText(host);
  return "No matching options";
}

interface QueryErrorInput {
  githubFailed: boolean;
  githubAvailable: boolean | null;
  githubError: string | null;
}

function queryErrorText(input: QueryErrorInput): string | null {
  if (input.githubFailed) return "Unable to search GitHub repositories";
  if (input.githubError) return input.githubError;
  if (input.githubAvailable === false) return "GitHub search is unavailable";
  return null;
}

function pageHostId(page: AddProjectPage): string | null {
  return page.kind === "host" ? null : page.hostId;
}

function pageTitle(page: AddProjectPage): string {
  switch (page.kind) {
    case "host":
      return "Choose host";
    case "method":
      return "Add project";
    case "directory-browser":
      return page.purpose.kind === "clone"
        ? page.purpose.repository.nameWithOwner
        : i18n.t("addProject.methods.localDirectory.label");
    case "github-search":
      return i18n.t("addProject.methods.clone.label");
  }
}

type AddProjectInputPage = Exclude<AddProjectPage, { kind: "method" }>;

function pagePlaceholder(page: AddProjectInputPage): string {
  switch (page.kind) {
    case "host":
      return "Search hosts...";
    case "directory-browser":
      return i18n.t("directoryBrowser.placeholder");
    case "github-search":
      return "Search or enter a GitHub repository...";
  }
}

function FlowRow({ option, active }: { option: FlowRowOption; active: boolean }) {
  const accessibilityState = useMemo(
    () => ({ disabled: option.disabled === true, selected: active }),
    [active, option.disabled],
  );
  const rowStyle = useCallback(
    ({ hovered = false, pressed }: PressableStateCallbackType & { hovered?: boolean }) => [
      styles.row,
      (active || hovered || pressed) && styles.rowActive,
      option.disabled && styles.disabled,
    ],
    [active, option.disabled],
  );
  return (
    <Pressable
      accessibilityRole="button"
      accessibilityState={accessibilityState}
      disabled={option.disabled}
      onPress={option.select}
      style={rowStyle}
      testID={option.testID}
    >
      <View style={styles.iconSlot}>
        <MutedFlowIcon icon={option.icon} size={16} />
      </View>
      <View style={styles.rowText}>
        <Text style={styles.rowTitle} numberOfLines={1}>
          {option.title}
        </Text>
        {option.subtitle ? (
          <Text style={styles.rowSubtitle} numberOfLines={1}>
            {option.subtitle}
          </Text>
        ) : null}
      </View>
    </Pressable>
  );
}

function FlowHint({ keys, action }: { keys: string[]; action: string }) {
  const shortcutsAvailable = useKeyboardShortcutsAvailable();
  if (!shortcutsAvailable) return null;

  return (
    <View style={styles.footerHint}>
      <Shortcut keys={keys} textStyle={styles.footerKeyText} />
      <Text style={styles.footerAction}>{action}</Text>
    </View>
  );
}

function setPageStatus(
  state: AddProjectFlowState,
  kind: AddProjectPage["kind"],
  input: { isSubmitting?: boolean; error?: string | null },
): AddProjectFlowState {
  return updateCurrentAddProjectPage(state, (page) =>
    page.kind === kind ? { ...page, ...input } : page,
  );
}

// The product flow is intentionally one cohesive page-stack state machine.
// eslint-disable-next-line complexity
export function AddProjectFlow({ request, onClose }: AddProjectFlowProps) {
  const [importVisible, setImportVisible] = useState(false);
  const closeImport = useCallback(() => setImportVisible(false), []);
  const hosts = useHosts();
  const hostIds = useMemo(() => hosts.map((host) => host.serverId), [hosts]);
  const connectionStatuses = useHostRuntimeConnectionStatuses(hostIds);
  const projectAddByHost = useHostFeatureMap(hostIds, "projectAdd");
  const projectImportByHost = useHostFeatureMap(hostIds, "projectImport");
  // COMPAT(stableProjectIdentity): added in v0.1.109, remove gate after 2027-01-15.
  const stableProjectIdentityByHost = useHostFeatureMap(hostIds, "stableProjectIdentity");
  // COMPAT(projectGithubClone): added in v0.1.108, remove gate after 2027-01-15.
  const githubCloneByHost = useHostFeatureMap(hostIds, "projectGithubClone");
  // COMPAT(workspaceGithubRepositorySearch): added in v0.1.108, remove gate after 2027-01-15.
  const githubSearchByHost = useHostFeatureMap(hostIds, "workspaceGithubRepositorySearch");
  // COMPAT(projectCreateFolder): added in v1.6.10, remove gate after 2027-06-07.
  const createFolderByHost = useHostFeatureMap(hostIds, "projectCreateFolder");
  const localServerId = useLocalDaemonServerId();
  const availableHosts = useMemo<AddProjectHost[]>(
    () =>
      hosts.flatMap((host) => {
        if (connectionStatuses.get(host.serverId) !== "online") return [];
        const canAddProject =
          projectAddByHost.get(host.serverId) === true &&
          stableProjectIdentityByHost.get(host.serverId) === true;
        return [
          {
            serverId: host.serverId,
            label: host.label,
            canAddProject,
            canImportProject: projectImportByHost.get(host.serverId) === true,
            canBrowse: canAddProject && getIsElectronRuntime() && localServerId === host.serverId,
            canCloneGithubRepositories: githubCloneByHost.get(host.serverId) === true,
            canSearchGithubRepositories: githubSearchByHost.get(host.serverId) === true,
            canCreateFolder: createFolderByHost.get(host.serverId) === true,
          },
        ];
      }),
    [
      connectionStatuses,
      createFolderByHost,
      githubCloneByHost,
      githubSearchByHost,
      hosts,
      localServerId,
      projectAddByHost,
      projectImportByHost,
      stableProjectIdentityByHost,
    ],
  );
  const [state, setState] = useState(() =>
    openAddProjectFlow({
      hosts: availableHosts,
      ...(request.preferredHostId ? { preferredHostId: request.preferredHostId } : {}),
    }),
  );
  const page = currentAddProjectPage(state);
  const hostId = pageHostId(page);
  const host = hostId ? state.hosts.find((candidate) => candidate.serverId === hostId) : null;
  const client = useHostRuntimeClient(hostId ?? "");
  const isLocalDaemon = useIsLocalDaemon(hostId ?? "");
  const showHiddenFolders = useAppSettings().settings.showHiddenFolders;
  const projectPaths = useRecommendedProjectPaths(hostId);
  const { width: windowWidth } = useWindowDimensions();
  const [editingPath, setEditingPath] = useState(false);
  const openProject = useOpenProject(hostId);
  const cloneGithubProject = useCloneGithubProject(hostId);
  const inputRef = useRef<EditingTextInputHandle>(null);
  const submissionInFlightRef = useRef(false);
  const browseInFlightRef = useRef(false);
  const query = page.kind === "method" ? "" : page.query;
  const pageInputValueRef = useRef(query);
  pageInputValueRef.current = query;
  const [debouncedQuery, setDebouncedQuery] = useState(query);
  const browserPage = page.kind === "directory-browser" ? page : null;

  useEffect(() => {
    setState((current) =>
      applyAvailableAddProjectHosts(current, availableHosts, request.preferredHostId),
    );
  }, [availableHosts, request.preferredHostId]);

  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQuery(query), 250);
    return () => clearTimeout(timer);
  }, [query]);

  useEffect(() => {
    inputRef.current?.replaceText(pageInputValueRef.current);
    const timer = setTimeout(() => inputRef.current?.focus(), 0);
    return () => clearTimeout(timer);
  }, [page.kind]);

  const browsedPath = browserPage?.directory ?? HOME_DIRECTORY;
  const directoryListing = useFetchQuery({
    queryKey: ["add-project-directory-listing", hostId, browsedPath],
    queryFn: async () => {
      if (!client) throw new Error("Host is unavailable");
      return client.listDirectory(browsedPath, ".");
    },
    enabled: Boolean(client && browserPage),
    dataShape: "value",
    retry: false,
    staleTimeMs: 0,
  });
  const refetchDirectory = directoryListing.refetch;
  const githubQuery = useFetchQuery({
    queryKey: ["add-project-flow-github", hostId, debouncedQuery],
    queryFn: async () => {
      if (!client) throw new Error("Host is unavailable");
      const payload = await client.searchGithubRepositories({
        query: debouncedQuery,
        limit: 30,
      });
      return { query: debouncedQuery, payload };
    },
    enabled: Boolean(client && page.kind === "github-search" && host?.canSearchGithubRepositories),
    dataShape: "value",
    retry: false,
    staleTimeMs: 15_000,
  });

  const handleBack = useCallback(() => {
    setState((current) => {
      const previous = backAddProjectPage(current);
      if (previous) return previous;
      onClose();
      return current;
    });
  }, [onClose]);

  const toast = useToast();
  const finishAddedProject = useCallback(() => {
    onClose();
    // A project is added on its own; its first session is a separate choice.
    toast.show(i18n.t("projectFirst.added"));
  }, [onClose, toast]);

  const openAddedProject = useCallback(
    async (path: string, sourceKind: "directory-browser" | "method") => {
      if (!hostId || submissionInFlightRef.current) return;
      submissionInFlightRef.current = true;
      setState((current) =>
        setPageStatus(current, sourceKind, { isSubmitting: true, error: null }),
      );
      try {
        const result = await openProject(path);
        if (result.ok) {
          finishAddedProject();
          return;
        }
        const reason = getOpenProjectFailureReason(result);
        const message =
          reason === "directory_not_found" ? "Directory not found" : "Unable to add project";
        setState((current) =>
          setPageStatus(current, sourceKind, {
            isSubmitting: false,
            error: message,
          }),
        );
      } catch {
        setState((current) =>
          setPageStatus(current, sourceKind, {
            isSubmitting: false,
            error: "Unable to add project",
          }),
        );
      } finally {
        submissionInFlightRef.current = false;
      }
    },
    [hostId, finishAddedProject, openProject],
  );

  const browse = useCallback(async () => {
    if (!hostId || !isLocalDaemon || browseInFlightRef.current) return;
    browseInFlightRef.current = true;
    try {
      const path = await pickDirectory();
      if (path) await openAddedProject(path, "method");
    } catch {
      setState((current) =>
        setPageStatus(current, "method", {
          error: "Unable to browse for a directory",
        }),
      );
    } finally {
      browseInFlightRef.current = false;
    }
  }, [hostId, isLocalDaemon, openAddedProject]);

  const selectMethod = useCallback(
    (method: AddProjectMethodId) => {
      if (!hostId) return;
      if (method === "import") {
        setImportVisible(true);
      } else if (method === "local-directory") {
        setState((current) => openDirectoryBrowserPage(current, hostId));
      } else if (method === "browse") {
        void browse();
      } else {
        setState((current) => openGithubSearchPage(current, hostId));
      }
    },
    [browse, hostId],
  );

  const browseDirectory = useCallback((path: string) => {
    inputRef.current?.replaceText("");
    setEditingPath(false);
    setState((current) => browseAddProjectDirectory(current, path));
  }, []);
  // A brand can point browsing at a provisioned root (brandProjectDirectory).
  // Not every host has it — a sandbox that was never set up, a developer's own
  // laptop — so a failed listing of the untouched default drops back to the
  // daemon's home directory instead of stranding the user on an error row.
  // The path bar and New folder row own Enter and Escape while focused.
  const textFieldFocusedRef = useRef(false);
  const handleTextFieldFocusChange = useCallback((focused: boolean) => {
    textFieldFocusedRef.current = focused;
  }, []);
  const brandDirectory = brandProjectDirectory();
  const listingFailed = directoryListing.isError;
  const browsedDirectory = browserPage?.directory ?? null;
  useEffect(() => {
    if (
      !shouldFallBackToHomeDirectory({
        listingFailed,
        browsedDirectory,
        brandDirectory,
      })
    )
      return;
    browseDirectory(HOME_DIRECTORY);
  }, [brandDirectory, browseDirectory, browsedDirectory, listingFailed]);

  const currentDirectory = browserPage
    ? browsedDirectoryPath(browserPage.directory, directoryListing.data)
    : null;
  const parentOfCurrent = currentDirectory ? parentDirectory(currentDirectory) : null;
  const goUp = useMemo(
    () => (parentOfCurrent ? () => browseDirectory(parentOfCurrent) : null),
    [browseDirectory, parentOfCurrent],
  );
  const directoryReady = Boolean(
    directoryListing.data && !directoryListing.isFetching && !directoryListing.isError,
  );

  const cloneRepository = useCallback(
    async (
      browser: DirectoryBrowserPage,
      repository: GithubRepositoryChoice,
      parentPath: string,
    ) => {
      if (submissionInFlightRef.current) return;
      submissionInFlightRef.current = true;
      setState((current) =>
        setPageStatus(current, "directory-browser", {
          isSubmitting: true,
          error: null,
        }),
      );
      try {
        const result = await cloneGithubProject(
          repository.cloneUrl,
          parentPath,
          repository.cloneProtocol,
        );
        if (result.ok) {
          lastCloneParentByHost.set(browser.hostId, parentPath);
          finishAddedProject();
          return;
        }
        setState((current) =>
          setPageStatus(current, "directory-browser", {
            isSubmitting: false,
            error: result.error ?? "Unable to clone repository",
          }),
        );
      } catch (error) {
        setState((current) =>
          setPageStatus(current, "directory-browser", {
            isSubmitting: false,
            error: error instanceof Error ? error.message : "Unable to clone repository",
          }),
        );
      } finally {
        submissionInFlightRef.current = false;
      }
    },
    [cloneGithubProject, finishAddedProject],
  );

  const browserRows = useMemo<DirectoryBrowserRow[]>(
    () =>
      browserPage
        ? buildDirectoryBrowserRows({
            directory: browserPage.directory,
            query: browserPage.query,
            listing: directoryListing.data,
            pending: directoryListing.isFetching,
            showHiddenFolders,
            failed: directoryListing.isError,
            navigate: browseDirectory,
            retry: () => void refetchDirectory(),
          })
        : [],
    [
      browseDirectory,
      browserPage,
      directoryListing.data,
      directoryListing.isError,
      directoryListing.isFetching,
      refetchDirectory,
      showHiddenFolders,
    ],
  );
  const sidebar = useMemo(
    () =>
      buildDirectoryPlaces({
        brandDirectory,
        currentPath: currentDirectory ?? HOME_DIRECTORY,
        projectPaths,
      }),
    [brandDirectory, currentDirectory, projectPaths],
  );

  // The selected folder, as in a file dialog; with none selected, the folder being shown.
  const selectedFolder = browserPage ? browserRows[browserPage.activeIndex] : undefined;
  const targetDirectory =
    selectedFolder?.kind === "folder" && selectedFolder.path
      ? selectedFolder.path
      : currentDirectory;

  /** The footer's primary action: use the target directory, or clone into it. */
  const chooseCurrentDirectory = useCallback(() => {
    if (!browserPage || !targetDirectory || !directoryReady || browserPage.isSubmitting) return;
    if (browserPage.purpose.kind === "clone") {
      void cloneRepository(browserPage, browserPage.purpose.repository, targetDirectory);
      return;
    }
    void openAddedProject(targetDirectory, "directory-browser");
  }, [browserPage, cloneRepository, directoryReady, openAddedProject, targetDirectory]);

  const createFolder = useCallback(async () => {
    if (!browserPage || browserPage.newFolderName === null || !client || !currentDirectory) return;
    const name = browserPage.newFolderName.trim();
    const invalid = invalidFolderNameReason(name);
    if (invalid) {
      setState((current) => setPageStatus(current, "directory-browser", { error: invalid }));
      return;
    }
    if (submissionInFlightRef.current) return;
    submissionInFlightRef.current = true;
    try {
      const payload = await client.createProjectDirectory({
        parentPath: currentDirectory,
        name,
        registerProject: false,
      });
      if (payload.error || !payload.directoryPath) {
        setState((current) =>
          setPageStatus(current, "directory-browser", {
            error: payload.error ?? i18n.t("directoryBrowser.newFolderFailed"),
          }),
        );
        return;
      }
      // Step into the new folder, the way a file manager does; the user then
      // uses it, or keeps going.
      textFieldFocusedRef.current = false;
      browseDirectory(payload.directoryPath);
    } catch {
      setState((current) =>
        setPageStatus(current, "directory-browser", {
          error: i18n.t("directoryBrowser.newFolderFailed"),
        }),
      );
    } finally {
      submissionInFlightRef.current = false;
    }
  }, [browseDirectory, browserPage, client, currentDirectory]);
  const submitNewFolder = useCallback(() => void createFolder(), [createFolder]);
  const canCreateFolder = host?.canCreateFolder === true;
  const hostLabel = host?.label ?? "";
  const openNewFolder = useCallback(() => {
    if (!canCreateFolder) {
      setState((current) =>
        setPageStatus(current, "directory-browser", {
          error: i18n.t("directoryBrowser.newFolderUpdateHost", { host: hostLabel }),
        }),
      );
      return;
    }
    setState((current) => setNewFolderName(current, ""));
  }, [canCreateFolder, hostLabel]);

  /** Uses a specific folder (from a right-click menu) rather than the selection. */
  const chooseFolder = useCallback(
    (path: string) => {
      if (!browserPage || browserPage.isSubmitting) return;
      if (browserPage.purpose.kind === "clone") {
        void cloneRepository(browserPage, browserPage.purpose.repository, path);
        return;
      }
      void openAddedProject(path, "directory-browser");
    },
    [browserPage, cloneRepository, openAddedProject],
  );
  const changeNewFolderName = useCallback(
    (name: string) => setState((current) => setNewFolderName(current, name)),
    [],
  );
  // Leaving the path editor hands the keyboard back to the search field.
  const changeEditingPath = useCallback((editing: boolean) => {
    setEditingPath(editing);
    if (!editing) setTimeout(() => inputRef.current?.focus(), 0);
  }, []);
  const highlightBrowserRow = useCallback(
    (index: number) => setState((current) => setAddProjectActiveIndex(current, index)),
    [],
  );
  const cancelNewFolder = useCallback(() => {
    textFieldFocusedRef.current = false;
    setState((current) => setNewFolderName(current, null));
    setTimeout(() => inputRef.current?.focus(), 0);
  }, []);

  const rows = useMemo<FlowRowOption[]>(() => {
    if (page.kind === "host") {
      const choices = filterAddProjectHosts(state.hosts, page.query).map<FlowRowOption>(
        (choice) => ({
          id: choice.serverId,
          title: choice.label,
          subtitle: choice.serverId,
          icon: Server,
          testID: `add-project-flow-host-${choice.serverId}`,
          select: () => setState((current) => chooseAddProjectHost(current, choice.serverId)),
        }),
      );
      if (state.hosts.length === 0) {
        choices.push({
          id: "add-host",
          title: "Add host",
          subtitle: "No connected hosts",
          icon: Plus,
          testID: "add-project-flow-add-host",
          select: () => {
            onClose();
            router.push(buildSettingsAddHostRoute(Date.now()));
          },
        });
      }
      return choices;
    }
    if (page.kind === "method") {
      if (!host) return [];
      return buildAddProjectMethods(host).map((method) => ({
        id: method.id,
        title: method.label,
        subtitle: method.description,
        icon: methodIcon(method.id),
        disabled: method.disabled,
        testID: `add-project-flow-method-${method.id}`,
        select: () => selectMethod(method.id),
      }));
    }
    if (page.kind === "directory-browser") return browserRows;
    const search = githubQuery.data?.query === page.query ? githubQuery.data.payload : null;
    const repositories = search?.repositories ?? [];
    const normalizedQuery = page.query.trim().toLowerCase();
    const hasExactSearchResult = repositories.some(
      (repository) =>
        repository.nameWithOwner.toLowerCase() === normalizedQuery ||
        repository.cloneUrl.toLowerCase() === normalizedQuery,
    );
    const manualRepositories = hasExactSearchResult
      ? []
      : buildManualGithubRepositoryChoices(page.query);
    const repositoryChoices: GithubRepositoryChoice[] = [...manualRepositories, ...repositories];
    return repositoryChoices.map((repository) => ({
      id: repository.id,
      title: repository.cloneProtocol
        ? `${repository.nameWithOwner} via ${repository.cloneProtocol.toUpperCase()}`
        : repository.nameWithOwner,
      subtitle: repository.description,
      icon: Github,
      testID: `add-project-flow-repository-${repository.id}`,
      select: () =>
        setState((current) =>
          openDirectoryBrowserPage(
            current,
            page.hostId,
            { kind: "clone", repository },
            lastCloneParentByHost.get(page.hostId),
          ),
        ),
    }));
  }, [githubQuery.data, host, onClose, page, selectMethod, state.hosts, browserRows]);

  const requestedIndex = Math.min(
    page.activeIndex < 0 && browserPage?.query.trim()
      ? rows.findIndex((row) => !row.disabled)
      : page.activeIndex,
    rows.length - 1,
  );
  const firstSelectableIndex = rows.findIndex((row) => !row.disabled);
  const activeIndex =
    requestedIndex >= 0 && rows[requestedIndex]?.disabled ? firstSelectableIndex : requestedIndex;

  const submitActive = useCallback(() => {
    if ("isSubmitting" in page && page.isSubmitting) return;
    const option = rows[activeIndex];
    // In the browser, Enter with no highlighted row uses the shown directory.
    if (!option && browserPage) {
      chooseCurrentDirectory();
      return;
    }
    if (option && !option.disabled) option.select();
  }, [activeIndex, browserPage, chooseCurrentDirectory, page, rows]);

  const handleKey = useCallback(
    (key: string, modifier = false): boolean => {
      if (key === "Escape") {
        handleBack();
        return true;
      }
      if (key === "Enter" && modifier && browserPage) {
        chooseCurrentDirectory();
        return true;
      }
      if (key === "Enter") {
        submitActive();
        return true;
      }
      if (browserPage && modifier && key.toLowerCase() === "l") {
        setEditingPath(true);
        return true;
      }
      if (key === "Backspace" && browserPage && !browserPage.query && goUp) {
        goUp();
        return true;
      }
      if (key !== "ArrowDown" && key !== "ArrowUp") return false;
      const next = moveAddProjectSelection(
        activeIndex,
        rows.map((row) => row.disabled !== true),
        key === "ArrowDown" ? "next" : "previous",
      );
      setState((current) => setAddProjectActiveIndex(current, next));
      return true;
    },
    [activeIndex, browserPage, chooseCurrentDirectory, goUp, handleBack, rows, submitActive],
  );

  const modalLayer = useGlobalWebOverlayLayer("modal", isWeb);
  const handleWebOverlayKeyDown = useCallback(
    (event: KeyboardEvent) => {
      if (textFieldFocusedRef.current) return false;
      if (!handleKey(event.key, event.metaKey || event.ctrlKey)) return false;
      event.preventDefault();
      return true;
    },
    [handleKey],
  );
  const setWebOverlayScope = useWebOverlayRegistration({
    active: isWeb,
    layer: modalLayer,
    onKeyDown: handleWebOverlayKeyDown,
  });

  const handleNativeKeyPress = useCallback(
    ({ nativeEvent: { key } }: { nativeEvent: { key: string } }) => {
      if (key === "ArrowDown" || key === "ArrowUp" || key === "Escape") {
        handleKey(key);
      }
    },
    [handleKey],
  );

  const handleInputChange = useCallback((value: string) => {
    setState((current) => setAddProjectPageInput(current, value));
  }, []);
  const isSubmitting = "isSubmitting" in page && page.isSubmitting;
  const currentGithubSearch =
    page.kind === "github-search" && githubQuery.data?.query === page.query
      ? githubQuery.data.payload
      : null;
  const loading =
    (browserPage !== null && directoryListing.isFetching) ||
    (page.kind === "github-search" &&
      host?.canSearchGithubRepositories === true &&
      (query !== debouncedQuery || githubQuery.isFetching));
  const directoryError = directoryListing.isError ? i18n.t("directoryBrowser.failed") : null;
  const queryError = browserPage
    ? directoryError
    : queryErrorText({
        githubFailed: page.kind === "github-search" && githubQuery.isError,
        githubAvailable: currentGithubSearch?.available ?? null,
        githubError: currentGithubSearch?.error ?? null,
      });
  let targetText = "";
  if (browserPage && targetDirectory) {
    targetText =
      browserPage.purpose.kind === "clone"
        ? i18n.t("directoryBrowser.cloneInto", {
            path: shortenPath(
              joinDirectoryPath(
                targetDirectory,
                pathBaseName(browserPage.purpose.repository.nameWithOwner),
              ),
            ),
          })
        : i18n.t("directoryBrowser.adds", { path: shortenPath(targetDirectory) });
  }
  const newFolder = useMemo(
    () =>
      !isSubmitting && browserPage && browserPage.newFolderName !== null
        ? {
            name: browserPage.newFolderName,
            onChange: changeNewFolderName,
            onSubmit: submitNewFolder,
            onCancel: cancelNewFolder,
          }
        : null,
    [browserPage, cancelNewFolder, changeNewFolderName, isSubmitting, submitNewFolder],
  );
  const searchField = useMemo(
    () =>
      page.kind !== "method" ? (
        <ThemedTextInput
          ref={inputRef}
          initialValue={page.query}
          onChangeText={handleInputChange}
          onKeyPress={isWeb ? undefined : handleNativeKeyPress}
          onSubmitEditing={isWeb ? undefined : submitActive}
          placeholder={browserPage ? i18n.t("directoryBrowser.search") : pagePlaceholder(page)}
          style={browserPage ? styles.searchInput : styles.input}
          autoCapitalize="none"
          autoCorrect={false}
          editable={!isSubmitting}
          returnKeyType="go"
          testID="add-project-flow-input"
        />
      ) : null,
    [browserPage, handleInputChange, handleNativeKeyPress, isSubmitting, page, submitActive],
  );
  const statusContent = (
    <>
      {isSubmitting ? (
        <Text style={styles.stateText} testID="add-project-flow-progress">
          {progressText(page)}
        </Text>
      ) : null}
      {!isSubmitting && page.error ? (
        <Text style={styles.errorText} testID="add-project-flow-error">
          {page.error}
        </Text>
      ) : null}
      {!isSubmitting && queryError ? (
        <Text style={styles.errorText} testID="add-project-flow-query-error">
          {queryError}
        </Text>
      ) : null}
      {!isSubmitting && loading ? (
        <Text style={styles.stateText} testID="add-project-flow-loading">
          Loading...
        </Text>
      ) : null}
      {!isSubmitting && !loading && !queryError && rows.length === 0 ? (
        <Text style={styles.stateText} testID="add-project-flow-empty">
          {emptyText(page, host ?? null)}
        </Text>
      ) : null}
    </>
  );

  if (importVisible && client && host)
    return <ProjectImportDialog client={client} hostLabel={host.label} onClose={closeImport} />;

  const content = (
    <View style={[styles.overlay, isWeb && webOverlayStyle(modalLayer)]} testID="add-project-flow">
      <Pressable style={styles.backdrop} onPress={onClose} testID="add-project-flow-backdrop" />
      <View
        ref={setWebOverlayScope}
        style={[styles.panel, browserPage && styles.browserPanel]}
        testID={`add-project-flow-page-${page.kind}`}
        accessibilityLabel={`Add project: ${page.kind}`}
      >
        <View style={styles.header}>
          <View style={styles.titleRow}>
            {state.pages.length > 1 ? <FlowBackButton onPress={handleBack} /> : null}
            <View style={styles.titleGroup} testID="add-project-flow-title">
              <Text style={styles.title} numberOfLines={1}>
                {pageTitle(page)}
              </Text>
              {host ? (
                <Text style={styles.hostContext} numberOfLines={1}>
                  {host.label}
                </Text>
              ) : null}
            </View>
          </View>
          {page.kind === "method" && isNative ? (
            // Native hardware-keyboard events need a focused responder even without a visible field.
            <TextInput
              ref={inputRef}
              onKeyPress={handleNativeKeyPress}
              onSubmitEditing={submitActive}
              showSoftInputOnFocus={false}
              caretHidden
              contextMenuHidden
              accessible={false}
              accessibilityElementsHidden
              importantForAccessibility="no-hide-descendants"
              pointerEvents="none"
              style={styles.keyboardCapture}
              testID="add-project-flow-keyboard-capture"
            />
          ) : null}
          {page.kind !== "method" && !browserPage ? searchField : null}
        </View>
        {browserPage && currentDirectory ? (
          <DirectoryBrowserView
            currentPath={currentDirectory}
            rows={isSubmitting ? [] : browserRows}
            activeIndex={activeIndex}
            onHighlight={highlightBrowserRow}
            editable={!isSubmitting}
            onNavigate={browseDirectory}
            onUp={goUp}
            places={sidebar.places}
            locations={sidebar.locations}
            showSidebar={windowWidth >= 760}
            searchField={searchField}
            status={statusContent}
            newFolder={newFolder}
            editingPath={editingPath}
            onEditingPathChange={changeEditingPath}
            onTextFieldFocusChange={handleTextFieldFocusChange}
            onNewFolder={openNewFolder}
            onUseFolder={chooseFolder}
            useLabel={
              browserPage.purpose.kind === "clone"
                ? i18n.t("directoryBrowser.cloneHere")
                : i18n.t("directoryBrowser.choose")
            }
          />
        ) : (
          <ScrollView
            style={styles.results}
            contentContainerStyle={styles.resultsContent}
            keyboardShouldPersistTaps="always"
            showsVerticalScrollIndicator={false}
            testID="add-project-flow-results"
          >
            {statusContent}
            {!isSubmitting
              ? rows.map((option, index) => (
                  <FlowRow key={option.id} option={option} active={index === activeIndex} />
                ))
              : null}
          </ScrollView>
        )}
        {browserPage ? (
          <View style={styles.actionBar} testID="add-project-flow-actions">
            {browserPage ? (
              <Button
                size="sm"
                variant="ghost"
                leftIcon={FolderPlus}
                onPress={openNewFolder}
                disabled={isSubmitting || !directoryReady || browserPage.newFolderName !== null}
                testID="add-project-flow-new-folder"
              >
                {i18n.t("directoryBrowser.newFolder")}
              </Button>
            ) : null}
            <Text style={styles.actionTarget} numberOfLines={1} testID="add-project-flow-target">
              {targetText}
            </Text>
            <Button size="sm" variant="ghost" onPress={handleBack} testID="add-project-flow-cancel">
              {i18n.t("common.actions.cancel")}
            </Button>
            <Button
              size="sm"
              variant="default"
              onPress={chooseCurrentDirectory}
              disabled={!directoryReady}
              loading={isSubmitting}
              testID="add-project-flow-choose-directory"
            >
              {browserPage.purpose.kind === "clone"
                ? i18n.t("directoryBrowser.cloneHere")
                : i18n.t("directoryBrowser.choose")}
            </Button>
          </View>
        ) : null}
        <View style={styles.footer} testID="add-project-flow-footer">
          <FlowHint keys={NAVIGATION_HINT_KEYS} action="Navigate" />
          <FlowHint
            keys={SELECT_HINT_KEYS}
            action={browserPage ? i18n.t("directoryBrowser.openHint") : "Select"}
          />
          {browserPage ? (
            <FlowHint keys={USE_DIRECTORY_HINT_KEYS} action={i18n.t("directoryBrowser.useHint")} />
          ) : null}
          <FlowHint keys={ESCAPE_HINT_KEYS} action={state.pages.length > 1 ? "Back" : "Close"} />
        </View>
      </View>
    </View>
  );

  // On web the flow portals into the shared overlay root, like the app's other dialogs, rather
  // than using react-native-web's Modal. That Modal traps focus inside itself, so a menu
  // portaled above it (the folder right-click menu) and the trap took focus from each other in
  // an endless render loop. useWebOverlayRegistration already scopes keyboard focus here.
  const layered = createElement(OverlayLayerProvider, { layer: isWeb ? modalLayer : 0 }, content);
  if (isWeb && typeof document !== "undefined") return createPortal(layered, getOverlayRoot());
  return (
    <Modal visible transparent animationType="fade" onRequestClose={handleBack}>
      {layered}
    </Modal>
  );
}

function webOverlayStyle(layer: number) {
  return { position: "fixed", inset: 0, zIndex: layer, pointerEvents: "auto" } as object;
}

const styles = StyleSheet.create((theme) => ({
  overlay: {
    flex: 1,
    justifyContent: "flex-start",
    alignItems: "center",
    paddingTop: theme.spacing[12],
  },
  backdrop: {
    ...StyleSheet.absoluteFillObject,
    backgroundColor: "rgba(0, 0, 0, 0.5)",
  },
  panel: {
    width: 640,
    maxWidth: "92%",
    maxHeight: "80%",
    borderWidth: 1,
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface0,
    overflow: "hidden",
    ...theme.shadow.lg,
  },
  header: {
    flexShrink: 0,
    paddingHorizontal: theme.spacing[4],
    paddingTop: theme.spacing[2],
    paddingBottom: theme.spacing[3],
    borderBottomWidth: 1,
    borderBottomColor: theme.colors.border,
    gap: theme.spacing[2],
  },
  titleRow: {
    minHeight: theme.iconSize.lg,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  backButton: {
    width: 18,
    height: theme.iconSize.lg,
    alignItems: "center",
    justifyContent: "center",
    flexShrink: 0,
  },
  titleGroup: {
    flex: 1,
    minWidth: 0,
    flexDirection: "row",
    alignItems: "baseline",
    gap: theme.spacing[2],
  },
  title: {
    minWidth: 0,
    flexShrink: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.normal,
  },
  hostContext: {
    minWidth: 0,
    flexShrink: 1,
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.normal,
  },
  input: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    paddingVertical: theme.spacing[1],
    outlineStyle: "none",
  } as object,
  pathBarRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  pathBarUp: {
    width: 30,
    height: 30,
    alignItems: "center",
    justifyContent: "center",
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  newFolderInput: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    paddingVertical: theme.spacing[1],
    outlineStyle: "none",
  } as object,
  actionBar: {
    flexShrink: 0,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[2],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
  },
  actionTarget: {
    flex: 1,
    minWidth: 0,
    textAlign: "right",
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  pathBar: {
    flex: 1,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[2],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  pathBarInput: {
    flex: 1,
    minWidth: 0,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    paddingVertical: theme.spacing[1],
    outlineStyle: "none",
  } as object,
  keyboardCapture: {
    position: "absolute",
    width: 1,
    height: 1,
    opacity: 0,
  },
  browserPanel: { width: 920, height: 600, maxHeight: "88%" },
  searchInput: {
    height: 32,
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    outlineStyle: "none",
  } as object,
  results: { flexGrow: 0, flexShrink: 1, minHeight: 0 },
  browserResults: { flexGrow: 1 },
  resultsContent: { paddingVertical: theme.spacing[2] },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[2],
  },
  rowActive: { backgroundColor: theme.colors.surface1 },
  disabled: { opacity: theme.opacity[50] },
  iconSlot: { width: 18, alignItems: "center" },
  rowText: { flex: 1, minWidth: 0 },
  rowTitle: { color: theme.colors.foreground, fontSize: theme.fontSize.base },
  rowSubtitle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginTop: 2,
  },
  stateText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[4],
  },
  errorText: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.sm,
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[3],
  },
  footer: {
    flexShrink: 0,
    flexDirection: "row",
    gap: theme.spacing[4],
    alignItems: "center",
    flexWrap: "wrap",
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[2],
    borderTopWidth: 1,
    borderTopColor: theme.colors.border,
  },
  footerHint: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1.5],
  },
  footerKeyText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  footerAction: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
}));
