import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { expect, test } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import { AgentManager } from "./agent-manager.js";
import { ensureAgentLoaded } from "./agent-loading.js";
import { AgentStorage } from "./agent-storage.js";
import { runCleanCut } from "./clean-cut.js";
import type {
  AgentClient,
  AgentLaunchContext,
  AgentPersistenceHandle,
  AgentResumeSessionOptions,
  AgentSession,
  AgentSessionConfig,
  AgentStreamEvent,
  AgentTimelineItem,
  CleanCutMarker,
} from "./agent-sdk-types.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";

test("loads archived records for history and active records with the interactive default", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "agent-loading-purpose-"));
  const logger = createTestLogger();
  const storage = new AgentStorage(path.join(root, "agents"), logger);
  const baseClient = createTestAgentClients().codex;
  if (!baseClient) {
    throw new Error("expected Codex test client");
  }

  const resumeOptions: Array<AgentResumeSessionOptions | undefined> = [];
  const client: AgentClient = {
    provider: baseClient.provider,
    capabilities: baseClient.capabilities,
    createSession: async (
      config: AgentSessionConfig,
      launchContext?: AgentLaunchContext,
    ): Promise<AgentSession> => await baseClient.createSession(config, launchContext),
    resumeSession: async (
      handle: AgentPersistenceHandle,
      overrides?: Partial<AgentSessionConfig>,
      launchContext?: AgentLaunchContext,
      options?: AgentResumeSessionOptions,
    ): Promise<AgentSession> => {
      resumeOptions.push(options);
      return await baseClient.resumeSession(handle, overrides, launchContext);
    },
    fetchCatalog: async (options) => await baseClient.fetchCatalog(options),
    isAvailable: async () => await baseClient.isAvailable(),
  };
  const manager = new AgentManager({
    clients: { codex: client },
    registry: storage,
    logger,
  });

  const archivedId = "00000000-0000-4000-8000-000000000301";
  const activeId = "00000000-0000-4000-8000-000000000302";

  try {
    const archived = await manager.createAgent({ provider: "codex", cwd: root }, archivedId, {
      workspaceId: "workspace-archived",
    });
    await manager.archiveAgent(archived.id);

    const active = await manager.createAgent({ provider: "codex", cwd: root }, activeId, {
      workspaceId: "workspace-active",
    });
    await manager.closeAgent(active.id);

    await ensureAgentLoaded(archived.id, { agentManager: manager, agentStorage: storage, logger });
    await ensureAgentLoaded(active.id, { agentManager: manager, agentStorage: storage, logger });

    expect(resumeOptions).toEqual([{ purpose: "history" }, undefined]);
  } finally {
    await Promise.all([
      manager.closeAgent(archivedId).catch(() => undefined),
      manager.closeAgent(activeId).catch(() => undefined),
    ]);
    await manager.flush().catch(() => undefined);
    await storage.flush().catch(() => undefined);
    await rm(root, { recursive: true, force: true });
  }
});

test("loading an agent cut just before a restart puts the ended conversation back", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "agent-loading-clean-cut-"));
  const logger = createTestLogger();
  const storage = new AgentStorage(path.join(root, "agents"), logger);
  const baseClient = createTestAgentClients().codex;
  if (!baseClient) {
    throw new Error("expected Codex test client");
  }
  const endedHistory: AgentTimelineItem[] = [
    { type: "user_message", text: "first" },
    { type: "assistant_message", text: "a1" },
  ];
  const resumed: string[] = [];
  // A fresh session after a cut has no provider id until its first message,
  // so its record is saved without a persistence handle.
  const client: AgentClient = {
    provider: baseClient.provider,
    capabilities: baseClient.capabilities,
    createSession: async (config, launchContext) => {
      const session = await baseClient.createSession(config, launchContext);
      session.describePersistence = () => null;
      return session;
    },
    resumeSession: async (handle, overrides, launchContext) => {
      resumed.push(handle.sessionId);
      const session = await baseClient.resumeSession(handle, overrides, launchContext);
      session.streamHistory = async function* () {
        for (const item of endedHistory) {
          yield { type: "timeline", provider: "codex", item } satisfies AgentStreamEvent;
        }
      };
      return session;
    },
    fetchCatalog: async (options) => await baseClient.fetchCatalog(options),
    isAvailable: async () => await baseClient.isAvailable(),
  };
  const agentId = "00000000-0000-4000-8000-000000000303";
  const before = new AgentManager({ clients: { codex: client }, registry: storage, logger });
  try {
    await before.createAgent({ provider: "codex", cwd: root }, agentId, {
      workspaceId: "workspace-cut",
    });
    await before.recordCleanCut(agentId, {
      summary: "did the first thing",
      previousSessionId: "ended-session",
      previousProvider: "codex",
    });
    await before.closeAgent(agentId);
    await before.flush();
    await storage.flush();
    const stored = await storage.get(agentId);
    if (!stored) throw new Error("expected a stored record");
    await storage.upsert({ ...stored, persistence: null });
    await storage.flush();

    const after = new AgentManager({ clients: { codex: client }, registry: storage, logger });
    await ensureAgentLoaded(agentId, { agentManager: after, agentStorage: storage, logger });

    expect(resumed).toEqual(["ended-session"]);
    expect(
      after.getTimeline(agentId).map((item) => (item.type === "compaction" ? "cut" : item.type)),
    ).toEqual(["user_message", "assistant_message", "cut"]);
    expect(after.getPendingCleanCut(agentId)?.marker.summary).toBe("did the first thing");
    await after.closeAgent(agentId).catch(() => undefined);
  } finally {
    await before.closeAgent(agentId).catch(() => undefined);
    await storage.flush().catch(() => undefined);
    await rm(root, { recursive: true, force: true });
  }
});

