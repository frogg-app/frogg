import { describe, expect, it } from "vitest";
import type { ChatHistoryContextAttachment } from "@/attachments/types";
import type { StreamItem } from "@/types/stream";
import {
  buildForkSource,
  findChatHistoryAttachment,
  resolveForkSourceRequest,
  trimStreamItemsToForkBoundary,
} from "./fork-preview";

const timestamp = new Date("2026-10-01T00:00:00.000Z");

function user(id: string, seq?: number): StreamItem {
  return {
    kind: "user_message",
    id,
    messageId: id,
    text: id,
    timestamp,
    ...(seq !== undefined ? { timelineCursor: { epoch: "e1", seq } } : {}),
  };
}

function assistant(id: string, seq?: number): StreamItem {
  return {
    kind: "assistant_message",
    id,
    messageId: id,
    text: id,
    timestamp,
    ...(seq !== undefined ? { timelineCursor: { epoch: "e1", seq } } : {}),
  } as StreamItem;
}

const items = [user("u1", 1), assistant("a1", 2), user("u2", 3), assistant("a2", 4)];
const ids = (list: StreamItem[] | null) => list?.map((item) => item.id) ?? null;

function forkAttachment(
  source: Partial<ChatHistoryContextAttachment["source"]> = {},
): ChatHistoryContextAttachment {
  return {
    kind: "chat_history",
    id: "chat_history:draft-1",
    attachment: {
      type: "text",
      mimeType: "text/plain",
      contextKind: "chat_history",
      text: "x",
    },
    source: { serverId: "local", agentId: "agent-1", ...source },
  };
}

describe("trimStreamItemsToForkBoundary", () => {
  it("keeps the whole loaded timeline for a fork without a boundary", () => {
    expect(ids(trimStreamItemsToForkBoundary(items, {}))).toEqual(["u1", "a1", "u2", "a2"]);
  });

  it("cuts after the boundary cursor", () => {
    expect(
      ids(
        trimStreamItemsToForkBoundary(items, {
          boundaryCursor: { epoch: "e1", seq: 2 },
        }),
      ),
    ).toEqual(["u1", "a1"]);
  });

  it("falls back to the boundary message id when the cursor epoch is foreign", () => {
    expect(
      ids(
        trimStreamItemsToForkBoundary(items, {
          boundaryCursor: { epoch: "other", seq: 2 },
          boundaryMessageId: "u2",
        }),
      ),
    ).toEqual(["u1", "a1", "u2"]);
  });

  it("keeps every segment of the boundary message", () => {
    const segmented = [user("u1"), assistant("a1"), { ...assistant("a1"), id: "a1:segment" }];
    expect(ids(trimStreamItemsToForkBoundary(segmented, { boundaryMessageId: "a1" }))).toEqual([
      "u1",
      "a1",
      "a1:segment",
    ]);
  });

  it("returns null when the boundary is not loaded or nothing is loaded", () => {
    expect(trimStreamItemsToForkBoundary(items, { boundaryMessageId: "missing" })).toBeNull();
    expect(
      trimStreamItemsToForkBoundary(items, {
        boundaryCursor: { epoch: "e1", seq: 0 },
      }),
    ).toBeNull();
    expect(trimStreamItemsToForkBoundary([], {})).toBeNull();
  });
});

describe("fork source", () => {
  it("finds the chat history attachment among composer attachments", () => {
    const attachment = forkAttachment();
    expect(findChatHistoryAttachment([{ kind: "review" }, attachment])).toBe(attachment);
    expect(findChatHistoryAttachment([{ kind: "review" }])).toBeNull();
    expect(findChatHistoryAttachment(undefined)).toBeNull();
  });

  it("builds forkSource from the attachment source, omitting empty boundary fields", () => {
    expect(
      buildForkSource(
        forkAttachment({
          boundaryMessageId: "a1",
          boundaryCursor: { epoch: "e1", seq: 2 },
        }),
      ),
    ).toEqual({
      agentId: "agent-1",
      boundaryMessageId: "a1",
      boundaryCursor: { epoch: "e1", seq: 2 },
    });
    expect(buildForkSource(forkAttachment({ boundaryMessageId: null }))).toEqual({
      agentId: "agent-1",
    });
  });

  it("sends forkSource only when the daemon can seed the timeline", () => {
    const attachment = forkAttachment({ boundaryMessageId: "a1" });
    expect(resolveForkSourceRequest({ attachment, supportsTimelineSeed: true })).toEqual({
      forkSource: { agentId: "agent-1", boundaryMessageId: "a1" },
    });
    expect(resolveForkSourceRequest({ attachment, supportsTimelineSeed: false })).toEqual({});
    expect(resolveForkSourceRequest({ attachment: null, supportsTimelineSeed: true })).toEqual({});
  });
});
