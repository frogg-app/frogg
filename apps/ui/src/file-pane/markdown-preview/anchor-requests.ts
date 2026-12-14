import { useSyncExternalStore } from "react";

/**
 * Pending "scroll to heading" requests, keyed by the file tab path, so a link can ask a
 * document that is still opening (or already open in another tab) to scroll to a heading.
 * Each request is its own object, so an older request's expiry never clears a newer one.
 */
const requests = new Map<string, { anchor: string }>();
const listeners = new Set<() => void>();

// A request no Preview picks up (the tab shows Source, or failed to load) is dropped after this.
const REQUEST_TTL_MS = 10_000;

function notify(): void {
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function requestMarkdownAnchor(path: string, anchor: string): void {
  const request = { anchor };
  requests.set(path, request);
  notify();
  setTimeout(() => {
    if (requests.get(path) !== request) return;
    requests.delete(path);
    notify();
  }, REQUEST_TTL_MS);
}

export function clearMarkdownAnchor(path: string, anchor: string): void {
  if (requests.get(path)?.anchor !== anchor) return;
  requests.delete(path);
  notify();
}

export function useMarkdownAnchorRequest(path: string): string | null {
  return useSyncExternalStore(
    subscribe,
    () => requests.get(path)?.anchor ?? null,
    () => null,
  );
}
