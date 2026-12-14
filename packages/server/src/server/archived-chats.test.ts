import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import {
  createArchivedChatRecorder,
  findArchivedChats,
  readArchivedChat,
  toMinimalMessages,
} from "./archived-chats.js";

function row(seq: number, item: AgentTimelineRow["item"]): AgentTimelineRow {
  return {
    seq,
    timestamp: `2026-12-0${seq}T00:00:00.000Z`,
    item,
  } as AgentTimelineRow;
}

const rows: AgentTimelineRow[] = [
  row(1, {
    type: "user_message",
    text: "Fix the flaky login test",
  } as AgentTimelineRow["item"]),
  row(2, { type: "reasoning", text: "thinking" } as AgentTimelineRow["item"]),
  row(3, {
    type: "assistant_message",
    text: "The race is in ",
  } as AgentTimelineRow["item"]),
  row(4, {
    type: "assistant_message",
    text: "the session cookie.",
  } as AgentTimelineRow["item"]),
];

describe("archived chats", () => {
  let home: string;
  const archived = new Set<string>();
  const deps = () => ({
    froggHome: home,
    isArchived: async (id: string) => archived.has(id),
  });

  beforeEach(async () => {
    home = await mkdtemp(join(tmpdir(), "archived-chats-"));
    archived.clear();
  });
  afterEach(async () => {
    await rm(home, { recursive: true, force: true });
  });

  it("keeps user and assistant text only, joining streamed chunks", () => {
    expect(toMinimalMessages(rows).map((m) => [m.role, m.text])).toEqual([
      ["user", "Fix the flaky login test"],
      ["assistant", "The race is in the session cookie."],
    ]);
  });

  async function record(agentId: string, timeline: AgentTimelineRow[]) {
    await createArchivedChatRecorder({
      froggHome: home,
      getRecord: async (id) => ({
        id,
        provider: "claude",
        createdAt: "2026-12-01T00:00:00.000Z",
        title: `Chat ${id}`,
        workspaceId: "w1",
        archivedAt: "2026-12-10T00:00:00.000Z",
      }),
      readRows: async () => timeline,
      getWorkspace: async () => ({
        title: null,
        displayName: "login-fix",
        branch: "fix/login",
      }),
    })(agentId);
    archived.add(agentId);
  }

  it("lists, searches and reads archived chats", async () => {
    await record("a1", rows);
    const all = await findArchivedChats(deps(), "", 10);
    expect(all).toHaveLength(1);
    expect(all[0]).toMatchObject({
      workspaceTitle: "login-fix",
      branch: "fix/login",
    });
    expect(await findArchivedChats(deps(), "session COOKIE", 10)).toHaveLength(1);
    expect(await findArchivedChats(deps(), "cookie nowhere", 10)).toHaveLength(0);
    const read = await readArchivedChat(deps(), "w1", "a1");
    expect(read?.messages).toHaveLength(2);
  });

  it("hides chats whose session is no longer archived", async () => {
    await record("a1", rows);
    archived.delete("a1");
    expect(await findArchivedChats(deps(), "", 10)).toHaveLength(0);
    expect(await readArchivedChat(deps(), "w1", "a1")).toBeNull();
  });

  it("re-archiving with no loaded history keeps the earlier transcript", async () => {
    await record("a1", rows);
    await record("a1", []);
    expect((await readArchivedChat(deps(), "w1", "a1"))?.messages).toHaveLength(2);
  });
});
