import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  probeProjectConversations,
  projectConversationsPath,
  removeProjectConversations,
} from "./conversations.js";

const FILE = `${"a".repeat(64)}.json`;

let home: string;
let elsewhere: string;

beforeEach(() => {
  const root = mkdtempSync(path.join(os.tmpdir(), "project-conversations-"));
  home = path.join(root, "home");
  elsewhere = path.join(root, "elsewhere");
  mkdirSync(home);
  mkdirSync(elsewhere);
  writeFileSync(path.join(elsewhere, FILE), "{}");
});

afterEach(() => {
  rmSync(path.dirname(home), { recursive: true, force: true });
});

function seed(projectId: string): string {
  const directory = projectConversationsPath(home, projectId);
  mkdirSync(directory, { recursive: true });
  writeFileSync(path.join(directory, FILE), "{}");
  return directory;
}

describe("probeProjectConversations", () => {
  it("lists the conversation files apart from anything else in the folder", () => {
    const directory = seed("p1");
    writeFileSync(path.join(directory, "0000.tmp"), "");
    symlinkSync(path.join(elsewhere, FILE), path.join(directory, `${"b".repeat(64)}.json`));
    expect(probeProjectConversations(home, "p1")).toEqual({
      status: "present",
      directory,
      files: [FILE],
      others: ["0000.tmp", `${"b".repeat(64)}.json`],
    });
  });

  it("reports an absent folder, and an absent parent", () => {
    expect(probeProjectConversations(home, "p1")).toEqual({ status: "absent" });
    seed("p2");
    expect(probeProjectConversations(home, "p1")).toEqual({ status: "absent" });
  });
});

describe("removeProjectConversations", () => {
  it("removes only the project's own folder", async () => {
    const own = seed("p1");
    const other = seed("p2");
    expect(await removeProjectConversations(home, "p1")).toEqual([]);
    expect(existsSync(own)).toBe(false);
    expect(existsSync(other)).toBe(true);
  });

  it("does nothing for a project that imported nothing", async () => {
    expect(await removeProjectConversations(home, "p1")).toEqual([]);
  });

  it("keeps a symlinked folder and its target, and reports it", async () => {
    const directory = projectConversationsPath(home, "p1");
    mkdirSync(path.dirname(directory), { recursive: true });
    symlinkSync(elsewhere, directory);
    expect(await removeProjectConversations(home, "p1")).toEqual([
      `The project's imported conversations were kept: ${directory} is a symlink, not a folder.`,
    ]);
    expect(existsSync(path.join(elsewhere, FILE))).toBe(true);
  });

  it("keeps a symlinked project-conversations folder and its target, and reports it", async () => {
    const root = path.join(home, "project-conversations");
    mkdirSync(path.join(elsewhere, path.basename(projectConversationsPath(home, "p1"))));
    symlinkSync(elsewhere, root);
    expect(await removeProjectConversations(home, "p1")).toEqual([
      `The project's imported conversations were kept: ${root} is a symlink, not a folder.`,
    ]);
    expect(existsSync(path.join(elsewhere, FILE))).toBe(true);
  });

  it.skipIf(process.getuid?.() === 0)("reports a folder it cannot remove", async () => {
    const directory = seed("p1");
    chmodSync(directory, 0o500);
    try {
      const gaps = await removeProjectConversations(home, "p1");
      expect(gaps).toHaveLength(1);
      expect(gaps[0]).toContain(
        `Could not remove the project's imported conversations ${directory}`,
      );
      expect(existsSync(path.join(directory, FILE))).toBe(true);
    } finally {
      chmodSync(directory, 0o700);
    }
  });
});
