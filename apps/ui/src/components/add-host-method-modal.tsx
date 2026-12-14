import { useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { QrCode, Link2, ClipboardPaste, KeyRound, Rocket, Terminal } from "lucide-react-native";
import { AdaptiveModalSheet, type SheetHeader } from "./adaptive-modal-sheet";
import { isFdroidBuild } from "@/constants/build-profile";
import { isNative } from "@/constants/platform";
import { isElectronRuntime } from "@/desktop/host";
import { isSshDeployAvailable } from "@/desktop/ssh-deploy/ssh-deploy-bridge";
import type { Theme } from "@/styles/theme";

/** Remote SSH hosts are provisioned by the desktop shell, so only Electron can offer it. */
export function isRemoteSshAddHostAvailable(): boolean {
  return isElectronRuntime();
}

/**
 * Deploying installs the daemon over SSH: the desktop shell spawns `ssh`, the
 * Android app uses its own SSH client.
 */
export function isDeployAddHostAvailable(): boolean {
  return isSshDeployAvailable();
}

/**
 * The web build lists the SSH options disabled so people know they exist: a
 * browser cannot spawn `ssh`, so they need the desktop app.
 */
export function isSshAddHostDesktopOnly(): boolean {
  return !isNative && !isElectronRuntime();
}

/** QR pairing needs a camera scanner, which only native (non-F-Droid) builds ship. */
export function isScanQrAddHostAvailable(): boolean {
  return isNative && !isFdroidBuild;
}

const ThemedQrCode = withUnistyles(QrCode);
const ThemedKeyRound = withUnistyles(KeyRound);
const ThemedLink2 = withUnistyles(Link2);
const ThemedClipboardPaste = withUnistyles(ClipboardPaste);
const ThemedTerminal = withUnistyles(Terminal);
const ThemedRocket = withUnistyles(Rocket);
const foregroundIconMapping = (theme: Theme) => ({
  color: theme.colors.foreground,
});

const styles = StyleSheet.create((theme) => ({
  option: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[4],
    padding: theme.spacing[4],
    borderRadius: theme.borderRadius.xl,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  optionText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.normal,
  },
  optionSubtext: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    marginTop: theme.spacing[1],
  },
  optionBody: {
    flex: 1,
  },
  optionDisabled: {
    opacity: 0.5,
  },
}));

export interface AddHostMethodModalProps {
  visible: boolean;
  onClose: () => void;
  onDirectConnection: () => void;
  onRemoteSsh: () => void;
  onScanQr: () => void;
  onPasteLink: () => void;
  /** Type a pairing code an owner read out, against a host and port. */
  onPairCode: () => void;
  /** Install the daemon on an SSH host, then add it; see `isDeployAddHostAvailable`. */
  onDeploy?: () => void;
}

