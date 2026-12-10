import type { PluginContext } from "@frogg/plugin-api";
import {
  DEFAULT_BUDGET,
  HARD_MAX_CONCURRENCY,
  decide,
  estimateRate,
  observedPctPerJobHour,
  type BudgetDecision,
  type BudgetSettings,
  type UsageSample,
  type UsageSnapshot,
} from "./budget.js";
import { jobPrompt, pickJobs, type FtmJob } from "./queue.js";
import { fetchClaudeUsage } from "./usage.js";

const ACTOR = { actor: "ftm" };
const list = (v: string) =>
  v
    .split(",")
    .map((x) => x.trim())
    .filter(Boolean);
const LABEL = "ftm";

interface FtmSettings extends BudgetSettings {
  /** Off by default: nothing runs until the user opts in. */
  enabled: boolean;
  /** Dry run by default: decisions are logged, no agent is started or killed. */
  dryRun: boolean;
  tickMinutes: number;
  /** Workspace the job agents start in (each makes its own git worktree from there). */
  workspaceId: string | null;
  /** Comma-separated (settings fields are scalars). */
  projectIds: string;
  todoCategory: string;
  /** Comma-separated review targets (paths or areas). */
  reviews: string;
  model: string;
  branchPrefix: string;
  claudeConfigDir: string | null;
}

const DEFAULTS: FtmSettings = {
  ...DEFAULT_BUDGET,
  enabled: false,
  dryRun: true,
  tickMinutes: 10,
  workspaceId: null,
  projectIds: "",
  todoCategory: "ftm",
  reviews: "",
  model: "opus",
  branchPrefix: "ftm/",
  claudeConfigDir: null,
};

interface Status {
  at: string | null;
  usage: UsageSnapshot | null;
  decision: BudgetDecision | null;
  rate: number | null;
  running: { agentId: string; job: string }[];
  lastActions: string[];
  error: string | null;
}

export default function activate(ctx: PluginContext): void {
  const samples: UsageSample[] = [];
  const status: Status = {
    at: null,
    usage: null,
    decision: null,
    rate: null,
    running: [],
    lastActions: [],
    error: null,
  };

  async function settings(): Promise<FtmSettings> {
    const all = (await ctx.settings.all()) as Partial<FtmSettings>;
    const s = { ...DEFAULTS, ...all };
    if (!s.workspaceId) s.workspaceId = null;
    s.maxConcurrency = Math.min(HARD_MAX_CONCURRENCY, s.maxConcurrency);
    return s;
  }

  async function ftmAgents() {
    const live = new Set(["running", "idle", "initializing"]);
    return (await ctx.agents.list()).filter((a) => a.labels?.role === LABEL && live.has(a.status));
  }

  async function tick(force = false): Promise<Status> {
    const s = await settings();
    const actions: string[] = [];
    try {
      if (!s.enabled && !force) {
        status.error = null;
        status.lastActions = ["disabled"];
        return status;
      }
      const usage = await fetchClaudeUsage(s.claudeConfigDir ?? undefined);
      const agents = await ftmAgents();
      const now = Date.now();
      samples.push({ at: now, utilizationPct: usage.utilizationPct, running: agents.length });
      while (samples.length > 200) samples.shift();
      const rate = estimateRate(s.pctPerJobHour, observedPctPerJobHour(samples));
      const d = decide(usage, now, agents.length, s, rate);
      Object.assign(status, {
        at: new Date(now).toISOString(),
        usage,
        decision: d,
        rate,
        error: null,
      });

      if (d.phase === "kill") {
        for (const a of agents) {
          actions.push(`kill ${a.id} (${a.labels?.ftmJob ?? "?"})`);
          if (!s.dryRun) {
            await ctx.agents.cancel(a.id, ACTOR).catch(() => {});
            await ctx.agents.archive(a.id, ACTOR).catch(() => {});
          }
        }
      } else if (d.phase === "launch") {
        const active = new Set(agents.map((a) => a.labels?.ftmJob ?? ""));
        const todos = (
          await Promise.all(
            list(s.projectIds).map((p) => ctx.todos.list(p, { status: ["ready", "backlog"] })),
          )
        ).flat();
        const jobs = pickJobs(todos, list(s.reviews), s.todoCategory, active, d.launch);
        if (!s.workspaceId) actions.push("no workspaceId set; cannot launch");
        else for (const job of jobs) actions.push(await launch(job, s));
        if (jobs.length === 0) actions.push("queue empty");
      }
      status.running = (await ftmAgents()).map((a) => ({
        agentId: a.id,
        job: a.labels?.ftmJob ?? "",
      }));
    } catch (err) {
      status.error = err instanceof Error ? err.message : String(err);
      ctx.log.warn(`ftm tick failed: ${status.error}`);
    }
    status.lastActions = actions.map((a) => (s.dryRun ? `[dry-run] ${a}` : a));
    if (actions.length) ctx.log.info(`ftm: ${status.lastActions.join("; ")}`);
    ctx.ui.setBadge("ftm.status", status.running.length ? String(status.running.length) : null);
    return status;
  }

  async function launch(job: FtmJob, s: FtmSettings): Promise<string> {
    if (s.dryRun) return `launch ${job.key}`;
    const agent = await ctx.agents.create({
      ...ACTOR,
      workspaceId: s.workspaceId!,
      provider: "claude",
      model: s.model,
      modeId: "bypassPermissions",
      title: `FTM: ${job.title}`,
      labels: { role: LABEL, ftmJob: job.key },
      prompt: jobPrompt(job, s.branchPrefix),
    });
    if (job.kind === "todo") {
      await ctx.todos
        .addNote(job.projectId, job.todoId, `FTM started agent ${agent.id}`, ACTOR)
        .catch(() => {});
    }
    return `launched ${job.key} as ${agent.id}`;
  }

  let timer: ReturnType<typeof setTimeout> | null = null;
  const schedule = async () => {
    const s = await settings().catch(() => DEFAULTS);
    timer = setTimeout(
      async () => {
        await tick().catch(() => {});
        if (!ctx.signal.aborted) void schedule();
      },
      Math.max(1, s.tickMinutes) * 60_000,
    );
  };
  void schedule();
  ctx.signal.addEventListener("abort", () => timer && clearTimeout(timer));

  ctx.rpc.handle("ftm.status", async () => status);
  ctx.rpc.handle("ftm.tick", async () => tick(true));
  ctx.rpc.handle("ftm.settings", async () => settings());
  ctx.rpc.handle("ftm.killAll", async () => {
    const s = await settings();
    const agents = await ftmAgents();
    if (!s.dryRun) for (const a of agents) await ctx.agents.archive(a.id, ACTOR).catch(() => {});
    return { killed: agents.map((a) => a.id), dryRun: s.dryRun };
  });
}

export function deactivate(): void {}
