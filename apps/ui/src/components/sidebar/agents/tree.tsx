import type { HostRuntimeConnectionStatus } from "@/runtime/host-runtime";
import { sidebarLinkTargetStyles } from "@/components/sidebar/link-target-style";
import { sidebarConnectionMessage } from "./connection";
import { memo, useEffect, useState, useMemo, useCallback } from "react";
import { Text, View, type PressableStateCallbackType } from "react-native";
import { Link2 } from "lucide-react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { getProviderIcon } from "@/components/provider-icons";
import { WorkspaceTabIcon } from "@/screens/workspace/workspace-tab-presentation";
import { deriveSidebarStateBucket } from "@/utils/sidebar-agent-state";
import { buildSubagentRowPresentationData } from "@/subagents/track-presentation";
import {
  navigateToWorkspace,
  useActiveWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import {
  collectAllTabs,
  findPaneById,
  useWorkspaceLayoutStore,
} from "@/stores/workspace-layout-store";
import { workspaceTabTargetsEqual } from "@/workspace-tabs/identity";
import { buildWorkspaceTabPersistenceKey, type WorkspaceTabTarget } from "@/workspace-tabs/model";
import { openPreferredWorkspaceTarget } from "@/workspace-tabs/open-beside";
import { useIsCompactFormFactor } from "@/constants/layout";
import { isNative } from "@/constants/platform";
import { SIDEBAR_ROW_ACTIONS_COLUMN_WIDTH } from "@/components/sidebar/row-metrics";
import { useOpenKebabMenuVisibility } from "@/components/sidebar/use-open-kebab-menu-visibility";
import { SidebarAgentContextMenu, SidebarAgentMenu } from "./menu";
import { usePanelStore } from "@/stores/panel-store";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";
import { useSettings } from "@/hooks/use-settings";
import { SidebarAccountIndicator } from "@/components/sidebar/workspace-account";
import { useSidebarAgents, type ChildDiscovery } from "./provider";
import type { Theme } from "@/styles/theme";
import type { SidebarAgentNode } from "./model";
import { useVisibleSubagents } from "./subagent-group";
import { groupSidebarAgentRows, type SidebarAgentGroup } from "./group-model";
import { SidebarAgentGroupRow } from "./group-row";
import { useWorkspaceAgentTree } from "./workspace-tree";
import { useLinkedHighlighted, useLinkedHighlightStore } from "./linked-highlight";
import {
  useScrollSidebarRowIntoView,
  useSessionLinkNodeHighlighted,
} from "@/session-links/highlight-store";

const ThemedLink = withUnistyles(Link2);
const linkIconProps = (theme: Theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
});

export function SidebarWorkspaceAgents({
  serverId,
  workspaceId,
}: {
  serverId: string;
  workspaceId: string;
}) {
  const { discovery, connections } = useSidebarAgents();
  const { nodes, visible, singleRootKey } = useWorkspaceAgentTree();
  const showSubagents = useSidebarViewStore((state) => state.subagentsDisplay !== "none");
  const workspaceKey = buildWorkspaceTabPersistenceKey({
    serverId,
    workspaceId,
  });
  const selection = useActiveWorkspaceSelection();
  const isActiveWorkspace =
    selection?.serverId === serverId && selection.workspaceId === workspaceId;
  const selectedTarget = useWorkspaceLayoutStore((state) => {
    const layout = workspaceKey ? state.layoutByWorkspace[workspaceKey] : undefined;
    if (!layout || !isActiveWorkspace) return null;
    const pane = findPaneById(layout.root, layout.focusedPaneId);
    return (
      collectAllTabs(layout.root).find((tab) => tab.tabId === pane?.focusedTabId)?.target ?? null
    );
  });
  const isCompact = useIsCompactFormFactor();
  const preferences = useSettings((settings) => settings.openInSidePane);
  const open = useCallback(
    (node: SidebarAgentNode) => {
      const key = buildWorkspaceTabPersistenceKey(node);
      openPreferredWorkspaceTarget({
        isCompact,
        workspaceKey: key,
        target: node.target,
        source: "subagents",
        preferences,
      });
      navigateToWorkspace({
        serverId: node.serverId,
        workspaceId: node.workspaceId,
        target: node.target,
      });
      if (isCompact) usePanelStore.getState().showMobileAgent();
    },
    [isCompact, preferences],
  );
  if (nodes.length === 0) return null;
  // A single root's rows are all subagents, so with subagents off there is nothing to list.
  if (singleRootKey && !showSubagents) return null;
  const connectionStatus = connections.get(serverId) ?? "connecting";
  const load = singleRootKey ? discovery.get(singleRootKey) : undefined;
  // A tree with no rows and no status line would still add its bottom margin under the row.
  if (visible.length === 0 && !hasChildDiscoveryStatus(connectionStatus, load, false)) return null;
  return (
    <View style={styles.tree} testID={`sidebar-agents-${workspaceId}`}>
      {singleRootKey ? (
        <ChildDiscoveryStatus
          connectionStatus={connectionStatus}
          load={load}
          listed={visible.length > 0}
        />
      ) : null}
      <SidebarAgentRows
        nodes={visible}
        shownIn={workspaceId}
        discovery={discovery}
        connectionStatus={connectionStatus}
        selectedTarget={selectedTarget}
        onOpen={open}
      />
    </View>
  );
}

