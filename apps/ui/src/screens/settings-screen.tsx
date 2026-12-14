import { isDev } from "@/constants/platform";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ComponentType, ReactNode } from "react";
import { ScrollView, Text, View, type PressableStateCallbackType } from "react-native";
import {
  EditingTextInput as TextInput,
  type EditingTextInputHandle,
} from "@/components/ui/text-input";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { StyleSheet, useUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { Buffer } from "buffer";
import { FolderGit2 } from "lucide-react-native";
import { DropdownTrigger } from "@/components/ui/dropdown-trigger";
import { ScreenTitle } from "@/components/headers/screen-title";
import { HeaderIconBadge } from "@/components/headers/header-icon-badge";
import { SettingsSection } from "@/screens/settings/settings-section";
import { AppearanceSection } from "@/screens/settings/appearance/appearance-section";
import {
  useAppSettings,
  parseSessionReadDelaySeconds,
  parseTerminalScrollbackLines,
  type AppSettings,
  type SessionReadMode,
  type SendBehavior,
  type ServiceUrlBehavior,
} from "@/hooks/use-settings";
import { useHosts } from "@/runtime/host-runtime";
import { BackHeader } from "@/components/headers/back-header";
import { ScreenHeader } from "@/components/headers/screen-header";
import { AddHostMethodModal } from "@/components/add-host-method-modal";
import { AddHostModal } from "@/components/add-host-modal";
import { AddRemoteSshHostModal } from "@/components/add-remote-ssh-host-modal";
import { DeployToHostModal } from "@/components/ssh-deploy/deploy-to-host-modal";
import { PairLinkModal } from "@/components/pair-link-modal";
import { PairWithCodeModal } from "@/device-access/pair-with-code-modal";
import { KeyboardShortcutsSection } from "@/screens/settings/keyboard-shortcuts-section";
import { AboutSection } from "@/screens/settings/about-section";
import { DeveloperSection } from "@/screens/settings/developer/developer-section";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem } from "@/components/ui/dropdown-menu";
import { DesktopPermissionsSection } from "@/desktop/components/desktop-permissions-section";
import { DesktopDownloadsSection } from "@/desktop/components/desktop-downloads-section";
import { DesktopNotificationsSection } from "@/desktop/components/desktop-notifications-section";
import { brand } from "@frogg/branding";
import { CompanionSection } from "@/screens/settings/companion-section";
import { VoiceAlertsSection } from "@/screens/settings/voice-alerts-section";
import { BrowserDataSection } from "@/desktop/browser/settings/browser-data-section";
import { isElectronRuntime } from "@/desktop/host";
import { formatVersionWithPrefix } from "@/desktop/updates/desktop-updates";
import { resolveAppVersion } from "@/utils/app-version";
import { useAppDiagnosticStore } from "@/diagnostics/store";
import { settingsStyles } from "@/styles/settings";
import { THINKING_TONE_NATIVE_PCM_BASE64 } from "@/utils/thinking-tone.native-pcm";
import { useVoiceAudioEngineOptional } from "@/contexts/voice-context";
import {
  LANGUAGE_OPTIONS,
  formatLanguageOptionLabel,
  parseAppLanguage,
  type AppLanguage,
  type SupportedLocale,
} from "@/localisation/locales";
import {
  HostAutomationPage,
  HostDevicesPage,
  HostAgentsPage,
  HostSettingsPage,
  HostUpdatesPage,
  HostProvidersPage,
  HostTerminalsPage,
} from "@/screens/settings/host-page";
import { HostResourcesPage } from "@/screens/settings/host-resources-section";
import { HostSkillsSection } from "@/screens/settings/skills-section";
import { HostWebClientSection } from "@/screens/settings/host-web-client-section";
import { HostDeveloperPage } from "@/screens/settings/developer/host-developer-page";
import ProjectsScreen from "@/screens/projects-screen";
import ProjectSettingsScreen from "@/screens/project-settings-screen";
import { useIsCompactFormFactor } from "@/constants/layout";
import { useKeyboardShortcutsAvailable } from "@/keyboard/availability";
import type { HostSectionSlug, SettingsSectionSlug } from "@/utils/host-routes";
import {
  leaveSettings,
  leaveSettingsFor,
  navigateSettings,
  resolveSettingsScope,
  returnFromSettings,
  type SettingsView,
} from "@/navigation/settings-navigation";
import { SettingsSidebar } from "@/screens/settings/settings-sidebar";
import { HostSecurityPage } from "@/security/security-card";
import { HOST_SECTION_ITEMS, SIDEBAR_SECTION_ITEMS } from "@/screens/settings/section-items";
import {
  resolveHiddenSectionRedirect,
  useHiddenHostSections,
  useVisibleHostSectionItems,
} from "@/screens/settings/host-section-visibility";
import { isNative } from "@/constants/platform";

// ---------------------------------------------------------------------------
// View model
// ---------------------------------------------------------------------------

