import { describe, expect, it } from "vitest";
import { queueDraftQuote, requestQuoteReply, takeDraftQuote } from "./reply-bus";

describe("draft quotes for side chats", () => {
  it("hands a queued quote to its draft once", () => {
    queueDraftQuote("s1", "draft-a", "picked text");
    expect(takeDraftQuote("s1", "draft-b")).toBeNull();
    expect(takeDraftQuote("s2", "draft-a")).toBeNull();
    expect(takeDraftQuote("s1", "draft-a")).toBe("picked text");
    expect(takeDraftQuote("s1", "draft-a")).toBeNull();
  });

  it("reports when no composer is listening for a reply", () => {
    expect(requestQuoteReply("s1", "agent-x", "text")).toBe(false);
  });
});
