import { execFile } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statfsSync, statSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { assertServiceCommandAllowed } from "../service/unit-guard.js";

/**
 * Everything the status page shows, gathered without the daemon's help so it
 * still works when the daemon is down. Every probe goes through `deps` so the
 * snapshot is testable against a scratch home with canned command output.
 */

export type Exec = (program: string, args: string[], timeoutMs?: number) => Promise<string | null>;

export interface CollectDeps {
  exec: Exec;
  fetchJson: (url: string) => Promise<unknown | null>;
  now: () => number;
  readProcStat: () => string | null;
  platform: NodeJS.Platform;
}

export interface CollectInput {
  froggHome: string;
  /** systemd user unit of the daemon. */
  unit: string;
  /** `http://127.0.0.1:<port>` of the daemon, or null for a unix-socket daemon. */
  daemonBase: string | null;
  cliVersion: string;
}

export interface RestartEvent {
  at: string;
  kind: "started" | "stopped" | "crashed" | "watchdog" | "restart";
  message: string;
}

export interface ProcessRow {
  pid: number;
  ppid: number;
  cpu: number;
  rssBytes: number;
  elapsed: string;
  command: string;
  role: "daemon" | "agent" | "child";
}

export interface DeviceRow {
  name: string;
  role: string;
  lastSeenAt: string | null;
  online: boolean;
}

export interface SizeRow {
  name: string;
  bytes: number;
}

export interface Snapshot {
  generatedAt: string;
  daemon: {
    up: boolean;
    reachable: boolean;
    activeState: string;
    subState: string;
    pid: number | null;
    startedAt: string | null;
    uptimeSeconds: number | null;
    lastWatchdogAt: string | null;
    restartCount: number | null;
    history: RestartEvent[];
    logTail: string[];
    unit: string;
    systemd: boolean;
  };
  system: {
    hostname: string;
    cpuPercent: number | null;
    cpuCount: number;
    load: [number, number, number];
    memTotal: number;
    memAvailable: number;
    swapTotal: number;
    swapFree: number;
    processes: ProcessRow[];
  };
  storage: {
    diskTotal: number | null;
    diskFree: number | null;
    froggHomeBytes: number | null;
    worktreesBytes: number | null;
    logsBytes: number;
    largestWorktrees: SizeRow[];
  };
  clients: {
    daemonUp: boolean;
    /** Live client connections the daemon reports; null when it is down. */
    connected: number | null;
    devices: DeviceRow[];
  };
  version: {
    cli: string;
    daemon: string | null;
    channel: string;
    serverId: string | null;
    listen: string | null;
  };
}

export function defaultDeps(): CollectDeps {
  return {
    exec: (program, args, timeoutMs = 5000) =>
      new Promise((resolve) => {
        assertServiceCommandAllowed(program, args);
        execFile(
          program,
          args,
          { timeout: timeoutMs, maxBuffer: 4 * 1024 * 1024, env: { ...process.env, LC_ALL: "C" } },
          (error, stdout) => resolve(error && !stdout ? null : String(stdout)),
        );
      }),
    fetchJson: async (url) => {
      try {
        const response = await fetch(url, { signal: AbortSignal.timeout(1500) });
        return response.ok ? await response.json() : null;
      } catch {
        return null;
      }
    },
    now: () => Date.now(),
    readProcStat: () => {
      try {
        return readFileSync("/proc/stat", "utf8");
      } catch {
        return null;
      }
    },
    platform: process.platform,
  };
}

/** `-next.N` ships Frogg Next, `-beta.N` the beta line, a bare version stable. */
export function channelOf(version: string | null): string {
  if (!version) return "unknown";
  if (/-next\./.test(version)) return "next";
  if (/-(beta|rc)\./.test(version)) return "beta";
  if (/-/.test(version)) return "dev";
  return "stable";
}

/** `systemctl show` key=value output. */
export function parseSystemctlShow(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split("\n")) {
    const eq = line.indexOf("=");
    if (eq > 0) out[line.slice(0, eq)] = line.slice(eq + 1);
  }
  return out;
}

function systemdTime(value: string | undefined): string | null {
  if (!value || value === "n/a" || value === "0") return null;
  const parsed = Date.parse(value.replace(/^\w{3} /, "").replace(/ ([A-Z]{2,5})$/, ""));
  return Number.isNaN(parsed) ? null : new Date(parsed).toISOString();
}

