/**
 * COMPAT(agentCleanCutSummariser): added in v1.6.9, remove after 2027-10-26.
 *
 * When a clean cut's summary cannot be written, the failure sheet offers to
 * write it on another signed-in account. The cut's destination never changes;
 * only the summariser does. The daemon does not send alternatives, so they come
 * from the provider snapshot the client already holds.
 */
import type { CleanCutFailure, CleanCutSummariser } from "@frogg/client/internal/daemon-client";
import type { ProviderSnapshotEntry } from "@frogg/protocol/agent-types";
import {
  resolveProviderAccountControlModel,
  toProviderAccountSelection,
} from "@/composer/agent-controls/provider-account";

export interface CleanCutSummariserOption {
  /** Unique across providers: `provider` and the account's option id. */
  id: string;
  /** The account's name, or the provider's when it has no accounts. */
  label: string;
  /** The provider's name, so two providers' "Default" rows stay apart. */
  description: string;
  summariser: CleanCutSummariser;
}

function isFailedAccount(
  failure: CleanCutFailure | null,
  provider: string,
  providerAccountId: string | null,
  isDefaultRow: boolean,
): boolean {
  if (!failure || failure.provider !== provider) return false;
  if (failure.providerAccountId === null) return isDefaultRow;
  return failure.providerAccountId === providerAccountId;
}

/**
 * Every enabled, ready provider's signed-in accounts except the one that just
 * failed, the failed provider's other accounts first: they write the same kind
 * of summary on a different sign-in, which is the likeliest fix for an expired
 * login or a spent usage limit.
 */
export function resolveCleanCutSummariserOptions(
  entries: readonly ProviderSnapshotEntry[] | undefined,
  failure: CleanCutFailure | null,
): CleanCutSummariserOption[] {
  const same: CleanCutSummariserOption[] = [];
  const others: CleanCutSummariserOption[] = [];
  for (const entry of entries ?? []) {
    if (!entry.enabled || entry.hidden === true || entry.status !== "ready") continue;
    const providerLabel = entry.label ?? entry.provider;
    const bucket = failure?.provider === entry.provider ? same : others;
    const model = resolveProviderAccountControlModel({
      accounts: entry.accounts,
      defaultAccountId: entry.defaultAccountId,
      selection: null,
    });
    if (!model) {
      // No accounts: the provider's one sign-in is its default account.
      if (isFailedAccount(failure, entry.provider, null, true)) continue;
      bucket.push({
        id: `${entry.provider}\0`,
        label: providerLabel,
        description: providerLabel,
        summariser: { provider: entry.provider, providerAccountId: null },
      });
      continue;
    }
    for (const option of model.options) {
      if (!option.authenticated) continue;
      const providerAccountId = toProviderAccountSelection(option.id);
      if (isFailedAccount(failure, entry.provider, providerAccountId, option.isDefaultRow)) {
        continue;
      }
      bucket.push({
        id: `${entry.provider}\0${option.id}`,
        label: option.label,
        description: providerLabel,
        summariser: { provider: entry.provider, providerAccountId },
      });
    }
  }
  return [...same, ...others];
}
