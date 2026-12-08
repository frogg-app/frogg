import type pino from "pino";
import { existsSync, readFileSync } from "node:fs";

import type { PushPreferences, PushProvider } from "@frogg/protocol/messages";

import { ensurePrivateFile, writePrivateFileAtomicSync } from "../private-files.js";

export interface ResolvedPushPreferences {
  finished: boolean;
  permission: boolean;
  error: boolean;
  mutedAgentIds: string[];
}

export interface PushSubscription {
  token: string;
  provider: PushProvider;
  preferences: ResolvedPushPreferences;
}

interface StoredSubscription {
  expiresAt: number;
  provider: PushProvider;
  preferences: ResolvedPushPreferences;
}

export const DEFAULT_PUSH_PREFERENCES: ResolvedPushPreferences = {
  finished: true,
  permission: true,
  error: false,
  mutedAgentIds: [],
};

export function resolvePushPreferences(prefs?: PushPreferences | null): ResolvedPushPreferences {
  return {
    finished: prefs?.finished ?? DEFAULT_PUSH_PREFERENCES.finished,
    permission: prefs?.permission ?? DEFAULT_PUSH_PREFERENCES.permission,
    error: prefs?.error ?? DEFAULT_PUSH_PREFERENCES.error,
    mutedAgentIds: Array.from(new Set(prefs?.mutedAgentIds ?? [])),
  };
}

const PROVIDERS: ReadonlySet<string> = new Set<PushProvider>(["expo", "fcm", "apns"]);

function parseProvider(value: unknown): PushProvider {
  return typeof value === "string" && PROVIDERS.has(value) ? (value as PushProvider) : "expo";
}

function samePreferences(a: ResolvedPushPreferences, b: ResolvedPushPreferences): boolean {
  return (
    a.finished === b.finished &&
    a.permission === b.permission &&
    a.error === b.error &&
    a.mutedAgentIds.length === b.mutedAgentIds.length &&
    a.mutedAgentIds.every((id, i) => id === b.mutedAgentIds[i])
  );
}

/**
 * Store for push tokens (Expo, FCM, APNs) and each device's event preferences.
 *
 * Tokens are persisted to disk so pushes still work after daemon restarts.
 */
export class PushTokenStore {
  private readonly logger: pino.Logger;
  private subscriptions = new Map<string, StoredSubscription>();
  private readonly filePath: string;
  private readonly now: () => number;
  private readonly leaseMs: number;
  private readonly write: typeof writePrivateFileAtomicSync;

  constructor(
    logger: pino.Logger,
    filePath: string,
    now: () => number,
    leaseMs: number,
    write: typeof writePrivateFileAtomicSync = writePrivateFileAtomicSync,
  ) {
    this.logger = logger.child({ component: "token-store" });
    this.filePath = filePath;
    this.now = now;
    this.leaseMs = leaseMs;
    this.write = write;
    this.loadFromDisk();
  }

  /**
   * Renew a token's lease. `provider`/`preferences` replace the stored ones when given;
   * omitted, an existing token keeps its own and a new one gets Expo + defaults.
   */
  renewToken(
    token: string,
    options: { provider?: PushProvider; preferences?: PushPreferences } = {},
  ): void {
    const normalized = token.trim();
    if (!normalized) return;
    const now = this.now();
    const current = this.subscriptions.get(normalized);
    const provider = options.provider ?? current?.provider ?? "expo";
    const preferences = options.preferences
      ? resolvePushPreferences(options.preferences)
      : (current?.preferences ?? resolvePushPreferences());
    const unchanged =
      current !== undefined &&
      current.provider === provider &&
      samePreferences(current.preferences, preferences);
    if (unchanged && current.expiresAt - now > this.leaseMs / 2) return;
    const next = new Map(this.subscriptions);
    next.set(normalized, { expiresAt: now + this.leaseMs, provider, preferences });
    this.persist(next);
    this.subscriptions = next;
    this.logger.debug({ total: this.subscriptions.size }, "Renewed token");
  }

