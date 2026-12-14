import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { LOCAL_CI_RUN_LIMIT, LocalCiRunStore } from "./local-run-store.js";
import { listCiRuns, localRunToCiRun, parseLocalRunId } from "./ci-service.js";

let home: string;
let clock: number;

function store(overrides: Partial<ConstructorParameters<typeof LocalCiRunStore>[0]> = {}) {
  return new LocalCiRunStore({
    froggHome: home,
    now: () => clock,
    hostname: "box",
    daemonPid: 100,
    isProcessAlive: () => true,
    ...overrides,
  });
}

beforeEach(() => {
  home = mkdtempSync(path.join(tmpdir(), "local-ci-"));
  clock = Date.parse("2026-10-02T10:00:00Z");
});
afterEach(() => rmSync(home, { recursive: true, force: true }));

describe("LocalCiRunStore", () => {
  it("persists a run, its log and its result across instances", () => {
    const first = store();
    const run = first.start({
      name: "build",
      command: "npm run build",
      cwd: "/repo",
      repoRoot: "/repo",
      branch: "main",
      source: "cli",
      pid: 42,
      host: "box",
    });
    first.appendLog(run.id, "compiling\n");
    first.appendLog(run.id, "done\n");
    clock += 5000;
    first.finish(run.id, { status: "failure", exitCode: 2 });

    const second = store();
    const [saved] = second.list({ repoRoot: "/repo" });
    expect(saved).toMatchObject({
      id: run.id,
      name: "build",
      branch: "main",
      status: "failure",
      exitCode: 2,
      startedAt: "2026-10-02T10:00:00.000Z",
      completedAt: "2026-10-02T10:00:05.000Z",
    });
    expect(readFileSync(saved!.logPath, "utf8")).toBe("compiling\ndone\n");
    expect(saved!.logPath.startsWith(path.join(home, "ci"))).toBe(true);
    expect(second.readLog(run.id, 5)).toEqual({ text: "done\n", truncated: true });
  });

  it("filters by project and lists newest first", () => {
    const s = store();
    const a = s.start({ name: "a", cwd: "/a", repoRoot: "/a", branch: null, source: "cli" });
    clock += 1000;
    const b = s.start({ name: "b", cwd: "/a", repoRoot: "/a", branch: null, source: "cli" });
    s.start({ name: "c", cwd: "/c", repoRoot: "/c", branch: null, source: "cli" });
    expect(s.list({ repoRoot: "/a" }).map((run) => run.id)).toEqual([b.id, a.id]);
  });

  it("closes runs whose process is gone on startup", () => {
    const s = store();
    const deadCli = s.start({
      name: "dead",
      cwd: "/r",
      repoRoot: "/r",
      branch: null,
      source: "cli",
      pid: 1,
      host: "box",
    });
    const liveCli = s.start({
      name: "live",
      cwd: "/r",
      repoRoot: "/r",
      branch: null,
      source: "cli",
      pid: 2,
      host: "box",
    });
    const remoteCli = s.start({
      name: "remote",
      cwd: "/r",
      repoRoot: "/r",
      branch: null,
      source: "cli",
      pid: 1,
      host: "elsewhere",
    });
    const script = s.start({
      name: "test",
      cwd: "/r",
      repoRoot: "/r",
      branch: null,
      source: "script",
    });

    // A new daemon process: pid 1 is dead, pid 2 still alive.
    const restarted = store({ daemonPid: 200, isProcessAlive: (pid) => pid === 2 });
    expect(restarted.reconcile()).toBe(2);
    const byId = new Map(restarted.list().map((run) => [run.id, run]));
    expect(byId.get(deadCli.id)?.status).toBe("cancelled");
    expect(byId.get(script.id)?.status).toBe("cancelled");
    expect(byId.get(liveCli.id)?.status).toBe("running");
    // Another machine's pid cannot be checked from here.
    expect(byId.get(remoteCli.id)?.status).toBe("running");
  });

  it("does not let a late result overwrite a closed run", () => {
    const s = store();
    const run = s.start({ name: "x", cwd: "/r", repoRoot: "/r", branch: null, source: "cli" });
    s.finish(run.id, { status: "success", exitCode: 0 });
    s.finish(run.id, { status: "failure", exitCode: 1 });
    expect(s.get(run.id)).toMatchObject({ status: "success", exitCode: 0 });
  });

  it("keeps the newest runs and deletes pruned logs", () => {
    const s = store();
    const first = s.start({ name: "0", cwd: "/r", repoRoot: "/r", branch: null, source: "cli" });
    s.finish(first.id, { status: "success", exitCode: 0 });
    for (let index = 0; index < LOCAL_CI_RUN_LIMIT; index += 1) {
      clock += 1;
      const run = s.start({
        name: String(index),
        cwd: "/r",
        repoRoot: "/r",
        branch: null,
        source: "cli",
      });
      s.finish(run.id, { status: "success", exitCode: 0 });
    }
    expect(s.list()).toHaveLength(LOCAL_CI_RUN_LIMIT);
    expect(s.get(first.id)).toBeNull();
    expect(() => readFileSync(first.logPath)).toThrow();
  });
});

describe("local CI provider", () => {
  it("maps a run to the CiRun shape with no url or progress", () => {
    const s = store();
    const run = s.start({
      name: "build",
      command: "make",
      cwd: "/r",
      repoRoot: "/r",
      branch: "feature",
      source: "script",
    });
    const ci = localRunToCiRun(s.get(run.id)!);
    expect(ci).toMatchObject({
      id: `local:run:${run.id}`,
      provider: "local",
      pipeline: "build",
      branch: "feature",
      trigger: "script",
      status: "running",
      progress: null,
      url: null,
      jobs: [{ id: `local:job:${run.id}`, name: "make", url: null, progress: null }],
    });
    expect(parseLocalRunId(ci.jobs[0]!.id)).toBe(run.id);
    expect(parseLocalRunId("githubActions:job:1")).toBeNull();
  });

  it("lists the project's local runs beside the other providers, and none when it has none", async () => {
    const s = store();
    s.start({ name: "build", cwd: "/main", repoRoot: "/main", branch: "b", source: "cli" });
    s.start({ name: "other", cwd: "/x", repoRoot: "/x", branch: "b", source: "cli" });
    const result = await listCiRuns({
      branch: "b",
      repoRoot: null,
      githubApi: null,
      localRuns: s,
      projectRoot: "/main",
    });
    expect(result.providers).toEqual(["local"]);
    expect(result.runs.map((run) => run.pipeline)).toEqual(["build"]);

    const empty = await listCiRuns({
      branch: "b",
      repoRoot: null,
      githubApi: null,
      localRuns: s,
      projectRoot: "/nothing",
    });
    expect(empty.providers).toEqual([]);
  });
});