function renderHostSettingsContent(
  view: Extract<SettingsView, { kind: "host" }>,
  onHostRemoved: () => void,
): ReactNode {
  switch (view.section) {
    case "updates":
      return <HostUpdatesPage serverId={view.serverId} />;
    case "automation":
      return <HostAutomationPage serverId={view.serverId} />;
    case "projects":
      return <ProjectsScreen serverId={view.serverId} />;
    case "devices":
      return <HostDevicesPage serverId={view.serverId} />;
    case "security":
      return <HostSecurityPage serverId={view.serverId} />;
    case "agents":
      return <HostAgentsPage serverId={view.serverId} />;
    case "providers":
      return <HostProvidersPage serverId={view.serverId} />;
    case "skills":
      return <HostSkillsSection serverId={view.serverId} />;
    case "terminals":
      return <HostTerminalsPage serverId={view.serverId} />;
    case "web-client":
      return <HostWebClientSection serverId={view.serverId} />;
    case "developer":
      return <HostDeveloperPage serverId={view.serverId} />;
    case "resources":
      return <HostResourcesPage serverId={view.serverId} />;
    case "host":
      return <HostSettingsPage serverId={view.serverId} onHostRemoved={onHostRemoved} />;
  }
}

// ---------------------------------------------------------------------------
// Trigger + sidebar style helpers
// ---------------------------------------------------------------------------

function themeTriggerStyle({ pressed }: PressableStateCallbackType) {
  return [styles.themeTrigger, pressed && { opacity: 0.85 }];
}

function getSendBehaviorOptions(t: TFunction) {
  return [
    {
      value: "interrupt" as const,
      label: t("settings.general.defaultSend.options.interrupt"),
    },
    {
      value: "steer" as const,
      label: t("settings.general.defaultSend.options.steer"),
    },
    {
      value: "queue" as const,
      label: t("settings.general.defaultSend.options.queue"),
    },
  ];
}

function getServiceUrlBehaviorLabel(t: TFunction, value: ServiceUrlBehavior): string {
  const labels: Record<ServiceUrlBehavior, string> = {
    ask: t("settings.general.serviceUrls.options.ask"),
    "in-app": t("settings.general.serviceUrls.options.inApp"),
    external: t("settings.general.serviceUrls.options.external"),
  };
  return labels[value];
}

function getActiveLocale(language: string | undefined): SupportedLocale {
  const parsed = parseAppLanguage(language);
  return parsed && parsed !== "system" ? parsed : "en";
}

const SERVICE_URL_BEHAVIOR_VALUES: ServiceUrlBehavior[] = ["ask", "in-app", "external"];

// ---------------------------------------------------------------------------
// Section components
// ---------------------------------------------------------------------------

interface GeneralSectionProps {
  settings: AppSettings;
  isDesktopApp: boolean;
  handleSendBehaviorChange: (behavior: SendBehavior) => void;
  handleServiceUrlBehaviorChange: (behavior: ServiceUrlBehavior) => void;
  handleLanguageChange: (language: AppLanguage) => void;
  handleTerminalScrollbackLinesChange: (lines: number) => void;
}

interface ServiceUrlBehaviorMenuItemProps {
  value: ServiceUrlBehavior;
  label: string;
  selected: boolean;
  onChange: (value: ServiceUrlBehavior) => void;
}

interface SendBehaviorMenuItemProps {
  value: SendBehavior;
  label: string;
  selected: boolean;
  onChange: (value: SendBehavior) => void;
}

function SendBehaviorMenuItem({ value, label, selected, onChange }: SendBehaviorMenuItemProps) {
  const handleSelect = useCallback(() => {
    onChange(value);
  }, [onChange, value]);
  return (
    <DropdownMenuItem selected={selected} onSelect={handleSelect}>
      {label}
    </DropdownMenuItem>
  );
}

function ServiceUrlBehaviorMenuItem({
  value,
  label,
  selected,
  onChange,
}: ServiceUrlBehaviorMenuItemProps) {
  const handleSelect = useCallback(() => {
    onChange(value);
  }, [onChange, value]);
  return (
    <DropdownMenuItem selected={selected} onSelect={handleSelect}>
      {label}
    </DropdownMenuItem>
  );
}

interface LanguageMenuItemProps {
  value: AppLanguage;
  activeLocale: SupportedLocale;
  selected: boolean;
  onChange: (value: AppLanguage) => void;
}

function LanguageMenuItem({ value, activeLocale, selected, onChange }: LanguageMenuItemProps) {
  const { t } = useTranslation();
  const handleSelect = useCallback(() => {
    onChange(value);
  }, [onChange, value]);
  const option = LANGUAGE_OPTIONS.find((entry) => entry.value === value);
  const label = option
    ? formatLanguageOptionLabel(option, activeLocale, t(option.labelKey))
    : value;

  return (
    <DropdownMenuItem selected={selected} onSelect={handleSelect}>
      {label}
    </DropdownMenuItem>
  );
}

