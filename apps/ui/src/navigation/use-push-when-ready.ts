import { useCallback, useEffect, useRef } from "react";
import { useRouter, type Href } from "expo-router";

/**
 * Opens the screen for a parked deep link (pairing, host add) once the routes
 * behind the startup guard exist. On a desktop cold start the link arrives
 * while the guard is still closed, and a push then is refused and lost; it is
 * held instead and made as soon as `ready` turns true, as long as the link is
 * still parked (`hasPending`).
 */
export function usePushWhenReady(input: {
  ready: boolean;
  route: Href;
  hasPending: () => boolean;
}): () => void {
  const { ready, route, hasPending } = input;
  const router = useRouter();
  const deferredRef = useRef(false);
  const readyRef = useRef(ready);
  readyRef.current = ready;
  const hasPendingRef = useRef(hasPending);
  hasPendingRef.current = hasPending;

  useEffect(() => {
    if (!ready) {
      // Closing the guard drops a screen already open for the link: reopen it later.
      if (hasPendingRef.current()) deferredRef.current = true;
      return;
    }
    if (!deferredRef.current) return;
    deferredRef.current = false;
    if (hasPendingRef.current()) router.push(route);
  }, [ready, route, router]);

  return useCallback(() => {
    if (!readyRef.current) {
      deferredRef.current = true;
      return;
    }
    router.push(route);
  }, [route, router]);
}
