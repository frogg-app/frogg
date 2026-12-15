import http from "node:http";
import net from "node:net";

import {
  createLoginLimiter,
  createSessions,
  hasSecrets,
  parseCookies,
  resolveCredential,
  roleSatisfies,
  SESSION_COOKIE,
  type Role,
} from "./auth.js";
import type { Snapshot } from "./collect.js";
import { renderLoginPage, renderStatusPage } from "./page.js";

export type SupervisorAction = "restart" | "start" | "stop";
const ACTIONS: ReadonlySet<string> = new Set<SupervisorAction>(["restart", "start", "stop"]);

export interface SupervisorServerOptions {
  froggHome: string;
  brandName: string;
  cliName: string;
  /** Lifecycle buttons are off unless the supervisor was started to allow them. */
  allowActions: boolean;
  collect: () => Promise<Snapshot>;
  runAction: (action: SupervisorAction) => Promise<string | null>;
  now?: () => number;
}

function isLoopback(address: string | undefined): boolean {
  if (!address) return false;
  const plain = address.replace(/^::ffff:/, "");
  return plain === "::1" || (net.isIPv4(plain) && plain.startsWith("127."));
}

function send(
  res: http.ServerResponse,
  status: number,
  body: string,
  type = "text/html; charset=utf-8",
  headers: Record<string, string> = {},
): void {
  res.writeHead(status, {
    "content-type": type,
    "cache-control": "no-store",
    "x-content-type-options": "nosniff",
    "x-frame-options": "DENY",
    "referrer-policy": "no-referrer",
    "content-security-policy":
      "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
    ...headers,
  });
  res.end(body);
}

function readBody(req: http.IncomingMessage, limit = 8192): Promise<string> {
  return new Promise((resolve, reject) => {
    let size = 0;
    const chunks: Buffer[] = [];
    req.on("data", (chunk: Buffer) => {
      size += chunk.length;
      if (size > limit) {
        reject(new Error("body too large"));
        req.destroy();
        return;
      }
      chunks.push(chunk);
    });
    req.on("end", () => resolve(Buffer.concat(chunks).toString("utf8")));
    req.on("error", reject);
  });
}

/** Browsers send Origin on every POST; it must name this host, so no other site can post here. */
function sameOrigin(req: http.IncomingMessage): boolean {
  const origin = req.headers.origin;
  if (!origin) return true;
  try {
    return new URL(origin).host === req.headers.host;
  } catch {
    return false;
  }
}

export function createSupervisorServer(options: SupervisorServerOptions): http.Server {
  const now = options.now ?? Date.now;
  const sessions = createSessions(now);
  const limiter = createLoginLimiter(now);
  const source = { froggHome: options.froggHome };

  function roleOf(req: http.IncomingMessage): Role | null {
    const cookieRole = sessions.verify(parseCookies(req.headers.cookie)[SESSION_COOKIE]);
    if (cookieRole) return cookieRole;
    const bearer = req.headers.authorization?.match(/^Bearer\s+(\S+)$/)?.[1];
    if (!bearer) return null;
    const key = req.socket.remoteAddress ?? "?";
    if (limiter.blocked(key)) return null;
    const role = resolveCredential(source, bearer, isLoopback(req.socket.remoteAddress));
    if (!role) limiter.fail(key);
    return role;
  }

  return http.createServer(async (req, res) => {
    try {
      const url = new URL(req.url ?? "/", "http://supervisor");
      const route = `${req.method} ${url.pathname}`;

      if (route === "GET /healthz") return send(res, 200, "ok", "text/plain");

      if (route === "GET /login") {
        return send(
          res,
          200,
          renderLoginPage(options.brandName, options.cliName, hasSecrets(source)),
        );
      }
      if (route === "POST /login") {
        if (!sameOrigin(req)) return send(res, 403, "forbidden", "text/plain");
        const key = req.socket.remoteAddress ?? "?";
        if (limiter.blocked(key))
          return send(res, 303, "", "text/plain", { location: "login?e=rate" });
        const secret = new URLSearchParams(await readBody(req)).get("secret")?.trim() ?? "";
        const role = resolveCredential(source, secret, isLoopback(req.socket.remoteAddress));
        if (!role) {
          limiter.fail(key);
          return send(res, 303, "", "text/plain", { location: "login?e=1" });
        }
        limiter.clear(key);
        return send(res, 303, "", "text/plain", {
          location: "./",
          "set-cookie": `${SESSION_COOKIE}=${sessions.issue(role)}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200`,
        });
      }
      if (route === "POST /logout") {
        return send(res, 303, "", "text/plain", {
          location: "login",
          "set-cookie": `${SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0`,
        });
      }

      const role = roleOf(req);
      if (route === "GET /" || route === "GET /index.html") {
        if (!role) return send(res, 303, "", "text/plain", { location: "login" });
        return send(res, 200, renderStatusPage(options.brandName));
      }
      if (!role)
        return send(res, 401, JSON.stringify({ error: "unauthorized" }), "application/json");

      if (route === "GET /api/snapshot") {
        const snapshot = await options.collect();
        return send(
          res,
          200,
          JSON.stringify({ role, actions: options.allowActions, snapshot }),
          "application/json",
        );
      }

      const action = url.pathname.match(/^\/api\/action\/(\w+)$/)?.[1] as
        | SupervisorAction
        | undefined;
      if (req.method === "POST" && action) {
        if (!ACTIONS.has(action)) return send(res, 404, "{}", "application/json");
        // A custom header forces a CORS preflight, which this server never answers.
        if (!sameOrigin(req) || req.headers["x-frogg-supervisor"] !== "1") {
          return send(res, 403, JSON.stringify({ error: "cross-origin" }), "application/json");
        }
        if (!options.allowActions) {
          return send(res, 403, JSON.stringify({ error: "actions disabled" }), "application/json");
        }
        if (!roleSatisfies(role, "owner")) {
          return send(
            res,
            403,
            JSON.stringify({ error: "owner role required" }),
            "application/json",
          );
        }
        const error = await options.runAction(action);
        return send(
          res,
          error ? 500 : 200,
          JSON.stringify(error ? { error } : { ok: true }),
          "application/json",
        );
      }

      return send(res, 404, "not found", "text/plain");
    } catch (error) {
      return send(res, 500, JSON.stringify({ error: String(error) }), "application/json");
    }
  });
}
