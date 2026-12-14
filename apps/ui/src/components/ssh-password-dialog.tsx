import { useCallback, useRef, useState, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { Field, FormTextInput } from "@/components/ui/form-field";
import { Switch } from "@/components/ui/switch";

const styles = StyleSheet.create((theme) => ({
  text: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  danger: { color: theme.colors.statusDanger, fontSize: theme.fontSize.sm },
  rememberRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[3],
  },
  rememberLabel: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    flex: 1,
  },
  actions: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[2] },
}));

export interface SshPasswordDialogProps {
  host: string;
  /** The last password was refused; the only case shown as an error. */
  rejected: boolean;
  /** Where the password goes and how long it is kept. */
  privacy: string;
  /** Offer "remember for this session" with this initial value; omit to hide it. */
  remember?: boolean;
  onSubmit: (password: string, remember: boolean) => void;
  onCancel: () => void;
  testID?: string;
}

/**
 * Asks for an SSH password in a popup over the current sheet. A host that
 * takes passwords instead of keys is normal, so this reads as a sign-in step,
 * not a connection error.
 */
export function SshPasswordDialog({
  host,
  rejected,
  privacy,
  remember,
  onSubmit,
  onCancel,
  testID = "ssh-password-dialog",
}: SshPasswordDialogProps) {
  const { t } = useTranslation();
  const popupHeader = useMemo<SheetHeader>(
    () => ({ title: t("pairing.deployHost.sshPassword.title") }),
    [t],
  );
  const password = useRef("");
  const [rememberOn, setRememberOn] = useState(remember ?? false);
  const onPassword = useCallback((value: string) => {
    password.current = value;
  }, []);
  const submit = useCallback(() => {
    if (password.current) onSubmit(password.current, rememberOn);
  }, [onSubmit, rememberOn]);
  return (
    <AdaptiveModalSheet
      header={popupHeader}
      visible
      onClose={onCancel}
      presentation="push"
      desktopMaxWidth={480}
      testID={testID}
    >
      <Text style={styles.text}>{t("pairing.deployHost.sshPassword.explain", { host })}</Text>
      {rejected ? (
        <Text style={styles.danger}>{t("pairing.deployHost.sshPassword.rejected")}</Text>
      ) : null}
      <Field label={t("pairing.deployHost.sshPassword.password")}>
        <FormTextInput
          size="md"
          accessibilityLabel={t("pairing.deployHost.sshPassword.password")}
          initialValue=""
          onChangeText={onPassword}
          onSubmitEditing={submit}
          secureTextEntry
          autoCapitalize="none"
          autoCorrect={false}
          autoFocus
          testID={`${testID}-input`}
        />
      </Field>
      <Text style={styles.text}>{privacy}</Text>
      {remember !== undefined ? (
        <View style={styles.rememberRow}>
          <Text style={styles.rememberLabel}>
            {t("pairing.remoteSsh.fields.rememberSshPassword")}
          </Text>
          <Switch
            value={rememberOn}
            onValueChange={setRememberOn}
            accessibilityLabel={t("pairing.remoteSsh.fields.rememberSshPassword")}
            testID={`${testID}-remember`}
          />
        </View>
      ) : null}
      <View style={styles.actions}>
        <Button variant="default" size="sm" onPress={submit} testID={`${testID}-submit`}>
          {t("pairing.deployHost.sshPassword.submit")}
        </Button>
        <Button variant="ghost" size="sm" onPress={onCancel} testID={`${testID}-cancel`}>
          {t("pairing.deployHost.actions.cancel")}
        </Button>
      </View>
    </AdaptiveModalSheet>
  );
}
