import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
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

// An 8x8 PNG header: signature plus an IHDR chunk carrying the dimensions.
function squarePng(size: number): Buffer {
  const ihdr = Buffer.alloc(8);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]),
    Buffer.from("IHDR"),
    ihdr,
  ]);
}

describe("project directories and icons", () => {
  test("creates and registers a project directory", async () => {
    const parent = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-mkdir-")));
    const created = await ctx.client.createProjectDirectory({ parentPath: parent, name: "app" });
    expect(created).toMatchObject({
      directoryPath: path.join(parent, "app"),
      error: null,
      errorCode: null,
      project: { projectRootPath: path.join(parent, "app"), projectDisplayName: "app" },
    });
    const again = await ctx.client.createProjectDirectory({ parentPath: parent, name: "app" });
    expect(again).toMatchObject({ errorCode: "directory_exists", project: null });
    const bad = await ctx.client.createProjectDirectory({ parentPath: parent, name: "a/b" });
    expect(bad.errorCode).toBe("invalid_name");
  });

  test("sets, reads and resets a custom icon", async () => {
    const added = await ctx.client.addProject(gitRepo());
    const projectId = added.project!.projectId;
    // Node refreshes its per-session icon cache with the project update after the reply.
    const data = squarePng(8).toString("base64");
    await ctx.client.setProjectIcon(projectId, { type: "upload", data });
    await vi.waitFor(async () => {
      const icon = await ctx.client.getProjectIcon(projectId);
      expect(icon).toMatchObject({ error: null, icon: { data, mimeType: "image/png" } });
    });

    await expect(
      ctx.client.setProjectIcon(projectId, {
        type: "upload",
        data: squarePng(0).subarray(0, 4).toString("base64"),
      }),
    ).rejects.toThrow("Unsupported or invalid icon file");
    await ctx.client.setProjectIcon(projectId, { type: "automatic" });
    const missing = await ctx.client.getProjectIcon("nope");
    expect(missing.error).toBe("Project not found");
  });
});
