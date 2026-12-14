import { useCallback, useRef, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import type { DownloadAuthAnswer } from "@/desktop/ssh-deploy/deploy-to-host";
import type { SshDeployDownloadAuthFailure } from "@/desktop/ssh-deploy/ssh-deploy";
import { openExternalUrl } from "@/utils/open-external-url";

const styles = StyleSheet.create((theme) => ({
  text: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  danger: { color: theme.colors.statusDanger, fontSize: theme.fontSize.sm },
  row: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
}));

/**
 * Shown when the host could not download the daemon package because the
 * registry wants credentials: explains what failed, links to the host's token
 * page with the minimal scope, and offers to retry with a pasted token or to
 * download the package on this computer and upload it over SSH.
 */
export function DownloadAuthPrompt({
  failure,
  onAnswer,
}: {
  failure: SshDeployDownloadAuthFailure;
  onAnswer: (answer: DownloadAuthAnswer | null) => void;
}) {
  const { t } = useTranslation();
  const popupHeader = useMemo<SheetHeader>(
    () => ({ title: t("pairing.deployHost.downloadAuth.title") }),
    [t],
  );
  const token = useRef("");
  const username = useRef("");
  const openTokenPage = useCallback(
    () => void openExternalUrl(failure.tokenUrl),
    [failure.tokenUrl],
  );
  const onToken = useCallback((value: string) => {
    token.current = value;
  }, []);
  const onUsername = useCallback((value: string) => {
    username.current = value;
  }, []);
  const giveUp = useCallback(() => onAnswer(null), [onAnswer]);
  const answerWith = useCallback(
    (transfer: "host" | "client") => {
      const value = token.current.trim();
      const user = username.current.trim();
      if (!value && transfer === "host") return;
      onAnswer({
        transfer,
        ...(value
          ? {
              auth: user
                ? { scheme: "basic" as const, token: value, username: user }
                : { scheme: failure.scheme, token: value },
            }
          : {}),
      });
    },
    [failure.scheme, onAnswer],
  );
  const retry = useCallback(() => answerWith("host"), [answerWith]);
  const upload = useCallback(() => answerWith("client"), [answerWith]);
  return (
    <AdaptiveModalSheet
      header={popupHeader}
      visible
      onClose={giveUp}
      presentation="push"
      desktopMaxWidth={480}
      testID={"deploy-host-download-auth"}
    >
      <Text style={styles.text}>
        {t("pairing.deployHost.downloadAuth.explain", {
          origin: failure.origin,
          status: failure.status,
        })}
      </Text>
      {failure.authSent ? (
        <Text style={styles.danger}>{t("pairing.deployHost.downloadAuth.rejected")}</Text>
      ) : null}
      {failure.scope ? (
        <Text style={styles.text}>
          {t("pairing.deployHost.downloadAuth.scope", { scope: failure.scope })}
        </Text>
      ) : null}
      {failure.tokenUrl ? (
        <View style={styles.row}>
          <Button
            variant="secondary"
            size="sm"
            onPress={openTokenPage}
            testID="deploy-host-download-auth-token-page"
          >
            {t("pairing.deployHost.downloadAuth.createToken")}
          </Button>
        </View>
      ) : null}
      <Field label={t("pairing.deployHost.downloadAuth.token")}>
        <FormTextInput
          size="md"
          accessibilityLabel={t("pairing.deployHost.downloadAuth.token")}
          initialValue=""
          onChangeText={onToken}
          secureTextEntry
          autoCapitalize="none"
          autoCorrect={false}
          testID="deploy-host-download-auth-token"
        />
      </Field>
      {failure.host === "generic" ? (
        <Field label={t("pairing.deployHost.downloadAuth.username")}>
          <FormTextInput
            size="md"
            accessibilityLabel={t("pairing.deployHost.downloadAuth.username")}
            initialValue=""
            onChangeText={onUsername}
            autoCapitalize="none"
            autoCorrect={false}
          />
        </Field>
      ) : null}
      <Text style={styles.text}>{t("pairing.deployHost.downloadAuth.privacy")}</Text>
      {failure.clientTransfer ? (
        <Text style={styles.text}>{t("pairing.deployHost.downloadAuth.uploadHint")}</Text>
      ) : null}
      <View style={styles.row}>
        <Button
          variant="default"
          size="sm"
          onPress={retry}
          testID="deploy-host-download-auth-retry"
        >
          {t("pairing.deployHost.downloadAuth.retry")}
        </Button>
        {failure.clientTransfer ? (
          <Button
            variant="secondary"
            size="sm"
            onPress={upload}
            testID="deploy-host-download-auth-upload"
          >
            {t("pairing.deployHost.downloadAuth.upload")}
          </Button>
        ) : null}
        <Button
          variant="ghost"
          size="sm"
          onPress={giveUp}
          testID="deploy-host-download-auth-cancel"
        >
          {t("pairing.deployHost.actions.cancel")}
        </Button>
      </View>
    </AdaptiveModalSheet>
  );
}
