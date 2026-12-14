import { describe, expect, it } from "vitest";
import {
  applyDirectoryMentionDrill,
  applyFileMentionReplacement,
  filterStaleFileSuggestions,
  findActiveFileMention,
  formatQuotedFileMentionPath,
} from "./file-mention-autocomplete";

describe("findActiveFileMention", () => {
  it("detects mentions at the start of input", () => {
    const mention = findActiveFileMention({
      text: "@src/components",
      cursorIndex: "@src/components".length,
    });
    expect(mention).toEqual({
      start: 0,
      end: "@src/components".length,
      query: "src/components",
    });
  });

  it("detects mentions in the middle of input using cursor position", () => {
    const text = 'read "@src/com" before merging';
    const cursorIndex = text.indexOf('"') + 9;
    const mention = findActiveFileMention({
      text,
      cursorIndex,
    });
    expect(mention).toEqual({
      start: text.indexOf("@"),
      end: cursorIndex,
      query: "src/com",
    });
  });

  it("returns null when cursor is outside the mention token", () => {
    const text = "please review @src/components now";
    const mention = findActiveFileMention({
      text,
      cursorIndex: text.length,
    });
    expect(mention).toBeNull();
  });

  it("returns null when @ at start is followed by a delimiter", () => {
    const mention = findActiveFileMention({
      text: "@ ",
      cursorIndex: 2,
    });
    expect(mention).toBeNull();
  });
});

describe("formatQuotedFileMentionPath", () => {
  it("quotes workspace-relative paths using file mention escaping", () => {
    expect(formatQuotedFileMentionPath('src/changed "file".ts')).toBe(
      '"src/changed \\"file\\".ts"',
    );
  });
});

describe("applyFileMentionReplacement", () => {
  it("replaces only the active @query segment with a quoted relative path", () => {
    const text = "open @src/com next";
    const next = applyFileMentionReplacement({
      text,
      mention: { start: 5, end: 13, query: "src/com" },
      relativePath: "src/components/chat.tsx",
    });
    expect(next).toBe('open "src/components/chat.tsx" next');
  });

  it("escapes double quotes in replacement path", () => {
    const text = "@foo";
    const next = applyFileMentionReplacement({
      text,
      mention: { start: 0, end: 4, query: "foo" },
      relativePath: 'src/"quoted".ts',
    });
    expect(next).toBe('"src/\\"quoted\\".ts"');
  });
});

describe("applyDirectoryMentionDrill", () => {
  it("keeps the mention open inside the picked folder so its contents are suggested next", () => {
    const text = "Example @Ga please";
    const mention = findActiveFileMention({ text, cursorIndex: 11 })!;
    const drill = applyDirectoryMentionDrill({
      text,
      mention,
      directoryPath: "Game",
    });
    expect(drill).toEqual({ text: "Example @Game/ please", cursorIndex: 14 });
    expect(
      findActiveFileMention({
        text: drill!.text,
        cursorIndex: drill!.cursorIndex,
      })?.query,
    ).toBe("Game/");
  });

  it("gives up on paths that cannot stay an open mention", () => {
    const text = "@My";
    const mention = findActiveFileMention({ text, cursorIndex: 3 })!;
    expect(applyDirectoryMentionDrill({ text, mention, directoryPath: "My Folder" })).toBeNull();
  });
});

describe("filterStaleFileSuggestions", () => {
  it("drops previous results the new query no longer matches", () => {
    const rootListing = [
      { path: "Engine", kind: "directory" },
      { path: "Game", kind: "directory" },
      { path: "Game/UI/MapWidget.uasset", kind: "file" },
    ];
    expect(filterStaleFileSuggestions(rootListing, "MapWidget")).toEqual([
      { path: "Game/UI/MapWidget.uasset", kind: "file" },
    ]);
    expect(filterStaleFileSuggestions(rootListing, "")).toEqual(rootListing);
  });
});
