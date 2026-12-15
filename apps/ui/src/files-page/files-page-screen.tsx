import {
  createPaneFocusContextValue,
  PaneFocusProvider,
  PaneProvider,
  type PaneContextValue,
} from "@/panels/pane-context";
import { useCallback, useMemo, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { X } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { MenuHeader } from "@/components/headers/menu-header";
import { FileExplorerPane } from "@/components/file-explorer-pane";
import { FilePane } from "@/file-pane/pane";
import {
  useActiveWorkspaceSelection,
  useLastWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import { useWorkspace, useWorkspaceDirectory } from "@/stores/session-store-hooks";

function basename(path: string): string {
  const parts = path.split(/[\\/]/u);
  return parts[parts.length - 1] || path;
}

/** `/files`: full-page file browser for the selected workspace (tree left, open files right). */
export function FilesPageScreen() {
  const { t } = useTranslation();
  const active = useActiveWorkspaceSelection();
  const last = useLastWorkspaceSelection();
  const selection = active ?? last;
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
            <Text style={styles.project} numberOfLines={1}>
              {workspace?.projectCustomName || workspace?.projectDisplayName}
            </Text>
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
