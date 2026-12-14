import type { ProbeTarget } from "./types";

/**
 * Loopback addresses a daemon on this machine can be reached at.
 *
 * A daemon's *bind* address is not a dial address. It may bind a loopback
 * address explicitly (`127.0.0.1`, `::1`) or a wildcard (`0.0.0.0`, `::`), and
 * a wildcard is not a destination — `::` cannot be connected to. Whichever it
 * chose, the matching loopback address reaches it, so a client on the same
 * machine never needs to know the bind string: it dials both families and
 * keeps whichever answers. `apps/cli/src/commands/daemon/listen-target.ts`
 * applies the same wildcard-to-loopback rule where a bind string *is* in hand;
 * that module lives in the CLI workspace and is not importable from the client.
 *
 * IPv4 is listed first so a dual-stack daemon is reported at `127.0.0.1`.
 */
const LOOPBACK_ADDRESSES = ["127.0.0.1", "::1"] as const;

/** The addresses a local daemon check probes, in preference order. */
export function loopbackProbeTargets(port: number): ProbeTarget[] {
  return LOOPBACK_ADDRESSES.map((ip) => ({ ip, port }));
}
