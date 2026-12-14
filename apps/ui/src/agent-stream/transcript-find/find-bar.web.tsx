import { useCallback, useEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import {
  Pressable,
  Text,
  View,
  type NativeSyntheticEvent,
  type TextInputKeyPressEventData,
} from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { ChevronDown, ChevronUp, X } from "lucide-react-native";
import { EditingTextInput, type EditingTextInputHandle } from "@/components/ui/text-input";
import type { TranscriptFind } from "./use-transcript-find";

interface TranscriptFindBarProps {
  find: TranscriptFind;
  /** The step Enter takes; Shift+Enter takes the other. Defaults to older (-1). */
  enterStep?: 1 | -1;
  /** Placeholder and accessibility label of the input; defaults to finding in the session. */
  placeholder?: string;
}

function useStatusLabel(find: TranscriptFind): string {
  const { t } = useTranslation();
  switch (find.status.kind) {
    case "idle":
      return "";
    case "searching":
      return t("agentStream.find.searching");
    case "disconnected":
      return t("agentStream.find.disconnected");
    case "error":
      return t("agentStream.find.failed", { message: find.status.message });
    case "ready":
      return find.matchIndex === null
        ? t("agentStream.find.noResults")
        : t("agentStream.find.position", {
            current: find.matchIndex + 1,
            total: find.matchCount,
          });
  }
}

/**
 * Matches are messages, oldest first. A search lands on the newest one, so Enter and
 * the up arrow walk back through the conversation and Shift+Enter comes forward again.
 * A document lands on its first match instead and passes enterStep={1}.
 */
export function TranscriptFindBar({ find, enterStep = -1, placeholder }: TranscriptFindBarProps) {
  const { t } = useTranslation();
  const inputLabel = placeholder ?? t("agentStream.find.placeholder");
  const inputRef = useRef<EditingTextInputHandle | null>(null);
  const statusLabel = useStatusLabel(find);
  const { close, step } = find;
  const canStep = find.matchCount > 0;

  useEffect(() => {
    const handle = inputRef.current;
    handle?.focus();
    // Reopening keeps the last query; selecting it lets typing replace it, as in a browser.
    (handle?.getNativeRef() as HTMLInputElement | null)?.select();
  }, [find.focusRequest]);

  const handleKeyPress = useCallback(
    (event: NativeSyntheticEvent<TextInputKeyPressEventData>) => {
      const native = event.nativeEvent as TextInputKeyPressEventData & { shiftKey?: boolean };
      if (native.key === "Escape") {
        event.preventDefault();
        close();
        return;
      }
      if (native.key === "Enter") {
        event.preventDefault();
        step(native.shiftKey ? (-enterStep as 1 | -1) : enterStep);
      }
    },
    [close, enterStep, step],
  );
  const stepOlder = useCallback(() => step(-1), [step]);
  const stepNewer = useCallback(() => step(1), [step]);

  return (
    <View style={styles.bar} testID="transcript-find-bar">
      <EditingTextInput
        ref={inputRef}
        initialValue={find.query}
        onChangeText={find.setQuery}
        onKeyPress={handleKeyPress}
        placeholder={inputLabel}
        placeholderTextColor={styles.placeholder.color}
        accessibilityLabel={inputLabel}
        style={styles.input}
        testID="transcript-find-input"
      />
      <Text
        style={find.status.kind === "error" ? styles.errorLabel : styles.statusLabel}
        accessibilityLiveRegion="polite"
        testID="transcript-find-status"
      >
        {statusLabel}
      </Text>
      <Pressable
        onPress={stepOlder}
        disabled={!canStep}
        accessibilityRole="button"
        accessibilityLabel={t("agentStream.find.previous")}
        style={styles.iconButton}
        testID="transcript-find-previous"
      >
        <ChevronUp size={16} color={canStep ? styles.icon.color : styles.disabledIcon.color} />
      </Pressable>
      <Pressable
        onPress={stepNewer}
        disabled={!canStep}
        accessibilityRole="button"
        accessibilityLabel={t("agentStream.find.next")}
        style={styles.iconButton}
        testID="transcript-find-next"
      >
        <ChevronDown size={16} color={canStep ? styles.icon.color : styles.disabledIcon.color} />
      </Pressable>
      <Pressable
        onPress={close}
        accessibilityRole="button"
        accessibilityLabel={t("agentStream.find.close")}
        style={styles.iconButton}
        testID="transcript-find-close"
      >
        <X size={16} color={styles.icon.color} />
      </Pressable>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  bar: {
    position: "absolute",
    top: theme.spacing[2],
    right: theme.spacing[4],
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingLeft: theme.spacing[3],
    paddingRight: theme.spacing[1],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
    zIndex: 10,
    ...theme.shadow.sm,
  },
  input: {
    width: 220,
    paddingVertical: theme.spacing[1],
    fontSize: theme.fontSize.sm,
    color: theme.colors.foreground,
    outlineStyle: "none",
  } as object,
  placeholder: {
    color: theme.colors.foregroundMuted,
  },
  statusLabel: {
    minWidth: 64,
    maxWidth: 240,
    fontSize: theme.fontSize.sm,
    color: theme.colors.foregroundMuted,
    textAlign: "right",
  },
  errorLabel: {
    minWidth: 64,
    maxWidth: 240,
    fontSize: theme.fontSize.sm,
    color: theme.colors.destructive,
    textAlign: "right",
  },
  iconButton: {
    padding: theme.spacing[1],
    borderRadius: theme.borderRadius.md,
  },
  icon: {
    color: theme.colors.foreground,
  },
  disabledIcon: {
    color: theme.colors.foregroundMuted,
  },
}));
