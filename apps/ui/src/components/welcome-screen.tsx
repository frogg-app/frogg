import { brand } from "@frogg/branding";
import { useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View, ScrollView } from "react-native";
import { useRouter } from "expo-router";
import { StyleSheet, useUnistyles, withUnistyles } from "react-native-unistyles";
import {
  QrCode,
  Link2,
  ClipboardPaste,
  ExternalLink,
  Laptop,
  Server,
  Settings,
  Terminal,
  Rocket,
} from "lucide-react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import type { HostProfile } from "@/types/host-connection";
import { getHostRuntimeStore, isHostRuntimeConnected, useHosts } from "@/runtime/host-runtime";
import { AddHostModal } from "./add-host-modal";
import { AddRemoteSshHostModal } from "./add-remote-ssh-host-modal";
import { PairLinkModal } from "./pair-link-modal";
import { NetworkServersList } from "./network-servers-list";
import { Button } from "@/components/ui/button";
import { resolveAppVersion } from "@/utils/app-version";
import { formatVersionWithPrefix } from "@/desktop/updates/desktop-updates";
import { buildOpenProjectRoute } from "@/utils/host-routes";
import { BrandLogo } from "@/components/icons/brand-logo";
import { openExternalUrl } from "@/utils/open-external-url";
import { isFdroidBuild } from "@/constants/build-profile";
import { isWeb, isNative } from "@/constants/platform";
import { shouldUseDesktopDaemon } from "@/desktop/daemon/desktop-daemon";
import { isElectronRuntime } from "@/desktop/host";
import { isSshDeployAvailable } from "@/desktop/ssh-deploy/ssh-deploy-bridge";
import { openAddHostFlow } from "@/hosts/add-host-flow";
import { HEADER_INNER_HEIGHT } from "@/constants/layout";
import { TITLEBAR_DRAG_SURFACE_DATASET } from "@/components/desktop/titlebar-drag-region";
import { useLocalDaemonBundle } from "@/desktop/hooks/use-local-daemon-bundle";
import {
  InstallProgressBar,
  describeInstallProgress,
} from "@/desktop/components/local-daemon-bundle-card";

interface WelcomeAction {
  key: "scan-qr" | "direct-connection" | "remote-ssh" | "deploy" | "paste-pairing-link";
  label: string;
  testID: string;
  primary: boolean;
  icon: typeof QrCode;
  onPress: () => void;
  /** Shown under the label of an option this build lists but cannot run. */
  disabledReason?: string;
}

const styles = StyleSheet.create((theme) => ({
  root: {
    flex: 1,
    backgroundColor: theme.colors.surface0,
  },
  titlebarStrip: {
    position: "absolute",
    top: 0,
    left: 0,
    right: 0,
    height: HEADER_INNER_HEIGHT,
    zIndex: 1,
  },
  scrollView: {
    flex: 1,
  },
  container: {
    flexGrow: 1,
    padding: theme.spacing[6],
    paddingBottom: 0,
    alignItems: "center",
  },
  content: {
    width: "100%",
    flexGrow: 1,
    justifyContent: "center",
    alignItems: "center",
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
    textAlign: "center",
  },
  subtitle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    textAlign: "center",
  },
  copyBlock: {
    alignItems: "center",
    gap: theme.spacing[2],
    marginBottom: theme.spacing[12],
  },
  actions: {
    width: "100%",
    maxWidth: 420,
    gap: theme.spacing[3],
  },
  actionButton: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: theme.spacing[3],
    paddingVertical: theme.spacing[4],
    borderRadius: theme.borderRadius.xl,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  actionButtonPrimary: {
    backgroundColor: theme.colors.accent,
    borderColor: theme.colors.accent,
  },
  actionText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  actionTextPrimary: {
    color: theme.colors.accentForeground,
  },
  actionButtonDisabled: {
    opacity: 0.5,
  },
  actionDisabledReason: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  setupLink: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 6,
  },
  setupLinkText: {
    color: theme.colors.accent,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  versionLabel: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    textAlign: "center",
    marginTop: theme.spacing[6],
  },
  settingsButton: {
    alignSelf: "center",
    marginTop: theme.spacing[6],
  },
  modeCard: {
    width: "100%",
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[4],
    padding: theme.spacing[4],
    borderRadius: theme.borderRadius.xl,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  modeCardPrimary: {
    borderColor: theme.colors.accent,
  },
  modeCardText: {
    flex: 1,
    gap: 2,
  },
  modeCardTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  modeCardDescription: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  localProgress: {
    width: "100%",
    gap: theme.spacing[2],
  },
  localProgressText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    textAlign: "center",
  },
  localErrorText: {
    color: theme.colors.palette.red[500],
    fontSize: theme.fontSize.sm,
    textAlign: "center",
  },
}));

