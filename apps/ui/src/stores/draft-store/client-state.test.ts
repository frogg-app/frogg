import { describe, expect, it } from "vitest";
import type { StateStorage } from "zustand/middleware";
import { planClientStateImport } from "@frogg/protocol/client-state-migration";
import { createValidatedPersistStorage } from "@/storage/validated-persist-storage";
import { buildNewWorkspaceDraftKey, buildProjectNewWorkspaceDraftId } from "@/stores/draft-keys";
import { PersistedDraftStoreSchema } from "./migration";
import { DRAFT_STORE_VERSION } from "./state";

// The import runs in the desktop main process, away from this store. What it writes must pass
// the store's own strict schema: a value that fails it is deleted, whole, on the next launch.

const SOURCE = "srv_SOURCE000001";
const DESTINATION = "srv_DESTIN000002";
const KEY = "frogg-drafts";

/** A project's new-workspace draft key, built the way the app builds it. */
function projectDraftKey(serverId: string, projectId: string): string {
  return buildNewWorkspaceDraftKey(buildProjectNewWorkspaceDraftId({ serverId, projectId }));
}

function memoryStorage(
  initial: Record<string, string>,
): StateStorage & { values: Map<string, string> } {
  const values = new Map(Object.entries(initial));
  return {
    values,
    getItem: (name) => values.get(name) ?? null,
    setItem: (name, value) => {
      values.set(name, value);
    },
    removeItem: (name) => {
      values.delete(name);
    },
  };
}

const image = {
  kind: "image",
  metadata: {
    id: "att-1",
    mimeType: "image/png",
    storageType: "desktop-file",
    storageKey: "C:\\Users\\m\\AppData\\Roaming\\Acme Electron\\desktop-attachments\\a.png",
    createdAt: 1,
  },
};

describe("client state import into the draft store", () => {
  it("writes drafts the store's strict schema accepts, without the source's attachments", async () => {
    const source = JSON.stringify({
      state: {
        drafts: {
          [`agent:${SOURCE}:agent-moved`]: {
            input: { text: "unsent ✓", attachments: [image], cwd: "/home/u/.acme/worktrees/h/x" },
            lifecycle: "active",
            updatedAt: 1,
            version: 1,
          },
          [projectDraftKey(SOURCE, "prj_old")]: { input: { text: "new workspace" }, version: 1 },
        },
      },
      version: DRAFT_STORE_VERSION,
    });
    const destination = JSON.stringify({
      state: {
        drafts: { [`agent:${DESTINATION}:own`]: { input: { text: "beta's own" }, version: 1 } },
        createModalDraft: null,
      },
      version: DRAFT_STORE_VERSION,
    });
    // The source value itself is one the store accepts.
    const sourceStorage = memoryStorage({ [KEY]: source });
    expect(
      await createValidatedPersistStorage(sourceStorage, PersistedDraftStoreSchema).getItem(KEY),
    ).not.toBeNull();

    const plan = planClientStateImport({
      exported: {
        format: 1,
        channel: "stable",
        origin: "acme://app",
        prefix: "",
        exportedBy: "1.6.10-acme.4",
        mode: "profile-copy",
        entries: { [KEY]: source },
      },
      map: {
        format: 1,
        migrationId: "mig_test",
        from: { channel: "stable", serverId: SOURCE },
        to: { channel: "beta", serverId: DESTINATION },
        workspaceIds: [],
        agentIds: ["agent-moved"],
        projectIds: { prj_old: "prj_new" },
        paths: [{ from: "/home/u/.acme/worktrees/h/x", to: "/home/u/.acme-beta/worktrees/h/x" }],
      },
      ownChannel: "beta",
      ownBuild: "1.6.10-beta.39",
      destination: { [KEY]: destination },
    });
    expect(plan.applied).toEqual([KEY]);
    expect(plan.dropped.draftAttachments).toBe(1);

    const storage = memoryStorage({ [KEY]: plan.writes[KEY] as string });
    const restored = await createValidatedPersistStorage(
      storage,
      PersistedDraftStoreSchema,
    ).getItem(KEY);
    expect(storage.values.has(KEY)).toBe(true);
    expect(restored?.version).toBe(DRAFT_STORE_VERSION);
    expect(restored?.state.drafts).toEqual({
      [`agent:${DESTINATION}:own`]: { input: { text: "beta's own" }, version: 1 },
      [`agent:${DESTINATION}:agent-moved`]: {
        input: { text: "unsent ✓", cwd: "/home/u/.acme-beta/worktrees/h/x", attachments: [] },
        lifecycle: "active",
        updatedAt: 1,
        version: 1,
      },
      [projectDraftKey(DESTINATION, "prj_new")]: { input: { text: "new workspace" }, version: 1 },
    });
  });
});
