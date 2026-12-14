import { useMemo, useRef, useSyncExternalStore } from "react";
import { useStoreWithEqualityFn } from "zustand/traditional";
import { getHostRuntimeStore, isHostRuntimeConnected } from "@/runtime/host-runtime";
import { useFetchQueries } from "@/data/query";
import { useSessionStore } from "@/stores/session-store";
import {
  toLookedUpSessionLinkTarget,
  type SessionLinkIndex,
  type SessionLinkTarget,
} from "./index";

function sameStrings(left: string[], right: string[]): boolean {
  return left.length === right.length && left.every((value, i) => value === right[i]);
}

const LOOKUP_STALE_MS = 5 * 60_000;

async function lookUpReference(
  serverIds: readonly string[],
  id: string,
): Promise<SessionLinkTarget | null> {
  const sessions = useSessionStore.getState().sessions;
  const answers = await Promise.allSettled(
    serverIds.map(async (serverId) => {
      const client = sessions[serverId]?.client;
      const payload = client ? await client.resolveSessionReference(id) : null;
      return payload ? toLookedUpSessionLinkTarget(serverId, payload) : null;
    }),
  );
  let failed = false;
  for (const answer of answers) {
    if (answer.status === "rejected") {
      failed = true;
      console.warn("[session-links] Reference lookup failed", id, answer.reason);
    }
  }
  const hit = answers.find((answer) => answer.status === "fulfilled" && answer.value);
  if (hit?.status === "fulfilled") return hit.value;
  // A miss everywhere is cached; a failed host is not, so the ID is retried on the next mount.
  if (failed) throw new Error(`Reference lookup failed for ${id}`);
  return null;
}

/**
 * Asks the hosts what `s_…`/`w_…` IDs the session store does not hold name: archived sessions and
 * workspaces. Only IDs that appear in text and missed the index are looked up; hits and misses
 * are cached for a few minutes. Read-only; nothing is unarchived.
 */
/**
 * The online hosts among `serverIds`, joined with "\0"; "" when `active` is false. A string, so
 * the many host-runtime ticks that change nothing here (latency checks) do not re-render a span.
 */
function useOnlineHostKey(serverIds: readonly string[], active: boolean): string {
  const store = getHostRuntimeStore();
  const read = () =>
    active
      ? serverIds
          .filter((serverId) => isHostRuntimeConnected(store.getSnapshot(serverId)))
          .join("\0")
      : "";
  return useSyncExternalStore((onChange) => store.subscribeAll(onChange), read, read);
}

export function useSessionReferenceLookup(ids: readonly string[]): SessionLinkIndex | undefined {
  const supportingIds = useStoreWithEqualityFn(
    useSessionStore,
    (state) =>
      Object.entries(state.sessions)
        .filter(
          ([, session]) =>
            session.client && session.serverInfo?.features?.sessionReferenceResolve === true,
        )
        .map(([serverId]) => serverId),
    sameStrings,
  );
  // A host that is not online is no answer, not a failure: asking it would only wait out the
  // send queue or fail, and leave nothing cached. Connected hosts are part of the query key, so a
  // host that comes back online is asked.
  const onlineKey = useOnlineHostKey(supportingIds, ids.length > 0);
  const serverIds = useMemo(() => (onlineKey ? onlineKey.split("\0") : []), [onlineKey]);
  const enabled = ids.length > 0 && serverIds.length > 0;
  // A message remounts on every scroll: within the stale time a remount reads the cache (misses
  // too), and concurrent mounts share one request.
  const results = useFetchQueries<SessionLinkTarget | null>(
    (enabled ? ids : []).map((id) => ({
      queryKey: ["sessionReference", serverIds, id],
      queryFn: () => lookUpReference(serverIds, id),
      dataShape: "value",
      staleTimeMs: LOOKUP_STALE_MS,
      remountReadsCache: true,
      retry: false,
    })),
  );
  // A host connecting or dropping changes the key; keep the last answer until the new one lands
  // so links do not flicker to plain text.
  const previous = useRef<ReadonlyMap<string, SessionLinkTarget>>(new Map());
  if (!enabled) return undefined;
  const lookedUp = new Map<string, SessionLinkTarget>();
  ids.forEach((id, i) => {
    const result = results[i];
    const target = result?.isPending ? previous.current.get(id) : result?.data;
    if (target) lookedUp.set(id, target);
  });
  previous.current = lookedUp;
  return lookedUp;
}