type WelcomeMode = "choose" | "remote" | "local";

const ThemedLaptop = withUnistyles(Laptop, (theme) => ({ size: 22, color: theme.colors.accent }));
const ThemedServer = withUnistyles(Server, (theme) => ({
  size: 22,
  color: theme.colors.foreground,
}));

function useAnyHostOnline(serverIds: string[]): string | null {
  const runtime = getHostRuntimeStore();
  return useSyncExternalStore(
    (onStoreChange) => runtime.subscribeAll(onStoreChange),
    () => {
      let firstOnlineServerId: string | null = null;
      let firstOnlineAt: string | null = null;
      for (const serverId of serverIds) {
        const snapshot = runtime.getSnapshot(serverId);
        const lastOnlineAt = snapshot?.lastOnlineAt ?? null;
        if (!isHostRuntimeConnected(snapshot) || !lastOnlineAt) {
          continue;
        }
        if (!firstOnlineAt || lastOnlineAt < firstOnlineAt) {
          firstOnlineAt = lastOnlineAt;
          firstOnlineServerId = serverId;
        }
      }
      return firstOnlineServerId;
    },
    () => {
      let firstOnlineServerId: string | null = null;
      let firstOnlineAt: string | null = null;
      for (const serverId of serverIds) {
        const snapshot = runtime.getSnapshot(serverId);
        const lastOnlineAt = snapshot?.lastOnlineAt ?? null;
        if (!isHostRuntimeConnected(snapshot) || !lastOnlineAt) {
          continue;
        }
        if (!firstOnlineAt || lastOnlineAt < firstOnlineAt) {
          firstOnlineAt = lastOnlineAt;
          firstOnlineServerId = serverId;
        }
      }
      return firstOnlineServerId;
    },
  );
}

export interface WelcomeScreenProps {
  onHostAdded?: (profile: HostProfile) => void;
}