  revokeToken(token: string): void {
    const normalized = token.trim();
    if (!normalized) return;
    if (!this.subscriptions.has(normalized)) return;
    const next = new Map(this.subscriptions);
    next.delete(normalized);
    this.persist(next);
    this.subscriptions = next;
    this.logger.debug({ total: this.subscriptions.size }, "Revoked token");
  }

  getActiveTokens(): string[] {
    return this.getActiveSubscriptions().map((s) => s.token);
  }

  getActiveSubscriptions(): PushSubscription[] {
    const now = this.now();
    const active = new Map(this.subscriptions);
    for (const [token, { expiresAt }] of this.subscriptions) {
      if (expiresAt <= now) {
        active.delete(token);
      }
    }
    if (active.size !== this.subscriptions.size) {
      try {
        this.persist(active);
        this.subscriptions = active;
      } catch {
        // Keep the previous state so a later send retries pruning. Expired tokens
        // are still excluded from this delivery.
      }
    }
    return Array.from(active, ([token, s]) => ({
      token,
      provider: s.provider,
      preferences: s.preferences,
    }));
  }

  private loadFromDisk(): void {
    try {
      if (!existsSync(this.filePath)) {
        return;
      }
      ensurePrivateFile(this.filePath);
      const raw = readFileSync(this.filePath, "utf-8");
      const parsed = JSON.parse(raw) as { subscriptions?: unknown; tokens?: unknown };
      const loaded = new Map<string, StoredSubscription>();
      const subscriptions = Array.isArray(parsed.subscriptions) ? parsed.subscriptions : [];
      for (const value of subscriptions) {
        if (!value || typeof value !== "object") continue;
        const candidate = value as {
          token?: unknown;
          expiresAt?: unknown;
          provider?: unknown;
          preferences?: unknown;
        };
        if (typeof candidate.token !== "string" || typeof candidate.expiresAt !== "string")
          continue;
        const token = candidate.token.trim();
        const expiresAt = Date.parse(candidate.expiresAt);
        if (token && Number.isFinite(expiresAt)) {
          const prefs =
            candidate.preferences && typeof candidate.preferences === "object"
              ? (candidate.preferences as PushPreferences)
              : undefined;
          loaded.set(token, {
            expiresAt,
            provider: parseProvider(candidate.provider),
            preferences: resolvePushPreferences(prefs),
          });
        }
      }
      this.subscriptions = loaded;

      const legacyTokens = Array.isArray(parsed.tokens)
        ? parsed.tokens.filter((token): token is string => typeof token === "string")
        : [];
      if (legacyTokens.length > 0) {
        const migrated = new Map(loaded);
        const expiresAt = this.now() + this.leaseMs;
        for (const token of legacyTokens) {
          const normalized = token.trim();
          if (normalized) {
            migrated.set(normalized, {
              expiresAt,
              provider: "expo",
              preferences: resolvePushPreferences(),
            });
          }
        }
        this.persist(migrated);
        this.subscriptions = migrated;
      }
      this.logger.info({ total: this.subscriptions.size }, "Loaded push tokens");
    } catch (error) {
      const err = error instanceof Error ? error : new Error(String(error));
      this.logger.warn({ err }, "Failed to load push tokens");
    }
  }

  private persist(subscriptions: ReadonlyMap<string, StoredSubscription>): void {
    try {
      const payload =
        JSON.stringify(
          {
            subscriptions: Array.from(subscriptions, ([token, s]) => ({
              token,
              expiresAt: new Date(s.expiresAt).toISOString(),
              provider: s.provider,
              preferences: s.preferences,
            })),
          },
          null,
          2,
        ) + "\n";
      this.write(this.filePath, payload);
    } catch (error) {
      const err = error instanceof Error ? error : new Error(String(error));
      this.logger.warn({ err }, "Failed to persist push tokens");
      throw err;
    }
  }
}
