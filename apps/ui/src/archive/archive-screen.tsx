/**
 * Archive page: archived workspaces (restore or delete) and archived chats, in the shape of
 * Frogg Next's Archive. Archived workspaces are derived from existing RPCs: the agent directory
 * with archived agents included, minus the workspaces the host still lists as active.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { FlatList, Pressable, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { RotateCcw, Trash2 } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import type { FetchAgentsEntry } from "@frogg/client/internal/daemon-client";
import { MenuHeader } from "@/components/headers/menu-header";
import { Button } from "@/components/ui/button";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { SearchField } from "@/components/ui/search-field";
import { SegmentedControl } from "@/components/ui/segmented-control";
import { useHostRuntimeClient, useHosts } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import { confirmDialog } from "@/utils/confirm-dialog";
import { formatTimeAgo } from "@/utils/time";
import { ArchivedChatsScreen } from "./archived-chats-screen";

type Tab = "workspaces" | "chats";
type KindFilter = "all" | "worktree" | "checkout";

export interface ArchivedWorkspace {
  workspaceId: string;
  name: string;
  projectName: string;
  branch: string | null;
  isWorktree: boolean;
  sessionCount: number;
  archivedAt: string;
}

/** Groups archived agents by workspace, dropping workspaces the host still lists as active. */
export function groupArchivedWorkspaces(
  entries: readonly FetchAgentsEntry[],
  activeWorkspaceIds: ReadonlySet<string>,
): ArchivedWorkspace[] {
  const byId = new Map<string, ArchivedWorkspace>();
  for (const { agent, project } of entries) {
    const id = agent.workspaceId;
    if (!id || !agent.archivedAt || activeWorkspaceIds.has(id)) continue;
    const existing = byId.get(id);
    if (existing) {
      existing.sessionCount += 1;
      if (agent.archivedAt > existing.archivedAt) existing.archivedAt = agent.archivedAt;
      continue;
    }
    const checkout = project.checkout;
    byId.set(id, {
      workspaceId: id,
      name: project.workspaceName || agent.cwd.split(/[\\/]/).findLast(Boolean) || id,
      projectName: project.projectName,
      branch: checkout.isGit ? checkout.currentBranch : null,
      isWorktree: checkout.isGit && checkout.isFroggOwnedWorktree,
      sessionCount: 1,
      archivedAt: agent.archivedAt,
    });
  }
  return [...byId.values()].sort((a, b) => b.archivedAt.localeCompare(a.archivedAt));
}

export function ArchiveScreen({
  serverId: requested,
  initialTab,
}: {
  serverId: string | null;
  initialTab: Tab;
}) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<Tab>(initialTab);
  const tabs = useMemo(
    () => [
      { value: "workspaces" as const, label: t("archivePage.tabs.workspaces") },
      { value: "chats" as const, label: t("archivePage.tabs.chats") },
    ],
    [t],
  );
  const tabControl = useMemo(
    () => (
      <SegmentedControl
        options={tabs}
        value={tab}
        onValueChange={setTab}
        size="sm"
        testID="archive-tabs"
      />
    ),
    [tab, tabs],
  );
  return (
    <View style={styles.container} testID="archive-screen">
      <MenuHeader title={t("archive.title")} rightContent={tabControl} />
      {tab === "workspaces" ? (
        <ArchivedWorkspaces requested={requested} />
      ) : (
        <ArchivedChatsScreen serverId={requested} embedded />
      )}
    </View>
  );
}

type ListState =
  | { kind: "loading" }
  | { kind: "ready"; items: ArchivedWorkspace[] }
  | { kind: "failed"; error: string };

const EMPTY_IDS: ReadonlySet<string> = new Set();

