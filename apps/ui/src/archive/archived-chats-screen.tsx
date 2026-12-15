/**
 * Archive › Chats: browse and full-text search archived chats without unarchiving them. Reads
 * the daemon's minimal transcripts (user and assistant messages only); opening one shows it
 * read-only. Gated on `server_info.features.archivedChats`.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { FlatList, Pressable, ScrollView, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { ChevronLeft } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import type { ArchivedChat, ArchivedChatMessage } from "@frogg/protocol/messages";
import { MenuHeader } from "@/components/headers/menu-header";
import { Button } from "@/components/ui/button";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import { SearchField } from "@/components/ui/search-field";
import { HostFilter } from "@/components/hosts/host-filter";
import { useDebouncedValue } from "@/hooks/use-debounced-value";
import { useHostRuntimeClient, useHosts } from "@/runtime/host-runtime";
import { useHostFeatureMap } from "@/runtime/host-features";
import { formatTimeAgo } from "@/utils/time";

const SEARCH_DEBOUNCE_MS = 220;

type ListState =
  | { kind: "loading" }
  | { kind: "ready"; chats: ArchivedChat[] }
  | { kind: "failed"; error: string };

type TranscriptState =
  | { kind: "loading" }
  | { kind: "ready"; messages: ArchivedChatMessage[] }
  | { kind: "failed"; error: string };

function chatKey(chat: ArchivedChat): string {
  return `${chat.workspaceId}:${chat.agentId}`;
}

/** The host to browse: the asked-for one when it supports archived chats, else the first that does. */
function useArchiveHost(requested: string | null) {
  const hosts = useHosts();
  const serverIds = useMemo(() => hosts.map((host) => host.serverId), [hosts]);
  const supported = useHostFeatureMap(serverIds, "archivedChats");
  const [picked, setPicked] = useState<string | null>(requested);
  const supportedHosts = useMemo(
    () => hosts.filter((host) => supported.get(host.serverId)),
    [hosts, supported],
  );
  const serverId = picked && supported.get(picked) ? picked : (supportedHosts[0]?.serverId ?? null);
  return { serverId, supportedHosts, setPicked };
}

