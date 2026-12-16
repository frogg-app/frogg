// "What's new" for an available update: the new version's CHANGELOG.md section, read in
// the app, with Install beside it and a link out to the web changelog.

import { type ReactNode, useCallback, useMemo } from "react";
import { Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ChangelogNotes, ChangelogStatus } from "@/changelog/changelog-notes-view";
import { findChangelogEntry } from "@/changelog/parse-changelog";
import { CHANGELOG_WEB_URL, useChangelog } from "@/changelog/use-changelog";
import { openExternalUrl } from "@/utils/open-external-url";

export interface UpdateNotesSheetProps {
  visible: boolean;
  onClose: () => void;
  /** Version being offered, e.g. `1.7.4`; null when the feed did not say. */
  version: string | null;
  installLabel: string;
  installDisabled: boolean;
  onInstall: () => void;
}

export function UpdateNotesSheet({
  visible,
  onClose,
  version,
  installLabel,
  installDisabled,
  onInstall,
}: UpdateNotesSheetProps) {
  const { t } = useTranslation();
  const changelog = useChangelog(visible);
  const header = useMemo<SheetHeader>(
    () => ({
      title: version
        ? t("desktop.updates.notes.title", { version })
        : t("desktop.updates.notes.titleGeneric"),
    }),
    [t, version],
  );
  const match = useMemo(() => {
    const entries = changelog.data ?? [];
    if (version) return findChangelogEntry(entries, version);
    const latest = entries[0];
    return latest ? { entry: latest, exact: true } : null;
  }, [changelog.data, version]);

  const retry = useCallback(() => void changelog.refetch(), [changelog]);
  const openWeb = useCallback(() => {
    if (CHANGELOG_WEB_URL) void openExternalUrl(CHANGELOG_WEB_URL);
  }, []);
  const footer = useMemo(
    () => (
      <View style={styles.footer}>
        {CHANGELOG_WEB_URL ? (
          <Text
            style={styles.link}
            accessibilityRole="link"
            onPress={openWeb}
            testID="update-notes-view-on-web"
          >
            {t("desktop.updates.notes.viewOnWeb")}
          </Text>
        ) : (
          <View />
        )}
        <Button
          variant="default"
          size="sm"
          onPress={onInstall}
          disabled={installDisabled}
          testID="update-notes-install"
        >
          {installLabel}
        </Button>
      </View>
    ),
    [installDisabled, installLabel, onInstall, openWeb, t],
  );

  let body: ReactNode;
  if (match) {
    body = (
      <>
        {match.exact ? null : (
          <Alert
            variant="info"
            description={t("desktop.updates.notes.unreleasedHint", {
              version: version ?? "",
            })}
          />
        )}
        <ChangelogNotes notes={match.entry.notes} />
      </>
    );
  } else {
    let kind: "loading" | "failed" | "empty" = "empty";
    if (changelog.isPending && changelog.fetchStatus !== "idle") kind = "loading";
    else if (changelog.isError) kind = "failed";
    body = (
      <ChangelogStatus
        kind={kind}
        loadingText={t("desktop.updates.notes.loading")}
        failedText={t("desktop.updates.notes.failed")}
        emptyText={t("desktop.updates.notes.empty")}
        onRetry={retry}
        testID="update-notes"
      />
    );
  }

  return (
    <AdaptiveModalSheet
      visible={visible}
      onClose={onClose}
      header={header}
      footer={footer}
      desktopMaxWidth={640}
      testID="update-notes-sheet"
    >
      <View style={styles.body}>{body}</View>
    </AdaptiveModalSheet>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: {
    gap: theme.spacing[3],
  },
  footer: {
    flex: 1,
    width: "100%",
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[3],
  },
  link: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    textDecorationLine: "underline",
  },
}));
