/**
 * `POST /api/dev/pairing-code`: lets the daemon that launched this development daemon mint a
 * pairing code for it, so "Open web UI" on the launching daemon's settings row lands the dev web
 * client already paired even though the app has no session to the dev daemon.
 *
 * Mounted only on the development daemon `dev:live` starts (it sets `FROGG_DEV_CONTROL_FILE`).
 * The caller proves it can read the launcher's control file by presenting its token; the file is
 * re-read on every request, so a restarted launcher's new token takes effect at once. Loopback
 * only, and never through a proxy. Neither the token nor the code is ever logged.
 */
import { timingSafeEqual } from "node:crypto";
import { readFileSync } from "node:fs";
import type express from "express";
import type { RequestHandler } from "express";

import { isLoopbackIp } from "./access-policy.js";
import { extractHttpBearerToken } from "./auth.js";

export const DEV_PAIRING_CODE_PATH = "/api/dev/pairing-code";
/** The same lifetime the app asks `auth.pairing_code.create` for when it opens a web client. */
export const DEV_PAIRING_CODE_TTL_SECONDS = 600;

export interface DevPairingCode {
  code: string;
  fingerprint: string;
  serverId: string;
  role: "owner";
}

export interface DevPairingCodeRouteDependencies {
  /** The launcher control file (`FROGG_DEV_CONTROL_FILE`). */
  controlFile: string;
  /** Issues a single-use owner code valid for `ttlSeconds`. */
  issue: (ttlSeconds: number) => DevPairingCode;
  readFile?: (file: string) => string;
}

function readControlToken(deps: DevPairingCodeRouteDependencies): string | null {
  try {
    const parsed = JSON.parse(
      (deps.readFile ?? ((f) => readFileSync(f, "utf8")))(deps.controlFile),
    );
    const token = (parsed as { token?: unknown })?.token;
    return typeof token === "string" && token.length > 0 ? token : null;
  } catch {
    return null;
  }
}

function tokensMatch(presented: string, expected: string): boolean {
  const a = Buffer.from(presented, "utf8");
  const b = Buffer.from(expected, "utf8");
  if (a.length !== b.length) {
    // Still spend a comparison so the length is not the only timing signal.
    timingSafeEqual(b, b);
    return false;
  }
  return timingSafeEqual(a, b);
}

export function createDevPairingCodeHandler(deps: DevPairingCodeRouteDependencies): RequestHandler {
  return (req, res) => {
    res.setHeader("Cache-Control", "no-store");
    const forwarded = req.headers["x-forwarded-for"] ?? req.headers.forwarded;
    if (forwarded || !isLoopbackIp(req.socket?.remoteAddress)) {
      res.status(403).json({ error: "Loopback only" });
      return;
    }
    const presented = extractHttpBearerToken(req.header("authorization"));
    const expected = readControlToken(deps);
    if (!presented || !expected || !tokensMatch(presented, expected)) {
      res.status(401).json({ error: "Unauthorized" });
      return;
    }
    try {
      res.status(200).json(deps.issue(DEV_PAIRING_CODE_TTL_SECONDS));
    } catch {
      res.status(500).json({ error: "Could not issue a pairing code" });
    }
  };
}

/** Mounts the route when `controlFile` is set; a daemon not started by `dev:live` has none. */
export function mountDevPairingCodeRoute(
  app: express.Application,
  deps: Omit<DevPairingCodeRouteDependencies, "controlFile"> & {
    controlFile: string | undefined;
  },
): boolean {
  const { controlFile } = deps;
  if (!controlFile) return false;
  app.post(DEV_PAIRING_CODE_PATH, createDevPairingCodeHandler({ ...deps, controlFile }));
  return true;
}