export function WelcomeScreen({ onHostAdded }: WelcomeScreenProps) {
  const { theme } = useUnistyles();
  const { t } = useTranslation();
  const insets = useSafeAreaInsets();
  const router = useRouter();
  const appVersion = resolveAppVersion();
  const appVersionText = formatVersionWithPrefix(appVersion);
  const [isDirectOpen, setIsDirectOpen] = useState(false);
  const [isRemoteSshOpen, setIsRemoteSshOpen] = useState(false);
  const [isPasteLinkOpen, setIsPasteLinkOpen] = useState(false);
  const hosts = useHosts();
  const anyOnlineServerId = useAnyHostOnline(hosts.map((h) => h.serverId));
  // Desktop with no hosts: choose between a remote host and the local daemon
  // (which downloads the daemon bundle). Everywhere else the remote actions
  // show directly.
  const offersLocalDaemon = shouldUseDesktopDaemon() && hosts.length === 0;
  const [mode, setMode] = useState<WelcomeMode>(offersLocalDaemon ? "choose" : "remote");

  useEffect(() => {
    if (!anyOnlineServerId) return;
    router.replace(buildOpenProjectRoute());
  }, [anyOnlineServerId, router]);

  const finishOnboarding = useCallback(() => {
    router.replace(buildOpenProjectRoute());
  }, [router]);

  const {
    bundle,
    progress: installProgress,
    isInstalling,
    installAndStart,
  } = useLocalDaemonBundle({ onStarted: finishOnboarding });
  const handleChooseRemote = useCallback(() => setMode("remote"), []);
  const handleChooseLocal = useCallback(() => {
    setMode("local");
    void installAndStart();
  }, [installAndStart]);

  const handleOpenProjectSite = useCallback(() => {
    void openExternalUrl(brand.distribution.releaseBase);
  }, []);

  const handleOpenSettings = useCallback(() => {
    router.push("/settings");
  }, [router]);

  const handleOpenDirect = useCallback(() => setIsDirectOpen(true), []);
  const handleCloseDirect = useCallback(() => setIsDirectOpen(false), []);
  const handleOpenRemoteSsh = useCallback(() => setIsRemoteSshOpen(true), []);
  const handleOpenDeploy = useCallback(() => openAddHostFlow("deploy"), []);
  const handleCloseRemoteSsh = useCallback(() => setIsRemoteSshOpen(false), []);
  const handleOpenPasteLink = useCallback(() => setIsPasteLinkOpen(true), []);
  const handleClosePasteLink = useCallback(() => setIsPasteLinkOpen(false), []);
  const handleScanQr = useCallback(() => {
    router.push("/pair-scan?source=onboarding");
  }, [router]);

  const handleHostSaved = useCallback(
    ({ profile }: { profile: HostProfile; serverId: string }) => {
      onHostAdded?.(profile);
      finishOnboarding();
    },
    [onHostAdded, finishOnboarding],
  );

  const actions: WelcomeAction[] =
    isWeb || isFdroidBuild
      ? [
          {
            key: "direct-connection",
            label: t("pairing.connectionMethods.direct.title"),
            testID: "welcome-direct-connection",
            primary: true,
            icon: Link2,
            onPress: handleOpenDirect,
          },
          {
            key: "paste-pairing-link",
            label: t("pairing.connectionMethods.pasteLink.title"),
            testID: "welcome-paste-pairing-link",
            primary: false,
            icon: ClipboardPaste,
            onPress: handleOpenPasteLink,
          },
        ]
      : [
          {
            key: "scan-qr",
            label: t("pairing.connectionMethods.scanQr.title"),
            testID: "welcome-scan-qr",
            primary: true,
            icon: QrCode,
            onPress: handleScanQr,
          },
          {
            key: "direct-connection",
            label: t("pairing.connectionMethods.direct.title"),
            testID: "welcome-direct-connection",
            primary: false,
            icon: Link2,
            onPress: handleOpenDirect,
          },
          {
            key: "paste-pairing-link",
            label: t("pairing.connectionMethods.pasteLink.title"),
            testID: "welcome-paste-pairing-link",
            primary: false,
            icon: ClipboardPaste,
            onPress: handleOpenPasteLink,
          },
        ];

  if (isElectronRuntime()) {
    actions.splice(1, 0, {
      key: "remote-ssh",
      label: t("pairing.connectionMethods.remoteSsh.title"),
      testID: "welcome-remote-ssh",
      primary: false,
      icon: Terminal,
      onPress: handleOpenRemoteSsh,
    });
    if (isSshDeployAvailable()) {
      actions.splice(2, 0, {
        key: "deploy",
        label: t("pairing.connectionMethods.deploy.title"),
        testID: "welcome-deploy",
        primary: false,
        icon: Rocket,
        onPress: handleOpenDeploy,
      });
    }
  }

  // A browser cannot spawn `ssh`, so the web build lists the SSH options
  // disabled and says why instead of hiding them.
  if (isWeb && !isElectronRuntime()) {
    const desktopOnly = t("pairing.connectionMethods.desktopOnly");
    actions.splice(
      1,
      0,
      {
        key: "remote-ssh",
        label: t("pairing.connectionMethods.remoteSsh.title"),
        testID: "welcome-remote-ssh",
        primary: false,
        icon: Terminal,
        onPress: () => undefined,
        disabledReason: desktopOnly,
      },
      {
        key: "deploy",
        label: t("pairing.connectionMethods.deploy.title"),
        testID: "welcome-deploy",
        primary: false,
        icon: Rocket,
        onPress: () => undefined,
        disabledReason: desktopOnly,
      },
    );
  }

  const scrollContentContainerStyle = useMemo(
    () => [styles.container, { paddingBottom: theme.spacing[6] + insets.bottom }],
    [theme.spacing, insets.bottom],
  );

  return (
    <View style={styles.root}>
      {isElectronRuntime() ? (
        // Custom-chrome desktop: the top strip of the landing screen drags the
        // window, like the title bar it replaces (there is no header here).
        <View
          style={styles.titlebarStrip}
          dataSet={TITLEBAR_DRAG_SURFACE_DATASET}
          testID="welcome-titlebar-strip"
        />
      ) : null}
      <ScrollView
        style={styles.scrollView}
        contentContainerStyle={scrollContentContainerStyle}
        showsVerticalScrollIndicator={false}
        testID="welcome-screen"
      >
        <View style={styles.content}>
          <BrandLogo size={96} />
          <View style={styles.copyBlock}>
            <Text style={styles.title}>{t("onboarding.title")}</Text>
            <Text style={styles.subtitle}>{t("onboarding.subtitle")}</Text>
            {isNative && brand.distribution.releaseBase ? (
              <Pressable style={styles.setupLink} onPress={handleOpenProjectSite}>
                <Text style={styles.setupLinkText}>{brand.links.source}</Text>
                <ExternalLink size={14} color={theme.colors.accent} />
              </Pressable>
            ) : null}
          </View>

          <View style={styles.actions}>
            {mode === "choose" ? (
              <>
                <WelcomeModeCard
                  icon="local"
                  title={t("onboarding.localDaemon.title")}
                  description={
                    bundle?.installed
                      ? t("onboarding.localDaemon.descriptionInstalled")
                      : t("onboarding.localDaemon.description")
                  }
                  primary
                  testID="welcome-local-daemon"
                  onPress={handleChooseLocal}
                />
                <WelcomeModeCard
                  icon="remote"
                  title={t("onboarding.remoteHost.title")}
                  description={t("onboarding.remoteHost.description")}
                  testID="welcome-remote-host"
                  onPress={handleChooseRemote}
                />
              </>
            ) : null}
            {mode === "remote"
              ? actions.map((action) => <WelcomeActionButton key={action.key} action={action} />)
              : null}
            {mode === "remote" ? (
              <NetworkServersList onConnected={handleHostSaved} testID="welcome-network-servers" />
            ) : null}
            {mode === "local" ? (
              <View style={styles.localProgress} testID="welcome-local-daemon-progress">
                {installProgress.status === "installing" ? (
                  <>
                    <InstallProgressBar progress={installProgress} />
                    <Text style={styles.localProgressText}>
                      {describeInstallProgress(installProgress, t)}
                    </Text>
                  </>
                ) : null}
                {isInstalling && installProgress.status !== "installing" ? (
                  <Text style={styles.localProgressText}>
                    {t("onboarding.localDaemon.starting")}
                  </Text>
                ) : null}
                {installProgress.status === "error" ? (
                  <>
                    <Text style={styles.localErrorText}>
                      {t("onboarding.localDaemon.failed", { message: installProgress.message })}
                    </Text>
                    <Button variant="outline" size="sm" onPress={handleChooseLocal}>
                      {t("onboarding.localDaemon.retry")}
                    </Button>
                    <Button variant="ghost" size="sm" onPress={handleChooseRemote}>
                      {t("onboarding.remoteHost.title")}
                    </Button>
                  </>
                ) : null}
              </View>
            ) : null}
          </View>

          <Button
            variant="ghost"
            size="sm"
            leftIcon={Settings}
            onPress={handleOpenSettings}
            style={styles.settingsButton}
            testID="welcome-open-settings"
          >
            {t("onboarding.actions.settings")}
          </Button>
        </View>
        <Text style={styles.versionLabel}>{appVersionText}</Text>

        <AddHostModal
          visible={isDirectOpen}
          onClose={handleCloseDirect}
          onSaved={handleHostSaved}
        />

        <AddRemoteSshHostModal
          visible={isRemoteSshOpen}
          onClose={handleCloseRemoteSsh}
          onSaved={handleHostSaved}
        />

        <PairLinkModal
          visible={isPasteLinkOpen}
          onClose={handleClosePasteLink}
          onSaved={handleHostSaved}
        />
      </ScrollView>
    </View>
  );
}

