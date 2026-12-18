// Settings > About > Version history: every CHANGELOG.md section, newest first, with the
// running version marked.

import { ChevronDown, ChevronLeft, ChevronRight } from "lucide-react-native";
import { type ReactNode, useCallback, useState } from "react";
import { Pressable, Text, View } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { ChangelogNotes, ChangelogStatus } from "@/changelog/changelog-notes-view";
import { type ChangelogEntry, normalizeVersion } from "@/changelog/parse-changelog";
import { CHANGELOG_SOURCE_URL, CHANGELOG_WEB_URL, useChangelog } from "@/changelog/use-changelog";
import { SettingsSection } from "@/screens/settings/settings-section";
import { settingsStyles } from "@/styles/settings";
import { openExternalUrl } from "@/utils/open-external-url";

export function VersionHistorySection({
  appVersion,
  onBack,
}: {
  appVersion: string | null;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const changelog = useChangelog();
  const current = appVersion ? normalizeVersion(appVersion) : null;
  const entries = changelog.data ?? [];
  const retry = useCallback(() => void changelog.refetch(), [changelog]);
  const openWeb = useCallback(() => {
    if (CHANGELOG_WEB_URL) void openExternalUrl(CHANGELOG_WEB_URL);
  }, []);

  let content: ReactNode;
  if (!CHANGELOG_SOURCE_URL) {
    content = (
      <Text style={settingsStyles.rowHint}>{t("settings.about.versionHistory.unavailable")}</Text>
    );
  } else if (entries.length > 0) {
    const hasCurrent = entries.some((entry) => entry.version !== null && entry.version === current);
    content = (
      <View style={settingsStyles.card}>
        {entries.map((entry, index) => {
          const isCurrent = entry.version !== null && entry.version === current;
          return (
            <VersionRow
              key={entry.version ?? "unreleased"}
              entry={entry}
              isCurrent={isCurrent}
              initiallyExpanded={hasCurrent ? isCurrent : index === 0}
              showBorder={index > 0}
            />
          );
        })}
      </View>
    );
  } else {
    let kind: "loading" | "failed" | "empty" = "empty";
    if (changelog.isPending) kind = "loading";
    else if (changelog.isError) kind = "failed";
    content = (
      <ChangelogStatus
        kind={kind}
        loadingText={t("settings.about.versionHistory.loading")}
        failedText={t("settings.about.versionHistory.failed")}
        emptyText={t("settings.about.versionHistory.empty")}
        onRetry={retry}
        testID="version-history"
      />
    );
  }

  return (
    <SettingsSection title={t("settings.about.versionHistory.title")}>
      <View style={styles.toolbar}>
        <Button
          variant="ghost"
          size="sm"
          leftIcon={ChevronLeft}
          onPress={onBack}
          testID="version-history-back"
        >
          {t("settings.about.versionHistory.back")}
        </Button>
        {CHANGELOG_WEB_URL ? (
          <Button
            variant="outline"
            size="sm"
            onPress={openWeb}
            testID="version-history-view-on-web"
          >
            {t("desktop.updates.notes.viewOnWeb")}
          </Button>
        ) : null}
      </View>
      <View style={styles.list}>{content}</View>
    </SettingsSection>
  );
}

function VersionRow({
  entry,
  isCurrent,
  initiallyExpanded,
  showBorder,
}: {
  entry: ChangelogEntry;
  isCurrent: boolean;
  initiallyExpanded: boolean;
  showBorder: boolean;
}) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(initiallyExpanded);
  const toggle = useCallback(() => setExpanded((value) => !value), []);
  const id = entry.version ?? "unreleased";
  const label = entry.version ?? t("settings.about.versionHistory.unreleased");
  return (
    <View
      style={showBorder ? settingsStyles.rowBorder : undefined}
      testID={`version-history-entry-${id}`}
    >
      <Pressable
        style={styles.entryHeader}
        onPress={toggle}
        accessibilityRole="button"
        accessibilityState={expanded ? EXPANDED : COLLAPSED}
        accessibilityLabel={label}
        testID={`version-history-toggle-${id}`}
      >
        {expanded ? <ThemedChevronDown /> : <ThemedChevronRight />}
        <Text style={styles.entryVersion}>{label}</Text>
        {isCurrent ? (
          <View style={styles.badge} testID="version-history-current">
            <Text style={styles.badgeText}>{t("settings.about.versionHistory.current")}</Text>
          </View>
        ) : null}
        {entry.date ? <Text style={styles.entryDate}>{entry.date}</Text> : null}
      </Pressable>
      {expanded ? (
        <View style={styles.entryBody} testID={`version-history-notes-${id}`}>
          <ChangelogNotes notes={entry.notes} />
        </View>
      ) : null}
    </View>
  );
}

const EXPANDED = { expanded: true };
const COLLAPSED = { expanded: false };

const ThemedChevronDown = withUnistyles(ChevronDown, (theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
}));
const ThemedChevronRight = withUnistyles(ChevronRight, (theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
}));

const styles = StyleSheet.create((theme) => ({
  toolbar: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
    marginBottom: theme.spacing[3],
  },
  list: {
    gap: theme.spacing[3],
  },
  entryHeader: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
    paddingHorizontal: theme.spacing[4],
    paddingVertical: theme.spacing[3],
  },
  entryVersion: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: "600",
  },
  entryDate: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginLeft: "auto",
  },
  badge: {
    backgroundColor: theme.colors.accent,
    borderRadius: theme.borderRadius.full,
    paddingHorizontal: theme.spacing[2],
    paddingVertical: 1,
  },
  badgeText: {
    color: theme.colors.accentForeground,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
  entryBody: {
    paddingLeft: theme.spacing[8],
    paddingRight: theme.spacing[4],
    paddingBottom: theme.spacing[3],
  },
}));
