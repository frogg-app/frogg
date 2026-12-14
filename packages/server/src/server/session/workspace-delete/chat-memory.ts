import { rm, rmdir } from "node:fs/promises";

import {
  type ClaudeProjectMemory,
  probeClaudeProjectMemory,
} from "../../agent/providers/claude/project-memory.js";

export interface ChatMemorySearch {
  memories: ClaudeProjectMemory[];
  gaps: string[];
}

/**
 * The Claude memory a chat's delete takes with it: its folder's memory under every config
 * directory given, which is the default one and every account's, since a redaction must not
 * depend on which account the chat ran as. `chatDirectory` must be a chat's own directory
 * (`chatOwnDirectory`); it is the only key looked under. A memory folder whose transcripts show
 * another directory sharing it is kept and reported, as is one whose path is refused. Run it
 * while the chat's folder exists, so the key is its real path.
 */
export function findChatMemory(
  chatDirectory: string,
  configDirs: readonly string[],
): ChatMemorySearch {
  const result: ChatMemorySearch = { memories: [], gaps: [] };
  for (const configDir of configDirs) {
    try {
      const probe = probeClaudeProjectMemory(configDir, chatDirectory);
      if (probe.status === "refused") {
        result.gaps.push(`The chat's Claude memory was kept: ${probe.reason}.`);
      } else if (probe.status === "present" && probe.sharedWith) {
        result.gaps.push(
          `The chat's Claude memory in ${probe.memory.directory} was kept: ${probe.sharedWith} uses the same folder.`,
        );
      } else if (probe.status === "present") {
        result.memories.push(probe.memory);
      }
    } catch (error) {
      result.gaps.push(
        `The chat's Claude memory under ${configDir} could not be checked: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
  return result;
}

/**
 * Removes each memory folder, then its project folder when nothing else is left in it (the
 * conversations' transcripts went with their delete). Returns what could not be removed.
 */
export async function removeChatMemory(
  memories: readonly ClaudeProjectMemory[],
): Promise<string[]> {
  const failures: string[] = [];
  for (const memory of memories) {
    try {
      await rm(memory.directory, { recursive: true, force: true });
    } catch (error) {
      failures.push(
        `Could not remove the chat's Claude memory ${memory.directory}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
      continue;
    }
    try {
      await rmdir(memory.projectDir);
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "ENOENT" || code === "ENOTEMPTY" || code === "EEXIST") continue;
      failures.push(
        `Could not remove the empty folder ${memory.projectDir}: ${
          error instanceof Error ? error.message : String(error)
        }`,
      );
    }
  }
  return failures;
}