const EMPTY_CHILDREN: SidebarAgentNode[] = [];

interface SidebarAgentRowsProps {
  nodes: readonly SidebarAgentNode[];
  discovery: ReadonlyMap<string, ChildDiscovery>;
  connectionStatus: HostRuntimeConnectionStatus;
  selectedTarget: WorkspaceTabTarget | null;
  onOpen: (node: SidebarAgentNode) => void;
  shownIn: string;
}

/** Sibling rows, with those sharing an `agent run --group` name collapsed into one row. */
function SidebarAgentRows({ nodes, ...branch }: SidebarAgentRowsProps) {
  const items = useMemo(() => groupSidebarAgentRows(nodes), [nodes]);
  return (
    <>
      {items.map((item) =>
        item.kind === "agent" ? (
          <SidebarAgentBranch key={item.node.key} node={item.node} {...branch} />
        ) : (
          <SidebarAgentGroupItem key={item.key} group={item} {...branch} />
        ),
      )}
    </>
  );
}

/** A collapsed group row whose members render as ordinary branches once it is expanded. */
function SidebarAgentGroupItem({
  group,
  discovery,
  connectionStatus,
  selectedTarget,
  onOpen,
  shownIn,
}: Omit<SidebarAgentRowsProps, "nodes"> & { group: SidebarAgentGroup }) {
  const renderMembers = useCallback(
    () =>
      group.members.map((member) => (
        <SidebarAgentBranch
          key={member.key}
          node={member}
          discovery={discovery}
          connectionStatus={connectionStatus}
          selectedTarget={selectedTarget}
          onOpen={onOpen}
          shownIn={shownIn}
        />
      )),
    [group.members, discovery, connectionStatus, selectedTarget, onOpen, shownIn],
  );
  return <SidebarAgentGroupRow group={group} renderMembers={renderMembers} />;
}

