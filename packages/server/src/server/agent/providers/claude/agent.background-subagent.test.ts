import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test, vi } from "vitest";

import { createTestLogger } from "../../../../test-utils/test-logger.js";
import type { AgentStreamEvent } from "../../agent-sdk-types.js";
import type { AgentTimelineRow } from "../../agent-manager.js";
import { projectTimelineRows } from "../../timeline-projection.js";
import { ClaudeAgentClient } from "./agent.js";
import { streamSession } from "../test-utils/session-stream-adapter.js";

/**
 * A backgrounded Task subagent emits NO frames carrying parent_tool_use_id — verified against
 * Claude Code 2.1.220. Everything keyed off that field therefore sees nothing for one: no
 * descriptor, no timeline, and a Task card in the parent transcript with no type or task on it.
 *
 * The task protocol still announces the subagent, so these assert that a background child is
 * visible on both surfaces from its declaration alone.
 */

const queryFactory = vi.fn();
const testTempDirs: string[] = [];

function writeWorkflowOutput(): string {
  const directory = mkdtempSync(path.join(tmpdir(), "frogg-workflow-output-"));
  testTempDirs.push(directory);
  const outputPath = path.join(directory, "workflow.output");
  writeFileSync(
    outputPath,
    JSON.stringify({
      result: {
        report: "What Frogg is\nA local-first coding-agent environment.",
      },
      script: "SECRET WORKFLOW SOURCE",
      workflowProgress: [{ promptPreview: "SECRET CHILD PROMPT" }],
    }),
    "utf8",
  );
  return outputPath;
}

function buildQueryMock(events: unknown[]) {
  let index = 0;
  return {
    next: vi.fn(async () => {
      if (index >= events.length) return { done: true, value: undefined };
      const value = events[index];
      index += 1;
      return { done: false, value };
    }),
    interrupt: vi.fn(async () => undefined),
    return: vi.fn(async () => undefined),
    close: vi.fn(() => undefined),
    setPermissionMode: vi.fn(async () => undefined),
    setModel: vi.fn(async () => undefined),
    supportedModels: vi.fn(async () => []),
    supportedCommands: vi.fn(async () => []),
    rewindFiles: vi.fn(async () => ({ canRewind: true })),
    [Symbol.asyncIterator]() {
      return this;
    },
  };
}

// No frame carries parent_tool_use_id: that is the defining shape of a background subagent.
const BACKGROUND_SUBAGENT_STREAM = [
  {
    type: "system",
    subtype: "init",
    session_id: "bg-session",
    permissionMode: "default",
  },
  {
    type: "system",
    subtype: "task_started",
    task_id: "aa482d02957fe96c8",
    tool_use_id: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
    task_type: "local_agent",
    subagent_type: "general-purpose",
    description: "Reply with banana",
    prompt: "Reply with just the word: banana",
  },
  {
    type: "system",
    subtype: "task_updated",
    task_id: "aa482d02957fe96c8",
    patch: { status: "completed" },
  },
  {
    type: "result",
    subtype: "success",
    usage: { input_tokens: 1, cache_read_input_tokens: 0, output_tokens: 1 },
    total_cost_usd: 0,
  },
];

async function collectUntilTerminal(
  stream: AsyncGenerator<AgentStreamEvent>,
): Promise<AgentStreamEvent[]> {
  const events: AgentStreamEvent[] = [];
  for await (const event of stream) {
    events.push(event);
    if (
      event.type === "turn_completed" ||
      event.type === "turn_failed" ||
      event.type === "turn_canceled"
    ) {
      break;
    }
  }
  return events;
}