const EVENT_PATTERNS: Array<[RegExp, RestartEvent["kind"]]> = [
  [/Watchdog timeout/i, "watchdog"],
  [/Main process exited, code=(killed|dumped)|Failed with result|oom-kill/i, "crashed"],
  [/Scheduled restart job/i, "restart"],
  [/^Started |: Started /, "started"],
  [/^Stopped |: Stopped /, "stopped"],
];

/** `journalctl -o json` lines → restart history, oldest first. */
export function parseJournal(text: string): { history: RestartEvent[]; tail: string[] } {
  const history: RestartEvent[] = [];
  const tail: string[] = [];
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    let entry: Record<string, unknown>;
    try {
      entry = JSON.parse(line) as Record<string, unknown>;
    } catch {
      continue;
    }
    const message = typeof entry.MESSAGE === "string" ? entry.MESSAGE : "";
    const micros = Number(entry.__REALTIME_TIMESTAMP);
    const at = Number.isFinite(micros) ? new Date(micros / 1000).toISOString() : "";
    tail.push(`${at.slice(11, 19)} ${message}`);
    // Lines from systemd itself carry the unit lifecycle; the daemon's own lines do not.
    if (entry._PID !== "1" && entry.SYSLOG_IDENTIFIER !== "systemd") continue;
    for (const [pattern, kind] of EVENT_PATTERNS) {
      if (pattern.test(message)) {
        history.push({ at, kind, message });
        break;
      }
    }
  }
  return { history, tail };
}

/** CPU busy fraction between two `/proc/stat` samples. */
export function cpuPercent(before: string, after: string): number | null {
  const parse = (text: string) => {
    const fields = text.split("\n")[0]?.trim().split(/\s+/).slice(1).map(Number) ?? [];
    const idle = (fields[3] ?? 0) + (fields[4] ?? 0);
    const total = fields.reduce((sum, value) => sum + (Number.isFinite(value) ? value : 0), 0);
    return { idle, total };
  };
  const a = parse(before);
  const b = parse(after);
  const total = b.total - a.total;
  if (total <= 0) return null;
  return Math.round((1 - (b.idle - a.idle) / total) * 1000) / 10;
}

const AGENT_COMMANDS = /claude|codex|opencode|gemini|copilot|amp|cursor-agent|aider/i;

function processRole(row: { pid: number; command: string }, rootPid: number): ProcessRow["role"] {
  if (row.pid === rootPid) return "daemon";
  return AGENT_COMMANDS.test(row.command) ? "agent" : "child";
}

/** `ps -eo pid,ppid,pcpu,rss,etime,args` → the daemon and every descendant. */
export function parseProcessTree(text: string, rootPid: number | null): ProcessRow[] {
  if (!rootPid) return [];
  const rows = text
    .split("\n")
    .map((line) => line.trim().match(/^(\d+)\s+(\d+)\s+([\d.]+)\s+(\d+)\s+(\S+)\s+(.*)$/))
    .filter((match): match is RegExpMatchArray => match !== null)
    .map((m) => ({
      pid: Number(m[1]),
      ppid: Number(m[2]),
      cpu: Number(m[3]),
      rssBytes: Number(m[4]) * 1024,
      elapsed: m[5]!,
      command: m[6]!.slice(0, 160),
    }));
  const keep = new Set<number>([rootPid]);
  let grew = true;
  while (grew) {
    grew = false;
    for (const row of rows) {
      if (!keep.has(row.pid) && keep.has(row.ppid)) {
        keep.add(row.pid);
        grew = true;
      }
    }
  }
  return rows
    .filter((row) => keep.has(row.pid))
    .map((row): ProcessRow => Object.assign(row, { role: processRole(row, rootPid) }))
    .sort((a, b) => b.rssBytes - a.rssBytes);
}

/** `du -sk` lines → rows, largest first. */
export function parseDu(text: string): SizeRow[] {
  return text
    .split("\n")
    .map((line) => line.match(/^(\d+)\s+(.+)$/))
    .filter((match): match is RegExpMatchArray => match !== null)
    .map((m) => ({ name: path.basename(m[2]!), bytes: Number(m[1]) * 1024 }))
    .sort((a, b) => b.bytes - a.bytes);
}

