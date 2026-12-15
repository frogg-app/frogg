/**
 * The rail's Projects page: Frogg Next's project cards in the classic theme. A filter box, host
 * chips and Add project lead a grid of cards (name, path, branch and ahead/behind, session count,
 * New session, settings). Each card is one project placement on one host.
 */
import { useCallback, useMemo, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, type Href } from "expo-router";
import { FolderPlus, GitBranch, Plus, Settings } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { MenuHeader } from "@/components/headers/menu-header";
import { Button } from "@/components/ui/button";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { SearchField } from "@/components/ui/search-field";
import { useProjects } from "@/hooks/use-projects";
import { useOpenAddProject } from "@/hooks/use-open-add-project";
import { openProjectSettings } from "@/navigation/settings-navigation";
import { buildNewWorkspaceRoute } from "@/utils/host-routes";
import type { ProjectHostEntry, ProjectSummary } from "@/utils/projects";
import { mutedIconColorMapping } from "@/components/ui/icon-color";
import type { Theme } from "@/styles/theme";

const ThemedSettings = withUnistyles(Settings);
const ThemedGitBranch = withUnistyles(GitBranch);
const settingsIconMapping = (theme: Theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
});

function iconButtonStyle({ hovered }: { hovered?: boolean }) {
  return [styles.iconButton, hovered && styles.chipHovered];
}

interface Card {
  project: ProjectSummary;
  host: ProjectHostEntry;
}

export function ProjectsPageScreen() {
  const { t } = useTranslation();
  const { projects, hostErrors, isLoading } = useProjects();
  const openAddProject = useOpenAddProject();
  const [filter, setFilter] = useState("");
  const [hostFilter, setHostFilter] = useState<string | null>(null);

  const cards = useMemo<Card[]>(
    () => projects.flatMap((project) => project.hosts.map((host) => ({ project, host }))),
    [projects],
  );
  const hosts = useMemo(() => {
    const seen = new Map<string, string>();
    for (const { host } of cards) seen.set(host.serverId, host.serverName);
    return [...seen.entries()].map(([serverId, serverName]) => ({ serverId, serverName }));
  }, [cards]);
  const visible = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    return cards.filter(
      ({ host }) =>
        (hostFilter === null || host.serverId === hostFilter) &&
        (!needle ||
          host.projectName.toLowerCase().includes(needle) ||
          host.repoRoot.toLowerCase().includes(needle)),
    );
  }, [cards, filter, hostFilter]);

  const handleAdd = useCallback(
    () => openAddProject(hostFilter ?? undefined),
    [hostFilter, openAddProject],
  );

  let body;
  if (isLoading && cards.length === 0) {
    body = (
      <View style={styles.centered}>
        <LoadingSpinner size="large" color={styles.muted.color} />
      </View>
    );
  } else if (cards.length === 0) {
    body = (
      <View style={styles.centered}>
        <Text style={styles.muted}>{t("projectsPage.empty")}</Text>
      </View>
    );
  } else if (visible.length === 0) {
    body = (
      <View style={styles.centered}>
        <Text style={styles.muted}>{t("projectsPage.noMatches")}</Text>
      </View>
    );
  } else {
    body = (
      <View style={styles.grid}>
        {visible.map(({ project, host }) => (
          <ProjectCard key={`${host.serverId}:${host.projectId}`} project={project} host={host} />
        ))}
      </View>
    );
  }

  return (
    <View style={styles.container} testID="projects-page">
      <MenuHeader title={t("projectsPage.title")} />
      <ScrollView contentContainerStyle={styles.content}>
        <View style={styles.toolbar}>
          <View style={styles.search}>
            <SearchField
              value={filter}
              onChangeText={setFilter}
              placeholder={t("projectsPage.filterPlaceholder")}
              clearAccessibilityLabel={t("projectsPage.clearFilter")}
              testID="projects-page-filter"
            />
          </View>
          {hosts.length > 1 ? (
            <View style={styles.chips}>
              <Chip
                label={t("projectsPage.allHosts")}
                active={hostFilter === null}
                value={null}
                onSelect={setHostFilter}
              />
              {hosts.map((host) => (
                <Chip
                  key={host.serverId}
                  label={host.serverName}
                  active={hostFilter === host.serverId}
                  value={host.serverId}
                  onSelect={setHostFilter}
                />
              ))}
            </View>
          ) : null}
          <Button
            variant="default"
            size="sm"
            leftIcon={FolderPlus}
            onPress={handleAdd}
            testID="projects-page-add"
          >
            {t("projectsPage.addProject")}
          </Button>
        </View>
        {hostErrors.map((error) => (
          <Text key={error.serverId} style={styles.error}>
            {t("settings.projectList.hostLoadFailed", {
              hostName: error.serverName,
              message: error.message,
            })}
          </Text>
        ))}
        {body}
      </ScrollView>
    </View>
  );
}

