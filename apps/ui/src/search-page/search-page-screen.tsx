/**
 * Search page (rail "Search"): sessions by title, branch or project on the left, and a
 * "Start something" pane on the right. Reuses the history search, AgentList rows and the
 * existing add-project, import, providers, pairing and new-chat flows.
 */
import { useCallback, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { router, type Href } from "expo-router";
import { useTranslation } from "react-i18next";
import { ArrowUp, Plus, Smartphone, Upload, Zap } from "lucide-react-native";
import { MenuHeader } from "@/components/headers/menu-header";
import { AgentList } from "@/components/agent-list";
import { SearchField } from "@/components/ui/search-field";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { Button } from "@/components/ui/button";
import { ImportSessionSheet } from "@/components/import-session-sheet";
import { PairDeviceModal } from "@/desktop/components/pair-device-modal";
import { useAgentHistory } from "@/hooks/use-agent-history";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { useOpenAddProject } from "@/hooks/use-open-add-project";
import { useOpenProject } from "@/hooks/use-open-project";
import { useLocalDaemonServerId } from "@/hooks/use-is-local-daemon";
import { useHostChooser } from "@/hosts/host-chooser";
import { useHostRuntimeClient, useHosts } from "@/runtime/host-runtime";
import { useIsCompactFormFactor } from "@/constants/layout";
import { mutedIconColorMapping } from "@/components/ui/icon-color";
import type { Theme } from "@/styles/theme";
import {
  buildHostAgentDetailRoute,
  buildNewChatRoute,
  buildSettingsHostSectionRoute,
} from "@/utils/host-routes";

const SEARCH_DEBOUNCE_MS = 200;
const HISTORY_FILTER = { includeArchived: true };

const ThemedLoadingSpinner = withUnistyles(LoadingSpinner);
const ThemedArrowUp = withUnistyles(ArrowUp);
const ThemedPlus = withUnistyles(Plus);
const ThemedUpload = withUnistyles(Upload);
const ThemedZap = withUnistyles(Zap);
const ThemedSmartphone = withUnistyles(Smartphone);
const accentForegroundColorMapping = (theme: Theme) => ({
  color: theme.colors.accentForeground,
});

function cardStyle({ hovered }: { hovered?: boolean }) {
  return [styles.card, hovered && styles.cardHovered];
}

function askBoxStyle({ hovered }: { hovered?: boolean }) {
  return [styles.askBox, hovered && styles.cardHovered];
}

export function SearchPageScreen() {
  const { t } = useTranslation();
  const isCompact = useIsCompactFormFactor();
  return (
    <View style={styles.container} testID="search-page">
      <MenuHeader title={t("searchPage.title")} />
      <View style={[styles.body, isCompact && styles.bodyCompact]}>
        <SessionSearchColumn compact={isCompact} />
        {isCompact ? null : <StartSomethingPane />}
      </View>
    </View>
  );
}

function SessionSearchColumn({ compact }: { compact: boolean }) {
  const { t } = useTranslation();
  const [input, setInput] = useState("");
  const search = useDebouncedValue(input, SEARCH_DEBOUNCE_MS).trim();
  const {
    agents,
    isInitialLoad,
    isError,
    isSearchSupported,
    searchMatchesByAgentKey,
    hostErrors,
    refreshAll,
  } = useAgentHistory({ serverId: null, search, filter: HISTORY_FILTER });
  const isSearching = isSearchSupported && search.length > 0;
  const clear = useCallback(() => setInput(""), []);
  const retry = useCallback(() => void refreshAll(), [refreshAll]);

  let list;
  if (isInitialLoad) {
    list = (
      <View style={styles.centered}>
        <ThemedLoadingSpinner size="large" uniProps={mutedIconColorMapping} />
      </View>
    );
  } else if (isError && agents.length === 0) {
    list = (
      <View style={styles.centered}>
        <Text style={styles.muted}>{t("searchPage.loadFailed")}</Text>
        <Button variant="ghost" onPress={retry}>
          {t("searchPage.retry")}
        </Button>
      </View>
    );
  } else if (agents.length === 0 && hostErrors.length > 0) {
    // The host load error above already explains the empty list.
    list = null;
  } else if (agents.length === 0) {
    list = (
      <View style={styles.centered} testID="search-page-empty">
        <Text style={styles.muted}>
          {isSearching ? t("searchPage.noMatches") : t("searchPage.empty")}
        </Text>
      </View>
    );
  } else {
    list = (
      <AgentList
        agents={agents}
        showCheckoutInfo={false}
        showAttentionIndicator={false}
        showHostColumn
        searchMatchesByAgentKey={isSearching ? searchMatchesByAgentKey : undefined}
        flat
      />
    );
  }

  return (
    <View style={[styles.listColumn, compact && styles.listColumnCompact]}>
      <View style={styles.searchRow}>
        <SearchField
          value={input}
          onChangeText={setInput}
          placeholder={t("searchPage.placeholder")}
          clearAccessibilityLabel={t("searchPage.clear")}
          testID="search-page-input"
          clearTestID="search-page-clear"
        />
        <Text style={styles.hint}>{t("searchPage.scopeHint")}</Text>
        {hostErrors.map((error) => (
          <Text key={error.serverId} style={styles.error} testID="search-page-host-error">
            {t("sessions.hostLoadFailed", { host: error.serverName })}
          </Text>
        ))}
      </View>
      {isSearching && agents.length === 0 ? (
        <View style={styles.centered}>
          <Button variant="ghost" onPress={clear}>
            {t("searchPage.clear")}
          </Button>
        </View>
      ) : null}
      {list}
    </View>
  );
}

function StartSomethingPane() {
  const { t } = useTranslation();
  const hosts = useHosts();
  const chooseHost = useHostChooser();
  const openAddProject = useOpenAddProject();
  const localServerId = useLocalDaemonServerId();
  const [importServerId, setImportServerId] = useState<string | null>(null);
  const importClient = useHostRuntimeClient(importServerId ?? "");
  const openImportedProject = useOpenProject(importServerId);
  const [importOpen, setImportOpen] = useState(false);
  const [pairOpen, setPairOpen] = useState(false);
  const chatHostId = localServerId ?? hosts[0]?.serverId ?? null;

  const onAddProject = useCallback(() => openAddProject(), [openAddProject]);
  const onImport = useCallback(() => {
    chooseHost({
      title: t("openProject.chooseHost.importSession"),
      onChooseHost: (serverId) => {
        setImportServerId(serverId);
        setImportOpen(true);
      },
    });
  }, [chooseHost, t]);
  const onImported = useCallback(
    (agent: { id: string; cwd: string }) => {
      if (!importServerId) return;
      void (async () => {
        const result = await openImportedProject(agent.cwd);
        if (result.ok) router.push(buildHostAgentDetailRoute(importServerId, agent.id) as Href);
      })();
    },
    [importServerId, openImportedProject],
  );
  const onProviders = useCallback(() => {
    chooseHost({
      title: t("openProject.chooseHost.setupProviders"),
      onChooseHost: (serverId) =>
        router.push(buildSettingsHostSectionRoute(serverId, "providers") as Href),
    });
  }, [chooseHost, t]);
  const onPair = useCallback(() => setPairOpen(true), []);
  const closePair = useCallback(() => setPairOpen(false), []);
  const closeImport = useCallback(() => setImportOpen(false), []);
  const onAsk = useCallback(() => {
    if (chatHostId) router.push(buildNewChatRoute(chatHostId) as Href);
  }, [chatHostId]);

  return (
    <ScrollView style={styles.pane} contentContainerStyle={styles.paneContent}>
      <Text style={styles.paneTitle}>{t("searchPage.start.title")}</Text>
      <View style={styles.cards}>
        <StartCard
          icon={ThemedPlus}
          title={t("searchPage.start.addProject.title")}
          description={t("searchPage.start.addProject.description")}
          onPress={onAddProject}
          testID="search-page-add-project"
        />
        <StartCard
          icon={ThemedUpload}
          title={t("searchPage.start.import.title")}
          description={t("searchPage.start.import.description")}
          onPress={onImport}
          testID="search-page-import"
        />
        <StartCard
          icon={ThemedZap}
          title={t("searchPage.start.providers.title")}
          description={t("searchPage.start.providers.description")}
          onPress={onProviders}
          testID="search-page-providers"
        />
        <StartCard
          icon={ThemedSmartphone}
          title={t("searchPage.start.pair.title")}
          description={t("searchPage.start.pair.description")}
          onPress={onPair}
          testID="search-page-pair"
        />
      </View>
      <View style={styles.askBlock}>
        <Text style={styles.hint}>{t("searchPage.ask.eyebrow")}</Text>
        <Text style={styles.askTitle}>{t("searchPage.ask.title")}</Text>
        <Pressable
          onPress={onAsk}
          disabled={!chatHostId}
          accessibilityRole="button"
          style={askBoxStyle}
          testID="search-page-ask"
        >
          <Text style={styles.muted}>{t("searchPage.ask.placeholder")}</Text>
          <View style={styles.askSend}>
            <ThemedArrowUp size={14} uniProps={accentForegroundColorMapping} />
          </View>
        </Pressable>
      </View>
      <PairDeviceModal
        serverId={localServerId ?? ""}
        visible={pairOpen}
        onClose={closePair}
        testID="search-page-pair-modal"
      />
      <ImportSessionSheet
        visible={importOpen}
        client={importClient}
        serverId={importServerId}
        onClose={closeImport}
        onImported={onImported}
      />
    </ScrollView>
  );
}

function StartCard(props: {
  icon: typeof ThemedPlus;
  title: string;
  description: string;
  onPress: () => void;
  testID: string;
}) {
  const Icon = props.icon;
  return (
    <Pressable
      onPress={props.onPress}
      accessibilityRole="button"
      testID={props.testID}
      style={cardStyle}
    >
      <Icon size={16} uniProps={mutedIconColorMapping} />
      <Text style={styles.cardTitle}>{props.title}</Text>
      <Text style={styles.cardDescription}>{props.description}</Text>
    </Pressable>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  body: { flex: 1, flexDirection: "row" },
  bodyCompact: { flexDirection: "column" },
  listColumn: {
    width: 360,
    borderRightWidth: theme.borderWidth[1],
    borderRightColor: theme.colors.border,
  },
  listColumnCompact: { width: "100%", flex: 1, borderRightWidth: 0 },
  searchRow: { padding: theme.spacing[3], gap: theme.spacing[2] },
  hint: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  centered: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    gap: theme.spacing[3],
    padding: theme.spacing[4],
  },
  error: { color: theme.colors.palette.red[300], fontSize: theme.fontSize.sm },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  pane: { flex: 1 },
  paneContent: { padding: theme.spacing[6], gap: theme.spacing[6] },
  paneTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.xl,
    fontWeight: theme.fontWeight.semibold,
  },
  cards: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[3] },
  card: {
    flexGrow: 1,
    flexBasis: 180,
    gap: theme.spacing[1],
    padding: theme.spacing[4],
    borderRadius: theme.borderRadius.lg,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  cardHovered: { backgroundColor: theme.colors.surface2 },
  cardTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
    marginTop: theme.spacing[2],
  },
  cardDescription: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  askBlock: {
    alignItems: "center",
    gap: theme.spacing[3],
    marginTop: theme.spacing[8],
    alignSelf: "center",
    width: "100%",
    maxWidth: 640,
  },
  askTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize["2xl"],
    fontWeight: theme.fontWeight.semibold,
  },
  askBox: {
    width: "100%",
    minHeight: 88,
    flexDirection: "row",
    alignItems: "flex-start",
    justifyContent: "space-between",
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.xl,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  askSend: {
    alignSelf: "flex-end",
    width: 26,
    height: 26,
    borderRadius: 13,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: theme.colors.accent,
  },
}));
