import { useCallback, useMemo } from "react";
import { Platform, Pressable, Text, View, type PressableStateCallbackType } from "react-native";
import { router, type Href } from "expo-router";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight, ListChecks, Play, Plus } from "lucide-react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { useSessionStore } from "@/stores/session-store";
import type { Theme } from "@/styles/theme";
import {
  buildNewWorkspaceRoute,
  buildProjectSettingsRoute,
  buildProjectTodosRoute,
} from "@/utils/host-routes";
import { getStatusDotColor } from "@/utils/status-dot-color";
import type { SidebarStateBucket } from "@/utils/sidebar-agent-state";
import { projectHue, projectInitial } from "./hue";

/** Where a project's new session starts: one of its hosts and the project's root there. */
export interface ProjectFirstTarget {
  serverId: string;
  projectId: string;
  iconWorkingDir: string;
}

const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const ThemedChevronDown = withUnistyles(ChevronDown);
const ThemedChevronRight = withUnistyles(ChevronRight);
const ThemedPlus = withUnistyles(Plus);
const ThemedPlay = withUnistyles(Play);
const ThemedListChecks = withUnistyles(ListChecks);
const newSessionIcon = <ThemedPlus size={14} uniProps={mutedColor} />;
const scriptsIcon = <ThemedPlay size={14} uniProps={mutedColor} />;
const todosIcon = <ThemedListChecks size={14} uniProps={mutedColor} />;

function navigateToNewSession(target: ProjectFirstTarget, displayName: string) {
  router.navigate(
    buildNewWorkspaceRoute({
      serverId: target.serverId,
      sourceDirectory: target.iconWorkingDir,
      displayName,
      projectId: target.projectId,
    }) as Href,
  );
}

const schemeMapping = (theme: Theme) => ({ scheme: theme.colorScheme });

/** The project's first letter on a chamfered tile in its hue. */
export const ProjectFirstAvatar = withUnistyles(AvatarTile, schemeMapping);

function AvatarTile({
  name,
  size = 20,
  scheme = "dark",
}: {
  name: string;
  size?: number;
  scheme?: "light" | "dark";
}) {
  const hue = projectHue(name, scheme);
  const cut = Math.round(size / 4);
  const tileStyle = useMemo(
    () => [
      styles.avatar,
      {
        width: size,
        height: size,
        // 16% of the hue, as the Frogg Next avatar.
        backgroundColor: `${hue}29`,
      },
      Platform.OS === "web"
        ? ({
            clipPath: `polygon(${cut}px 0, calc(100% - ${cut}px) 0, 100% ${cut}px, 100% calc(100% - ${cut}px), calc(100% - ${cut}px) 100%, ${cut}px 100%, 0 calc(100% - ${cut}px), 0 ${cut}px)`,
          } as object)
        : { borderRadius: cut },
    ],
    [cut, hue, size],
  );
  const letterStyle = useMemo(
    () => [styles.avatarLetter, { color: hue, fontSize: Math.round(size * 0.55) }],
    [hue, size],
  );
  return (
    <View style={tileStyle} aria-hidden>
      <Text style={letterStyle}>{projectInitial(name)}</Text>
    </View>
  );
}

/** Header lead: an always-visible chevron, the avatar, and a dot when a collapsed project needs a look. */
export function ProjectFirstLeading({
  displayName,
  chevron,
  statusBucket,
}: {
  displayName: string;
  chevron: "expand" | "collapse" | null;
  statusBucket: SidebarStateBucket | null;
}) {
  const dotMapping = useCallback(
    (theme: Theme) => ({
      color: statusBucket ? getStatusDotColor({ theme, bucket: statusBucket }) : null,
    }),
    [statusBucket],
  );
  const Chevron = chevron === "expand" ? ThemedChevronRight : ThemedChevronDown;
  return (
    <View style={styles.leading}>
      <View style={styles.chevronSlot}>
        {chevron ? <Chevron size={13} uniProps={mutedColor} /> : null}
      </View>
      <View>
        <ProjectFirstAvatar name={displayName} />
        {statusBucket ? <ThemedStatusDot uniProps={dotMapping} /> : null}
      </View>
    </View>
  );
}

function StatusDot({ color }: { color?: string | null }) {
  const style = useMemo(
    () => [styles.statusDot, { backgroundColor: color ?? "transparent" }],
    [color],
  );
  return <View style={style} />;
}

const ThemedStatusDot = withUnistyles(StatusDot);

export function ProjectFirstCount({ count }: { count: number }) {
  return <Text style={styles.count}>{count}</Text>;
}

function addButtonStyle({ hovered = false }: PressableStateCallbackType & { hovered?: boolean }) {
  return [styles.addButton, hovered && styles.addButtonHovered];
}

