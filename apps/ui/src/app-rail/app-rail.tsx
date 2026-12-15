import { router, usePathname, type Href } from "expo-router";
import {
  Bot,
  Archive,
  Files,
  FolderGit2,
  FolderOpen,
  FolderPlus,
  GitPullRequest,
  HardDrive,
  Layers,
  ListChecks,
  PanelLeftClose,
  PanelLeftOpen,
  Puzzle,
  Search,
  Server,
  Settings,
  type LucideIcon,
} from "lucide-react-native";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  Pressable,
  Text,
  View,
  type PressableStateCallbackType,
  type StyleProp,
  type ViewStyle,
} from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useCompanionStore } from "@/companion/store";
import { isWeb } from "@/constants/platform";
import { useAppSettings, useSettings } from "@/hooks/use-settings";
import { useKeyboardActionDispatcher } from "@/keyboard/keyboard-action-dispatcher-context";
import type { WorkspacePanelTarget } from "@/keyboard/keyboard-action-dispatcher";
import { usePluginsEntryVisible } from "@/plugins/sidebar-entry";
import { brand } from "@frogg/branding";
import { BrandLogo } from "@/components/icons/brand-logo";
import { HostsDialog } from "@/components/hosts/hosts-dialog";
import { useOpenAddProject } from "@/hooks/use-open-add-project";
import { useHosts } from "@/runtime/host-runtime";
import {
  useActiveWorkspaceSelection,
  useLastWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import { useSessionStore } from "@/stores/session-store";
import { useWorkspaceFields } from "@/stores/session-store-hooks";
import {
  selectIsExplorerSidebarVisible,
  useWorkspaceLayoutStore,
} from "@/stores/workspace-layout-store";
import type { Theme } from "@/styles/theme";
import { useHasWindowChromeObstruction } from "@/utils/desktop-window";
import {
  buildHostWorkspaceRoute,
  buildProjectTodosRoute,
  buildSessionsRoute,
  buildSettingsRoute,
  parseHostWorkspaceRouteFromPathname,
} from "@/utils/host-routes";
import {
  isRailPanelTool,
  railGroups,
  resolveActiveRailTool,
  type RailPanelToolId,
  type RailToolId,
  type RailToolMeta,
} from "./model";

const ICONS: Record<RailToolId, LucideIcon> = {
  projects: FolderOpen,
  addProject: FolderPlus,
  sessions: Layers,
  search: Search,
  files: Files,
  scm: FolderGit2,
  prs: GitPullRequest,
  tasks: ListChecks,
  hosts: Server,
  archive: Archive,
  storage: HardDrive,
  plugins: Puzzle,
  companion: Bot,
  settings: Settings,
};

/** The sidebar footer's test ids, which the rail takes over where it replaces the footer. */
const RAIL_TEST_IDS: Partial<Record<RailToolId, string>> = {
  addProject: "sidebar-add-project",
  hosts: "sidebar-hosts",
  plugins: "sidebar-plugins",
  settings: "sidebar-settings",
};

const PANEL_TARGETS: Record<RailPanelToolId, WorkspacePanelTarget> = {
  files: "files",
  scm: "changes",
  prs: "pull-request",
};

/** Hover-intent delay before the rail expands; leaving closes at once. */
const OPEN_DELAY = 140;
/** The rail's width transition plus a frame of slack. */
const CLOSE_MS = 240;
/** After a pick, how long the pointer rests on another item before the rail reopens. */
const REOPEN_DWELL = 450;
/** Grace before a pointer leaving the rail closes it, so a brush past the edge never flickers. */
const CLOSE_DELAY = 160;
export const RAIL_COLLAPSED_WIDTH = 58;
const EXPANDED = 212;
/** Clearance under macOS traffic lights when they sit over the rail. */
const WINDOW_CONTROLS_CLEARANCE = 28;
const EASE = "cubic-bezier(0.22, 1, 0.36, 1)";

/** Web-only CSS (transitions, gradients, clip paths) that React Native's types don't know. */
// oxlint-disable-next-line typescript/no-empty-object-type -- web-only keys stay untyped
function web(style: Record<string, string | number>): {} {
  return isWeb ? style : {};
}

/** `color` at opacity `a`. On web theme colours can be CSS variables, so mix in CSS. */
function alpha(color: string, a: number): string {
  if (isWeb)
    return `color-mix(in srgb, ${color} ${Math.round(a * 100)}%, transparent)`;
  const hex = /^#([0-9a-f]{6})$/iu.exec(color)?.[1];
  if (!hex) return color;
  const n = Number.parseInt(hex, 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

function ink(theme: Theme, a: number): string {
  return theme.colorScheme === "dark"
    ? `rgba(255, 255, 255, ${a})`
    : `rgba(11, 18, 32, ${a})`;
}

const labelBase = (theme: Theme) => ({
  flex: 1,
  marginLeft: 4,
  marginRight: 10,
  fontSize: 13,
  fontFamily: theme.fontFamily.ui,
  color: theme.colors.foregroundMuted,
  opacity: 0,
  ...web({ transition: "opacity 160ms ease-out", whiteSpace: "nowrap" }),
});

const s = StyleSheet.create((theme) => ({
  // In-flow footprint: always the collapsed width unless pinned, so hovering never reflows.
  slot: { width: RAIL_COLLAPSED_WIDTH, zIndex: 40, elevation: 12 },
  slotPinned: { width: EXPANDED },
  rail: {
    position: "absolute",
    left: 0,
    top: 0,
    bottom: 0,
    width: RAIL_COLLAPSED_WIDTH,
    overflow: "hidden",
    gap: 4,
    paddingTop: 12,
    paddingBottom: 8,
    paddingHorizontal: 9,
    backgroundColor: theme.colors.surfaceSidebar,
    borderRightWidth: 1,
    borderRightColor: theme.colors.border,
    ...web({ transition: `width 200ms ${EASE}, box-shadow 200ms ease-out` }),
  },
  railClearControls: { paddingTop: 12 + WINDOW_CONTROLS_CLEARANCE },
  railOpen: { width: EXPANDED },
  railFloat: {
    borderRightColor: ink(theme, 0.14),
    shadowColor: "#000000",
    shadowOpacity: 0.55,
    shadowRadius: 24,
    shadowOffset: { width: 8, height: 0 },
    elevation: 16,
    ...web({
      boxShadow: `10px 0 28px rgba(0, 0, 0, ${
        theme.colorScheme === "dark" ? 0.55 : 0.16
      }), 1px 0 0 ${alpha(theme.colors.accentBright, 0.08)}`,
    }),
  },
  spacer: { flex: 1 },
  sep: {
    alignSelf: "stretch",
    height: 1,
    marginHorizontal: 6,
    marginVertical: 8,
    backgroundColor: theme.colors.border,
  },
  itemWrap: { alignSelf: "stretch" },
  press: web({ outlineStyle: "none" }),
  ri: {
    height: 40,
    flexDirection: "row",
    alignItems: "center",
    borderRadius: theme.borderRadius.lg,
    ...web({ transition: "background-color 120ms ease-out" }),
  },
  riHover: { backgroundColor: theme.colors.surfaceSidebarHover },
  riFocus: {
    borderWidth: 1,
    borderColor: alpha(theme.colors.accentBright, 0.45),
  },
  riOn: { backgroundColor: theme.colors.surfaceSidebarSelected },
  riDisabled: { opacity: 0.4 },
  icon: {
    width: 40,
    height: 40,
    alignItems: "center",
    justifyContent: "center",
  },
  label: labelBase(theme),
  labelActive: { color: theme.colors.foreground },
  labelOn: {
    opacity: 1,
    ...web({ transition: "opacity 200ms ease-out 60ms" }),
  },
  pin: { marginTop: 4 },
  brand: {
    height: 44,
    flexDirection: "row",
    alignItems: "center",
    marginBottom: 4,
  },
  brandT: {
    ...labelBase(theme),
    color: theme.colors.foreground,
    fontSize: 15,
    fontWeight: "600",
  },
  pinIn: { height: 28, flexDirection: "row", alignItems: "center" },
  pinT: { ...labelBase(theme), flex: 0, fontSize: 11.5 },
}));

const restTint = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const hoverTint = (theme: Theme) => ({ color: theme.colors.foreground });
const activeTint = (theme: Theme) => ({ color: theme.colors.foreground });

function TintedIcon({
  Icon,
  size,
  color = "",
}: {
  Icon: LucideIcon;
  size: number;
  color?: string;
}) {
  return <Icon size={size} strokeWidth={1.6} color={color} />;
}
const ThemedIcon = withUnistyles(TintedIcon);

function tintFor(on: boolean, hovered: boolean) {
  if (on) return activeTint;
  return hovered ? hoverTint : restTint;
}

/** The Work, Host and App groups minus what this device or host doesn't offer. */
function useShownRailGroups(): RailToolMeta[][] {
  const companionEnabled = useSettings((settings) => settings.companionEnabled);
  const pluginsVisible = usePluginsEntryVisible();
  return useMemo(
    () =>
      railGroups((id) => {
        if (id === "companion") return companionEnabled;
        if (id === "plugins") return pluginsVisible;
        return true;
      }),
    [companionEnabled, pluginsVisible]
  );
}

/**
 * Frogg Next's left rail: a 58px icon column that widens on hover intent or keyboard focus,
 * floating over the content; pinned, it takes its full width in flow. After a pick it folds
 * away until the pointer leaves or rests on another item. Styled with the sidebar's tokens.
 */
export const AppRail = memo(function AppRail() {
  const { t } = useTranslation();
  const hasTopLeftControls = useHasWindowChromeObstruction("top-left");
  const groups = useShownRailGroups();
  const { settings, updateSettings } = useAppSettings();
  const pinned = settings.railPinned;

  // Where each destination goes.
  const pathname = usePathname();
  const selection = useActiveWorkspaceSelection();
  const lastSelection = useLastWorkspaceSelection();
  // Desktop restores the open workspace at "/", where the root layout sees no route params.
  const onWorkspaceScreen =
    parseHostWorkspaceRouteFromPathname(pathname) !== null || pathname === "/";
  const workspace = selection ?? lastSelection;
  const projectId = useWorkspaceFields(
    workspace?.serverId ?? null,
    workspace?.workspaceId ?? null,
    (w) => w.projectId
  );
  const todosSupported = useSessionStore(
    (state) =>
      workspace !== null &&
      state.sessions[workspace.serverId]?.serverInfo?.features?.projectTodos ===
        true
  );
  const hosts = useHosts();
  const hostId = selection?.serverId ?? hosts[0]?.serverId ?? null;
  const explorerOpen = useWorkspaceLayoutStore(selectIsExplorerSidebarVisible);
  const [lastPanelTool, setLastPanelTool] = useState<RailPanelToolId | null>(
    null
  );
  const [hostsOpen, setHostsOpen] = useState(false);
  const closeHosts = useCallback(() => setHostsOpen(false), []);
  const active = resolveActiveRailTool({
    pathname,
    hasWorkspace: workspace !== null && onWorkspaceScreen,
    explorerOpen,
    lastPanelTool,
  });
  const dispatcher = useKeyboardActionDispatcher();
  const openCompanion = useCompanionStore((state) => state.open);
  const openAddProject = useOpenAddProject();

  const isEnabled = useCallback(
    (id: RailToolId) => {
      if (id === "tasks")
        return Boolean(workspace && projectId && todosSupported);
      return true;
    },
    [projectId, todosSupported, workspace]
  );

  const navigate = useCallback(
    (id: RailToolId) => {
      if (id === "scm") {
        if (workspace) {
          router.push(
            `/scm?server=${encodeURIComponent(
              workspace.serverId
            )}&workspace=${encodeURIComponent(workspace.workspaceId)}` as Href
          );
        } else {
          router.push("/scm" as Href);
        }
        return;
      }
      if (id === "prs") {
        router.push("/prs" as Href);
        return;
      }
      if (id === "files") {
        router.push("/files" as Href);
        return;
      }
      if (isRailPanelTool(id)) {
        if (!workspace) return;
        setLastPanelTool(id);
        const open = () =>
          dispatcher.dispatch({
            id: "workspace.tab.open",
            scope: "global",
            target: PANEL_TARGETS[id],
            placement: "supporting",
          });
        if (onWorkspaceScreen && open()) return;
        // Off the workspace (or its screen not ready): go back to it, then open the panel.
        router.navigate(
          buildHostWorkspaceRoute(
            workspace.serverId,
            workspace.workspaceId
          ) as Href
        );
        setTimeout(open, 400);
        return;
      }
      switch (id) {
        case "projects":
          router.push("/projects" as Href);
          return;
        case "addProject":
          openAddProject();
          return;
        case "sessions":
          // Back to the last active session; history only when there is none yet.
          router.push(
            (workspace
              ? buildHostWorkspaceRoute(
                  workspace.serverId,
                  workspace.workspaceId
                )
              : buildSessionsRoute()) as Href
          );
          return;
        case "search":
          router.push("/search" as Href);
          return;
        case "tasks":
          if (workspace && projectId) {
            router.push(
              buildProjectTodosRoute(workspace.serverId, projectId) as Href
            );
          }
          return;
        case "hosts":
          router.push(
            (hostId
              ? `/hosts?serverId=${encodeURIComponent(hostId)}`
              : "/hosts") as Href
          );
          return;
        case "archive":
          router.push("/archive" as Href);
          return;
        case "storage":
          router.push(
            (hostId
              ? `/storage?serverId=${encodeURIComponent(hostId)}`
              : "/storage") as Href
          );
          return;
        case "plugins":
          router.push("/plugins" as Href);
          return;
        case "companion":
          openCompanion();
          return;
        case "settings":
          router.push(buildSettingsRoute());
          return;
      }
    },
    [
      dispatcher,
      hostId,
      onWorkspaceScreen,
      openAddProject,
      openCompanion,
      projectId,
      workspace,
    ]
  );

  // Hover intent, fold-after-pick and keyboard focus, as Next's rail.
  const [hover, setHover] = useState(false);
  const [focus, setFocus] = useState(false);
  const [suppressed, setSuppressed] = useState(false);
  const picked = useRef<RailToolId | null>(null);
  const inside = useRef(false);
  // While the rail folds away, items slide under a still pointer; hover there is not intent.
  const closingUntil = useRef(0);
  const openTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const blurTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const dwellTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(
    () => () => {
      if (closeTimer.current) clearTimeout(closeTimer.current);
      if (openTimer.current) clearTimeout(openTimer.current);
      if (blurTimer.current) clearTimeout(blurTimer.current);
      if (dwellTimer.current) clearTimeout(dwellTimer.current);
    },
    []
  );
  const open = pinned || ((hover || focus) && !suppressed);

  const onEnter = useCallback(() => {
    if (closeTimer.current) {
      // Back inside before the close fired: nothing changed.
      clearTimeout(closeTimer.current);
      closeTimer.current = null;
      if (inside.current) return;
    }
    inside.current = true;
    if (openTimer.current) clearTimeout(openTimer.current);
    openTimer.current = setTimeout(
      () => setHover(true),
      Math.max(OPEN_DELAY, closingUntil.current - Date.now())
    );
  }, []);
  const onLeave = useCallback(() => {
    if (openTimer.current) clearTimeout(openTimer.current);
    if (closeTimer.current) clearTimeout(closeTimer.current);
    closeTimer.current = setTimeout(() => {
      closeTimer.current = null;
      inside.current = false;
      if (dwellTimer.current) clearTimeout(dwellTimer.current);
      setHover(false);
      setSuppressed(false);
      picked.current = null;
    }, CLOSE_DELAY);
  }, []);
  // One hover region: the rail element itself, which grows with the open panel. Native
  // pointerenter/leave don't fire when the pointer crosses between items inside it.
  const railRef = useRef<View>(null);
  useEffect(() => {
    if (!isWeb) return undefined;
    const el = railRef.current as unknown as HTMLElement | null;
    if (!el?.addEventListener) return undefined;
    const enter = (event: PointerEvent) => {
      if (event.pointerType !== "touch") onEnter();
    };
    const leave = (event: PointerEvent) => {
      if (event.pointerType !== "touch") onLeave();
    };
    el.addEventListener("pointerenter", enter);
    el.addEventListener("pointerleave", leave);
    return () => {
      el.removeEventListener("pointerenter", enter);
      el.removeEventListener("pointerleave", leave);
    };
  }, [onEnter, onLeave]);
  const onItemHover = useCallback((id: RailToolId) => {
    if (dwellTimer.current) clearTimeout(dwellTimer.current);
    if (picked.current === null || picked.current === id) return;
    // Sweeping across items on the way out is not intent; resting on one is.
    const wait = Math.max(REOPEN_DWELL, closingUntil.current - Date.now());
    dwellTimer.current = setTimeout(() => {
      picked.current = null;
      setSuppressed(false);
    }, wait);
  }, []);
  const onItemFocus = useCallback(() => {
    if (blurTimer.current) clearTimeout(blurTimer.current);
    // Mouse clicks focus too; only keyboard focus (pointer elsewhere) opens the rail.
    if (inside.current) return;
    setSuppressed(false);
    setFocus(true);
  }, []);
  const onItemBlur = useCallback(() => {
    if (blurTimer.current) clearTimeout(blurTimer.current);
    blurTimer.current = setTimeout(() => setFocus(false), 60);
  }, []);
  const onPick = useCallback(
    (id: RailToolId) => {
      // Stays open while the pointer is on it; it folds only when the pointer leaves.
      navigate(id);
      setFocus(false);
    },
    [navigate]
  );
  const togglePin = useCallback(() => {
    const next = !pinned;
    void updateSettings({ railPinned: next });
    if (!next) {
      closingUntil.current = Date.now() + CLOSE_MS;
      setSuppressed(true);
    }
  }, [pinned, updateSettings]);

  const items = (g: number) =>
    groups[g].map((tool) => (
      <RailItem
        key={tool.id}
        id={tool.id}
        label={t(tool.labelKey)}
        on={active === tool.id}
        open={open}
        kbd={focus}
        disabled={!isEnabled(tool.id)}
        onPick={onPick}
        onHover={onItemHover}
        onFocus={onItemFocus}
        onBlur={onItemBlur}
      />
    ));

  const goHome = useCallback(() => router.push("/projects" as Href), []);
  const pinLabel = t(pinned ? "rail.collapse" : "rail.keepOpen");
  const PinIcon = pinned ? PanelLeftClose : PanelLeftOpen;
  return (
    <View style={pinned ? [s.slot, s.slotPinned] : s.slot} testID="app-rail">
      <View
        ref={railRef}
        role="navigation"
        aria-label={t("rail.label")}
        style={[
          s.rail,
          hasTopLeftControls && s.railClearControls,
          open && s.railOpen,
          open && !pinned && s.railFloat,
        ]}
      >
        <Pressable
          onPress={goHome}
          accessibilityRole="link"
          accessibilityLabel={brand.name}
          testID="sidebar-brand-logo"
          style={[s.press, s.brand]}
        >
          <View style={s.icon}>
            <BrandLogo size={32} />
          </View>
          <Text style={[s.brandT, open && s.labelOn]} numberOfLines={1}>
            {brand.name}
          </Text>
        </Pressable>
        {items(0)}
        <View style={s.sep} />
        {items(1)}
        <View style={s.spacer} />
        {items(2)}
        <Pressable
          onPress={togglePin}
          accessibilityRole="button"
          accessibilityLabel={pinLabel}
          testID="app-rail-pin"
          style={[s.press, s.pin]}
        >
          {({ hovered }) => (
            <View style={s.pinIn}>
              <View style={s.icon}>
                <ThemedIcon
                  Icon={PinIcon}
                  size={15}
                  uniProps={hovered ? hoverTint : restTint}
                />
              </View>
              <Text style={[s.pinT, open && s.labelOn]} numberOfLines={1}>
                {pinLabel}
              </Text>
            </View>
          )}
        </Pressable>
      </View>
      <HostsDialog
        visible={hostsOpen}
        onClose={closeHosts}
        activeServerId={hostId}
      />
    </View>
  );
});

const RailItem = memo(function RailItem({
  id,
  label,
  on,
  open,
  kbd,
  disabled,
  onPick,
  onHover,
  onFocus,
  onBlur,
}: {
  id: RailToolId;
  label: string;
  on: boolean;
  open: boolean;
  kbd: boolean;
  disabled: boolean;
  onPick: (id: RailToolId) => void;
  onHover: (id: RailToolId) => void;
  onFocus: () => void;
  onBlur: () => void;
}) {
  const Icon = ICONS[id];
  const onPress = useCallback(() => onPick(id), [id, onPick]);
  const onHoverIn = useCallback(() => onHover(id), [id, onHover]);
  const a11y = useMemo(() => ({ selected: on, disabled }), [disabled, on]);
  const testID = RAIL_TEST_IDS[id] ?? `app-rail-${id}`;
  const renderItem = ({
    hovered,
    focused,
  }: PressableStateCallbackType & { hovered?: boolean; focused?: boolean }) => {
    const itemStyle: StyleProp<ViewStyle> = [
      s.ri,
      hovered && !disabled && s.riHover,
      on && s.riOn,
      kbd && focused && s.riFocus,
      disabled && s.riDisabled,
    ];
    return (
      <View style={itemStyle}>
        <View style={s.icon}>
          <ThemedIcon
            Icon={Icon}
            size={18}
            uniProps={tintFor(on, Boolean(hovered) && !disabled)}
          />
        </View>
        <Text
          style={[s.label, on && s.labelActive, open && s.labelOn]}
          numberOfLines={1}
        >
          {label}
        </Text>
      </View>
    );
  };
  return (
    <View style={s.itemWrap}>
      <Pressable
        onPress={onPress}
        onHoverIn={onHoverIn}
        onFocus={onFocus}
        onBlur={onBlur}
        disabled={disabled}
        accessibilityRole="button"
        accessibilityLabel={label}
        accessibilityState={a11y}
        testID={testID}
        nativeID={testID}
        style={s.press}
      >
        {renderItem}
      </Pressable>
    </View>
  );
});
