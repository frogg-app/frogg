import { Fragment, memo, useCallback, useMemo, type ReactNode } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Archive, FolderGit2, GitBranch } from "lucide-react-native";
import { StatusBadge } from "@/components/ui/status-badge";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { MarkdownTextSpan } from "@/components/markdown-text";
import { isNative } from "@/constants/platform";
import type { Theme } from "@/styles/theme";
import {
  findSessionLinkMentions,
  findUnresolvedShortIds,
  hasSessionLinkCandidate,
  type SessionLinkMention,
  type SessionLinkTarget,
} from "./index";
import { toSessionLinkHighlight, useSessionLinkHighlightStore } from "./highlight-store";
import { useOpenSessionLinkTarget } from "./open";
import { useSessionLinkIndex } from "./use-session-link-index";
import { useSessionReferenceLookup } from "./use-session-reference-lookup";

export type SessionLinkSurface = "text" | "markdown";

interface SessionLinkedTextProps {
  text: string;
  /**
   * "markdown" when the parent is a markdown text span: on iOS that span is a native text view
   * that drops plain nested <Text>, so native links go through MarkdownTextSpan there.
   */
  surface?: SessionLinkSurface;
}

/**
 * `text` with every resolvable `s_…` session ID and agent ID turned into a link. Text with no
 * candidate is returned as-is and never subscribes to the session store.
 */
export function SessionLinkedText({ text, surface = "text" }: SessionLinkedTextProps): ReactNode {
  if (!hasSessionLinkCandidate(text)) return text;
  return <ResolvedSessionLinkedText text={text} surface={surface} />;
}

/** Helper for render rules that take a nullable string. */
export function renderSessionLinkedText(
  text: string | null | undefined,
  surface: SessionLinkSurface = "text",
): ReactNode {
  if (!text) return text ?? null;
  return <SessionLinkedText text={text} surface={surface} />;
}

/** Shows every link as its s_/w_ ID, even when the text named the agent by a UUID prefix. */
function toDisplayLabel(mention: SessionLinkMention): string {
  return /^[sw]_/i.test(mention.text) ? mention.text : mention.target.sessionId;
}

const ResolvedSessionLinkedText = memo(function ResolvedSessionLinkedText({
  text,
  surface,
}: {
  text: string;
  surface: SessionLinkSurface;
}) {
  const index = useSessionLinkIndex();
  const unresolvedIds = useMemo(() => findUnresolvedShortIds(text, index), [text, index]);
  const lookedUp = useSessionReferenceLookup(unresolvedIds);
  const mentions = findSessionLinkMentions(text, index, lookedUp);
  if (mentions.length === 0) return text;
  const parts: ReactNode[] = [];
  let cursor = 0;
  for (const mention of mentions) {
    if (mention.start < cursor) continue;
    if (mention.start > cursor) {
      parts.push(<Fragment key={`t${cursor}`}>{text.slice(cursor, mention.start)}</Fragment>);
    }
    parts.push(
      <SessionLink
        key={`l${mention.start}`}
        label={toDisplayLabel(mention)}
        target={mention.target}
        surface={surface}
      />,
    );
    cursor = mention.end;
  }
  if (cursor < text.length)
    parts.push(<Fragment key={`t${cursor}`}>{text.slice(cursor)}</Fragment>);
  return parts;
});

function useStatusLabel(status: SessionLinkTarget["status"]): string | null {
  const { t } = useTranslation();
  switch (status) {
    case null:
      return null;
    case "needs_input":
      return t("sessionLinks.status.needsInput");
    case "failed":
      return t("sessionLinks.status.failed");
    case "attention":
      return t("sessionLinks.status.attention");
    case "running":
      return t("sessionLinks.status.running");
    default:
      return t("sessionLinks.status.done");
  }
}

function useKindLabel(kind: SessionLinkTarget["kind"]): string {
  const { t } = useTranslation();
  if (kind === "workspace") return t("sessionLinks.kind.workspace");
  if (kind === "agent") return t("sessionLinks.kind.agent");
  return t("sessionLinks.kind.subagent");
}

