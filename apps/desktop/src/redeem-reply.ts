import { randomBytes } from "node:crypto";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { toRedeemResult, type BackgroundRedeemResult } from "./background-pairing.js";

/**
 * How a second `--redeem` instance learns the running instance's answer.
 * Electron's single-instance lock forwards the command line one way only, so
 * the second instance listens on a one-off pipe (a named pipe on Windows, a
 * Unix socket elsewhere), names it in the lock's `additionalData`, and the
 * running instance connects and writes the result as one JSON line.
 */
const PIPE_PREFIX = "frogg-redeem-";

export function createReplyPipePath(
  platform: NodeJS.Platform = process.platform,
  tmpdir: string = os.tmpdir(),
): string {
  const name = `${PIPE_PREFIX}${process.pid}-${randomBytes(8).toString("hex")}`;
  return platform === "win32" ? `\\\\.\\pipe\\${name}` : path.join(tmpdir, `${name}.sock`);
}

/** Only a pipe this module named is written to, whatever `additionalData` says. */
export function isReplyPipePath(value: unknown): value is string {
  if (typeof value !== "string") return false;
  const name = value.split(/[\\/]/).at(-1) ?? "";
  if (!new RegExp(`^${PIPE_PREFIX}\\d+-[0-9a-f]{16}(\\.sock)?$`).test(name)) return false;
  return value.startsWith("\\\\.\\pipe\\") || path.isAbsolute(value);
}

export interface ReplyListener {
  path: string;
  /** Resolves with the first result written to the pipe, or null on timeout. */
  wait(timeoutMs: number): Promise<BackgroundRedeemResult | null>;
  close(): void;
}

export async function listenForReply(pipePath = createReplyPipePath()): Promise<ReplyListener> {
  let deliver: (result: BackgroundRedeemResult) => void = () => undefined;
  const received = new Promise<BackgroundRedeemResult>((resolve) => {
    deliver = resolve;
  });
  const server = net.createServer((socket) => {
    let buffer = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => {
      buffer += chunk;
    });
    socket.on("end", () => {
      let parsed: unknown = null;
      try {
        parsed = JSON.parse(buffer.trim());
      } catch {
        parsed = null;
      }
      deliver(toRedeemResult(parsed));
    });
    socket.on("error", () => undefined);
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(pipePath, () => {
      server.off("error", reject);
      resolve();
    });
  });
  const close = () => server.close();
  return {
    path: pipePath,
    wait: (timeoutMs) => {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const timeout = new Promise<null>((resolve) => {
        timer = setTimeout(resolve, timeoutMs, null);
      });
      return Promise.race([received, timeout]).finally(() => clearTimeout(timer));
    },
    close,
  };
}

export function sendReply(pipePath: string, result: BackgroundRedeemResult): Promise<void> {
  return new Promise((resolve) => {
    const socket = net.createConnection(pipePath, () => {
      socket.end(`${JSON.stringify(result)}\n`, () => resolve());
    });
    socket.on("error", () => resolve());
  });
}
