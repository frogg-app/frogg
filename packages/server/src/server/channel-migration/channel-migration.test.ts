import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { projectDirNameFromCwd } from "../agent/agent-storage.js";
import { claudeProjectDirSync } from "../agent/providers/claude/project-dir.js";
import {
  MIGRATION_PENDING_FILENAME,
  openSessionStore,
  SessionStoreError,
} from "../session-store.js";
import { executeMigration, recoverMigration, type MigrationStep } from "./execute.js";
import type { MigrationHomes } from "./homes.js";
import {
  checkVersions,
  prepareMigration,
  type MigrationSelection,
  type MigrationSide,
} from "./plan.js";
import { digestTree, git } from "./paths.js";
import pino from "pino";
import { UploadReferenceStore } from "../file-upload/upload-references.js";
import { readHomeSnapshot } from "./snapshot.js";
import { projectConversationsPath } from "../project-import/conversations.js";

const NOW = "2026-11-01T00:00:00.000Z";

let root: string;
let source: string;
let destination: string;
let repo: string;
let claudeDir: string;
let homes: MigrationHomes;

function writeJson(file: string, value: unknown): void {
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function readJson<T>(file: string): T {
  return JSON.parse(readFileSync(file, "utf8")) as T;
}

function project(id: string, rootPath: string, extra: Record<string, unknown> = {}) {
  return {
    projectId: id,
    rootPath,
    kind: "git",
    displayName: path.basename(rootPath),
    projectKey: "remote:git.example.com/team/repo",
    customName: null,
    customIconRevision: null,
    createdAt: NOW,
    updatedAt: NOW,
    archivedAt: null,
    ...extra,
  };
}

function workspace(
  id: string,
  projectId: string,
  cwd: string,
  extra: Record<string, unknown> = {},
) {
  return {
    workspaceId: id,
    projectId,
    cwd,
    kind: "worktree",
    displayName: id,
    title: `title ${id}`,
    branch: null,
    worktreeRoot: cwd,
    baseBranch: null,
    isFroggOwnedWorktree: true,
    mainRepoRoot: repo,
    createdAt: NOW,
    updatedAt: NOW,
    archivedAt: null,
    autoArchivedChangeRequestUrl: null,
    pinnedAt: null,
    ...extra,
  };
}

function agent(
  id: string,
  provider: string,
  cwd: string,
  workspaceId: string,
  extra: Record<string, unknown> = {},
) {
  return {
    id,
    provider,
    cwd,
    workspaceId,
    createdAt: NOW,
    updatedAt: NOW,
    title: `agent ${id}`,
    labels: {},
    lastStatus: "closed",
    config: { model: "default" },
    persistence: { provider, sessionId: `sid-${id}`, metadata: { cwd } },
    ...extra,
  };
}

function writeAgent(home: string, record: { id: string; cwd: string }): void {
  writeJson(
    path.join(home, "agents", projectDirNameFromCwd(record.cwd), `${record.id}.json`),
    record,
  );
}

function writeTranscript(cwd: string, sessionId: string, text: string): string {
  const file = path.join(claudeProjectDirSync(cwd, { configDir: claudeDir }), `${sessionId}.jsonl`);
  writeJson(file, { text });
  return file;
}

/** Claude's auto-memory for a directory, as Claude keys it. */
function memoryDir(cwd: string, configDir = claudeDir): string {
  return path.join(claudeProjectDirSync(cwd, { configDir }), "memory");
}

function writeMemory(cwd: string, text: string, configDir = claudeDir): string {
  const dir = memoryDir(cwd, configDir);
  mkdirSync(path.join(dir, "topics"), { recursive: true });
  writeFileSync(path.join(dir, "MEMORY.md"), `- ${text}\n`);
  writeFileSync(path.join(dir, "topics", "detail.md"), `${text} in detail\n`);
  return dir;
}

function sh(cwd: string, ...args: string[]): void {
  execFileSync("git", ["-C", cwd, ...args], { stdio: "ignore" });
}

const TRACKING_SINCE = "2026-11-01T00:00:00.000Z";

function writeReferences(
  home: string,
  uploads: Record<string, string[]>,
  devices: Record<string, unknown> = {},
): void {
  writeJson(path.join(home, "upload-references.json"), {
    version: 3,
    trackingSince: TRACKING_SINCE,
    uploads,
    devices,
  });
}

const uploadPath = (id: string, file: string) => path.join(source, "uploads", id, file);
const worktreeDir = () => path.join(source, "worktrees", "h1", "feat");
const chatDir = () => path.join(source, "chats", "c1");
const CONVERSATION_A = `${"a".repeat(64)}.json`;
const CONVERSATION_B = `${"b".repeat(64)}.json`;

/**
 * Source (beta) home: one worktree shared by two workspaces (claude + codex agents), a local
 * checkout workspace, and a chat. Destination (stable) home: the same project under another id.
 */
function seed(): void {
  sh(root, "init", "-q", "-b", "main", repo);
  writeFileSync(path.join(repo, "a.txt"), "a\n");
  sh(repo, "add", ".");
  sh(repo, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "init");
  mkdirSync(path.dirname(worktreeDir()), { recursive: true });
  sh(repo, "worktree", "add", "-q", "-b", "feat", worktreeDir());
  writeFileSync(path.join(worktreeDir(), "a.txt"), "changed\n");
  writeFileSync(path.join(worktreeDir(), "new.txt"), "untracked\n");
  mkdirSync(chatDir(), { recursive: true });
  writeFileSync(path.join(chatDir(), "notes.md"), "chat notes\n");

  writeJson(path.join(source, "projects", "projects.json"), [
    project("prj_src", repo),
    project("prj_chats", path.join(source, "chats"), {
      kind: "non_git",
      displayName: "Chats",
      projectKey: null,
    }),
  ]);
  writeJson(path.join(source, "projects", "workspaces.json"), [
    workspace("wks_a", "prj_src", worktreeDir(), { labels: ["Urgent"] }),
    workspace("wks_b", "prj_src", worktreeDir()),
    workspace("wks_checkout", "prj_src", repo, {
      kind: "local_checkout",
      isFroggOwnedWorktree: false,
      worktreeRoot: repo,
      mainRepoRoot: null,
    }),
    workspace("wks_chat", "prj_chats", chatDir(), {
      kind: "directory",
      isFroggOwnedWorktree: false,
      worktreeRoot: null,
      mainRepoRoot: null,
    }),
  ]);
  writeJson(path.join(source, "projects", "workspace-labels.json"), [
    { name: "Urgent", color: "red" },
  ]);
  writeAgent(source, agent("a1", "claude", worktreeDir(), "wks_a"));
  writeAgent(source, agent("a2", "codex", worktreeDir(), "wks_b"));
  writeAgent(source, agent("a3", "claude", repo, "wks_checkout"));
  writeAgent(source, agent("a4", "claude", chatDir(), "wks_chat"));
  for (const [id, file] of [
    ["up_a", "a.png"],
    ["up_b", "b.txt"],
    ["up_c", "c.txt"],
    ["up_d", "d.txt"],
  ]) {
    mkdirSync(path.join(source, "uploads", id), { recursive: true });
    writeFileSync(path.join(source, "uploads", id, file), `bytes of ${id}`);
  }
  writeTranscript(
    worktreeDir(),
    "sid-a1",
    `worktree conversation\nPath: ${uploadPath("up_a", "a.png")}`,
  );
  writeTranscript(repo, "sid-a3", `checkout conversation\nPath: ${uploadPath("up_b", "b.txt")}`);
  writeTranscript(chatDir(), "sid-a4", `chat conversation\nPath: ${uploadPath("up_b", "b.txt")}`);
  // up_a: only a1 sent it. up_b: a3 and the chat's a4. up_c: the Codex agent a2. up_d: it
  // predates tracking. Written in the daemon store's own format (v3).
  writeReferences(source, {
    up_a: ["a1"],
    up_b: ["a3", "a4"],
    up_c: ["a2"],
    up_d: ["pre-tracking"],
  });
  // The chat's memory is keyed by its own folder; the worktree's by the main repository.
  writeMemory(chatDir(), "chat memory");
  writeMemory(repo, "repo memory");
  // Conversations imported into the project that merges into prj_dst, keyed by its id.
  const imported = projectConversationsPath(source, "prj_src");
  mkdirSync(imported, { recursive: true });
  writeFileSync(path.join(imported, CONVERSATION_A), '{"title":"a"}');
  writeFileSync(path.join(imported, CONVERSATION_B), '{"title":"b"}');

  writeJson(path.join(destination, "projects", "projects.json"), [
    project("prj_dst", repo, { customName: "Destination name" }),
  ]);
  writeJson(path.join(destination, "projects", "workspaces.json"), []);
}

function prepare(selection: MigrationSelection, extra: { acceptOlder?: boolean } = {}) {
  return prepareMigration({
    homes,
    source: readHomeSnapshot(source),
    destination: readHomeSnapshot(destination),
    selection,
    daemonVersion: "1.7.0-acme.1",
    claudeConfigDir: claudeDir,
    ...extra,
  });
}

function stateDigest(): string {
  return [source, destination, claudeDir, path.join(repo, ".git", "worktrees")]
    .map((dir) => (existsSync(dir) ? digestTree(dir) : "absent"))
    .join(":");
}

beforeEach(() => {
  root = mkdtempSync(path.join(os.tmpdir(), "channel-migration-"));
  source = path.join(root, ".app-beta");
  destination = path.join(root, ".app");
  repo = path.join(root, "repo");
  claudeDir = path.join(root, ".claude");
  mkdirSync(source, { recursive: true });
  mkdirSync(destination, { recursive: true });
  homes = {
    source: { channel: "beta", name: "App Beta", cliName: "app-beta", home: source },
    destination: { channel: "stable", name: "App", cliName: "app", home: destination },
  };
  seed();
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

describe("planning", () => {
  it("moves a worktree with every workspace on it, and a checkout workspace on its own", () => {
    const { plan } = prepare({});
    const ids = plan.units.map((unit) => unit.id);
    expect(ids).toEqual(["chat:c1", "workspace:wks_checkout", "worktree:h1/feat"]);
    const worktree = plan.units.find((unit) => unit.id === "worktree:h1/feat");
    expect(worktree?.workspaces.map((ws) => ws.workspaceId)).toEqual(["wks_a", "wks_b"]);
    expect(worktree?.agents.map((a) => [a.agentId, a.transcript])).toEqual([
      ["a1", "copy"],
      ["a2", "not-needed"],
    ]);
    expect(worktree?.directories[0]?.to).toBe(path.join(destination, "worktrees", "h1", "feat"));
    expect(plan.ready).toBe(false);
  });

  it("names both homes' daemon server ids, or null for a home whose daemon never ran", () => {
    writeFileSync(path.join(source, "server-id"), "srv_source00001\n");
    const { plan } = prepare({});
    expect(plan.source.serverId).toBe("srv_source00001");
    expect(plan.destination.serverId).toBeNull();
  });

  it("selects by project and merges into the destination's project with the same remote", () => {
    const { plan } = prepare({ projects: ["repo"] });
    expect(plan.selected.unitIds).toEqual(["workspace:wks_checkout", "worktree:h1/feat"]);
    expect(plan.selected.projects).toEqual([
      expect.objectContaining({
        sourceProjectId: "prj_src",
        action: "merge",
        destinationProjectId: "prj_dst",
        retireSource: true,
      }),
    ]);
    expect(plan.selected.labelsAdded).toEqual(["Urgent"]);
    expect(plan.ready).toBe(true);
  });

  it("refuses a moving unit that holds an OpenCode session, but not a checkout that holds one", () => {
    writeAgent(source, agent("oc1", "opencode", worktreeDir(), "wks_a"));
    writeAgent(source, agent("oc2", "opencode", repo, "wks_checkout"));
    const { plan } = prepare({ all: true });
    expect(plan.units.find((u) => u.id === "worktree:h1/feat")?.blockers.join()).toMatch(
      /OpenCode/,
    );
    expect(plan.units.find((u) => u.id === "workspace:wks_checkout")?.blockers).toEqual([]);
    expect(plan.ready).toBe(false);
  });

  it("accepts the provider's default account, stored on neither side or renamed in one", () => {
    writeAgent(
      source,
      agent("dflt", "claude", repo, "wks_checkout", {
        config: { providerAccountId: "default:claude" },
      }),
    );
    expect(prepare({ all: true }).plan.selected.blockers).toEqual([]);
    writeJson(path.join(source, "config.json"), {
      providerAccounts: {
        claude: {
          accounts: [
            { id: "default:claude", provider: "claude", configDir: claudeDir, name: "Mine" },
          ],
        },
      },
    });
    expect(prepare({ all: true }).plan.selected.blockers).toEqual([]);
  });

  it("still refuses another provider's default id", () => {
    writeAgent(
      source,
      agent("odd", "claude", repo, "wks_checkout", {
        config: { providerAccountId: "default:codex" },
      }),
    );
    expect(prepare({ all: true }).plan.selected.blockers.join()).toMatch(/account "default:codex"/);
  });

  it("stops on a record with fields this build does not know", () => {
    writeAgent(source, { ...agent("new", "claude", repo, "wks_checkout"), futureField: 1 });
    const { plan } = prepare({ all: true });
    expect(plan.problems.join()).toMatch(/futureField/);
    expect(plan.ready).toBe(false);
  });
});

describe("orphaned workspaces", () => {
  /** The project was removed and the same folder added again: a new project, and an orphan. */
  function seedRemovedThenReadded(): void {
    const workspaces = readJson<Record<string, unknown>[]>(
      path.join(source, "projects", "workspaces.json"),
    );
    workspaces.push(
      workspace("wks_orphan", "prj_removed", repo, {
        kind: "local_checkout",
        isFroggOwnedWorktree: false,
        worktreeRoot: repo,
        mainRepoRoot: null,
        title: "Echo hello message",
        archivedAt: NOW,
      }),
    );
    writeJson(path.join(source, "projects", "workspaces.json"), workspaces);
  }

  it("re-parents an orphan to the destination project with the same root, and moves it", () => {
    seedRemovedThenReadded();
    const prepared = prepare({ all: true });
    const unit = prepared.plan.units.find((u) => u.id === "workspace:wks_orphan");
    expect(unit?.workspaces[0]?.reparentedTo).toBe("prj_dst");
    expect(unit?.leftBehind).toBeNull();
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    const moved = readJson<{ workspaceId: string; projectId: string }[]>(
      path.join(destination, "projects", "workspaces.json"),
    ).find((ws) => ws.workspaceId === "wks_orphan");
    expect(moved?.projectId).toBe("prj_dst");
    expect(readHomeSnapshot(source).workspaces).toEqual([]);
  });

  it("matches by remote when no root does", () => {
    seedRemovedThenReadded();
    sh(repo, "remote", "add", "origin", "https://git.example.com/team/repo.git");
    writeJson(path.join(destination, "projects", "projects.json"), [
      project("prj_elsewhere", path.join(root, "clone-elsewhere")),
    ]);
    const unit = prepare({ all: true }).plan.units.find((u) => u.id === "workspace:wks_orphan");
    expect(unit?.workspaces[0]?.reparentedTo).toBe("prj_elsewhere");
  });

  it("leaves an orphan nothing matches in the source, with a warning, and the rest still runs", () => {
    seedRemovedThenReadded();
    writeJson(path.join(destination, "projects", "projects.json"), []);
    // The re-added project stays in the source, so nothing in the destination matches.
    const prepared = prepare({ units: ["workspace:wks_orphan", "chat:c1"] });
    expect(prepared.plan.units.find((u) => u.id === "workspace:wks_orphan")?.leftBehind).toMatch(
      /stays in App Beta/,
    );
    expect(prepared.plan.selected.unitIds).not.toContain("workspace:wks_orphan");
    expect(prepared.plan.selected.warnings.join()).toMatch(/Echo hello message/);
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    expect(readHomeSnapshot(source).workspaces.map((ws) => ws.record.workspaceId)).toContain(
      "wks_orphan",
    );
    expect(
      readHomeSnapshot(destination).workspaces.some((ws) => ws.record.workspaceId === "wks_orphan"),
    ).toBe(false);
  });

  it("re-parents an orphan to a project the same run creates", () => {
    seedRemovedThenReadded();
    writeJson(path.join(destination, "projects", "projects.json"), []);
    const prepared = prepare({ all: true });
    const unit = prepared.plan.units.find((u) => u.id === "workspace:wks_orphan");
    expect(unit?.workspaces[0]?.reparentedTo).toBe("prj_src");
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    const destination_ = readHomeSnapshot(destination);
    expect(destination_.projects.map((p) => p.record.projectId)).toContain("prj_src");
    expect(
      destination_.workspaces.find((ws) => ws.record.workspaceId === "wks_orphan")?.record
        .projectId,
    ).toBe("prj_src");
    expect(readHomeSnapshot(source).workspaces).toEqual([]);
  });

  /**
   * a worktree of a repository no project in either channel knows. Its workspace's
   * project record is gone from the source.
   */
  function seedOrphanWorktree(): string {
    const other = path.join(root, "other-repo");
    sh(root, "init", "-q", "-b", "main", other);
    writeFileSync(path.join(other, "o.txt"), "o\n");
    sh(other, "add", ".");
    sh(other, "-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "init");
    const dir = path.join(source, "worktrees", "h2", "lost");
    mkdirSync(path.dirname(dir), { recursive: true });
    sh(other, "worktree", "add", "-q", "-b", "lost", dir);
    const workspaces = readJson<Record<string, unknown>[]>(
      path.join(source, "projects", "workspaces.json"),
    );
    workspaces.push(
      workspace("wks_lost", "prj_gone", dir, { mainRepoRoot: other, title: "Lost work" }),
    );
    writeJson(path.join(source, "projects", "workspaces.json"), workspaces);
    return dir;
  }

  it("leaves an orphaned worktree whose project exists nowhere behind, and --all still runs (#58)", () => {
    const dir = seedOrphanWorktree();
    const prepared = prepare({ all: true });
    const unit = prepared.plan.units.find((u) => u.id === "worktree:h2/lost");
    expect(unit?.blockers).toEqual([]);
    expect(unit?.leftBehind).toMatch(/Lost work.*stays in App Beta/);
    expect(prepared.plan.selected.unitIds).not.toContain("worktree:h2/lost");
    expect(prepared.plan.selected.warnings.join()).toMatch(/--attach wks_lost=/);
    expect(prepared.plan.selected.blockers).toEqual([]);
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(path.join(dir, "o.txt"))).toBe(true);
    expect(readHomeSnapshot(source).workspaces.map((ws) => ws.record.workspaceId)).toEqual([
      "wks_lost",
    ]);
    expect(
      readHomeSnapshot(destination).workspaces.map((ws) => ws.record.workspaceId),
    ).not.toContain("wks_lost");
  });

  it("attaches an orphaned worktree to the project the user names, and moves it (#58)", () => {
    const dir = seedOrphanWorktree();
    const prepared = prepare({ all: true, attach: { wks_lost: "Destination name" } });
    const unit = prepared.plan.units.find((u) => u.id === "worktree:h2/lost");
    expect(unit?.leftBehind).toBeNull();
    expect(unit?.workspaces[0]?.reparentedTo).toBe("prj_dst");
    expect(prepared.plan.selected.unitIds).toContain("worktree:h2/lost");
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    const moved = readHomeSnapshot(destination).workspaces.find(
      (ws) => ws.record.workspaceId === "wks_lost",
    );
    expect(moved?.record.projectId).toBe("prj_dst");
    expect(existsSync(dir)).toBe(false);
    expect(existsSync(moved?.record.cwd as string)).toBe(true);
    expect(readHomeSnapshot(source).workspaces).toEqual([]);
  });

  it("attaches to a project the same run creates", () => {
    seedOrphanWorktree();
    writeJson(path.join(destination, "projects", "projects.json"), []);
    const prepared = prepare({ all: true, attach: { wks_lost: "prj_src" } });
    const unit = prepared.plan.units.find((u) => u.id === "worktree:h2/lost");
    expect(unit?.workspaces[0]?.reparentedTo).toBe("prj_src");
    expect(prepared.plan.ready).toBe(true);
  });

  it("refuses an attach to a project that does not exist, or of a workspace that is no orphan", () => {
    seedOrphanWorktree();
    expect(prepare({ all: true, attach: { wks_lost: "nope" } }).plan.selected.blockers).toEqual([
      expect.stringMatching(/No App project matches "nope"/),
    ]);
    expect(
      prepare({ all: true, attach: { wks_a: "prj_dst" } }).plan.selected.blockers.join(),
    ).toMatch(/wks_a still has its project/);
    expect(
      prepare({ all: true, leaveBehind: ["wks_missing"] }).plan.selected.blockers.join(),
    ).toMatch(/No workspace wks_missing/);
  });

  it("leaves a matched orphan behind when asked", () => {
    seedRemovedThenReadded();
    const prepared = prepare({ all: true, leaveBehind: ["wks_orphan"] });
    const unit = prepared.plan.units.find((u) => u.id === "workspace:wks_orphan");
    expect(unit?.workspaces[0]?.reparentedTo).toBeNull();
    expect(unit?.leftBehind).toMatch(/left behind as asked/);
    expect(prepared.plan.selected.unitIds).not.toContain("workspace:wks_orphan");
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    expect(readHomeSnapshot(source).workspaces.map((ws) => ws.record.workspaceId)).toEqual([
      "wks_orphan",
    ]);
  });

  it("leaves a worktree shared with an unmatched orphan behind whole, and keeps its project", () => {
    const workspaces = readJson<Record<string, unknown>[]>(
      path.join(source, "projects", "workspaces.json"),
    );
    workspaces.push(
      workspace("wks_orphan_wt", "prj_removed", worktreeDir(), { mainRepoRoot: null }),
    );
    writeJson(path.join(source, "projects", "workspaces.json"), workspaces);
    writeJson(path.join(destination, "projects", "projects.json"), []);
    const prepared = prepare({ all: true });
    const unit = prepared.plan.units.find((u) => u.id === "worktree:h1/feat");
    expect(unit?.blockers).toEqual([]);
    expect(unit?.leftBehind).toMatch(/the whole worktree stays/);
    expect(prepared.plan.selected.unitIds).not.toContain("worktree:h1/feat");
    // wks_a and wks_b stay with their project, so the source project must not retire.
    expect(
      prepared.plan.selected.projects.find((p) => p.sourceProjectId === "prj_src")?.retireSource,
    ).toBe(false);
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });
    const left = readHomeSnapshot(source);
    expect(left.projects.map((p) => p.record.projectId)).toContain("prj_src");
    expect(left.workspaces.map((ws) => ws.record.workspaceId).sort()).toEqual([
      "wks_a",
      "wks_b",
      "wks_orphan_wt",
    ]);
    expect(existsSync(path.join(worktreeDir(), "new.txt"))).toBe(true);
  });
});

describe("uploads", () => {
  const transcriptOf = (cwd: string, sessionId: string) =>
    readFileSync(
      path.join(claudeProjectDirSync(cwd, { configDir: claudeDir }), `${sessionId}.jsonl`),
      "utf8",
    );

  it("moves an upload every sender takes along, copies a shared one, and leaves the rest", () => {
    const prepared = prepare({ units: ["worktree:h1/feat", "workspace:wks_checkout"] });
    const actions = Object.fromEntries(
      prepared.plan.uploads.uploads.map((upload) => [upload.uploadId, upload.action]),
    );
    expect(actions).toEqual({ up_a: "move", up_b: "copy", up_c: "keep" });
    expect(prepared.plan.uploads.unowned).toEqual({ count: 1, bytes: "bytes of up_d".length });
    expect(prepared.plan.uploads.totals.move).toEqual({ count: 1, bytes: "bytes of up_a".length });
    expect(prepared.plan.ready).toBe(true);

    executeMigration(prepared, { cliName: "app" });
    const moved = path.join(destination, "worktrees", "h1", "feat");
    expect(existsSync(path.join(destination, "uploads", "up_a", "a.png"))).toBe(true);
    expect(existsSync(path.join(source, "uploads", "up_a"))).toBe(false);
    expect(existsSync(path.join(destination, "uploads", "up_b", "b.txt"))).toBe(true);
    expect(existsSync(path.join(source, "uploads", "up_b", "b.txt"))).toBe(true);
    expect(existsSync(path.join(destination, "uploads", "up_c"))).toBe(false);
    expect(existsSync(path.join(source, "uploads", "up_d"))).toBe(true);

    // The moved conversation's copy and the checkout's transcript (rewritten in place) name
    // the destination's files; the chat that stays still names the source's.
    expect(transcriptOf(moved, "sid-a1")).toContain(
      path.join(destination, "uploads", "up_a", "a.png"),
    );
    expect(transcriptOf(repo, "sid-a3")).toContain(
      path.join(destination, "uploads", "up_b", "b.txt"),
    );
    expect(transcriptOf(repo, "sid-a3")).not.toContain(path.join(source, "uploads"));
    expect(transcriptOf(chatDir(), "sid-a4")).toContain(uploadPath("up_b", "b.txt"));

    expect(readJson(path.join(destination, "upload-references.json"))).toEqual({
      version: 3,
      trackingSince: expect.any(String),
      uploads: { up_a: ["a1"], up_b: ["a3"] },
      devices: {},
    });
    expect(readJson(path.join(source, "upload-references.json"))).toEqual({
      version: 3,
      trackingSince: TRACKING_SINCE,
      uploads: { up_b: ["a4"], up_c: ["a2"], up_d: ["pre-tracking"] },
      devices: {},
    });
  });

  it("writes references the daemon's own store loads and acts on, in both homes", async () => {
    executeMigration(prepare({ units: ["worktree:h1/feat", "workspace:wks_checkout"] }), {
      cliName: "app",
    });
    const logger = pino({ level: "silent" });
    const destinationStore = new UploadReferenceStore({ froggHome: destination, logger });
    const destinationSnapshot = await destinationStore.snapshot();
    expect(destinationSnapshot.readable).toBe(true);
    const sourceSnapshot = await new UploadReferenceStore({ froggHome: source, logger }).snapshot();
    expect(sourceSnapshot.readable).toBe(true);
    // Deleting the migrated conversation in the destination removes the upload it alone sent.
    expect(await destinationStore.deleteUploadsOnlyReferencedBy("a1")).toEqual(["up_a"]);
    expect(existsSync(path.join(destination, "uploads", "up_a"))).toBe(false);
  });

  it("copies an upload a draft on the source's client still holds, and keeps the draft's claim", () => {
    const device = { label: "laptop", lastSeenAt: TRACKING_SINCE, reportsDrafts: true, fresh: [] };
    writeReferences(
      source,
      { up_a: ["a1", "draft:dev1"], up_b: ["a3", "a4"], up_c: ["a2"], up_d: ["pre-tracking"] },
      { dev1: device },
    );
    const prepared = prepare({ units: ["worktree:h1/feat"] });
    const upA = prepared.plan.uploads.uploads.find((upload) => upload.uploadId === "up_a");
    expect(upA).toMatchObject({ action: "copy", reason: expect.stringMatching(/draft/) });
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(path.join(source, "uploads", "up_a"))).toBe(true);
    const after = readJson<{ uploads: Record<string, string[]>; devices: object }>(
      path.join(source, "upload-references.json"),
    );
    expect(after.uploads.up_a).toEqual(["draft:dev1"]);
    expect(after.devices).toEqual({ dev1: device });
  });

  it("copies an upload that predates tracking when a migrating conversation re-sent it", () => {
    writeReferences(source, { up_a: ["a1", "pre-tracking"], up_b: ["a3", "a4"], up_c: ["a2"] });
    const upA = prepare({ units: ["worktree:h1/feat"] }).plan.uploads.uploads.find(
      (upload) => upload.uploadId === "up_a",
    );
    expect(upA).toMatchObject({ action: "copy", reason: expect.stringMatching(/predates/) });
  });

  it("starts a destination with no references file the way its store would", () => {
    mkdirSync(path.join(destination, "uploads", "up_old"), { recursive: true });
    writeFileSync(path.join(destination, "uploads", "up_old", "old.txt"), "old");
    executeMigration(prepare({ units: ["worktree:h1/feat"] }), { cliName: "app" });
    expect(
      readJson<{ uploads: Record<string, string[]> }>(
        path.join(destination, "upload-references.json"),
      ).uploads,
    ).toEqual({ up_a: ["a1"], up_old: ["pre-tracking"] });
  });

  it("reads a version 2 references file, as the store does, and writes version 3", () => {
    writeJson(path.join(source, "upload-references.json"), {
      version: 2,
      trackingSince: TRACKING_SINCE,
      uploads: { up_a: ["a1"] },
    });
    executeMigration(prepare({ units: ["worktree:h1/feat"] }), { cliName: "app" });
    expect(readJson<{ version: number }>(path.join(source, "upload-references.json")).version).toBe(
      3,
    );
  });

  it("stops on a version 1 references file, which the store cannot read either", () => {
    writeJson(path.join(source, "upload-references.json"), {
      version: 1,
      uploads: { up_a: ["a1"] },
    });
    expect(prepare({ all: true }).plan.problems.join()).toMatch(/upload-references\.json/);
  });

  it("restores a transcript rewritten in place when it fails afterwards", () => {
    const before = readFileSync(
      path.join(claudeProjectDirSync(repo, { configDir: claudeDir }), "sid-a3.jsonl"),
    );
    expect(() =>
      executeMigration(prepare({ units: ["workspace:wks_checkout"] }), {
        cliName: "app",
        onStep: (step) => {
          if (step === "uploads-rewritten") throw new Error("injected failure");
        },
      }),
    ).toThrow(/injected failure/);
    expect(
      readFileSync(path.join(claudeProjectDirSync(repo, { configDir: claudeDir }), "sid-a3.jsonl")),
    ).toEqual(before);
    expect(existsSync(path.join(destination, "uploads"))).toBe(false);
  });

  it("migrates no upload from a home that never recorded references, and counts them", () => {
    rmSync(path.join(source, "upload-references.json"));
    const { plan } = prepare({ all: true });
    expect(plan.uploads.uploads).toEqual([]);
    expect(plan.uploads.unowned.count).toBe(4);
    expect(prepare({ all: true }).work.uploads.sourceReferences).toBeNull();
  });

  it("stops on an unreadable references file", () => {
    writeFileSync(path.join(source, "upload-references.json"), "{nope");
    expect(prepare({ all: true }).plan.problems.join()).toMatch(/upload-references\.json/);
  });
});

