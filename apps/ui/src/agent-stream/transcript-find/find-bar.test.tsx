// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TranscriptFindBar } from "./find-bar.web";
import type { TranscriptFind } from "./use-transcript-find";

function makeFind(): TranscriptFind {
  return {
    enabled: true,
    isOpen: true,
    focusRequest: 1,
    query: "parser",
    status: { kind: "ready" },
    matchCount: 3,
    matchIndex: 1,
    currentItemId: null,
    open: vi.fn(),
    close: vi.fn(),
    setQuery: vi.fn(),
    step: vi.fn(),
  };
}

function pressEnter(shiftKey: boolean): void {
  fireEvent.keyDown(screen.getByTestId("transcript-find-input"), { key: "Enter", shiftKey });
}

afterEach(cleanup);

describe("TranscriptFindBar", () => {
  it("steps older on Enter and newer on Shift+Enter by default, as in the transcript", () => {
    const find = makeFind();
    render(<TranscriptFindBar find={find} />);

    pressEnter(false);
    pressEnter(true);

    expect(find.step).toHaveBeenNthCalledWith(1, -1);
    expect(find.step).toHaveBeenNthCalledWith(2, 1);
  });

  it("reverses Enter for a document that reads top down", () => {
    const find = makeFind();
    render(<TranscriptFindBar find={find} enterStep={1} placeholder="Find in document" />);

    pressEnter(false);
    pressEnter(true);

    expect(find.step).toHaveBeenNthCalledWith(1, 1);
    expect(find.step).toHaveBeenNthCalledWith(2, -1);
    expect(screen.getByTestId("transcript-find-input").getAttribute("placeholder")).toBe(
      "Find in document",
    );
  });
});
