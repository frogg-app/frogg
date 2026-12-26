/**
 * Up to 1.8.0-next.39 the Rust daemon made itself its unit's main process. systemd does not wait
 * for a main process it did not start: it sends SIGTERM and SIGKILL together, so the daemon dies
 * before it marks the turns in flight and the next daemon does not continue them.
 *
 * This shell script asks such a daemon to stop and waits until it has, ahead of the `systemctl`
 * that stops or restarts the unit. No `${...}` in it: systemd-run fills those in itself. It does nothing for any other daemon. install.sh has a copy.
 */
export function gracefulStopScript(unit: string): string {
  const name = unit.endsWith(".service") ? unit : `${unit}.service`;
  return [
    `pid=$(systemctl --user show '${name}' --property=MainPID --value 2>/dev/null)`,
    `if [ "$pid" -gt 1 ] 2>/dev/null; then`,
    `parent=$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ')`,
    `if [ -n "$parent" ] && grep -Fq '/${name}' "/proc/$parent/cgroup" 2>/dev/null; then`,
    `kill -TERM "$pid" 2>/dev/null; n=0`,
    `while kill -0 "$pid" 2>/dev/null && [ "$n" -lt 100 ]; do sleep 0.2; n=$((n + 1)); done`,
    `fi`,
    `fi`,
  ].join("\n");
}

/** Longer than the script waits for the daemon. */
export const GRACEFUL_STOP_TIMEOUT_MS = 25_000;
