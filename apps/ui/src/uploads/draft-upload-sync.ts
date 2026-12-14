import AsyncStorage from "@/storage/brand-storage";
import { flushDraftPersistStorage, useDraftStore } from "@/stores/draft-store";
import { useSessionStore } from "@/stores/session-store";

/** The draft store's persisted key (see stores/draft-store `name`). */
export const DRAFT_STORAGE_NAME = "frogg-drafts";

const SYNC_DEBOUNCE_MS = 3_000;

/** Every `uploaded_file` id anywhere in a persisted draft value, whatever its format version. */
export function collectUploadedFileIds(value: unknown): string[] {
  const ids = new Set<string>();
  const visit = (node: unknown): void => {
    if (Array.isArray(node)) {
      for (const item of node) visit(item);
      return;
    }
    if (!node || typeof node !== "object") return;
    const record = node as Record<string, unknown>;
    if (record.type === "uploaded_file" && typeof record.id === "string") ids.add(record.id);
    for (const child of Object.values(record)) visit(child);
  };
  visit(value);
  return [...ids];
}

export interface DraftUploadSyncDeps {
  /** Writes this tab's pending draft changes to durable storage. */
  flush: () => Promise<void>;
  /** The raw persisted drafts, shared by every tab and window of this install. */
  readRaw: () => Promise<string | null>;
  /** Whether this tab has loaded the persisted drafts into memory. */
  hasHydrated: () => boolean;
  /** Upload ids the drafts in this tab's memory hold. */
  memoryUploadIds: () => string[];
}

/**
 * The upload ids this install's drafts hold, read from durable storage, never one tab's
 * memory: another tab may have attached or removed files this tab has not seen. Null when the
 * answer cannot be trusted, and then nothing is sent, because the host would release whatever
 * the list leaves out:
 * - before this tab has hydrated (an empty store is "not loaded yet", not "no drafts");
 * - when the stored value does not parse;
 * - when storage is empty but this tab's memory still holds uploads.
 */
export async function readDurableDraftUploadIds(
  deps: DraftUploadSyncDeps,
): Promise<string[] | null> {
  if (!deps.hasHydrated()) return null;
  await deps.flush();
  const raw = await deps.readRaw();
  if (raw === null) {
    return deps.memoryUploadIds().length > 0 ? null : [];
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  return collectUploadedFileIds((parsed as { state?: unknown } | null)?.state ?? null);
}

export interface DraftUploadHost {
  serverId: string;
  syncUploadDrafts: (uploadIds: string[]) => Promise<{ error: string | null }>;
}

/** Tells every host that tracks draft uploads exactly which uploads this install's drafts hold. */
export async function syncDraftUploads(
  deps: DraftUploadSyncDeps,
  hosts: readonly DraftUploadHost[],
): Promise<void> {
  if (hosts.length === 0) return;
  const uploadIds = await readDurableDraftUploadIds(deps);
  if (uploadIds === null) return;
  await Promise.all(
    hosts.map(async (host) => {
      try {
        const result = await host.syncUploadDrafts(uploadIds);
        if (result.error) {
          console.warn("[DraftUploadSync] Host refused draft uploads", host.serverId, result.error);
        }
      } catch (error) {
        console.warn("[DraftUploadSync] Failed to sync draft uploads", host.serverId, error);
      }
    }),
  );
}

function liveDeps(): DraftUploadSyncDeps {
  return {
    flush: flushDraftPersistStorage,
    readRaw: () => AsyncStorage.getItem(DRAFT_STORAGE_NAME),
    hasHydrated: () => useDraftStore.persist.hasHydrated(),
    memoryUploadIds: () => {
      const { drafts, createModalDraft } = useDraftStore.getState();
      return collectUploadedFileIds({ drafts, createModalDraft });
    },
  };
}

function connectedHosts(): DraftUploadHost[] {
  const hosts: DraftUploadHost[] = [];
  for (const [serverId, session] of Object.entries(useSessionStore.getState().sessions)) {
    const client = session?.client;
    if (!client || session.serverInfo?.features?.uploadDraftClaims !== true) continue;
    hosts.push({ serverId, syncUploadDrafts: (ids) => client.syncUploadDrafts(ids) });
  }
  return hosts;
}

/** How many drafts in this tab's memory hold an upload. */
export function countDraftsHoldingUpload(
  uploadId: string,
  drafts: Record<string, unknown> = useDraftStore.getState().drafts,
): number {
  return Object.values(drafts).filter((draft) => collectUploadedFileIds(draft).includes(uploadId))
    .length;
}

/**
 * A file attachment was removed from a composer. Release it now when at most the composer's
 * own draft holds it, so a file attached and removed before the next sync does not stay
 * claimed; when another draft holds it too, the next sync decides.
 */
export function releaseRemovedDraftUpload(serverId: string, uploadId: string): void {
  const session = useSessionStore.getState().sessions[serverId];
  const client = session?.client;
  if (!client || session.serverInfo?.features?.uploadDraftClaims !== true) return;
  if (countDraftsHoldingUpload(uploadId) > 1) return;
  void (async () => {
    try {
      const result = await client.releaseUploadDrafts([uploadId]);
      if (result.error) console.warn("[DraftUploadSync] Release refused", result.error);
    } catch (error) {
      console.warn("[DraftUploadSync] Failed to release upload", error);
    }
  })();
}

/**
 * COMPAT(uploadDraftClaims): keeps each host's record of this install's draft uploads current.
 * Syncs once the drafts have loaded, a few seconds after any draft change, and whenever a
 * host connects or reconnects. Returns a function that stops it.
 */
export function startDraftUploadSync(): () => void {
  let timer: ReturnType<typeof setTimeout> | null = null;
  const schedule = (delayMs: number) => {
    if (timer !== null) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      void syncDraftUploads(liveDeps(), connectedHosts());
    }, delayMs);
  };

  const unsubscribeDrafts = useDraftStore.subscribe(() => schedule(SYNC_DEBOUNCE_MS));
  const unsubscribeHydration = useDraftStore.persist.onFinishHydration(() => schedule(0));

  let syncedClients = new Set<unknown>();
  const unsubscribeSessions = useSessionStore.subscribe((state) => {
    const clients = new Set<unknown>();
    for (const session of Object.values(state.sessions)) {
      if (session?.client && session.serverInfo?.features?.uploadDraftClaims === true) {
        clients.add(session.client);
      }
    }
    const connectedNew = [...clients].some((client) => !syncedClients.has(client));
    syncedClients = clients;
    if (connectedNew) schedule(500);
  });

  if (useDraftStore.persist.hasHydrated()) schedule(0);

  return () => {
    if (timer !== null) clearTimeout(timer);
    unsubscribeDrafts();
    unsubscribeHydration();
    unsubscribeSessions();
  };
}
