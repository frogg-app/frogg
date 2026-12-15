import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRailHoverIntent, RAIL_CLOSE_DELAY, RAIL_OPEN_DELAY } from "./hover-intent";

describe("createRailHoverIntent", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  function setup() {
    const state = { hovered: false };
    const intent = createRailHoverIntent((hovered) => {
      state.hovered = hovered;
    });
    return { state, intent };
  }

  it("opens when the pointer leaves and returns before the first open fired", () => {
    const { state, intent } = setup();
    intent.enter();
    vi.advanceTimersByTime(RAIL_OPEN_DELAY - 1);
    intent.leave();
    vi.advanceTimersByTime(RAIL_CLOSE_DELAY - 1);
    intent.enter();
    vi.advanceTimersByTime(RAIL_OPEN_DELAY);
    expect(state.hovered).toBe(true);
  });

  it("opens on time while the pointer keeps moving", () => {
    const { state, intent } = setup();
    intent.enter();
    vi.advanceTimersByTime(RAIL_OPEN_DELAY - 1);
    intent.enter();
    vi.advanceTimersByTime(1);
    expect(state.hovered).toBe(true);
  });

  it("ignores a pointer that only crosses the rail", () => {
    const { state, intent } = setup();
    intent.enter();
    vi.advanceTimersByTime(RAIL_OPEN_DELAY - 1);
    intent.leave();
    vi.runAllTimers();
    expect(state.hovered).toBe(false);
  });

  it("stays open through a brush past the edge and closes after a real leave", () => {
    const { state, intent } = setup();
    intent.enter();
    vi.runAllTimers();
    intent.leave();
    vi.advanceTimersByTime(RAIL_CLOSE_DELAY - 1);
    expect(state.hovered).toBe(true);
    intent.enter();
    vi.runAllTimers();
    expect(state.hovered).toBe(true);
    intent.leave();
    vi.advanceTimersByTime(RAIL_CLOSE_DELAY);
    expect(state.hovered).toBe(false);
  });
});
