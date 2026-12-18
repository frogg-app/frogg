import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { execFileSync } from "child_process";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync } from "fs";
import { tmpdir } from "os";
import path from "path";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

// Workspace labels, project config (frogg.json) and GitHub clone validation over the wire,
// judged in the parity run.

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60000);

function gitRepo(): string {
  const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-project-")));
  const git = (...args: string[]) => execFileSync("git", args, { cwd, stdio: "ignore" });
  git("init", "-q");
  git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init");
  return cwd;
}

describe("workspace labels", () => {
  test("assigns, renames and deletes a label", async () => {
    const opened = await ctx.client.openProject(gitRepo());
    const workspaceId = opened.workspace!.id;

    const listed = await ctx.client.listWorkspaceLabels({ subscriptionId: "labels" });
    expect(listed.labels).toEqual([]);
    expect(listed.sync.mode).toBe("snapshot");

    const assigned = await ctx.client.setWorkspaceLabel({
      workspaceId,
      label: { name: "  Needs   review ", color: "sky" },
      assigned: true,
    });
    expect(assigned).toMatchObject({
      label: { name: "Needs review", color: "sky" },
      workspaceLabels: ["Needs review"],
    });

    const renamed = await ctx.client.updateWorkspaceLabel({
      name: "needs review",
      newName: "Review",
      color: "red",
    });
    expect(renamed).toMatchObject({
      label: { name: "Review", color: "red" },
      affectedWorkspaceCount: 1,
    });

    const deleted = await ctx.client.deleteWorkspaceLabel({ name: "review" });
    expect(deleted.affectedWorkspaceCount).toBe(1);

    await expect(
      ctx.client.setWorkspaceLabel({
        workspaceId: "no-such-workspace",
        label: { name: "x", color: "sky" },
        assigned: true,
      }),
    ).rejects.toThrow("Workspace not found");
  });
});

describe("project config", () => {
  test("reads, writes and refuses a stale revision", async () => {
    const cwd = gitRepo();
    await ctx.client.addProject(cwd);

    const read = await ctx.client.readProjectConfig(cwd);
    expect(read).toMatchObject({ ok: true, config: null, revision: null });

    const written = await ctx.client.writeProjectConfig({
      repoRoot: cwd,
      config: { worktree: { setup: "npm ci" } },
      expectedRevision: null,
    });
    expect(written).toMatchObject({
      ok: true,
      config: { worktree: { setup: "npm ci" } },
      hasUncommittedWorktreeSetupChanges: true,
    });
    expect(JSON.parse(readFileSync(path.join(cwd, "frogg.json"), "utf8"))).toEqual({
      worktree: { setup: "npm ci" },
    });

    const stale = await ctx.client.writeProjectConfig({
      repoRoot: cwd,
      config: {},
      expectedRevision: null,
    });
    expect(stale).toMatchObject({ ok: false, error: { code: "stale_project_config" } });

    const unknown = await ctx.client.readProjectConfig(path.join(cwd, "nope"));
    expect(unknown).toMatchObject({ ok: false, error: { code: "project_not_found" } });
  });
});

describe("github clone", () => {
  test("rejects shorthand without a protocol and an existing checkout", async () => {
    const target = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-clone-")));
    const missingProtocol = await ctx.client.cloneGithubProject({
      repo: "acme/app",
      targetDirectory: target,
    });
    expect(missingProtocol).toMatchObject({
      project: null,
      error: "Clone protocol is required for owner/repo repository names",
    });

    mkdirSync(path.join(target, "app"));
    const exists = await ctx.client.cloneGithubProject({
      repo: "acme/app",
      targetDirectory: target,
      cloneProtocol: "https",
    });
    expect(exists).toMatchObject({
      checkoutPath: path.join(target, "app"),
      project: null,
      error: `Checkout path already exists: ${path.join(target, "app")}`,
    });
  });
});
