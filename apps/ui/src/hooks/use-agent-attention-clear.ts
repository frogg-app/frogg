import { useCallback, useEffect, useState } from "react";
import { AppState } from "react-native";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { resolveAutoReadDelayMs, shouldClearAgentAttention } from "@/utils/agent-attention";
import { getIsAppActivelyVisible } from "@/utils/app-visibility";
import { isFocusFromPointer } from "@/utils/pointer-focus";
import { isWeb } from "@/constants/platform";
import { useAppSettings } from "@/hooks/use-settings";

const MESSAGE_INPUT_ROOT_SELECTOR = "[data-testid='message-input-root']";

type AttentionReason = "finished" | "error" | "permission" | null | undefined;

interface UseAgentAttentionClearParams {
  agentId: string | null | undefined;
  client: DaemonClient | null;
  isConnected: boolean;
  requiresAttention: boolean | null | undefined;
  attentionReason: AttentionReason;
  /** The agent's lifecycle status, to tell a finished run from a mark-as-unread. */
  status: string | null | undefined;
  isScreenFocused: boolean;
}

interface AgentAttentionClearController {
  clearOnInputFocus: () => void;
  clearOnPromptSend: () => void;
}

/**
 * Marks an agent read the way a mail client marks a message read: once it has stayed in view,
 * with the app in the foreground, for the read delay in settings (never, in manual mode), or as
 * soon as the user clicks into its input or sends it a prompt.
 */
export function useAgentAttentionClear({
  agentId,
  client,
  isConnected,
  requiresAttention,
  attentionReason,
  status,
  isScreenFocused,
}: UseAgentAttentionClearParams): AgentAttentionClearController {
  const [isAppVisible, setIsAppVisible] = useState<boolean>(() => getIsAppActivelyVisible());
  const { settings } = useAppSettings();
  const resolvedAgentId = agentId?.trim() ?? "";
  const isActivelyViewed = isScreenFocused && isAppVisible;

  // An agent that turns "ready to review" while it is open, without a run having just finished,
  // was marked unread, here or on another device. Viewing it must not undo that, so it is held
  // unread until the user switches away from it; switching to another app does not count.
  const [isUnreadHeld, setIsUnreadHeld] = useState(false);
  const [previous, setPrevious] = useState({ requiresAttention, status, isScreenFocused });
  if (
    previous.requiresAttention !== requiresAttention ||
    previous.status !== status ||
    previous.isScreenFocused !== isScreenFocused
  ) {
    const becameUnreadInView =
      !previous.requiresAttention &&
      Boolean(requiresAttention) &&
      previous.isScreenFocused &&
      previous.status !== "running" &&
      previous.status !== "initializing";
    const nextHeld =
      isScreenFocused && Boolean(requiresAttention) && (isUnreadHeld || becameUnreadInView);
    setPrevious({ requiresAttention, status, isScreenFocused });
    if (nextHeld !== isUnreadHeld) {
      setIsUnreadHeld(nextHeld);
    }
  }

  const clearAttention = useCallback(() => {
    if (!client || !resolvedAgentId) {
      return;
    }
    if (
      !shouldClearAgentAttention({
        agentId: resolvedAgentId,
        isConnected,
        requiresAttention,
        attentionReason,
      })
    ) {
      return;
    }
    client.clearAgentAttention(resolvedAgentId).catch(() => {});
  }, [attentionReason, client, isConnected, requiresAttention, resolvedAgentId]);

  useEffect(() => {
    const updateVisibility = () => {
      setIsAppVisible(getIsAppActivelyVisible());
    };

    const appStateSubscription = AppState.addEventListener("change", updateVisibility);

    if (isWeb && typeof document !== "undefined") {
      document.addEventListener("visibilitychange", updateVisibility);
      window.addEventListener("focus", updateVisibility);
      window.addEventListener("blur", updateVisibility);

      return () => {
        appStateSubscription.remove();
        document.removeEventListener("visibilitychange", updateVisibility);
        window.removeEventListener("focus", updateVisibility);
        window.removeEventListener("blur", updateVisibility);
      };
    }

    return () => {
      appStateSubscription.remove();
    };
  }, []);

  const autoReadDelayMs = resolveAutoReadDelayMs({
    mode: settings.sessionReadMode,
    delaySeconds: settings.sessionReadDelaySeconds,
    isActivelyViewed,
    isUnreadHeld,
  });
  const isAutoReadPending =
    autoReadDelayMs !== null &&
    shouldClearAgentAttention({
      agentId: resolvedAgentId,
      isConnected,
      requiresAttention,
      attentionReason,
    });

  // Restarts whenever the agent leaves view, its attention changes or the setting changes, so
  // the delay is always one unbroken stretch of viewing since the agent last needed review.
  useEffect(() => {
    if (!isAutoReadPending || autoReadDelayMs === null) {
      return;
    }
    const timer = setTimeout(() => {
      clearAttention();
    }, autoReadDelayMs);
    return () => clearTimeout(timer);
  }, [autoReadDelayMs, clearAttention, isAutoReadPending]);

  return {
    clearOnInputFocus: useCallback(() => {
      // Opening a session focuses its composer on its own; only a click into it counts.
      if (!isFocusFromPointer(MESSAGE_INPUT_ROOT_SELECTOR)) {
        return;
      }
      clearAttention();
    }, [clearAttention]),
    clearOnPromptSend: useCallback(() => {
      clearAttention();
    }, [clearAttention]),
  };
}
