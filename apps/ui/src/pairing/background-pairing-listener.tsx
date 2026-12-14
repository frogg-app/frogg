import { useEffect } from "react";
import { listenToDesktopEvent } from "@/desktop/electron/events";
import { getDesktopHost } from "@/desktop/host";
import { redeemPairingLinkInBackground } from "./background-redeem";

interface BackgroundPairRequest {
  id: string;
  url: string;
}

function readRequest(value: unknown): BackgroundPairRequest | null {
  if (!value || typeof value !== "object") return null;
  const { id, url } = value as { id?: unknown; url?: unknown };
  return typeof id === "string" && typeof url === "string" ? { id, url } : null;
}

/**
 * `<exe> --redeem <link>` on desktop: the shell hands the link to this window
 * and waits for the result. Nothing navigates and nothing is shown, so the
 * window (visible or not) stays where it is; the new host simply appears.
 */
export function BackgroundPairingListener() {
  useEffect(() => {
    const host = getDesktopHost();
    const invoke = host?.invoke;
    if (typeof host?.events?.on !== "function" || typeof invoke !== "function") return;

    let disposed = false;
    let unlisten: (() => void) | null = null;
    const handle = (payload: unknown) => {
      const request = readRequest(payload);
      if (!request) return;
      void redeemPairingLinkInBackground(request.url)
        .then((result) => invoke("background_pairing_result", { id: request.id, result }))
        .catch((error) => console.warn("[Pairing] Background redeem failed", error));
    };

    const connect = async () => {
      try {
        const dispose = await listenToDesktopEvent<unknown>("background-pair-request", handle);
        if (disposed) {
          dispose();
          return;
        }
        unlisten = dispose;
        // Links that arrived before this window was listening (a cold `--redeem`).
        const queued = await invoke("background_pairing_ready");
        if (!disposed && Array.isArray(queued)) queued.forEach(handle);
      } catch (error) {
        console.warn("[Pairing] Desktop background pairing bridge unavailable", error);
      }
    };
    void connect();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  return null;
}
