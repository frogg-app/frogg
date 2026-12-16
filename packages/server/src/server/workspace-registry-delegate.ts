/**
 * The workspace registry's single writer switch (`FROGG_RS_NATIVE_WORKSPACES`, phase 3 of
 * docs/plans/rust-daemon-full-port.md). With it on behind the Rust front, Node never writes
 * `projects/projects.json` or `projects/workspaces.json`: each registry mutation is queued here as
 * a record-level change, the front long-polls `/internal/front/registry?after=<seq>`, applies it
 * to the file under its own lock (the same lock its native RPCs write under), and acknowledges it
 * at `/internal/front/registry-ack`. When the front changes the files itself it posts
 * `/internal/front/registry-changed`, and Node reloads its cache and publishes the difference.
 */

export function rustOwnsWorkspaceRegistry(env: NodeJS.ProcessEnv = process.env): boolean {
  return /^(1|true|yes|on)$/i.test((env.FROGG_RS_NATIVE_WORKSPACES ?? "").trim());
}

export type RegistryFile = "projects" | "workspaces";

export interface RegistryChanges<TRecord = unknown> {
  upserts: TRecord[];
  removes: string[];
}

export interface RegistryWrite extends RegistryChanges {
  seq: number;
  file: RegistryFile;
}

export interface RegistryWriteOutbox {
  /**
   * Resolves once the front has written the change; rejects on its error or a timeout. Until the
   * front first polls (the worker is still starting, before it reports ready), changes are queued
   * in order and resolve at once, so startup work never waits on a front that cannot poll yet.
   */
  submit(file: RegistryFile, changes: RegistryChanges): Promise<void>;
  /** Writes after `after`, waiting up to `timeoutMs` for one when there are none. */
  take(after: number, timeoutMs: number): Promise<RegistryWrite[]>;
  ack(seq: number, error: string | null): void;
}

/** How long a mutation waits for the front (restarting, or not polling) before it fails. */
const DEFAULT_ACK_TIMEOUT_MS = 15_000;

export function createRegistryWriteOutbox(options?: {
  ackTimeoutMs?: number;
}): RegistryWriteOutbox {
  const ackTimeoutMs = options?.ackTimeoutMs ?? DEFAULT_ACK_TIMEOUT_MS;
  let seq = 0;
  const queue: RegistryWrite[] = [];
  const pending = new Map<
    number,
    { resolve: () => void; reject: (error: Error) => void; timer: NodeJS.Timeout }
  >();
  const waiters = new Set<() => void>();
  let frontPolled = false;

  const settle = (id: number, error: string | null) => {
    const index = queue.findIndex((write) => write.seq === id);
    if (index >= 0) queue.splice(index, 1);
    const entry = pending.get(id);
    if (!entry) return;
    pending.delete(id);
    clearTimeout(entry.timer);
    if (error === null) entry.resolve();
    else entry.reject(new Error(error));
  };

  return {
    submit(file, changes) {
      seq += 1;
      const id = seq;
      queue.push({ seq: id, file, upserts: changes.upserts, removes: changes.removes });
      for (const wake of Array.from(waiters)) wake();
      if (!frontPolled) return Promise.resolve();
      const done = new Promise<void>((resolve, reject) => {
        const timer = setTimeout(
          () => settle(id, "Workspace registry write timed out waiting for the Rust front"),
          ackTimeoutMs,
        );
        timer.unref?.();
        pending.set(id, { resolve, reject, timer });
      });
      return done;
    },
    async take(after, timeoutMs) {
      frontPolled = true;
      // A poll acknowledges everything up to `after` (write-behind entries have no ack).
      for (let i = queue.length - 1; i >= 0; i -= 1) {
        if (queue[i]!.seq <= after && !pending.has(queue[i]!.seq)) queue.splice(i, 1);
      }
      if (timeoutMs > 0 && !queue.some((write) => write.seq > after)) {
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
      return queue.filter((write) => write.seq > after);
    },
    ack(id, error) {
      settle(id, error);
    },
  };
}

/** Record-level difference between two registry snapshots, in `next` order. */
export function diffRegistryRecords<TRecord>(
  previous: ReadonlyMap<string, TRecord>,
  next: ReadonlyMap<string, TRecord>,
): RegistryChanges<TRecord> {
  const upserts: TRecord[] = [];
  for (const [id, record] of next) {
    if (previous.get(id) !== record) upserts.push(record);
  }
  const removes = [...previous.keys()].filter((id) => !next.has(id));
  return { upserts, removes };
}
