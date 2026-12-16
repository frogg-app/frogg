/**
 * The relay transport the Rust front should run when it owns the relay sockets
 * (`FROGG_RS_NATIVE_RELAY=1`). Node's relay runtime keeps config authority and sets
 * this; the front long-polls it at `/internal/front/relay`.
 */
export interface NativeRelayConfig {
  endpoint: string;
  useTls: boolean;
  serverId: string;
}

export interface NativeRelaySnapshot {
  version: number;
  relay: NativeRelayConfig | null;
}

export interface NativeRelayDesire {
  get(): NativeRelayConfig | null;
  set(next: NativeRelayConfig | null): void;
  /** Resolves once the version differs from `after`, or after `timeoutMs` with the current one. */
  wait(after: number, timeoutMs: number): Promise<NativeRelaySnapshot>;
}

export function createNativeRelayDesire(): NativeRelayDesire {
  let version = 0;
  let relay: NativeRelayConfig | null = null;
  const waiters = new Set<() => void>();
  const snapshot = (): NativeRelaySnapshot => ({ version, relay });
  return {
    get: () => relay,
    set(next) {
      relay = next;
      version += 1;
      for (const wake of Array.from(waiters)) wake();
    },
    async wait(after, timeoutMs) {
      if (after === version) {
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
      return snapshot();
    },
  };
}
