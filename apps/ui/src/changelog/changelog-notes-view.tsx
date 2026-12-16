import { ActivityIndicator, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { MarkdownRenderer } from "@/components/markdown/renderer";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";

const ThemedSpinner = withUnistyles(ActivityIndicator, (theme) => ({
  color: theme.colors.foregroundMuted,
}));

/** Loading, failure (with retry) and empty states shared by changelog surfaces. */
export function ChangelogStatus({
  kind,
  loadingText,
  failedText,
  emptyText,
  onRetry,
  testID,
}: {
  kind: "loading" | "failed" | "empty";
  loadingText: string;
  failedText: string;
  emptyText: string;
  onRetry: () => void;
  testID?: string;
}) {
  const { t } = useTranslation();
  if (kind === "loading") {
    return (
      <View style={styles.status} testID={testID ? `${testID}-loading` : undefined}>
        <ThemedSpinner size="small" />
        <Text style={styles.statusText}>{loadingText}</Text>
      </View>
    );
  }
  if (kind === "failed") {
    return (
      <View style={styles.failed} testID={testID ? `${testID}-failed` : undefined}>
        <Alert variant="error" description={failedText} />
        <Button variant="outline" size="sm" onPress={onRetry}>
          {t("common.actions.retry")}
        </Button>
      </View>
    );
  }
  return (
    <Text style={styles.statusText} testID={testID ? `${testID}-empty` : undefined}>
      {emptyText}
    </Text>
  );
}

export function ChangelogNotes({ notes }: { notes: string }) {
  return <MarkdownRenderer text={notes} compact />;
}

const styles = StyleSheet.create((theme) => ({
  status: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingVertical: theme.spacing[3],
  },
  statusText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  failed: {
    gap: theme.spacing[2],
    alignItems: "flex-start",
  },
}));
