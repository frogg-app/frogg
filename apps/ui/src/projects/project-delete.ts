import type {
  DaemonClient,
  ProjectDeleteInspectPayload,
  ProjectDeletePayload,
} from "@frogg/client/internal/daemon-client";
import { i18n } from "@/localisation/i18next";
import type { ConfirmDialogInput } from "@/utils/confirm-dialog";
import {
  buildDeleteIntro,
  describeDeleteGaps,
  describeRefusedWorktrees,
} from "@/workspace/delete-presentation";

// COMPAT(projectDelete): added in v1.6.11, remove the legacy flow after 2027-11-20 (daemon
// floor >= v1.6.11). The project menu's action is Delete, this flow, only when every host
// of the project has project.delete; otherwise it stays the old Remove (project-remove.ts).

export interface ProjectDeleteTarget {
  serverId: string;
  projectId: string;
}

type ProjectDeleteClient = Pick<DaemonClient, "inspectProjectDelete" | "deleteProject">;

/** One set of counts across the project's hosts, for a dialog that warns in general terms. */
export function aggregateProjectDeleteInspects(inspects: readonly ProjectDeleteInspectPayload[]): {
  sessionCount: number;
  importedConversationCount: number | null;
  uploadCount: number;
  atRiskWorktreeCount: number;
  undeletableProviders: string[];
} {
  const aggregate = {
    sessionCount: 0,
    importedConversationCount: 0 as number | null,
    uploadCount: 0,
    atRiskWorktreeCount: 0,
    undeletableProviders: [] as string[],
  };
  for (const inspect of inspects) {
    aggregate.sessionCount += inspect.sessionCount;
    aggregate.uploadCount += inspect.uploadCount;
    aggregate.atRiskWorktreeCount += inspect.atRiskWorktreeCount;
    // One uncountable folder makes the total unknowable; the dialog then says so without one.
    aggregate.importedConversationCount =
      aggregate.importedConversationCount === null || inspect.importedConversationCount === null
        ? null
        : aggregate.importedConversationCount + inspect.importedConversationCount;
    aggregate.undeletableProviders.push(
      ...inspect.undeletableAgents.map((agent) => agent.provider),
    );
  }
  aggregate.undeletableProviders = [...new Set(aggregate.undeletableProviders)];
  return aggregate;
}

export function buildProjectDeleteDialog(input: {
  projectName: string;
  counts: ReturnType<typeof aggregateProjectDeleteInspects>;
}): ConfirmDialogInput {
  const { counts } = input;
  const whatParts = [
    counts.sessionCount === 0
      ? i18n.t("sidebar.project.delete.messageNoSessions")
      : i18n.t("sidebar.project.delete.message", {
          count: counts.sessionCount,
        }),
  ];
  if (counts.importedConversationCount === null) {
    whatParts.push(i18n.t("sidebar.project.delete.importedConversationsUnknown"));
  } else if (counts.importedConversationCount > 0) {
    whatParts.push(
      i18n.t("sidebar.project.delete.importedConversations", {
        count: counts.importedConversationCount,
      }),
    );
  }
  const what = whatParts.join(" ");
  const paragraphs = [
    buildDeleteIntro(what, counts.uploadCount),
    ...(counts.atRiskWorktreeCount > 0
      ? [
          i18n.t("sidebar.project.delete.atRiskWorktrees", {
            count: counts.atRiskWorktreeCount,
          }),
        ]
      : []),
    i18n.t("sidebar.project.delete.branchesKept"),
  ];
  return {
    title: i18n.t("sidebar.project.delete.title", {
      projectName: input.projectName,
    }),
    message: paragraphs.join("\n\n"),
    confirmLabel: i18n.t("sidebar.project.delete.confirm"),
    cancelLabel: i18n.t("common.actions.cancel"),
    destructive: true,
  };
}

/** The error to show for a delete that did not fully complete, or null when it did. */
export function describeProjectDeleteOutcome(
  result: ProjectDeletePayload,
  sessionCount: number,
): string | null {
  if (!result.error) return null;
  if (result.worktreesAtRisk?.length) return describeRefusedWorktrees(result.worktreesAtRisk);
  // Fully done, or refused before anything was deleted: the daemon's words say it all.
  if (result.projectDeleted || result.deletedWorkspaceIds.length === 0) return result.error;
  return i18n.t("sidebar.project.delete.partial", {
    deleted: result.deletedWorkspaceIds.length,
    total: sessionCount,
    error: result.error,
  });
}

export interface ProjectDeleteFlowDeps {
  getClient: (serverId: string) => ProjectDeleteClient | null;
  confirm: (input: ConfirmDialogInput) => Promise<boolean>;
  onStarted: () => void;
  /** Sessions a host finished deleting, so their local state can be purged. */
  onDeleted: (serverId: string, deletedWorkspaceIds: readonly string[]) => void;
  reportError: (message: string) => void;
  /** What the delete left behind, in words for the user to acknowledge. */
  reportGaps: (message: string) => void;
}

/**
 * Inspect every host, confirm once in general terms, then delete host by host. A provider
 * without a delete blocks the whole project before the dialog; worktrees holding work are
 * counted in the dialog, so confirming it confirms losing that.
 */
export async function requestProjectDelete(
  input: { projectName: string; targets: readonly ProjectDeleteTarget[] },
  deps: ProjectDeleteFlowDeps,
): Promise<void> {
  const clients: {
    target: ProjectDeleteTarget;
    client: ProjectDeleteClient;
  }[] = [];
  for (const target of input.targets) {
    const client = deps.getClient(target.serverId);
    if (!client) {
      deps.reportError(i18n.t("sidebar.project.toasts.hostDisconnected"));
      return;
    }
    clients.push({ target, client });
  }

  const inspects: ProjectDeleteInspectPayload[] = [];
  for (const { target, client } of clients) {
    try {
      const inspect = await client.inspectProjectDelete({
        projectId: target.projectId,
      });
      if (inspect.error) throw new Error(inspect.error);
      inspects.push(inspect);
    } catch (error) {
      deps.reportError(
        i18n.t("sidebar.project.delete.inspectFailed", {
          error: error instanceof Error ? error.message : String(error),
        }),
      );
      return;
    }
  }
  const counts = aggregateProjectDeleteInspects(inspects);
  if (counts.undeletableProviders.length > 0) {
    deps.reportError(
      i18n.t("sidebar.project.delete.blocked", {
        providers: counts.undeletableProviders.join(", "),
      }),
    );
    return;
  }

  const confirmed = await deps.confirm(
    buildProjectDeleteDialog({ projectName: input.projectName, counts }),
  );
  if (!confirmed) return;

  deps.onStarted();
  const gaps: string[] = [];
  for (const [index, { target, client }] of clients.entries()) {
    let result: ProjectDeletePayload;
    try {
      result = await client.deleteProject({
        projectId: target.projectId,
        // Only a host whose own inspect counted at-risk worktrees gets force; one that was
        // clean when confirmed refuses anything that started holding work since.
        forceWorktrees: (inspects[index]?.atRiskWorktreeCount ?? 0) > 0,
      });
    } catch (error) {
      deps.reportError(error instanceof Error ? error.message : String(error));
      continue;
    }
    if (result.deletedWorkspaceIds.length > 0) {
      deps.onDeleted(target.serverId, result.deletedWorkspaceIds);
    }
    gaps.push(...(result.gaps ?? []));
    const failure = describeProjectDeleteOutcome(result, inspects[index]?.sessionCount ?? 0);
    if (failure) deps.reportError(failure);
  }
  if (gaps.length > 0) deps.reportGaps(describeDeleteGaps(gaps));
}
