import type { PushPayload } from "./push-service.js";

/**
 * Pushes Node raises for the Rust front when it owns push (`FROGG_RS_NATIVE_PUSH=1`). The front
 * owns the token store, client presence and Expo delivery; Node, while it still runs agents and
 * terminals, queues each attention event (with the target the attention policy checks focus
 * against) or unconditional push (storage alerts) here. The front long-polls
 * `/internal/front/push?after=<seq>`, decides, and sends.
 */
export interface NativePushAttention {
  focusTarget: { kind: "agent" | "terminal"; id: string };
  pushEligible: boolean;
}

export interface NativePushDelivery {
  seq: number;
  payload: PushPayload;
  /** Absent: push unconditionally. */
  attention?: NativePushAttention;
}

export interface NativePushOutbox {
  deliver(payload: PushPayload, attention?: NativePushAttention): Promise<void>;
  /** Deliveries after `after`, waiting up to `timeoutMs` for one when there are none. */
  take(after: number, timeoutMs: number): Promise<NativePushDelivery[]>;
}

/** Undelivered pushes kept for a front that is not polling (restarting); oldest dropped. */
const MAX_QUEUED = 100;

export function createNativePushOutbox(): NativePushOutbox {
  let seq = 0;
  let queue: NativePushDelivery[] = [];
  const waiters = new Set<() => void>();
  return {
    async deliver(payload, attention) {
      seq += 1;
      queue.push({ seq, payload, ...(attention ? { attention } : {}) });
      if (queue.length > MAX_QUEUED) queue = queue.slice(-MAX_QUEUED);
      for (const wake of Array.from(waiters)) wake();
    },
    async take(after, timeoutMs) {
      // A poll acknowledges everything up to `after`.
      queue = queue.filter((item) => item.seq > after);
      if (queue.length === 0) {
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
      return queue.filter((item) => item.seq > after);
    },
  };
}
