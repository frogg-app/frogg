import { promises as fs } from "fs";
import { execFileSync } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { listDirectoryEntries, PermissionDeniedError } from "./service.js";

function git(cwd: string, ...args: string[]) {
  execFileSync("git", args, { cwd, stdio: "ignore" });
}

describe("listDirectoryEntries probe", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("adds child counts and git status to subfolders only when asked", async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), "frogg-list-probe-"));
    try {
      await mkdir(path.join(root, "plain", "a"), { recursive: true });
      await writeFile(path.join(root, "plain", "b.txt"), "b", "utf8");
      const repo = path.join(root, "repo");
      await mkdir(repo);
      git(repo, "init", "-q", "-b", "trunk");
      await writeFile(path.join(repo, "one.txt"), "1", "utf8");
      await writeFile(path.join(repo, "two.txt"), "2", "utf8");
      await writeFile(path.join(root, "file.txt"), "f", "utf8");

      const plainListing = await listDirectoryEntries({ root });
      expect(plainListing.entries.every((e) => e.childCount === undefined && !e.git)).toBe(true);

      const listing = await listDirectoryEntries({ root, probe: true });
      const byName = new Map(listing.entries.map((e) => [e.name, e]));
      expect(byName.get("plain")).toMatchObject({ childCount: 2 });
      expect(byName.get("plain")?.git).toBeUndefined();
      expect(byName.get("repo")?.git).toEqual({ branch: "trunk", changed: 2 });
      expect(byName.get("repo")?.childCount).toBe(3);
      expect(byName.get("file.txt")?.childCount).toBeUndefined();
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  it.each(["EACCES", "EPERM"])(
    "reports an unreadable folder (%s) as permission denied",
    async (code) => {
      const root = await mkdtemp(path.join(os.tmpdir(), "frogg-list-denied-"));
      try {
        const readdir = fs.readdir.bind(fs);
        vi.spyOn(fs, "readdir").mockImplementation((async (target: string, options: unknown) => {
          if (path.resolve(String(target)) === path.resolve(root)) {
            const error: NodeJS.ErrnoException = new Error(`${code}: permission denied`);
            error.code = code;
            throw error;
          }
          return readdir(target, options as never);
        }) as never);

        const listing = listDirectoryEntries({ root });
        await expect(listing).rejects.toBeInstanceOf(PermissionDeniedError);
        await expect(listing).rejects.toThrow(/^Permission denied: /);
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    },
  );
});
