import { createSign, sign as cryptoSign } from "node:crypto";
import { readFileSync } from "node:fs";
import { connect } from "node:http2";
import type pino from "pino";

import type { PushPayload } from "./push-service.js";

/**
 * Direct FCM (Android) and APNs (iOS) senders for the Rust client, which has no Expo token.
 * Both are off until the daemon host is given credentials; unconfigured, sends are logged
 * and dropped so the Expo path is unaffected.
 */
export interface NativePushSender {
  readonly configured: boolean;
  send(tokens: string[], payload: PushPayload): Promise<void>;
}

export interface NativePushEnv {
  /** Path to a Firebase service-account JSON (needs `project_id`, `client_email`, `private_key`). */
  FROGG_PUSH_FCM_SERVICE_ACCOUNT?: string;
  /** Path to the APNs auth key (.p8). */
  FROGG_PUSH_APNS_KEY_PATH?: string;
  FROGG_PUSH_APNS_KEY_ID?: string;
  FROGG_PUSH_APNS_TEAM_ID?: string;
  /** The iOS bundle id. */
  FROGG_PUSH_APNS_TOPIC?: string;
  /** "1" for api.push.apple.com, otherwise the sandbox. */
  FROGG_PUSH_APNS_PRODUCTION?: string;
}

type Fetch = typeof fetch;

function base64url(input: string | Buffer): string {
  return Buffer.from(input).toString("base64url");
}

/** FCM data values must be strings. */
export function toStringData(data?: Record<string, unknown>): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [key, value] of Object.entries(data ?? {})) {
    if (value === undefined || value === null) continue;
    out[key] = typeof value === "string" ? value : JSON.stringify(value);
  }
  return out;
}

function unconfigured(logger: pino.Logger, name: string): NativePushSender {
  return {
    configured: false,
    async send(tokens) {
      if (tokens.length > 0) {
        logger.warn({ tokenCount: tokens.length }, `${name} push not configured; dropping`);
      }
    },
  };
}

interface ServiceAccount {
  project_id: string;
  client_email: string;
  private_key: string;
}

export function createFcmSender(options: {
  logger: pino.Logger;
  env: NativePushEnv;
  revokeToken: (token: string) => void;
  fetchImpl?: Fetch;
  now?: () => number;
}): NativePushSender {
  const logger = options.logger.child({ component: "fcm" });
  const path = options.env.FROGG_PUSH_FCM_SERVICE_ACCOUNT?.trim();
  if (!path) return unconfigured(logger, "FCM");
  let account: ServiceAccount;
  try {
    account = JSON.parse(readFileSync(path, "utf-8")) as ServiceAccount;
    if (!account.project_id || !account.client_email || !account.private_key) {
      throw new Error("service account is missing project_id/client_email/private_key");
    }
  } catch (err) {
    logger.error({ err }, "FCM service account unreadable; FCM push disabled");
    return unconfigured(logger, "FCM");
  }
  const fetchImpl = options.fetchImpl ?? fetch;
  const now = options.now ?? Date.now;
  let cached: { token: string; expiresAt: number } | null = null;

  async function accessToken(): Promise<string> {
    if (cached && cached.expiresAt - now() > 60_000) return cached.token;
    const iat = Math.floor(now() / 1000);
    const unsigned = `${base64url(JSON.stringify({ alg: "RS256", typ: "JWT" }))}.${base64url(
      JSON.stringify({
        iss: account.client_email,
        scope: "https://www.googleapis.com/auth/firebase.messaging",
        aud: "https://oauth2.googleapis.com/token",
        iat,
        exp: iat + 3600,
      }),
    )}`;
    const signature = createSign("RSA-SHA256").update(unsigned).sign(account.private_key);
    const res = await fetchImpl("https://oauth2.googleapis.com/token", {
      method: "POST",
      headers: { "Content-Type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({
        grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
        assertion: `${unsigned}.${base64url(signature)}`,
      }).toString(),
    });
    if (!res.ok) throw new Error(`FCM token exchange failed: ${res.status}`);
    const body = (await res.json()) as { access_token: string; expires_in: number };
    cached = { token: body.access_token, expiresAt: now() + body.expires_in * 1000 };
    return cached.token;
  }

  return {
    configured: true,
    async send(tokens, payload) {
      if (tokens.length === 0) return;
      let bearer: string;
      try {
        bearer = await accessToken();
      } catch (err) {
        logger.error({ err }, "FCM auth failed");
        return;
      }
      const url = `https://fcm.googleapis.com/v1/projects/${account.project_id}/messages:send`;
      await Promise.all(
        tokens.map(async (token) => {
          try {
            const res = await fetchImpl(url, {
              method: "POST",
              headers: { Authorization: `Bearer ${bearer}`, "Content-Type": "application/json" },
              body: JSON.stringify({
                message: {
                  token,
                  notification: { title: payload.title, body: payload.body },
                  data: toStringData(payload.data),
                  android: { priority: "high" },
                },
              }),
            });
            if (res.ok) return;
            const text = await res.text().catch(() => "");
            logger.warn({ status: res.status, body: text.slice(0, 300) }, "FCM send failed");
            if (res.status === 404 || text.includes("UNREGISTERED")) options.revokeToken(token);
          } catch (err) {
            logger.error({ err }, "FCM send error");
          }
        }),
      );
    },
  };
}

