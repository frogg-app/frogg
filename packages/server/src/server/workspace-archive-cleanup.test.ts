import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import pino from "pino";
import { afterEach, describe, expect, test, vi } from "vitest";

import type { ForgeService } from "../services/forge-service.js";
import { createWorktree } from "../utils/worktree.js";
import type { AgentStorage, StoredAgentRecord } from "./agent/agent-storage.js";
import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import type { WorkspaceGitService } from "./workspace-git-service.js";
import { archiveByScope, type ArchiveDependencies } from "./workspace-archive-service.js";
import {
  archiveBundleDir,
  readArchiveBundle,
  renderChatTranscript,
  unarchiveSessionsArchivedWithWorkspace,
} from "./workspace-archive-bundle.js";

const cleanupPaths: string[] = [];
afterEach(() => {
  for (const target of cleanupPaths.splice(0)) rmSync(target, { recursive: true, force: true });
});

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", ["-c", "commit.gpgsign=false", ...args], {
    cwd,
    stdio: "pipe",
  }).toString();
}

/** A repo with an `origin` remote and a Frogg-owned worktree on branch `feat`, pushed. */
async function setup() {
  const tempDir = mkdtempSync(path.join(tmpdir(), "ws-archive-cleanup-"));
  cleanupPaths.push(tempDir);
  const remote = path.join(tempDir, "remote.git");
  const repoDir = path.join(tempDir, "repo");
  mkdirSync(repoDir);
  execFileSync("git", ["init", "--bare", "-b", "main", remote], { stdio: "pipe" });
  git(repoDir, "init", "-b", "main");
  git(repoDir, "config", "user.email", "test@frogg.local");
  git(repoDir, "config", "user.name", "Frogg Test");
  git(repoDir, "commit", "--allow-empty", "-m", "initial");
  git(repoDir, "remote", "add", "origin", remote);
  git(repoDir, "push", "origin", "main");
  const froggHome = path.join(tempDir, ".frogg");
  const worktree = await createWorktree({
    cwd: repoDir,
    worktreeSlug: "feat",
    source: { kind: "branch-off", baseBranch: "main", branchName: "feat" },
    runSetup: false,
    froggHome,
  });
  writeFileSync(path.join(worktree.worktreePath, "a.txt"), "a\n");
  git(worktree.worktreePath, "add", "a.txt");
  git(worktree.worktreePath, "commit", "-m", "work");
  git(worktree.worktreePath, "push", "origin", "feat");
  return { tempDir, repoDir, froggHome, worktreePath: worktree.worktreePath };
}

const record: StoredAgentRecord = {
  id: "agent-0001-abcdef",
  provider: "claude",
  cwd: "/tmp/x",
  workspaceId: "ws-1",
  createdAt: "2026-12-01T00:00:00.000Z",
  updatedAt: "2026-12-01T00:00:00.000Z",
  title: "Fix the login bug",
  labels: {},
  lastStatus: "closed",
} as StoredAgentRecord;

const timeline: AgentTimelineRow[] = [
  { seq: 1, timestamp: "2026-12-01T00:00:01.000Z", item: { type: "user_message", text: "Fix it" } },
  {
    seq: 2,
    timestamp: "2026-12-01T00:00:02.000Z",
    item: {
      type: "tool_call",
      callId: "c1",
      name: "Edit",
      status: "completed",
      error: null,
      detail: { type: "unknown", input: null, output: null },
    },
  },
  {
    seq: 3,
    timestamp: "2026-12-01T00:00:03.000Z",
    item: { type: "assistant_message", text: "Done, the login works now." },
  },
];

function deps(froggHome: string, worktreePath: string, cleanup: boolean): ArchiveDependencies {
  return {
    froggHome,
    github: { invalidate: () => {} } as unknown as ForgeService,
    workspaceGitService: {
      getSnapshot: vi.fn(async () => null),
    } as unknown as Pick<WorkspaceGitService, "getSnapshot">,
    agentManager: {
      listAgents: () => [],
      getAgent: () => null,
      archiveAgent: vi.fn(async () => ({ archivedAt: "" })),
      archiveSnapshot: vi.fn(async () => ({})),
    } as unknown as ArchiveDependencies["agentManager"],
    agentStorage: {
      listByWorkspace: async () => [record],
    } as Pick<AgentStorage, "listByWorkspace">,
    findWorkspaceIdForCwd: async () => null,
    listActiveWorkspaces: async () => [],
    archiveWorkspaceRecord: async () => {},
    emitWorkspaceUpdatesForWorkspaceIds: async () => {},
    markWorkspaceArchiving: () => {},
    clearWorkspaceArchiving: () => {},
    killTerminalsForWorkspace: async () => {},
    getWorkspace: async () =>
      ({
        workspaceId: "ws-1",
        cwd: worktreePath,
        kind: "worktree",
        branch: "feat",
        displayName: "Fix login",
      }) as never,
    ...(cleanup ? { archiveCleanup: { readTimeline: async () => timeline } } : {}),
    sessionLogger: pino({ level: "silent" }),
  };
}

async function archive(froggHome: string, worktreePath: string, cleanup = true) {
  // The archive target resolves the workspace's backing directory from the active list.
  const d = deps(froggHome, worktreePath, cleanup);
  let active = [{ workspaceId: "ws-1", cwd: worktreePath, kind: "worktree" as const }];
  d.listActiveWorkspaces = async () => active;
  d.archiveWorkspaceRecord = async () => {
    active = [];
  };
  return archiveByScope(d, { scope: { kind: "workspace", workspaceId: "ws-1" }, requestId: "r" });
}