test("a clean cut right after a restart still knows the old context size and cache state", async () => {
  const root = await mkdtemp(path.join(tmpdir(), "agent-loading-cut-usage-"));
  const logger = createTestLogger();
  const storage = new AgentStorage(path.join(root, "agents"), logger);
  const baseClient = createTestAgentClients().codex;
  if (!baseClient) {
    throw new Error("expected Codex test client");
  }
  // Replayed history reports usage too, but without the context size: it must
  // not wipe the stored figure or restart the cache clock.
  const client: AgentClient = {
    provider: baseClient.provider,
    capabilities: baseClient.capabilities,
    createSession: async (config, launchContext) =>
      await baseClient.createSession(config, launchContext),
    resumeSession: async (handle, overrides, launchContext) => {
      const session = await baseClient.resumeSession(handle, overrides, launchContext);
      session.streamHistory = async function* () {
        yield {
          type: "timeline",
          provider: "codex",
          item: { type: "user_message", text: "first" },
        } satisfies AgentStreamEvent;
        yield {
          type: "timeline",
          provider: "codex",
          item: { type: "assistant_message", text: "a1" },
        } satisfies AgentStreamEvent;
        yield {
          type: "usage_updated",
          provider: "codex",
          usage: { inputTokens: 10 },
        } as AgentStreamEvent;
      };
      return session;
    },
    fetchCatalog: async (options) => await baseClient.fetchCatalog(options),
    isAvailable: async () => await baseClient.isAvailable(),
  };
  const agentId = "00000000-0000-4000-8000-000000000304";
  const before = new AgentManager({ clients: { codex: client }, registry: storage, logger });
  let after: AgentManager | undefined;
  try {
    await before.createAgent({ provider: "codex", cwd: root }, agentId, {
      workspaceId: "workspace-cut-usage",
    });
    await before.closeAgent(agentId);
    await before.flush();
    await storage.flush();
    const stored = await storage.get(agentId);
    if (!stored) throw new Error("expected a stored record");
    await storage.upsert({
      ...stored,
      lastUsage: { contextWindowUsedTokens: 90_000, inputTokens: 1_000 },
      lastUsageAt: new Date(Date.now() - 60_000).toISOString(),
    });
    await storage.flush();

    after = new AgentManager({ clients: { codex: client }, registry: storage, logger });
    await ensureAgentLoaded(agentId, { agentManager: after, agentStorage: storage, logger });
    const cuts: CleanCutMarker[] = [];
    const manager = after;
    const recordCleanCut = manager.recordCleanCut.bind(manager);
    manager.recordCleanCut = async (id, marker) => {
      cuts.push(marker);
      return await recordCleanCut(id, marker);
    };
    await runCleanCut(
      {
        agentManager: manager,
        providerSnapshotManager: { listProviders: async () => [] },
        logger: { info: () => {}, warn: () => {} },
        runner: (async () => ({ summary: "did the first thing" })) as never,
      },
      { agentId, target: {}, summariser: { provider: "codex", model: "gpt-mini" } },
    );

    expect(cuts).toHaveLength(1);
    expect(cuts[0]).toMatchObject({ previousContextTokens: 90_000, previousCacheState: "warm" });
  } finally {
    await after?.closeAgent(agentId).catch(() => undefined);
    await before.closeAgent(agentId).catch(() => undefined);
    await storage.flush().catch(() => undefined);
    await rm(root, { recursive: true, force: true });
  }
});
