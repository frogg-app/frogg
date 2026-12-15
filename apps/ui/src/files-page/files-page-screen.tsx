import {
  createPaneFocusContextValue,
  PaneFocusProvider,
  PaneProvider,
  type PaneContextValue,
} from "@/panels/pane-context";
import { useCallback, useMemo, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router } from "expo-router";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { mutedIconColorMapping } from "@/components/ui/icon-color";
import { useProjects } from "@/hooks/use-projects";
import { ChevronDown, X } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { MenuHeader } from "@/components/headers/menu-header";
import { FileExplorerPane } from "@/components/file-explorer-pane";
import { FilePane } from "@/file-pane/pane";
import {
  useActiveWorkspaceSelection,
  useLastWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import { useWorkspace, useWorkspaceDirectory } from "@/stores/session-store-hooks";

/** Switches the page to another project's checkout (its first workspace on that host). */
function ProjectPicker({
  serverId,
  workspaceId,
  label,
}: {
  serverId: string | null;
  workspaceId: string | null;
  label: string;
}) {
  const { t } = useTranslation();
  const { projects } = useProjects();
  const entries = useMemo(
    () =>
      projects.flatMap((project) =>
        project.hosts
          .filter((host) => host.workspaces.length > 0)
          .map((host) => ({
            key: `${host.serverId}:${host.projectId}`,
            name: host.projectCustomName || host.projectName,
            hostName: project.hostCount > 1 ? host.serverName : null,
            serverId: host.serverId,
            workspaceId: host.workspaces[0]!.id,
            selected: host.serverId === serverId && hasWorkspace(host.workspaces, workspaceId),
          })),
      ),
    [projects, serverId, workspaceId],
  );
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        style={styles.pickerTrigger}
        accessibilityLabel={t("filesPage.pickProject")}
        testID="files-page-project-picker"
      >
        <Text style={styles.project} numberOfLines={1}>
          {label}
        </Text>
        <ThemedChevronDown size={14} uniProps={mutedIconColorMapping} />
      </DropdownMenuTrigger>
      <DropdownMenuContent side="bottom" align="start" width={280}>
        {entries.map((entry) => (
          <ProjectPickerItem key={entry.key} entry={entry} />
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function ProjectPickerItem({
  entry,
}: {
  entry: {
    name: string;
    hostName: string | null;
    serverId: string;
    workspaceId: string;
    selected: boolean;
  };
}) {
  const { serverId, workspaceId } = entry;
  const onSelect = useCallback(
    () => router.setParams({ server: serverId, workspace: workspaceId }),
    [serverId, workspaceId],
  );
  return (
    <DropdownMenuItem selected={entry.selected} onSelect={onSelect}>
      {entry.hostName ? `${entry.name} · ${entry.hostName}` : entry.name}
    </DropdownMenuItem>
  );
}

const ThemedChevronDown = withUnistyles(ChevronDown);

function hasWorkspace(workspaces: readonly { id: string }[], id: string | null): boolean {
  return workspaces.some((w) => w.id === id);
}

function basename(path: string): string {
  const parts = path.split(/[\\/]/u);
  return parts[parts.length - 1] || path;
}

/** `/files`: full-page file browser for the selected workspace (tree left, open files right). */
export function FilesPageScreen({
  pick,
}: {
  /** A project chosen on this page, overriding the open workspace. */
  pick?: { serverId: string; workspaceId: string } | null;
}) {
  const { t } = useTranslation();
  const active = useActiveWorkspaceSelection();
  const last = useLastWorkspaceSelection();
  const selection = pick ?? active ?? last;
  const serverId = selection?.serverId ?? null;
  const workspaceId = selection?.workspaceId ?? null;
  const workspace = useWorkspace(serverId, workspaceId);
  const workspaceRoot = useWorkspaceDirectory(serverId, workspaceId);
  const [tabs, setTabs] = useState<string[]>([]);
  const [current, setCurrent] = useState<string | null>(null);
  const [revision, setRevision] = useState(0);

  const openFile = useCallback((path: string) => {
    setTabs((prev) => (prev.includes(path) ? prev : [...prev, path]));
    setCurrent(path);
    setRevision((r) => r + 1);
  }, []);
  const closeTab = useCallback(
    (path: string) => {
      setTabs((prev) => {
        const next = prev.filter((p) => p !== path);
        if (current === path) setCurrent(next[next.length - 1] ?? null);
        return next;
      });
    },
    [current],
  );

  const title = workspace
    ? `${t("filesPage.title")} › ${workspace.projectCustomName || workspace.projectDisplayName}`
    : t("filesPage.title");

  if (!serverId || !workspaceId || !workspaceRoot) {
    return (
      <View style={styles.root}>
        <MenuHeader title={t("filesPage.title")} />
        <View style={styles.treeHeader}>
          <ProjectPicker
            serverId={serverId}
            workspaceId={workspaceId}
            label={t("filesPage.pickProject")}
          />
        </View>
        <View style={styles.center}>
          <Text style={styles.muted}>{t("filesPage.noWorkspace")}</Text>
        </View>
      </View>
    );
  }

  return (
    <View style={styles.root}>
      <MenuHeader title={title} />
      <View style={styles.body}>
        <View style={styles.treeColumn}>
          <View style={styles.treeHeader}>
            <ProjectPicker
              serverId={serverId}
              workspaceId={workspaceId}
              label={workspace?.projectCustomName || workspace?.projectDisplayName || ""}
            />
            {workspace?.name ? (
              <Text style={styles.muted} numberOfLines={1}>
                {workspace.name}
              </Text>
            ) : null}
          </View>
          <FileExplorerPane
            serverId={serverId}
            workspaceId={workspaceId}
            workspaceRoot={workspaceRoot}
            onOpenFile={openFile}
          />
        </View>
        <View style={styles.viewer}>
          {tabs.length > 0 ? (
            <ScrollView horizontal style={styles.tabBar} contentContainerStyle={styles.tabRow}>
              {tabs.map((path) => (
                <FileTab
                  key={path}
                  path={path}
                  active={path === current}
                  onSelect={setCurrent}
                  onClose={closeTab}
                />
              ))}
            </ScrollView>
          ) : null}
          {current ? (
            <CurrentFilePane
              key={current}
              serverId={serverId}
              workspaceId={workspaceId}
              workspaceRoot={workspaceRoot}
              path={current}
              revision={revision}
              onOpenFile={openFile}
            />
          ) : (
            <View style={styles.center}>
              <Text style={styles.muted}>{t("filesPage.noFile")}</Text>
            </View>
          )}
        </View>
      </View>
    </View>
  );
}

function FileTab({
  path,
  active,
  onSelect,
  onClose,
}: {
  path: string;
  active: boolean;
  onSelect: (path: string) => void;
  onClose: (path: string) => void;
}) {
  const { t } = useTranslation();
  const handleSelect = useCallback(() => onSelect(path), [onSelect, path]);
  const handleClose = useCallback(() => onClose(path), [onClose, path]);
  return (
    <Pressable
      accessibilityRole="tab"
      onPress={handleSelect}
      style={[styles.tab, active && styles.tabActive]}
    >
      <Text style={active ? styles.tabTextActive : styles.tabText} numberOfLines={1}>
        {basename(path)}
      </Text>
      <Pressable accessibilityLabel={t("filesPage.closeTab")} onPress={handleClose} hitSlop={6}>
        <X size={12} color={styles.muted.color as string} />
      </Pressable>
    </Pressable>
  );
}

function CurrentFilePane({
  serverId,
  workspaceId,
  workspaceRoot,
  path,
  revision,
  onOpenFile,
}: {
  serverId: string;
  workspaceId: string;
  workspaceRoot: string;
  path: string;
  revision: number;
  onOpenFile: (path: string) => void;
}) {
  const location = useMemo(() => ({ path }), [path]);
  // The file pane expects to sit in a workspace tab; this page is its own tab strip.
  const pane = useMemo<PaneContextValue>(
    () => ({
      serverId,
      workspaceId,
      host: "main",
      tabId: `files-page:${path}`,
      target: { kind: "file", path },
      openTab: (target) => {
        if (target.kind === "file") onOpenFile(target.path);
      },
      openPreferredTarget: (target) => {
        if (target.kind === "file") onOpenFile(target.path);
      },
      closeCurrentTab: noop,
      retargetCurrentTab: noop,
      setCurrentTabState: noop,
      openFileInWorkspace: (request) => onOpenFile(request.location.path),
      openImportSheet: noop,
    }),
    [onOpenFile, path, serverId, workspaceId],
  );
  return (
    <PaneProvider value={pane}>
      <PaneFocusProvider value={PAGE_FOCUS}>
        <FilePane
          serverId={serverId}
          workspaceRoot={workspaceRoot}
          location={location}
          navigationRevision={revision}
        />
      </PaneFocusProvider>
    </PaneProvider>
  );
}

function noop(): void {}

// The page has a single pane, always focused.
const PAGE_FOCUS = createPaneFocusContextValue({ isWorkspaceFocused: true, isPaneFocused: true });

const styles = StyleSheet.create((theme) => ({
  pickerTrigger: { flexDirection: "row", alignItems: "center", gap: 4, alignSelf: "flex-start" },
  root: { flex: 1, backgroundColor: theme.colors.surface0 },
  body: { flex: 1, flexDirection: "row", minHeight: 0 },
  treeColumn: {
    width: { xs: 220, md: 300 },
    borderRightWidth: 1,
    borderRightColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  treeHeader: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    borderBottomWidth: 1,
    borderBottomColor: theme.colors.border,
    gap: 2,
  },
  project: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  viewer: { flex: 1, minWidth: 0 },
  tabBar: {
    flexGrow: 0,
    borderBottomWidth: 1,
    borderBottomColor: theme.colors.border,
  },
  tabRow: { flexDirection: "row" },
  tab: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    borderRightWidth: 1,
    borderRightColor: theme.colors.border,
  },
  tabActive: { backgroundColor: theme.colors.surface1 },
  tabText: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  tabTextActive: { color: theme.colors.foreground, fontSize: theme.fontSize.sm },
  center: { flex: 1, alignItems: "center", justifyContent: "center", padding: theme.spacing[6] },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
}));