describe("version guard", () => {
  const sideOf = (version: string | null, schemaVersion = 1): MigrationSide => ({
    channel: "beta",
    name: "Beta",
    cliName: "b",
    home: "/b",
    version,
    schemaVersion,
    serverId: null,
  });
  const importer = { ...sideOf("1.6.10-acme.2"), channel: "stable" as const, name: "Stable" };

  it("refuses a newer store schema", () => {
    expect(
      checkVersions({ source: sideOf("1.7.0-beta.1", 2), destination: importer, acceptOlder: true })
        .status,
    ).toBe("refused");
  });
  it("accepts an older build and a build from before the stamp", () => {
    expect(
      checkVersions({ source: sideOf("1.6.9-beta.3"), destination: importer, acceptOlder: false })
        .status,
    ).toBe("ok");
    expect(
      checkVersions({ source: sideOf(null), destination: importer, acceptOlder: false }).status,
    ).toBe("ok");
  });
  it("asks before importing from a build that may be newer, same schema", () => {
    for (const version of ["1.6.10-beta.4", "1.6.11-beta.1"]) {
      expect(
        checkVersions({ source: sideOf(version), destination: importer, acceptOlder: false })
          .status,
      ).toBe("needs-acknowledgement");
      expect(
        checkVersions({ source: sideOf(version), destination: importer, acceptOlder: true }).status,
      ).toBe("ok");
    }
  });
});

