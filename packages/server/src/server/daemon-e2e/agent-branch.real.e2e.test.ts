import pino from "pino";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import type { AgentTimelineItem } from "../agent/agent-sdk-types.js";
import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import {
  canRunRealProvider,
  createRealProviderClients,
  getRealProviderConfig,
  type RealProvider,
} from "./real-provider-test-config.js";
import {
  closeRewindSession,
  fetchTimelineItems,
  tmpRewindCwd,
} from "./test-utils/rewind-helpers.js";

const TURN_TIMEOUT_MS = 180_000;
const PROVIDERS: RealProvider[] = ["claude", "opencode", "codex"];

function texts(items: AgentTimelineItem[], role: "user_message" | "assistant_message"): string[] {
  return items.filter((item) => item.type === role).map((item) => item.text);
}

async function sendTurn(client: DaemonClient, agentId: string, prompt: string): Promise<void> {
  await client.sendMessage(agentId, prompt);
  const finish = await client.waitForFinish(agentId, TURN_TIMEOUT_MS);
  expect(finish.status).toBe("idle");
  expect(finish.final?.lastError).toBeUndefined();
}

describe.each(PROVIDERS)("daemon E2E (real %s) - branch", (provider) => {
  let harness: { client: DaemonClient; daemon: TestFroggDaemon } | null = null;

  beforeAll(async () => {
    if (!(await canRunRealProvider(provider))) {
      return;
    }
    const logger = pino({ level: "silent" });
    const daemon = await createTestFroggDaemon({
      agentClients: createRealProviderClients([provider], logger),
      logger,
    });
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      appVersion: "0.1.70",
    });
    await client.connect();
    await client.fetchAgents({ subscribe: { subscriptionId: `${provider}-branch-real` } });
    harness = { client, daemon };
  }, 60_000);

  afterAll(async () => {
    await harness?.client.close().catch(() => undefined);
    await harness?.daemon.close().catch(() => undefined);
  });

  test("branches after the first reply into an agent that keeps only that history", async (context) => {
    if (!harness) {
      context.skip();
      return;
    }
    const { client } = harness;
    const cwd = tmpRewindCwd(`daemon-real-${provider}-branch-`, { realpath: true });
    const prefix = `FROGG_BR_${provider.toUpperCase()}`;
    try {
      const opened = await client.openProject(cwd);
      if (!opened.workspace) throw new Error(opened.error ?? `Failed to open ${cwd}`);
      const source = await client.createAgent({
        cwd,
        workspaceId: opened.workspace.id,
        title: `${provider}-branch`,
        ...getRealProviderConfig(provider),
      });
      await sendTurn(
        client,
        source.id,
        `${prefix}_T1. Remember the codeword PELICAN. Reply exactly: ${prefix}_T1_DONE`,
      );
      await sendTurn(client, source.id, `${prefix}_T2. Reply exactly: ${prefix}_T2_DONE`);

      const sourceTimeline = await fetchTimelineItems(client, source.id);
      // Canonical timelines stream a reply as chunks sharing one message id.
      const firstReply = sourceTimeline.find((item) => item.type === "assistant_message");
      const boundaryMessageId =
        firstReply?.type === "assistant_message" ? firstReply.messageId : undefined;
      expect(boundaryMessageId).toBeTruthy();

      const branchedId = await client.branchAgent(source.id, { boundaryMessageId });
      expect(branchedId).toBeTruthy();
      if (!branchedId) return;
      expect(branchedId).not.toBe(source.id);
      const branched = await client.fetchAgent({ agentId: branchedId });
      expect(branched?.agent.workspaceId).toBe(opened.workspace.id);
      // Each harness names its own forks; the branch follows it.
      const forkTitles: Record<RealProvider, string> = {
        claude: `${provider}-branch (fork)`,
        opencode: `${provider}-branch (fork #1)`,
        codex: `${provider}-branch`,
        pi: `${provider}-branch`,
        omp: `${provider}-branch`,
      };
      expect(branched?.agent.title).toBe(forkTitles[provider]);

      const branchTimeline = await fetchTimelineItems(client, branchedId);
      expect(texts(branchTimeline, "user_message")).toHaveLength(1);
      expect(texts(branchTimeline, "user_message")[0]).toContain(`${prefix}_T1`);
      expect(texts(branchTimeline, "assistant_message").join("\n")).toContain(`${prefix}_T1_DONE`);
      expect(texts(branchTimeline, "assistant_message").join("\n")).not.toContain(
        `${prefix}_T2_DONE`,
      );

      const sourceAfter = await fetchTimelineItems(client, source.id);
      expect(texts(sourceAfter, "user_message")).toHaveLength(2);

      // Without a boundary the branch copies the whole conversation.
      const fullCopyId = await client.branchAgent(source.id);
      expect(fullCopyId).toBeTruthy();
      if (!fullCopyId) return;
      expect(texts(await fetchTimelineItems(client, fullCopyId), "user_message")).toHaveLength(2);

      await sendTurn(
        client,
        branchedId,
        `${prefix}_T3. What codeword did I ask you to remember? Reply with just the codeword.`,
      );
      const continued = await fetchTimelineItems(client, branchedId);
      expect(texts(continued, "assistant_message").join("\n").toUpperCase()).toContain("PELICAN");
      expect(texts(continued, "user_message")).toHaveLength(2);
    } finally {
      closeRewindSession({ agentId: "", cwd });
    }
  }, 600_000);
});
