import { resolveFilePreviewReadTarget } from "@/file-explorer/preview-target";
import type { WorkspaceFileLocation } from "@/workspace/file-open";
import { isAbsolutePath } from "@/utils/path";
import { parentOf, type MarkdownPreviewPathTarget } from "./links";

export const LINK_TARGET_CHECK_TIMEOUT_MS = 10_000;

interface DirectoryLister {
  listDirectory(
    cwd: string,
    path: string,
  ): Promise<{ entries: { name: string; kind: "file" | "directory" }[] }>;
}

export type LinkTargetCheck =
  | { status: "found"; kind: "file" | "directory"; target: MarkdownPreviewPathTarget }
  | { status: "missing" }
  | { status: "failed"; message: string };

/**
 * Look a link target up in its parent folder's listing. A name that differs only in case is
 * accepted (and the on-disk name used), since case-insensitive filesystems open it anyway.
 */
export async function checkLinkTarget(input: {
  client: DirectoryLister;
  target: MarkdownPreviewPathTarget;
  workspaceRoot: string;
  timeoutMs?: number;
}): Promise<LinkTargetCheck> {
  const { client, target, workspaceRoot } = input;
  const parentPath = parentOf(target.absolutePath);
  const name = target.absolutePath.slice(parentPath.length).replace(/^\//, "");
  if (!name || target.path === ".") return { status: "found", kind: "directory", target };
  const parent = resolveFilePreviewReadTarget({ path: parentPath, workspaceRoot });
  if (!parent) return { status: "missing" };

  let entries: { name: string; kind: "file" | "directory" }[];
  try {
    entries = (
      await withTimeout(
        client.listDirectory(parent.cwd, parent.path),
        input.timeoutMs ?? LINK_TARGET_CHECK_TIMEOUT_MS,
      )
    ).entries;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    // The daemon reports a missing parent folder as an error; that is still "not found".
    if (/ENOENT|no such file or directory/i.test(message)) return { status: "missing" };
    return { status: "failed", message };
  }

  const entry =
    entries.find((candidate) => candidate.name === name) ??
    entries.find((candidate) => candidate.name.toLowerCase() === name.toLowerCase());
  if (!entry) return { status: "missing" };
  if (entry.name === name) return { status: "found", kind: entry.kind, target };
  const rename = (path: string) => path.slice(0, path.length - name.length) + entry.name;
  return {
    status: "found",
    kind: entry.kind,
    target: { path: rename(target.path), absolutePath: rename(target.absolutePath) },
  };
}

/**
 * The location of a tab already showing this file, whatever line range it was opened at and
 * whether its path is workspace-relative or absolute.
 */
export function findOpenFileLocation(input: {
  tabs: readonly { target: { kind: string } & Partial<WorkspaceFileLocation> }[];
  absolutePath: string;
  workspaceRoot: string;
}): WorkspaceFileLocation | null {
  const root = input.workspaceRoot.replace(/\\/g, "/").replace(/\/+$/, "");
  const wanted = comparable(input.absolutePath);
  for (const { target } of input.tabs) {
    if (target.kind !== "file" || !target.path) continue;
    const path = target.path.replace(/\\/g, "/");
    const absolute = isAbsolutePath(path) ? path : `${root}/${path.replace(/^\.\//, "")}`;
    if (comparable(absolute) === wanted) {
      return { path: target.path, lineStart: target.lineStart, lineEnd: target.lineEnd };
    }
  }
  return null;
}

function comparable(path: string): string {
  return /^[A-Za-z]:\//.test(path) ? path.toLowerCase() : path;
}

async function withTimeout<T>(promise: Promise<T>, timeoutMs: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(
      () => reject(new Error(`No answer from the host after ${timeoutMs / 1000}s`)),
      timeoutMs,
    );
  });
  try {
    return await Promise.race([promise, timeout]);
  } finally {
    clearTimeout(timer);
  }
}
