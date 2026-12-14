/** @vitest-environment jsdom */
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";
import {
  clearMarkdownAnchor,
  requestMarkdownAnchor,
  useMarkdownAnchorRequest,
} from "./anchor-requests";

afterEach(() => {
  vi.useRealTimers();
});

describe("anchor requests", () => {
  it("expires a request nobody picks up", () => {
    vi.useFakeTimers();
    const { result } = renderHook(() => useMarkdownAnchorRequest("a.md"));
    act(() => requestMarkdownAnchor("a.md", "setup"));
    expect(result.current).toBe("setup");
    act(() => {
      vi.advanceTimersByTime(10_000);
    });
    expect(result.current).toBeNull();
  });

  it("does not let an older request's expiry clear a newer identical one", () => {
    vi.useFakeTimers();
    const { result } = renderHook(() => useMarkdownAnchorRequest("b.md"));
    act(() => requestMarkdownAnchor("b.md", "setup"));
    act(() => {
      vi.advanceTimersByTime(6_000);
    });
    act(() => requestMarkdownAnchor("b.md", "setup"));
    act(() => {
      vi.advanceTimersByTime(6_000);
    });
    expect(result.current).toBe("setup");
    act(() => clearMarkdownAnchor("b.md", "setup"));
    expect(result.current).toBeNull();
  });
});
