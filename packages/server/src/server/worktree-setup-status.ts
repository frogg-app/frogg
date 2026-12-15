import { mkdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { getFroggWorktreeMetadataPath } from "../utils/worktree-metadata.js";
import { getWorktreeSetupCommands } from "../utils/worktree.js";
import { isRealpathInsideRoot } from "../utils/path.js";

interface RunningWorktreeSetup {
  commands: string[];
  statusPath: string;
}

export interface WorktreeSetupRun {
  finish(status: "completed" | "failed"): void;
}

function writeStatus(statusPath: string, status: "running" | "completed" | "failed"): void {
  mkdirSync(dirname(statusPath), { recursive: true });
  const tempPath = `${statusPath}.tmp`;
  writeFileSync(tempPath, `${JSON.stringify({ status })}\n`);
  renameSync(tempPath, statusPath);
}

/**
 * Worktrees whose setup commands have not finished. Agents start while setup runs, so they are
 * told about it at launch; otherwise they see missing dependencies, install them, and the two
 * installs corrupt each other. Status is a file in the worktree's git dir because a sandboxed
 * agent can read it without reaching the daemon.
 */
export class WorktreeSetupStatusTracker {
  private readonly running = new Map<string, RunningWorktreeSetup>();

  /** Call before any agent can launch in the worktree. Null when there is no setup to run. */
  begin(input: { worktreePath: string; workspaceCwd: string }): WorktreeSetupRun | null {
    const commands = getWorktreeSetupCommands(input.workspaceCwd);
    if (commands.length === 0) return null;
    const statusPath = join(
      dirname(getFroggWorktreeMetadataPath(input.worktreePath)),
      "setup-status.json",
    );
    writeStatus(statusPath, "running");
    const entry = { commands, statusPath };
    this.running.set(input.worktreePath, entry);
    return {
      finish: (status) => {
        if (this.running.get(input.worktreePath) !== entry) return;
        this.running.delete(input.worktreePath);
        try {
          writeStatus(statusPath, status);
        } catch {
          // Never leave a stale "running" behind for an agent to wait on.
          rmSync(statusPath, { force: true });
        }
      },
    };
  }

  /** Launch context for an agent in `cwd`, or null when no setup is running there. */
  promptFor(cwd: string): string | null {
    for (const [worktreePath, setup] of this.running) {
      if (isRealpathInsideRoot(worktreePath, cwd)) return buildRunningSetupPrompt(setup);
    }
    return null;
  }
}

function buildRunningSetupPrompt(setup: RunningWorktreeSetup): string {
  return [
    "This worktree was just created and its setup commands were still running in the background when you started:",
    ...setup.commands.map((command) => `- \`${command.replace(/\s*\n\s*/g, "; ")}\``),
    `Until setup finishes, dependencies and build output may be missing or incomplete. That is expected: do not install dependencies, run the setup commands yourself, or build, test or start the project, because two installs in one folder corrupt each other. Reading and editing source files is fine.`,
    `Setup status is in \`${setup.statusPath}\`. Before your first command that needs dependencies, wait in one shell command until its status is no longer "running" (or the file is gone). On "completed", carry on. On "failed", setup has stopped and you may run the remaining setup commands yourself. If it is still "running" after 15 minutes, check whether the setup processes are alive before doing anything else.`,
  ].join("\n");
}