describe("executing", () => {
  it("moves the worktree, records, transcripts and chat, then removes the source copy", () => {
    const prepared = prepare({ all: true });
    expect(prepared.plan.selected.blockers).toEqual([]);
    expect(prepared.plan.ready).toBe(true);
    executeMigration(prepared, { cliName: "app" });

    const movedWorktree = path.join(destination, "worktrees", "h1", "feat");
    expect(existsSync(worktreeDir())).toBe(false);
    expect(readFileSync(path.join(movedWorktree, "a.txt"), "utf8")).toBe("changed\n");
    expect(git(movedWorktree, ["status", "--porcelain"])).toContain("new.txt");
    expect(git(repo, ["worktree", "list"])).toContain(movedWorktree);

    const workspaces = readJson<{ workspaceId: string; projectId: string; cwd: string }[]>(
      path.join(destination, "projects", "workspaces.json"),
    );
    expect(
      workspaces
        .map((ws) => [ws.workspaceId, ws.projectId, ws.cwd])
        .sort((a, b) => a[0].localeCompare(b[0])),
    ).toEqual([
      ["wks_a", "prj_dst", movedWorktree],
      ["wks_b", "prj_dst", movedWorktree],
      ["wks_chat", "prj_chats", path.join(destination, "chats", "c1")],
      ["wks_checkout", "prj_dst", repo],
    ]);
    const projects = readJson<{ projectId: string; rootPath: string; customName: string }[]>(
      path.join(destination, "projects", "projects.json"),
    );
    expect(projects.map((p) => [p.projectId, p.rootPath])).toEqual([
      ["prj_dst", repo],
      ["prj_chats", path.join(destination, "chats")],
    ]);
    expect(projects[0].customName).toBe("Destination name");

    const a1 = readJson<{ cwd: string; persistence: { metadata: { cwd: string } } }>(
      path.join(destination, "agents", projectDirNameFromCwd(movedWorktree), "a1.json"),
    );
    expect(a1.cwd).toBe(movedWorktree);
    expect(a1.persistence.metadata.cwd).toBe(movedWorktree);
    expect(
      existsSync(
        path.join(claudeProjectDirSync(movedWorktree, { configDir: claudeDir }), "sid-a1.jsonl"),
      ),
    ).toBe(true);
    expect(
      existsSync(
        path.join(claudeProjectDirSync(worktreeDir(), { configDir: claudeDir }), "sid-a1.jsonl"),
      ),
    ).toBe(false);
    expect(readFileSync(path.join(destination, "chats", "c1", "notes.md"), "utf8")).toBe(
      "chat notes\n",
    );
    expect(existsSync(chatDir())).toBe(false);

    const sourceMemory = memoryDir(chatDir());
    const movedMemory = memoryDir(path.join(destination, "chats", "c1"));
    expect(readFileSync(path.join(movedMemory, "MEMORY.md"), "utf8")).toBe("- chat memory\n");
    expect(readFileSync(path.join(movedMemory, "topics", "detail.md"), "utf8")).toBe(
      "chat memory in detail\n",
    );
    expect(existsSync(sourceMemory)).toBe(false);
    // Its transcript and memory gone, the chat's old Claude folder goes too.
    expect(existsSync(path.dirname(sourceMemory))).toBe(false);
    // The worktree's memory belongs to the repository, which did not move.
    expect(readFileSync(path.join(memoryDir(repo), "MEMORY.md"), "utf8")).toBe("- repo memory\n");
    expect(existsSync(memoryDir(movedWorktree))).toBe(false);

    expect(readJson(path.join(source, "projects", "workspaces.json"))).toEqual([]);
    expect(readJson(path.join(source, "projects", "projects.json"))).toEqual([]);
    expect(existsSync(path.join(source, "agents"))).toBe(true);
    expect(readHomeSnapshot(source).agents).toEqual([]);
    expect(readJson(path.join(destination, "projects", "workspace-labels.json"))).toEqual([
      { name: "Urgent", color: "red" },
    ]);
    expect(existsSync(path.join(source, MIGRATION_PENDING_FILENAME))).toBe(false);
    expect(existsSync(path.join(destination, "migrations", prepared.plan.migrationId))).toBe(false);
  });

  it("keeps the source project when some of its workspaces stay behind", () => {
    executeMigration(prepare({ units: ["workspace:wks_checkout"] }), { cliName: "app" });
    const remaining = readJson<{ workspaceId: string }[]>(
      path.join(source, "projects", "workspaces.json"),
    );
    expect(remaining.map((ws) => ws.workspaceId)).toEqual(["wks_a", "wks_b", "wks_chat"]);
    expect(
      readJson<{ projectId: string }[]>(path.join(source, "projects", "projects.json")).map(
        (p) => p.projectId,
      ),
    ).toEqual(["prj_src", "prj_chats"]);
  });

  const steps: MigrationStep[] = [
    "backed-up",
    "agents-written",
    "transcripts-copied",
    "conversations-copied",
    "accounts-added",
    "directories-moved",
    "memory-copied",
    "verified",
    "uploads-rewritten",
  ];
  for (const failAt of steps) {
    it(`leaves both homes exactly as they were when it fails after "${failAt}"`, () => {
      const before = stateDigest();
      const prepared = prepare({ all: true });
      expect(() =>
        executeMigration(prepared, {
          cliName: "app",
          onStep: (step) => {
            if (step === failAt) throw new Error("injected failure");
          },
        }),
      ).toThrow(/injected failure.*both channels are as they were/);
      // The migrations folder is the only trace, and it is empty.
      rmSync(path.join(destination, "migrations"), { recursive: true, force: true });
      expect(stateDigest()).toBe(before);
      expect(git(worktreeDir(), ["status", "--porcelain"])).toContain("new.txt");
    });
  }

  it("refuses a start while interrupted after commit, and recovery finishes the job", () => {
    const prepared = prepare({ all: true });
    expect(() =>
      executeMigration(prepared, {
        cliName: "app",
        onStep: (step) => {
          if (step === "committed") throw new Error("crash");
        },
      }),
    ).toThrow("crash");
    for (const home of [source, destination]) {
      expect(() => openSessionStore({ froggHome: home, daemonVersion: "x" })).toThrow(
        SessionStoreError,
      );
    }
    expect(recoverMigration(homes).status).toBe("recovered-completed");
    expect(readHomeSnapshot(source).workspaces).toEqual([]);
    expect(readHomeSnapshot(destination).workspaces).toHaveLength(4);
    expect(existsSync(memoryDir(chatDir()))).toBe(false);
    expect(
      existsSync(path.join(memoryDir(path.join(destination, "chats", "c1")), "MEMORY.md")),
    ).toBe(true);
    expect(existsSync(projectConversationsPath(source, "prj_src"))).toBe(false);
    expect(
      existsSync(path.join(projectConversationsPath(destination, "prj_dst"), CONVERSATION_A)),
    ).toBe(true);
    openSessionStore({ froggHome: destination, daemonVersion: "x" }).release();
  });

  it("reports nothing to recover when no migration was interrupted", () => {
    expect(recoverMigration(homes).status).toBe("nothing-to-recover");
  });
});

