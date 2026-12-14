import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { isNative } from "@/constants/platform";
import {
  getActiveConfirmDialogRequest,
  settleConfirmDialogRequest,
  subscribeConfirmDialogRequests,
} from "@/utils/confirm-dialog";

/** A confirmation's title names what it acts on, often a conversation's sentence-long title. */
const CONFIRM_TITLE_LINES = 3;

/**
 * Renders whatever `confirmDialog()` is currently asking, in Frogg's own modal.
 *
 * Mounted once at the app root. Requests raised before this mounts are queued by the store and
 * shown as soon as it subscribes, and further requests are answered one after another.
 */
export function ConfirmDialogHost() {
  const { t } = useTranslation();
  const request = useSyncExternalStore(
    subscribeConfirmDialogRequests,
    getActiveConfirmDialogRequest,
    getActiveConfirmDialogRequest,
  );

  const requestId = request?.id ?? null;
  // Every request opens with its option off: opting in is always a deliberate act.
  const [optionChecked, setOptionChecked] = useState(false);
  useEffect(() => {
    setOptionChecked(false);
  }, [requestId]);
  const settle = useCallback(
    (confirmed: boolean) => {
      if (requestId === null) return;
      settleConfirmDialogRequest(requestId, confirmed, optionChecked);
    },
    [optionChecked, requestId],
  );
  const handleCancel = useCallback(() => settle(false), [settle]);
  const handleConfirm = useCallback(() => settle(true), [settle]);

  // Escape already cancels through the sheet's own overlay handling; Enter is ours to add so the
  // keyboard answer matches what a platform dialog used to do.
  useEffect(() => {
    if (isNative || requestId === null) return;
    const target = (globalThis as { window?: Window }).window;
    if (!target) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Enter") return;
      event.preventDefault();
      event.stopPropagation();
      settleConfirmDialogRequest(requestId, true, optionChecked);
    };
    target.addEventListener("keydown", onKeyDown, true);
    return () => target.removeEventListener("keydown", onKeyDown, true);
  }, [optionChecked, requestId]);

  const header = useMemo<SheetHeader>(
    () => ({ title: request?.input.title ?? "", titleLines: CONFIRM_TITLE_LINES }),
    [request?.input.title],
  );

  if (!request) return null;

  const { message, confirmLabel, cancelLabel, destructive, option } = request.input;

  return (
    <AdaptiveModalSheet
      key={request.id}
      visible
      header={header}
      onClose={handleCancel}
      testID="confirm-dialog"
    >
      <View style={styles.body}>
        <Text style={styles.message} testID="confirm-dialog-message">
          {message}
        </Text>
        {option ? (
          <View style={styles.option}>
            <View style={styles.optionRow}>
              <Text style={styles.optionLabel}>{option.label}</Text>
              <Switch
                value={optionChecked}
                onValueChange={setOptionChecked}
                accessibilityLabel={option.label}
                testID="confirm-dialog-option"
              />
            </View>
            {optionChecked && option.warning ? (
              <Text style={styles.optionWarning} testID="confirm-dialog-option-warning">
                {option.warning}
              </Text>
            ) : null}
          </View>
        ) : null}
        <View style={styles.actions}>
          <Button
            variant="secondary"
            size="sm"
            style={styles.actionButton}
            onPress={handleCancel}
            testID="confirm-dialog-cancel"
          >
            {cancelLabel ?? t("common.actions.cancel")}
          </Button>
          <Button
            variant={destructive ? "destructive" : "default"}
            size="sm"
            style={styles.actionButton}
            onPress={handleConfirm}
            testID="confirm-dialog-confirm"
          >
            {confirmLabel ?? t("common.actions.confirm")}
          </Button>
        </View>
      </View>
    </AdaptiveModalSheet>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: {
    gap: theme.spacing[4],
    paddingBottom: theme.spacing[2],
  },
  message: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    lineHeight: theme.fontSize.base * 1.5,
  },
  option: {
    gap: theme.spacing[2],
  },
  optionRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[3],
  },
  optionLabel: {
    flex: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  optionWarning: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.5,
  },
  actions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  actionButton: {
    flex: 1,
  },
}));
