import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { createTestLogger } from "../../../../test-utils/test-logger.js";
import type { AgentStreamEvent, AgentTimelineItem } from "../../agent-sdk-types.js";
import { configurePromptImageStore } from "../../prompt-image-store.js";
import { ClaudeAgentClient } from "./agent.js";
import { claudeProjectDirSync } from "./project-dir.js";
import { seedClaudeModelCatalog } from "./test-utils.js";

const PNG_BASE64 = Buffer.from("not really a png, but bytes").toString("base64");

function line(entry: Record<string, unknown>): string {
  return JSON.stringify({ sessionId: "replay-session", ...entry });
}

function notification(ids: { taskId: string; toolUseId?: string }, summary: string): string {
  return [
    "<task-notification>",
    `<task-id>${ids.taskId}</task-id>`,
    ...(ids.toolUseId ? [`<tool-use-id>${ids.toolUseId}</tool-use-id>`] : []),
    "<status>completed</status>",
    `<summary>${summary}</summary>`,
    "</task-notification>",
  ].join("\n");
}

describe("Claude history replay: prompt images and background shell notifications", () => {
  const logger = createTestLogger();
  const queryFactory = vi.fn(() => {
    throw new Error("replay must not start a query");
  });
  let tempRoot: string;
  let cwd: string;
  let configDir: string;
  let froggHome: string;

  beforeEach(() => {
    seedClaudeModelCatalog();
    tempRoot = mkdtempSync(path.join(os.tmpdir(), "claude-history-images-"));
    cwd = path.join(tempRoot, "repo");
    configDir = path.join(tempRoot, "claude-config");
    froggHome = path.join(tempRoot, "frogg-home");
    mkdirSync(cwd, { recursive: true });
    vi.stubEnv("CLAUDE_CONFIG_DIR", configDir);
    configurePromptImageStore(froggHome);
  });

  afterEach(() => {
    configurePromptImageStore(null);
    vi.unstubAllEnvs();
    rmSync(tempRoot, { recursive: true, force: true });
  });

  async function replay(lines: string[]): Promise<AgentTimelineItem[]> {
    const historyDir = claudeProjectDirSync(cwd, { configDir });
    mkdirSync(historyDir, { recursive: true });
    writeFileSync(path.join(historyDir, "replay-session.jsonl"), lines.join("\n"));
    const client = new ClaudeAgentClient({ logger, queryFactory });
    const session = await client.resumeSession(
      { provider: "claude", sessionId: "replay-session" },
      { cwd },
    );
    const events: AgentStreamEvent[] = [];
    for await (const event of session.streamHistory()) events.push(event);
    await session.close();
    return events.flatMap((event) => (event.type === "timeline" ? [event.item] : []));
  }

  test("a replayed prompt keeps its images as stored references", async () => {
    const items = await replay([
      line({
        type: "user",
        uuid: "user-1",
        message: {
          role: "user",
          content: [
            { type: "text", text: "what is in this picture?" },
            {
              type: "image",
              source: { type: "base64", media_type: "image/png", data: PNG_BASE64 },
            },
          ],
        },
      }),
      line({
        type: "user",
        uuid: "user-2",
        message: {
          role: "user",
          content: [
            {
              type: "image",
              source: { type: "base64", media_type: "image/png", data: PNG_BASE64 },
            },
          ],
        },
      }),
    ]);

    const prompts = items.filter((item) => item.type === "user_message");
    expect(prompts).toHaveLength(2);
    const [withText, imageOnly] = prompts;
    expect(withText).toMatchObject({ text: "what is in this picture?", messageId: "user-1" });
    expect(imageOnly).toMatchObject({ text: "", messageId: "user-2" });
    for (const prompt of prompts) {
      if (prompt.type !== "user_message") throw new Error("unreachable");
      expect(prompt.images).toHaveLength(1);
      const image = prompt.images![0]!;
      expect(image.mimeType).toBe("image/png");
      expect(image.path.startsWith(path.join(froggHome, "prompt-images"))).toBe(true);
      expect(readFileSync(image.path).toString("base64")).toBe(PNG_BASE64);
    }
    // Same bytes, one stored file: the two prompts reference it, never a second copy.
    expect(withText).toMatchObject({ images: (imageOnly as { images: unknown }).images });
    // References only: no base64 travels in the timeline item.
    expect(JSON.stringify(prompts)).not.toContain(PNG_BASE64);
  });

  test("background Bash completions do not add a task notification row; others still do", async () => {
    const items = await replay([
      line({
        type: "assistant",
        uuid: "a-1",
        message: {
          role: "assistant",
          content: [
            {
              type: "tool_use",
              id: "toolu_bg",
              name: "Bash",
              input: { command: "npm test", run_in_background: true },
            },
            { type: "tool_use", id: "toolu_fg", name: "Bash", input: { command: "ls" } },
          ],
        },
      }),
      line({
        type: "user",
        uuid: "u-1",
        message: {
          role: "user",
          content: [
            {
              type: "tool_result",
              tool_use_id: "toolu_bg",
              content: "Command running in background with ID: bxyz123",
            },
            { type: "tool_result", tool_use_id: "toolu_fg", content: "a.txt" },
          ],
        },
      }),
      // Named by tool-use id.
      line({
        type: "user",
        uuid: "u-2",
        message: {
          role: "user",
          content: notification({ taskId: "bxyz123", toolUseId: "toolu_bg" }, "Bg done"),
        },
      }),
      // Named only by the task id the Bash result announced.
      line({
        type: "user",
        uuid: "u-3",
        message: { role: "user", content: notification({ taskId: "bxyz123" }, "Bg done again") },
      }),
      // Some other task: still shown.
      line({
        type: "user",
        uuid: "u-4",
        message: { role: "user", content: notification({ taskId: "other" }, "Other task done") },
      }),
    ]);

    const notifications = items.filter(
      (item) => item.type === "tool_call" && item.name === "task_notification",
    );
    expect(notifications).toHaveLength(1);
    expect(notifications[0]).toMatchObject({ detail: { label: "Other task done" } });
    const shellCallIds = new Set(
      items.flatMap((item) =>
        item.type === "tool_call" && item.name !== "task_notification" ? [item.callId] : [],
      ),
    );
    expect(shellCallIds).toEqual(new Set(["toolu_bg", "toolu_fg"]));
  });
});

describe("prompt image store without configuration", () => {
  test("stores nothing", async () => {
    const { persistPromptImages } = await import("../../prompt-image-store.js");
    expect(persistPromptImages([{ data: PNG_BASE64, mimeType: "image/png" }])).toEqual([]);
    expect(existsSync("prompt-images")).toBe(false);
  });
});
