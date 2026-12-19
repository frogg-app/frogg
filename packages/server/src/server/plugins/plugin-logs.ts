// Recent log lines per plugin, for the plugin page's Logs tab. Kept in memory only: the daemon
// log stays the durable record. Readers long-poll `read` with the last sequence they saw.
import { setTimeout as sleep } from "node:timers/promises";

export type PluginLogLevel = "debug" | "info" | "warn" | "error";

export interface PluginLogEntry {
  seq: number;
  time: string;
  level: PluginLogLevel;
  message: string;
  /** The call's extra data as JSON, when it passed any. */
  detail: string | null;
}

const MAX_ENTRIES = 500;
const MAX_MESSAGE_CHARS = 4000;
export const MAX_LOG_WAIT_MS = 20_000;

function clip(text: string): string {
  return text.length > MAX_MESSAGE_CHARS ? `${text.slice(0, MAX_MESSAGE_CHARS)}…` : text;
}

function describe(detail: unknown): string | null {
  if (detail === undefined || detail === null) return null;
  if (detail instanceof Error) return clip(detail.stack ?? detail.message);
  try {
    const text = JSON.stringify(detail, (_key, value: unknown) =>
      value instanceof Error ? (value.stack ?? value.message) : value,
    );
    return !text || text === "{}" ? null : clip(text);
  } catch {
    return clip(String(detail));
  }
}

export class PluginLogs {
  private readonly entries = new Map<string, PluginLogEntry[]>();
  private readonly waiters = new Map<string, Set<AbortController>>();
  // One counter for every plugin, so a reinstall never reuses a sequence a reader has seen.
  private seq = 0;

  append(id: string, level: PluginLogLevel, message: string, detail?: unknown): void {
    const list = this.entries.get(id) ?? [];
    this.entries.set(id, list);
    list.push({
      seq: ++this.seq,
      time: new Date().toISOString(),
      level,
      message: clip(String(message)),
      detail: describe(detail),
    });
    if (list.length > MAX_ENTRIES) list.splice(0, list.length - MAX_ENTRIES);
    this.wake(id);
  }

  /** Entries after `after`; with none yet, waits up to `waitMs` for the next one. */
  async read(
    id: string,
    after = 0,
    waitMs = 0,
  ): Promise<{ entries: PluginLogEntry[]; next: number }> {
    // A cursor from before a daemon restart is ahead of this process: start over.
    const from = after > this.seq ? 0 : after;
    const newer = () => (this.entries.get(id) ?? []).filter((e) => e.seq > from);
    let entries = newer();
    if (!entries.length && waitMs > 0) {
      await this.wait(id, Math.min(waitMs, MAX_LOG_WAIT_MS));
      entries = newer();
    }
    return { entries, next: entries.at(-1)?.seq ?? from };
  }

  drop(id: string): void {
    this.entries.delete(id);
    this.wake(id);
  }

  /** Releases every waiting reader (daemon stop). */
  close(): void {
    for (const id of Array.from(this.waiters.keys())) this.wake(id);
  }

  private async wait(id: string, ms: number): Promise<void> {
    const set = this.waiters.get(id) ?? new Set();
    this.waiters.set(id, set);
    const waiter = new AbortController();
    set.add(waiter);
    // Aborted by `wake`; running out the clock and being woken both just end the wait.
    await sleep(ms, undefined, { signal: waiter.signal, ref: false }).catch(() => undefined);
    set.delete(waiter);
    if (!set.size && this.waiters.get(id) === set) this.waiters.delete(id);
  }

  private wake(id: string): void {
    for (const waiter of Array.from(this.waiters.get(id) ?? [])) waiter.abort();
  }
}
