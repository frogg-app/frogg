import { describe, expect, it } from "vitest";

import { computeFailedUserTurns } from "./failed-turns";
import type { StreamItem } from "@/types/stream";

let counter = 0;
function user(id: string): StreamItem {
  return {
    kind: "user_message",
    id,
    text: `prompt ${id}`,
    timestamp: new Date(++counter),
  };
}
function assistant(id: string, failed = false): StreamItem {
  return {
    kind: "assistant_message",
    id,
    text: failed ? "authentication_failed" : "a reply",
    timestamp: new Date(++counter),
    ...(failed ? { failure: { kind: "auth" as const, code: "authentication_failed" } } : {}),
  };
}
function unrecordedFailure(id: string): StreamItem {
  return {
    kind: "assistant_message",
    id,
    text: "[System Error] spawn failed",
    timestamp: new Date(++counter),
    failure: { kind: "turn", unrecorded: true },
  };
}
function reasoning(id: string): StreamItem {
  return {
    kind: "thought",
    id,
    text: "thinking",
    timestamp: new Date(++counter),
    status: "ready",
  };
}

describe("computeFailedUserTurns", () => {
  it("marks a prompt whose only assistant output is a failure report", () => {
    const turns = computeFailedUserTurns([user("u1"), assistant("a1", true)]);
    expect(turns.get("u1")).toEqual({ unrecorded: false, retractable: true });
  });

  it("ignores a prompt that got a real reply alongside the failure", () => {
    const turns = computeFailedUserTurns([user("u1"), assistant("a1"), assistant("a2", true)]);
    expect(turns.size).toBe(0);
  });

  it("ignores a prompt with no assistant output at all", () => {
    const turns = computeFailedUserTurns([user("u1"), reasoning("r1")]);
    expect(turns.size).toBe(0);
  });

  it("only the trailing run of failed prompts is retractable", () => {
    const turns = computeFailedUserTurns([
      user("u1"),
      assistant("a1", true),
      user("u2"),
      assistant("a2"),
      user("u3"),
      assistant("a3", true),
      user("u4"),
      assistant("a4", true),
    ]);
    expect(turns.get("u1")).toEqual({ unrecorded: false, retractable: false });
    expect(turns.has("u2")).toBe(false);
    expect(turns.get("u3")).toEqual({ unrecorded: false, retractable: true });
    expect(turns.get("u4")).toEqual({ unrecorded: false, retractable: true });
  });

  it("a healthy prompt after a failed one breaks the trailing run", () => {
    const turns = computeFailedUserTurns([
      user("u1"),
      assistant("a1", true),
      user("u2"),
      assistant("a2"),
    ]);
    expect(turns.get("u1")).toEqual({ unrecorded: false, retractable: false });
  });

  it("non-message rows between the prompt and the failure do not hide it", () => {
    const turns = computeFailedUserTurns([user("u1"), reasoning("r1"), assistant("a1", true)]);
    expect(turns.get("u1")).toEqual({ unrecorded: false, retractable: true });
  });

  it("a prompt the provider never recorded is dismissable wherever it sits", () => {
    const turns = computeFailedUserTurns([
      user("u1"),
      unrecordedFailure("a1"),
      user("u2"),
      assistant("a2"),
    ]);
    expect(turns.get("u1")).toEqual({ unrecorded: true, retractable: false });
  });

  it("a recorded failure keeps the prompt recorded even beside an unrecorded one", () => {
    const turns = computeFailedUserTurns([
      user("u1"),
      assistant("a1", true),
      unrecordedFailure("a2"),
    ]);
    expect(turns.get("u1")).toEqual({ unrecorded: false, retractable: true });
  });
});