function readMeminfo(): Record<string, number> {
  const out: Record<string, number> = {};
  try {
    for (const line of readFileSync("/proc/meminfo", "utf8").split("\n")) {
      const m = line.match(/^(\w+):\s+(\d+)/);
      if (m) out[m[1]!] = Number(m[2]) * 1024;
    }
  } catch {
    /* not Linux */
  }
  return out;
}

export function readDevices(froggHome: string, now: number): DeviceRow[] {
  try {
    const raw = JSON.parse(readFileSync(path.join(froggHome, "principals.json"), "utf8")) as {
      principals?: Array<{
        label?: string;
        credentials?: Array<{ name?: string; role?: string; lastSeenAt?: string }>;
      }>;
    };
    const rows: DeviceRow[] = [];
    for (const principal of raw.principals ?? []) {
      for (const credential of principal.credentials ?? []) {
        const lastSeenAt = credential.lastSeenAt ?? null;
        rows.push({
          name: credential.name ?? principal.label ?? "device",
          // An absent role reads as owner, as the claim store does.
          role: credential.role ?? "owner",
          lastSeenAt,
          // lastSeenAt is written at most once a minute while a device is connected.
          online: lastSeenAt !== null && now - Date.parse(lastSeenAt) < 3 * 60_000,
        });
      }
    }
    return rows.sort((a, b) => (b.lastSeenAt ?? "").localeCompare(a.lastSeenAt ?? ""));
  } catch {
    return [];
  }
}

function logsBytes(froggHome: string): number {
  let total = 0;
  const add = (dir: string) => {
    try {
      for (const name of readdirSync(dir)) {
        if (!/\.log(\.txt|\.\d+)?$|\.err$/.test(name)) continue;
        try {
          total += statSync(path.join(dir, name)).size;
        } catch {
          /* raced with rotation */
        }
      }
    } catch {
      /* missing */
    }
  };
  add(froggHome);
  add(path.join(froggHome, "logs"));
  return total;
}

function worktreesRoot(froggHome: string): string {
  try {
    const config = JSON.parse(readFileSync(path.join(froggHome, "config.json"), "utf8")) as {
      worktreesRoot?: string;
      daemon?: { worktreesRoot?: string };
    };
    const configured = config.worktreesRoot ?? config.daemon?.worktreesRoot;
    if (configured) return path.resolve(froggHome, configured);
  } catch {
    /* defaults */
  }
  return path.join(froggHome, "worktrees");
}

function diskStats(dir: string): { diskTotal: number | null; diskFree: number | null } {
  try {
    const fs = statfsSync(dir);
    return { diskTotal: fs.blocks * fs.bsize, diskFree: fs.bavail * fs.bsize };
  } catch {
    return { diskTotal: null, diskFree: null };
  }
}

function probe(input: CollectInput, deps: CollectDeps, systemd: boolean) {
  const none = Promise.resolve(null);
  const journal = (extra: string[]) =>
    deps.exec("journalctl", ["--user", "-u", input.unit, ...extra, "-o", "json", "--no-pager"]);
  const show = [
    "--user",
    "show",
    input.unit,
    "-p",
    "ActiveState,SubState,MainPID,ExecMainStartTimestamp,NRestarts,WatchdogTimestamp,LoadState",
  ];
  return Promise.all([
    systemd ? deps.exec("systemctl", show) : none,
    systemd ? journal(["-n", "60"]) : none,
    // systemd's own lines only, so a chatty daemon cannot push restarts out of the window.
    systemd ? journal(["-t", "systemd", "-n", "200"]) : none,
    deps.exec("ps", ["-eo", "pid=,ppid=,pcpu=,rss=,etime=,args="]),
    input.daemonBase ? deps.fetchJson(`${input.daemonBase}/api/health`) : none,
    // Unauthenticated, and the only route that reports live connections.
    input.daemonBase ? deps.fetchJson(`${input.daemonBase}/api/identity`) : none,
  ]);
}

/**
 * `du` over a home full of worktrees is the one slow probe, so its result is
 * reused for a minute; everything else is cheap and fresh on every request.
 */
