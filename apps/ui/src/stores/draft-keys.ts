import { generateMessageId } from "@/types/stream";

export const NEW_WORKSPACE_DRAFT_KEY = "new-workspace";
const NEW_WORKSPACE_FORK_DRAFT_PREFIX = `${NEW_WORKSPACE_DRAFT_KEY}:draft:`;

export function generateDraftId(): string {
  return `draft_${generateMessageId()}`;
}

export function buildNewWorkspaceDraftKey(draftId?: string): string {
  const explicitDraftId = draftId?.trim();
  if (explicitDraftId) {
    return `${NEW_WORKSPACE_FORK_DRAFT_PREFIX}${explicitDraftId}`;
  }
  // No draft id means no project has been picked yet. That draft stays on the
  // shared key for its whole life: choosing a project happens inside the screen
  // without navigating, so the key never moves and the typed prompt survives.
  // This is also where a draft saved before per-project keys existed still
  // lives, so upgrading rehomes nothing and loses nothing.
  return NEW_WORKSPACE_DRAFT_KEY;
}

/**
 * Draft ids for the project-scoped `New workspace` entry points.
 *
 * Derived from the project's identity rather than generated, so every visit to a
 * project's new-workspace flow resumes that project's own draft instead of
 * starting a fresh one, while a draft pending in another project is left alone.
 * The `project:` prefix keeps these ids in a separate namespace from the random
 * ids handed out by `generateDraftId` for fork and archive drafts. The host id is
 * length-prefixed so the pair stays unambiguous when either half contains the
 * `:` separator, and the id survives a round trip through the route query
 * unchanged.
 *
 * Returns `undefined` when the project identity is incomplete: that caller has no
 * project yet and belongs on the shared no-project draft key.
 */
export function buildProjectNewWorkspaceDraftId(input: {
  serverId?: string | null;
  projectId?: string | null;
}): string | undefined {
  const serverId = input.serverId?.trim();
  const projectId = input.projectId?.trim();
  if (!serverId || !projectId) {
    return undefined;
  }
  return `project:${serverId.length}:${serverId}:${projectId}`;
}

export function isLegacyNewWorkspaceDraftKey(draftKey: string): boolean {
  return (
    draftKey.startsWith(`${NEW_WORKSPACE_DRAFT_KEY}:`) &&
    !draftKey.startsWith(NEW_WORKSPACE_FORK_DRAFT_PREFIX)
  );
}

export function buildDraftStoreKey(input: {
  serverId: string;
  agentId: string;
  draftId?: string | null;
}): string {
  const serverId = input.serverId.trim();
  const explicitDraftId = input.draftId?.trim();
  if (explicitDraftId) {
    return `draft:${serverId}:${explicitDraftId}`;
  }
  return `agent:${serverId}:${input.agentId.trim()}`;
}
