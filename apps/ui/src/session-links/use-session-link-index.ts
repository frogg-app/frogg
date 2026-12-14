import { useMemo } from "react";
import { useStoreWithEqualityFn } from "zustand/traditional";
import { useSessionStore } from "@/stores/session-store";
import { useProviderSubagentStore } from "@/subagents/provider-store";
import { buildSessionLinkIndex, type SessionLinkHost, type SessionLinkIndex } from "./index";

function sameHosts(left: SessionLinkHost[], right: SessionLinkHost[]): boolean {
  return (
    left.length === right.length &&
    left.every((host, i) => {
      const other = right[i];
      return (
        other !== undefined &&
        host.serverId === other.serverId &&
        host.agents === other.agents &&
        host.workspaces === other.workspaces
      );
    })
  );
}

// Every link on screen shares one index; rebuilt only when an agents/workspaces map changes.
let cache: { hosts: SessionLinkHost[]; descriptors: unknown; index: SessionLinkIndex } | null =
  null;

/** Session-ID and agent-ID lookup over every workspace and agent the client knows about. */
export function useSessionLinkIndex(): SessionLinkIndex {
  const hosts = useStoreWithEqualityFn(
    useSessionStore,
    (state): SessionLinkHost[] =>
      Object.entries(state.sessions).map(([serverId, session]) => ({
        serverId,
        agents: session.agents,
        workspaces: session.workspaces,
      })),
    sameHosts,
  );
  const descriptors = useProviderSubagentStore((state) => state.descriptors);
  return useMemo(() => {
    if (cache && sameHosts(cache.hosts, hosts) && cache.descriptors === descriptors) {
      return cache.index;
    }
    const index = buildSessionLinkIndex({ hosts, descriptors });
    cache = { hosts, descriptors, index };
    return index;
  }, [hosts, descriptors]);
}
