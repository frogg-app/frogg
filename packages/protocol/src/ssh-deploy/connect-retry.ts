import type { ExecuteScript, ExecutionInput, ExecutionResult } from "./execute.js";

/**
 * ssh exits 255 with one of these when it never got a session: nothing ran on
 * the host, so running the step again is safe. Hosts that rate-limit SSH
 * (`ufw limit` drops a 6th connection inside 30 s) fail exactly like this, and
 * a deploy opens several connections in quick succession.
 */
const CONNECT_FAILURE =
  /connect to host .* port \d+: (connection timed out|operation timed out|connection refused|no route to host|network is unreachable)|connection reset by peer|connection closed by remote host|kex_exchange_identification|banner exchange/iu;

/** Long enough together to outlast a 30 s rate-limit window. */
export const DEFAULT_CONNECT_RETRY_DELAYS_MS = [12_000, 30_000];

export const CONNECT_RETRY_HINT =
  "The host did not accept the SSH connection. It may limit how often new SSH connections are opened (for example `ufw limit`); wait half a minute and try again.";

export function isSshConnectFailure(result: ExecutionResult): boolean {
  return result.code === 255 && !result.stdout.trim() && CONNECT_FAILURE.test(result.stderr);
}

/** For callers that only see ssh's message (tunnels, forwards). */
export function isSshConnectFailureText(text: string): boolean {
  return CONNECT_FAILURE.test(text);
}

/**
 * Runs a step again, after a pause, when ssh could not connect at all. An
 * upload is not replayed: its body stream has been consumed.
 */
export function withConnectRetry(
  execute: ExecuteScript,
  options: {
    delaysMs?: readonly number[];
    sleep?: (ms: number, signal: AbortSignal) => Promise<void>;
  } = {},
): ExecuteScript {
  const delays = options.delaysMs ?? DEFAULT_CONNECT_RETRY_DELAYS_MS;
  const sleep = options.sleep ?? abortableSleep;
  const wrapped: ExecuteScript = async (input: ExecutionInput) => {
    for (let attempt = 0; ; attempt += 1) {
      const result = await execute(input);
      if (!isSshConnectFailure(result)) return result;
      const delay = input.body ? undefined : delays[attempt];
      if (delay === undefined) {
        return { ...result, stderr: `${result.stderr.trim()}\n${CONNECT_RETRY_HINT}` };
      }
      input.onLine?.(
        "stderr",
        `SSH could not connect; retrying in ${Math.round(delay / 1000)} s (attempt ${attempt + 2} of ${delays.length + 1})`,
      );
      await sleep(delay, input.signal);
    }
  };
  wrapped.supportsBody = execute.supportsBody;
  return wrapped;
}

export function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    signal.throwIfAborted();
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal.reason instanceof Error ? signal.reason : new Error("Cancelled"));
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}
