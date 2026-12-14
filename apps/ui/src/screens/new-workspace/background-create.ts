import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import type { AgentSessionConfig } from "@frogg/protocol/agent-types";
import {
  buildDraftWorkspaceAttachmentScopeKey,
  useWorkspaceAttachmentsStore,
} from "@/attachments/workspace-attachments-store";
import type { ForkSource } from "@/composer/draft/fork-preview";
import { useSessionStore } from "@/stores/session-store";
import { useWorkspaceDraftSubmissionStore } from "@/stores/workspace-draft-submission-store";
import { generateMessageId } from "@/types/stream";
import { normalizeAgentSnapshot } from "@/utils/agent-snapshots";
import { encodeImages } from "@/utils/encode-images";
import { applyLegacyDaemonWorkspaceOwnership } from "@/workspace/legacy-daemon-workspaces";

type CreateAgentOptions = Parameters<DaemonClient["createAgent"]>[0];

/**
 * Starts a new workspace's first agent when the user has left the draft that
 * asked for it. Unlike the draft-tab hand-off this never navigates: the agent
 * just appears in the sidebar, and the draft is cleared so it does not linger.
 */
export async function createWorkspaceAgentInBackground(input: {
  client: Pick<DaemonClient, "createAgent">;
  serverId: string;
  draftId: string;
  workspaceId: string;
  config: AgentSessionConfig;
  text: string;
  images: Parameters<typeof encodeImages>[0];
  attachments: NonNullable<CreateAgentOptions["attachments"]>;
  forkSource?: ForkSource;
  clearDraft: (lifecycle: "sent" | "abandoned") => void;
}): Promise<void> {
  const { client, serverId, draftId } = input;
  const text = input.text.trim();
  const images = await encodeImages(input.images);
  const agent = await client.createAgent({
    config: input.config,
    workspaceId: input.workspaceId,
    ...(text ? { initialPrompt: text } : {}),
    clientMessageId: generateMessageId(),
    ...(images && images.length > 0 ? { images } : {}),
    ...(input.attachments.length > 0 ? { attachments: input.attachments } : {}),
    // COMPAT(agentForkTimelineSeed): callers only pass it when the daemon advertises it.
    ...(input.forkSource ? { forkSource: input.forkSource } : {}),
  });
  useSessionStore.getState().setAgents(serverId, (prev) => {
    const next = new Map(prev);
    next.set(
      agent.id,
      applyLegacyDaemonWorkspaceOwnership({
        serverId,
        agent: normalizeAgentSnapshot(agent, serverId),
      }),
    );
    return next;
  });
  useWorkspaceAttachmentsStore
    .getState()
    .clearWorkspaceAttachments({ scopeKey: buildDraftWorkspaceAttachmentScopeKey(draftId) });
  useWorkspaceDraftSubmissionStore.getState().clearDraftSetup({ draftId });
  input.clearDraft("sent");
}
