import { brand } from "@frogg/branding";
import {
  DaemonIdentityError,
  verifyDirectPairingLink,
} from "@frogg/client/internal/device-identity";
import { parseDirectPairingDeepLink, type DirectPairingLink } from "@frogg/protocol/device-access";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { readKnownDaemonFingerprint, rememberDaemonFingerprint } from "./known-daemon-keys";

/**
 * What `<exe> --redeem <link>` reports back to the desktop shell. The shell
 * prints it and turns it into the exit code.
 */
export type BackgroundRedeemResult =
  | {
      ok: true;
      serverId: string;
      hostname: string | null;
      endpoint: string;
      role: string | null;
    }
  | { ok: false; code: string; message: string };

export interface BackgroundRedeemDeps {
  /** Resolves once the saved host registry is loaded, so the upsert extends it. */
  boot: () => Promise<void>;
  verify: typeof verifyDirectPairingLink;
  readKnownFingerprint: (serverId: string | null | undefined) => Promise<string | null>;
  claim: (link: DirectPairingLink) => Promise<{
    serverId: string;
    hostname: string | null;
    endpoint: string;
    role?: string;
  }>;
  rememberFingerprint: (serverId: string, fingerprint: string) => Promise<void>;
  flush: () => Promise<void>;
}

function defaultDeps(): BackgroundRedeemDeps {
  const store = getHostRuntimeStore();
  return {
    boot: () => store.boot(),
    verify: verifyDirectPairingLink,
    readKnownFingerprint: readKnownDaemonFingerprint,
    claim: (link) => store.claimAndUpsertDirectPairingLink(link, {}),
    rememberFingerprint: rememberDaemonFingerprint,
    flush: () => store.flushHostRegistry(),
  };
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Redeems a `<scheme>://pair/direct?…` link with nothing on screen, through
 * the same steps as the confirmation screen's Pair button: the daemon proves
 * the key behind the link's fingerprint (refusing a key change for a known
 * server id), the code is claimed, the host and credential are saved, and the
 * fingerprint is pinned. Only a link carrying a pairing code qualifies: a
 * claim link would take ownership of a machine and always needs the screen.
 */
export async function redeemPairingLinkInBackground(
  url: string,
  deps: BackgroundRedeemDeps = defaultDeps(),
): Promise<BackgroundRedeemResult> {
  const link =
    parseDirectPairingDeepLink(url.trim(), brand.scheme) ??
    parseDirectPairingDeepLink(url.trim(), "frogg");
  if (!link?.pairingCode) {
    return { ok: false, code: "usage", message: "Not a direct pairing link with a pairing code" };
  }
  try {
    await deps.boot();
  } catch (error) {
    return { ok: false, code: "pair_failed", message: message(error) };
  }

  let fingerprint: string;
  try {
    const knownFingerprint = await deps.readKnownFingerprint(link.serverId);
    fingerprint = (await deps.verify(link, { knownFingerprint })).fingerprint;
  } catch (error) {
    const code = error instanceof DaemonIdentityError ? error.code : "unreachable";
    return { ok: false, code, message: message(error) };
  }

  try {
    const result = await deps.claim(link);
    await deps.rememberFingerprint(result.serverId, fingerprint);
    await deps.flush();
    return {
      ok: true,
      serverId: result.serverId,
      hostname: result.hostname,
      endpoint: result.endpoint,
      role: result.role ?? null,
    };
  } catch (error) {
    return { ok: false, code: "pair_failed", message: message(error) };
  }
}
