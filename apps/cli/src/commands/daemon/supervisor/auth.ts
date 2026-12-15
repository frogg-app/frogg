import { createHash, createHmac, randomBytes, scryptSync, timingSafeEqual } from "node:crypto";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

/**
 * The supervisor accepts the daemon's own credentials, read straight from
 * `$FROGG_HOME` so they work while the daemon is down:
 *
 * - the daemon password (`config.json` `auth.password`, scrypt or bcrypt) → owner
 * - a paired device credential (`principals.json`, sha256) → that device's role
 * - the 0600 `local-token`, from loopback only → owner
 *
 * A login mints an HMAC-signed session cookie under a per-process key, so a
 * supervisor restart signs everyone out. Nothing is ever admitted on locality.
 */

export type Role = "viewer" | "operator" | "owner";
const ROLE_RANK: Record<Role, number> = { viewer: 0, operator: 1, owner: 2 };

export function roleSatisfies(role: Role, needed: Role): boolean {
  return ROLE_RANK[role] >= ROLE_RANK[needed];
}

export const SESSION_COOKIE = "frogg_supervisor";
const SESSION_TTL_MS = 12 * 60 * 60 * 1000;

function safeEqual(a: Buffer, b: Buffer): boolean {
  return a.length === b.length && timingSafeEqual(a, b);
}

function readJson(file: string): unknown {
  try {
    return JSON.parse(readFileSync(file, "utf8"));
  } catch {
    return null;
  }
}

/** Same format check and KDF as `verifyDaemonPasswordSync` in the server. */
export function verifyPassword(token: string, hash: string): boolean {
  if (/^\$2[aby]\$/.test(hash)) {
    try {
      const require = createRequire(import.meta.url);
      const bcrypt = require("bcryptjs") as { compareSync(a: string, b: string): boolean };
      return bcrypt.compareSync(token, hash);
    } catch {
      return false;
    }
  }
  const m = hash.match(/^scrypt\$(\d+)\$(\d+)\$(\d+)\$([A-Za-z0-9_-]+)\$([A-Za-z0-9_-]+)$/);
  if (!m) return false;
  const expected = Buffer.from(m[5]!, "base64url");
  const actual = scryptSync(token, Buffer.from(m[4]!, "base64url"), expected.length, {
    N: Number(m[1]),
    r: Number(m[2]),
    p: Number(m[3]),
    maxmem: 64 * 1024 * 1024,
  });
  return safeEqual(actual, expected);
}

export interface CredentialSource {
  froggHome: string;
}

/** The role a presented secret carries, or null. */
export function resolveCredential(
  source: CredentialSource,
  secret: string,
  loopback: boolean,
): Role | null {
  if (!secret) return null;
  const digest = Buffer.from(createHash("sha256").update(secret, "utf8").digest("hex"));
  const principals = readJson(path.join(source.froggHome, "principals.json")) as {
    principals?: Array<{ credentials?: Array<{ sha256?: string; role?: Role }> }>;
  } | null;
  for (const principal of principals?.principals ?? []) {
    for (const credential of principal.credentials ?? []) {
      if (credential.sha256 && safeEqual(Buffer.from(credential.sha256), digest)) {
        return credential.role ?? "owner";
      }
    }
  }
  if (loopback) {
    try {
      const local = readFileSync(path.join(source.froggHome, "local-token"), "utf8").trim();
      if (local && safeEqual(Buffer.from(local), Buffer.from(secret))) return "owner";
    } catch {
      /* no local token yet */
    }
  }
  const config = readJson(path.join(source.froggHome, "config.json")) as {
    daemon?: { auth?: { password?: string } };
    auth?: { password?: string };
  } | null;
  const hash = config?.daemon?.auth?.password ?? config?.auth?.password;
  if (hash && verifyPassword(secret, hash)) return "owner";
  return null;
}

/** True once the daemon has anything to check a login against. */
export function hasSecrets(source: CredentialSource): boolean {
  const config = readJson(path.join(source.froggHome, "config.json")) as {
    daemon?: { auth?: { password?: string } };
    auth?: { password?: string };
  } | null;
  if (config?.daemon?.auth?.password ?? config?.auth?.password) return true;
  const principals = readJson(path.join(source.froggHome, "principals.json")) as {
    principals?: Array<{ credentials?: unknown[] }>;
  } | null;
  return (principals?.principals ?? []).some((p) => (p.credentials ?? []).length > 0);
}

export function createSessions(now: () => number = Date.now, key = randomBytes(32)) {
  const sign = (body: string) => createHmac("sha256", key).update(body).digest("base64url");
  return {
    issue(role: Role): string {
      const body = Buffer.from(JSON.stringify({ role, exp: now() + SESSION_TTL_MS })).toString(
        "base64url",
      );
      return `${body}.${sign(body)}`;
    },
    verify(cookie: string | undefined): Role | null {
      if (!cookie) return null;
      const [body, mac] = cookie.split(".");
      if (!body || !mac || !safeEqual(Buffer.from(mac), Buffer.from(sign(body)))) return null;
      try {
        const parsed = JSON.parse(Buffer.from(body, "base64url").toString()) as {
          role?: Role;
          exp?: number;
        };
        if (!parsed.role || !(parsed.role in ROLE_RANK) || !parsed.exp || parsed.exp < now()) {
          return null;
        }
        return parsed.role;
      } catch {
        return null;
      }
    },
  };
}

/** Failed logins per client: 10 a minute, then refused until the window passes. */
export function createLoginLimiter(now: () => number = Date.now) {
  const failures = new Map<string, number[]>();
  const recent = (key: string) => (failures.get(key) ?? []).filter((t) => now() - t < 60_000);
  return {
    blocked: (key: string) => recent(key).length >= 10,
    fail: (key: string) => failures.set(key, [...recent(key), now()]),
    clear: (key: string) => failures.delete(key),
  };
}

export function parseCookies(header: string | undefined): Record<string, string> {
  const out: Record<string, string> = {};
  for (const part of (header ?? "").split(";")) {
    const eq = part.indexOf("=");
    if (eq > 0) out[part.slice(0, eq).trim()] = decodeURIComponent(part.slice(eq + 1).trim());
  }
  return out;
}
