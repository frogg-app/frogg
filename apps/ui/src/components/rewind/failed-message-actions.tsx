import { memo, useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View } from "react-native";
import { RotateCcw, Trash2 } from "lucide-react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { ICON_SIZE, type Theme } from "@/styles/theme";
import type { FailedUserTurn } from "@/agent-stream/failed-turns";

type FailedMessageAction = "retry" | "remove";

const ThemedRotateCcw = withUnistyles(RotateCcw);
const ThemedTrash2 = withUnistyles(Trash2);

const foregroundColorMapping = (theme: Theme) => ({ color: theme.colors.foreground });
const foregroundMutedColorMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });
const destructiveColorMapping = (theme: Theme) => ({ color: theme.colors.destructive });

interface FailedMessageActionsProps {
  failedTurn: FailedUserTurn;
  /** The provider can rewind its conversation, which retrying a recorded prompt needs. */
  canRewind: boolean;
  /** The failed prompt's text; retry restores it into the composer. */
  messageText: string;
  /**
   * `dismiss` takes an unrecorded prompt out of the timeline; otherwise the conversation is
   * rewound to it. Empty `rewoundText` restores nothing to the composer.
   */
  onAction: (input: { dismiss: boolean; rewoundText: string }) => Promise<void> | void;
  disabled?: boolean;
}

/**
 * Inline actions on a prompt whose turn failed, beside its copy button in place of the
 * rewind menu. Remove is offered only when the provider has no record of the prompt; a
 * recorded prompt can only be retried, by rewinding, while nothing but failures follow it.
 */
export const FailedMessageActions = memo(function FailedMessageActions({
  failedTurn,
  canRewind,
  messageText,
  onAction,
  disabled = false,
}: FailedMessageActionsProps) {
  const { t } = useTranslation();
  const [pendingAction, setPendingAction] = useState<FailedMessageAction | null>(null);
  const isLocked = disabled || pendingAction !== null;
  const showRetry = failedTurn.unrecorded || (failedTurn.retractable && canRewind);
  const showRemove = failedTurn.unrecorded;

  const handlePress = useCallback(
    async (action: FailedMessageAction) => {
      if (isLocked) return;
      setPendingAction(action);
      try {
        await onAction({
          dismiss: failedTurn.unrecorded,
          rewoundText: action === "retry" ? messageText : "",
        });
      } catch {
        // The mutation owns the toast.
      } finally {
        setPendingAction(null);
      }
    },
    [failedTurn.unrecorded, isLocked, messageText, onAction],
  );
  const handleRetry = useCallback(() => handlePress("retry"), [handlePress]);
  const handleRemove = useCallback(() => handlePress("remove"), [handlePress]);

  return (
    <>
      {showRetry ? (
        <FailedMessageActionButton
          action="retry"
          label={t("rewind.failedMessage.retry")}
          disabled={isLocked}
          onPress={handleRetry}
        />
      ) : null}
      {showRemove ? (
        <FailedMessageActionButton
          action="remove"
          label={t("rewind.failedMessage.remove")}
          disabled={isLocked}
          onPress={handleRemove}
        />
      ) : null}
    </>
  );
});

interface FailedMessageActionButtonProps {
  action: FailedMessageAction;
  label: string;
  disabled: boolean;
  onPress: () => void;
}

function FailedMessageActionButton({
  action,
  label,
  disabled,
  onPress,
}: FailedMessageActionButtonProps) {
  const pressableStyle = useMemo(
    () => [styles.trigger, disabled ? styles.triggerDisabled : null],
    [disabled],
  );
  return (
    <Tooltip delayDuration={250} enabledOnDesktop enabledOnMobile={false}>
      <TooltipTrigger asChild>
        <View style={styles.triggerSlot} collapsable={false}>
          <Pressable
            accessibilityLabel={label}
            accessibilityRole="button"
            disabled={disabled}
            onPress={onPress}
            style={pressableStyle}
            testID={`failed-message-${action}`}
          >
            {({ hovered }) =>
              action === "retry" ? (
                <ThemedRotateCcw
                  size={ICON_SIZE.sm}
                  uniProps={hovered ? foregroundColorMapping : foregroundMutedColorMapping}
                />
              ) : (
                <ThemedTrash2
                  size={ICON_SIZE.sm}
                  uniProps={hovered ? destructiveColorMapping : foregroundMutedColorMapping}
                />
              )
            }
          </Pressable>
        </View>
      </TooltipTrigger>
      <TooltipContent side="top" align="center" offset={8}>
        <Text style={styles.tooltipText}>{label}</Text>
      </TooltipContent>
    </Tooltip>
  );
}

const styles = StyleSheet.create((theme) => ({
  trigger: {
    padding: theme.spacing[1],
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: "transparent",
  },
  triggerDisabled: {
    opacity: theme.opacity[50],
  },
  triggerSlot: {
    alignSelf: "center",
  },
  tooltipText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
}));
