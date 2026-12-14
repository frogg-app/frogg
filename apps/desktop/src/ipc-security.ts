import { isTrustedDesktopFrame } from "./ipc-policy.js";
import { ipcMain, type IpcMainInvokeEvent, type WebContents } from "electron";
import { backgroundPairing, backgroundWindowIds } from "./background-pairing.js";
import { hostAddInbox } from "./host-add-inbox.js";
import { pairingInbox } from "./pairing-inbox.js";

const trustedRenderers = new Map<number, { contents: WebContents; origin: string }>();

export function registerTrustedRenderer(contents: WebContents, origin: string): void {
  trustedRenderers.set(contents.id, { contents, origin });
  contents.once("destroyed", () => {
    trustedRenderers.delete(contents.id);
    pairingInbox.remove(contents.id);
    hostAddInbox.remove(contents.id);
    backgroundPairing.remove(contents.id);
    backgroundWindowIds.delete(contents.id);
  });
}

export function isTrustedRenderer(event: IpcMainInvokeEvent): boolean {
  const entry = trustedRenderers.get(event.sender.id);
  return isTrustedDesktopFrame({
    registered: entry?.contents === event.sender,
    mainFrame: event.senderFrame === event.sender.mainFrame,
    url: event.senderFrame?.url ?? "",
    origin: entry?.origin ?? "",
  });
}

export function handleDesktopIpc<Args extends unknown[], Result>(
  channel: string,
  handler: (event: IpcMainInvokeEvent, ...args: Args) => Result,
): void {
  ipcMain.handle(channel, (event, ...args: Args) => {
    if (!isTrustedRenderer(event)) throw new Error("Untrusted desktop IPC sender");
    // A window that is never shown must not take links meant for the screen.
    const background = backgroundWindowIds.has(event.sender.id);
    if (channel === "frogg:invoke" && args[0] === "background_pairing_ready") {
      return backgroundPairing.ready(event.sender.id, (request) => {
        event.sender.send("frogg:event:background-pair-request", request);
      });
    }
    if (channel === "frogg:invoke" && args[0] === "background_pairing_result") {
      const payload = args[1] as { id?: unknown; result?: unknown } | undefined;
      backgroundPairing.complete(payload?.id, payload?.result);
      return null;
    }
    if (
      background &&
      channel === "frogg:invoke" &&
      (args[0] === "pairing_offer_ready" || args[0] === "host_add_ready")
    ) {
      return null;
    }
    if (channel === "frogg:invoke" && args[0] === "pairing_offer_ready") {
      return pairingInbox.ready(event.sender.id, (url) => {
        event.sender.send("frogg:event:open-pairing-offer", { url });
      });
    }
    if (channel === "frogg:invoke" && args[0] === "host_add_ready") {
      return hostAddInbox.ready(event.sender.id, (url) => {
        event.sender.send("frogg:event:add-host", { url });
      });
    }
    return handler(event, ...args);
  });
}
