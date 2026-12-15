/** Long enough to ignore a pointer flying across the rail, too short to feel like a wait. */
export const RAIL_OPEN_DELAY = 70;
/** Forgives a brush past the edge without the rail lingering once the pointer has gone. */
export const RAIL_CLOSE_DELAY = 100;

export interface RailHoverIntent {
  enter(): void;
  leave(): void;
  dispose(): void;
}

/**
 * Turns raw pointer enter/leave into open/close. The last event always wins, so rapid
 * crossings can't strand the rail in the wrong state.
 */
export function createRailHoverIntent(onChange: (hovered: boolean) => void): RailHoverIntent {
  let timer: ReturnType<typeof setTimeout> | null = null;
  let target = false;
  const dispose = () => {
    if (timer) clearTimeout(timer);
    timer = null;
  };
  const schedule = (hovered: boolean, delay: number) => {
    // Repeats (pointermove) must not push a pending change back.
    if (hovered === target) return;
    target = hovered;
    dispose();
    timer = setTimeout(() => {
      timer = null;
      onChange(hovered);
    }, delay);
  };
  return {
    enter: () => schedule(true, RAIL_OPEN_DELAY),
    leave: () => schedule(false, RAIL_CLOSE_DELAY),
    dispose,
  };
}
