import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import os from "node:os";
import { promisify } from "node:util";

import * as pty from "node-pty";
import stripAnsi from "strip-ansi";

import type {
  ProviderAccountLoginEvent,
  ProviderAccountLoginStatus,
} from "@frogg/protocol/messages";
import { parseProviderAccountDefaultId } from "@frogg/protocol/provider-accounts";

import { findExecutable } from "../../executable-resolution/executable-resolution.js";
import {
  buildTerminalEnvironment,
  ensureNodePtySpawnHelperExecutableForCurrentPlatform,
  resolveTerminalSpawnCommand,
} from "../../terminal/terminal.js";
import {
  resolveAgentProviderAccountEnv,
  resolveProviderAccountEnvById,
} from "./provider-account-env.js";
import type { ProviderAccountStore } from "./provider-account-store.js";

/**
 * Providers whose CLI has a sign-in-only subcommand: it prints an authorize
 * URL, reads the code back and exits, with no onboarding screens. Everything
 * else keeps the terminal sign-in.
 */
const INLINE_LOGIN_COMMANDS: Record<
  string,
  { command: string; login: string[]; status: string[] }
> = {
  claude: { command: "claude", login: ["auth", "login"], status: ["auth", "status", "--json"] },
};

export function supportsInlineLogin(provider: string): boolean {
  return provider in INLINE_LOGIN_COMMANDS;
}

/**
 * Ink wraps at the terminal width and the authorize URL runs to ~300
 * characters; at 80 columns it arrives split across lines.
 */
const LOGIN_PTY_COLS = 400;
const LOGIN_PTY_ROWS = 50;
const CANCEL_KILL_DELAY_MS = 250;
const STATUS_TIMEOUT_MS = 15_000;

/**
 * The first token shaped like Claude's OAuth authorize URL. Matched by shape,
 * not by the CLI's surrounding wording, which can change.
 */