function Chip({
  label,
  active,
  value,
  onSelect,
}: {
  label: string;
  active: boolean;
  value: string | null;
  onSelect: (value: string | null) => void;
}) {
  const handlePress = useCallback(() => onSelect(value), [onSelect, value]);
  const accessibilityState = useMemo(() => ({ selected: active }), [active]);
  const chipStyle = useCallback(
    ({ hovered }: { hovered?: boolean }) => [
      styles.chip,
      active && styles.chipActive,
      hovered && !active && styles.chipHovered,
    ],
    [active],
  );
  return (
    <Pressable
      onPress={handlePress}
      accessibilityRole="button"
      accessibilityState={accessibilityState}
      style={chipStyle}
    >
      <Text style={[styles.chipText, active && styles.chipTextActive]} numberOfLines={1}>
        {label}
      </Text>
    </Pressable>
  );
}

function ProjectCard({ project, host }: Card) {
  const { t } = useTranslation();
  const git = host.gitRuntime;
  const branch = git?.currentBranch ?? null;
  const ahead = git?.aheadBehind?.ahead ?? git?.aheadOfOrigin ?? 0;
  const behind = git?.aheadBehind?.behind ?? git?.behindOfOrigin ?? 0;
  const active = host.workspaces.filter((ws) => ws.status !== "done").length;

  const handleNew = useCallback(() => {
    router.push(
      buildNewWorkspaceRoute({ serverId: host.serverId, projectId: host.projectId }) as Href,
    );
  }, [host.projectId, host.serverId]);
  const handleSettings = useCallback(
    () => openProjectSettings(host.serverId, host.projectId),
    [host.projectId, host.serverId],
  );

  return (
    <View style={styles.card} testID={`projects-page-card-${project.viewKey}`}>
      <View style={styles.cardHead}>
        <Text style={styles.cardTitle} numberOfLines={1}>
          {host.projectName}
        </Text>
        <Pressable
          onPress={handleSettings}
          accessibilityRole="button"
          accessibilityLabel={t("settings.projectList.editProject", {
            projectName: host.projectName,
          })}
          style={iconButtonStyle}
        >
          <ThemedSettings uniProps={settingsIconMapping} />
        </Pressable>
      </View>
      <Text style={styles.path} numberOfLines={1}>
        {host.repoRoot}
      </Text>
      <View style={styles.meta}>
        {branch ? (
          <View style={styles.metaItem}>
            <ThemedGitBranch size={12} uniProps={mutedIconColorMapping} />
            <Text style={styles.metaText} numberOfLines={1}>
              {branch}
            </Text>
            {ahead > 0 ? <Text style={styles.ahead}>{`+${ahead}`}</Text> : null}
            {behind > 0 ? <Text style={styles.behind}>{`-${behind}`}</Text> : null}
          </View>
        ) : null}
        <Text style={styles.metaText}>
          {t("projectsPage.sessions", { count: host.workspaceCount })}
        </Text>
        {active > 0 && active !== host.workspaceCount ? (
          <Text style={styles.metaText}>{t("projectsPage.active", { count: active })}</Text>
        ) : null}
        <Text style={[styles.metaText, !host.isOnline && styles.offline]} numberOfLines={1}>
          {host.serverName}
        </Text>
      </View>
      <View style={styles.cardActions}>
        <Button
          variant="secondary"
          size="sm"
          leftIcon={Plus}
          onPress={handleNew}
          disabled={!host.isOnline}
        >
          {t("projectsPage.newSession")}
        </Button>
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  content: { padding: theme.spacing[6], gap: theme.spacing[4] },
  toolbar: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    gap: theme.spacing[3],
  },
  search: { flexGrow: 1, flexBasis: 220, maxWidth: 420 },
  chips: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[1.5], flexGrow: 1 },
  chip: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.full,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  chipActive: { backgroundColor: theme.colors.surface3, borderColor: theme.colors.borderAccent },
  chipHovered: { backgroundColor: theme.colors.surface2 },
  chipText: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  chipTextActive: { color: theme.colors.foreground },
  grid: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[3] },
  card: {
    flexGrow: 1,
    flexBasis: 280,
    maxWidth: 420,
    padding: theme.spacing[4],
    gap: theme.spacing[2],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  cardHead: { flexDirection: "row", alignItems: "center", gap: theme.spacing[2] },
  cardTitle: {
    flex: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
  },
  iconButton: { padding: theme.spacing[1], borderRadius: theme.borderRadius.md },
  path: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  meta: { flexDirection: "row", flexWrap: "wrap", alignItems: "center", gap: theme.spacing[3] },
  metaItem: { flexDirection: "row", alignItems: "center", gap: theme.spacing[1] },
  metaText: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  ahead: { color: theme.colors.palette.green[400], fontSize: theme.fontSize.sm },
  behind: { color: theme.colors.palette.red[300], fontSize: theme.fontSize.sm },
  offline: { opacity: 0.5 },
  cardActions: { flexDirection: "row", marginTop: theme.spacing[1] },
  centered: { alignItems: "center", justifyContent: "center", padding: theme.spacing[12] },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.base },
  error: { color: theme.colors.palette.red[300], fontSize: theme.fontSize.sm },
}));
