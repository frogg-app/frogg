import { brand } from "@frogg/branding";
import { spawn, type ChildProcess } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { createCli } from "../../cli.js";
import { migrate, runMigrateCommand } from "./migrate.js";

const NOW = "2026-11-01T00:00:00.000Z";
const own = brand.channel === "beta" ? "beta" : "stable";
const other = own === "beta" ? "stable" : "beta";

let userHome: string;
let sourceHome: string;
let destinationHome: string;
let checkout: string;
const children: ChildProcess[] = [];

function writeJson(file: string, value: unknown): void {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, JSON.stringify(value));
}

function run(args: Parameters<typeof migrate>[0]) {
  let out = "";
  const code = migrate({ json: true, ...args }, { write: (text) => (out += text) });
  const events = out
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as { type: string; [key: string]: unknown });
  return { code, events };
}

beforeEach(() => {
  userHome = mkdtempSync(path.join(os.tmpdir(), "cli-migrate-"));
  vi.spyOn(os, "homedir").mockReturnValue(userHome);
  vi.stubEnv(`${brand.envPrefix}_HOME`, undefined);
  sourceHome = path.join(userHome, brand.channels[other].homeDir);
  destinationHome = path.join(userHome, brand.channels[own].homeDir);
  checkout = path.join(userHome, "repo");
  mkdirSync(checkout, { recursive: true });
  writeJson(path.join(sourceHome, "projects", "projects.json"), [
    {
      projectId: "prj_1",
      rootPath: checkout,
      kind: "non_git",
      displayName: "repo",
      projectKey: null,
      createdAt: NOW,
      updatedAt: NOW,
      archivedAt: null,
    },
  ]);
  writeJson(path.join(sourceHome, "projects", "workspaces.json"), [
    {
      workspaceId: "wks_1",
      projectId: "prj_1",
      cwd: checkout,
      kind: "local_checkout",
      displayName: "repo",
      worktreeRoot: checkout,
      isFroggOwnedWorktree: false,
      mainRepoRoot: null,
      createdAt: NOW,
      updatedAt: NOW,
      archivedAt: null,
    },
  ]);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  for (const child of children.splice(0)) child.kill("SIGKILL");
  rmSync(userHome, { recursive: true, force: true });
});

describe("migrate", () => {
  test("prints the plan as one JSON line and moves nothing without --yes", () => {
    const { code, events } = run({ from: other, project: ["repo"] });
    expect(code).toBe(0);
    expect(events).toHaveLength(1);
    expect(events[0]).toMatchObject({
      type: "plan",
      plan: { format: 1, ready: true, selected: { unitIds: ["workspace:wks_1"] } },
    });
    expect(
      JSON.parse(readFileSync(path.join(sourceHome, "projects", "workspaces.json"), "utf8")),
    ).toHaveLength(1);
  });

  test("streams plan, progress and result with --yes", () => {
    const { code, events } = run({ from: other, all: true, yes: true });
    expect(code).toBe(0);
    expect(events[0].type).toBe("plan");
    expect(events.filter((event) => event.type === "progress").length).toBeGreaterThan(0);
    expect(events.at(-1)).toMatchObject({ type: "result", result: { status: "migrated" } });
    const moved = JSON.parse(
      readFileSync(path.join(destinationHome, "projects", "workspaces.json"), "utf8"),
    );
    expect(moved.map((ws: { workspaceId: string }) => ws.workspaceId)).toEqual(["wks_1"]);
  });

  test("says which provider sign-ins the plan brings", () => {
    const configDir = path.join(userHome, ".claude-work");
    mkdirSync(configDir);
    writeJson(path.join(sourceHome, "config.json"), {
      providerAccounts: {
        claude: {
          accounts: [
            {
              id: "acc_work",
              provider: "claude",
              name: "work",
              configDir,
              linkedFolders: [],
              createdAt: NOW,
            },
          ],
        },
      },
    });
    writeJson(path.join(sourceHome, "agents", "repo", "a1.json"), {
      id: "a1",
      provider: "claude",
      cwd: checkout,
      workspaceId: "wks_1",
      createdAt: NOW,
      updatedAt: NOW,
      title: "a1",
      labels: {},
      lastStatus: "closed",
      config: { model: "default", providerAccountId: "acc_work" },
      persistence: null,
    });
    let out = "";
    expect(migrate({ from: other, all: true }, { write: (text) => (out += text) })).toBe(0);
    expect(out).toContain(`Brings 1 provider sign-in to ${brand.channels[own].name}:`);
    expect(out).toContain(`  claude "work" (${configDir})`);
    expect(out).toContain("Ready.");
  });

  test("refuses while a daemon runs from either home", () => {
    const child = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], {
      stdio: "ignore",
    });
    children.push(child);
    writeJson(path.join(sourceHome, "frogg.pid"), { pid: child.pid });
    const { code, events } = run({ from: other, all: true, yes: true });
    expect(code).toBe(1);
    expect(events.at(-1)).toMatchObject({ type: "error", error: { code: "DAEMON_RUNNING" } });
  });

  test("refuses the wrong direction", () => {
    const { code, events } = run({ from: own, all: true });
    expect(code).toBe(1);
    expect(events[0]).toMatchObject({ type: "error", error: { code: "INVALID_SOURCE" } });
  });

  test("--recover with nothing interrupted says so", () => {
    const { code, events } = run({ recover: true });
    expect(code).toBe(0);
    expect(events[0]).toMatchObject({ type: "result", result: { status: "nothing-to-recover" } });
  });
});