describe("a chat's Claude memory", () => {
  const movedChat = () => path.join(destination, "chats", "c1");
  const chatUnit = (prepared: ReturnType<typeof prepare>) =>
    prepared.plan.units.find((unit) => unit.id === "chat:c1");

  it("plans to copy the chat's memory and retire the source, and nothing for a worktree", () => {
    const prepared = prepare({ all: true });
    expect(chatUnit(prepared)?.claudeMemory).toEqual([
      { from: memoryDir(chatDir()), retireSource: true },
    ]);
    for (const unit of prepared.plan.units) {
      if (unit.id !== "chat:c1") expect(unit.claudeMemory).toEqual([]);
    }
  });

  it("moves a chat that has no memory without inventing any", () => {
    rmSync(memoryDir(chatDir()), { recursive: true });
    const prepared = prepare({ chats: true });
    expect(chatUnit(prepared)?.claudeMemory).toEqual([]);
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(memoryDir(movedChat()))).toBe(false);
  });

  it("copies but keeps memory whose folder another directory shares, with a warning", () => {
    // `<home>/chats/c1` and `<home>/chats-c1` encode to the same Claude folder.
    const lookalike = path.join(source, "chats-c1");
    writeFileSync(
      path.join(claudeProjectDirSync(chatDir(), { configDir: claudeDir }), "x.jsonl"),
      `${JSON.stringify({ cwd: lookalike })}\n`,
    );
    const prepared = prepare({ chats: true });
    expect(chatUnit(prepared)?.claudeMemory).toEqual([
      { from: memoryDir(chatDir()), retireSource: false },
    ]);
    expect(prepared.plan.selected.warnings.join("\n")).toContain(
      `is copied but also kept: ${lookalike} uses the same folder`,
    );
    executeMigration(prepared, { cliName: "app" });
    expect(digestTree(memoryDir(movedChat()))).toBe(digestTree(memoryDir(chatDir())));
  });

  it("accepts an identical copy already in place, and refuses a different one", () => {
    const target = memoryDir(movedChat());
    mkdirSync(path.dirname(target), { recursive: true });
    execFileSync("cp", ["-a", memoryDir(chatDir()), target]);
    executeMigration(prepare({ chats: true }), { cliName: "app" });
    expect(readFileSync(path.join(target, "MEMORY.md"), "utf8")).toBe("- chat memory\n");
    expect(existsSync(memoryDir(chatDir()))).toBe(false);
  });

  it("blocks when the new folder already holds other memory", () => {
    writeMemory(movedChat(), "someone else's");
    const prepared = prepare({ chats: true });
    expect(prepared.plan.ready).toBe(false);
    expect(prepared.plan.selected.blockers).toEqual([
      `chat:c1: ${memoryDir(movedChat())} already exists with other content`,
    ]);
  });

  it("leaves a symlinked memory folder where it is, with a warning, and never follows it", () => {
    const elsewhere = path.join(root, "elsewhere");
    mkdirSync(elsewhere);
    writeFileSync(path.join(elsewhere, "keep.md"), "keep\n");
    rmSync(memoryDir(chatDir()), { recursive: true });
    symlinkSync(elsewhere, memoryDir(chatDir()));
    const prepared = prepare({ chats: true });
    expect(chatUnit(prepared)?.claudeMemory).toEqual([]);
    expect(prepared.plan.selected.warnings.join("\n")).toContain(
      `The chat's Claude memory stays behind: ${memoryDir(chatDir())} is a symlink`,
    );
    executeMigration(prepared, { cliName: "app" });
    expect(readFileSync(path.join(elsewhere, "keep.md"), "utf8")).toBe("keep\n");
    expect(existsSync(memoryDir(movedChat()))).toBe(false);
  });

  it("looks only in the config folders the chat's Claude agents used", () => {
    const unused = path.join(root, ".claude-unused");
    writeMemory(chatDir(), "never used here", unused);
    executeMigration(prepare({ chats: true }), { cliName: "app" });
    expect(existsSync(path.join(memoryDir(chatDir(), unused), "MEMORY.md"))).toBe(true);
    expect(existsSync(memoryDir(movedChat(), unused))).toBe(false);
  });
});