describe("archive cleanup", () => {
  test("writes the chat transcript and bundle, and removes a pushed, clean checkout", async () => {
    const { froggHome, worktreePath, repoDir } = await setup();
    const result = await archive(froggHome, worktreePath);

    expect(result.checkoutKeptReason).toBeUndefined();
    expect(result.checkoutRemoved).toBe(true);
    expect(existsSync(worktreePath)).toBe(false);
    // Committed work stays in git for unarchive to check out again.
    expect(git(repoDir, "rev-parse", "--verify", "feat").trim()).toMatch(/^[0-9a-f]{40}$/);

    const dir = archiveBundleDir(froggHome, "ws-1");
    expect(result.archiveDir).toBe(dir);
    const txt = readdirSync(dir).find((f) => f.endsWith(".txt"));
    expect(txt).toBe("chat-fix-the-login-bug-agent-00.txt");
    const text = readFileSync(path.join(dir, txt!), "utf8");
    expect(text).toContain("You:\nFix it");
    expect(text).toContain("Agent:\nDone, the login works now.");

    const bundle = await readArchiveBundle(froggHome, "ws-1");
    expect(bundle?.agents[0]?.record.id).toBe(record.id);
    expect(bundle?.agents[0]?.timeline).toHaveLength(3);
    expect(bundle?.workspace?.branch).toBe("feat");
  });

  test("keeps a checkout with unpushed commits", async () => {
    const { froggHome, worktreePath } = await setup();
    git(worktreePath, "commit", "--allow-empty", "-m", "local only");
    const result = await archive(froggHome, worktreePath);
    expect(result.checkoutKeptReason).toBe("unpushed");
    expect(existsSync(worktreePath)).toBe(true);
  });

  test("keeps a checkout with uncommitted changes", async () => {
    const { froggHome, worktreePath } = await setup();
    writeFileSync(path.join(worktreePath, "a.txt"), "changed\n");
    const result = await archive(froggHome, worktreePath);
    expect(result.checkoutKeptReason).toBe("uncommitted");
    expect(readFileSync(path.join(worktreePath, "a.txt"), "utf8")).toBe("changed\n");
  });

  test("off: keeps the checkout and writes no bundle", async () => {
    const { froggHome, worktreePath } = await setup();
    await archive(froggHome, worktreePath, false);
    expect(existsSync(worktreePath)).toBe(true);
    expect(existsSync(archiveBundleDir(froggHome, "ws-1"))).toBe(false);
  });

  test("transcript lists messages and finished tools in order", () => {
    const text = renderChatTranscript({ record, timeline });
    expect(text.indexOf("You:")).toBeLessThan(text.indexOf("[tool: Edit — completed]"));
    expect(text.indexOf("[tool: Edit")).toBeLessThan(text.indexOf("Agent:"));
    expect(text.startsWith("# Fix the login bug\n")).toBe(true);
  });
});

describe("re-archive", () => {
  test("keeps the archived chat when the session's history comes back empty", async () => {
    const { froggHome, worktreePath } = await setup();
    await archive(froggHome, worktreePath);
    const d = deps(froggHome, worktreePath, true);
    d.archiveCleanup = { readTimeline: async () => [] };
    d.listActiveWorkspaces = async () => [];
    await archiveByScope(d, { scope: { kind: "workspace", workspaceId: "ws-1" }, requestId: "r2" });
    const bundle = await readArchiveBundle(froggHome, "ws-1");
    expect(bundle?.agents[0]?.timeline).toHaveLength(timeline.length);
  });
});

describe("archive purges sessions", () => {
  test("deletes session records only after the zip is written", async () => {
    const { froggHome, worktreePath } = await setup();
    const d = deps(froggHome, worktreePath, true);
    const purged: string[] = [];
    d.archiveCleanup = {
      readTimeline: async () => timeline,
      purgeSession: async (id) => {
        expect(existsSync(path.join(archiveBundleDir(froggHome, "ws-1"), "session.zip"))).toBe(
          true,
        );
        purged.push(id);
      },
    };
    let active = [{ workspaceId: "ws-1", cwd: worktreePath, kind: "worktree" as const }];
    d.listActiveWorkspaces = async () => active;
    d.archiveWorkspaceRecord = async () => {
      active = [];
    };
    await archiveByScope(d, { scope: { kind: "workspace", workspaceId: "ws-1" }, requestId: "r" });
    expect(purged).toEqual([record.id]);
  });
});

describe("unarchive restores sessions", () => {
  test("unarchives sessions archived with the workspace, not earlier ones", async () => {
    const at = "2026-12-10T12:00:00.000Z";
    const records = [
      { id: "with", archivedAt: "2026-12-10T12:00:00.500Z" },
      { id: "earlier", archivedAt: "2026-12-01T00:00:00.000Z" },
      { id: "live", archivedAt: null },
    ] as unknown as StoredAgentRecord[];
    const unarchive = vi.fn(async () => true);
    const restored = await unarchiveSessionsArchivedWithWorkspace(
      { listByWorkspace: async () => records, unarchive },
      "ws-1",
      at,
    );
    expect(restored).toEqual(["with"]);
    expect(unarchive).toHaveBeenCalledTimes(1);
  });

  test("no workspace archive time: restores nothing", async () => {
    const unarchive = vi.fn(async () => true);
    expect(
      await unarchiveSessionsArchivedWithWorkspace(
        { listByWorkspace: async () => [], unarchive },
        "ws-1",
        null,
      ),
    ).toEqual([]);
  });
});
