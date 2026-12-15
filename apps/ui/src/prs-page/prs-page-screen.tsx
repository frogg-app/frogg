import { useCallback, useMemo, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { GitPullRequest, RotateCw } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { CiStatusGlyph } from "@/ci-monitor/ci-progress";
import { CiRunDetail } from "@/ci-monitor/ci-pane";
import {
  elapsedMs,
  filterCiRunsByBranch,
  formatCiDuration,
  isCiActive,
  type CiRun,
} from "@/ci-monitor/model";
import { useCiNow, useCiRuns } from "@/ci-monitor/use-ci-runs";
import { PullRequestContent, usePullRequestData } from "@/panels/pull-request";
import { StreamsPane } from "@/release-streams/streams-pane";
import {
  useActiveWorkspaceSelection,
  useLastWorkspaceSelection,
} from "@/stores/navigation-active-workspace-store";
import { useWorkspaceDirectory } from "@/stores/session-store-hooks";
import { ICON_SIZE, type Theme } from "@/styles/theme";

type Tab = "pr" | "ci" | "streams";

const ThemedGitPullRequest = withUnistyles(GitPullRequest);
const ThemedRotateCw = withUnistyles(RotateCw);
const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

/**
 * `/prs`: Frogg Next's PRs & CI page on classic. A list column (pull request, CI runs, release
 * streams) beside the selected item's detail, built from the panes the workspace explorer shows.
 */
export function PrsPageScreen() {
  const { t } = useTranslation();
  const selection = useActiveWorkspaceSelection();
  const last = useLastWorkspaceSelection();
  const workspace = selection ?? last;
  const cwd = useWorkspaceDirectory(workspace?.serverId ?? null, workspace?.workspaceId ?? null);
  if (!workspace || !cwd) {
    return (
      <View style={styles.page}>
        <Placeholder title={t("prsPage.title")} description={t("prsPage.noWorkspace")} />
      </View>
    );
  }
  return <PrsPage serverId={workspace.serverId} workspaceId={workspace.workspaceId} cwd={cwd} />;
}

function PrsPage({
  serverId,
  workspaceId,
  cwd,
}: {
  serverId: string;
  workspaceId: string;
  cwd: string;
}) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>("ci");
  const [allBranches, setAllBranches] = useState(true);
  const [selectedRunId, setSelectedRunId] = useState<string | null>(null);
  const ci = useCiRuns({ serverId, cwd, enabled: true });
  const prPane = usePullRequestData({
    serverId,
    cwd,
    enabled: true,
    timelineEnabled: tab === "pr",
  });
  const runs = useMemo(
    () => filterCiRunsByBranch(ci.runs, allBranches ? null : ci.branch),
    [ci.runs, ci.branch, allBranches],
  );
  const now = useCiNow(runs.some((run) => isCiActive(run.status)));
  const counts = useMemo(() => {
    let passed = 0;
    let failed = 0;
    let live = 0;
    for (const run of runs) {
      if (run.status === "success") passed += 1;
      else if (run.status === "failure") failed += 1;
      else if (isCiActive(run.status)) live += 1;
    }
    return { passed, failed, live };
  }, [runs]);
  const selectedRun = runs.find((run) => run.id === selectedRunId) ?? null;

  let detail: React.ReactNode;
  if (tab === "pr") {
    detail = (
      <PullRequestContent serverId={serverId} workspaceId={workspaceId} cwd={cwd} prPane={prPane} />
    );
  } else if (tab === "streams") {
    detail = <StreamsPane serverId={serverId} cwd={cwd} />;
  } else if (selectedRun) {
    detail = (
      <CiRunDetail
        serverId={serverId}
        workspaceId={workspaceId}
        cwd={cwd}
        run={selectedRun}
        now={now}
      />
    );
  } else {
    detail = <Placeholder title={t("prsPage.title")} description={t("prsPage.pick")} />;
  }

  return (
    <View style={styles.page} testID="prs-page">
      <View style={styles.list}>
        <View style={styles.header}>
          <Text style={styles.title}>{t("prsPage.title")}</Text>
          {tab === "ci" ? (
            <Pressable
              onPress={ci.refetch}
              hitSlop={6}
              accessibilityRole="button"
              accessibilityLabel={t("prsPage.refresh")}
            >
              <ThemedRotateCw size={ICON_SIZE.sm} uniProps={mutedColor} />
            </Pressable>
          ) : null}
        </View>
        <View style={styles.chips}>
          <Chip
            label={t("prsPage.tabs.pullRequest")}
            active={tab === "pr"}
            value="pr"
            onSelect={setTab}
          />
          <Chip
            label={
              ci.runs.length > 0
                ? `${t("prsPage.tabs.ciRuns")} · ${ci.runs.length}`
                : t("prsPage.tabs.ciRuns")
            }
            active={tab === "ci"}
            value="ci"
            onSelect={setTab}
          />
          <Chip
            label={t("prsPage.tabs.streams")}
            active={tab === "streams"}
            value="streams"
            onSelect={setTab}
          />
        </View>
        {tab === "ci" ? (
          <>
            {ci.branch ? (
              <View style={styles.chips}>
                <Chip
                  label={ci.branch}
                  active={!allBranches}
                  value={false}
                  onSelect={setAllBranches}
                />
                <Chip
                  label={t("prsPage.allBranches")}
                  active={allBranches}
                  value
                  onSelect={setAllBranches}
                />
              </View>
            ) : null}
            {runs.length > 0 ? (
              <Text style={styles.summary} testID="prs-page-summary">
                <Text style={styles.passed}>{t("prsPage.passed", { n: counts.passed })}</Text>
                {"  "}
                <Text style={styles.failed}>{t("prsPage.failed", { n: counts.failed })}</Text>
                {"  "}
                <Text style={styles.live}>{t("prsPage.live", { n: counts.live })}</Text>
              </Text>
            ) : null}
            <ScrollView style={styles.scroll}>
              <CiListBody
                state={ci}
                runs={runs}
                now={now}
                selectedRunId={selectedRunId}
                onSelect={setSelectedRunId}
              />
            </ScrollView>
          </>
        ) : null}
        {tab === "pr" ? (
          <View style={[styles.row, styles.rowSelected]}>
            <ThemedGitPullRequest size={ICON_SIZE.sm} uniProps={mutedColor} />
            <View style={styles.rowText}>
              <Text style={styles.rowTitle} numberOfLines={2}>
                {prPane.data ? prPane.data.title : t("panels.pullRequest.emptyTitle")}
              </Text>
              {prPane.data ? (
                <Text style={styles.rowMeta} numberOfLines={1}>
                  #{prPane.data.number}
                </Text>
              ) : null}
            </View>
          </View>
        ) : null}
        {tab === "streams" ? <Text style={styles.hint}>{t("prsPage.streamsHint")}</Text> : null}
      </View>
      <View style={styles.detail}>{detail}</View>
    </View>
  );
}

