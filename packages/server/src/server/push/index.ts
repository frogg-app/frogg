import type pino from "pino";
import type { PushPreferences, PushProvider } from "@frogg/protocol/messages";

import {
  createApnsSender,
  createFcmSender,
  type NativePushEnv,
  type NativePushSender,
} from "./native-senders.js";
import { PushService, type PushPayload } from "./push-service.js";
import { PushTokenStore, type PushSubscription } from "./token-store.js";

export type { PushPayload };

const PUSH_TOKEN_LEASE_MS = 48 * 60 * 60 * 1000;

/** Agent attention events a device can opt in or out of. */
export type PushEvent = "finished" | "permission" | "error";

/** What a send is about; omitted, every active device gets it (storage, terminal alerts). */
export interface PushContext {
  event?: PushEvent;
  agentId?: string;
}

export interface PushNotifications {
  renew(token: string, options?: { provider?: PushProvider; preferences?: PushPreferences }): void;
  revoke(token: string): void;
  send(payload: PushPayload, context?: PushContext): Promise<void>;
}

export type PushNotificationSender = Pick<PushNotifications, "send">;

export type PushDeliver = (
  tokens: string[],
  payload: PushPayload,
  provider: PushProvider,
) => Promise<void>;

export function wantsPush(subscription: PushSubscription, context: PushContext = {}): boolean {
  const { preferences } = subscription;
  if (context.agentId && preferences.mutedAgentIds.includes(context.agentId)) return false;
  if (context.event && !preferences[context.event]) return false;
  return true;
}

export function createPushNotifications(options: {
  logger: pino.Logger;
  filePath: string;
  now?: () => number;
  deliver?: PushDeliver;
  env?: NativePushEnv;
}): PushNotifications {
  const now = options.now ?? Date.now;
  const store = new PushTokenStore(options.logger, options.filePath, now, PUSH_TOKEN_LEASE_MS);
  const revoke = (token: string) => store.revokeToken(token);
  const deliver =
    options.deliver ?? defaultDeliver(options.logger, options.env ?? process.env, revoke);

  return {
    renew(token, renewOptions) {
      store.renewToken(token, renewOptions);
    },
    revoke(token) {
      store.revokeToken(token);
    },
    async send(payload, context) {
      const targets = store.getActiveSubscriptions().filter((s) => wantsPush(s, context));
      options.logger.info(
        { tokenCount: targets.length, event: context?.event },
        "Sending push notification",
      );
      const byProvider = new Map<PushProvider, string[]>();
      for (const s of targets) {
        byProvider.set(s.provider, [...(byProvider.get(s.provider) ?? []), s.token]);
      }
      await Promise.all(
        Array.from(byProvider, ([provider, tokens]) => deliver(tokens, payload, provider)),
      );
    },
  };
}

function defaultDeliver(
  logger: pino.Logger,
  env: NativePushEnv,
  revoke: (token: string) => void,
): PushDeliver {
  const expo = new PushService(logger, revoke);
  const native: Record<"fcm" | "apns", NativePushSender> = {
    fcm: createFcmSender({ logger, env, revokeToken: revoke }),
    apns: createApnsSender({ logger, env, revokeToken: revoke }),
  };
  return (tokens, payload, provider) =>
    provider === "expo" ? expo.sendPush(tokens, payload) : native[provider].send(tokens, payload);
}
