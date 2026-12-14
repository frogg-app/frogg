import { useCallback, useMemo } from "react";
import { useHostRuntimeClient } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";

export interface CiLocalLog {
  /** The tail of a local job's log. Throws with the daemon's reason. */
  read: (jobId: string) => Promise<{ text: string; truncated: boolean }>;
}

/** Reads local run logs from the daemon; null when it predates local runs (features.ciLocalRuns). */
export function useCiLocalLog(input: { serverId: string; cwd: string }): CiLocalLog | null {
  const { serverId, cwd } = input;
  const client = useHostRuntimeClient(serverId);
  const supported = useSessionStore(
    (state) => state.sessions[serverId]?.serverInfo?.features?.ciLocalRuns === true,
  );
  const read = useCallback(
    async (jobId: string) => {
      if (!client) throw new Error("Not connected");
      const payload = await client.checkoutCiGetLocalRunLog({ cwd, jobId });
      if (payload.error || payload.text === null) {
        throw new Error(payload.error?.message ?? "The daemon returned no log");
      }
      return { text: payload.text, truncated: payload.truncated };
    },
    [client, cwd],
  );
  return useMemo(() => (client && supported ? { read } : null), [client, read, supported]);
}
