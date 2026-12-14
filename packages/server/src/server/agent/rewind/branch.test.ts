import { describe, expect, test } from "vitest";

import { createTestLogger } from "../../../test-utils/test-logger.js";
import {
  AgentBranchBusyError,
  AgentBranchUnsupportedError,
  AgentManager,
} from "../agent-manager.js";
import type {
  AgentClient,
  AgentLaunchContext,
  AgentPersistenceHandle,
  AgentSession,
  AgentSessionConfig,
  AgentTimelineItem,
} from "../agent-sdk-types.js";
import { FakeRewindSession, REWIND_TEST_CAPABILITIES } from "./test-rewind-session.js";

const SOURCE_HISTORY: AgentTimelineItem[] = [
  { type: "user_message", text: "first", messageId: "user-1" },
  { type: "assistant_message", text: "first answer", messageId: "assistant-1" },
  { type: "user_message", text: "second", messageId: "user-2" },
  { type: "assistant_message", text: "second answer", messageId: "assistant-2" },
];

class FakeBranchSession extends FakeRewindSession {
  readonly recordedForks: Array<{ beforeMessageId: string | null }> = [];
  readonly recordedTitles: Array<string | null> = [];

  async forkConversation(input: {
    beforeMessageId: string | null;
    title: string | null;
  }): Promise<AgentPersistenceHandle> {
    this.recordedForks.push({ beforeMessageId: input.beforeMessageId });
    this.recordedTitles.push(input.title);
    return {
      provider: "claude",
      sessionId: "forked-session",
      metadata: {
        cwd: process.cwd(),
        ...(input.title ? { title: `${input.title} (fork)` } : {}),
      },
    };
  }
}

class FakeBranchClient implements AgentClient {
  readonly provider = "claude";
  readonly capabilities = REWIND_TEST_CAPABILITIES;
  readonly resumedHandles: AgentPersistenceHandle[] = [];
  readonly resumedConfigs: Array<Partial<AgentSessionConfig> | undefined> = [];
  readonly resumedLaunchContexts: Array<AgentLaunchContext | undefined> = [];
  readonly forkedSession = new FakeRewindSession();

  constructor(readonly source: FakeRewindSession) {
    this.forkedSession.history = SOURCE_HISTORY.slice(0, 2);
  }

  async createSession(_config: AgentSessionConfig): Promise<AgentSession> {
    return this.source;
  }

  async resumeSession(
    handle: AgentPersistenceHandle,
    overrides?: Partial<AgentSessionConfig>,
    launchContext?: AgentLaunchContext,
  ): Promise<AgentSession> {
    this.resumedHandles.push(handle);
    this.resumedConfigs.push(overrides);
    this.resumedLaunchContexts.push(launchContext);
    return this.forkedSession;
  }

  async fetchCatalog() {
    return { models: [], modes: [] };
  }

  async isAvailable() {
    return true;
  }
}

async function createBranchHarness(source: FakeRewindSession = new FakeBranchSession()) {
  source.history = SOURCE_HISTORY;
  const client = new FakeBranchClient(source);
  let nextId = 0;
  const manager = new AgentManager({
    clients: { claude: client },
    logger: createTestLogger(),
    idFactory: () => `00000000-0000-4000-8000-00000000091${nextId++}`,
  });
  const agent = await manager.createAgent(
    { provider: "claude", cwd: process.cwd(), model: "claude-opus-5-5", title: "Ship it" },
    undefined,
    { workspaceId: "workspace-1" },
  );
  await manager.hydrateTimelineFromProvider(agent.id, { force: true });
  return { manager, client, source, agentId: agent.id };
}

