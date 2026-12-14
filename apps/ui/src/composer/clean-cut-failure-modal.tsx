/**
 * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
 *
 * Says why a clean cut failed and, on a daemon that takes a summariser
 * override, offers to retry with the summary written on another signed-in
 * account. The cut still lands where it was going; only the summary moves.
 * An older daemon gets the error alone in the same sheet.
 */
import { useCallback, useEffect, useMemo, useState, type ReactElement } from "react";
import { router } from "expo-router";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import type { CleanCutFailure, CleanCutSummariser } from "@frogg/client/internal/daemon-client";
import { AdaptiveModalSheet, type SheetHeader } from "@/components/adaptive-modal-sheet";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  SelectField,
  type SelectFieldDisplay,
  type SelectFieldOption,
} from "@/components/ui/select-field";
import {
  resolveCleanCutSummariserOptions,
  type CleanCutSummariserOption,
} from "@/composer/clean-cut-failure";
import { useProvidersSnapshot } from "@/hooks/use-providers-snapshot";
import { buildSettingsHostSectionRoute } from "@/utils/host-routes";

export interface CleanCutFailureModalProps {
  serverId: string;
  visible: boolean;
  /** The daemon's error text, shown as is. */
  error: string | null;
  failure: CleanCutFailure | null;
  /** False on a daemon without the summariser override: error only, no picker. */
  canRetryWithSummariser: boolean;
  isPending: boolean;
  onClose: () => void;
  onRetry: (summariser: CleanCutSummariser) => void;
}

export function CleanCutFailureModal({
  serverId,
  visible,
  error,
  failure,
  canRetryWithSummariser,
  isPending,
  onClose,
  onRetry,
}: CleanCutFailureModalProps): ReactElement {
  const { t } = useTranslation();
  const { entries } = useProvidersSnapshot(canRetryWithSummariser && visible ? serverId : null);
  const options = useMemo(
    () => (canRetryWithSummariser ? resolveCleanCutSummariserOptions(entries, failure) : []),
    [canRetryWithSummariser, entries, failure],
  );
  const firstId = options[0]?.id ?? null;
  const [selectedId, setSelectedId] = useState<string | null>(firstId);
  // Each failure starts on the likeliest fix; a pick that vanished falls back to it.
  useEffect(() => {
    setSelectedId(firstId);
  }, [failure, firstId]);
  const selected: CleanCutSummariserOption | null =
    options.find((option) => option.id === selectedId) ?? options[0] ?? null;

  const header = useMemo<SheetHeader>(() => ({ title: t("composer.cleanCut.failure.title") }), [t]);
  const fieldOptions = useMemo<SelectFieldOption<string>[]>(
    () =>
      options.map((option) => ({
        id: option.id,
        value: option.id,
        label: option.label,
        description: option.description,
        testID: `clean-cut-failure-option-${option.id.replace("\0", "-")}`,
      })),
    [options],
  );
  const selectedDisplay = useMemo<SelectFieldDisplay | null>(
    () => (selected ? { label: selected.label, description: selected.description } : null),
    [selected],
  );

  const providerLabel =
    entries?.find((entry) => entry.provider === failure?.provider)?.label ??
    failure?.provider ??
    "";
  const accountLabel = failure?.accountName ?? t("agentControls.account.default");
  const hint = failureHint(t, failure?.code, {
    account: accountLabel,
    provider: providerLabel,
  });

  const isAuthExpired = failure?.code === "auth_expired";
  const openAccounts = useCallback(() => {
    onClose();
    router.push(buildSettingsHostSectionRoute(serverId, "providers"));
  }, [onClose, serverId]);
  const handleRetry = useCallback(() => {
    if (selected) onRetry(selected.summariser);
  }, [onRetry, selected]);

  return (
    <AdaptiveModalSheet
      visible={visible}
      onClose={onClose}
      header={header}
      testID="clean-cut-failure-modal"
    >
      <View style={styles.body}>
        <Alert
          variant="error"
          description={failure?.message ?? error ?? t("composer.cleanCut.failed")}
          testID="clean-cut-failure-message"
        />
        {hint ? <Alert variant="info" description={hint} testID="clean-cut-failure-hint" /> : null}

        {canRetryWithSummariser ? (
          <SelectField
            label={t("composer.cleanCut.failure.summariserLabel")}
            value={selected?.id ?? null}
            selectedDisplay={selectedDisplay}
            options={fieldOptions}
            onChange={setSelectedId}
            placeholder={t("composer.cleanCut.failure.summariserPlaceholder")}
            emptyText={t("composer.cleanCut.failure.noAlternatives")}
            hint={options.length === 0 ? t("composer.cleanCut.failure.noAlternatives") : undefined}
            disabled={isPending || options.length === 0}
            testID="clean-cut-failure-summariser"
          />
        ) : null}

        <CleanCutFailureActions
          isAuthExpired={isAuthExpired}
          canRetry={canRetryWithSummariser}
          canSubmit={selected !== null}
          isPending={isPending}
          onClose={onClose}
          onOpenAccounts={openAccounts}
          onRetry={handleRetry}
        />
      </View>
    </AdaptiveModalSheet>
  );
}

function CleanCutFailureActions({
  isAuthExpired,
  canRetry,
  canSubmit,
  isPending,
  onClose,
  onOpenAccounts,
  onRetry,
}: {
  isAuthExpired: boolean;
  canRetry: boolean;
  canSubmit: boolean;
  isPending: boolean;
  onClose: () => void;
  onOpenAccounts: () => void;
  onRetry: () => void;
}): ReactElement {
  const { t } = useTranslation();
  return (
    <View style={styles.actions}>
      <Button
        variant="secondary"
        size="sm"
        style={styles.actionButton}
        onPress={isAuthExpired ? onOpenAccounts : onClose}
        disabled={isPending}
        testID={isAuthExpired ? "clean-cut-failure-open-accounts" : "clean-cut-failure-close"}
      >
        {isAuthExpired ? t("composer.cleanCut.failure.openAccounts") : t("common.actions.close")}
      </Button>
      {canRetry ? (
        <Button
          variant="default"
          size="sm"
          style={styles.actionButton}
          onPress={onRetry}
          disabled={isPending || !canSubmit}
          loading={isPending}
          testID="clean-cut-failure-retry"
        >
          {isPending ? t("composer.cleanCut.pending") : t("composer.cleanCut.failure.retry")}
        </Button>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  body: {
    gap: theme.spacing[3],
    paddingBottom: theme.spacing[2],
  },
  actions: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  actionButton: {
    flex: 1,
  },
}));

const FAILURE_HINT_KEYS: Record<string, string> = {
  auth_expired: "composer.cleanCut.failure.authExpired",
  usage_limit: "composer.cleanCut.failure.usageLimit",
};

function failureHint(
  t: TFunction,
  code: string | undefined,
  values: { account: string; provider: string },
): string | null {
  const key = code ? FAILURE_HINT_KEYS[code] : undefined;
  return key ? t(key, values) : null;
}