export function AddHostMethodModal({
  visible,
  onClose,
  onDirectConnection,
  onRemoteSsh,
  onDeploy,
  onScanQr,
  onPasteLink,
  onPairCode,
}: AddHostMethodModalProps) {
  const { t } = useTranslation();
  const header = useMemo<SheetHeader>(() => ({ title: t("pairing.connectionMethods.title") }), [t]);

  const handleDirect = useCallback(() => {
    onDirectConnection();
  }, [onDirectConnection]);

  const handleScan = useCallback(() => {
    onScanQr();
  }, [onScanQr]);

  const handleRemoteSsh = useCallback(() => {
    onRemoteSsh();
  }, [onRemoteSsh]);

  const handlePaste = useCallback(() => {
    onPasteLink();
  }, [onPasteLink]);

  const handlePairCode = useCallback(() => {
    onPairCode();
  }, [onPairCode]);

  return (
    <AdaptiveModalSheet
      header={header}
      visible={visible}
      onClose={onClose}
      testID="add-host-method-modal"
    >
      <Pressable
        style={styles.option}
        onPress={handleDirect}
        accessibilityRole="button"
        accessibilityLabel={t("pairing.connectionMethods.direct.title")}
        testID="add-host-method-direct"
      >
        <ThemedLink2 size={18} uniProps={foregroundIconMapping} />
        <View style={styles.optionBody}>
          <Text style={styles.optionText}>{t("pairing.connectionMethods.direct.title")}</Text>
          <Text style={styles.optionSubtext}>
            {t("pairing.connectionMethods.direct.description")}
          </Text>
        </View>
      </Pressable>

      {isRemoteSshAddHostAvailable() ? (
        <Pressable
          style={styles.option}
          onPress={handleRemoteSsh}
          accessibilityRole="button"
          accessibilityLabel={t("pairing.connectionMethods.remoteSsh.title")}
          testID="add-host-method-remote-ssh"
        >
          <ThemedTerminal size={18} uniProps={foregroundIconMapping} />
          <View style={styles.optionBody}>
            <Text style={styles.optionText}>{t("pairing.connectionMethods.remoteSsh.title")}</Text>
            <Text style={styles.optionSubtext}>
              {t("pairing.connectionMethods.remoteSsh.description")}
            </Text>
          </View>
        </Pressable>
      ) : null}

      {onDeploy && isDeployAddHostAvailable() ? (
        <Pressable
          style={styles.option}
          onPress={onDeploy}
          accessibilityRole="button"
          accessibilityLabel={t("pairing.connectionMethods.deploy.title")}
          testID="add-host-method-deploy"
        >
          <ThemedRocket size={18} uniProps={foregroundIconMapping} />
          <View style={styles.optionBody}>
            <Text style={styles.optionText}>{t("pairing.connectionMethods.deploy.title")}</Text>
            <Text style={styles.optionSubtext}>
              {t("pairing.connectionMethods.deploy.description")}
            </Text>
          </View>
        </Pressable>
      ) : null}

      {isSshAddHostDesktopOnly() ? (
        <>
          <DesktopOnlyOption
            icon={ThemedTerminal}
            title={t("pairing.connectionMethods.remoteSsh.title")}
            reason={t("pairing.connectionMethods.desktopOnly")}
            testID="add-host-method-remote-ssh-disabled"
          />
          <DesktopOnlyOption
            icon={ThemedRocket}
            title={t("pairing.connectionMethods.deploy.title")}
            reason={t("pairing.connectionMethods.desktopOnly")}
            testID="add-host-method-deploy-disabled"
          />
        </>
      ) : null}

      {isScanQrAddHostAvailable() ? (
        <Pressable
          style={styles.option}
          onPress={handleScan}
          accessibilityRole="button"
          accessibilityLabel={t("pairing.connectionMethods.scanQr.title")}
        >
          <ThemedQrCode size={18} uniProps={foregroundIconMapping} />
          <View style={styles.optionBody}>
            <Text style={styles.optionText}>{t("pairing.connectionMethods.scanQr.title")}</Text>
            <Text style={styles.optionSubtext}>
              {t("pairing.connectionMethods.scanQr.description")}
            </Text>
          </View>
        </Pressable>
      ) : null}

      <Pressable
        style={styles.option}
        onPress={handlePairCode}
        accessibilityRole="button"
        accessibilityLabel={t("deviceAccess.entry.title")}
        testID="add-host-method-pair-code"
      >
        <ThemedKeyRound size={18} uniProps={foregroundIconMapping} />
        <View style={styles.optionBody}>
          <Text style={styles.optionText}>{t("deviceAccess.entry.title")}</Text>
          <Text style={styles.optionSubtext}>{t("deviceAccess.entry.subtitle")}</Text>
        </View>
      </Pressable>

      <Pressable
        style={styles.option}
        onPress={handlePaste}
        accessibilityRole="button"
        accessibilityLabel={t("pairing.connectionMethods.pasteLink.title")}
        testID="add-host-method-pair-link"
      >
        <ThemedClipboardPaste size={18} uniProps={foregroundIconMapping} />
        <View style={styles.optionBody}>
          <Text style={styles.optionText}>{t("pairing.connectionMethods.pasteLink.title")}</Text>
          <Text style={styles.optionSubtext}>
            {t("pairing.connectionMethods.pasteLink.description")}
          </Text>
        </View>
      </Pressable>
    </AdaptiveModalSheet>
  );
}

const DISABLED_STATE = { disabled: true } as const;

function DesktopOnlyOption(props: {
  icon: typeof ThemedTerminal;
  title: string;
  reason: string;
  testID: string;
}) {
  return (
    <Pressable
      style={[styles.option, styles.optionDisabled]}
      disabled
      accessibilityRole="button"
      accessibilityState={DISABLED_STATE}
      accessibilityLabel={`${props.title}. ${props.reason}`}
      testID={props.testID}
    >
      <props.icon size={18} uniProps={foregroundIconMapping} />
      <View style={styles.optionBody}>
        <Text style={styles.optionText}>{props.title}</Text>
        <Text style={styles.optionSubtext}>{props.reason}</Text>
      </View>
    </Pressable>
  );
}