describe("a project's imported conversations", () => {
  const sourceDir = () => projectConversationsPath(source, "prj_src");
  const mergedDir = () => projectConversationsPath(destination, "prj_dst");
  const projectPlan = (prepared: ReturnType<typeof prepare>, id = "prj_src") =>
    prepared.plan.selected.projects.find((entry) => entry.sourceProjectId === id);

  it("plans them with the project, retired only when the source project goes", () => {
    expect(projectPlan(prepare({ projects: ["repo"] }))?.conversations).toEqual({
      count: 2,
      retireSource: true,
    });
    expect(projectPlan(prepare({ units: ["workspace:wks_checkout"] }))?.conversations).toEqual({
      count: 2,
      retireSource: false,
    });
    expect(projectPlan(prepare({ chats: true }), "prj_chats")?.conversations).toBeNull();
    expect(prepare({ projects: ["repo"] }).plan.selected.warnings).toEqual([]);
  });

  it("moves them under the id of the project they merge into, and retires the source", () => {
    const before = digestTree(sourceDir());
    executeMigration(prepare({ all: true }), { cliName: "app" });
    // prj_src merged into prj_dst: the folder is keyed by the destination's id, not the source's.
    expect(digestTree(mergedDir())).toBe(before);
    expect(existsSync(projectConversationsPath(destination, "prj_src"))).toBe(false);
    expect(existsSync(sourceDir())).toBe(false);
  });

  it("keeps them under the same id for a project the destination creates", () => {
    writeJson(path.join(destination, "projects", "projects.json"), []);
    executeMigration(prepare({ projects: ["repo"] }), { cliName: "app" });
    expect(
      readFileSync(
        path.join(projectConversationsPath(destination, "prj_src"), CONVERSATION_B),
        "utf8",
      ),
    ).toBe('{"title":"b"}');
    expect(existsSync(sourceDir())).toBe(false);
  });

  it("copies but keeps them when part of the project stays behind", () => {
    const before = digestTree(sourceDir());
    executeMigration(prepare({ units: ["workspace:wks_checkout"] }), { cliName: "app" });
    expect(digestTree(mergedDir())).toBe(before);
    expect(digestTree(sourceDir())).toBe(before);
  });

  it("joins the destination's own conversations, accepting an identical copy", () => {
    mkdirSync(mergedDir(), { recursive: true });
    writeFileSync(path.join(mergedDir(), CONVERSATION_A), '{"title":"a"}');
    writeFileSync(path.join(mergedDir(), `${"c".repeat(64)}.json`), '{"title":"c"}');
    executeMigration(prepare({ all: true }), { cliName: "app" });
    expect(readFileSync(path.join(mergedDir(), CONVERSATION_B), "utf8")).toBe('{"title":"b"}');
    expect(readFileSync(path.join(mergedDir(), `${"c".repeat(64)}.json`), "utf8")).toBe(
      '{"title":"c"}',
    );
    expect(existsSync(sourceDir())).toBe(false);
  });

  it("blocks when the destination holds the same conversation with other content", () => {
    mkdirSync(mergedDir(), { recursive: true });
    writeFileSync(path.join(mergedDir(), CONVERSATION_A), '{"title":"other"}');
    const prepared = prepare({ all: true });
    expect(prepared.plan.ready).toBe(false);
    expect(prepared.plan.selected.blockers).toEqual([
      `${path.join(mergedDir(), CONVERSATION_A)} already exists with other content`,
    ]);
  });

  it("blocks when two projects merging into one hold the same conversation differently", () => {
    const projects = readJson<unknown[]>(path.join(source, "projects", "projects.json"));
    writeJson(path.join(source, "projects", "projects.json"), [
      ...projects,
      project("prj_twin", repo),
    ]);
    const workspaces = readJson<unknown[]>(path.join(source, "projects", "workspaces.json"));
    const twinCheckout = path.join(root, "twin");
    mkdirSync(twinCheckout);
    writeJson(path.join(source, "projects", "workspaces.json"), [
      ...workspaces,
      workspace("wks_twin", "prj_twin", twinCheckout, {
        kind: "local_checkout",
        isFroggOwnedWorktree: false,
        worktreeRoot: twinCheckout,
        mainRepoRoot: null,
      }),
    ]);
    const twin = projectConversationsPath(source, "prj_twin");
    mkdirSync(twin, { recursive: true });
    writeFileSync(path.join(twin, CONVERSATION_A), '{"title":"twin"}');
    const prepared = prepare({ all: true });
    expect(
      prepared.plan.selected.projects.map((entry) => [
        entry.sourceProjectId,
        entry.destinationProjectId,
      ]),
    ).toEqual([
      ["prj_chats", "prj_chats"],
      ["prj_src", "prj_dst"],
      ["prj_twin", "prj_dst"],
    ]);
    expect(prepared.plan.selected.blockers).toEqual([
      `${path.join(mergedDir(), CONVERSATION_A)} already exists with other content`,
    ]);
  });

  it("leaves a symlinked source folder where it is, with a warning, and never follows it", () => {
    const elsewhere = path.join(root, "elsewhere");
    execFileSync("cp", ["-a", sourceDir(), elsewhere]);
    rmSync(sourceDir(), { recursive: true });
    symlinkSync(elsewhere, sourceDir());
    const prepared = prepare({ all: true });
    expect(projectPlan(prepared)?.conversations).toBeNull();
    expect(prepared.plan.selected.warnings).toEqual([
      `Project "repo"'s imported conversations stay in App Beta: ${sourceDir()} is a symlink, not a folder`,
    ]);
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(path.join(elsewhere, CONVERSATION_A))).toBe(true);
    expect(existsSync(mergedDir())).toBe(false);
  });

  it("blocks on a symlinked destination folder", () => {
    const elsewhere = path.join(root, "elsewhere");
    mkdirSync(elsewhere);
    mkdirSync(path.dirname(mergedDir()), { recursive: true });
    symlinkSync(elsewhere, mergedDir());
    const prepared = prepare({ all: true });
    expect(prepared.plan.selected.blockers).toEqual([
      `Project "repo"'s imported conversations cannot be copied: ${mergedDir()} is a symlink, not a folder`,
    ]);
  });

  it("moves only the conversation files, leaving anything else and its folder", () => {
    writeFileSync(path.join(sourceDir(), "half-written.tmp"), "");
    const prepared = prepare({ all: true });
    expect(prepared.plan.selected.warnings).toEqual([
      `Project "repo": half-written.tmp in ${sourceDir()} is not an imported conversation and stays where it is`,
    ]);
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(path.join(mergedDir(), "half-written.tmp"))).toBe(false);
    expect(existsSync(path.join(mergedDir(), CONVERSATION_A))).toBe(true);
    expect(existsSync(path.join(sourceDir(), CONVERSATION_A))).toBe(false);
    expect(existsSync(path.join(sourceDir(), "half-written.tmp"))).toBe(true);
  });

  it("refuses a folder that became a symlink after planning, and undoes everything", () => {
    const before = stateDigest();
    const prepared = prepare({ all: true });
    const elsewhere = path.join(root, "elsewhere");
    mkdirSync(elsewhere);
    mkdirSync(path.dirname(mergedDir()), { recursive: true });
    symlinkSync(elsewhere, mergedDir());
    expect(() => executeMigration(prepared, { cliName: "app" })).toThrow(
      /cannot be copied: .* is a symlink.*both channels are as they were/,
    );
    // The test made the link and its parent; the migration must have left both alone.
    rmSync(path.dirname(mergedDir()), { recursive: true });
    rmSync(path.join(destination, "migrations"), { recursive: true, force: true });
    expect(stateDigest()).toBe(before);
    expect(readdirSync(elsewhere)).toEqual([]);
  });

  it("undoes a partial copy when a migration that crashed mid-copy is recovered", () => {
    const before = stateDigest();
    const prepared = prepare({ all: true });
    const preparedFile = path.join(root, "prepared.json");
    writeFileSync(preparedFile, JSON.stringify(prepared));
    // A real crash: the process dies after copying, so nothing in it rolls back.
    const script = `
      import { readFileSync } from "node:fs";
      const { executeMigration } = await import(${JSON.stringify(path.join(import.meta.dirname, "execute.ts"))});
      executeMigration(JSON.parse(readFileSync(${JSON.stringify(preparedFile)}, "utf8")), {
        cliName: "app",
        onStep: (step) => { if (step === "conversations-copied") process.exit(7); },
      });`;
    expect(() =>
      execFileSync(process.execPath, ["--import", "tsx", "--input-type=module", "-e", script], {
        stdio: "pipe",
      }),
    ).toThrow();
    expect(existsSync(path.join(mergedDir(), CONVERSATION_A))).toBe(true);
    expect(recoverMigration(homes).status).toBe("recovered-rolled-back");
    rmSync(preparedFile);
    rmSync(path.join(destination, "migrations"), { recursive: true, force: true });
    expect(stateDigest()).toBe(before);
  });
});

