import { brand } from "@frogg/branding";
import { parseDirectPairingDeepLink } from "@frogg/protocol/device-access";

/**
 * `<exe> --redeem <scheme>://pair/direct?…`: pair with a daemon with nothing on
 * screen. The link is redeemed by a renderer (the same host store and storage
 * as in-app pairing), in an existing window when the app is running and in a
 * window that is never shown when it is not. Only an explicit `--redeem` pairs
 * silently: a pairing link opened from a browser or a message arrives as a
 * bare argument and still goes through the confirmation screen.
 */
export const REDEEM_FLAG = "--redeem";

/** Exit codes of `--redeem`. */
export const REDEEM_EXIT = {
  ok: 0,
  /** The daemon refused or could not be reached; the message says which. */
  failed: 1,
  /** No link, or not a direct pairing link carrying a pairing code. */
  usage: 2,
  /** No answer in time (renderer, running instance or daemon). */
  timeout: 3,
} as const;

export type BackgroundRedeemResult =
  | {
      ok: true;
      serverId: string;
      hostname: string | null;
      endpoint: string;
      role: string | null;
    }
  | { ok: false; code: string; message: string };

export type RedeemArgv = { kind: "redeem"; link: string } | { kind: "invalid"; message: string };

function isRedeemableLink(value: string): boolean {
  const link =
    parseDirectPairingDeepLink(value, brand.scheme) ?? parseDirectPairingDeepLink(value, "frogg");
  return Boolean(link?.pairingCode);
}

/**
 * Finds `--redeem <link>` or `--redeem=<link>` in a command line. Chromium can
 * move switches ahead of positional arguments in a forwarded command line, so
 * with a bare `--redeem` the link is any direct pairing link in the argv.
 * Nothing after `--` counts. Returns null when `--redeem` is absent.
 */
export function parseRedeemArgv(argv: readonly string[]): RedeemArgv | null {
  const end = argv.indexOf("--");
  const args = end === -1 ? argv : argv.slice(0, end);
  const inline = args.find((arg) => arg.startsWith(`${REDEEM_FLAG}=`));
  if (!inline && !args.includes(REDEEM_FLAG)) return null;
  const link = inline ? inline.slice(REDEEM_FLAG.length + 1) : args.find(isRedeemableLink);
  if (!link) {
    return {
      kind: "invalid",
      message: `${REDEEM_FLAG} needs a ${brand.scheme}://pair/direct link`,
    };
  }
  if (!isRedeemableLink(link)) {
    return {
      kind: "invalid",
      message: `${REDEEM_FLAG} needs a ${brand.scheme}://pair/direct link with a pairingCode`,
    };
  }
  return { kind: "redeem", link };
}

export function redeemExitCode(result: BackgroundRedeemResult): number {
  if (result.ok) return REDEEM_EXIT.ok;
  if (result.code === "usage") return REDEEM_EXIT.usage;
  if (result.code === "timeout") return REDEEM_EXIT.timeout;
  return REDEEM_EXIT.failed;
}

/** stdout gets one JSON line on success; stderr one `error <code>: <message>` line otherwise. */
export function formatRedeemOutput(result: BackgroundRedeemResult): {
  stdout: string;
  stderr: string;
} {
  if (result.ok) return { stdout: `${JSON.stringify(result)}\n`, stderr: "" };
  return { stdout: "", stderr: `error ${result.code}: ${result.message}\n` };
}

/** Coerces whatever a renderer (or a reply pipe) sent into a result. */
export function toRedeemResult(value: unknown): BackgroundRedeemResult {
  if (value && typeof value === "object") {
    const record = value as Record<string, unknown>;
    if (record.ok === true && typeof record.serverId === "string") {
      return {
        ok: true,
        serverId: record.serverId,
        hostname: typeof record.hostname === "string" ? record.hostname : null,
        endpoint: typeof record.endpoint === "string" ? record.endpoint : "",
        role: typeof record.role === "string" ? record.role : null,
      };
    }
    if (record.ok === false) {
      return {
        ok: false,
        code: typeof record.code === "string" ? record.code : "pair_failed",
        message: typeof record.message === "string" ? record.message : "Pairing failed",
      };
    }
  }
  return { ok: false, code: "pair_failed", message: "Malformed pairing result" };
}