function GeneralSection({
  settings,
  isDesktopApp,
  handleSendBehaviorChange,
  handleServiceUrlBehaviorChange,
  handleLanguageChange,
  handleTerminalScrollbackLinesChange,
}: GeneralSectionProps) {
  const { t, i18n } = useTranslation();
  const activeLocale = getActiveLocale(i18n.language);
  const sendBehaviorOptions = useMemo(() => getSendBehaviorOptions(t), [t]);
  const selectedSendBehaviorLabel =
    sendBehaviorOptions.find((option) => option.value === settings.sendBehavior)?.label ??
    settings.sendBehavior;
  const sendBehaviorDescriptionKey = `settings.general.defaultSend.descriptions.${settings.sendBehavior}`;
  const selectedLanguageOption = LANGUAGE_OPTIONS.find(
    (option) => option.value === settings.language,
  );
  const selectedLanguageLabel = selectedLanguageOption
    ? formatLanguageOptionLabel(
        selectedLanguageOption,
        activeLocale,
        t(selectedLanguageOption.labelKey),
      )
    : settings.language;
  const [terminalScrollbackValue, setTerminalScrollbackValue] = useState(
    String(settings.terminalScrollbackLines),
  );

  const handleTerminalScrollbackChangeText = useCallback((value: string) => {
    setTerminalScrollbackValue(value.replace(/[^\d]/g, ""));
  }, []);

  const commitTerminalScrollback = useCallback(() => {
    const parsed = parseTerminalScrollbackLines(terminalScrollbackValue);
    const nextValue = parsed ?? settings.terminalScrollbackLines;
    setTerminalScrollbackValue(String(nextValue));
    if (nextValue !== settings.terminalScrollbackLines) {
      handleTerminalScrollbackLinesChange(nextValue);
    }
  }, [
    handleTerminalScrollbackLinesChange,
    settings.terminalScrollbackLines,
    terminalScrollbackValue,
  ]);

  useEffect(() => {
    setTerminalScrollbackValue(String(settings.terminalScrollbackLines));
  }, [settings.terminalScrollbackLines]);

  return (
    <SettingsSection title={t("settings.general.title")}>
      <View style={settingsStyles.card}>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>{t("settings.general.defaultSend.label")}</Text>
            <Text style={settingsStyles.rowHint}>{t(sendBehaviorDescriptionKey)}</Text>
          </View>
          <DropdownMenu>
            <DropdownTrigger
              accessibilityRole="button"
              accessibilityLabel={`${t(
                "settings.general.defaultSend.label",
              )}: ${selectedSendBehaviorLabel}`}
              style={themeTriggerStyle}
            >
              <Text style={styles.themeTriggerText}>{selectedSendBehaviorLabel}</Text>
            </DropdownTrigger>
            <DropdownMenuContent side="bottom" align="end" width={200}>
              {sendBehaviorOptions.map((option) => (
                <SendBehaviorMenuItem
                  key={option.value}
                  value={option.value}
                  label={option.label}
                  selected={settings.sendBehavior === option.value}
                  onChange={handleSendBehaviorChange}
                />
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </View>
        <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>{t("settings.general.language.label")}</Text>
            <Text style={settingsStyles.rowHint}>{t("settings.general.language.description")}</Text>
          </View>
          <DropdownMenu>
            <DropdownTrigger
              accessibilityRole="button"
              accessibilityLabel={selectedLanguageLabel}
              style={themeTriggerStyle}
            >
              <Text style={styles.themeTriggerText}>{selectedLanguageLabel}</Text>
            </DropdownTrigger>
            <DropdownMenuContent side="bottom" align="end" width={300}>
              {LANGUAGE_OPTIONS.map((option) => (
                <LanguageMenuItem
                  key={option.value}
                  value={option.value}
                  activeLocale={activeLocale}
                  selected={settings.language === option.value}
                  onChange={handleLanguageChange}
                />
              ))}
            </DropdownMenuContent>
          </DropdownMenu>
        </View>
        {isDesktopApp ? (
          <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
            <View style={settingsStyles.rowContent}>
              <Text style={settingsStyles.rowTitle}>{t("settings.general.serviceUrls.label")}</Text>
              <Text style={settingsStyles.rowHint}>
                {t("settings.general.serviceUrls.description")}
              </Text>
            </View>
            <DropdownMenu>
              <DropdownTrigger style={themeTriggerStyle}>
                <Text style={styles.themeTriggerText}>
                  {getServiceUrlBehaviorLabel(t, settings.serviceUrlBehavior)}
                </Text>
              </DropdownTrigger>
              <DropdownMenuContent side="bottom" align="end" width={200}>
                {SERVICE_URL_BEHAVIOR_VALUES.map((value) => (
                  <ServiceUrlBehaviorMenuItem
                    key={value}
                    value={value}
                    label={getServiceUrlBehaviorLabel(t, value)}
                    selected={settings.serviceUrlBehavior === value}
                    onChange={handleServiceUrlBehaviorChange}
                  />
                ))}
              </DropdownMenuContent>
            </DropdownMenu>
          </View>
        ) : null}
        <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>
              {t("settings.general.terminalScrollback.label")}
            </Text>
            <Text style={settingsStyles.rowHint}>
              {t("settings.general.terminalScrollback.description")}
            </Text>
          </View>
          <TextInput
            initialValue={terminalScrollbackValue}
            onChangeText={handleTerminalScrollbackChangeText}
            onBlur={commitTerminalScrollback}
            onSubmitEditing={commitTerminalScrollback}
            keyboardType="number-pad"
            inputMode="numeric"
            selectTextOnFocus
            style={styles.terminalScrollbackInput}
            accessibilityLabel={t("settings.general.terminalScrollback.accessibilityLabel")}
          />
        </View>
        <ShowHiddenFoldersRow />
        <ArchiveWithLastSessionRow />
        <SessionReadRows />
      </View>
    </SettingsSection>
  );
}

function ArchiveWithLastSessionRow() {
  const { t } = useTranslation();
  const { settings, updateSettings } = useAppSettings();
  const handleChange = useCallback(
    (archiveWorkspaceWithLastSession: boolean) =>
      void updateSettings({ archiveWorkspaceWithLastSession }),
    [updateSettings],
  );
  return (
    <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
      <View style={settingsStyles.rowContent}>
        <Text style={settingsStyles.rowTitle}>
          {t("settings.general.archiveWithLastSession.label")}
        </Text>
        <Text style={settingsStyles.rowHint}>
          {t("settings.general.archiveWithLastSession.description")}
        </Text>
      </View>
      <Switch
        value={settings.archiveWorkspaceWithLastSession}
        onValueChange={handleChange}
        accessibilityLabel={t("settings.general.archiveWithLastSession.label")}
        testID="archive-workspace-with-last-session-toggle"
      />
    </View>
  );
}

function ShowHiddenFoldersRow() {
  const { t } = useTranslation();
  const { settings, updateSettings } = useAppSettings();
  const handleChange = useCallback(
    (showHiddenFolders: boolean) => void updateSettings({ showHiddenFolders }),
    [updateSettings],
  );
  return (
    <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
      <View style={settingsStyles.rowContent}>
        <Text style={settingsStyles.rowTitle}>{t("settings.general.hiddenFolders.label")}</Text>
        <Text style={settingsStyles.rowHint}>
          {t("settings.general.hiddenFolders.description")}
        </Text>
      </View>
      <Switch
        value={settings.showHiddenFolders}
        onValueChange={handleChange}
        accessibilityLabel={t("settings.general.hiddenFolders.label")}
        testID="show-hidden-folders-toggle"
      />
    </View>
  );
}

const SESSION_READ_MODE_VALUES: readonly SessionReadMode[] = ["automatic", "manual"];

function SessionReadModeMenuItem({
  value,
  label,
  selected,
  onChange,
}: {
  value: SessionReadMode;
  label: string;
  selected: boolean;
  onChange: (value: SessionReadMode) => void;
}) {
  const handleSelect = useCallback(() => {
    onChange(value);
  }, [onChange, value]);
  return (
    <DropdownMenuItem selected={selected} onSelect={handleSelect}>
      {label}
    </DropdownMenuItem>
  );
}

/**
 * When a "ready to review" session counts as read: after it has stayed in view for a delay, or
 * only when the user marks it read. The delay row is only shown in automatic mode.
 */
function SessionReadRows() {
  const { t } = useTranslation();
  const { settings, updateSettings } = useAppSettings();
  // The field is uncontrolled, so what it shows is written back explicitly: digits only while
  // typing, and the stored value once committed (an out-of-range entry shows what was saved).
  const delayInputRef = useRef<EditingTextInputHandle>(null);
  const delayTextRef = useRef(String(settings.sessionReadDelaySeconds));
  const showDelay = useCallback((text: string) => {
    delayTextRef.current = text;
    if (delayInputRef.current && delayInputRef.current.getText() !== text) {
      delayInputRef.current.replaceText(text);
    }
  }, []);
  useEffect(() => {
    showDelay(String(settings.sessionReadDelaySeconds));
  }, [settings.sessionReadDelaySeconds, showDelay]);
  const handleModeChange = useCallback(
    (sessionReadMode: SessionReadMode) => void updateSettings({ sessionReadMode }),
    [updateSettings],
  );
  const handleDelayChangeText = useCallback(
    (value: string) => {
      showDelay(value.replace(/[^\d]/g, ""));
    },
    [showDelay],
  );
  const commitDelay = useCallback(() => {
    const nextValue =
      parseSessionReadDelaySeconds(delayTextRef.current) ?? settings.sessionReadDelaySeconds;
    showDelay(String(nextValue));
    if (nextValue !== settings.sessionReadDelaySeconds) {
      void updateSettings({ sessionReadDelaySeconds: nextValue });
    }
  }, [settings.sessionReadDelaySeconds, showDelay, updateSettings]);
  const modeLabel = t(`settings.general.sessionRead.${settings.sessionReadMode}`);
  return (
    <>
      <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
        <View style={settingsStyles.rowContent}>
          <Text style={settingsStyles.rowTitle}>{t("settings.general.sessionRead.label")}</Text>
          <Text style={settingsStyles.rowHint}>
            {t("settings.general.sessionRead.description")}
          </Text>
        </View>
        <DropdownMenu>
          <DropdownTrigger
            accessibilityRole="button"
            accessibilityLabel={`${t("settings.general.sessionRead.label")}: ${modeLabel}`}
            style={themeTriggerStyle}
            testID="session-read-mode-trigger"
          >
            <Text style={styles.themeTriggerText}>{modeLabel}</Text>
          </DropdownTrigger>
          <DropdownMenuContent side="bottom" align="end" width={200}>
            {SESSION_READ_MODE_VALUES.map((value) => (
              <SessionReadModeMenuItem
                key={value}
                value={value}
                label={t(`settings.general.sessionRead.${value}`)}
                selected={settings.sessionReadMode === value}
                onChange={handleModeChange}
              />
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      </View>
      {settings.sessionReadMode === "automatic" ? (
        <View style={[settingsStyles.row, settingsStyles.rowBorder]}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>
              {t("settings.general.sessionReadDelay.label")}
            </Text>
            <Text style={settingsStyles.rowHint}>
              {t("settings.general.sessionReadDelay.description")}
            </Text>
          </View>
          <TextInput
            ref={delayInputRef}
            initialValue={delayTextRef.current}
            onChangeText={handleDelayChangeText}
            onBlur={commitDelay}
            onSubmitEditing={commitDelay}
            keyboardType="number-pad"
            inputMode="numeric"
            selectTextOnFocus
            style={styles.terminalScrollbackInput}
            accessibilityLabel={t("settings.general.sessionReadDelay.accessibilityLabel")}
            testID="session-read-delay-input"
          />
        </View>
      ) : null}
    </>
  );
}

interface DiagnosticsSectionProps {
  useLegacyTerminalRenderer: boolean;
  onUseLegacyTerminalRendererChange: (value: boolean) => void;
  voiceAudioEngine: ReturnType<typeof useVoiceAudioEngineOptional>;
  isPlaybackTestRunning: boolean;
  playbackTestResult: string | null;
  handlePlaybackTest: () => Promise<void>;
}

function DiagnosticsSection({
  useLegacyTerminalRenderer,
  onUseLegacyTerminalRendererChange,
  voiceAudioEngine,
  isPlaybackTestRunning,
  playbackTestResult,
  handlePlaybackTest,
}: DiagnosticsSectionProps) {
  const { t } = useTranslation();
  const openAppDiagnostic = useAppDiagnosticStore((state) => state.open);
  const handlePlayPress = useCallback(() => {
    void handlePlaybackTest();
  }, [handlePlaybackTest]);
  return (
    <SettingsSection title={t("settings.diagnostics.title")}>
      <View style={settingsStyles.card}>
        {isNative ? (
          <View style={settingsStyles.row} testID="legacy-terminal-renderer-row">
            <View style={settingsStyles.rowContent}>
              <Text style={settingsStyles.rowTitle}>
                {t("settings.diagnostics.legacyTerminalRenderer.label")}
              </Text>
              <Text style={settingsStyles.rowHint}>
                {t("settings.diagnostics.legacyTerminalRenderer.description")}
              </Text>
            </View>
            <Switch
              value={useLegacyTerminalRenderer}
              onValueChange={onUseLegacyTerminalRendererChange}
              accessibilityLabel={t(
                "settings.diagnostics.legacyTerminalRenderer.accessibilityLabel",
              )}
              testID="legacy-terminal-renderer-switch"
            />
          </View>
        ) : null}
        <View style={settingsStyles.row} testID="app-diagnostic-row">
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>{t("settings.diagnostics.app.rowTitle")}</Text>
            <Text style={settingsStyles.rowHint}>{t("settings.diagnostics.app.rowHint")}</Text>
          </View>
          <Button variant="secondary" size="sm" onPress={openAppDiagnostic}>
            {t("settings.diagnostics.app.run")}
          </Button>
        </View>
        <View style={settingsStyles.row}>
          <View style={settingsStyles.rowContent}>
            <Text style={settingsStyles.rowTitle}>{t("settings.diagnostics.testAudio")}</Text>
            {playbackTestResult ? (
              <Text style={settingsStyles.rowHint}>{playbackTestResult}</Text>
            ) : null}
          </View>
          <Button
            variant="secondary"
            size="sm"
            onPress={handlePlayPress}
            disabled={!voiceAudioEngine || isPlaybackTestRunning}
          >
            {isPlaybackTestRunning
              ? t("settings.diagnostics.playing")
              : t("settings.diagnostics.playTest")}
          </Button>
        </View>
      </View>
    </SettingsSection>
  );
}

// ---------------------------------------------------------------------------
// Main screen
// ---------------------------------------------------------------------------

export interface SettingsScreenProps {
  view: SettingsView;
  openAddHostIntent?: string | null;
}

export default function SettingsScreen({ view, openAddHostIntent = null }: SettingsScreenProps) {
  const { theme } = useUnistyles();
  const { t } = useTranslation();
  const voiceAudioEngine = useVoiceAudioEngineOptional();
  const { settings, isLoading: settingsLoading, updateSettings } = useAppSettings();
  const [isAddHostMethodVisible, setIsAddHostMethodVisible] = useState(false);
  const [isDirectHostVisible, setIsDirectHostVisible] = useState(false);
  const [isRemoteSshVisible, setIsRemoteSshVisible] = useState(false);
  const [isDeployVisible, setIsDeployVisible] = useState(false);
  const [isPasteLinkVisible, setIsPasteLinkVisible] = useState(false);
  const [isPairCodeVisible, setIsPairCodeVisible] = useState(false);
  const [isPlaybackTestRunning, setIsPlaybackTestRunning] = useState(false);
  const [playbackTestResult, setPlaybackTestResult] = useState<string | null>(null);
  const lastOpenedAddHostIntentRef = useRef<string | null>(null);
  const isDesktopApp = isElectronRuntime();
  const appVersion = resolveAppVersion();
  const appVersionText = formatVersionWithPrefix(appVersion);
  const isCompactLayout = useIsCompactFormFactor();
  const shortcutsAvailable = useKeyboardShortcutsAvailable();
  const insets = useSafeAreaInsets();
  const insetBottomStyle = useMemo(() => ({ paddingBottom: insets.bottom }), [insets.bottom]);
  const hosts = useHosts();
  const scope = resolveSettingsScope(view);
  const scopedHostServerId = scope.kind === "host" ? scope.serverId : null;
  const scopedHostLabel = useMemo(() => {
    if (!scopedHostServerId) return null;
    const host = hosts.find((entry) => entry.serverId === scopedHostServerId);
    return host?.label?.trim() || scopedHostServerId;
  }, [hosts, scopedHostServerId]);

  const handleSendBehaviorChange = useCallback(
    (behavior: SendBehavior) => {
      void updateSettings({ sendBehavior: behavior });
    },
    [updateSettings],
  );

  const handleServiceUrlBehaviorChange = useCallback(
    (behavior: ServiceUrlBehavior) => {
      void updateSettings({ serviceUrlBehavior: behavior });
    },
    [updateSettings],
  );

  const handleLanguageChange = useCallback(
    (language: AppLanguage) => {
      void updateSettings({ language });
    },
    [updateSettings],
  );

  const handleTerminalScrollbackLinesChange = useCallback(
    (terminalScrollbackLines: number) => {
      void updateSettings({ terminalScrollbackLines });
    },
    [updateSettings],
  );

  const handleUseLegacyTerminalRendererChange = useCallback(
    (useLegacyTerminalRenderer: boolean) => {
      void updateSettings({ useLegacyTerminalRenderer });
    },
    [updateSettings],
  );

  const handlePlaybackTest = useCallback(async () => {
    if (!voiceAudioEngine || isPlaybackTestRunning) {
      return;
    }

    setIsPlaybackTestRunning(true);
    setPlaybackTestResult(null);

    try {
      const bytes = Buffer.from(THINKING_TONE_NATIVE_PCM_BASE64, "base64");
      await voiceAudioEngine.initialize();
      voiceAudioEngine.stop();
      await voiceAudioEngine.play({
        type: "audio/pcm;rate=16000;bits=16",
        size: bytes.byteLength,
        async arrayBuffer() {
          return Uint8Array.from(bytes).buffer;
        },
      });
      setPlaybackTestResult(null);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      console.error("[Settings] Playback test failed", error);
      setPlaybackTestResult(t("settings.diagnostics.playbackFailed", { message }));
    } finally {
      setIsPlaybackTestRunning(false);
    }
  }, [isPlaybackTestRunning, t, voiceAudioEngine]);

  const closeAddConnectionFlow = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsDirectHostVisible(false);
    setIsRemoteSshVisible(false);
    setIsDeployVisible(false);
    setIsPasteLinkVisible(false);
    setIsPairCodeVisible(false);
  }, []);

  const goBackToAddConnectionMethods = useCallback(() => {
    setIsDirectHostVisible(false);
    setIsRemoteSshVisible(false);
    setIsDeployVisible(false);
    setIsPasteLinkVisible(false);
    setIsPairCodeVisible(false);
    setIsAddHostMethodVisible(true);
  }, []);

  const handleAddHost = useCallback(() => {
    setIsAddHostMethodVisible(true);
  }, []);

  useEffect(() => {
    if (!openAddHostIntent || lastOpenedAddHostIntentRef.current === openAddHostIntent) {
      return;
    }
    lastOpenedAddHostIntentRef.current = openAddHostIntent;
    handleAddHost();
  }, [handleAddHost, openAddHostIntent]);

  const handleSelectDirectConnection = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsDirectHostVisible(true);
  }, []);

  const handleSelectRemoteSsh = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsRemoteSshVisible(true);
  }, []);

  const handleSelectDeploy = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsDeployVisible(true);
  }, []);

  const handleSelectPasteLink = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsPasteLinkVisible(true);
  }, []);

  const handleSelectPairCode = useCallback(() => {
    setIsAddHostMethodVisible(false);
    setIsPairCodeVisible(true);
  }, []);

  const handleHostAdded = useCallback(({ serverId }: { serverId: string }) => {
    navigateSettings({ kind: "host", serverId, section: "host" });
  }, []);

  const handleSelectSection = useCallback((section: SettingsSectionSlug) => {
    navigateSettings({ kind: "section", section });
  }, []);

  // Hidden means unreachable, not merely unlisted: a saved link or a section
  // the admin just switched off lands on the host's settings instead of a page
  // this deployment does not offer.
  const hiddenHostSections = useHiddenHostSections(scopedHostServerId);
  const visibleHostSections = useVisibleHostSectionItems(scopedHostServerId);
  const redirectSection = resolveHiddenSectionRedirect({
    section: view.kind === "host" ? view.section : null,
    hidden: hiddenHostSections,
    visible: visibleHostSections,
  });
  useEffect(() => {
    if (!redirectSection || !scopedHostServerId) return;
    navigateSettings(
      { kind: "host", serverId: scopedHostServerId, section: redirectSection },
      { replace: true },
    );
  }, [redirectSection, scopedHostServerId]);

  const handleSelectHostSection = useCallback(
    (section: HostSectionSlug) => {
      if (!scopedHostServerId) return;
      navigateSettings({ kind: "host", serverId: scopedHostServerId, section });
    },
    [scopedHostServerId],
  );

  const handleScanQr = useCallback(() => {
    closeAddConnectionFlow();
    leaveSettingsFor({
      pathname: "/pair-scan",
      params: { source: "settings" },
    });
  }, [closeAddConnectionFlow]);

  // The removed host's routes must not stay in history, so the compact stack
  // replaces its way back to the root list; the host's settings modal just closes.
  const handleHostRemoved = useCallback(() => {
    if (!isCompactLayout) {
      leaveSettings();
      return;
    }
    navigateSettings({ kind: "root" }, { replace: true });
  }, [isCompactLayout]);

  const handleBackFromDetail = useCallback(() => {
    returnFromSettings(view);
  }, [view]);

  const handleBackToWorkspace = useCallback(() => {
    leaveSettings();
  }, []);

  const detailHeader = ((): {
    title: string;
    Icon: ComponentType<{ size: number; color: string }>;
    titleAccessory?: ReactNode;
  } | null => {
    if (view.kind === "host") {
      const item = HOST_SECTION_ITEMS.find((s) => s.id === view.section);
      if (!item) return null;
      return { title: t(item.labelKey), Icon: item.icon };
    }
    if (view.kind === "section") {
      const item = SIDEBAR_SECTION_ITEMS.find((s) => s.id === view.section);
      if (!item) return null;
      return { title: t(item.labelKey), Icon: item.icon };
    }
    if (view.kind === "project") {
      return { title: t("settings.projects"), Icon: FolderGit2 };
    }
    return null;
  })();

  const content: ReactNode = (() => {
    if (view.kind === "host") {
      return renderHostSettingsContent(view, handleHostRemoved);
    }
    if (view.kind === "project") {
      return (
        <ProjectSettingsScreen
          serverId={view.serverId}
          projectId={view.projectId}
          onBackToProjects={handleBackFromDetail}
          showBackToProjects={!isCompactLayout}
        />
      );
    }
    if (view.kind === "section") {
      switch (view.section) {
        case "general":
          return (
            <>
              <GeneralSection
                settings={settings}
                isDesktopApp={isDesktopApp}
                handleSendBehaviorChange={handleSendBehaviorChange}
                handleServiceUrlBehaviorChange={handleServiceUrlBehaviorChange}
                handleLanguageChange={handleLanguageChange}
                handleTerminalScrollbackLinesChange={handleTerminalScrollbackLinesChange}
              />
              <VoiceAlertsSection />
              {brand.companion.enabled ? <CompanionSection /> : null}
              {isDesktopApp ? (
                <>
                  <DesktopDownloadsSection />
                  <BrowserDataSection />
                </>
              ) : null}
              <DiagnosticsSection
                useLegacyTerminalRenderer={settings.useLegacyTerminalRenderer}
                onUseLegacyTerminalRendererChange={handleUseLegacyTerminalRendererChange}
                voiceAudioEngine={voiceAudioEngine}
                isPlaybackTestRunning={isPlaybackTestRunning}
                playbackTestResult={playbackTestResult}
                handlePlaybackTest={handlePlaybackTest}
              />
            </>
          );
        case "appearance":
          return <AppearanceSection />;
        case "shortcuts":
          return shortcutsAvailable ? <KeyboardShortcutsSection /> : null;
        case "notifications":
          return isDesktopApp ? <DesktopNotificationsSection /> : null;
        case "permissions":
          return isDesktopApp ? <DesktopPermissionsSection /> : null;
        case "developer":
          return settings.developerOptions || isDev ? <DeveloperSection /> : null;
        case "about":
          return (
            <AboutSection
              appVersion={appVersion}
              appVersionText={appVersionText}
              isDesktopApp={isDesktopApp}
            />
          );
      }
    }
    return null;
  })();

  if (settingsLoading) {
    return (
      <View style={styles.loadingContainer}>
        <Text style={styles.loadingText}>{t("settings.loading")}</Text>
      </View>
    );
  }

  const desktopDetailHeaderLeft = detailHeader ? (
    <>
      <HeaderIconBadge>
        <detailHeader.Icon size={theme.iconSize.md} color={theme.colors.foregroundMuted} />
      </HeaderIconBadge>
      <ScreenTitle testID="settings-detail-header-title">{detailHeader.title}</ScreenTitle>
      {detailHeader.titleAccessory}
    </>
  ) : null;

  const addHostModals = (
    <>
      <AddHostMethodModal
        visible={isAddHostMethodVisible}
        onClose={closeAddConnectionFlow}
        onDirectConnection={handleSelectDirectConnection}
        onRemoteSsh={handleSelectRemoteSsh}
        onDeploy={handleSelectDeploy}
        onPasteLink={handleSelectPasteLink}
        onPairCode={handleSelectPairCode}
        onScanQr={handleScanQr}
      />
      <AddHostModal
        visible={isDirectHostVisible}
        onClose={closeAddConnectionFlow}
        onCancel={goBackToAddConnectionMethods}
        onSaved={handleHostAdded}
      />
      <AddRemoteSshHostModal
        visible={isRemoteSshVisible}
        onClose={closeAddConnectionFlow}
        onCancel={goBackToAddConnectionMethods}
        onSaved={handleHostAdded}
      />
      <DeployToHostModal
        visible={isDeployVisible}
        onClose={closeAddConnectionFlow}
        onCancel={goBackToAddConnectionMethods}
        onSaved={handleHostAdded}
      />
      <PairLinkModal
        visible={isPasteLinkVisible}
        onClose={closeAddConnectionFlow}
        onCancel={goBackToAddConnectionMethods}
        onSaved={handleHostAdded}
      />
      <PairWithCodeModal
        visible={isPairCodeVisible}
        onClose={closeAddConnectionFlow}
        onCancel={goBackToAddConnectionMethods}
        onSaved={closeAddConnectionFlow}
      />
    </>
  );

  // Mobile root: full-screen sidebar-as-list, for the app or for one host.
  if (isCompactLayout && (view.kind === "root" || view.kind === "hostRoot")) {
    return (
      <View style={styles.container}>
        <BackHeader title={scopedHostLabel ?? t("settings.title")} onBack={handleBackToWorkspace} />
        <ScrollView style={styles.scrollView} contentContainerStyle={insetBottomStyle}>
          <SettingsSidebar
            view={view}
            onSelectSection={handleSelectSection}
            onSelectHostSection={handleSelectHostSection}
            layout="mobile"
          />
        </ScrollView>
        {addHostModals}
      </View>
    );
  }

  if (isCompactLayout) {
    return (
      <View style={styles.container}>
        <BackHeader
          title={detailHeader?.title}
          titleAccessory={detailHeader?.titleAccessory}
          onBack={handleBackFromDetail}
        />
        <ScrollView style={styles.scrollView} contentContainerStyle={insetBottomStyle}>
          <View style={styles.content}>{content}</View>
        </ScrollView>
        {addHostModals}
      </View>
    );
  }

  // Wide split view, rendered inside the settings modal (settings-modal/host.tsx):
  // the nav column on the left, the selected section's header and content on
  // the right. The modal owns the title bar and the close affordance.
  return (
    <View style={styles.container}>
      <View style={desktopStyles.row}>
        <SettingsSidebar
          view={view}
          onSelectSection={handleSelectSection}
          onSelectHostSection={handleSelectHostSection}
          layout="desktop"
        />
        <View style={desktopStyles.contentPane} testID="settings-detail-pane">
          <ScreenHeader
            borderless={!detailHeader}
            left={desktopDetailHeaderLeft}
            leftStyle={desktopStyles.detailLeft}
          />
          <ScrollView style={styles.scrollView}>
            <View style={styles.content}>{content}</View>
          </ScrollView>
        </View>
      </View>
      {addHostModals}
    </View>
  );
}

// ---------------------------------------------------------------------------
// Styles
// ---------------------------------------------------------------------------

const styles = StyleSheet.create((theme) => ({
  loadingContainer: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
    alignItems: "center",
    justifyContent: "center",
  },
  loadingText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  container: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  scrollView: {
    flex: 1,
  },
  content: {
    padding: theme.spacing[4],
    paddingTop: theme.spacing[6],
    width: "100%",
    maxWidth: 720,
    // Anchored beside the nav rather than floating mid-pane on a wide modal.
    alignSelf: "flex-start",
  },
  themeTrigger: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    paddingVertical: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  themeTriggerText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  terminalScrollbackInput: {
    width: 112,
    minHeight: 36,
    paddingVertical: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    textAlign: "right",
  },
  placeholder: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    paddingVertical: theme.spacing[8],
  },
  placeholderText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
  },
}));

const desktopStyles = StyleSheet.create((theme) => ({
  row: {
    flex: 1,
    flexDirection: "row",
  },
  contentPane: {
    flex: 1,
  },
  detailLeft: {
    gap: theme.spacing[2],
  },
}));
