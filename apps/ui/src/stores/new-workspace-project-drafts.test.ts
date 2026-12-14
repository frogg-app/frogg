import { beforeEach, describe, expect, it } from "vitest";
import {
  buildDraftWorkspaceAttachmentScopeKey,
  useWorkspaceAttachmentsStore,
} from "@/attachments/workspace-attachments-store";
import { buildNewWorkspaceDraftKey } from "@/stores/draft-keys";
import { useDraftStore } from "@/stores/draft-store";
import { buildNewWorkspaceRoute } from "@/utils/host-routes";

/**
 * The project-scoped `New workspace` entry points name no draft, so the route
 * builder derives one from the project. These tests drive the same path the
 * sidebar does: build the route, read `draftId` back off it the way the `/new`
 * route does, and check what the screen's draft and attachment seams then see.
 */
function openNewWorkspace(options: { serverId?: string; projectId?: string } = {}): {
  draftId: string | undefined;
  draftKey: string;
  attachmentScopeKey: string;
} {
  const route = buildNewWorkspaceRoute(options);
  const params = new URL(route, "https://app.invalid").searchParams;
  const draftId = params.get("draftId") ?? undefined;
  return {
    draftId,
    draftKey: buildNewWorkspaceDraftKey(draftId),
    // Mirrors useDraftWorkspaceAttachmentScopeKey: no draft id, no draft scope.
    attachmentScopeKey: draftId ? buildDraftWorkspaceAttachmentScopeKey(draftId) : "",
  };
}

const PROJECT_A = { serverId: "local", projectId: "project-a" };
const PROJECT_B = { serverId: "local", projectId: "project-b" };

beforeEach(() => {
  useDraftStore.setState({ drafts: {} });
  useWorkspaceAttachmentsStore.setState({ attachmentsByScope: {} });
});

describe("project-scoped new-workspace drafts", () => {
  it("keeps prompts in two projects independent", () => {
    const projectA = openNewWorkspace(PROJECT_A);
    const projectB = openNewWorkspace(PROJECT_B);

    useDraftStore.getState().saveDraftInput({
      draftKey: projectA.draftKey,
      draft: { text: "ship the release notes", attachments: [] },
    });
    useDraftStore.getState().saveDraftInput({
      draftKey: projectB.draftKey,
      draft: { text: "fix the flaky timer test", attachments: [] },
    });

    expect(projectA.draftKey).not.toBe(projectB.draftKey);
    expect(useDraftStore.getState().getDraftInput(projectA.draftKey)?.text).toBe(
      "ship the release notes",
    );
    expect(useDraftStore.getState().getDraftInput(projectB.draftKey)?.text).toBe(
      "fix the flaky timer test",
    );
  });

  it("resumes the same project's draft on a later visit", () => {
    useDraftStore.getState().saveDraftInput({
      draftKey: openNewWorkspace(PROJECT_A).draftKey,
      draft: { text: "half a thought", attachments: [] },
    });

    // Visit project B in between, then come back to A.
    openNewWorkspace(PROJECT_B);
    const returned = openNewWorkspace(PROJECT_A);

    expect(useDraftStore.getState().getDraftInput(returned.draftKey)?.text).toBe("half a thought");
  });

  it("scopes attachments per project instead of sharing one scope", () => {
    const projectA = openNewWorkspace(PROJECT_A);
    const projectB = openNewWorkspace(PROJECT_B);

    expect(projectA.attachmentScopeKey).not.toBe("");
    expect(projectA.attachmentScopeKey).not.toBe(projectB.attachmentScopeKey);

    useWorkspaceAttachmentsStore.getState().setWorkspaceAttachments({
      scopeKey: projectA.attachmentScopeKey,
      attachments: [
        {
          kind: "chat_history",
          id: "history-a",
          attachment: { type: "text", mimeType: "text/plain", text: "earlier conversation" },
          source: { serverId: "local", agentId: "agent-a" },
        },
      ],
    });

    expect(
      useWorkspaceAttachmentsStore.getState().attachmentsByScope[projectB.attachmentScopeKey],
    ).toBeUndefined();
    expect(
      useWorkspaceAttachmentsStore.getState().attachmentsByScope[projectA.attachmentScopeKey],
    ).toHaveLength(1);
  });

  it("holds a draft started before a project is picked on the shared key", () => {
    const noProject = openNewWorkspace({ serverId: "local" });

    expect(noProject.draftId).toBeUndefined();
    expect(noProject.draftKey).toBe("new-workspace");
    // Picking a project happens inside the screen without navigating, so the
    // key does not move and the typed prompt is not dropped at that moment.
    expect(openNewWorkspace().draftKey).toBe(noProject.draftKey);
  });

  it("leaves a draft saved under the pre-upgrade shared key readable", () => {
    // Before this change every project-scoped draft landed on "new-workspace".
    useDraftStore.getState().saveDraftInput({
      draftKey: "new-workspace",
      draft: { text: "written before the upgrade", attachments: [] },
    });

    // Still exactly where the no-project new-workspace screen looks for it.
    expect(useDraftStore.getState().getDraftInput(openNewWorkspace().draftKey)?.text).toBe(
      "written before the upgrade",
    );
  });
});
