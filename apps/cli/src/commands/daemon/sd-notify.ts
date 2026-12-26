import { spawn } from "node:child_process";

import { probeLocalDaemonReadiness } from "./readiness.js";

/**
 * systemd `Type=notify` for the Node supervisor fallback (`<PREFIX>_RS_FRONT=0`, or no Rust
 * binary). The Rust daemon notifies systemd itself; Node has no unix datagram sockets, so this
 * side shells out to `systemd-notify` (the unit sets `NotifyAccess=all`).
 *
 * READY=1 once the daemon answers `/api/identity`; WATCHDOG=1 every half watchdog period, only
 * while that probe still answers, so a wedged daemon stops the heartbeat and systemd restarts it.
 */
export interface SdNotifyDeps {
  env: NodeJS.ProcessEnv;
  probe(): Promise<boolean>;
  send(state: string): void;
  setInterval(fn: () => void, ms: number): { unref?(): void };
  clearInterval(handle: unknown): void;
}

const READY_POLL_MS = 1000;

export function systemdNotifyEnabled(env: NodeJS.ProcessEnv): boolean {
  return Boolean(env.NOTIFY_SOCKET?.trim());
}

export function watchdogIntervalMs(env: NodeJS.ProcessEnv): number | null {
  const usec = Number(env.WATCHDOG_USEC);
  if (!Number.isFinite(usec) || usec <= 0) return null;
  return Math.max(500, Math.floor(usec / 2000));
}

/** Strips the notify variables so the daemon and its agents never inherit them. */
export function stripNotifyEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  const { NOTIFY_SOCKET: _s, WATCHDOG_USEC: _u, WATCHDOG_PID: _p, ...rest } = env;
  return rest;
}

export function defaultSdNotifyDeps(home: string | undefined): SdNotifyDeps {
  return {
    env: process.env,
    probe: async () => (await probeLocalDaemonReadiness(home, 5000)) !== null,
    send: (state) => {
      const child = spawn("systemd-notify", state.split("\n"), {
        stdio: "ignore",
        env: process.env,
      });
      child.on("error", () => {});
    },
    setInterval: (fn, ms) => setInterval(fn, ms),
    clearInterval: (handle) => clearInterval(handle as NodeJS.Timeout),
  };
}

/**
 * Makes this process the unit's main one again, once the Rust daemon that had that role is gone.
 * systemd sees only its own children exit, and the daemon is ours: with agents still running in
 * the unit it would notice nothing until the watchdog runs out. It does see us exit.
 */
export function reclaimMainPid(env: NodeJS.ProcessEnv, timeoutMs = 2000): Promise<void> {
  if (!systemdNotifyEnabled(env)) return Promise.resolve();
  return new Promise((resolve) => {
    const child = spawn("systemd-notify", [`MAINPID=${process.pid}`], {
      stdio: "ignore",
      env,
      timeout: timeoutMs,
    });
    child.once("error", () => resolve());
    child.once("exit", () => resolve());
  });
}

/** Starts notifying; returns a stop function. A no-op without NOTIFY_SOCKET. */
export function startSystemdNotify(deps: SdNotifyDeps): () => void {
  if (!systemdNotifyEnabled(deps.env)) return () => {};
  const watchdogMs = watchdogIntervalMs(deps.env);
  let stopped = false;
  let ready = false;
  let busy = false;
  const handles: unknown[] = [];
  const tick = async () => {
    if (stopped || busy) return;
    busy = true;
    try {
      const alive = await deps.probe();
      if (stopped || !alive) return;
      if (!ready) {
        ready = true;
        deps.send("READY=1");
        if (watchdogMs !== null) {
          const handle = deps.setInterval(() => void tick(), watchdogMs);
          handle.unref?.();
          handles.push(handle);
        }
        deps.clearInterval(handles.shift());
        return;
      }
      deps.send("WATCHDOG=1");
    } catch {
      // A failed probe just skips this heartbeat.
    } finally {
      busy = false;
    }
  };
  const poll = deps.setInterval(() => void tick(), READY_POLL_MS);
  poll.unref?.();
  handles.push(poll);
  void tick();
  return () => {
    stopped = true;
    for (const handle of handles) deps.clearInterval(handle);
  };
}
