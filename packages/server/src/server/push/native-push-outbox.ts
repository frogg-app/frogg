import type { PushPayload } from "./push-service.js";

/**
 * Push deliveries the Rust front makes when it owns Expo delivery (`FROGG_RS_NATIVE_PUSH=1`).
 * Node keeps the decision (attention policy, client presence) and the token store; each
 * delivery it would have sent to Expo is queued here, and the front long-polls
 * `/internal/front/push?after=<seq>`, sends it, and reports tokens Expo rejected at
 * `/internal/front/push-revoke`.
 */
export interface NativePushDelivery {
  seq: number;
  tokens: string[];
  payload: PushPayload;
}

export interface NativePushOutbox {
  deliver(tokens: string[], payload: PushPayload): Promise<void>;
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
    async deliver(tokens, payload) {
      seq += 1;
      queue.push({ seq, tokens, payload });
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
