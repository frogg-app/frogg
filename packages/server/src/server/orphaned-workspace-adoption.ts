import type { Logger } from "pino";

import { areEquivalentPaths, isPathInsideRoot } from "../utils/path.js";
import type {
  PersistedProjectRecord,
  PersistedWorkspaceRecord,
  ProjectRegistry,
  WorkspaceRegistry,
} from "./workspace-registry.js";

/**
 * Heals project.remove used to delete the project record while only archiving its
 * workspaces, leaving them pointing at a projectId that no longer exists — invisible in "Show
 * archived sessions" (scoped by project) and refused by restore ("project_not_found"). When a
 * project is added over the same folder, and once at daemon start, those orphans are adopted
 * into the project that now owns their place, making them visible and restorable again. Only
 * workspaces whose project record is truly gone are touched; project.delete leaves no orphans.
 */
export async function adoptOrphanedWorkspaces(input: {
  projectRegistry: Pick<ProjectRegistry, "list">;
  workspaceRegistry: Pick<WorkspaceRegistry, "list" | "update">;
  /** Adopt only into this project; into every active project when absent (the start sweep). */
  projectId?: string;
  logger?: Logger;
}): Promise<string[]> {
  const projects = await input.projectRegistry.list();
  const knownProjectIds = new Set(projects.map((project) => project.projectId));
  const candidates = projects.filter(
    (project) =>
      !project.archivedAt &&
      (input.projectId === undefined || project.projectId === input.projectId),
  );
  if (candidates.length === 0) return [];

  const adopted: string[] = [];
  for (const workspace of await input.workspaceRegistry.list()) {
    if (knownProjectIds.has(workspace.projectId)) continue;
    const parent = findAdoptingProject(candidates, workspace);
    if (!parent) continue;
    // One orphan whose record cannot be written must not strand the ones after it.
    try {
      await input.workspaceRegistry.update(workspace.workspaceId, (record) => ({
        ...record,
        projectId: parent.projectId,
        updatedAt: new Date().toISOString(),
      }));
    } catch (error) {
      input.logger?.warn(
        { err: error, workspaceId: workspace.workspaceId, projectId: parent.projectId },
        "Failed to adopt an orphaned workspace; continuing with the rest",
      );
      continue;
    }
    adopted.push(workspace.workspaceId);
    input.logger?.info(
      { workspaceId: workspace.workspaceId, projectId: parent.projectId },
      "Adopted an orphaned workspace into the project that owns its place",
    );
  }
  return adopted;
}

/**
 * The project whose root holds the workspace: a worktree session belongs to the repository it
 * was cut from (its folder lives under the worktrees home, not the project), anything else to
 * the project its directory sits in. Nested roots resolve to the deepest match.
 */
function findAdoptingProject(
  projects: readonly PersistedProjectRecord[],
  workspace: PersistedWorkspaceRecord,
): PersistedProjectRecord | null {
  const matches = projects.filter((project) =>
    workspace.mainRepoRoot
      ? areEquivalentPaths(project.rootPath, workspace.mainRepoRoot) ||
        isPathInsideRoot(project.rootPath, workspace.mainRepoRoot)
      : areEquivalentPaths(project.rootPath, workspace.cwd) ||
        isPathInsideRoot(project.rootPath, workspace.cwd),
  );
  return matches.sort((left, right) => right.rootPath.length - left.rootPath.length)[0] ?? null;
}