export function findAuthorizeUrl(text: string): string | null {
  for (const raw of text.split(/\s+/)) {
    if (!raw.startsWith("https://claude.")) continue;
    if (!raw.includes("/authorize") && !raw.includes("oauth")) continue;
    const url = raw.replace(/[.,)"'…]+$/u, "");
    return url.length > 0 ? url : null;
  }
  return null;
}

export function cleanLoginOutput(chunk: string): string {
  return stripAnsi(chunk).replace(/\r/g, "");
}

export function parseAuthStatus(stdout: string): ProviderAccountLoginStatus | null {
  try {
    const value: unknown = JSON.parse(stdout);
    if (typeof value !== "object" || value === null) return null;
    const record = value as Record<string, unknown>;
    const text = (key: string) => (typeof record[key] === "string" ? record[key] : undefined);
    return {
      loggedIn: record.loggedIn === true,
      ...(text("authMethod") ? { authMethod: text("authMethod") } : {}),
      ...(text("email") ? { email: text("email") } : {}),
      ...(text("orgName") ? { orgName: text("orgName") } : {}),
    };
  } catch {
    return null;
  }
}

export interface LoginTarget {
  provider: string;
  env: Record<string, string>;
}

/**
 * The provider and config-dir overlay for an account, including a provider's
 * implicit default account, which has no stored record until something about it
 * is customised.
 */
export function resolveLoginTarget(
  store: Pick<
    ProviderAccountStore,
    "getCapability" | "findAccount" | "activeAccountIds" | "primaryConfigDir"
  >,
  accountId: string,
): LoginTarget | null {
  const stored = store.findAccount(accountId);
  if (stored) {
    const launch = resolveProviderAccountEnvById(store, accountId);
    return launch ? { provider: stored.provider, env: launch.env } : null;
  }
  const provider = parseProviderAccountDefaultId(accountId);
  if (!provider || !store.getCapability(provider)?.enabled) return null;
  return { provider, env: resolveAgentProviderAccountEnv(store, provider, null).env };
}

export interface ProviderAccountLoginProcessOptions {
  accountId: string;
  target: LoginTarget;
  onEvent: (event: ProviderAccountLoginEvent) => void;
  /** Test seam; defaults to findExecutable, which also checks the managed provider prefix. */
  resolveExecutable?: (command: string) => Promise<string | null>;
}

/** One running `claude auth login`, owned by the session that started it. */
export class ProviderAccountLoginProcess {
  readonly id = randomUUID();
  readonly accountId: string;
  private readonly target: LoginTarget;
  private readonly onEvent: (event: ProviderAccountLoginEvent) => void;
  private process: pty.IPty | null = null;
  private buffer = "";
  private urlSent = false;
  private cancelled = false;
  private exited = false;
  private readonly resolveExecutable: (command: string) => Promise<string | null>;
  private executable: string | null = null;

  constructor(options: ProviderAccountLoginProcessOptions) {
    this.accountId = options.accountId;
    this.target = options.target;
    this.onEvent = options.onEvent;
    this.resolveExecutable = options.resolveExecutable ?? findExecutable;
  }

  /**
   * The CLI by absolute path, resolved the way detection and launch resolve it.
   * A bare name would make the pty's execvp search the daemon's PATH, which a
   * service manager rarely gives the npm prefix the CLI was installed into.
   */
  private async resolveCommand(command: string): Promise<string> {
    if (this.executable) return this.executable;
    const resolved = await this.resolveExecutable(command);
    if (!resolved) {
      throw new Error(
        `${command} is not installed on this host. Install it from Settings > Providers first.`,
      );
    }
    this.executable = resolved;
    return resolved;
  }

  get isRunning(): boolean {
    return this.process !== null && !this.exited;
  }

  async start(): Promise<void> {
    const commands = INLINE_LOGIN_COMMANDS[this.target.provider];
    if (!commands) {
      throw new Error(`${this.target.provider} has no inline sign-in`);
    }
    ensureNodePtySpawnHelperExecutableForCurrentPlatform();
    const env = this.buildEnv();
    const command = await this.resolveCommand(commands.command);
    const spawn = await resolveTerminalSpawnCommand(command, commands.login, { env });
    const child = pty.spawn(spawn.command, spawn.args, {
      name: "xterm-256color",
      cols: LOGIN_PTY_COLS,
      rows: LOGIN_PTY_ROWS,
      cwd: os.homedir(),
      env,
    });
    this.process = child;
    child.onData((data) => this.handleOutput(data));
    child.onExit(({ exitCode }) => {
      this.exited = true;
      void this.finish(exitCode);
    });
  }

  /** Ink takes `\r` as Enter and a plain `read` takes `\n`; send both. */
  submit(code: string): void {
    if (!this.isRunning) throw new Error("The sign-in is no longer running");
    this.process!.write(`${code.trim()}\r\n`);
  }

  cancel(): void {
    if (!this.isRunning) return;
    this.cancelled = true;
    const child = this.process!;
    child.write("\x03");
    setTimeout(() => {
      if (!this.exited) child.kill();
    }, CANCEL_KILL_DELAY_MS).unref?.();
  }

  private buildEnv(): Record<string, string> {
    const env = buildTerminalEnvironment({
      shell: INLINE_LOGIN_COMMANDS[this.target.provider]!.command,
      env: this.target.env,
    });
    env.COLUMNS = String(LOGIN_PTY_COLS);
    // An API key in the daemon's env would make the CLI skip the subscription sign-in.
    delete env.ANTHROPIC_API_KEY;
    return env;
  }

  private handleOutput(data: string): void {
    const text = cleanLoginOutput(data);
    if (text.length === 0) return;
    this.onEvent({ kind: "output", text });
    if (this.urlSent) return;
    // The URL can straddle two chunks; keep a bounded tail to match against.
    this.buffer = (this.buffer + text).slice(-8192);
    const url = findAuthorizeUrl(this.buffer);
    // A URL at the very end may still be arriving.
    if (url && !this.buffer.endsWith(url)) {
      this.urlSent = true;
      this.onEvent({ kind: "url", url });
    }
  }

  /** The CLI's output and exit code are not the result; `auth status` is. */
  private async finish(exitCode: number | null): Promise<void> {
    const status = await this.readStatus();
    this.onEvent({ kind: "exit", exitCode, status, cancelled: this.cancelled });
  }

  private async readStatus(): Promise<ProviderAccountLoginStatus | null> {
    const commands = INLINE_LOGIN_COMMANDS[this.target.provider]!;
    try {
      const env = this.buildEnv();
      const command = await this.resolveCommand(commands.command);
      const spawn = await resolveTerminalSpawnCommand(command, commands.status, { env });
      // On Windows a `.cmd` shim comes back as one pre-escaped cmd.exe line.
      const verbatim = typeof spawn.args === "string";
      const { stdout } = await promisify(execFile)(
        spawn.command,
        verbatim ? [spawn.args as string] : (spawn.args as string[]),
        { env, timeout: STATUS_TIMEOUT_MS, windowsHide: true, windowsVerbatimArguments: verbatim },
      );
      return parseAuthStatus(stdout);
    } catch (error) {
      // Signed out is a non-zero exit that still prints the JSON.
      const stdout = (error as { stdout?: unknown }).stdout;
      return typeof stdout === "string" ? parseAuthStatus(stdout) : null;
    }
  }
}
