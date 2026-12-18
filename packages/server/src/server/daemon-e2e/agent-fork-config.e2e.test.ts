import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { mkdirSync, mkdtempSync, realpathSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import path from "path";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

// agent.fork_context and agent.config.apply over the wire, judged in the parity run.

const CODEX_TEST_MODEL = "gpt-5.4-mini";

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60000);

async function agentWithOneTurn(): Promise<string> {
  const agent = await ctx.client.createAgent({
    provider: "codex",
    model: CODEX_TEST_MODEL,
    thinkingOptionId: "low",
    cwd: mkdtempSync(path.join(tmpdir(), "daemon-e2e-fork-")),
    title: "Fork Source",
  });
  await ctx.client.sendMessage(agent.id, "Say 'hello world' and nothing else");
  await ctx.client.waitForFinish(agent.id, 120000);
  return agent.id;
}

describe("agent fork context", () => {
  test("builds a chat history attachment", async () => {
    const agentId = await agentWithOneTurn();
    const fork = await ctx.client.buildAgentForkContext(agentId);
    expect(fork.error).toBeNull();
    expect(fork.itemCount).toBeGreaterThanOrEqual(2);
    expect(fork.attachment).toMatchObject({
      type: "text",
      contextKind: "chat_history",
      title: "Chat history",
    });
    const text = fork.attachment!.text;
    expect(text).toMatch(/^<chat-history-summary>\nChat history from a previous /);
    expect(text).toContain("Source agent: Fork Source");
    expect(text).toContain("[User] Say 'hello world' and nothing else");
    expect(text).toContain("[Assistant] ");

    await expect(
      ctx.client.buildAgentForkContext(agentId, { boundaryMessageId: "no-such-message" }),
    ).rejects.toThrow("Selected assistant message is no longer available.");
  });
});

describe("agent config apply", () => {
  test("applies a bundle and rejects an unknown agent", async () => {
    const agentId = await agentWithOneTurn();
    await expect(
      ctx.client.applyAgentConfig(agentId, { modelId: CODEX_TEST_MODEL }),
    ).resolves.toBeNull();
    const fetched = await ctx.client.fetchAgent({ agentId });
    expect(fetched?.agent.model).toBe(CODEX_TEST_MODEL);
    await expect(ctx.client.applyAgentConfig("no-such-agent", {})).rejects.toThrow();
  });
});

describe("agent timeline prompts, detach and provider definitions", () => {
  test("indexes user prompts", async () => {
    const agentId = await agentWithOneTurn();
    const index = await ctx.client.listAgentTimelinePrompts(agentId);
    expect(index.error).toBeNull();
    expect(index.epoch).not.toBe("");
    expect(index.prompts).toEqual([
      expect.objectContaining({ preview: "Say 'hello world' and nothing else" }),
    ]);
  });

  test("detaches a child from its parent", async () => {
    const parentId = await agentWithOneTurn();
    const child = await ctx.client.createAgent({
      provider: "codex",
      model: CODEX_TEST_MODEL,
      thinkingOptionId: "low",
      cwd: mkdtempSync(path.join(tmpdir(), "daemon-e2e-detach-")),
      title: "Child",
      labels: { "frogg.parent-agent-id": parentId, keep: "x" },
    });
    await ctx.client.detachAgent(child.id);
    const fetched = await ctx.client.fetchAgent(child.id);
    expect(fetched?.agent.labels).toEqual({ keep: "x" });
  });

  test("lists project agent definitions", async () => {
    const cwd = realpathSync(mkdtempSync(path.join(tmpdir(), "daemon-e2e-defs-")));
    mkdirSync(path.join(cwd, ".claude", "agents"), { recursive: true });
    writeFileSync(
      path.join(cwd, ".claude", "agents", "rev.md"),
      "---\nname: Reviewer\ndescription: Reviews code\n---\nbody",
    );
    const listed = await ctx.client.listProviderAgentDefinitions({ cwd });
    expect(listed).toMatchObject({
      cwd,
      error: null,
      definitions: [
        {
          provider: "claude",
          scope: "project",
          name: "Reviewer",
          description: "Reviews code",
          path: path.join(cwd, ".claude", "agents", "rev.md"),
        },
      ],
    });
  });
});
