import { execFileSync } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, test } from "vitest";
import { WebSocket } from "ws";

import { createRealpathAwarePathMatcher } from "../../utils/path.js";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { RUST_FRONT_ENV } from "../test-utils/rust-front.js";
import { getFullAccessConfig } from "./agent-configs.js";

// The workspace side of a native agent create (FROGG_RS_NATIVE_AGENTS): Node's
// `/internal/front/agent-workspace` route provisions the worktree or workspace and archives
// an auto-archived agent's worktree; with FROGG_RS_NATIVE_WORKSPACES the front does both.
// The wire tests run in every parity mode; the route tests talk to Node as the front would.

const tempRoots: string[] = [];

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, stdio: "pipe" }).toString().trim();
}

function createGitRepo(): string {
  const tempRoot = mkdtempSync(path.join(tmpdir(), "agent-workspace-provision-"));
  tempRoots.push(tempRoot);
  const repoDir = path.join(tempRoot, "repo");
  execFileSync("git", ["init", "-b", "main", repoDir], { stdio: "pipe" });
  git(repoDir, "config", "user.email", "test@frogg.local");
  git(repoDir, "config", "user.name", "Frogg Test");
  writeFileSync(path.join(repoDir, "README.md"), "hello\n");
  git(repoDir, "add", "README.md");
  git(repoDir, "-c", "commit.gpgsign=false", "commit", "-m", "initial");
  return repoDir;
}

afterEach(() => {
  for (const tempRoot of tempRoots.splice(0)) {
    rmSync(tempRoot, { recursive: true, force: true });
  }
});

describe("native agent workspace provisioning over the wire", () => {
  let ctx: DaemonTestContext;

  beforeEach(async () => {
    ctx = await createDaemonTestContext();
  });

  afterEach(async () => {
    await ctx.cleanup();
  });

  test("autoArchive archives the agent, removes its worktree and archives the workspace", async () => {
    const repoDir = createGitRepo();
    const created = await ctx.client.createAgent({
      config: { ...getFullAccessConfig("codex"), cwd: repoDir },
      worktree: {
        mode: "branch-off",
        newBranch: "auto-archive-e2e",
        base: "main",
      },
      autoArchive: true,
    });
    expect(created.cwd).not.toBe(repoDir);
    expect(existsSync(created.cwd)).toBe(true);
    const inWorktree = createRealpathAwarePathMatcher(created.cwd);
    const workspaceOpen = async () =>
      (await ctx.client.fetchWorkspaces()).entries.some((w) => inWorktree(w.workspaceDirectory));
    expect(await workspaceOpen()).toBe(true);

    // The first turn starts only now, so it cannot archive the worktree before the checks above.
    await ctx.client.sendMessage(created.id, "Say done.");
    await ctx.client.waitForFinish(created.id, 10_000);

    await expect
      .poll(async () => (await ctx.client.fetchAgent(created.id))?.agent.archivedAt ?? null, {
        timeout: 15_000,
        interval: 100,
      })
      .not.toBeNull();
    await expect
      .poll(() => existsSync(created.cwd), { timeout: 15_000, interval: 100 })
      .toBe(false);
    await expect.poll(workspaceOpen, { timeout: 15_000, interval: 100 }).toBe(false);
    expect(git(repoDir, "worktree", "list")).not.toContain("auto-archive-e2e");
  }, 45_000);

  test("legacy git options make a new branch in the requested checkout", async () => {
    const repoDir = createGitRepo();
    await ctx.client.addProject(repoDir);
    const created = await ctx.client.createAgent({
      config: { ...getFullAccessConfig("codex"), cwd: repoDir },
      git: {
        createNewBranch: true,
        newBranchName: "in-place-branch",
        baseBranch: "main",
      },
    });
    expect(createRealpathAwarePathMatcher(repoDir)(created.cwd)).toBe(true);
    expect(git(repoDir, "rev-parse", "--abbrev-ref", "HEAD")).toBe("in-place-branch");

    git(repoDir, "checkout", "-q", "-b", "other");
    const checkedOut = await ctx.client.createAgent({
      config: { ...getFullAccessConfig("codex"), cwd: repoDir },
      git: { baseBranch: "main" },
    });
    expect(createRealpathAwarePathMatcher(repoDir)(checkedOut.cwd)).toBe(true);
    expect(git(repoDir, "rev-parse", "--abbrev-ref", "HEAD")).toBe("main");
  }, 30_000);

  test("legacy git options refuse a dirty checkout", async () => {
    const repoDir = createGitRepo();
    await ctx.client.addProject(repoDir);
    writeFileSync(path.join(repoDir, "README.md"), "changed\n");
    await expect(
      ctx.client.createAgent({
        config: { ...getFullAccessConfig("codex"), cwd: repoDir },
        git: {
          createNewBranch: true,
          newBranchName: "dirty-branch",
          baseBranch: "main",
        },
      }),
    ).rejects.toThrow(/uncommitted changes/);
    expect(git(repoDir, "rev-parse", "--abbrev-ref", "HEAD")).toBe("main");
  }, 30_000);
});

