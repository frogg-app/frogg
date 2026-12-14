import AsyncStorage from "@/storage/brand-storage";
import { create } from "zustand";
import { persist } from "zustand/middleware";
import { z } from "zod";
import { createValidatedPersistStorage } from "@/storage/validated-persist-storage";

// Bounds the persisted map: the oldest sessions are forgotten first, which at worst re-shows a
// dismissed banner on a long-unvisited agent whose daemon still reports the notice.
export const MAX_REMEMBERED_SESSIONS = 200;

export function sessionNoticeSessionKey(serverId: string, agentId: string): string {
  return `${serverId}:${agentId}`;
}

interface SessionNoticeDismissalsState {
  /** Session key (server and agent) -> dismissed notice ids. Insertion order is age. */
  dismissed: Record<string, string[]>;
  dismiss: (sessionKey: string, noticeIds: string[]) => void;
}

const PersistedStateSchema = z.strictObject({
  dismissed: z.record(z.string(), z.array(z.string())).optional(),
});

export function addDismissals(
  dismissed: Record<string, string[]>,
  sessionKey: string,
  noticeIds: string[],
): Record<string, string[]> {
  const merged = Array.from(new Set([...(dismissed[sessionKey] ?? []), ...noticeIds]));
  const next: Record<string, string[]> = {};
  for (const [key, ids] of Object.entries(dismissed)) {
    if (key !== sessionKey) next[key] = ids;
  }
  next[sessionKey] = merged;
  const keys = Object.keys(next);
  for (const key of keys.slice(0, Math.max(0, keys.length - MAX_REMEMBERED_SESSIONS))) {
    delete next[key];
  }
  return next;
}

/** Banner dismissals, remembered per agent session so a reload does not bring them back. */
export const useSessionNoticeDismissalsStore = create<SessionNoticeDismissalsState>()(
  persist(
    (set) => ({
      dismissed: {},
      dismiss: (sessionKey, noticeIds) =>
        set((state) => ({ dismissed: addDismissals(state.dismissed, sessionKey, noticeIds) })),
    }),
    {
      name: "session-notice-dismissals",
      storage: createValidatedPersistStorage(AsyncStorage, PersistedStateSchema),
      partialize: (state) => ({ dismissed: state.dismissed }),
      version: 1,
    },
  ),
);
