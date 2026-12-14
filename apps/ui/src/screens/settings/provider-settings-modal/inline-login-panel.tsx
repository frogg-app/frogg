import { useCallback, useState, type ReactElement } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Button } from "@/components/ui/button";
import { FormTextInput } from "@/components/ui/form-field";
import type { useInlineProviderLogin } from "@/provider-accounts/use-inline-login";
import { settingsStyles } from "@/styles/settings";
import { copyToClipboard } from "@/utils/copy-to-clipboard";
import { openExternalUrl } from "@/utils/open-external-url";

type InlineLogin = ReturnType<typeof useInlineProviderLogin>;

/** Long authorize URLs are shown short; the full value is what gets opened and copied. */
function shortUrl(url: string): string {
  try {
    const parsed = new URL(url);
    return `${parsed.host}${parsed.pathname}…`;
  } catch {
    return url.length > 48 ? `${url.slice(0, 48)}…` : url;
  }
}

/**
 * The whole sign-in inside the provider settings pane: open the browser, paste
 * the code, see the result. The terminal sign-in stays one click away in case
 * this path breaks.
 */
export function InlineLoginPanel({
  inline,
  providerLabel,
  onUseTerminal,
}: {
  inline: InlineLogin;
  providerLabel: string;
  onUseTerminal: () => void;
}): ReactElement | null {
  const { t } = useTranslation();
  const [code, setCode] = useState("");
  const [inputKey, setInputKey] = useState(0);
  const [showDetails, setShowDetails] = useState(false);
  const [copied, setCopied] = useState(false);
  const state = inline.state;

  const handleSubmit = useCallback(() => {
    void inline.submit(code);
    setCode("");
    setInputKey((key) => key + 1);
  }, [code, inline]);

  const handleCopy = useCallback(() => {
    if (!state?.url) return;
    void copyToClipboard(state.url).then(() => setCopied(true));
  }, [state?.url]);

  const handleOpen = useCallback(() => void openExternalUrl(state?.url ?? null), [state?.url]);
  const handleRetry = useCallback(() => {
    if (state) void inline.start(state.accountId);
  }, [inline, state]);
  const handleUseTerminal = useCallback(() => {
    inline.cancel();
    onUseTerminal();
  }, [inline, onUseTerminal]);
  const handleToggleDetails = useCallback(() => setShowDetails((value) => !value), []);

  if (!state) return null;
  const k = "settings.providers.settingsModal.inlineLogin";

  if (state.phase === "signedIn") {
    const who = state.status?.email ?? state.status?.orgName;
    return (
      <View style={styles.panel} testID="provider-inline-login">
        <Text style={styles.success} testID="provider-inline-login-signed-in">
          {who ? t(`${k}.signedInAs`, { account: who }) : t(`${k}.signedIn`)}
        </Text>
        <View style={styles.row}>
          <Button size="sm" variant="ghost" onPress={inline.dismiss}>
            {t("common.actions.dismiss")}
          </Button>
        </View>
      </View>
    );
  }

  let statusLine: string | null = null;
  if (state.phase === "starting") statusLine = t(`${k}.starting`);
  else if (state.phase === "checking") statusLine = t(`${k}.checking`, { provider: providerLabel });

  return (
    <View style={styles.panel} testID="provider-inline-login">
      {state.phase === "failed" ? null : (
        <>
          <Text style={styles.title}>{t(`${k}.title`, { provider: providerLabel })}</Text>
          <Text style={styles.hint}>{t(`${k}.instructions`)}</Text>
          {state.url ? (
            <View style={styles.row}>
              <Text style={styles.url} numberOfLines={1} testID="provider-inline-login-url">
                {shortUrl(state.url)}
              </Text>
              <Button size="sm" variant="outline" onPress={handleOpen}>
                {t(`${k}.openInBrowser`)}
              </Button>
              <Button size="sm" variant="ghost" onPress={handleCopy}>
                {copied ? t(`${k}.linkCopied`) : t(`${k}.copyLink`)}
              </Button>
            </View>
          ) : null}
          <View style={styles.row}>
            <View style={styles.codeInput}>
              <FormTextInput
                key={inputKey}
                initialValue=""
                onChangeText={setCode}
                onSubmitEditing={handleSubmit}
                placeholder={t(`${k}.codePlaceholder`)}
                autoCapitalize="none"
                autoCorrect={false}
                editable={state.phase === "waiting"}
                testID="provider-inline-login-code"
              />
            </View>
            <Button
              size="sm"
              variant="default"
              onPress={handleSubmit}
              disabled={state.phase !== "waiting" || code.trim().length === 0}
              loading={state.phase === "checking"}
              testID="provider-inline-login-submit"
            >
              {t(`${k}.submit`)}
            </Button>
          </View>
        </>
      )}
      {statusLine ? <Text style={styles.hint}>{statusLine}</Text> : null}
      {state.error ? (
        <Text style={settingsStyles.rowError} testID="provider-inline-login-error">
          {state.error}
        </Text>
      ) : null}
      <View style={styles.row}>
        {state.phase === "failed" ? (
          <Button size="sm" variant="outline" onPress={handleRetry}>
            {t("common.actions.retry")}
          </Button>
        ) : null}
        <Button
          size="sm"
          variant="ghost"
          onPress={inline.cancel}
          testID="provider-inline-login-cancel"
        >
          {state.phase === "failed" ? t("common.actions.close") : t("common.actions.cancel")}
        </Button>
        <Button
          size="sm"
          variant="ghost"
          onPress={handleUseTerminal}
          disabled={state.phase === "checking"}
          testID="provider-inline-login-terminal"
        >
          {t(`${k}.useTerminal`)}
        </Button>
      </View>
      {state.log.length > 0 ? (
        <>
          <Pressable onPress={handleToggleDetails} accessibilityRole="button">
            <Text style={styles.detailsToggle}>
              {showDetails ? t(`${k}.hideDetails`) : t(`${k}.showDetails`)}
            </Text>
          </Pressable>
          {showDetails ? (
            <Text style={styles.log} selectable testID="provider-inline-login-log">
              {state.log}
            </Text>
          ) : null}
        </>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  panel: {
    gap: theme.spacing[2],
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  row: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  hint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  success: {
    color: theme.colors.statusSuccess,
    fontSize: theme.fontSize.sm,
  },
  url: {
    flexShrink: 1,
    color: theme.colors.foregroundMuted,
    fontFamily: theme.fontFamily.mono,
    fontSize: theme.fontSize.sm,
  },
  codeInput: {
    flexGrow: 1,
    flexBasis: 200,
  },
  detailsToggle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    textDecorationLine: "underline",
  },
  log: {
    color: theme.colors.foregroundMuted,
    fontFamily: theme.fontFamily.mono,
    fontSize: theme.fontSize.code,
  },
}));
