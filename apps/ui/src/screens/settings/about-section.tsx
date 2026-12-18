import { isDev } from "@/constants/platform";
import { useCallback, useMemo, useState } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Trans, useTranslation } from "react-i18next";
import { brand } from "@frogg/branding";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { useAppSettings } from "@/hooks/use-settings";
import { openHostOverview } from "@/navigation/settings-navigation";
import { SettingsSection } from "@/screens/settings/settings-section";
import { useHostRuntimeIsConnected, useHosts } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import type { HostProfile } from "@/types/host-connection";
import { DesktopUpdatesSection } from "@/desktop/updates/desktop-updates-section";
import { MobileUpdatesSection } from "@/mobile/updates/mobile-updates-section";
import { formatVersionWithPrefix } from "@/desktop/updates/desktop-updates";
import { settingsStyles } from "@/styles/settings";
import { VersionHistorySection } from "@/screens/settings/version-history-section";
import { openExternalUrl } from "@/utils/open-external-url";

// Attribution targets: the project each build is based on, not this build's own source.
const FROGG_URL = "https://github.com/frogg-app/frogg";
const PASEO_URL = "https://github.com/getpaseo/paseo";
/** This build's own source: the brand's `links.source`, else its distribution repository. */
const SOURCE_URL = brand.links.source ?? brand.distribution.repositoryUrl;

export interface AboutSectionProps {
  appVersion: string | null;
  appVersionText: string;
  isDesktopApp: boolean;
}

export function AboutSection({ appVersion, appVersionText, isDesktopApp }: AboutSectionProps) {
  const { t } = useTranslation();
  const [showHistory, setShowHistory] = useState(false);
  const openHistory = useCallback(() => setShowHistory(true), []);
  const closeHistory = useCallback(() => setShowHistory(false), []);
  if (showHistory) {
    return <VersionHistorySection appVersion={appVersion} onBack={closeHistory} />;
  }
  return (
    <>
      <SettingsSection title={t("settings.about.title")}>
        <View style={settingsStyles.card}>
          <View style={settingsStyles.row}>
            <View style={settingsStyles.rowContent}>
              <Text style={settingsStyles.rowTitle}>{t("settings.about.appVersion")}</Text>
              <Text style={settingsStyles.rowHint}>{t("settings.about.thisDevice")}</Text>
            </View>
            <Text style={styles.aboutValue}>{appVersionText}</Text>
          </View>
          <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
            <View style={settingsStyles.rowContent}>
              <Text style={settingsStyles.rowTitle}>
                {t("settings.about.versionHistory.title")}
              </Text>
              <Text style={settingsStyles.rowHint}>{t("settings.about.versionHistory.hint")}</Text>
            </View>
            <Button
              variant="outline"
              size="sm"
              onPress={openHistory}
              testID="settings-about-version-history"
            >
              {t("settings.about.versionHistory.open")}
            </Button>
          </View>
          {SOURCE_URL ? <SourceRow url={SOURCE_URL} /> : null}
        </View>
      </SettingsSection>
      {brand.distribution.updateMode === "disabled" ? null : (
        <UpdatesSection appVersion={appVersion} isDesktopApp={isDesktopApp} />
      )}
      <ConnectedHostsSection clientVersion={appVersion} />
      {isDev ? null : <DeveloperOptionsToggle />}
      <Attribution />
    </>
  );
}

function UpdatesSection({
  appVersion,
  isDesktopApp,
}: {
  appVersion: string | null;
  isDesktopApp: boolean;
}) {
  return isDesktopApp ? (
    <DesktopUpdatesSection appVersion={appVersion} />
  ) : (
    <MobileUpdatesSection appVersion={appVersion} />
  );
}