export function createApnsSender(options: {
  logger: pino.Logger;
  env: NativePushEnv;
  revokeToken: (token: string) => void;
  now?: () => number;
}): NativePushSender {
  const logger = options.logger.child({ component: "apns" });
  const { env } = options;
  const keyPath = env.FROGG_PUSH_APNS_KEY_PATH?.trim();
  const keyId = env.FROGG_PUSH_APNS_KEY_ID?.trim();
  const teamId = env.FROGG_PUSH_APNS_TEAM_ID?.trim();
  const topic = env.FROGG_PUSH_APNS_TOPIC?.trim();
  if (!keyPath || !keyId || !teamId || !topic) return unconfigured(logger, "APNs");
  let key: string;
  try {
    key = readFileSync(keyPath, "utf-8");
  } catch (err) {
    logger.error({ err }, "APNs key unreadable; APNs push disabled");
    return unconfigured(logger, "APNs");
  }
  const now = options.now ?? Date.now;
  const host =
    env.FROGG_PUSH_APNS_PRODUCTION === "1"
      ? "https://api.push.apple.com"
      : "https://api.sandbox.push.apple.com";
  let cached: { jwt: string; issuedAt: number } | null = null;

  function providerToken(): string {
    // Apple wants the token refreshed at most hourly and at least every hour.
    if (cached && now() - cached.issuedAt < 50 * 60_000) return cached.jwt;
    const unsigned = `${base64url(JSON.stringify({ alg: "ES256", kid: keyId }))}.${base64url(
      JSON.stringify({ iss: teamId, iat: Math.floor(now() / 1000) }),
    )}`;
    const sig = cryptoSign("sha256", Buffer.from(unsigned), { key, dsaEncoding: "ieee-p1363" });
    cached = { jwt: `${unsigned}.${base64url(sig)}`, issuedAt: now() };
    return cached.jwt;
  }

  return {
    configured: true,
    async send(tokens, payload) {
      if (tokens.length === 0) return;
      const session = connect(host);
      session.on("error", (err) => logger.error({ err }, "APNs connection error"));
      const body = JSON.stringify({
        aps: { alert: { title: payload.title, body: payload.body }, sound: "default" },
        ...toStringData(payload.data),
      });
      try {
        await Promise.all(
          tokens.map(
            (token) =>
              new Promise<void>((resolve) => {
                const req = session.request({
                  ":method": "POST",
                  ":path": `/3/device/${token}`,
                  authorization: `bearer ${providerToken()}`,
                  "apns-topic": topic,
                  "apns-push-type": "alert",
                  "content-type": "application/json",
                });
                let status = 0;
                let text = "";
                req.on("response", (h) => (status = Number(h[":status"])));
                req.on("data", (c: Buffer) => (text += c.toString()));
                req.on("end", () => {
                  if (status !== 200) {
                    logger.warn({ status, body: text.slice(0, 300) }, "APNs send failed");
                    if (status === 410 || text.includes("BadDeviceToken")) {
                      options.revokeToken(token);
                    }
                  }
                  resolve();
                });
                req.on("error", (err) => {
                  logger.error({ err }, "APNs send error");
                  resolve();
                });
                req.end(body);
              }),
          ),
        );
      } finally {
        session.close();
      }
    },
  };
}
