/** @vitest-environment jsdom */
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { toWorkspaceShortId } from "@frogg/protocol/session-id";
import { useSessionStore } from "@/stores/session-store";
import { useSessionReferenceLookup } from "./use-session-reference-lookup";

const offline = new Set<string>();
const runtimeListeners = new Set<() => void>();
/** Simulates a host-runtime tick, e.g. a latency check or a connection change. */
function tickRuntime() {
  act(() => runtimeListeners.forEach((listener) => listener()));
}
vi.mock("@/runtime/host-runtime", () => ({
  getHostRuntimeStore: () => ({
    getSnapshot: (serverId: string) => ({
      connectionStatus: offline.has(serverId) ? "offline" : "online",
    }),
    subscribeAll: (listener: () => void) => {
      runtimeListeners.add(listener);
      return () => runtimeListeners.delete(listener);
    },
  }),
  isHostRuntimeConnected: (snapshot: { connectionStatus: string } | null) =>
    snapshot?.connectionStatus === "online",
}));

const ARCHIVED = toWorkspaceShortId("ws-archived");
const MISSING = toWorkspaceShortId("ws-missing");

function setHosts(hosts: Record<string, { resolve: unknown; supported: boolean }>) {
  useSessionStore.setState({
    sessions: Object.fromEntries(
      Object.entries(hosts).map(([serverId, host]) => [
        serverId,
        {
          client: { resolveSessionReference: host.resolve },
          serverInfo: { features: { sessionReferenceResolve: host.supported } },
        },
      ]),
    ) as never,
  });
}

let renders = 0;

function renderLookup(ids: string[], queryClient = new QueryClient()) {
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
  );
  return renderHook(
    ({ wanted }) => {
      renders++;
      return useSessionReferenceLookup(wanted);
    },
    {
      wrapper,
      initialProps: { wanted: ids },
    },
  );
}

describe("useSessionReferenceLookup", () => {
  afterEach(() => {
    cleanup();
    useSessionStore.setState({ sessions: {} });
    offline.clear();
  });

  it("skips an offline host, caches the miss, and asks the host once it is back", async () => {
    const online = vi.fn(async () => null);
    const asleep = vi.fn(async () => {
      throw new Error("Transport not connected");
    });
    setHosts({
      srv: { resolve: online, supported: true },
      away: { resolve: asleep, supported: true },
    });
    offline.add("away");
    const queryClient = new QueryClient();

    const first = renderLookup([MISSING], queryClient);
    await waitFor(() =>
      expect(queryClient.getQueryState(["sessionReference", ["srv"], MISSING])?.status).toBe(
        "success",
      ),
    );
    first.unmount();
    renderLookup([MISSING], queryClient).unmount();
    expect(online).toHaveBeenCalledTimes(1);
    expect(asleep).not.toHaveBeenCalled();

    offline.delete("away");
    renderLookup([MISSING], queryClient);
    await waitFor(() => expect(asleep).toHaveBeenCalledTimes(1));
  });

  it("does not re-render on a host tick that leaves the online set unchanged", async () => {
    setHosts({ srv: { resolve: vi.fn(async () => null), supported: true } });
    const queryClient = new QueryClient();
    renderLookup([MISSING], queryClient);
    await waitFor(() =>
      expect(queryClient.getQueryState(["sessionReference", ["srv"], MISSING])?.status).toBe(
        "success",
      ),
    );
    const before = renders;
    tickRuntime();
    expect(renders).toBe(before);
  });

  it("keeps a found link while a host joining triggers a new lookup", async () => {
    let release = () => {};
    const slow = vi.fn(
      () =>
        new Promise<null>((resolve) => {
          release = () => resolve(null);
        }),
    );
    setHosts({
      srv: {
        resolve: vi.fn(async () => ({
          kind: "workspace",
          workspaceId: "ws-archived",
          agentId: null,
          title: "Old work",
          projectName: null,
          branch: null,
          archivedAt: "2026-12-01T00:00:00.000Z",
        })),
        supported: true,
      },
      later: { resolve: slow, supported: true },
    });
    offline.add("later");
    const { result } = renderLookup([ARCHIVED]);
    await waitFor(() => expect(result.current?.get(ARCHIVED)).toBeDefined());

    offline.delete("later");
    tickRuntime();
    await waitFor(() => expect(slow).toHaveBeenCalledTimes(1));
    expect(result.current?.get(ARCHIVED)?.workspaceId).toBe("ws-archived");
    await act(async () => release());
    expect(result.current?.get(ARCHIVED)?.workspaceId).toBe("ws-archived");
  });

  it("asks supporting hosts once per ID and keeps hits and misses", async () => {
    const resolve = vi.fn(async (reference: string) =>
      reference === ARCHIVED
        ? {
            kind: "workspace",
            workspaceId: "ws-archived",
            agentId: null,
            title: "Old work",
            projectName: "frogg",
            branch: null,
            archivedAt: "2026-12-01T00:00:00.000Z",
          }
        : null,
    );
    const oldHost = vi.fn();
    setHosts({ srv: { resolve, supported: true }, old: { resolve: oldHost, supported: false } });

    const { result, rerender } = renderLookup([ARCHIVED, MISSING]);
    await waitFor(() => expect(result.current?.get(ARCHIVED)).toBeDefined());
    expect(result.current?.get(ARCHIVED)).toMatchObject({
      kind: "workspace",
      serverId: "srv",
      sessionId: ARCHIVED,
      archived: true,
    });
    expect(result.current?.has(MISSING)).toBe(false);

    rerender({ wanted: [ARCHIVED, MISSING] });
    expect(resolve).toHaveBeenCalledTimes(2);
    expect(oldHost).not.toHaveBeenCalled();
  });

  it("reuses hits and misses across remounts and shares concurrent lookups", async () => {
    const resolve = vi.fn(async () => null);
    setHosts({ srv: { resolve, supported: true } });
    const queryClient = new QueryClient();

    const first = renderLookup([MISSING], queryClient);
    const second = renderLookup([MISSING], queryClient);
    await waitFor(() =>
      expect(queryClient.getQueryState(["sessionReference", ["srv"], MISSING])?.status).toBe(
        "success",
      ),
    );
    expect(resolve).toHaveBeenCalledTimes(1);

    first.unmount();
    second.unmount();
    const remounted = renderLookup([MISSING], queryClient);
    expect(remounted.result.current?.has(MISSING)).toBe(false);
    expect(resolve).toHaveBeenCalledTimes(1);
  });

  it("logs a failed lookup and does not cache it as a miss", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const resolve = vi.fn(async () => {
      throw new Error("host gone");
    });
    setHosts({ srv: { resolve, supported: true } });
    const queryClient = new QueryClient();
    const first = renderLookup([MISSING], queryClient);
    await waitFor(() =>
      expect(queryClient.getQueryState(["sessionReference", ["srv"], MISSING])?.status).toBe(
        "error",
      ),
    );
    first.unmount();
    renderLookup([MISSING], queryClient);
    await waitFor(() => expect(resolve).toHaveBeenCalledTimes(2));
    expect(warn).toHaveBeenCalledWith(
      "[session-links] Reference lookup failed",
      MISSING,
      expect.any(Error),
    );
    warn.mockRestore();
  });

  it("looks nothing up when no host supports it", () => {
    const resolve = vi.fn();
    setHosts({ old: { resolve, supported: false } });
    const { result } = renderLookup([ARCHIVED]);
    expect(result.current).toBeUndefined();
    expect(resolve).not.toHaveBeenCalled();
  });
});