function SourceRow({ url }: { url: string }) {
  const { t } = useTranslation();
  const handleOpen = useCallback(() => {
    void openExternalUrl(url);
  }, [url]);
  return (
    <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
      <View style={settingsStyles.rowContent}>
        <Text style={settingsStyles.rowTitle}>{t("settings.about.source")}</Text>
        <Text style={settingsStyles.rowHint} numberOfLines={1}>
          {url.replace(/^https:\/\//, "")}
        </Text>
      </View>
      <Button variant="outline" size="sm" onPress={handleOpen} testID="settings-about-source">
        {t("settings.about.sourceOpen")}
      </Button>
    </View>
  );
}

// Deliberately at the bottom of About: the Developer section installs beta builds, which
// most people never need to see. Development builds always show it, so they skip the toggle.
function DeveloperOptionsToggle() {
  const { t } = useTranslation();
  const { settings, updateSettings } = useAppSettings();
  const handleChange = useCallback(
    (developerOptions: boolean) => {
      void updateSettings({ developerOptions }).catch(() => undefined);
    },
    [updateSettings],
  );
  return (
    <SettingsSection title={t("settings.sections.developer")}>
      <View style={settingsStyles.card}>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>
              {t("settings.about.developerOptions.title")}
            </Text>
            <Text style={settingsStyles.rowHint}>{t("settings.about.developerOptions.hint")}</Text>
          </View>
          <Switch
            value={settings.developerOptions}
            onValueChange={handleChange}
            accessibilityLabel={t("settings.about.developerOptions.title")}
            testID="settings-about-developer-options"
          />
        </View>
      </View>
    </SettingsSection>
  );
}

function Attribution() {
  const isStockBrand = brand.legacyFrogg;
  const handleOpenUpstream = useCallback(() => {
    void openExternalUrl(isStockBrand ? PASEO_URL : FROGG_URL);
  }, [isStockBrand]);
  const components = useMemo(
    () => ({
      upstream: (
        <Text
          style={styles.attributionLink}
          accessibilityRole="link"
          onPress={handleOpenUpstream}
        />
      ),
    }),
    [handleOpenUpstream],
  );
  return (
    <Text style={styles.attribution} testID="settings-about-attribution">
      <Trans
        i18nKey={isStockBrand ? "settings.about.attributionUpstream" : "settings.about.attribution"}
        components={components}
      />
    </Text>
  );
}

function normalizeVersion(version: string | null | undefined): string | null {
  const trimmed = version?.trim();
  if (!trimmed) return null;
  return trimmed.replace(/^v/i, "");
}

function ConnectedHostsSection({ clientVersion }: { clientVersion: string | null }) {
  const { t } = useTranslation();
  const hosts = useHosts();
  if (hosts.length === 0) {
    return null;
  }
  return (
    <SettingsSection title={t("settings.about.connectedHosts")}>
      <View style={settingsStyles.card}>
        {hosts.map((host, index) => (
          <HostVersionRow
            key={host.serverId}
            host={host}
            showBorder={index > 0}
            clientVersion={clientVersion}
          />
        ))}
      </View>
    </SettingsSection>
  );
}

function HostVersionRow({
  host,
  showBorder,
  clientVersion,
}: {
  host: HostProfile;
  showBorder: boolean;
  clientVersion: string | null;
}) {
  const { t } = useTranslation();
  const isConnected = useHostRuntimeIsConnected(host.serverId);
  const daemonVersion = useSessionStore(
    (state) => state.sessions[host.serverId]?.serverInfo?.version ?? null,
  );

  const rowStyle = useMemo(
    () => [settingsStyles.row, showBorder && settingsStyles.rowBorder],
    [showBorder],
  );

  const normalizedHost = normalizeVersion(daemonVersion);
  const normalizedClient = normalizeVersion(clientVersion);
  const isMismatch =
    normalizedHost !== null && normalizedClient !== null && normalizedHost !== normalizedClient;

  let valueText: string;
  if (!isConnected) {
    valueText = t("settings.about.offline");
  } else if (normalizedHost) {
    valueText = formatVersionWithPrefix(normalizedHost);
  } else {
    valueText = "—";
  }

  const valueStyle = useMemo(
    () => [styles.aboutValue, isMismatch && styles.aboutVersionMismatch],
    [isMismatch],
  );

  const handleUpdate = useCallback(() => openHostOverview(host.serverId), [host.serverId]);

  // A host on another version is the one place someone notices the daemon is behind, so the
  // row offers the way out. The update itself stays on the host page: it has the channel,
  // the progress and the reconnect wait, none of which belong in a one-line About row.
  const showUpdate = isConnected && isMismatch;

  return (
    <View style={rowStyle}>
      <View style={settingsStyles.rowContent}>
        <Text style={settingsStyles.rowTitle} numberOfLines={1}>
          {host.label}
        </Text>
        {isMismatch ? (
          <Text style={settingsStyles.rowHint}>{t("settings.about.versionDiffers")}</Text>
        ) : null}
      </View>
      <View style={styles.hostTrailing}>
        <Text style={valueStyle}>{valueText}</Text>
        {showUpdate ? (
          <Button
            variant="outline"
            size="sm"
            onPress={handleUpdate}
            testID={`settings-about-host-update-${host.serverId}`}
          >
            {t("settings.about.updateHost")}
          </Button>
        ) : null}
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  aboutValue: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
  },
  hostTrailing: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
  },
  aboutVersionMismatch: {
    color: theme.colors.palette.amber[500],
  },
  attribution: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    paddingHorizontal: theme.spacing[2],
  },
  attributionLink: {
    color: theme.colors.foreground,
    textDecorationLine: "underline",
  },
}));
