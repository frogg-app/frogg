import type pino from "pino";

import type { ManagedAgent } from "./agent-manager.js";

const MINUTE_MS = 60_000;

export interface IdleRuntimePolicy {
  /** Every process idle this long is stopped. */
  maxIdleMs: number;
  /** Beyond this many idle processes, the longest idle are stopped early. */
  maxIdleCount: number;
  /** Early stops still leave a process alone until it has been idle this long. */
  minIdleMs: number;
}

export const DEFAULT_IDLE_RUNTIME_POLICY: IdleRuntimePolicy = {
  maxIdleMs: 30 * MINUTE_MS,
  maxIdleCount: 5,
  minIdleMs: 5 * MINUTE_MS,
};

export interface IdleRuntimeReaperOptions {
  listAgents: () => ManagedAgent[];
  hasInFlightRun: (agentId: string) => boolean;
  logger: pino.Logger;
  policy?: IdleRuntimePolicy;
  intervalMs?: number;
  now?: () => number;
}

/**
 * Stops provider processes that idle agents leave running, so open sessions do not pile up in the
 * host's memory. The agent itself stays loaded and idle: the provider session starts a new process
 * and resumes the conversation when it is next used. Which processes are safe to stop is the
 * provider session's decision (`AgentSession.getIdleRuntimeSince`).
 */
export class IdleRuntimeReaper {
  private timer: NodeJS.Timeout | null = null;
  private sweeping = false;

  constructor(private readonly options: IdleRuntimeReaperOptions) {}

  start(): void {
    if (this.timer) return;
    this.timer = setInterval(() => void this.sweep(), this.options.intervalMs ?? MINUTE_MS);
    this.timer.unref?.();
  }

  stop(): void {
    if (this.timer) clearInterval(this.timer);
    this.timer = null;
  }

  async sweep(): Promise<void> {
    if (this.sweeping) return;
    this.sweeping = true;
    try {
      await Promise.all(this.selectExpired().map((agent) => this.release(agent)));
    } finally {
      this.sweeping = false;
    }
  }

  private selectExpired(): ManagedAgent[] {
    const policy = this.options.policy ?? DEFAULT_IDLE_RUNTIME_POLICY;
    const now = (this.options.now ?? Date.now)();
    const idle = this.options
      .listAgents()
      .flatMap((agent) => {
        if (agent.lifecycle !== "idle" && agent.lifecycle !== "error") return [];
        if (agent.pendingReplacement || agent.pendingPermissions.size > 0) return [];
        if (this.options.hasInFlightRun(agent.id)) return [];
        const since = agent.session.getIdleRuntimeSince?.() ?? null;
        return since === null ? [] : [{ agent, idleMs: now - since }];
      })
      .sort((a, b) => b.idleMs - a.idleMs);
    const excess = idle.length - policy.maxIdleCount;
    return idle
      .filter(
        ({ idleMs }, index) =>
          idleMs >= policy.maxIdleMs || (index < excess && idleMs >= policy.minIdleMs),
      )
      .map(({ agent }) => agent);
  }

  private async release(agent: ManagedAgent): Promise<void> {
    try {
      if (await agent.session?.releaseIdleRuntime?.()) {
        this.options.logger.info(
          { agentId: agent.id, provider: agent.provider },
          "Stopped an idle agent's provider process",
        );
      }
    } catch (error) {
      this.options.logger.warn(
        { err: error, agentId: agent.id },
        "Could not stop an idle agent's provider process",
      );
    }
  }
}
