import type { WorktreeAtRisk } from "@frogg/protocol/messages";
import { i18n } from "@/localisation/i18next";

// How every delete dialog presents what it would remove, agent and session delete alike: one
// list per kind of thing, each item with what it holds or what keeps it underneath.

/** A branch a delete can also remove: the session's own, or one an agent's worktree had. */
export interface BranchChoice {
  name: string;
  uniqueCommitCount: number | null;
  /** What else still uses it; such a branch is never offered and is kept. */
  usedBy?: readonly string[];
}

export interface DeleteDetails {
  /** The session's own worktree folder, with what removing it loses (session delete only). */
  folder?: { path: string; risks: readonly string[] } | null;
  /** Every registered worktree the delete removes; `reasons` empty when nothing is lost. */
  worktrees: readonly WorktreeAtRisk[];
  keptWorktrees: readonly { path: string; usedBy: readonly string[] }[];
  branches: readonly BranchChoice[];
}

const RISK_LABELS: Record<string, () => string> = {
  uncommitted_changes: () => i18n.t("subagents.worktreeRisk.uncommittedChanges"),
  locked: () => i18n.t("subagents.worktreeRisk.locked"),
  unreachable_commits: () => i18n.t("subagents.worktreeRisk.unreachableCommits"),
  unknown_state: () => i18n.t("subagents.worktreeRisk.unknownState"),
};

/** What an item is, then what it holds or what keeps it. */
function line(title: string, details: readonly string[]): string {
  return details.length > 0
    ? i18n.t("sidebar.workspace.delete.listItem", { item: title, details: details.join(", ") })
    : title;
}

function item(title: string, details: readonly string[]): string {
  return `• ${line(title, details)}`;
}

/** A registered worktree's path and the agent that made it. */
function madeBy(worktree: WorktreeAtRisk): string {
  return worktree.agentTitle
    ? i18n.t("sidebar.workspace.delete.worktreeMadeBy", {
        path: worktree.path,
        agent: worktree.agentTitle,
      })
    : i18n.t("sidebar.workspace.delete.worktreeMadeByUntitled", {
        path: worktree.path,
        id: worktree.agentId.slice(0, 7),
      });
}

function section(heading: string, items: readonly string[]): string[] {
  return items.length > 0 ? [[heading, ...items].join("\n")] : [];
}

/** Wire risk reasons (`WorktreeAtRisk.reasons`) as display text, unknown ones generically. */
export function riskLabels(reasons: readonly string[]): string[] {
  return [
    ...new Set(
      reasons.map((reason) => RISK_LABELS[reason]?.() ?? i18n.t("subagents.worktreeRisk.other")),
    ),
  ];
}

function usedBy(users: readonly string[]): string {
  return i18n.t("sidebar.workspace.delete.usedBy", { users: users.join(", ") });
}

function branchCommits(branch: BranchChoice): string {
  if (branch.uniqueCommitCount === null) {
    return i18n.t("sidebar.workspace.delete.branchCommitsUnknown");
  }
  if (branch.uniqueCommitCount === 0) return i18n.t("sidebar.workspace.delete.branchNoOnlyCommits");
  return i18n.t("sidebar.workspace.delete.branchOnlyCommits", {
    count: branch.uniqueCommitCount,
  });
}

/** What turning the branch option on loses, in one line for all the offered branches. */
function branchLoss(offered: readonly BranchChoice[]): string {
  if (offered.some((branch) => branch.uniqueCommitCount === null)) {
    return i18n.t("sidebar.workspace.delete.deleteBranchesLossUnknown");
  }
  const count = offered.reduce((sum, branch) => sum + (branch.uniqueCommitCount ?? 0), 0);
  return count === 0
    ? i18n.t("sidebar.workspace.delete.deleteBranchesNoLoss")
    : i18n.t("sidebar.workspace.delete.deleteBranchesLoss", { count });
}

/**
 * The lists after a delete dialog's first paragraph, and the branch option every delete
 * presents the same way: off by default, for every branch nothing else uses.
 */
export function buildDeleteDetails(details: DeleteDetails): {
  paragraphs: string[];
  option?: { label: string; warning: string };
} {
  const kept = details.branches.filter((branch) => branch.usedBy?.length);
  const offered = details.branches.filter((branch) => !branch.usedBy?.length);
  // What stays comes before what goes, for worktrees and branches alike.
  const paragraphs = [
    ...section(
      i18n.t("sidebar.workspace.delete.worktreesToKeep"),
      details.keptWorktrees.map((worktree) => item(worktree.path, [usedBy(worktree.usedBy)])),
    ),
    ...section(i18n.t("sidebar.workspace.delete.worktreesToRemove"), [
      ...(details.folder
        ? [
            item(
              i18n.t("sidebar.workspace.delete.sessionFolder", { path: details.folder.path }),
              details.folder.risks,
            ),
          ]
        : []),
      ...details.worktrees.map((worktree) => item(madeBy(worktree), riskLabels(worktree.reasons))),
    ]),
    ...section(
      i18n.t("sidebar.workspace.delete.branchesToKeep"),
      kept.map((branch) => item(branch.name, [usedBy(branch.usedBy ?? [])])),
    ),
    ...section(
      i18n.t("sidebar.workspace.delete.branchesToDelete"),
      offered.map((branch) => item(branch.name, [branchCommits(branch)])),
    ),
  ];
  if (offered.length === 0) return { paragraphs };
  return {
    paragraphs,
    option: {
      label: i18n.t("sidebar.workspace.delete.deleteBranchesOption"),
      warning: branchLoss(offered),
    },
  };
}

/**
 * An archive dialog's list, presented the way a delete dialog lists worktrees: the one
 * Frogg-owned folder the archive removes, with what removing it loses.
 */
export function buildArchiveLossDetails(folder: {
  path: string;
  reasons: readonly string[];
}): string {
  return section(i18n.t("sidebar.workspace.delete.worktreesToRemove"), [
    item(folder.path, riskLabels(folder.reasons)),
  ]).join("\n\n");
}

/**
 * A delete the daemon refused, deleting nothing, because worktrees started holding work after
 * the user confirmed. Deleting again shows them in a fresh dialog.
 */
export function describeRefusedWorktrees(worktrees: readonly WorktreeAtRisk[]): string {
  return i18n.t("sidebar.workspace.delete.refusedWorktrees", {
    list: worktrees
      .map((worktree) => line(madeBy(worktree), riskLabels(worktree.reasons)))
      .join("; "),
  });
}

/**
 * A delete dialog's opening paragraph: what it deletes, the attached files only it holds
 * (said only when there are some; a daemon too old to count them says nothing), and that it
 * cannot be undone.
 */
export function buildDeleteIntro(what: string, uploadCount: number | undefined): string {
  return [
    what,
    ...(uploadCount
      ? [i18n.t("sidebar.workspace.delete.attachedFiles", { count: uploadCount })]
      : []),
    i18n.t("sidebar.workspace.delete.cannotBeUndone"),
  ].join(" ");
}

/** One message for everything a delete had to leave behind. */
export function describeDeleteGaps(gaps: readonly string[]): string {
  return i18n.t("sidebar.workspace.delete.leftBehind", { details: gaps.join(" ") });
}