/** The header's + : the project's own actions, New session first. */
export function ProjectFirstAddMenu({
  projectViewKey,
  displayName,
  newSessionTarget,
  settingsTarget,
  emphasized,
  onBeforeNavigate,
}: {
  projectViewKey: string;
  displayName: string;
  newSessionTarget: ProjectFirstTarget | null;
  settingsTarget: { serverId: string; projectId: string } | null;
  emphasized: boolean;
  onBeforeNavigate?: () => void;
}) {
  const { t } = useTranslation();
  const todosSupported = useSessionStore(
    (state) =>
      settingsTarget !== null &&
      state.sessions[settingsTarget.serverId]?.serverInfo?.features?.projectTodos === true,
  );
  const handleNewSession = useCallback(() => {
    if (!newSessionTarget) return;
    onBeforeNavigate?.();
    navigateToNewSession(newSessionTarget, displayName);
  }, [displayName, newSessionTarget, onBeforeNavigate]);
  const handleScripts = useCallback(() => {
    if (!settingsTarget) return;
    router.navigate(buildProjectSettingsRoute(settingsTarget.serverId, settingsTarget.projectId));
  }, [settingsTarget]);
  const handleTodos = useCallback(() => {
    if (!settingsTarget) return;
    router.navigate(buildProjectTodosRoute(settingsTarget.serverId, settingsTarget.projectId));
  }, [settingsTarget]);
  if (!newSessionTarget && !settingsTarget) return null;
  return (
    <View style={emphasized ? null : styles.addButtonQuiet}>
      <DropdownMenu compactMode="sheet">
        <DropdownMenuTrigger
          hitSlop={8}
          style={addButtonStyle}
          accessibilityLabel={t("projectFirst.actions")}
          testID={`project-first-actions-${projectViewKey}`}
        >
          <ThemedPlus size={14} uniProps={mutedColor} />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" width={220} sheetTitle={displayName}>
          {newSessionTarget ? (
            <DropdownMenuItem
              testID={`project-first-new-session-${projectViewKey}`}
              leading={newSessionIcon}
              onSelect={handleNewSession}
            >
              {t("projectFirst.newSession")}
            </DropdownMenuItem>
          ) : null}
          {settingsTarget ? (
            <DropdownMenuItem
              testID={`project-first-scripts-${projectViewKey}`}
              leading={scriptsIcon}
              onSelect={handleScripts}
            >
              {t("projectFirst.scripts")}
            </DropdownMenuItem>
          ) : null}
          {settingsTarget && todosSupported ? (
            <DropdownMenuItem
              testID={`project-first-todos-${projectViewKey}`}
              leading={todosIcon}
              onSelect={handleTodos}
            >
              {t("sidebar.project.actions.openTodos")}
            </DropdownMenuItem>
          ) : null}
        </DropdownMenuContent>
      </DropdownMenu>
    </View>
  );
}

function emptyRowStyle({ hovered = false }: PressableStateCallbackType & { hovered?: boolean }) {
  return [styles.emptyRow, hovered && styles.emptyRowHovered];
}

/** A project with no sessions keeps its place: a quiet row that starts its first one. */
export function ProjectFirstEmptyRow({
  projectViewKey,
  displayName,
  target,
  onBeforeNavigate,
}: {
  projectViewKey: string;
  displayName: string;
  target: ProjectFirstTarget | null;
  onBeforeNavigate?: () => void;
}) {
  const { t } = useTranslation();
  const handlePress = useCallback(() => {
    if (!target) return;
    onBeforeNavigate?.();
    navigateToNewSession(target, displayName);
  }, [displayName, onBeforeNavigate, target]);
  return (
    <Pressable
      accessibilityRole="button"
      disabled={!target}
      onPress={handlePress}
      style={emptyRowStyle}
      testID={`project-first-empty-${projectViewKey}`}
    >
      {({ hovered }) => (
        <>
          <Text style={hovered ? styles.emptyTitleHovered : styles.emptyTitle} numberOfLines={1}>
            {t("projectFirst.noSessions")}
          </Text>
          <Text style={styles.emptyHint} numberOfLines={1}>
            {t("projectFirst.noSessionsHint")}
          </Text>
        </>
      )}
    </Pressable>
  );
}

const styles = StyleSheet.create((theme) => ({
  avatar: {
    alignItems: "center",
    justifyContent: "center",
    flexShrink: 0,
  },
  avatarLetter: {
    fontWeight: "600",
    lineHeight: undefined,
  },
  leading: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    flexShrink: 0,
  },
  chevronSlot: {
    width: 13,
    alignItems: "center",
    justifyContent: "center",
  },
  statusDot: {
    position: "absolute",
    right: -2,
    bottom: -2,
    width: 7,
    height: 7,
    borderRadius: 4,
    borderWidth: 1,
    borderColor: theme.colors.surfaceSidebar,
  },
  count: {
    color: theme.colors.foregroundMuted,
    fontFamily: theme.fontFamily.mono,
    fontSize: theme.fontSize.sm,
    flexShrink: 0,
    marginLeft: theme.spacing[1],
  },
  addButton: {
    width: 24,
    height: 24,
    borderRadius: theme.borderRadius.md,
    alignItems: "center",
    justifyContent: "center",
  },
  addButtonHovered: {
    backgroundColor: theme.colors.surface2,
  },
  addButtonQuiet: {
    opacity: 0.55,
  },
  emptyRow: {
    paddingTop: theme.spacing[1],
    paddingBottom: theme.spacing[2],
    // Lines the text up under the project name: chevron + gap + avatar + gap.
    paddingLeft: theme.spacing[2] + 13 + theme.spacing[1] + 20 + theme.spacing[2],
    paddingRight: theme.spacing[2],
    gap: 2,
    borderRadius: theme.borderRadius.lg,
    userSelect: "none",
  },
  emptyRowHovered: {
    backgroundColor: theme.colors.surface1,
  },
  emptyTitle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  emptyTitleHovered: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  emptyHint: {
    color: theme.colors.foregroundMuted,
    opacity: 0.7,
    fontSize: theme.fontSize.sm,
  },
}));
