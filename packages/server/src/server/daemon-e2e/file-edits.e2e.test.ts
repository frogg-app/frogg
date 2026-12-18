import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { mkdtempSync, readFileSync, writeFileSync, existsSync, realpathSync, mkdirSync } from "fs";
import { tmpdir } from "os";
import path from "path";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

// File explorer edits, file watching and uploads over the wire. Part of the parity
// conformance list, so the Node daemon and the workerless Rust daemon answer the same.

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60000);

function sizes(updates: unknown[]): number[] {
  return updates.map((v) => (v as { size?: number }).size ?? -1);
}

function tmpCwd(): string {
  const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-edits-")));
  mkdirSync(path.join(cwd, "src"));
  writeFileSync(path.join(cwd, "src", "a.txt"), "hello\n");
  return cwd;
}

describe("file explorer edits", () => {
  test("creates, duplicates, renames and deletes entries", async () => {
    const cwd = tmpCwd();

    const created = await ctx.client.createFileEntry({
      cwd,
      parentPath: "src",
      name: "b.txt",
      kind: "file",
    });
    expect(created).toMatchObject({ path: "src/b.txt", success: true, error: null });
    expect(existsSync(path.join(cwd, "src", "b.txt"))).toBe(true);

    const again = await ctx.client.createFileEntry({
      cwd,
      parentPath: "src",
      name: "b.txt",
      kind: "file",
    });
    expect(again).toMatchObject({ path: null, success: false, error: '"b.txt" already exists' });

    const dir = await ctx.client.createFileEntry({
      cwd,
      parentPath: ".",
      name: "docs",
      kind: "directory",
    });
    expect(dir).toMatchObject({ path: "docs", success: true });

    const duplicated = await ctx.client.duplicateFileEntry({ cwd, path: "src/a.txt" });
    expect(duplicated).toMatchObject({ duplicatedPath: "src/a copy.txt", success: true });
    expect(readFileSync(path.join(cwd, "src", "a copy.txt"), "utf8")).toBe("hello\n");

    const renamed = await ctx.client.renameFileEntry({
      cwd,
      path: "src/a copy.txt",
      name: "c.txt",
    });
    expect(renamed).toMatchObject({ renamedPath: "src/c.txt", success: true });

    const root = await ctx.client.renameFileEntry({ cwd, path: ".", name: "x" });
    expect(root).toMatchObject({ success: false, error: "Cannot rename the workspace root" });

    const deleted = await ctx.client.deleteFileEntry({ cwd, path: "src/c.txt" });
    expect(deleted).toMatchObject({ path: "src/c.txt", success: true, error: null });
    expect(existsSync(path.join(cwd, "src", "c.txt"))).toBe(false);

    const missing = await ctx.client.deleteFileEntry({ cwd, path: "src/c.txt" });
    expect(missing).toMatchObject({ success: false, error: "File or folder no longer exists" });
  });

  test("writes with a revision check and watches the file", async () => {
    const cwd = tmpCwd();
    const updates: unknown[] = [];
    const subscription = await ctx.client.subscribeFile({ cwd, path: "src/a.txt" }, (version) =>
      updates.push(version),
    );
    expect(subscription.initial).toMatchObject({ status: "ready", path: "src/a.txt", size: 6 });
    const initial = subscription.initial as { modifiedAt: string; revision?: string };

    const written = await ctx.client.writeFile({
      cwd,
      path: "src/a.txt",
      content: "changed\n",
      expectedModifiedAt: initial.modifiedAt,
      expectedRevision: initial.revision,
    });
    expect(written).toMatchObject({ status: "written", size: 8 });
    expect(readFileSync(path.join(cwd, "src", "a.txt"), "utf8")).toBe("changed\n");

    const stale = await ctx.client.writeFile({
      cwd,
      path: "src/a.txt",
      content: "lost\n",
      expectedModifiedAt: initial.modifiedAt,
      expectedRevision: initial.revision,
    });
    expect(stale).toMatchObject({ status: "conflict", version: { status: "ready", size: 8 } });

    writeFileSync(path.join(cwd, "src", "a.txt"), "outside edit\n");
    await expect.poll(() => sizes(updates), { timeout: 10_000 }).toContain(13);
    subscription.unsubscribe();
  });

  test("uploads a file into the daemon home", async () => {
    const bytes = new TextEncoder().encode("uploaded bytes");
    const result = await ctx.client.uploadFile({
      fileName: "notes.txt",
      mimeType: "text/plain",
      bytes,
    });
    expect(result.file).toMatchObject({
      type: "uploaded_file",
      fileName: "notes.txt",
      mimeType: "text/plain",
      size: bytes.byteLength,
    });
    expect(readFileSync(result.file!.path, "utf8")).toBe("uploaded bytes");
  });

  test("zips a folder and streams the archive", async () => {
    const cwd = tmpCwd();
    mkdirSync(path.join(cwd, "src", "node_modules"));
    writeFileSync(path.join(cwd, "src", "node_modules", "x.js"), "x");

    const zipped = await ctx.client.zipDirectory({ cwd, path: "src" });
    expect(zipped).toMatchObject({ error: null, fileName: "src.zip", fileCount: 1 });
    expect(zipped.skipped).toContain("node_modules/");
    expect(zipped.bytes?.byteLength).toBe(zipped.size);
    // A zip local file header.
    expect([...zipped.bytes!.subarray(0, 4)]).toEqual([0x50, 0x4b, 0x03, 0x04]);

    const missing = await ctx.client.zipDirectory({ cwd, path: "src/a.txt" });
    expect(missing.error).toBe("Not a folder");
  });
});