export const SessionLink = memo(function SessionLink({
  label,
  target,
  surface,
}: {
  label: string;
  target: SessionLinkTarget;
  surface: SessionLinkSurface;
}) {
  const { t } = useTranslation();
  const setHover = useSessionLinkHighlightStore((state) => state.setHover);
  const openTarget = useOpenSessionLinkTarget();
  const onHoverIn = useCallback(() => setHover(toSessionLinkHighlight(target)), [setHover, target]);
  const onHoverOut = useCallback(() => {
    // Only clear our own highlight; another link may have taken over already.
    const current = useSessionLinkHighlightStore.getState().hover;
    if (
      current?.serverId === target.serverId &&
      current.workspaceId === target.workspaceId &&
      current.nodeKey === target.nodeKey
    ) {
      setHover(null);
    }
  }, [setHover, target]);
  const onPress = useCallback(() => {
    setHover(null);
    openTarget(target);
  }, [openTarget, setHover, target]);
  const accessibilityLabel = t("sessionLinks.open", { title: target.title });
  const linkStyle = target.archived ? styles.archivedLink : styles.link;

  if (isNative && surface === "markdown") {
    return (
      <MarkdownTextSpan style={linkStyle} onPress={onPress} accessibilityRole="link">
        {label}
      </MarkdownTextSpan>
    );
  }
  if (isNative) {
    return (
      <Text
        style={linkStyle}
        onPress={onPress}
        accessibilityRole="link"
        accessibilityLabel={accessibilityLabel}
      >
        {label}
      </Text>
    );
  }
  return (
    <Tooltip delayDuration={250} enabledOnDesktop enabledOnMobile={false}>
      <TooltipTrigger
        asChild
        onHoverIn={onHoverIn}
        onHoverOut={onHoverOut}
        onPress={onPress}
        accessibilityRole="link"
        accessibilityLabel={accessibilityLabel}
      >
        <Text style={linkStyle} testID={`session-link-${target.sessionId}`}>
          {label}
        </Text>
      </TooltipTrigger>
      <TooltipContent side="top" align="start" maxWidth={320} testID="session-link-tooltip">
        <SessionLinkTooltipBody target={target} />
      </TooltipContent>
    </Tooltip>
  );
});

const ThemedArchive = withUnistyles(Archive);
const ThemedGitBranch = withUnistyles(GitBranch);
const ThemedFolderGit2 = withUnistyles(FolderGit2);
const mutedIconMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const archivedIcon = <ThemedArchive size={12} uniProps={mutedIconMapping} />;

function SessionLinkTooltipBody({ target }: { target: SessionLinkTarget }) {
  const { t } = useTranslation();
  const statusLabel = useStatusLabel(target.status);
  const kindLabel = useKindLabel(target.kind);
  // An archived item's last status is noise; a looked-up item has none.
  const meta =
    target.archived || !statusLabel
      ? `${kindLabel} · ${target.sessionId}`
      : `${kindLabel} · ${statusLabel} · ${target.sessionId}`;
  return (
    <View style={styles.card}>
      <Text style={styles.title} numberOfLines={2}>
        {target.title}
      </Text>
      <View style={styles.row}>
        {target.archived ? (
          <StatusBadge
            label={t("agentList.badges.archived")}
            variant="muted"
            leading={archivedIcon}
          />
        ) : null}
        <Text style={styles.meta} numberOfLines={1}>
          {meta}
        </Text>
      </View>
      {target.projectName ? (
        <View style={styles.row}>
          <ThemedFolderGit2 size={12} uniProps={mutedIconMapping} />
          <Text style={styles.meta} numberOfLines={1}>
            {target.projectName}
          </Text>
        </View>
      ) : null}
      {target.branch ? (
        <View style={styles.row}>
          <ThemedGitBranch size={12} uniProps={mutedIconMapping} />
          <Text style={styles.meta} numberOfLines={1}>
            {target.branch}
          </Text>
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  link: {
    color: theme.colors.accentBright,
    textDecorationLine: "underline",
    textDecorationStyle: "dotted",
  },
  // Archived: the muted grey the "Archived" tag uses; the dotted underline keeps it a link.
  archivedLink: {
    color: theme.colors.foregroundMuted,
    textDecorationLine: "underline",
    textDecorationStyle: "dotted",
  },
  card: {
    gap: theme.spacing[1],
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1.5],
  },
  meta: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
}));