function ArchivedWorkspaces({ requested }: { requested: string | null }) {
  const { t } = useTranslation();
  const hosts = useHosts();
  const [picked, setPicked] = useState<string | null>(requested);
  const serverId =
    picked && hosts.some((h) => h.serverId === picked) ? picked : (hosts[0]?.serverId ?? null);
  const client = useHostRuntimeClient(serverId ?? "");
  const workspaces = useSessionStore((s) => (serverId ? s.sessions[serverId]?.workspaces : null));
  const activeIds = useMemo(
    () => (workspaces ? new Set(workspaces.keys()) : EMPTY_IDS),
    [workspaces],
  );
  const [list, setList] = useState<ListState>({ kind: "loading" });
  const [reload, setReload] = useState(0);
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState<KindFilter>("all");
  const [busy, setBusy] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  useEffect(() => {
    if (!client) return;
    let cancelled = false;
    setList({ kind: "loading" });
    void (async () => {
      let next: ListState;
      try {
        const payload = await client.fetchAgents({
          filter: { includeArchived: true },
          page: { limit: 200 },
        });
        next = { kind: "ready", items: groupArchivedWorkspaces(payload.entries, activeIds) };
      } catch (error: unknown) {
        next = { kind: "failed", error: error instanceof Error ? error.message : String(error) };
      }
      if (!cancelled) setList(next);
    })();
    return () => {
      cancelled = true;
    };
  }, [client, activeIds, reload]);

  const all = list.kind === "ready" ? list.items : [];
  const counts = {
    all: all.length,
    worktree: all.filter((w) => w.isWorktree).length,
    checkout: all.filter((w) => !w.isWorktree).length,
  };
  const q = query.trim().toLowerCase();
  const visible = all.filter(
    (w) =>
      (kind === "all" || (kind === "worktree") === w.isWorktree) &&
      (!q || [w.name, w.projectName, w.branch ?? ""].some((v) => v.toLowerCase().includes(q))),
  );
  const sessions = all.reduce((sum, w) => sum + w.sessionCount, 0);

  const run = useCallback(async (id: string, action: () => Promise<void>) => {
    setBusy(id);
    setActionError(null);
    try {
      await action();
      setReload((n) => n + 1);
    } catch (error: unknown) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setBusy(null);
    }
  }, []);
  const handleRestore = useCallback(
    (w: ArchivedWorkspace) => {
      if (!client) return;
      void run(w.workspaceId, () => client.restoreWorkspace(w.workspaceId));
    },
    [client, run],
  );
  const handleDelete = useCallback(
    async (w: ArchivedWorkspace) => {
      if (!client) return;
      const ok = await confirmDialog({
        title: t("archivePage.workspaces.deleteTitle", { name: w.name }),
        message: t("archivePage.workspaces.deleteMessage", { count: w.sessionCount }),
        confirmLabel: t("archivePage.workspaces.delete"),
        destructive: true,
      });
      if (!ok) return;
      void run(w.workspaceId, async () => {
        const result = await client.deleteWorkspace({
          workspaceId: w.workspaceId,
          deleteBranch: false,
        });
        if (result.error) throw new Error(result.error);
      });
    },
    [client, run, t],
  );

  const renderItem = useCallback(
    ({ item }: { item: ArchivedWorkspace }) => (
      <ArchivedWorkspaceRow
        item={item}
        busy={busy}
        onRestore={handleRestore}
        onDelete={handleDelete}
      />
    ),
    [busy, handleDelete, handleRestore],
  );

  if (!serverId) {
    return <Centered text={t("archivePage.workspaces.noHosts")} />;
  }

  let body;
  if (list.kind === "loading") {
    body = <Centered />;
  } else if (list.kind === "failed") {
    body = <Centered text={t("archivePage.workspaces.loadFailed", { error: list.error })} />;
  } else if (visible.length === 0) {
    body = (
      <Centered
        testID="archived-workspaces-empty"
        text={
          all.length === 0
            ? t("archivePage.workspaces.empty")
            : t("archivePage.workspaces.noMatches")
        }
      />
    );
  } else {
    body = (
      <FlatList
        data={visible}
        keyExtractor={workspaceKey}
        renderItem={renderItem}
        contentContainerStyle={styles.listContent}
      />
    );
  }

  return (
    <View style={styles.container}>
      <View style={styles.summary}>
        <Text style={styles.summaryText} testID="archived-workspaces-summary">
          {t("archivePage.workspaces.summary", {
            hosts: hosts.length,
            sessions,
            workspaces: all.length,
          })}
        </Text>
        <View style={styles.chips}>
          {hosts.map((host) => (
            <Chip
              key={host.serverId}
              label={host.label}
              active={host.serverId === serverId}
              value={host.serverId}
              onSelect={setPicked}
              testID={`archive-host-chip-${host.serverId}`}
            />
          ))}
        </View>
      </View>
      <View style={styles.filterRow}>
        <View style={styles.chips}>
          {(["all", "worktree", "checkout"] as const).map((value) => (
            <Chip
              key={value}
              label={`${t(`archivePage.workspaces.filter.${value}`)} ${counts[value]}`}
              active={kind === value}
              value={value}
              onSelect={setKind}
              testID={`archive-filter-${value}`}
            />
          ))}
        </View>
        <View style={styles.search}>
          <SearchField
            value={query}
            onChangeText={setQuery}
            placeholder={t("archivePage.workspaces.searchPlaceholder")}
            clearAccessibilityLabel={t("sessions.actions.clearSearch")}
            testID="archived-workspaces-search"
          />
        </View>
      </View>
      {actionError ? (
        <Text style={styles.error}>
          {t("archivePage.workspaces.actionFailed", { error: actionError })}
        </Text>
      ) : null}
      {body}
    </View>
  );
}