describe("provider accounts", () => {
  const accountDir = () => path.join(root, ".claude-work");
  const account = (extra: Record<string, unknown> = {}) => ({
    id: "acc_work",
    provider: "claude",
    name: "work",
    configDir: accountDir(),
    linkedFolders: ["skills"],
    createdAt: NOW,
    allowedModels: ["opus"],
    ...extra,
  });
  const destinationConfig = () => path.join(destination, "config.json");

  beforeEach(() => {
    mkdirSync(accountDir(), { recursive: true });
    writeAgent(
      source,
      agent("acc", "claude", repo, "wks_checkout", { config: { providerAccountId: "acc_work" } }),
    );
    writeJson(path.join(source, "config.json"), {
      providerAccounts: { claude: { activeAccountId: "acc_work", accounts: [account()] } },
    });
  });

  it("carries an account the destination lacks, and lists it in the plan", () => {
    const { plan } = prepare({ all: true });
    expect(plan.selected.blockers).toEqual([]);
    expect(plan.ready).toBe(true);
    expect(plan.accounts.added).toEqual([
      { id: "acc_work", provider: "claude", name: "work", configDir: accountDir() },
    ]);
    expect(plan.units.find((unit) => unit.id === "workspace:wks_checkout")?.accounts).toEqual([
      "acc_work",
    ]);
    expect(prepare({ units: ["worktree:h1/feat"] }).plan.accounts.added).toEqual([]);
  });

  it("writes the record verbatim into a destination with no config.json, activating nothing", () => {
    executeMigration(prepare({ all: true }), { cliName: "app" });
    expect(readJson(destinationConfig())).toEqual({
      providerAccounts: { claude: { accounts: [account()] } },
    });
  });

  it("appends to a destination's config.json and leaves the rest of it alone", () => {
    const mine = account({ id: "acc_mine", name: "mine", configDir: claudeDir });
    const config = {
      daemon: { listen: "127.0.0.1:1234" },
      providerAccounts: {
        claude: { enabled: true, activeAccountId: "acc_mine", accounts: [mine] },
        codex: { activeAccountId: null },
      },
    };
    writeJson(destinationConfig(), config);
    executeMigration(prepare({ all: true }), { cliName: "app" });
    expect(readJson(destinationConfig())).toEqual({
      ...config,
      providerAccounts: {
        ...config.providerAccounts,
        claude: { enabled: true, activeAccountId: "acc_mine", accounts: [mine, account()] },
      },
    });
  });

  it("needs nothing when the destination already has the same account", () => {
    writeJson(destinationConfig(), {
      providerAccounts: { claude: { accounts: [account({ name: "renamed there" })] } },
    });
    const { plan } = prepare({ all: true });
    expect(plan.ready).toBe(true);
    expect(plan.accounts.added).toEqual([]);
  });

  it("never overwrites a destination account with the same id and another folder", () => {
    writeJson(destinationConfig(), {
      providerAccounts: { claude: { accounts: [account({ configDir: claudeDir })] } },
    });
    const { plan } = prepare({ all: true });
    expect(plan.selected.blockers.join()).toMatch(
      /account "acc_work", which App has with another sign-in folder/,
    );
    expect(plan.accounts.added).toEqual([]);
  });

  it("blocks an account whose sign-in folder is gone", () => {
    rmSync(accountDir(), { recursive: true });
    const { plan } = prepare({ all: true });
    expect(plan.selected.blockers.join()).toMatch(
      new RegExp(`whose sign-in folder ${accountDir()} is gone`),
    );
  });

  it("blocks an account the source no longer has", () => {
    writeJson(path.join(source, "config.json"), {});
    expect(prepare({ all: true }).plan.selected.blockers.join()).toMatch(
      /account "acc_work", which neither channel has/,
    );
  });

  it("names the way out when the destination has the folder under another id", () => {
    writeJson(destinationConfig(), {
      providerAccounts: {
        claude: { accounts: [account({ id: "acc_readded", name: "work-again" })] },
      },
    });
    const { plan } = prepare({ all: true });
    expect(plan.accounts.added).toEqual([]);
    expect(plan.selected.blockers).toEqual([
      `workspace:wks_checkout: Agent "agent acc" uses the claude account "acc_work", whose ` +
        `sign-in folder ${accountDir()} App already has as account "acc_readded" ` +
        `("work-again"). Remove that account in App, or move the agent to another account in ` +
        `App Beta, and the migration carries "acc_work" over`,
    ]);
  });

  it("does not carry a provider's materialised default account", () => {
    writeAgent(
      source,
      agent("acc", "claude", repo, "wks_checkout", {
        config: { providerAccountId: "default:claude" },
      }),
    );
    writeJson(path.join(source, "config.json"), {
      providerAccounts: {
        claude: {
          accounts: [account({ id: "default:claude", name: "Mine", configDir: claudeDir })],
        },
      },
    });
    const prepared = prepare({ all: true });
    expect(prepared.plan.ready).toBe(true);
    expect(prepared.plan.accounts.added).toEqual([]);
    executeMigration(prepared, { cliName: "app" });
    expect(existsSync(destinationConfig())).toBe(false);
  });

  for (const existing of [false, true]) {
    for (const failAt of ["accounts-added", "verified", "uploads-rewritten"] as const) {
      it(`restores ${existing ? "the destination's" : "the absent"} config.json when it fails after "${failAt}"`, () => {
        if (existing) writeJson(destinationConfig(), { providerAccounts: { codex: {} } });
        const before = stateDigest();
        expect(() =>
          executeMigration(prepare({ all: true }), {
            cliName: "app",
            onStep: (step) => {
              if (step === failAt) throw new Error("injected failure");
            },
          }),
        ).toThrow(/injected failure/);
        rmSync(path.join(destination, "migrations"), { recursive: true, force: true });
        expect(stateDigest()).toBe(before);
        expect(existsSync(destinationConfig())).toBe(existing);
      });
    }
  }

  it("fails verification, and rolls back, when the written config.json changes the active account", () => {
    writeJson(destinationConfig(), { providerAccounts: { claude: { activeAccountId: null } } });
    const before = stateDigest();
    expect(() =>
      executeMigration(prepare({ all: true }), {
        cliName: "app",
        onStep: (step) => {
          if (step !== "accounts-added") return;
          const config = readJson<{ providerAccounts: { claude: Record<string, unknown> } }>(
            destinationConfig(),
          );
          config.providerAccounts.claude.activeAccountId = "acc_work";
          writeJson(destinationConfig(), config);
        },
      }),
    ).toThrow(/does not read back as written.*both channels are as they were/);
    rmSync(path.join(destination, "migrations"), { recursive: true, force: true });
    expect(stateDigest()).toBe(before);
  });

  it("keeps the carried account when recovery finishes a migration interrupted after commit", () => {
    expect(() =>
      executeMigration(prepare({ all: true }), {
        cliName: "app",
        onStep: (step) => {
          if (step === "committed") throw new Error("crash");
        },
      }),
    ).toThrow("crash");
    expect(recoverMigration(homes).status).toBe("recovered-completed");
    expect(readHomeSnapshot(destination).accounts.get("acc_work")?.configDir).toBe(accountDir());
    // The source keeps its record: the sign-in folder is shared, not moved.
    expect(readHomeSnapshot(source).accounts.has("acc_work")).toBe(true);
  });
});