export const SidebarAgentBranch = memo(function SidebarAgentBranch({
  node,
  discovery,
  connectionStatus,
  selectedTarget,
  onOpen,
  shownIn,
}: {
  node: SidebarAgentNode;
  discovery: ReadonlyMap<string, ChildDiscovery>;
  connectionStatus: HostRuntimeConnectionStatus;
  selectedTarget: WorkspaceTabTarget | null;
  onOpen: (node: SidebarAgentNode) => void;
  /** The workspace whose rows this one is listed among. */
  shownIn: string;
}) {
  const { t } = useTranslation();
  // A linked row points at an agent that lives elsewhere; its subagents are listed there.
  const linked = node.workspaceId !== shownIn;
  const visibleChildren = useVisibleSubagents(linked ? EMPTY_CHILDREN : node.children, {
    shownIn,
  });
  const showSubagents = useSidebarViewStore((state) => state.subagentsDisplay !== "none");
  const data = buildSubagentRowPresentationData(node.row);
  const label = data.titleState === "loading" ? t("common.states.loading") : data.label;
  const statusBucket =
    node.row.kind === "frogg" ? deriveSidebarStateBucket(node.row) : data.statusBucket;
  const presentation = useMemo(
    () => ({
      ...data,
      tooltip: label,
      modified: false,
      icon: getProviderIcon(node.row.provider),
      statusBucket: connectionStatus === "online" ? statusBucket : null,
    }),
    [data, label, node.row.provider, connectionStatus, statusBucket],
  );
  const selected = selectedTarget !== null && workspaceTabTargetsEqual(selectedTarget, node.target);
  const load = discovery.get(node.key);
  const hasChildren = !linked && node.children.length > 0;
  // Top-level agent rows share this menu once a session has several agents; only a row that was
  // launched by another agent is a subagent.
  const isSubagent = node.row.kind === "provider" || !!node.parentAgentId;
  const selectionState = useMemo(() => ({ selected }), [selected]);
  const open = useCallback(() => onOpen(node), [node, onOpen]);
  // The kebab is revealed by hover on desktop and is permanent where there is no hover.
  const isCompact = useIsCompactFormFactor();
  const isTouchPlatform = isNative || isCompact;
  const [rowHovered, setRowHovered] = useState(false);
  // A right-click menu takes the pointer off the row, so the kebab stays put while it is open.
  const [contextMenuOpen, setContextMenuOpen] = useState(false);
  const setHighlight = useLinkedHighlightStore((state) => state.setKey);
  const linkedTo = linked ? node.key : null;
  // Only the home row lights up, not the other stand-ins for the same agent.
  const linkHighlighted = useLinkedHighlighted(linked ? undefined : node.key);
  // A session-ID link in the chat or composer points at this row.
  const sessionLinkHighlighted = useSessionLinkNodeHighlighted(linked ? undefined : node.key);
  const highlighted = linkHighlighted || sessionLinkHighlighted;
  useScrollSidebarRowIntoView(
    `sidebar-agent-${node.row.kind}-${node.row.id}`,
    sessionLinkHighlighted,
  );
  const onPointerEnter = useCallback(() => {
    setRowHovered(true);
    if (linkedTo) setHighlight(linkedTo);
  }, [linkedTo, setHighlight]);
  const onPointerLeave = useCallback(() => {
    setRowHovered(false);
    if (linkedTo) setHighlight(null);
  }, [linkedTo, setHighlight]);
  // A row that goes away under the pointer gets no pointer-leave; don't leave its agent lit.
  useEffect(() => {
    if (!linkedTo) return;
    return () => {
      if (useLinkedHighlightStore.getState().key === linkedTo) setHighlight(null);
    };
  }, [linkedTo, setHighlight]);
  const kebab = useOpenKebabMenuVisibility(rowHovered || isTouchPlatform || contextMenuOpen);
  const rowStyle = useCallback(
    ({ hovered, pressed }: PressableStateCallbackType & { hovered?: boolean }) => [
      styles.link,
      (hovered || pressed || highlighted) && styles.hovered,
      selected && styles.selected,
      sessionLinkHighlighted && sidebarLinkTargetStyles.row,
    ],
    [selected, highlighted, sessionLinkHighlighted],
  );
  return (
    <View>
      <View style={styles.row} onPointerEnter={onPointerEnter} onPointerLeave={onPointerLeave}>
        <SidebarAgentContextMenu
          serverId={node.serverId}
          row={node.row}
          isSubagent={isSubagent}
          open={contextMenuOpen}
          onOpenChange={setContextMenuOpen}
          accessibilityRole="button"
          accessibilityLabel={label}
          accessibilityState={selectionState}
          aria-selected={selected}
          testID={`sidebar-agent-${node.row.kind}-${node.row.id}`}
          onPress={open}
          style={rowStyle}
        >
          <WorkspaceTabIcon
            presentation={presentation}
            backdrop={selected ? "surfaceSidebarSelected" : "surfaceSidebar"}
          />
          <View style={styles.labels}>
            {linked ? (
              <View
                accessibilityLabel={t("subagents.linked")}
                testID={`sidebar-agent-linked-${node.row.id}`}
              >
                <ThemedLink uniProps={linkIconProps} />
              </View>
            ) : null}
            <Text numberOfLines={1} style={styles.label}>
              {label}
            </Text>
            {data.subtitle ? (
              <Text numberOfLines={1} style={[styles.detail, styles.subtitle]}>
                {data.subtitle}
              </Text>
            ) : null}
          </View>
          <SidebarAccountIndicator
            serverId={node.serverId}
            provider={node.row.provider}
            providerAccountId={node.providerAccountId}
          />
        </SidebarAgentContextMenu>
        {/* The actions column is held open whether or not it has a kebab in it, so nothing
            shifts on hover. */}
        <View style={styles.actionsColumn} testID={`sidebar-agent-actions-${node.row.id}`}>
          {kebab.showKebab ? (
            <SidebarAgentMenu
              {...kebab.menuProps}
              serverId={node.serverId}
              row={node.row}
              isSubagent={isSubagent}
              label={label}
            />
          ) : null}
        </View>
      </View>
      {hasChildren && showSubagents ? (
        <View style={styles.children}>
          <ChildDiscoveryStatus
            connectionStatus={connectionStatus}
            load={load}
            listed={visibleChildren.length > 0}
          />
          <SidebarAgentRows
            nodes={visibleChildren}
            discovery={discovery}
            connectionStatus={connectionStatus}
            selectedTarget={selectedTarget}
            onOpen={onOpen}
            shownIn={shownIn}
          />
        </View>
      ) : null}
    </View>
  );
});