function CiListBody({
  state,
  runs,
  now,
  selectedRunId,
  onSelect,
}: {
  state: ReturnType<typeof useCiRuns>;
  runs: CiRun[];
  now: number;
  selectedRunId: string | null;
  onSelect: (id: string) => void;
}) {
  const { t } = useTranslation();
  if (!state.supported)
    return <Text style={styles.hint}>{t("ciMonitor.unsupportedDescription")}</Text>;
  if (state.isLoading) return <Text style={styles.hint}>{t("prsPage.loading")}</Text>;
  if (state.error) return <Text style={styles.hint}>{state.error}</Text>;
  if (state.providers.length === 0) {
    return <Text style={styles.hint}>{t("ciMonitor.notConfiguredDescription")}</Text>;
  }
  if (runs.length === 0) return <Text style={styles.hint}>{t("ciMonitor.emptyTitle")}</Text>;
  return (
    <>
      {runs.map((run) => (
        <RunRow
          key={run.id}
          run={run}
          now={now}
          selected={run.id === selectedRunId}
          onSelect={onSelect}
        />
      ))}
    </>
  );
}

function RunRow({
  run,
  now,
  selected,
  onSelect,
}: {
  run: CiRun;
  now: number;
  selected: boolean;
  onSelect: (id: string) => void;
}) {
  const { t } = useTranslation();
  const elapsed = elapsedMs(run, now);
  const meta = [run.number !== null ? `#${run.number}` : null, run.branch]
    .filter(Boolean)
    .join(" · ");
  const failedJob =
    run.status === "failure" ? run.jobs.find((job) => job.status === "failure") : undefined;
  const handlePress = useCallback(() => onSelect(run.id), [onSelect, run.id]);
  const rowStyle = useCallback(
    ({ hovered }: { hovered?: boolean }) => [
      styles.row,
      (selected || hovered) && styles.rowSelected,
    ],
    [selected],
  );
  return (
    <Pressable onPress={handlePress} style={rowStyle} testID="prs-page-run">
      <CiStatusGlyph status={run.status} progress={run.progress} size={ICON_SIZE.sm} />
      <View style={styles.rowText}>
        <View style={styles.rowLine}>
          <Text style={styles.rowTitle} numberOfLines={1}>
            {run.pipeline}
          </Text>
          <Text style={styles.rowMeta}>{elapsed === null ? "" : formatCiDuration(elapsed)}</Text>
        </View>
        <View style={styles.rowLine}>
          <Text style={styles.rowMeta} numberOfLines={1}>
            {meta}
          </Text>
          <Text style={styles.rowMeta}>{t("prsPage.jobs", { count: run.jobs.length })}</Text>
        </View>
        {failedJob ? (
          <Text style={styles.failLine} numberOfLines={2}>
            {t("prsPage.jobFailed", { name: failedJob.name })}
          </Text>
        ) : null}
      </View>
    </Pressable>
  );
}

