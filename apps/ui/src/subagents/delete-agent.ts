import {
  type AgentDeleteInspectPayload,
  WorktreesAtRiskError,
} from "@frogg/client/internal/daemon-client";
import type { ProviderSnapshotEntry } from "@frogg/protocol/agent-types";
import { i18n } from "@/localisation/i18next";
import type { ConfirmDialogAnswer, ConfirmDialogInput } from "@/utils/confirm-dialog";
import {
  buildDeleteDetails,
  buildDeleteIntro,
  describeDeleteGaps,
  describeRefusedWorktrees,
} from "@/workspace/delete-presentation";

export { describeDeleteGaps } from "@/workspace/delete-presentation";

/**
 * COMPAT(agentDelete): Delete is offered only when the daemon has `agent.delete` and the
 * agent's provider can delete its own conversations. Providers without a real delete keep
 * Archive as their only option; there is no Frogg-only delete behind the same label.
 */
export function canDeleteAgent(input: {
  daemonSupportsDelete: boolean;
  provider: string;
  snapshotEntries: readonly ProviderSnapshotEntry[] | undefined;
}): boolean {
  if (!input.daemonSupportsDelete) return false;
  const entry = input.snapshotEntries?.find((candidate) => candidate.provider === input.provider);
  return entry?.supportsSessionDelete === true;
}

/**
 * The delete confirmation. With the daemon's inspect it also lists the agents' worktrees that
 * hold work (confirming deletes them too) and offers their branches the way a session delete
 * offers its own.
 */
export function resolveDeleteAgentDialog(input: {
  title: string | null | undefined;
  providerLabel: string;
  inspect?: AgentDeleteInspectPayload | null;
}): ConfirmDialogInput {
  // A name is quoted so a long or sentence-like title reads as one; the unnamed fallback is
  // plain words and is not.
  const label = input.title?.trim();
  const details = buildDeleteDetails({
    worktrees: input.inspect?.worktrees ?? input.inspect?.worktreesAtRisk ?? [],
    keptWorktrees: input.inspect?.keptWorktrees ?? [],
    branches: input.inspect?.branches ?? [],
  });
  return {
    title: label
      ? i18n.t("subagents.deleteConfirmTitle", { label })
      : i18n.t("subagents.deleteConfirmTitleUnnamed"),
    message: [
      buildDeleteIntro(
        i18n.t("subagents.deleteConfirmMessage", { provider: input.providerLabel }),
        input.inspect?.uploadCount,
      ),
      ...details.paragraphs,
    ].join("\n\n"),
    confirmLabel: i18n.t("subagents.deleteConfirm"),
    cancelLabel: i18n.t("common.actions.cancel"),
    destructive: true,
    ...(details.option ? { option: details.option } : {}),
  };
}

export interface DeleteAgentDeps {
  /** COMPAT(agentDeleteBranches): absent on daemons without agent.delete.inspect. */
  inspect?: () => Promise<AgentDeleteInspectPayload>;
  confirm: (input: ConfirmDialogInput) => Promise<ConfirmDialogAnswer>;
  deleteAgent: (
    agentId: string,
    options: { forceWorktrees: boolean; deleteBranches: boolean },
  ) => Promise<{ gaps: string[] }>;
  reportError: (error: unknown) => void;
  /** What the delete left behind, in words for the user to acknowledge. */
  reportGaps: (message: string) => void;
}

/**
 * Inspect, confirm, then delete, as a session delete does: worktrees holding work go only
 * because the dialog listed them, and branches only when the user turned the option on. A
 * worktree that started holding work after the dialog opened makes the daemon refuse, with
 * nothing deleted; that is reported as an error.
 */
export async function requestDeleteAgent(
  input: { agentId: string; title: string | null | undefined; providerLabel: string },
  deps: DeleteAgentDeps,
): Promise<void> {
  let inspect: AgentDeleteInspectPayload | null = null;
  try {
    inspect = (await deps.inspect?.()) ?? null;
    if (inspect?.error) throw new Error(inspect.error);
  } catch (error) {
    deps.reportError(error);
    return;
  }
  const answer = await deps.confirm(
    resolveDeleteAgentDialog({ title: input.title, providerLabel: input.providerLabel, inspect }),
  );
  if (!answer.confirmed) return;
  try {
    const { gaps } = await deps.deleteAgent(input.agentId, {
      forceWorktrees: (inspect?.worktreesAtRisk ?? []).length > 0,
      deleteBranches:
        answer.optionChecked && (inspect?.branches ?? []).some((branch) => !branch.usedBy?.length),
    });
    if (gaps.length > 0) deps.reportGaps(describeDeleteGaps(gaps));
  } catch (error) {
    deps.reportError(
      error instanceof WorktreesAtRiskError
        ? new Error(describeRefusedWorktrees(error.worktrees))
        : error,
    );
  }
}