describe("background Claude subagents", () => {
  afterEach(() => {
    queryFactory.mockReset();
    for (const directory of testTempDirs.splice(0)) {
      rmSync(directory, { recursive: true, force: true });
    }
  });

  async function runStream(): Promise<AgentStreamEvent[]> {
    queryFactory.mockImplementation(() => buildQueryMock(BACKGROUND_SUBAGENT_STREAM));
    const session = await new ClaudeAgentClient({
      logger: createTestLogger(),
      queryFactory,
      resolveBinary: async () => "/test/claude/bin",
    }).createSession({ provider: "claude", cwd: process.cwd() });
    const events = await collectUntilTerminal(streamSession(session, "delegate work"));
    await session.close();
    return events;
  }

  test("appears in the subagents track despite emitting no sidechain frames", async () => {
    const upserts = (await runStream())
      .filter((event) => event.type === "provider_subagent")
      .map((event) => event.event)
      .filter((event) => event.type === "upsert");

    expect(upserts[0]).toMatchObject({
      id: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
      toolCallId: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
      title: "general-purpose",
      description: "Reply with banana",
    });
    expect(upserts.at(-1)).toMatchObject({ status: "completed" });
  });

  test("opens the child timeline with the prompt it was given", async () => {
    const firstTimelineItem = (await runStream())
      .filter((event) => event.type === "provider_subagent")
      .map((event) => event.event)
      .find((event) => event.type === "timeline");

    expect(firstTimelineItem).toMatchObject({
      id: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
      item: { type: "user_message", text: "Reply with just the word: banana" },
    });
  });

  test("exposes a workflow through the same provider-subagent stream as its child frames", async () => {
    const workflowOutputPath = writeWorkflowOutput();
    queryFactory.mockImplementation(() =>
      buildQueryMock([
        {
          type: "system",
          subtype: "init",
          session_id: "bg-session",
          permissionMode: "default",
        },
        {
          type: "assistant",
          message: {
            model: "claude-opus-5",
            content: [
              {
                type: "tool_use",
                id: "toolu_workflow",
                name: "Workflow",
                input: { workflow: "spec" },
              },
            ],
          },
        },
        {
          type: "system",
          subtype: "task_started",
          task_id: "wf-1",
          tool_use_id: "toolu_workflow",
          task_type: "local_workflow",
          workflow_name: "spec",
          description: "Run the spec workflow",
        },
        {
          type: "user",
          message: {
            role: "user",
            content: [
              {
                type: "tool_result",
                tool_use_id: "toolu_workflow",
                content:
                  "Workflow launched in background.\nTask ID: wf-1\nRun ID: wf-run-1\n\nYou will be notified when it completes.",
              },
            ],
          },
        },
        {
          type: "assistant",
          parent_tool_use_id: "toolu_workflow",
          message: {
            model: "claude-opus-5",
            content: [{ type: "text", text: "working" }],
          },
        },
        {
          type: "system",
          subtype: "task_updated",
          task_id: "wf-1",
          patch: { status: "completed" },
        },
        {
          type: "system",
          subtype: "task_notification",
          task_id: "wf-1",
          tool_use_id: "toolu_workflow",
          status: "completed",
          summary: "Workflow completed",
          output_file: workflowOutputPath,
        },
        { type: "result", subtype: "success", usage: {}, total_cost_usd: 0 },
      ]),
    );
    const session = await new ClaudeAgentClient({
      logger: createTestLogger(),
      queryFactory,
      resolveBinary: async () => "/test/claude/bin",
    }).createSession({ provider: "claude", cwd: process.cwd() });
    const events = await collectUntilTerminal(streamSession(session, "run the workflow"));
    await session.close();

    const providerEvents = events.filter((event) => event.type === "provider_subagent");
    expect(providerEvents[0]).toMatchObject({
      event: {
        type: "upsert",
        id: "toolu_workflow",
        title: "Workflow",
        description: "Run the spec workflow",
        status: "running",
      },
    });
    expect(providerEvents).toContainEqual(
      expect.objectContaining({
        event: expect.objectContaining({
          type: "timeline",
          id: "toolu_workflow",
          item: expect.objectContaining({
            type: "assistant_message",
            text: "working",
          }),
        }),
      }),
    );
    expect(providerEvents).toContainEqual(
      expect.objectContaining({
        event: {
          type: "timeline",
          id: "toolu_workflow",
          item: {
            type: "assistant_message",
            text: "What Frogg is\nA local-first coding-agent environment.",
          },
        },
      }),
    );
    expect(JSON.stringify(providerEvents)).not.toContain("SECRET WORKFLOW SOURCE");
    expect(JSON.stringify(providerEvents)).not.toContain("SECRET CHILD PROMPT");
    expect(providerEvents).toContainEqual(
      expect.objectContaining({
        event: expect.objectContaining({
          type: "upsert",
          id: "toolu_workflow",
          status: "completed",
        }),
      }),
    );

    const parentCardUpdates = events
      .filter((event) => event.type === "timeline")
      .map((event) => event.item)
      .filter((item) => item.type === "tool_call" && item.callId === "toolu_workflow");
    const rows: AgentTimelineRow[] = parentCardUpdates.map((item, index) => ({
      seq: index + 1,
      timestamp: `2026-08-06T11:06:0${index}.000Z`,
      item,
    }));
    const projectedWorkflowCards = projectTimelineRows({
      rows,
      mode: "projected",
    }).filter((entry) => entry.item.type === "tool_call" && entry.item.callId === "toolu_workflow");
    expect(projectedWorkflowCards).toHaveLength(1);
    expect(projectedWorkflowCards[0]?.item).toMatchObject({
      type: "tool_call",
      name: "Workflow",
      callId: "toolu_workflow",
    });
    expect(projectedWorkflowCards[0]?.item).not.toMatchObject({
      detail: { type: "sub_agent" },
    });
    expect(
      events
        .filter((event) => event.type === "timeline")
        .map((event) => event.item)
        .find((item) => item.type === "tool_call" && item.name === "task_notification"),
    ).toBeUndefined();
  });

  test("stays running while a background job it started is still going", async () => {
    // Claude Code 2.1.311 wire order: the subagent backgrounds `sleep`, ends its turn and is
    // reported completed while the sleep still runs.
    queryFactory.mockImplementation(() =>
      buildQueryMock([
        BACKGROUND_SUBAGENT_STREAM[0],
        { ...BACKGROUND_SUBAGENT_STREAM[1], is_backgrounded: true },
        {
          type: "system",
          subtype: "task_started",
          task_id: "bq1hx1pr8",
          owned_by_subagent: true,
          tool_use_id: "toolu_018HGssrmK43j5goS5DnXp8o",
          description: "Sleep for 120 seconds",
          is_backgrounded: true,
          parent_task_id: "aa482d02957fe96c8",
          task_type: "local_bash",
        },
        BACKGROUND_SUBAGENT_STREAM[2],
        {
          type: "system",
          subtype: "task_notification",
          task_id: "aa482d02957fe96c8",
          tool_use_id: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
          status: "completed",
          summary: "Waiting for the background sleep to finish.",
        },
        BACKGROUND_SUBAGENT_STREAM[3],
      ]),
    );
    const session = await new ClaudeAgentClient({
      logger: createTestLogger(),
      queryFactory,
      resolveBinary: async () => "/test/claude/bin",
    }).createSession({ provider: "claude", cwd: process.cwd() });
    const events = await collectUntilTerminal(streamSession(session, "delegate work"));
    await session.close();

    const upserts = events
      .filter((event) => event.type === "provider_subagent")
      .map((event) => event.event)
      .filter((event) => event.type === "upsert");
    expect(upserts.map((event) => event.id)).toEqual(
      upserts.map(() => "toolu_01TVF5JXom1yoZVoiaEWAoUV"),
    );
    expect(upserts.at(-1)).toMatchObject({ status: "running" });
  });

  test("completes a child tool call whose result lands after the parent's turn ends", async () => {
    // Wire order from a real session: the parent's turn ends while the backgrounded child's Bash
    // call is in flight. The tool_result carries no tool name, so the child's state must survive
    // the parent's `result` for the call to complete.
    const childTool = "toolu_child_bash";
    const sidechain = (message: unknown) => ({
      parent_tool_use_id: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
      ...(message as object),
    });
    queryFactory.mockImplementation(() =>
      buildQueryMock([
        BACKGROUND_SUBAGENT_STREAM[0],
        { ...BACKGROUND_SUBAGENT_STREAM[1], is_backgrounded: true },
        sidechain({
          type: "assistant",
          message: {
            id: "msg_child_1",
            model: "claude-opus-5",
            content: [
              { type: "tool_use", id: childTool, name: "Bash", input: { command: "curl gitlab" } },
            ],
          },
        }),
        BACKGROUND_SUBAGENT_STREAM[3],
        sidechain({
          type: "user",
          message: {
            role: "user",
            content: [{ type: "tool_result", tool_use_id: childTool, content: "issue 84" }],
          },
        }),
        sidechain({
          type: "assistant",
          message: {
            id: "msg_child_2",
            model: "claude-opus-5",
            content: [{ type: "text", text: "A duplicate already exists." }],
          },
        }),
      ]),
    );
    const session = await new ClaudeAgentClient({
      logger: createTestLogger(),
      queryFactory,
      resolveBinary: async () => "/test/claude/bin",
    }).createSession({ provider: "claude", cwd: process.cwd() });
    const events: AgentStreamEvent[] = [];
    const unsubscribe = session.subscribe((event) => events.push(event));
    await collectUntilTerminal(streamSession(session, "delegate work"));
    await vi.waitFor(() => {
      expect(JSON.stringify(events)).toContain("A duplicate already exists.");
    });
    unsubscribe();
    await session.close();

    const childToolCalls = events
      .filter((event) => event.type === "provider_subagent")
      .map((event) => event.event)
      .filter((event) => event.type === "timeline")
      .map((event) => event.item)
      .filter((item) => item.type === "tool_call" && item.callId === childTool);
    expect(childToolCalls.at(-1)).toMatchObject({ name: "Bash", status: "completed" });
  });

  test("labels the parent's Task card with the type and task", async () => {
    // Without this the card renders as a bare "Task": the tracker that normally supplies the
    // sub_agent detail never runs, because no frame carries parent_tool_use_id.
    const card = (await runStream())
      .filter((event) => event.type === "timeline")
      .map((event) => event.item)
      .find((item) => item.type === "tool_call" && item.detail?.type === "sub_agent");

    expect(card).toMatchObject({
      type: "tool_call",
      callId: "toolu_01TVF5JXom1yoZVoiaEWAoUV",
      detail: {
        type: "sub_agent",
        subAgentType: "general-purpose",
        description: "Reply with banana",
      },
    });
  });
});