// Talks to Node directly, as the front would, so it is skipped behind a real front.
describe.skipIf(Boolean(process.env[RUST_FRONT_ENV]))("/internal/front/agent-workspace", () => {
  const secret = randomBytes(32).toString("hex");
  let daemon: TestFroggDaemon;
  let ws: WebSocket;
  const conn = randomUUID();

  beforeAll(async () => {
    process.env.FROGG_RS_CHANNEL_SECRET = secret;
    daemon = await createTestFroggDaemon();
    // The route runs in a session; any connected one serves.
    ws = new WebSocket(`ws://127.0.0.1:${daemon.port}/ws`, {
      headers: {
        "x-frogg-front-secret": secret,
        "x-frogg-front-via": "local_token",
        "x-frogg-front-conn": conn,
      },
    });
    const ready = new Promise<void>((resolve, reject) => {
      ws.once("error", reject);
      ws.on("message", (data, isBinary) => {
        if (isBinary) return;
        const frame = JSON.parse(String(data)) as {
          message?: { payload?: { status?: string } };
        };
        if (frame.message?.payload?.status === "server_info") resolve();
      });
    });
    await new Promise<void>((resolve, reject) => {
      ws.once("open", () => resolve());
      ws.once("error", reject);
    });
    ws.send(
      JSON.stringify({
        type: "hello",
        clientId: `front-${randomUUID()}`,
        clientType: "cli",
        protocolVersion: 1,
      }),
    );
    await ready;
  }, 60_000);

  afterAll(async () => {
    ws?.close();
    await daemon?.close();
  });

  async function post(body: unknown): Promise<{ status: number; body: Record<string, unknown> }> {
    const res = await fetch(`http://127.0.0.1:${daemon.port}/internal/front/agent-workspace`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-frogg-front-secret": secret,
      },
      body: JSON.stringify(body),
    });
    return {
      status: res.status,
      body: (await res.json().catch(() => ({}))) as never,
    };
  }

  // A plain checkout needs a registered project, as from the client.
  async function addProject(cwd: string): Promise<void> {
    const res = await fetch(`http://127.0.0.1:${daemon.port}/internal/front/session-request`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-frogg-front-secret": secret,
      },
      body: JSON.stringify({
        conn,
        message: {
          type: "project.add.request",
          requestId: randomUUID(),
          cwd,
        },
      }),
    });
    expect(res.status).toBe(200);
  }

  function provision(message: Record<string, unknown>) {
    return post({
      op: "provision",
      caller: null,
      message: {
        type: "create_agent_request",
        requestId: randomUUID(),
        ...message,
      },
    });
  }

  test("provisions a worktree target and archives it", async () => {
    const repoDir = createGitRepo();
    const reply = await provision({
      config: { provider: "codex", cwd: repoDir },
      worktree: {
        mode: "branch-off",
        newBranch: "route-branch-off",
        base: "main",
      },
    });
    expect(reply.status).toBe(200);
    const cwd = reply.body.cwd as string;
    const createdWorktree = reply.body.createdWorktree as {
      worktree: { branchName: string; worktreePath: string };
      workspace: { workspaceId: string };
    };
    expect(cwd).not.toBe(repoDir);
    expect(existsSync(cwd)).toBe(true);
    expect(createdWorktree.worktree.branchName).toBe("route-branch-off");
    expect(reply.body.workspaceId).toBe(createdWorktree.workspace.workspaceId);
    expect(reply.body.setupJob).toBeUndefined();
    expect(git(repoDir, "worktree", "list")).toContain("route-branch-off");

    const archived = await post({ op: "archive-worktree", createdWorktree });
    expect(archived).toEqual({ status: 200, body: { ok: true } });
    expect(existsSync(cwd)).toBe(false);
    expect(git(repoDir, "worktree", "list")).not.toContain("route-branch-off");
  }, 30_000);

  test("provisions a legacy git worktree with a setup job for the front", async () => {
    const repoDir = createGitRepo();
    const reply = await provision({
      config: { provider: "codex", cwd: repoDir },
      git: {
        createWorktree: true,
        createNewBranch: true,
        newBranchName: "route-legacy",
        worktreeSlug: "route-legacy",
        baseBranch: "main",
      },
    });
    expect(reply.status).toBe(200);
    const cwd = reply.body.cwd as string;
    expect(existsSync(cwd)).toBe(true);
    expect(reply.body.setupJob).toMatchObject({
      workspaceId: reply.body.workspaceId,
      worktreePath: cwd,
      branchName: "route-legacy",
      workspaceCwd: cwd,
      shouldBootstrap: true,
    });
    const archived = await post({
      op: "archive-worktree",
      createdWorktree: reply.body.createdWorktree,
    });
    expect(archived.status).toBe(200);
    expect(existsSync(cwd)).toBe(false);
  }, 30_000);

  test("checks out a new branch in place for legacy git options without a worktree", async () => {
    const repoDir = createGitRepo();
    await addProject(repoDir);
    const reply = await provision({
      config: { provider: "codex", cwd: repoDir },
      git: {
        createNewBranch: true,
        newBranchName: "route-in-place",
        baseBranch: "main",
      },
    });
    expect(reply.body.error).toBeUndefined();
    expect(reply.status).toBe(200);
    expect(reply.body.createdWorktree).toBeNull();
    expect(reply.body.setupJob).toBeUndefined();
    expect(git(repoDir, "rev-parse", "--abbrev-ref", "HEAD")).toBe("route-in-place");
  }, 30_000);

  test("answers 422 for a worktree target combined with git options", async () => {
    const repoDir = createGitRepo();
    const reply = await provision({
      config: { provider: "codex", cwd: repoDir },
      worktree: { mode: "branch-off", newBranch: "route-both", base: "main" },
      git: { createNewBranch: true, newBranchName: "route-both" },
    });
    expect(reply.status).toBe(422);
    expect(git(repoDir, "worktree", "list")).not.toContain("route-both");
  }, 30_000);
});
