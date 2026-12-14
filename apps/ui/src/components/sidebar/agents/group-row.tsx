import { useCallback, useMemo, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight } from "lucide-react-native";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { SIDEBAR_ROW_ACTIONS_COLUMN_WIDTH } from "@/components/sidebar/row-metrics";
import type { Theme } from "@/styles/theme";
import { sidebarAgentGroupSummaryKey, type SidebarAgentGroup } from "./group-model";

const ThemedChevronDown = withUnistyles(ChevronDown);
const ThemedChevronRight = withUnistyles(ChevronRight);
const chevronProps = (theme: Theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
});

/**
 * One row for siblings that share an `agent run --group` name, collapsed by default. The
 * members render below it, indented like children, only while it is expanded.
 */
export function SidebarAgentGroupRow({
  group,
  renderMembers,
}: {
  group: SidebarAgentGroup;
  renderMembers: () => ReactNode;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const toggle = useCallback(() => setExpanded((value) => !value), []);
  const accessibilityState = useMemo(() => ({ expanded }), [expanded]);
  const linkStyle = useCallback(
    ({ hovered, pressed }: { hovered?: boolean; pressed: boolean }) => [
      styles.link,
      (hovered || pressed) && styles.hovered,
    ],
    [],
  );
  const Chevron = expanded ? ThemedChevronDown : ThemedChevronRight;
  const summary = t(sidebarAgentGroupSummaryKey(group), {
    group: group.name,
    total: group.members.length,
    running: group.running,
  });
  const actionLabel = t(expanded ? "subagents.group.collapse" : "subagents.group.expand", {
    group: group.name,
  });
  return (
    <View>
      <View style={styles.row}>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={actionLabel}
          accessibilityState={accessibilityState}
          aria-expanded={expanded}
          onPress={toggle}
          style={linkStyle}
          testID={`sidebar-agent-group-${group.name}`}
        >
          <View style={styles.icon}>
            <Chevron uniProps={chevronProps} />
          </View>
          <Text numberOfLines={1} style={styles.label}>
            {summary}
          </Text>
        </Pressable>
        <View style={styles.actionsColumn} />
      </View>
      {expanded ? <View style={styles.members}>{renderMembers()}</View> : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  // Matches the agent rows in tree.tsx so a group lines up with its siblings.
  row: { flexDirection: "row", alignItems: "center", gap: theme.spacing[2] },
  actionsColumn: { width: SIDEBAR_ROW_ACTIONS_COLUMN_WIDTH, height: 20, flexShrink: 0 },
  link: {
    flex: 1,
    minWidth: 0,
    minHeight: 28,
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[1],
    paddingLeft: theme.spacing[1],
    borderRadius: theme.borderRadius.md,
    userSelect: "none",
  },
  icon: { width: 16, alignItems: "center", justifyContent: "center" },
  label: {
    fontSize: theme.fontSize.sm,
    color: theme.colors.foregroundMuted,
    flexShrink: 1,
    minWidth: 0,
  },
  members: { paddingLeft: theme.spacing[4] },
  hovered: { backgroundColor: theme.colors.surfaceSidebarHover },
}));
