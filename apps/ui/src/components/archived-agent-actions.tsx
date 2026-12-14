import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { Text, View, type PressableStateCallbackType } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { MoreVertical, RotateCw, Trash2 } from "lucide-react-native";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { MenuItem } from "@/components/ui/menu";
import { isWeb } from "@/constants/platform";
import type { AggregatedAgent } from "@/hooks/use-aggregated-agents";
import type { Theme } from "@/styles/theme";
import { useDeleteAgent } from "@/subagents";
import { useArchivedAgentUnarchive } from "@/workspace-recovery/use-archived-agent-unarchive";

const foregroundColorMapping = (theme: Theme) => ({ color: theme.colors.foreground });
const foregroundMutedColorMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const ThemedMoreVertical = withUnistyles(MoreVertical);
const ThemedTrash = withUnistyles(Trash2);
const ThemedRotateCw = withUnistyles(RotateCw);
const deleteLeadingIcon = <ThemedTrash size={14} uniProps={foregroundMutedColorMapping} />;
const unarchiveLeadingIcon = <ThemedRotateCw size={14} uniProps={foregroundMutedColorMapping} />;

function renderTriggerIcon({ hovered }: { hovered?: boolean }) {
  return (
    <ThemedMoreVertical
      size={14}
      uniProps={hovered ? foregroundColorMapping : foregroundMutedColorMapping}
    />
  );
}

function useArchivedAgentDelete(agent: AggregatedAgent) {
  return useDeleteAgent({
    serverId: agent.serverId,
    agentId: agent.id,
    provider: agent.provider,
    title: agent.title,
  });
}

/**
 * an archived conversation in History can be unarchived or deleted from its row.
 * Archived agents are not in the sidebar, so this kebab on their History row is where those
 * actions live on desktop. Unarchive is the operation of the screen the conversation opens on
 * (see `useArchivedAgentUnarchive`); Delete is offered only when the host and the agent's
 * provider can delete. Nothing is shown when neither can run.
 */
export function ArchivedAgentMenu({ agent }: { agent: AggregatedAgent }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const onDelete = useArchivedAgentDelete(agent);
  const unarchive = useArchivedAgentUnarchive(agent, open);
  const handleUnarchive = useCallback(async () => {
    if (await unarchive?.onUnarchive()) setOpen(false);
  }, [unarchive]);
  if (!onDelete && !unarchive) return null;
  const label = agent.title || t("agentList.fallbackTitle");
  return (
    <DropdownMenu compactMode="sheet" open={open} onOpenChange={setOpen}>
      <DropdownMenuTrigger
        hitSlop={8}
        style={triggerStyle}
        accessibilityRole={isWeb ? undefined : "button"}
        accessibilityLabel={t("subagents.actionsMenu", { label })}
        testID={`agent-row-menu-${agent.serverId}-${agent.id}`}
      >
        {renderTriggerIcon}
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" width={240} sheetTitle={label}>
        {unarchive ? (
          <MenuItem
            testID={`agent-row-menu-unarchive-${agent.serverId}-${agent.id}`}
            leading={unarchiveLeadingIcon}
            onSelect={handleUnarchive}
            disabled={unarchive.reason !== null}
            description={unarchive.reason ?? undefined}
            status={unarchive.pending ? "pending" : undefined}
            pendingLabel={t("workspace.route.recovery.restoringAction")}
            closeOnSelect={false}
          >
            {unarchive.label}
          </MenuItem>
        ) : null}
        {onDelete ? (
          <MenuItem
            testID={`agent-row-menu-delete-${agent.serverId}-${agent.id}`}
            leading={deleteLeadingIcon}
            onSelect={onDelete}
          >
            {t("agentList.archiveSheet.delete")}
          </MenuItem>
        ) : null}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** The long-press sheet's actions for an archived conversation (the mobile way in). */
export function ArchivedAgentSheetActions({
  agent,
  onClose,
}: {
  agent: AggregatedAgent;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const onDelete = useArchivedAgentDelete(agent);
  const unarchive = useArchivedAgentUnarchive(agent, true);
  const handleDelete = useCallback(() => {
    onClose();
    onDelete?.();
  }, [onClose, onDelete]);
  const handleUnarchive = useCallback(async () => {
    if (await unarchive?.onUnarchive()) onClose();
  }, [onClose, unarchive]);
  return (
    <View style={styles.sheetActions}>
      {unarchive ? (
        <>
          <Button
            variant="secondary"
            size="sm"
            leftIcon={unarchive.pending ? undefined : RotateCw}
            onPress={handleUnarchive}
            disabled={unarchive.reason !== null || unarchive.pending}
            testID="agent-action-unarchive"
          >
            {unarchive.pending ? t("workspace.route.recovery.restoringAction") : unarchive.label}
          </Button>
          {unarchive.reason ? <Text style={styles.unavailable}>{unarchive.reason}</Text> : null}
        </>
      ) : null}
      {onDelete ? (
        <Button
          variant="destructive"
          size="sm"
          leftIcon={Trash2}
          onPress={handleDelete}
          disabled={unarchive?.pending === true}
          testID="agent-action-delete"
        >
          {t("agentList.archiveSheet.delete")}
        </Button>
      ) : (
        <Text style={styles.unavailable}>{t("agentList.archiveSheet.cannotDelete")}</Text>
      )}
    </View>
  );
}

function triggerStyle({ hovered = false }: PressableStateCallbackType & { hovered?: boolean }) {
  return [styles.trigger, hovered && styles.triggerHovered];
}

const styles = StyleSheet.create((theme) => ({
  trigger: {
    padding: 2,
    borderRadius: 4,
    marginLeft: theme.spacing[2],
  },
  triggerHovered: {
    backgroundColor: theme.colors.surface2,
  },
  sheetActions: {
    gap: theme.spacing[2],
  },
  unavailable: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    textAlign: "center",
  },
}));
