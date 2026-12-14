import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { getHostRuntimeStore, isHostRuntimeConnected } from "@/runtime/host-runtime";
import type { HostProfile } from "@/types/host-connection";
import { openExternalUrl } from "@/utils/open-external-url";
import {
  choosePairingMinter,
  findPairingSourceServerId,
  resolvePairedWebUrl,
} from "./paired-web-url";

/** Which daemon the web client talks to, so the app can pair the browser with it on open. */
export interface WebUiPairingTarget {
  /** The host the row belongs to; the web client runs on its machine. */
  host: HostProfile;
  /** The port of the daemon the web client connects to. */
  daemonPort: number;
  /** The row's host is that daemon itself, not a sibling it manages. */
  anchorIsTarget?: boolean;
  /**
   * The row's host launched the development daemon behind the web client: with no session to
   * that daemon, ask the host to mint its code.
   */
  viaDevDaemonAnchor?: boolean;
  /** The dev build's checkout, so the launching host mints the code on that build. */
  devBuildCwd?: string;
}

/**
 * Opens `url`, paired with the daemon behind it when this app holds a live session to that
 * daemon; the plain URL otherwise. Reads the host registry at press time rather than subscribing,
 * since the answer only matters on the click.
 */
export async function openPairedWebUrl(
  url: string,
  target: WebUiPairingTarget | null,
): Promise<void> {
  if (!target) return openExternalUrl(url);
  const store = getHostRuntimeStore();
  const sourceId = findPairingSourceServerId({
    anchor: target.host,
    daemonPort: target.daemonPort,
    anchorIsTarget: target.anchorIsTarget,
    hosts: store.getHosts(),
    isConnected: (serverId) => isHostRuntimeConnected(store.getSnapshot(serverId)),
  });
  const anchor = isHostRuntimeConnected(store.getSnapshot(target.host.serverId))
    ? store.getClient(target.host.serverId)
    : null;
  const resolved = await resolvePairedWebUrl({
    webUrl: url,
    daemonPort: target.daemonPort,
    client: choosePairingMinter({
      sourceClient: sourceId ? store.getClient(sourceId) : null,
      viaDevDaemonAnchor: target.viaDevDaemonAnchor && !target.anchorIsTarget,
      anchorClient: anchor
        ? {
            createDevDaemonPairingCode: () => anchor.createDevDaemonPairingCode(target.devBuildCwd),
          }
        : null,
    }),
  });
  return openExternalUrl(resolved);
}

/** Opens a daemon's web UI in the browser, already paired when the app can arrange it. */
export function OpenWebUiButton({
  url,
  testID,
  host,
  daemonPort,
  anchorIsTarget,
  viaDevDaemonAnchor,
  devBuildCwd,
}: {
  url: string;
  testID: string;
  /** With `daemonPort`, the daemon the web client talks to; omit both to open unpaired. */
  host?: HostProfile;
  daemonPort?: number;
  anchorIsTarget?: boolean;
  viaDevDaemonAnchor?: boolean;
  devBuildCwd?: string;
}) {
  const { t } = useTranslation();
  const pairing = useMemo<WebUiPairingTarget | null>(
    () =>
      host && daemonPort
        ? { host, daemonPort, anchorIsTarget, viaDevDaemonAnchor, devBuildCwd }
        : null,
    [anchorIsTarget, daemonPort, devBuildCwd, host, viaDevDaemonAnchor],
  );
  const [pending, setPending] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const handlePress = useCallback(() => {
    setPending(true);
    void openPairedWebUrl(url, pairing).finally(() => {
      if (mounted.current) setPending(false);
    });
  }, [pairing, url]);
  return (
    <Button
      variant="ghost"
      size="sm"
      onPress={handlePress}
      loading={pending}
      disabled={pending}
      testID={testID}
    >
      {t("settings.developer.daemonControl.openWebUi")}
    </Button>
  );
}
