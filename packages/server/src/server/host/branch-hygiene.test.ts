import { execFileSync } from "node:child_process";
import { mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import pino from "pino";
import { afterEach, describe, expect, test } from "vitest";
import {
  BranchHygieneService,
  crossedThreshold,
  type BranchReportProgress,
} from "./branch-hygiene.js";

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

function tmp(): string {
  const d = realpathSync(mkdtempSync(join(tmpdir(), "branch-hygiene-")));
  dirs.push(d);
  return d;
}

const OLD = "2020-01-01T00:00:00Z";
function git(cwd: string, args: string[], date?: string) {
  return execFileSync("git", args, {
    cwd,
    encoding: "utf8",
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "t",
      GIT_AUTHOR_EMAIL: "t@t",
      GIT_COMMITTER_NAME: "t",
      GIT_COMMITTER_EMAIL: "t@t",
      ...(date ? { GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date } : {}),
    },
  });
}
function commit(cwd: string, msg: string, date?: string) {
  writeFileSync(join(cwd, `${msg.replace(/\W/g, "_")}.txt`), msg);
  git(cwd, ["add", "-A"]);
  git(cwd, ["commit", "-q", "-m", msg], date);
}

function setup() {
  const root = tmp();
  const origin = join(root, "origin.git");
  const repo = join(root, "repo");
  git(root, ["init", "-q", "--bare", "-b", "main", origin]);
  git(root, ["init", "-q", "-b", "main", repo]);
  commit(repo, "init");
  git(repo, ["remote", "add", "origin", origin]);
  // merged: branch whose tip is on main
  git(repo, ["branch", "merged-one"]);
  // stale: old unmerged branch
  git(repo, ["checkout", "-q", "-b", "old-work"]);
  commit(repo, "old", OLD);
  // gone: pushed then deleted upstream
  git(repo, ["checkout", "-q", "main"]);
  git(repo, ["checkout", "-q", "-b", "gone-one"]);
  commit(repo, "g");
  git(repo, ["checkout", "-q", "main"]);
  commit(repo, "main moves");
  git(repo, ["push", "-q", "origin", "main", "merged-one", "old-work", "gone-one"]);
  git(repo, ["branch", "-q", "-u", "origin/gone-one", "gone-one"]);
  git(repo, ["push", "-q", "origin", ":gone-one"]);
  git(repo, ["branch", "release/1"]);
  return { root, repo };
}

function service(froggHome: string, prs: Set<string> | null = new Set()) {
  return new BranchHygieneService({
    froggHome,
    worktrees: { list: async () => [], remove: async () => undefined },
    listRepoRoots: async () => [],
    logger: pino({ level: "silent" }),
    openPrBranches: async () => prs,
  });
}

describe("BranchHygieneService", () => {
  test("classifies local and remote branches", async () => {
    const { root, repo } = setup();
    const report = await service(root).report(repo);
    const cat = (id: string) => report.items.find((i) => i.id === id)?.category;
    expect(report.repoRoot).toBe(repo);
    expect(report.remote).toBe("origin");
    expect(cat("local:main")).toBe("protected");
    expect(cat("local:release/1")).toBe("protected");
    expect(cat("local:merged-one")).toBe("merged");
    expect(cat("local:old-work")).toBe("stale");
    expect(cat("local:gone-one")).toBe("gone");
    expect(cat("remote:origin/merged-one")).toBe("merged");
    expect(cat("remote:origin/old-work")).toBe("stale");
    expect(cat("remote:origin/gone-one")).toBeUndefined();
    expect(report.ghAvailable).toBe(true);
  });

  test("reports progress from fetch through the last item", async () => {
    const { root, repo } = setup();
    const steps: BranchReportProgress[] = [];
    const report = await service(root).report(repo, { onProgress: (p) => steps.push(p) });
    expect(steps[0]).toMatchObject({ phase: "fetching", completed: 0 });
    const last = steps[steps.length - 1];
    expect(last.total).not.toBeNull();
    expect(last.completed).toBe(last.total);
    expect(report.items.length).toBeGreaterThan(0);
  });

  test("open PR keeps a branch active; no gh data disables stale", async () => {
    const { root, repo } = setup();
    let report = await service(root, new Set(["old-work"])).report(repo);
    expect(report.items.find((i) => i.id === "remote:origin/old-work")?.category).toBe("active");
    report = await service(root, null).report(repo);
    expect(report.ghAvailable).toBe(false);
    expect(report.items.find((i) => i.id === "local:old-work")?.category).toBe("active");
  });

  test("deletes local branches; remote only with confirmation; refuses protected", async () => {
    const { root, repo } = setup();
    const svc = service(root);
    const results = await svc.delete(repo, [
      "local:merged-one",
      "local:main",
      "remote:origin/merged-one",
      "local:nope",
    ]);
    expect(results.map((r) => r.ok)).toEqual([true, false, false, false]);
    expect(results[2]!.error).toMatch(/confirmation/);
    expect(git(repo, ["branch", "--list", "merged-one"]).trim()).toBe("");
    const confirmed = await svc.delete(repo, ["remote:origin/merged-one"], { confirmRemote: true });
    expect(confirmed[0]).toEqual({ id: "remote:origin/merged-one", ok: true, error: null });
    expect(git(repo, ["ls-remote", "--heads", "origin", "merged-one"]).trim()).toBe("");
  });

  test("auto-clean removes local only and prompts on threshold crossing", async () => {
    const { root, repo } = setup();
    const svc = service(root);
    await svc.updateSettings(repo, { autoCleanLocal: true, threshold: 1 });
    const prompts: unknown[] = [];
    svc.onPrompt((p) => prompts.push(p));
    await svc.sweepRepo(repo);
    expect(git(repo, ["branch", "--list", "merged-one", "old-work", "gone-one"]).trim()).toBe("");
    expect(git(repo, ["ls-remote", "--heads", "origin", "merged-one"]).trim()).not.toBe("");
    expect(prompts).toHaveLength(1);
    await svc.sweepRepo(repo);
    expect(prompts).toHaveLength(1);
    expect((await service(root).getSettings(repo)).autoCleanLocal).toBe(true);
  });

  test("threshold crossing", () => {
    expect(crossedThreshold(0, 10, 10)).toBe(true);
    expect(crossedThreshold(10, 12, 10)).toBe(false);
    expect(crossedThreshold(3, 5, 10)).toBe(false);
  });
});
