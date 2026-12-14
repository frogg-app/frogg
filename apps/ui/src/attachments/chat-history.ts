import type { AgentAttachment } from "@frogg/protocol/messages";
import type { ChatHistoryContextAttachment } from "@/attachments/types";

/**
 * Fork context: the source conversation sent to the new agent. The UI shows
 * the forked history as the conversation itself, so this attachment is never
 * rendered as a pill.
 */
export function isChatHistoryTextAttachment(attachment: AgentAttachment): boolean {
  return attachment.type === "text" && attachment.contextKind === "chat_history";
}

export function withoutChatHistoryTextAttachments(
  attachments: readonly AgentAttachment[],
): AgentAttachment[] {
  return attachments.filter((attachment) => !isChatHistoryTextAttachment(attachment));
}

/** The composer-side fork context attachment; its pill is hidden while it is still sent. */
export function isChatHistoryComposerAttachment(
  attachment: unknown,
): attachment is ChatHistoryContextAttachment {
  return (
    typeof attachment === "object" &&
    attachment !== null &&
    (attachment as { kind?: unknown }).kind === "chat_history"
  );
}