describe("AgentManager branchAgent", () => {
  test("forks before the first user message after the boundary and resumes the copy", async () => {
    const { manager, client, source, agentId } = await createBranchHarness();

    const branched = await manager.branchAgent(agentId, { boundaryMessageId: "assistant-1" });

    expect((source as FakeBranchSession).recordedForks).toEqual([{ beforeMessageId: "user-2" }]);
    expect(client.resumedHandles[0]?.sessionId).toBe("forked-session");
    expect(client.resumedConfigs[0]).toMatchObject({
      model: "claude-opus-5-5",
      title: "Ship it (fork)",
    });
    expect((source as FakeBranchSession).recordedTitles).toEqual(["Ship it"]);
    expect(branched.id).not.toBe(agentId);
    expect(branched.workspaceId).toBe("workspace-1");
    expect(manager.fetchTimeline(branched.id, { limit: 0 }).rows.map((row) => row.item)).toEqual(
      SOURCE_HISTORY.slice(0, 2),
    );
    expect(manager.fetchTimeline(agentId, { limit: 0 }).rows).toHaveLength(4);
  });

  test("copies the whole conversation without a boundary or after the last turn", async () => {
    const { manager, source, agentId } = await createBranchHarness();

    await manager.branchAgent(agentId, {});
    await manager.branchAgent(agentId, { boundaryMessageId: "assistant-2" });

    expect((source as FakeBranchSession).recordedForks).toEqual([
      { beforeMessageId: null },
      { beforeMessageId: null },
    ]);
  });

  test("resolves a timeline cursor boundary to the next user message", async () => {
    const { manager, source, agentId } = await createBranchHarness();
    const timeline = manager.fetchTimeline(agentId, { limit: 0 });
    const firstReply = timeline.rows.find((row) => row.item.type === "assistant_message");

    await manager.branchAgent(agentId, {
      boundaryCursor: { epoch: timeline.epoch, seq: firstReply!.seq },
    });

    expect((source as FakeBranchSession).recordedForks).toEqual([{ beforeMessageId: "user-2" }]);
  });

  test("surfaces a failed provider fork instead of reporting it unsupported", async () => {
    class FailingForkSession extends FakeBranchSession {
      override async forkConversation(): Promise<AgentPersistenceHandle> {
        throw new Error("fork exploded");
      }
    }
    const { manager, client, agentId } = await createBranchHarness(new FailingForkSession());

    const branch = manager.branchAgent(agentId, {});

    await expect(branch).rejects.toThrow("fork exploded");
    await expect(branch).rejects.not.toBeInstanceOf(AgentBranchUnsupportedError);
    expect(client.resumedHandles).toEqual([]);
  });

  test("places the branch in the requested workspace", async () => {
    const { manager, agentId } = await createBranchHarness();

    const branched = await manager.branchAgent(agentId, {}, { workspaceId: "workspace-2" });

    expect(branched.workspaceId).toBe("workspace-2");
  });

  test("reports providers without a native fork as unsupported", async () => {
    const { manager, agentId } = await createBranchHarness(new FakeRewindSession());

    await expect(manager.branchAgent(agentId, {})).rejects.toBeInstanceOf(
      AgentBranchUnsupportedError,
    );
  });

  test("applies launch options and records the source", async () => {
    const { manager, client, agentId } = await createBranchHarness();

    const branched = await manager.branchAgent(
      agentId,
      {},
      {
        title: "Review #12",
        modeId: "plan",
        labels: { review: "12" },
        env: { REVIEW_ID: "12" },
        requireIdle: true,
      },
    );

    expect(client.resumedConfigs[0]).toMatchObject({
      model: "claude-opus-5-5",
      title: "Review #12",
      modeId: "plan",
    });
    expect(branched.labels).toEqual({ review: "12", "frogg.forked-from": agentId });
    // The fork gets its own identity in the environment, not the source's.
    expect(client.resumedLaunchContexts[0]?.env).toMatchObject({
      REVIEW_ID: "12",
      FROGG_AGENT_ID: branched.id,
    });
  });

  test("refuses to fork a busy source when idle is required", async () => {
    const { manager, client, agentId } = await createBranchHarness();
    const source = (
      manager as unknown as {
        agents: Map<string, { lifecycle: string; pendingPermissions: Map<string, unknown> }>;
      }
    ).agents.get(agentId)!;

    source.lifecycle = "running";
    await expect(manager.branchAgent(agentId, {}, { requireIdle: true })).rejects.toBeInstanceOf(
      AgentBranchBusyError,
    );
    source.lifecycle = "idle";
    source.pendingPermissions.set("p1", {});
    await expect(manager.branchAgent(agentId, {}, { requireIdle: true })).rejects.toThrow(
      "permission prompt",
    );
    expect(client.resumedHandles).toEqual([]);
  });
});
