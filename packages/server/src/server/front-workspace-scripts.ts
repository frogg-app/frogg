import type { WorkspaceScriptPayload } from "@frogg/protocol/messages";
import { rustOwnsWorkspaceRegistry } from "./workspace-registry-delegate.js";

/**
 * Workspace scripts owned by the Rust front (`FROGG_RS_NATIVE_WORKSPACES`, phase 3 of
 * docs/plans/rust-daemon-full-port.md). The front runs scripts in its own terminals and owns
 * their runtime state, ports, proxy routes and health. Node keeps no script state:
 *
 * - the front pushes each workspace's scripts payload to `/internal/front/script-status`; Node
 *   caches it for the workspace descriptors it builds and broadcasts `script_status_update`;
 * - Node-side callers (agent MCP tools served by Node, branch-change detection, archive
 *   teardown) queue an operation here, which the front long-polls at
 *   `/internal/front/scripts-ops` and answers at `/internal/front/scripts-ops-ack`.
 */

export type FrontScriptOp =
  | { op: "list"; workspaceId: string }
  | { op: "start"; workspaceId: string; scriptName: string }
  | { op: "stop"; workspaceId: string; scriptName: string }
  | { op: "branch"; workspaceId: string; newBranch: string | null }
  | { op: "stop-workspace"; workspaceId: string };

export type QueuedFrontScriptOp = FrontScriptOp & { seq: number };

export interface FrontWorkspaceScripts {
  /** The front's last payload for the workspace, or null when it has none. */
  cached(workspaceId: string): WorkspaceScriptPayload[] | null;
  setCached(workspaceId: string, scripts: WorkspaceScriptPayload[]): void;
  /** Runs an operation in the front; rejects with its error message. */
  call<T = Record<string, unknown>>(op: FrontScriptOp): Promise<T>;
  /** Queues an operation without waiting for it. */
  notify(op: FrontScriptOp): void;
  take(after: number, timeoutMs: number): Promise<QueuedFrontScriptOp[]>;
  ack(seq: number, result: unknown, error: string | null): void;
}

/**
 * The front owns scripts when it owns the workspace registry, this worker sits behind it (a
 * channel secret), and its terminals are native (FROGG_RS_NATIVE_TERMINALS, default on).
 */
export function createFrontWorkspaceScriptsForEnv(
  frontSecret: string | null | undefined,
  env: NodeJS.ProcessEnv = process.env,
): FrontWorkspaceScripts | null {
  const terminalsNative = !/^(0|false|off|no)$/i.test((env.FROGG_RS_NATIVE_TERMINALS ?? "").trim());
  return rustOwnsWorkspaceRegistry(env) && frontSecret && terminalsNative
    ? createFrontWorkspaceScripts()
    : null;
}

/** How long an operation waits for the front (a start may run a port script for 10s). */
const DEFAULT_CALL_TIMEOUT_MS = 30_000;

export function createFrontWorkspaceScripts(options?: {
  callTimeoutMs?: number;
}): FrontWorkspaceScripts {
  const callTimeoutMs = options?.callTimeoutMs ?? DEFAULT_CALL_TIMEOUT_MS;
  const cache = new Map<string, WorkspaceScriptPayload[]>();
  let seq = 0;
  const queue: QueuedFrontScriptOp[] = [];
  const pending = new Map<
    number,
    {
      resolve: (value: unknown) => void;
      reject: (error: Error) => void;
      timer: NodeJS.Timeout;
    }
  >();
  const waiters = new Set<() => void>();

  const enqueue = (op: FrontScriptOp): number => {
    seq += 1;
    queue.push({ ...op, seq });
    for (const wake of Array.from(waiters)) wake();
    return seq;
  };

  const settle = (id: number, result: unknown, error: string | null) => {
    const index = queue.findIndex((op) => op.seq === id);
    if (index >= 0) queue.splice(index, 1);
    const entry = pending.get(id);
    if (!entry) return;
    pending.delete(id);
    clearTimeout(entry.timer);
    if (error === null) entry.resolve(result ?? {});
    else entry.reject(new Error(error));
  };

  return {
    cached(workspaceId) {
      return cache.get(workspaceId) ?? null;
    },
    setCached(workspaceId, scripts) {
      cache.set(workspaceId, scripts);
    },
    call<T>(op: FrontScriptOp): Promise<T> {
      const id = enqueue(op);
      return new Promise<T>((resolve, reject) => {
        const timer = setTimeout(
          () => settle(id, null, "Workspace script request timed out waiting for the Rust front"),
          callTimeoutMs,
        );
        timer.unref?.();
        pending.set(id, {
          resolve: resolve as (value: unknown) => void,
          reject,
          timer,
        });
      });
    },
    notify(op) {
      if (op.op === "stop-workspace") cache.delete(op.workspaceId);
      enqueue(op);
    },
    async take(after, timeoutMs) {
      // A poll past an entry with nobody waiting (a notify) retires it.
      for (let i = queue.length - 1; i >= 0; i -= 1) {
        if (queue[i]!.seq <= after && !pending.has(queue[i]!.seq)) queue.splice(i, 1);
      }
      if (timeoutMs > 0 && !queue.some((op) => op.seq > after)) {
        await new Promise<void>((wake) => {
          const timer = setTimeout(finish, timeoutMs);
          timer.unref?.();
          waiters.add(finish);
          function finish(): void {
            clearTimeout(timer);
            waiters.delete(finish);
            // oxlint-disable-next-line eslint-plugin-promise/no-multiple-resolved -- a second call is a no-op
            wake();
          }
        });
      }
      return queue.filter((op) => op.seq > after);
    },
    ack(id, result, error) {
      settle(id, result, error);
    },
  };
}

/**
 * The scripts payload Node serves: its own config-derived projection (every configured script,
 * stopped, since Node runs none) with the front's payload laid over it script by script, plus
 * running scripts the front knows that frogg.json no longer lists.
 */
export function mergeFrontScriptPayloads(
  base: WorkspaceScriptPayload[],
  front: WorkspaceScriptPayload[] | null,
): WorkspaceScriptPayload[] {
  if (!front) return base;
  const byName = new Map(front.map((script) => [script.scriptName, script] as const));
  const merged = base.map((script) => byName.get(script.scriptName) ?? script);
  const listed = new Set(base.map((script) => script.scriptName));
  for (const script of front) {
    if (!listed.has(script.scriptName) && script.lifecycle === "running") merged.push(script);
  }
  return merged.sort((left, right) =>
    left.scriptName.localeCompare(right.scriptName, undefined, {
      numeric: true,
      sensitivity: "base",
    }),
  );
}