export function ArchivedChatsScreen({
  serverId: requested = null,
  embedded = false,
}: {
  serverId?: string | null;
  /** Rendered inside the Archive page Chats tab, which owns the header. */
  embedded?: boolean;
}) {
  const { t } = useTranslation();
  const { serverId, supportedHosts, setPicked } = useArchiveHost(requested);
  const [open, setOpen] = useState<ArchivedChat | null>(null);
  const handleBack = useCallback(() => setOpen(null), []);

  let body;
  if (serverId === null) {
    body = <Centered text={t("archive.chats.unsupported")} />;
  } else if (open) {
    body = <ArchivedChatTranscript serverId={serverId} chat={open} onBack={handleBack} />;
  } else {
    body = (
      <ArchivedChatList
        serverId={serverId}
        hosts={supportedHosts}
        onSelectHost={setPicked}
        onOpen={setOpen}
      />
    );
  }

  return (
    <View style={styles.container} testID="archived-chats-screen">
      {embedded ? null : (
        <MenuHeader title={`${t("archive.title")} › ${t("archive.chats.title")}`} />
      )}
      {body}
    </View>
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

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

const hostOptionTestID = (id: string) => `archived-chats-host-filter-item-${id}`;

function ArchivedChatList(props: {
  serverId: string;
  hosts: ReturnType<typeof useHosts>;
  onSelectHost: (serverId: string) => void;
  onOpen: (chat: ArchivedChat) => void;
}) {
  const { t } = useTranslation();
  const client = useHostRuntimeClient(props.serverId);
  const [searchInput, setSearchInput] = useState("");
  const query = useDebouncedValue(searchInput, SEARCH_DEBOUNCE_MS).trim();
  const [list, setList] = useState<ListState>({ kind: "loading" });

  useEffect(() => {
    if (!client) return;
    let cancelled = false;
    setList({ kind: "loading" });
    void (async () => {
      let next: ListState;
      try {
        const payload = await client.searchArchivedChats({ query });
        next = payload.error
          ? { kind: "failed", error: payload.error }
          : { kind: "ready", chats: payload.chats };
      } catch (error: unknown) {
        next = { kind: "failed", error: errorText(error) };
      }
      if (!cancelled) setList(next);
    })();
    return () => {
      cancelled = true;
    };
  }, [client, query]);

  const renderItem = useCallback(
    ({ item }: { item: ArchivedChat }) => <ArchivedChatRow chat={item} onOpen={props.onOpen} />,
    [props.onOpen],
  );

  const renderListBody = () => {
    if (list.kind === "loading") return <Centered />;
    if (list.kind === "failed") {
      return <Centered text={t("archive.chats.loadFailed", { error: list.error })} />;
    }
    if (list.chats.length === 0) {
      return (
        <Centered
          testID="archived-chats-empty"
          text={query ? t("archive.chats.noMatches") : t("archive.chats.empty")}
        />
      );
    }
    return (
      <FlatList
        data={list.chats}
        keyExtractor={chatKey}
        renderItem={renderItem}
        contentContainerStyle={styles.listContent}
      />
    );
  };

  return (
    <View style={styles.container}>
      <View style={styles.filterRow}>
        <SearchField
          value={searchInput}
          onChangeText={setSearchInput}
          placeholder={t("archive.chats.searchPlaceholder")}
          clearAccessibilityLabel={t("sessions.actions.clearSearch")}
          testID="archived-chats-search-input"
          clearTestID="archived-chats-search-clear"
        />
        {props.hosts.length > 1 ? (
          <HostFilter
            hosts={props.hosts}
            selectedHost={props.serverId}
            onSelectHost={props.onSelectHost}
            triggerTestID="archived-chats-host-filter-trigger"
            hostOptionTestID={hostOptionTestID}
          />
        ) : null}
      </View>
      {renderListBody()}
    </View>
  );
}

function ArchivedChatRow({
  chat,
  onOpen,
}: {
  chat: ArchivedChat;
  onOpen: (chat: ArchivedChat) => void;
}) {
  const { t } = useTranslation();
  const handlePress = useCallback(() => onOpen(chat), [chat, onOpen]);
  const title = chat.title?.trim() || chat.workspaceTitle || t("archive.chats.untitled");
  const meta = [
    chat.workspaceTitle,
    chat.branch,
    chat.provider,
    formatTimeAgo(new Date(chat.archivedAt)),
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <Pressable
      onPress={handlePress}
      style={styles.row}
      accessibilityRole="button"
      testID={`archived-chat-row-${chat.agentId}`}
    >
      <Text style={styles.rowTitle} numberOfLines={1}>
        {title}
      </Text>
      <Text style={styles.rowMeta} numberOfLines={1}>
        {meta}
      </Text>
      {chat.snippet ? (
        <Text style={styles.rowSnippet} numberOfLines={2}>
          {chat.snippet}
        </Text>
      ) : null}
    </Pressable>
  );
}

function ArchivedChatTranscript(props: {
  serverId: string;
  chat: ArchivedChat;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const client = useHostRuntimeClient(props.serverId);
  const [state, setState] = useState<TranscriptState>({ kind: "loading" });
  const { workspaceId, agentId } = props.chat;

  useEffect(() => {
    if (!client) return;
    let cancelled = false;
    void (async () => {
      let next: TranscriptState;
      try {
        const payload = await client.getArchivedChatTranscript({ workspaceId, agentId });
        next = payload.error
          ? { kind: "failed", error: payload.error }
          : { kind: "ready", messages: payload.messages };
      } catch (error: unknown) {
        next = { kind: "failed", error: errorText(error) };
      }
      if (!cancelled) setState(next);
    })();
    return () => {
      cancelled = true;
    };
  }, [agentId, client, workspaceId]);

  const title =
    props.chat.title?.trim() || props.chat.workspaceTitle || t("archive.chats.untitled");
  return (
    <View style={styles.container}>
      <View style={styles.transcriptHeader}>
        <Button variant="ghost" leftIcon={ChevronLeft} onPress={props.onBack}>
          {t("archive.chats.back")}
        </Button>
        <Text style={styles.rowTitle} numberOfLines={1}>
          {title}
        </Text>
        <Text style={styles.rowMeta}>{t("archive.chats.readOnly")}</Text>
      </View>
      {state.kind === "ready" ? (
        <ScrollView contentContainerStyle={styles.listContent} testID="archived-chat-transcript">
          {state.messages.map((message) => (
            <View
              key={`${message.timestamp}:${message.role}:${message.text.length}`}
              style={[styles.message, message.role === "user" && styles.messageUser]}
            >
              <Text style={styles.messageRole}>
                {message.role === "user" ? t("archive.chats.you") : t("archive.chats.assistant")}
              </Text>
              <Text style={styles.messageText} selectable>
                {message.text}
              </Text>
            </View>
          ))}
        </ScrollView>
      ) : (
        <Centered
          text={
            state.kind === "failed"
              ? t("archive.chats.loadFailed", { error: state.error })
              : undefined
          }
        />
      )}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  centered: {
    flex: 1,
    justifyContent: "center",
    alignItems: "center",
    padding: theme.spacing[6],
  },
  muted: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
  },
  filterRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingTop: theme.spacing[4],
  },
  listContent: {
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingVertical: theme.spacing[3],
    gap: theme.spacing[1],
  },
  row: {
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    gap: theme.spacing[1],
  },
  rowTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  rowMeta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  rowSnippet: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  transcriptHeader: {
    paddingHorizontal: { xs: theme.spacing[3], md: theme.spacing[6] },
    paddingTop: theme.spacing[3],
    gap: theme.spacing[1],
    alignItems: "flex-start",
  },
  message: {
    paddingVertical: theme.spacing[3],
    gap: theme.spacing[1],
  },
  messageUser: {
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface1,
  },
  messageRole: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
  messageText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
}));
