import { createHash } from "node:crypto";
import { lstatSync, readdirSync } from "node:fs";
import { rm } from "node:fs/promises";
import path from "node:path";

/** An imported conversation's file: the hex SHA-256 of its id, as `ProjectImportService` names it. */
export const IMPORTED_CONVERSATION_FILE = /^[a-f0-9]{64}\.json$/;

/** `<home>/project-conversations/<sha256(projectId)>`: the conversations imported into a project. */
export function projectConversationsPath(home: string, projectId: string): string {
  const key = createHash("sha256").update(projectId).digest("hex");
  return path.join(home, "project-conversations", key);
}

export type ProjectConversationsProbe =
  | { status: "absent" }
  | {
      status: "present";
      directory: string;
      /** The conversation files, by name: regular files named as the import names them. */
      files: string[];
      /** Anything else in the folder (a temporary file, a link); never moved or read. */
      others: string[];
    }
  | { status: "refused"; reason: string };

function entryKind(target: string): "absent" | "directory" | "symlink" | "file" {
  try {
    const stat = lstatSync(target);
    if (stat.isSymbolicLink()) return "symlink";
    return stat.isDirectory() ? "directory" : "file";
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return "absent";
    throw error;
  }
}

/**
 * The project's imported conversations folder, refused when it or `project-conversations`
 * itself is anything but a real folder, so a caller can never reach past the one folder the
 * daemon owns for this project.
 */
export function probeProjectConversations(
  home: string,
  projectId: string,
): ProjectConversationsProbe {
  const directory = projectConversationsPath(home, projectId);
  for (const target of [path.dirname(directory), directory]) {
    const kind = entryKind(target);
    if (kind === "absent") return { status: "absent" };
    if (kind !== "directory")
      return { status: "refused", reason: `${target} is a ${kind}, not a folder` };
  }
  const files: string[] = [];
  const others: string[] = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.isFile() && IMPORTED_CONVERSATION_FILE.test(entry.name)) files.push(entry.name);
    else others.push(entry.name);
  }
  return { status: "present", directory, files: files.sort(), others: others.sort() };
}

/**
 * Removes a removed project's imported conversations: nothing else points at them once the
 * project is gone. Returns what could not be removed, for the user to acknowledge.
 */
export async function removeProjectConversations(
  home: string,
  projectId: string,
): Promise<string[]> {
  let probe: ProjectConversationsProbe;
  try {
    probe = probeProjectConversations(home, projectId);
  } catch (error) {
    return [
      `The project's imported conversations could not be checked: ${
        error instanceof Error ? error.message : String(error)
      }`,
    ];
  }
  if (probe.status === "absent") return [];
  if (probe.status === "refused") {
    return [`The project's imported conversations were kept: ${probe.reason}.`];
  }
  try {
    await rm(probe.directory, { recursive: true, force: true });
    return [];
  } catch (error) {
    return [
      `Could not remove the project's imported conversations ${probe.directory}: ${
        error instanceof Error ? error.message : String(error)
      }`,
    ];
  }
}
