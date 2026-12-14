import { spawn as nodeSpawn, type ChildProcess } from "node:child_process";
import { hostname } from "node:os";
import { resolve } from "node:path";
import { constants as osConstants } from "node:os";
import { brand } from "@frogg/branding";

/** The slice of DaemonClient a local run needs; a seam for tests. */
export interface LocalRunClient {
  getLastServerInfoMessage(): { features?: { ciLocalRuns?: boolean } } | null | undefined;
  checkoutCiStartLocalRun(input: {
    cwd: string;
    name: string;
    command?: string;
    pid?: number;
    host?: string;
  }): Promise<{ runId: string | null; error: { message: string } | null }>;
  checkoutCiUpdateLocalRun(input: {
    cwd: string;
    runId: string;
    log?: string;
    status?: "success" | "failure" | "cancelled";
    exitCode?: number | null;
  }): Promise<{ error: { message: string } | null }>;
  close(): Promise<void>;
}

export interface LocalRunDeps {
  connect: (host?: string) => Promise<LocalRunClient>;
  spawn?: (command: string, args: string[], cwd: string) => ChildProcess;
  stdout?: NodeJS.WritableStream;
  stderr?: NodeJS.WritableStream;
  /** How often buffered output is sent to the daemon. */
  flushIntervalMs?: number;
  /** Forward these signals to the child; tests pass an empty list. */
  forwardSignals?: NodeJS.Signals[];
}

export interface LocalRunInput {
  command: string[];
  name?: string;
  cwd?: string;
  host?: string;
}

function defaultSpawn(command: string, args: string[], cwd: string): ChildProcess {
  return nodeSpawn(command, args, {
    cwd,
    stdio: ["inherit", "pipe", "pipe"],
    // Windows resolves .cmd/.bat shims only through a shell.
    shell: process.platform === "win32",
  });
}

function quoteArg(value: string): string {
  return /^[\w@%+=:,./-]+$/.test(value) ? value : `'${value.replace(/'/g, `'\\''`)}'`;
}

/** The shell convention: a signal-killed child exits 128 + the signal number. */
export function exitCodeFor(code: number | null, signal: NodeJS.Signals | null): number {
  if (code !== null) return code;
  const number = signal ? (osConstants.signals[signal] ?? 1) : 1;
  return 128 + number;
}

/**
 * Run a command as a local CI run: register it with the daemon, tee its output to the terminal
 * and the run's log, and record how it ended. Returns the child's exit code, which the CLI exits
 * with. When the daemon cannot be reached the command still runs, unrecorded, with a warning: a
 * build should not fail because the daemon is down.
 */
export async function runLocalCiRun(input: LocalRunInput, deps: LocalRunDeps): Promise<number> {
  const [command, ...args] = input.command;
  const stdout = deps.stdout ?? process.stdout;
  const stderr = deps.stderr ?? process.stderr;
  if (!command) {
    stderr.write(`Usage: ${brand.cliName} ci run [--name <name>] -- <command...>\n`);
    return 2;
  }
  const cwd = resolve(input.cwd ?? process.cwd());
  const commandLine = input.command.map(quoteArg).join(" ");
  const name = input.name?.trim() || commandLine;

  let client: LocalRunClient | null = null;
  let runId: string | null = null;
  try {
    client = await deps.connect(input.host);
    // COMPAT(ciLocalRuns): added in v1.6.10, remove gate after 2027-10-02.
    if (client.getLastServerInfoMessage()?.features?.ciLocalRuns !== true) {
      stderr.write(
        `${brand.cliName}: the daemon does not record local runs; update it. Running unrecorded.\n`,
      );
    } else {
      const started = await client.checkoutCiStartLocalRun({
        cwd,
        name,
        command: commandLine,
        pid: process.pid,
        host: hostname(),
      });
      if (started.error || !started.runId) {
        stderr.write(
          `${brand.cliName}: could not register the run (${started.error?.message ?? "no id"}). Running unrecorded.\n`,
        );
      } else {
        runId = started.runId;
      }
    }
  } catch (error) {
    stderr.write(
      `${brand.cliName}: daemon unreachable (${error instanceof Error ? error.message : String(error)}). Running unrecorded.\n`,
    );
  }

  let pending = "";
  let sending: Promise<void> = Promise.resolve();
  const flush = () => {
    if (!client || !runId || pending.length === 0) return sending;
    const chunk = pending;
    pending = "";
    const activeClient = client;
    const activeRunId = runId;
    sending = sending.then(() =>
      activeClient.checkoutCiUpdateLocalRun({ cwd, runId: activeRunId, log: chunk }).then(
        () => undefined,
        // Output still reaches the terminal; a lost log chunk is not worth failing the build.
        () => undefined,
      ),
    );
    return sending;
  };
  const timer = runId ? setInterval(() => void flush(), deps.flushIntervalMs ?? 500) : null;

  const spawnChild = deps.spawn ?? defaultSpawn;
  let cancelled = false;
  const result = await new Promise<{ code: number | null; signal: NodeJS.Signals | null }>(
    (done) => {
      let child: ChildProcess;
      try {
        child = spawnChild(command, args, cwd);
      } catch (error) {
        const message = `${brand.cliName}: failed to start ${command}: ${error instanceof Error ? error.message : String(error)}\n`;
        stderr.write(message);
        pending += message;
        done({ code: 127, signal: null });
        return;
      }
      const signals = deps.forwardSignals ?? (["SIGINT", "SIGTERM", "SIGHUP"] as NodeJS.Signals[]);
      const forward = (signal: NodeJS.Signals) => {
        cancelled = true;
        child.kill(signal);
      };
      for (const signal of signals) process.on(signal, forward);
      const onData = (target: NodeJS.WritableStream) => (data: Buffer) => {
        target.write(data);
        if (runId) pending += data.toString("utf8");
      };
      child.stdout?.on("data", onData(stdout));
      child.stderr?.on("data", onData(stderr));
      child.on("error", (error) => {
        const message = `${brand.cliName}: failed to start ${command}: ${error.message}\n`;
        stderr.write(message);
        pending += message;
        for (const signal of signals) process.off(signal, forward);
        done({ code: 127, signal: null });
      });
      child.on("close", (code, exitSignal) => {
        for (const signal of signals) process.off(signal, forward);
        done({ code, signal: exitSignal });
      });
    },
  );

  if (timer) clearInterval(timer);
  const exitCode = exitCodeFor(result.code, result.signal);
  if (client && runId) {
    await flush();
    let status: "success" | "failure" | "cancelled" = "failure";
    if (exitCode === 0) status = "success";
    else if (cancelled || result.signal) status = "cancelled";
    try {
      await client.checkoutCiUpdateLocalRun({ cwd, runId, status, exitCode });
    } catch (error) {
      stderr.write(
        `${brand.cliName}: could not record the result (${error instanceof Error ? error.message : String(error)}).\n`,
      );
    }
  }
  await client?.close().catch(() => {});
  return exitCode;
}