function workspaceKey(w: ArchivedWorkspace) {
  return w.workspaceId;
}

function ArchivedWorkspaceRow({
  item,
  busy,
  onRestore,
  onDelete,
}: {
  item: ArchivedWorkspace;
  busy: string | null;
  onRestore: (w: ArchivedWorkspace) => void;
  onDelete: (w: ArchivedWorkspace) => Promise<void>;
}) {
  const { t } = useTranslation();
  const handleRestore = useCallback(() => onRestore(item), [onRestore, item]);
  const handleDelete = useCallback(() => void onDelete(item), [onDelete, item]);
  return (
    <View style={styles.row} testID={`archived-workspace-row-${item.workspaceId}`}>
      <View style={styles.rowText}>
        <Text style={styles.rowTitle} numberOfLines={1}>
          {item.name}
        </Text>
        <Text style={styles.rowMeta} numberOfLines={1}>
          {[
            item.projectName,
            item.branch ?? t("archivePage.workspaces.noBranch"),
            t("archivePage.workspaces.sessions", { count: item.sessionCount }),
            t("archivePage.workspaces.archivedAgo", {
              time: formatTimeAgo(new Date(item.archivedAt)),
            }),
          ].join(" · ")}
        </Text>
      </View>
      {busy === item.workspaceId ? (
        <LoadingSpinner size="small" color={styles.muted.color} />
      ) : (
        <View style={styles.actions}>
          <Button
            variant="outline"
            size="sm"
            leftIcon={RotateCcw}
            disabled={busy !== null}
            onPress={handleRestore}
            testID={`archived-workspace-restore-${item.workspaceId}`}
          >
            {t("archivePage.workspaces.restore")}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            leftIcon={Trash2}
            disabled={busy !== null}
            accessibilityLabel={t("archivePage.workspaces.delete")}
            onPress={handleDelete}
            testID={`archived-workspace-delete-${item.workspaceId}`}
          />
        </View>
      )}
    </View>
  );
}

function Chip<T>(props: {
  label: string;
  active: boolean;
  value: T;
  onSelect: (value: T) => void;
  testID?: string;
}) {
  const { value, onSelect, active } = props;
  const handlePress = useCallback(() => onSelect(value), [onSelect, value]);
  const accessibilityState = useMemo(() => ({ selected: active }), [active]);
  return (
    <Pressable
      onPress={handlePress}
      accessibilityRole="button"
      accessibilityState={accessibilityState}
      style={[styles.chip, props.active && styles.chipActive]}
      testID={props.testID}
    >
      <Text style={[styles.chipText, props.active && styles.chipTextActive]}>{props.label}</Text>
    </Pressable>
  );
}

function Centered({ text, testID }: { text?: string; testID?: string }) {
  return (
    <View style={styles.centered} testID={testID}>
      {text === undefined ? (
        <LoadingSpinner size="large" color={styles.muted.color} />
      ) : (
        <Text style={styles.muted}>{text}</Text>
      )}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  centered: { flex: 1, justifyContent: "center", alignItems: "center", padding: theme.spacing[6] },
  muted: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
  },
  summary: {
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingTop: theme.spacing[4],
    gap: theme.spacing[3],
  },
  summaryText: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  chips: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
  chip: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  chipActive: { backgroundColor: theme.colors.surface2, borderColor: theme.colors.borderAccent },
  chipText: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  chipTextActive: { color: theme.colors.foreground },
  filterRow: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingTop: theme.spacing[3],
  },
  search: { minWidth: 220, flexShrink: 1 },
  error: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.sm,
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingTop: theme.spacing[2],
  },
  listContent: {
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingVertical: theme.spacing[3],
    gap: theme.spacing[1],
  },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface1,
  },
  rowText: { flex: 1, gap: theme.spacing[1] },
  rowTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  rowMeta: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  actions: { flexDirection: "row", alignItems: "center", gap: theme.spacing[1] },
}));
