import { isWeb } from "@/constants/platform";

/**
 * Whether the element that has focus was just clicked or tapped, rather than focused by the app.
 *
 * On web the composer focuses itself whenever a session opens, so its focus event alone cannot
 * tell "the user clicked into the message box" from "the user opened the session". A focus counts
 * as the user's when the last pointer press, within the moment before it, landed inside the same
 * `within` container as the focused element. Off web there is no automatic focus to tell apart.
 */
const POINTER_FOCUS_WINDOW_MS = 1000;

let lastPointerDown: { target: EventTarget | null; at: number } | null = null;
let listening = false;

function ensureListening(): void {
  if (listening || typeof document === "undefined") {
    return;
  }
  listening = true;
  document.addEventListener(
    "pointerdown",
    (event) => {
      lastPointerDown = { target: event.target, at: Date.now() };
    },
    true,
  );
}

if (isWeb) {
  ensureListening();
}

export function isFocusFromPointer(within: string): boolean {
  if (!isWeb || typeof document === "undefined") {
    return true;
  }
  const pressed = lastPointerDown;
  if (!pressed || Date.now() - pressed.at > POINTER_FOCUS_WINDOW_MS) {
    return false;
  }
  const focusedContainer = document.activeElement?.closest(within) ?? null;
  const pressedContainer =
    pressed.target instanceof Element ? pressed.target.closest(within) : null;
  return focusedContainer !== null && focusedContainer === pressedContainer;
}