/**
 * One line above a parent's subagents. The connection state qualifies the rows below it, so it
 * shows only when there are rows; with none it would repeat under every parent in the sidebar.
 */
function hasChildDiscoveryStatus(
  connectionStatus: HostRuntimeConnectionStatus,
  load: ChildDiscovery | undefined,
  listed: boolean,
) {
  return Boolean(
    (sidebarConnectionMessage(connectionStatus) && listed) || load?.pending || load?.failed,
  );
}

function ChildDiscoveryStatus({
  connectionStatus,
  load,
  listed,
}: {
  connectionStatus: HostRuntimeConnectionStatus;
  load: ChildDiscovery | undefined;
  listed: boolean;
}) {
  const { t } = useTranslation();
  const message = sidebarConnectionMessage(connectionStatus);
  if (message && listed) return <Text style={styles.detail}>{t(message)}</Text>;
  if (load?.pending) return <Text style={styles.detail}>{t("common.states.loading")}</Text>;
  if (load?.failed)
    return (
      <Button variant="ghost" size="xs" onPress={load.retry}>
        {t("subagents.loadFailedRetry")}
      </Button>
    );
  return null;
}

const styles = StyleSheet.create((theme) => ({
  // The tree hangs below the workspace row rather than inside it, so it has to repeat the
  // row's own trailing padding; without it every agent row's right edge sat 12px proud of the
  // session row it belongs to.
  tree: {
    paddingLeft: theme.spacing[8],
    paddingRight: theme.spacing[2],
    marginBottom: theme.spacing[2],
  },
  // The same gap a workspace row keeps between its account, its chevron and its kebab, so the
  // two row shapes end on one rail.
  row: { flexDirection: "row", alignItems: "center", gap: theme.spacing[2] },
  actionsColumn: {
    width: SIDEBAR_ROW_ACTIONS_COLUMN_WIDTH,
    height: 20,
    flexShrink: 0,
    alignItems: "flex-end",
    justifyContent: "center",
  },
  link: {
    flex: 1,
    minWidth: 0,
    minHeight: 28,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[1],
    paddingLeft: theme.spacing[1],
    // No trailing padding: the row's gap already separates the account from what follows, and
    // padding here would push the account in past the workspace row's account above it.
    paddingRight: 0,
    borderRadius: theme.borderRadius.md,
  },
  labels: {
    flex: 1,
    minWidth: 0,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  label: {
    fontSize: theme.fontSize.sm,
    color: theme.colors.foreground,
    flexShrink: 1,
    minWidth: 0,
  },
  detail: { fontSize: theme.fontSize.sm, color: theme.colors.foregroundMuted },
  subtitle: { flex: 1, flexBasis: 0, minWidth: 0 },
  children: { paddingLeft: theme.spacing[4] },
  hovered: { backgroundColor: theme.colors.surfaceSidebarHover },
  selected: { backgroundColor: theme.colors.surfaceSidebarSelected },
}));
