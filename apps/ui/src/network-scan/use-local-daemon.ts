import { useCallback, useEffect, useRef, useState } from "react";
import { DEFAULT_DAEMON_PORT } from "@/constants/daemon-port";
import { readShellProbe } from "./local-addresses";
import { probeDaemon } from "./probe";
import { loopbackProbeTargets } from "./localhost";
import type { DiscoveredServer } from "./types";

export type LocalDaemonStatus = "checking" | "found" | "absent";

export interface LocalDaemonState {
  status: LocalDaemonStatus;
  server: DiscoveredServer | null;
}

/**
 * Looks for a daemon running on this machine, independently of the local
 * network scan: it is two requests to loopback, costs nothing, reveals nothing
 * about the network, and stays on in builds where scanning is turned off.
 *
 * Never throws and never surfaces an error: "no daemon here" is the ordinary
 * answer and is reported as `absent`, with no row and no message.
 */
export function useLocalDaemon(options: { port?: number } = {}): LocalDaemonState & {
  recheck: () => void;
} {
  const port = options.port ?? DEFAULT_DAEMON_PORT;
  const [state, setState] = useState<LocalDaemonState>({ status: "checking", server: null });
  const [generation, setGeneration] = useState(0);
  const controllerRef = useRef<AbortController | null>(null);

  const recheck = useCallback(() => {
    controllerRef.current?.abort();
    setGeneration((value) => value + 1);
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    controllerRef.current = controller;
    const { signal } = controller;
    setState({ status: "checking", server: null });

    const run = async () => {
      const shellProbe = readShellProbe();
      for (const target of loopbackProbeTargets(port)) {
        const found = await probeDaemon(target, { shellProbe, signal });
        if (signal.aborted) return;
        if (found) {
          setState({ status: "found", server: found });
          return;
        }
      }
      setState({ status: "absent", server: null });
    };

    void run().catch(() => {
      if (!signal.aborted) setState({ status: "absent", server: null });
    });

    return () => {
      controller.abort();
    };
  }, [generation, port]);

  return { ...state, recheck };
}
