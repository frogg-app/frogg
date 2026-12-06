import { writeFileSync } from "node:fs";
import { createRequire, syncBuiltinESMExports } from "node:module";
import type { ChildProcess } from "node:child_process";

/**
 * Raise the kernel OOM score of every process the daemon spawns so that,
 * when a build or `npm ci` started from a worktree exhausts memory, the
 * kernel kills that child (or its descendants, which inherit the score)
 * instead of the daemon. Raising `oom_score_adj` on a same-user process
 * needs no privilege; lowering it does, which is why a user service cannot
 * protect the daemon with a negative OOMScoreAdjust.
 */
export const CHILD_OOM_SCORE_ADJ_ENV = "FROGG_CHILD_OOM_SCORE_ADJ";
export const DEFAULT_CHILD_OOM_SCORE_ADJ = 500;

const PATCHED = Symbol.for("frogg.childOomScorePatched");

export function resolveChildOomScoreAdj(env: NodeJS.ProcessEnv): number | null {
  const raw = env[CHILD_OOM_SCORE_ADJ_ENV]?.trim();
  if (raw === undefined || raw === "") return DEFAULT_CHILD_OOM_SCORE_ADJ;
  if (raw === "off" || raw === "0") return null;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > 1000) return DEFAULT_CHILD_OOM_SCORE_ADJ;
  return value;
}

type ScoreWriter = (pid: number, score: number) => void;

const writeProcScore: ScoreWriter = (pid, score) => {
  writeFileSync(`/proc/${pid}/oom_score_adj`, `${score}\n`);
};

export function raiseChildOomScore(
  child: ChildProcess | undefined,
  score: number,
  write: ScoreWriter = writeProcScore,
): void {
  const pid = child?.pid;
  if (typeof pid !== "number") return;
  try {
    write(pid, score);
  } catch {
    // The child may already have exited or the kernel may refuse; best effort.
  }
}

type SpawnLike = (...args: unknown[]) => ChildProcess;
type ChildProcessModule = Record<"spawn" | "exec" | "execFile" | "fork", SpawnLike>;

/** Patch node:child_process so all async spawns get the raised score. Linux only, idempotent. */
export function installChildOomScore(
  options: {
    platform?: NodeJS.Platform;
    env?: NodeJS.ProcessEnv;
    module?: ChildProcessModule;
    write?: ScoreWriter;
  } = {},
): boolean {
  if ((options.platform ?? process.platform) !== "linux") return false;
  const score = resolveChildOomScoreAdj(options.env ?? process.env);
  if (score === null) return false;
  const target =
    options.module ?? (createRequire(import.meta.url)("node:child_process") as ChildProcessModule);
  const flagged = target as unknown as Record<symbol, boolean>;
  if (flagged[PATCHED]) return true;
  for (const name of ["spawn", "exec", "execFile", "fork"] as const) {
    const original = target[name];
    const wrapped = function (this: unknown, ...args: unknown[]): ChildProcess {
      const child = original.apply(this, args);
      raiseChildOomScore(child, score, options.write);
      return child;
    };
    // Keep util.promisify.custom and friends so promisified execFile still resolves {stdout, stderr}.
    Object.defineProperties(wrapped, Object.getOwnPropertyDescriptors(original));
    target[name] = wrapped;
  }
  flagged[PATCHED] = true;
  if (!options.module) syncBuiltinESMExports();
  return true;
}
