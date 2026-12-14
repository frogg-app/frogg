import { createContext, useContext, useMemo, type ReactNode } from "react";
import { useFetchQueries } from "@/data/query";
import { useStoreWithEqualityFn } from "zustand/traditional";
import { useShallow } from "zustand/react/shallow";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { useActiveWorkspaceSelection } from "@/stores/navigation-active-workspace-store";
import { useSessionStore } from "@/stores/session-store";
import { useSidebarViewStore } from "@/stores/sidebar-view-store";
import {
  getHostRuntimeStore,
  useHostRuntimeConnectionStatuses,
  type HostRuntimeConnectionStatus,
} from "@/runtime/host-runtime";
import { refreshProviderSubagents, useProviderSubagentStore } from "@/subagents/provider-store";
import { buildSidebarAgentTrees, type SidebarAgentHost, type SidebarAgentNode } from "./model";

interface HostSource extends SidebarAgentHost {
  client: DaemonClient | null;
  generation: number;
}

export interface ChildDiscovery {
  pending: boolean;
  failed: boolean;
  retry: () => void;
}

interface SidebarAgentsContextValue {
  trees: ReadonlyMap<string, SidebarAgentNode[]>;
  discovery: ReadonlyMap<string, ChildDiscovery>;
  connections: ReadonlyMap<string, HostRuntimeConnectionStatus>;
}

const SidebarAgentsContext = createContext<SidebarAgentsContextValue>({
  trees: new Map(),
  discovery: new Map(),
  connections: new Map(),
});

/** One collection subscription; transcript chunks never run a selector for every agent row. */
export function SidebarAgentsProvider({
  serverIds,
  active,
  children,
}: {
  serverIds: readonly string[];
  active: boolean;
  children: ReactNode;
}) {
  const selection = useActiveWorkspaceSelection();
  // With subagents off nothing lists the children, so there is nothing to discover.
  const discoverChildren = useSidebarViewStore((state) => state.subagentsDisplay !== "none");
  const hosts = useStoreWithEqualityFn(
    useSessionStore,
    (state): HostSource[] =>
      serverIds.flatMap((serverId) => {
        const session = state.sessions[serverId];
        if (!session) return [];
        return [
          {
            serverId,
            agents: session.agents,
            client: session.client,
            generation: session.clientGeneration,
            providerSubagentsSupported: session.serverInfo?.features?.providerSubagents === true,
          },
        ];
      }),
    sameHosts,
  );
  const { descriptors, hidden } = useProviderSubagentStore(
    useShallow((state) => ({
      descriptors: state.descriptors,
      hidden: state.hiddenFromTrack,
    })),
  );
  const connections = useHostRuntimeConnectionStatuses(serverIds);
  const parents = useMemo(
    () =>
      hosts.flatMap((host) => {
        if (!host.providerSubagentsSupported || !host.client) return [];
        const client = host.client;
        return [...host.agents.values()]
          .filter((agent) => !agent.archivedAt && agent.workspaceId)
          .map((agent) => ({ host, client, agentId: agent.id, workspaceId: agent.workspaceId }));
      }),
    [hosts],
  );
  const queries = useFetchQueries(
    parents.map(({ host, client, agentId, workspaceId }) => ({
      queryKey: [
        "sidebar-subagents",
        host.serverId,
        host.generation,
        getHostRuntimeStore().getSnapshot(host.serverId)?.connectionEpoch,
        agentId,
      ],
      queryFn: async () => {
        await refreshProviderSubagents(client, host.serverId, agentId);
        return true;
      },
      enabled:
        active &&
        discoverChildren &&
        connections.get(host.serverId) === "online" &&
        selection?.serverId === host.serverId &&
        selection.workspaceId === workspaceId,
      dataShape: "value",
      staleTimeMs: 60_000,
      retry: 1,
    })),
  );
  const trees = useMemo(
    () => buildSidebarAgentTrees({ hosts, descriptors, hidden }),
    [hosts, descriptors, hidden],
  );
  const value = useMemo(() => {
    const discovery = new Map<string, ChildDiscovery>();
    parents.forEach(({ host, agentId }, index) => {
      const query = queries[index];
      discovery.set(`${host.serverId}\0agent\0${agentId}`, {
        // isLoading, not isPending: a disabled query (any workspace but the selected one) is
        // pending forever, and that is not a load anyone is waiting on.
        pending: query.isLoading,
        failed: query.isError,
        retry: () => {
          void query.refetch();
        },
      });
    });
    return { trees, discovery, connections };
  }, [trees, parents, queries, connections]);
  return <SidebarAgentsContext.Provider value={value}>{children}</SidebarAgentsContext.Provider>;
}

function sameHosts(left: HostSource[], right: HostSource[]): boolean {
  return (
    left.length === right.length &&
    left.every((host, index) => {
      const other = right[index];
      return (
        host.serverId === other.serverId &&
        host.agents === other.agents &&
        host.client === other.client &&
        host.generation === other.generation &&
        host.providerSubagentsSupported === other.providerSubagentsSupported
      );
    })
  );
}

export function useSidebarAgents() {
  return useContext(SidebarAgentsContext);
}
