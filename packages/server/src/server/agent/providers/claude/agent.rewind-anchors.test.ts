import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

import { createTestLogger } from "../../../../test-utils/test-logger.js";
import { ClaudeAgentClient } from "./agent.js";
import { claudeProjectDirSync } from "./project-dir.js";
import { realClaudeRewindSdk } from "./rewind.js";
import type { AgentSession } from "../../agent-sdk-types.js";

vi.mock("./rewind.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./rewind.js")>();
  return {
    ...actual,
    realClaudeRewindSdk: {
      forkSession: vi.fn(async () => ({ sessionId: "forked-session" })),
    },
  };
});

const forkSessionMock = vi.mocked(realClaudeRewindSdk.forkSession);

const SESSION_ID = "rewind-anchors-session";

const AUTH_ERROR_TEXT = "Failed to authenticate: OAuth session expired and could not be refreshed";

/**
 * Transcript shaped like a real incident: a completed turn, a manual /compact
 * (summary + command + stdout entries, none of which get an assistant reply), two prompts
 * that only got persisted auth-error replies, and a prompt sent after re-authenticating.
 */
function incidentTranscriptLines(cwd: string): string[] {
  const user = (uuid: string, content: unknown, extra: Record<string, unknown> = {}) =>
    JSON.stringify({
      type: "user",
      uuid,
      sessionId: SESSION_ID,
      cwd,
      isSidechain: false,
      message: { role: "user", content },
      ...extra,
    });
  const assistant = (uuid: string, text: string, extra: Record<string, unknown> = {}) =>
    JSON.stringify({
      type: "assistant",
      uuid,
      sessionId: SESSION_ID,
      cwd,
      isSidechain: false,
      message: { role: "assistant", content: [{ type: "text", text }] },
      ...extra,
    });

  return [
    user("uuid-u1", "First prompt"),
    assistant("uuid-a1", "First reply"),
    // Compaction artifacts, in the order the CLI wrote them in the incident transcript.
    user("uuid-summary", "This session is being continued from a previous conversation.", {
      isCompactSummary: true,
      isVisibleInTranscriptOnly: true,
    }),
    user(
      "uuid-compact-cmd",
      "<command-message>compact</command-message>\n<command-name>/compact</command-name>",
    ),
    user("uuid-compact-stdout", "<local-command-stdout>Compacted </local-command-stdout>"),
    // A sidechain entry must never serve as an anchor or a cut point.
    assistant("uuid-sidechain", "Subagent output", { isSidechain: true }),
    // Two prompts answered only by persisted auth-error replies.
    user("uuid-dead1", "Okay, new day. Kick things off."),
    assistant("uuid-err1", AUTH_ERROR_TEXT, {
      isApiErrorMessage: true,
      error: "authentication_failed",
    }),
    user("uuid-dead2", "Get #73 and #74 started."),
    assistant("uuid-err2", AUTH_ERROR_TEXT, {
      isApiErrorMessage: true,
      error: "authentication_failed",
    }),
    user("uuid-reauth", "Okay, as above, please get things started."),
  ];
}

describe("Claude rewind anchors across dead turns and compaction artifacts", () => {
  let tempRoot: string;
  let cwd: string;
  let configDir: string;
  let session: AgentSession;

  const queryFactory = vi.fn(() => {
    throw new Error("rewind anchor tests must not start a query");
  });

  beforeEach(async () => {
    forkSessionMock.mockClear();
    tempRoot = mkdtempSync(path.join(os.tmpdir(), "claude-rewind-anchors-"));
    cwd = path.join(tempRoot, "repo");
    configDir = path.join(tempRoot, "claude-config");
    mkdirSync(cwd, { recursive: true });

    const historyDir = claudeProjectDirSync(cwd, { configDir });
    mkdirSync(historyDir, { recursive: true });
    writeFileSync(
      path.join(historyDir, `${SESSION_ID}.jsonl`),
      incidentTranscriptLines(cwd).join("\n"),
      "utf8",
    );

    const client = new ClaudeAgentClient({
      logger: createTestLogger(),
      queryFactory,
      resolveBinary: async () => "/test/claude/bin",
    });
    session = await client.resumeSession(
      {
        provider: "claude",
        sessionId: SESSION_ID,
        nativeHandle: SESSION_ID,
        metadata: { provider: "claude", cwd },
      },
      { cwd },
      { env: { CLAUDE_CONFIG_DIR: configDir } },
    );
  });

  afterEach(async () => {
    await session.close();
    rmSync(tempRoot, { recursive: true, force: true });
  });

  async function expectForkCut(targetMessageId: string, expectedUpToMessageId: string) {
    await session.revertConversation?.({ messageId: targetMessageId });
    expect(forkSessionMock).toHaveBeenCalledTimes(1);
    expect(forkSessionMock).toHaveBeenCalledWith(SESSION_ID, {
      upToMessageId: expectedUpToMessageId,
    });
  }

  test("rewinding to the first dead prompt cuts after the compaction artifacts", async () => {
    // The incident failure: the dead prompt's predecessors are compaction entries with no
    // assistant reply, which used to throw "cannot preserve turn N".
    await expectForkCut("uuid-dead1", "uuid-compact-stdout");
  });

  test("rewinding to the second dead prompt preserves the first failed exchange", async () => {
    await expectForkCut("uuid-dead2", "uuid-err1");
  });

  test("rewinding to a prompt after the dead run preserves the failed prompts", async () => {
    await expectForkCut("uuid-reauth", "uuid-err2");
  });

  test("rewinding to a slash-command prompt cuts at the entry before it", async () => {
    await expectForkCut("uuid-compact-cmd", "uuid-summary");
  });

  test("compaction artifacts and sidechain entries are not rewind targets", async () => {
    for (const messageId of ["uuid-summary", "uuid-compact-stdout", "uuid-sidechain"]) {
      await expect(session.revertConversation?.({ messageId })).rejects.toThrow(
        "is not in the tracked conversation",
      );
    }
    expect(forkSessionMock).not.toHaveBeenCalled();
  });

  test("rehydrated auth-error replies are marked as failures", async () => {
    const items: unknown[] = [];
    for await (const event of session.streamHistory?.() ?? []) {
      if (event.type === "timeline") items.push(event.item);
    }
    const failed = items.filter(
      (item): item is { type: "assistant_message"; text: string; failure?: unknown } =>
        typeof item === "object" &&
        item !== null &&
        (item as { type?: unknown }).type === "assistant_message" &&
        (item as { failure?: unknown }).failure !== undefined,
    );
    expect(failed).toHaveLength(2);
    for (const item of failed) {
      expect(item.text).toBe(AUTH_ERROR_TEXT);
      expect(item.failure).toEqual({ kind: "auth", code: "authentication_failed" });
    }
  });

  test("rewinding to the first prompt starts a fresh session without forking", async () => {
    await session.revertConversation?.({ messageId: "uuid-u1" });
    expect(forkSessionMock).not.toHaveBeenCalled();
    // A fresh session clears the tracked conversation, so the old target is gone.
    await expect(session.revertConversation?.({ messageId: "uuid-u1" })).rejects.toThrow(
      "is not in the tracked conversation",
    );
  });
});
