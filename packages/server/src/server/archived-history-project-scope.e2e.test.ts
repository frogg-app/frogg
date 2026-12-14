import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";

import { getFullAccessConfig } from "./daemon-e2e/agent-configs.js";
import { createDaemonTestContext, type DaemonTestContext } from "./test-utils/index.js";

// A project's "Show archived sessions" view asks history for
// `projectKeys: [projectId]`. A project with a git remote also carries a
// cross-host `projectKey` (`remote:host/path`), and that string matches no
// placement: sending it is what left the view empty for every remote-backed
// project. These pin the contract against a real daemon, for sessions archived
// both with their workspace and on their own.

let ctx: DaemonTestContext;
const tempRoots: string[] = [];

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
  for (const tempRoot of tempRoots.splice(0)) {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

function createGitRepoWithRemote(): string {
  const tempRoot = mkdtempSync(path.join(tmpdir(), "archived-history-scope-"));
  tempRoots.push(tempRoot);
  const repoDir = path.join(tempRoot, "repo");
  const git = (...args: string[]) => execFileSync("git", args, { cwd: repoDir, stdio: "pipe" });
  execFileSync("git", ["init", "-b", "main", repoDir], { stdio: "pipe" });
  git("config", "user.email", "test@frogg.local");
  git("config", "user.name", "Frogg Test");
  git("remote", "add", "origin", "https://git.example.test/team/scoped-history.git");
  git("-c", "commit.gpgsign=false", "commit", "--allow-empty", "-m", "initial");
  return repoDir;
}

async function createWorkspaceWithAgent(cwd: string, title: string) {
  const created = await ctx.client.createWorkspace({
    source: { kind: "directory", path: cwd },
    title,
  });
  if (!created.workspace) {
    throw new Error(created.error ?? "Failed to create workspace");
  }
  const agent = await ctx.client.createAgent({
    ...getFullAccessConfig("codex"),
    cwd,
    workspaceId: created.workspace.id,
    title: `${title} agent`,
  });
  return { workspace: created.workspace, agentId: agent.id };
}

async function scopedHistoryIds(projectKeys: string[]): Promise<string[]> {
  const history = await ctx.client.fetchAgentHistory({
    filter: { projectKeys, includeArchived: true },
    page: { limit: 50 },
  });
  return history.entries.map((entry) => entry.agent.id).sort();
}

test("archived sessions are found by projectId, not the cross-host projectKey", async () => {
  const cwd = createGitRepoWithRemote();
  await ctx.client.addProject(cwd);
  const workspaceArchived = await createWorkspaceWithAgent(cwd, "workspace-archived");
  const agentArchived = await createWorkspaceWithAgent(cwd, "agent-archived");
  const projectId = workspaceArchived.workspace.projectId;
  expect(agentArchived.workspace.projectId).toBe(projectId);

  const projects = await ctx.client.listProjects();
  const project = projects.projects.find((entry) => entry.projectId === projectId);
  expect(project?.projectKey).toMatch(/^remote:/);
  expect(project?.projectKey).not.toBe(projectId);

  const archive = await ctx.client.archiveWorkspace(workspaceArchived.workspace.id);
  expect(archive.error).toBe(null);
  await ctx.client.archiveAgent(agentArchived.agentId);

  await expect
    .poll(() => scopedHistoryIds([projectId]), { timeout: 10000, interval: 100 })
    .toEqual([workspaceArchived.agentId, agentArchived.agentId].sort());
  const scoped = await ctx.client.fetchAgentHistory({
    filter: { projectKeys: [projectId], includeArchived: true },
  });
  expect(scoped.entries.every((entry) => entry.agent.archivedAt)).toBe(true);

  expect(await scopedHistoryIds([project?.projectKey ?? ""])).toEqual([]);
}, 60000);