export function createCollector(input: CollectInput, deps: CollectDeps = defaultDeps()) {
  let lastStat = deps.readProcStat();
  let duCache: {
    at: number;
    home: number | null;
    worktrees: number | null;
    rows: SizeRow[];
  } | null = null;

  async function sizes() {
    const now = deps.now();
    if (duCache && now - duCache.at < 60_000) return duCache;
    const root = worktreesRoot(input.froggHome);
    const homeText = await deps.exec("du", ["-sk", input.froggHome], 20_000);
    let rows: SizeRow[] = [];
    if (existsSync(root)) {
      const entries = readdirSync(root).map((name) => path.join(root, name));
      if (entries.length > 0) {
        rows = parseDu((await deps.exec("du", ["-sk", ...entries], 20_000)) ?? "");
      }
    }
    const homeKb = homeText?.match(/^(\d+)/)?.[1];
    duCache = {
      at: now,
      home: homeKb ? Number(homeKb) * 1024 : null,
      worktrees: existsSync(root) ? rows.reduce((sum, row) => sum + row.bytes, 0) : null,
      rows,
    };
    return duCache;
  }

  return async function collect(): Promise<Snapshot> {
    const now = deps.now();
    const systemd = deps.platform === "linux";
    const [showText, journalText, lifecycleText, psText, health, status] = await probe(
      input,
      deps,
      systemd,
    );
    const show = parseSystemctlShow(showText ?? "");
    const pid = Number(show.MainPID) > 0 ? Number(show.MainPID) : null;
    const startedAt = systemdTime(show.ExecMainStartTimestamp);
    const reachable = health !== null;
    const up = reachable || show.ActiveState === "active";
    const journal = parseJournal(journalText ?? "");
    const lifecycle = parseJournal(lifecycleText ?? "");
    const statNow = deps.readProcStat();
    const cpu = lastStat && statNow ? cpuPercent(lastStat, statNow) : null;
    lastStat = statNow;
    const mem = readMeminfo();
    const du = await sizes();
    const { diskTotal, diskFree } = diskStats(input.froggHome);
    const statusBody = (status ?? {}) as {
      version?: string;
      serverId?: string;
      listen?: string;
      connectedClients?: number;
    };
    const daemonVersion = typeof statusBody.version === "string" ? statusBody.version : null;

    return {
      generatedAt: new Date(now).toISOString(),
      daemon: {
        up,
        reachable,
        activeState: show.ActiveState ?? (reachable ? "active" : "unknown"),
        subState: show.SubState ?? "",
        pid,
        startedAt: up ? startedAt : null,
        uptimeSeconds:
          up && startedAt ? Math.max(0, Math.round((now - Date.parse(startedAt)) / 1000)) : null,
        lastWatchdogAt: systemdTime(show.WatchdogTimestamp),
        restartCount: show.NRestarts !== undefined ? Number(show.NRestarts) : null,
        history: lifecycle.history.slice(-30).toReversed(),
        logTail: journal.tail.slice(-40),
        unit: input.unit,
        systemd: systemd && show.LoadState === "loaded",
      },
      system: {
        hostname: os.hostname(),
        cpuPercent: cpu,
        cpuCount: os.cpus().length,
        load: os.loadavg() as [number, number, number],
        memTotal: mem.MemTotal ?? os.totalmem(),
        memAvailable: mem.MemAvailable ?? os.freemem(),
        swapTotal: mem.SwapTotal ?? 0,
        swapFree: mem.SwapFree ?? 0,
        processes: parseProcessTree(psText ?? "", pid).slice(0, 25),
      },
      storage: {
        diskTotal,
        diskFree,
        froggHomeBytes: du.home,
        worktreesBytes: du.worktrees,
        logsBytes: logsBytes(input.froggHome),
        largestWorktrees: du.rows.slice(0, 8),
      },
      clients: {
        daemonUp: reachable,
        connected:
          typeof statusBody.connectedClients === "number" ? statusBody.connectedClients : null,
        devices: readDevices(input.froggHome, now),
      },
      version: {
        cli: input.cliVersion,
        daemon: daemonVersion,
        channel: channelOf(daemonVersion ?? input.cliVersion),
        serverId: typeof statusBody.serverId === "string" ? statusBody.serverId : null,
        listen: typeof statusBody.listen === "string" ? statusBody.listen : null,
      },
    };
  };
}