describe("orphans", () => {
  /** A workspace whose project record is gone from the source, and a project to attach it to. */
  function seedOrphan(): void {
    const lost = path.join(userHome, "lost");
    mkdirSync(lost, { recursive: true });
    const file = path.join(sourceHome, "projects", "workspaces.json");
    const workspaces = JSON.parse(readFileSync(file, "utf8")) as Record<string, unknown>[];
    workspaces.push({
      ...workspaces[0],
      workspaceId: "wks_lost",
      projectId: "prj_gone",
      cwd: lost,
      worktreeRoot: lost,
      displayName: "lost",
    });
    writeJson(file, workspaces);
  }

  const workspaceIds = (home: string) =>
    (
      JSON.parse(readFileSync(path.join(home, "projects", "workspaces.json"), "utf8")) as {
        workspaceId: string;
        projectId: string;
      }[]
    ).map((ws) => `${ws.workspaceId}:${ws.projectId}`);

  test("--all --yes leaves an unmatched orphan behind, says how to attach it, and runs", () => {
    seedOrphan();
    let out = "";
    expect(migrate({ from: other, all: true, yes: true }, { write: (t) => (out += t) })).toBe(0);
    expect(out).toContain("left behind:");
    expect(out).toContain("--attach wks_lost=<project>");
    expect(out).not.toContain("Run again with --yes");
    expect(workspaceIds(destinationHome)).toEqual(["wks_1:prj_1"]);
    expect(workspaceIds(sourceHome)).toEqual(["wks_lost:prj_gone"]);
  });

  test("--attach moves the orphan into the named project; every --json line parses", () => {
    seedOrphan();
    const { code, events } = run({ from: other, all: true, yes: true, attach: ["wks_lost=repo"] });
    expect(code).toBe(0);
    expect(events.at(-1)).toMatchObject({ type: "result", result: { status: "migrated" } });
    expect(workspaceIds(destinationHome).sort()).toEqual(["wks_1:prj_1", "wks_lost:prj_1"]);
  });

  test("--leave-behind keeps the orphan in the source", () => {
    seedOrphan();
    const { code, events } = run({
      from: other,
      all: true,
      yes: true,
      attach: [],
      leaveBehind: ["wks_lost"],
    });
    expect(code).toBe(0);
    expect(events.at(-1)).toMatchObject({ type: "result" });
    expect(workspaceIds(sourceHome)).toEqual(["wks_lost:prj_gone"]);
  });

  test("a malformed --attach is an error, not a plan", () => {
    const { code, events } = run({ from: other, all: true, attach: ["wks_lost"] });
    expect(code).toBe(1);
    expect(events).toEqual([
      { type: "error", error: expect.objectContaining({ code: "INVALID_SELECTION" }) },
    ]);
  });

  test("the real CLI accepts --attach and --leave-behind", async () => {
    const cli = createCli().exitOverride();
    const migrateCommand = cli.commands.find((command) => command.name() === "migrate");
    if (!migrateCommand) throw new Error("Missing migrate command");
    const runSpy = vi.fn(() => 0);
    migrateCommand.action((options: Parameters<typeof runMigrateCommand>[0]) =>
      runMigrateCommand(options, migrateCommand, runSpy),
    );
    await cli.parseAsync(
      ["migrate", "--from", other, "--attach", "a=b", "--attach", "c=d", "--leave-behind", "e"],
      { from: "user" },
    );
    expect(runSpy).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ attach: ["a=b", "c=d"], leaveBehind: ["e"] }),
      expect.anything(),
    );
  });
});

describe("runMigrateCommand through the real CLI", () => {
  // The root program owns --json and --format too, so the flag must reach the migrate
  // run however it is spelled (it used to land only in the globals).
  test.each([
    { spelled: "after the command", argv: ["migrate", "--from", other, "--json"] },
    { spelled: "before the command", argv: ["--json", "migrate", "--from", other] },
    { spelled: "as --format json", argv: ["migrate", "--from", other, "--format", "json"] },
  ])("--json $spelled reaches the run", async ({ argv }) => {
    const cli = createCli().exitOverride();
    const migrateCommand = cli.commands.find((command) => command.name() === "migrate");
    expect(migrateCommand).toBeDefined();
    if (!migrateCommand) throw new Error("Missing migrate command");
    const runSpy = vi.fn(() => 0);
    migrateCommand.action((options: Parameters<typeof runMigrateCommand>[0]) =>
      runMigrateCommand(options, migrateCommand, runSpy),
    );
    await cli.parseAsync(argv, { from: "user" });
    expect(runSpy).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ from: other, json: true }),
      expect.anything(),
    );
  });

  test("without --json the run stays textual", async () => {
    const cli = createCli().exitOverride();
    const migrateCommand = cli.commands.find((command) => command.name() === "migrate");
    if (!migrateCommand) throw new Error("Missing migrate command");
    const runSpy = vi.fn(() => 0);
    migrateCommand.action((options: Parameters<typeof runMigrateCommand>[0]) =>
      runMigrateCommand(options, migrateCommand, runSpy),
    );
    await cli.parseAsync(["migrate", "--from", other], { from: "user" });
    expect(runSpy).toHaveBeenCalledExactlyOnceWith(
      expect.objectContaining({ from: other, json: false }),
      expect.anything(),
    );
  });
});
