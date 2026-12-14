import path from "node:path";

import { describe, expect, it } from "vitest";

import { chatOwnDirectory } from "./chat-directory.js";

describe("chatOwnDirectory", () => {
  const home = "/home/u/.frogg";

  it("returns a chat's own directory", () => {
    expect(chatOwnDirectory(home, "/home/u/.frogg/chats/c-1")).toBe(
      path.resolve("/home/u/.frogg/chats/c-1"),
    );
  });

  it("refuses the chats root, anything deeper, and anything outside it", () => {
    expect(chatOwnDirectory(home, "/home/u/.frogg/chats")).toBeNull();
    expect(chatOwnDirectory(home, "/home/u/.frogg/chats/c-1/src")).toBeNull();
    expect(chatOwnDirectory(home, "/home/u/project")).toBeNull();
    expect(chatOwnDirectory(home, "/home/u/.frogg/chats/../worktrees")).toBeNull();
  });
});
