/**
 * @vitest-environment jsdom
 */
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@/constants/platform", () => ({ isWeb: true }));

const { isFocusFromPointer } = await import("./pointer-focus");

const ROOT = "[data-testid='message-input-root']";

function mountComposer(): HTMLTextAreaElement {
  document.body.innerHTML =
    '<div data-testid="message-input-root"><textarea></textarea></div><button>elsewhere</button>';
  return document.querySelector("textarea")!;
}

describe("isFocusFromPointer", () => {
  afterEach(() => {
    vi.useRealTimers();
    document.body.innerHTML = "";
  });

  it("does not count focus the app gave the composer on its own", () => {
    mountComposer().focus();
    document.querySelector("button")!.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    expect(isFocusFromPointer(ROOT)).toBe(false);
  });

  it("counts a click into the composer", () => {
    const textarea = mountComposer();
    textarea.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    textarea.focus();
    expect(isFocusFromPointer(ROOT)).toBe(true);
  });

  it("does not count a click long before the focus", () => {
    vi.useFakeTimers();
    const textarea = mountComposer();
    textarea.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    vi.advanceTimersByTime(5_000);
    textarea.focus();
    expect(isFocusFromPointer(ROOT)).toBe(false);
  });
});