export interface BackgroundPairRequest {
  id: string;
  url: string;
}

interface InFlight {
  url: string;
  rendererId: number | null;
  resolve: (result: BackgroundRedeemResult) => void;
  timer: ReturnType<typeof setTimeout>;
}

/**
 * Hands `--redeem` links to a renderer and waits for its answer. A link that
 * arrives before any renderer is listening (cold start) is queued until one
 * calls `ready`, never dropped. Requests fail on timeout, or when the renderer
 * holding them goes away mid-redeem: a pairing code is single-use, so a
 * half-done redeem is not retried elsewhere.
 */
export class BackgroundPairingBroker {
  private requests = new Map<string, InFlight>();
  private renderers = new Map<number, (request: BackgroundPairRequest) => void>();
  private idleWaiters: Array<() => void> = [];
  private nextId = 1;

  constructor(private readonly timeoutMs: number) {}

  redeem(url: string): Promise<BackgroundRedeemResult> {
    const id = `redeem-${this.nextId++}`;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.finish(id, {
          ok: false,
          code: "timeout",
          message: `No pairing result after ${Math.round(this.timeoutMs / 1000)} s`,
        });
      }, this.timeoutMs);
      this.requests.set(id, { url, rendererId: null, resolve, timer });
      const latest = [...this.renderers.entries()].at(-1);
      if (latest) this.dispatch(id, latest[0], latest[1]);
    });
  }

  /** A renderer is listening; returns the requests queued before it was. */
  ready(
    rendererId: number,
    send: (request: BackgroundPairRequest) => void,
  ): BackgroundPairRequest[] {
    this.renderers.set(rendererId, send);
    const queued: BackgroundPairRequest[] = [];
    for (const [id, request] of this.requests) {
      if (request.rendererId !== null) continue;
      request.rendererId = rendererId;
      queued.push({ id, url: request.url });
    }
    return queued;
  }

  complete(id: unknown, result: unknown): void {
    if (typeof id !== "string") return;
    this.finish(id, toRedeemResult(result));
  }

  remove(rendererId: number): void {
    this.renderers.delete(rendererId);
    for (const [id, request] of this.requests) {
      if (request.rendererId !== rendererId) continue;
      this.finish(id, {
        ok: false,
        code: "renderer_gone",
        message: "The window redeeming the link closed before it finished",
      });
    }
  }

  isIdle(): boolean {
    return this.requests.size === 0;
  }

  whenIdle(): Promise<void> {
    if (this.isIdle()) return Promise.resolve();
    return new Promise((resolve) => this.idleWaiters.push(resolve));
  }

  private dispatch(
    id: string,
    rendererId: number,
    send: (request: BackgroundPairRequest) => void,
  ): void {
    const request = this.requests.get(id);
    if (!request) return;
    request.rendererId = rendererId;
    send({ id, url: request.url });
  }

  private finish(id: string, result: BackgroundRedeemResult): void {
    const request = this.requests.get(id);
    if (!request) return;
    this.requests.delete(id);
    clearTimeout(request.timer);
    request.resolve(result);
    if (this.isIdle()) {
      const waiters = this.idleWaiters;
      this.idleWaiters = [];
      for (const waiter of waiters) waiter();
    }
  }
}

const REDEEM_TIMEOUT_MS = 60_000;

export const backgroundPairing = new BackgroundPairingBroker(REDEEM_TIMEOUT_MS);

/**
 * Renderers of windows that are never shown (a cold `--redeem`). They take
 * background pairing requests but not visible deep links or agent navigation.
 */
export const backgroundWindowIds = new Set<number>();