function Chip<T>({
  label,
  active,
  value,
  onSelect,
}: {
  label: string;
  active: boolean;
  value: T;
  onSelect: (value: T) => void;
}) {
  const handlePress = useCallback(() => onSelect(value), [onSelect, value]);
  const accessibilityState = useMemo(() => ({ selected: active }), [active]);
  const chipStyle = useCallback(
    ({ hovered }: { hovered?: boolean }) => [styles.chip, (active || hovered) && styles.chipActive],
    [active],
  );
  return (
    <Pressable
      onPress={handlePress}
      accessibilityRole="tab"
      accessibilityState={accessibilityState}
      style={chipStyle}
    >
      <Text style={active ? styles.chipTextActive : styles.chipText} numberOfLines={1}>
        {label}
      </Text>
    </Pressable>
  );
}

function Placeholder({ title, description }: { title: string; description: string }) {
  return (
    <View style={styles.placeholder}>
      <ThemedGitPullRequest size={ICON_SIZE.lg} uniProps={mutedColor} />
      <Text style={styles.placeholderTitle}>{title}</Text>
      <Text style={styles.hint}>{description}</Text>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  page: {
    flex: 1,
    flexDirection: "row",
    backgroundColor: theme.colors.surface0,
  },
  list: {
    width: 340,
    borderRightWidth: 1,
    borderRightColor: theme.colors.border,
    paddingTop: theme.spacing[3],
    gap: theme.spacing[2],
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    paddingHorizontal: theme.spacing[3],
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.semibold,
  },
  chips: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: theme.spacing[1],
    paddingHorizontal: theme.spacing[3],
  },
  chip: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.full,
    maxWidth: 200,
  },
  chipActive: {
    backgroundColor: theme.colors.surface2,
  },
  chipText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  chipTextActive: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  summary: {
    paddingHorizontal: theme.spacing[3],
    fontSize: theme.fontSize.sm,
  },
  passed: { color: theme.colors.palette.green[400] },
  failed: { color: theme.colors.palette.red[500] },
  live: { color: theme.colors.palette.blue[400] },
  scroll: {
    flex: 1,
  },
  row: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: theme.spacing[2],
    marginHorizontal: theme.spacing[2],
    paddingHorizontal: theme.spacing[2],
    paddingVertical: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
  },
  rowSelected: {
    backgroundColor: theme.colors.surface1,
  },
  rowText: {
    flex: 1,
    minWidth: 0,
    gap: 2,
  },
  rowLine: {
    flexDirection: "row",
    justifyContent: "space-between",
    gap: theme.spacing[2],
  },
  rowTitle: {
    flexShrink: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  rowMeta: {
    flexShrink: 1,
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  failLine: {
    color: theme.colors.palette.red[500],
    fontSize: theme.fontSize.sm,
  },
  hint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    paddingHorizontal: theme.spacing[3],
    textAlign: "center",
  },
  detail: {
    flex: 1,
    minWidth: 0,
  },
  placeholder: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    gap: theme.spacing[2],
    padding: theme.spacing[6],
  },
  placeholderTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
}));
