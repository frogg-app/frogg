import { router, usePathname, type Href } from "expo-router";
import {
  Bot,
  CircleGauge,
  Files,
  FolderGit2,
  FolderOpen,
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
import { openPluginsModal } from "@/plugins/modal-store";
import { useHosts } from "@/runtime/host-runtime";
import { useActiveWorkspaceSelection } from "@/stores/navigation-active-workspace-store";
import { useKeyboardShortcutsStore } from "@/stores/keyboard-shortcuts-store";
import { usePanelStore } from "@/stores/panel-store";
import { useSessionStore } from "@/stores/session-store";
import { useWorkspaceFields } from "@/stores/session-store-hooks";
import {
  selectIsExplorerSidebarVisible,
  useWorkspaceLayoutStore,
} from "@/stores/workspace-layout-store";
import type { Theme } from "@/styles/theme";
import { useHasWindowChromeObstruction } from "@/utils/desktop-window";
import {
  buildOpenProjectRoute,
  buildProjectTodosRoute,
  buildSessionsRoute,
  buildSettingsHostRoute,
  buildSettingsHostSectionRoute,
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
  sessions: Layers,
  search: Search,
  files: Files,
  scm: FolderGit2,
  prs: GitPullRequest,
  tasks: ListChecks,
  hosts: Server,
  usage: CircleGauge,
  storage: HardDrive,
  plugins: Puzzle,
  companion: Bot,
  settings: Settings,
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
  if (isWeb) return `color-mix(in srgb, ${color} ${Math.round(a * 100)}%, transparent)`;
  const hex = /^#([0-9a-f]{6})$/iu.exec(color)?.[1];
  if (!hex) return color;
  const n = Number.parseInt(hex, 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

function ink(theme: Theme, a: number): string {
  return theme.colorScheme === "dark" ? `rgba(255, 255, 255, ${a})` : `rgba(11, 18, 32, ${a})`;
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
      boxShadow: `10px 0 28px rgba(0, 0, 0, ${theme.colorScheme === "dark" ? 0.55 : 0.16}), 1px 0 0 ${alpha(theme.colors.accentBright, 0.08)}`,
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
  riFocus: { borderWidth: 1, borderColor: alpha(theme.colors.accentBright, 0.45) },
  riOn: { backgroundColor: theme.colors.surfaceSidebarSelected },
  riDisabled: { opacity: 0.4 },
  icon: { width: 40, height: 40, alignItems: "center", justifyContent: "center" },
  label: labelBase(theme),
  labelActive: { color: theme.colors.foreground },
  labelOn: { opacity: 1, ...web({ transition: "opacity 200ms ease-out 60ms" }) },
  pin: { marginTop: 4 },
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
    [companionEnabled, pluginsVisible],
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
  const isWorkspaceRoute = parseHostWorkspaceRouteFromPathname(pathname) !== null;
  const workspace = isWorkspaceRoute ? selection : null;
  const projectId = useWorkspaceFields(
    workspace?.serverId ?? null,
    workspace?.workspaceId ?? null,
    (w) => w.projectId,
  );
  const todosSupported = useSessionStore(
    (state) =>
      workspace !== null &&
      state.sessions[workspace.serverId]?.serverInfo?.features?.projectTodos === true,
  );
  const hosts = useHosts();
  const hostId = selection?.serverId ?? hosts[0]?.serverId ?? null;
  const explorerOpen = useWorkspaceLayoutStore(selectIsExplorerSidebarVisible);
  const [lastPanelTool, setLastPanelTool] = useState<RailPanelToolId | null>(null);
  const active = resolveActiveRailTool({
    pathname,
    isWorkspaceRoute,
    explorerOpen,
    lastPanelTool,
  });
  const dispatcher = useKeyboardActionDispatcher();
  const setCommandCenterOpen = useKeyboardShortcutsStore((state) => state.setCommandCenterOpen);
  const openCompanion = useCompanionStore((state) => state.open);

  const isEnabled = useCallback(
    (id: RailToolId) => {
      if (id === "tasks") return Boolean(workspace && projectId && todosSupported);
      if (id === "files" || id === "scm" || id === "prs") return workspace !== null;
      return true;
    },
    [projectId, todosSupported, workspace],
  );

  const navigate = useCallback(
    (id: RailToolId) => {
      if (isRailPanelTool(id)) {
        setLastPanelTool(id);
        dispatcher.dispatch({
          id: "workspace.tab.open",
          scope: "global",
          target: PANEL_TARGETS[id],
          placement: "supporting",
        });
        return;
      }
      switch (id) {
        case "projects":
          usePanelStore.getState().openDesktopAgentList();
          router.push(buildOpenProjectRoute());
          return;
        case "sessions":
          router.push(buildSessionsRoute());
          return;
        case "search":
          setCommandCenterOpen(true);
          return;
        case "tasks":
          if (workspace && projectId) {
            router.push(buildProjectTodosRoute(workspace.serverId, projectId) as Href);
          }
          return;
        case "hosts":
          router.push((hostId ? buildSettingsHostRoute(hostId) : buildSettingsRoute()) as Href);
          return;
        case "usage":
        case "storage":
          router.push(
            (hostId
              ? buildSettingsHostSectionRoute(hostId, id === "usage" ? "providers" : "resources")
              : buildSettingsRoute()) as Href,
          );
          return;
        case "plugins":
          openPluginsModal();
          return;
        case "companion":
          openCompanion();
          return;
        case "settings":
          router.push(buildSettingsRoute());
          return;
      }
    },
    [dispatcher, hostId, openCompanion, projectId, setCommandCenterOpen, workspace],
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
  useEffect(
    () => () => {
      if (openTimer.current) clearTimeout(openTimer.current);
      if (blurTimer.current) clearTimeout(blurTimer.current);
      if (dwellTimer.current) clearTimeout(dwellTimer.current);
    },
    [],
  );
  const open = pinned || ((hover || focus) && !suppressed);

  const onEnter = useCallback(() => {
    inside.current = true;
    if (openTimer.current) clearTimeout(openTimer.current);
    openTimer.current = setTimeout(
      () => setHover(true),
      Math.max(OPEN_DELAY, closingUntil.current - Date.now()),
    );
  }, []);
  const onLeave = useCallback(() => {
    inside.current = false;
    if (openTimer.current) clearTimeout(openTimer.current);
    if (dwellTimer.current) clearTimeout(dwellTimer.current);
    setHover(false);
    setSuppressed(false);
    picked.current = null;
  }, []);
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
      navigate(id);
      picked.current = id;
      if (!pinned) closingUntil.current = Date.now() + CLOSE_MS;
      setSuppressed(true);
      setFocus(false);
    },
    [navigate, pinned],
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

  const pinLabel = t(pinned ? "rail.collapse" : "rail.keepOpen");
  const PinIcon = pinned ? PanelLeftClose : PanelLeftOpen;
  return (
    <View style={pinned ? [s.slot, s.slotPinned] : s.slot} testID="app-rail">
      <Pressable
        role="navigation"
        accessible={false}
        focusable={false}
        aria-label={t("rail.label")}
        style={[
          s.rail,
          hasTopLeftControls && s.railClearControls,
          open && s.railOpen,
          open && !pinned && s.railFloat,
        ]}
        onHoverIn={onEnter}
        onHoverOut={onLeave}
      >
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
                <ThemedIcon Icon={PinIcon} size={15} uniProps={hovered ? hoverTint : restTint} />
              </View>
              <Text style={[s.pinT, open && s.labelOn]} numberOfLines={1}>
                {pinLabel}
              </Text>
            </View>
          )}
        </Pressable>
      </Pressable>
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
        testID={`app-rail-${id}`}
        style={s.press}
      >
        {({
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
              <Text style={[s.label, on && s.labelActive, open && s.labelOn]} numberOfLines={1}>
                {label}
              </Text>
            </View>
          );
        }}
      </Pressable>
    </View>
  );
});
