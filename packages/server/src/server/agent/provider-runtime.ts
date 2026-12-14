import type { Logger } from "pino";

import {
  ProviderSnapshotManager,
  type ProviderSnapshotManagerOptions,
} from "./provider-snapshot-manager.js";
import { OpenCodeBridge } from "./providers/opencode/bridge.js";
import type { FroggToolCatalog } from "./tools/types.js";
import { ProviderAccountStore } from "../provider-accounts/provider-account-store.js";
import {
  resolveAgentProviderAccountEnv,
  resolveProviderAccountConfigDir,
  resolveProviderAccountEnv,
} from "../provider-accounts/provider-account-env.js";

/**
 * How often the daemon re-checks the accounts' credential files. A sign-in or
 * sign-out done outside the daemon (a `claude login` run by another tool, a deleted
 * `.credentials.json`) changes nothing else the daemon can observe, and the
 * file is replaced rather than edited, so a poll is simpler than fs.watch.
 */
const CREDENTIALS_POLL_INTERVAL_MS = 3_000;

export interface AgentProviderRuntime {
  snapshotManager: ProviderSnapshotManager;
  setFroggToolCatalog(catalog: FroggToolCatalog | null): void;
  shutdown(): Promise<void>;
}

interface CreateAgentProviderRuntimeOptions {
  froggHome: string;
  logger: Logger;
  snapshotManager: Omit<ProviderSnapshotManagerOptions, "logger" | "openCodeBridge">;
}

export async function createAgentProviderRuntime(
  options: CreateAgentProviderRuntimeOptions,
): Promise<AgentProviderRuntime> {
  const bridge = new OpenCodeBridge({ froggHome: options.froggHome, logger: options.logger });
  const providerAccountStore = new ProviderAccountStore({ froggHome: options.froggHome });
  try {
    await bridge.start();
    const snapshotManager = new ProviderSnapshotManager({
      ...options.snapshotManager,
      logger: options.logger.child({ module: "provider-snapshot-manager" }),
      openCodeBridge: bridge,
      providerAccountEnv: (providerId) => {
        try {
          return resolveProviderAccountEnv(providerAccountStore, providerId);
        } catch (error) {
          options.logger.warn(
            { err: error, providerId },
            "Failed to resolve provider account env overlay",
          );
          return undefined;
        }
      },
      providerAccountEnvForAgent: (providerId, accountId) => {
        try {
          return resolveAgentProviderAccountEnv(providerAccountStore, providerId, accountId);
        } catch (error) {
          options.logger.warn(
            { err: error, providerId, accountId },
            "Failed to resolve per-agent provider account env overlay",
          );
          return { env: {} };
        }
      },
      // COMPAT(providerAccountAllowedModels): added in v1.4.2, remove after 2027-09-17.
      // A failure to read the restriction must not block a launch, so it degrades
      // to "unrestricted" and is logged.
      providerAccountAllowedModels: (providerId, accountId) => {
        try {
          return providerAccountStore.allowedModelsFor(providerId, accountId);
        } catch (error) {
          options.logger.warn(
            { err: error, providerId, accountId },
            "Failed to resolve provider account model restrictions",
          );
          return undefined;
        }
      },
      // COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
      // Only a transfer reads this, and it reports its own failure, so an error
      // here degrades to "unknown directory" and the transfer is refused.
      providerAccountConfigDir: (providerId, accountId) => {
        try {
          return resolveProviderAccountConfigDir(providerAccountStore, providerId, accountId);
        } catch (error) {
          options.logger.warn(
            { err: error, providerId, accountId },
            "Failed to resolve provider account config directory",
          );
          return undefined;
        }
      },
      // COMPAT(agentDelete): every config directory the provider's accounts use, so deleting a
      // conversation also finds the copies an account transfer left behind. Errors propagate:
      // the delete reports the copies it could not check instead of assuming there are none.
      providerAccountConfigDirs: (providerId) => {
        const dirs = new Set<string>();
        const primary = resolveProviderAccountConfigDir(providerAccountStore, providerId, null);
        if (primary) dirs.add(primary);
        for (const account of providerAccountStore.list(providerId)) {
          const dir = resolveProviderAccountConfigDir(providerAccountStore, providerId, account.id);
          if (dir) dirs.add(dir);
        }
        return [...dirs];
      },
      // COMPAT(providerAccountPreferences): added in v1.5.6, remove after 2027-09-19.
      providerAccountSystemPrompt: (providerId, accountId) => {
        try {
          return providerAccountStore.systemPromptFor(providerId, accountId);
        } catch (error) {
          options.logger.warn(
            { err: error, providerId, accountId },
            "Failed to resolve provider account system prompt",
          );
          return undefined;
        }
      },
    });
    const stopCredentialsWatch = watchAccountCredentials(
      providerAccountStore,
      () => snapshotManager.republishSnapshots(),
      options.logger,
    );
    let shutdownPromise: Promise<void> | null = null;
    return {
      snapshotManager,
      setFroggToolCatalog: (catalog) => bridge.setManifestCatalog(catalog),
      shutdown: () => {
        stopCredentialsWatch();
        shutdownPromise ??= shutdownProviderRuntime(snapshotManager, bridge);
        return shutdownPromise;
      },
    };
  } catch (error) {
    await bridge.close().catch(() => undefined);
    throw error;
  }
}

async function shutdownProviderRuntime(
  snapshotManager: ProviderSnapshotManager,
  bridge: OpenCodeBridge,
): Promise<void> {
  try {
    await snapshotManager.shutdown();
  } finally {
    await bridge.close();
  }
}

/**
 * Polls every account's `authenticated` flag and calls `onChange` when any of
 * them flips, so the snapshot's sign-in warning follows logins and logouts made
 * outside the daemon. Returns the stop function.
 */
export function watchAccountCredentials(
  store: Pick<ProviderAccountStore, "list">,
  onChange: () => void,
  logger: Logger,
  intervalMs: number = CREDENTIALS_POLL_INTERVAL_MS,
): () => void {
  const readSignature = (): string | null => {
    try {
      return store
        .list(undefined, { includeImplicitDefault: true })
        .map((account) => `${account.id}:${account.authenticated ? 1 : 0}`)
        .join(",");
    } catch (error) {
      logger.debug({ err: error }, "Failed to read provider account credentials state");
      return null;
    }
  };
  let last = readSignature();
  const timer = setInterval(() => {
    const next = readSignature();
    if (next === null || next === last) return;
    last = next;
    onChange();
  }, intervalMs);
  timer.unref?.();
  return () => clearInterval(timer);
}
