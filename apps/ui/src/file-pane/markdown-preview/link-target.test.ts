import { describe, expect, it, vi } from "vitest";
import { checkLinkTarget, findOpenFileLocation } from "./link-target";

interface Entry {
  name: string;
  kind: "file" | "directory";
}

function lister(entries: Entry[] | Error | Promise<never>) {
  return {
    listDirectory: vi.fn(async () => {
      if (entries instanceof Error) throw entries;
      if (entries instanceof Promise) return entries;
      return { entries };
    }),
  };
}

const target = { path: "docs/README.md", absolutePath: "/repo/docs/README.md" };

describe("checkLinkTarget", () => {
  it("finds a file in its parent folder's listing", async () => {
    const client = lister([{ name: "README.md", kind: "file" }]);
    await expect(checkLinkTarget({ client, target, workspaceRoot: "/repo" })).resolves.toEqual({
      status: "found",
      kind: "file",
      target,
    });
    expect(client.listDirectory).toHaveBeenCalledWith("/repo", "/repo/docs");
  });

  it("accepts a name that differs only in case and uses the name on disk", async () => {
    const client = lister([{ name: "README.md", kind: "file" }]);
    const result = await checkLinkTarget({
      client,
      target: { path: "docs/Readme.md", absolutePath: "/repo/docs/Readme.md" },
      workspaceRoot: "/repo",
    });
    expect(result).toEqual({ status: "found", kind: "file", target });
  });

  it("reports folders, and the workspace root without a lookup", async () => {
    const client = lister([{ name: "README.md", kind: "directory" }]);
    await expect(
      checkLinkTarget({ client, target, workspaceRoot: "/repo" }),
    ).resolves.toMatchObject({ status: "found", kind: "directory" });
    const root = { path: ".", absolutePath: "/repo" };
    await expect(
      checkLinkTarget({ client, target: root, workspaceRoot: "/repo" }),
    ).resolves.toEqual({ status: "found", kind: "directory", target: root });
    expect(client.listDirectory).toHaveBeenCalledTimes(1);
  });

  it("reports a missing name or a missing parent folder as missing", async () => {
    await expect(
      checkLinkTarget({ client: lister([]), target, workspaceRoot: "/repo" }),
    ).resolves.toEqual({ status: "missing" });
    await expect(
      checkLinkTarget({
        client: lister(new Error("ENOENT: no such file or directory, scandir '/repo/docs'")),
        target,
        workspaceRoot: "/repo",
      }),
    ).resolves.toEqual({ status: "missing" });
  });

  it("reports a failed or slow check as a failure, not as missing", async () => {
    await expect(
      checkLinkTarget({
        client: lister(new Error("EACCES: permission denied")),
        target,
        workspaceRoot: "/repo",
      }),
    ).resolves.toEqual({ status: "failed", message: "EACCES: permission denied" });
    await expect(
      checkLinkTarget({
        client: lister(new Error("Host not found")),
        target,
        workspaceRoot: "/repo",
      }),
    ).resolves.toEqual({ status: "failed", message: "Host not found" });

    vi.useFakeTimers();
    try {
      const pending = checkLinkTarget({
        client: lister(new Promise<never>(() => {})),
        target,
        workspaceRoot: "/repo",
        timeoutMs: 1000,
      });
      await vi.advanceTimersByTimeAsync(1000);
      await expect(pending).resolves.toEqual({
        status: "failed",
        message: "No answer from the host after 1s",
      });
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("findOpenFileLocation", () => {
  const find = (tabs: { target: { kind: string; path?: string; lineStart?: number } }[]) =>
    findOpenFileLocation({ tabs, absolutePath: "/repo/docs/a.md", workspaceRoot: "/repo" });

  it("finds a tab on the same file whatever its line range or path form", () => {
    expect(find([{ target: { kind: "file", path: "docs/a.md", lineStart: 12 } }])).toEqual({
      path: "docs/a.md",
      lineStart: 12,
      lineEnd: undefined,
    });
    expect(find([{ target: { kind: "file", path: "/repo/docs/a.md" } }])).toMatchObject({
      path: "/repo/docs/a.md",
    });
  });

  it("ignores other files and other tab kinds", () => {
    expect(
      find([{ target: { kind: "file", path: "docs/b.md" } }, { target: { kind: "agent" } }]),
    ).toBeNull();
  });
});