interface WelcomeModeCardProps {
  icon: "local" | "remote";
  title: string;
  description: string;
  primary?: boolean;
  testID: string;
  onPress: () => void;
}

function WelcomeModeCard({
  icon,
  title,
  description,
  primary,
  testID,
  onPress,
}: WelcomeModeCardProps) {
  const cardStyle = useMemo(
    () => [styles.modeCard, primary ? styles.modeCardPrimary : null],
    [primary],
  );
  return (
    <Pressable style={cardStyle} onPress={onPress} testID={testID} accessibilityRole="button">
      {icon === "local" ? <ThemedLaptop /> : <ThemedServer />}
      <View style={styles.modeCardText}>
        <Text style={styles.modeCardTitle}>{title}</Text>
        <Text style={styles.modeCardDescription}>{description}</Text>
      </View>
    </Pressable>
  );
}

interface WelcomeActionButtonProps {
  action: WelcomeAction;
}

const DISABLED_STATE = { disabled: true } as const;
const ENABLED_STATE = { disabled: false } as const;

function WelcomeActionButton({ action }: WelcomeActionButtonProps) {
  const { theme } = useUnistyles();
  const Icon = action.icon;
  const buttonStyle = useMemo(
    () => [
      styles.actionButton,
      action.primary ? styles.actionButtonPrimary : null,
      action.disabledReason ? styles.actionButtonDisabled : null,
    ],
    [action.primary, action.disabledReason],
  );
  const textStyle = useMemo(
    () => [styles.actionText, action.primary ? styles.actionTextPrimary : null],
    [action.primary],
  );
  return (
    <Pressable
      style={buttonStyle}
      onPress={action.onPress}
      disabled={Boolean(action.disabledReason)}
      accessibilityState={action.disabledReason ? DISABLED_STATE : ENABLED_STATE}
      accessibilityLabel={
        action.disabledReason ? `${action.label}. ${action.disabledReason}` : action.label
      }
      testID={action.testID}
    >
      <Icon
        size={18}
        color={action.primary ? theme.colors.accentForeground : theme.colors.foreground}
      />
      {action.disabledReason ? (
        <View>
          <Text style={textStyle}>{action.label}</Text>
          <Text style={styles.actionDisabledReason}>{action.disabledReason}</Text>
        </View>
      ) : (
        <Text style={textStyle}>{action.label}</Text>
      )}
    </Pressable>
  );
}
