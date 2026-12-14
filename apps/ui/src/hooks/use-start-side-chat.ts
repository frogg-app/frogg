import { useTranslation } from "react-i18next";
import type { ToastApi } from "@/components/toast-host";
import { queueDraftQuote } from "@/composer/quote/reply-bus";
import { useStableEvent } from "@/hooks/use-stable-event";
import { buildForkDraftSetup, type ForkAgentSource } from "@/hooks/use-fork-agent";
import { generateDraftId } from "@/stores/draft-keys";
import { navigateToWorkspace } from "@/stores/navigation-active-workspace-store";

export interface StartSideChatRequest {
  agent: ForkAgentSource;
  workspaceId: string;
  markdown: string;
}

/**
 * Opens a new agent draft tab in the same workspace, set up with the source
 * agent's provider, model, mode and directory (the same seed a fork uses), with
 * `markdown` waiting as a quote in its composer. Nothing is sent.
 */
export function useStartSideChat(input: {
  serverId: string;
  toast?: ToastApi | null;
}): (request: StartSideChatRequest) => void {
  const { serverId, toast } = input;
  const { t } = useTranslation();
  return useStableEvent(({ agent, workspaceId, markdown }: StartSideChatRequest) => {
    try {
      const draftId = generateDraftId();
      const setup = buildForkDraftSetup(agent);
      queueDraftQuote(serverId, draftId, markdown);
      navigateToWorkspace({
        serverId,
        workspaceId,
        target: setup ? { kind: "draft", draftId, setup } : { kind: "draft", draftId },
      });
    } catch (error) {
      console.error("[SideChat] Failed to open side chat:", error);
      toast?.error(t("agentStream.quoteReply.sideChatFailed"));
    }
  });
}
