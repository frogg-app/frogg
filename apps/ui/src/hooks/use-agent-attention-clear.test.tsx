/**
 * @vitest-environment jsdom
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DaemonClient } from "@frogg/client/internal/daemon-client";
import { useAgentAttentionClear } from "./use-agent-attention-clear";

const settings = vi.hoisted(() => ({
  sessionReadMode: "automatic" as "automatic" | "manual",
  sessionReadDelaySeconds: 5,
}));

const appState = vi.hoisted(() => ({
  visible: true,
  listeners: new Set<() => void>(),
}));

vi.mock("react-native", () => ({
  AppState: {
    addEventListener: (_event: string, listener: () => void) => {
      appState.listeners.add(listener);
      return { remove: () => appState.listeners.delete(listener) };
    },
  },
}));
vi.mock("@/constants/platform", () => ({ isWeb: false }));
vi.mock("@/utils/app-visibility", () => ({
  getIsAppActivelyVisible: () => appState.visible,
}));
vi.mock("@/hooks/use-settings", () => ({ useAppSettings: () => ({ settings }) }));

function setAppVisible(visible: boolean) {
  appState.visible = visible;
  for (const listener of appState.listeners) {
    listener();
  }
}

interface Props {
  isScreenFocused: boolean;
  requiresAttention: boolean;
  status?: string;
}

function renderAttention(initial: Props) {
  const clearAgentAttention = vi.fn().mockResolvedValue(undefined);
  const client = { clearAgentAttention } as unknown as DaemonClient;
  const hook = renderHook(
    (props: Props) =>
      useAgentAttentionClear({
        agentId: "agent-1",
        client,
        isConnected: true,
        requiresAttention: props.requiresAttention,
        attentionReason: props.requiresAttention ? "finished" : null,
        status: props.status ?? "idle",
        isScreenFocused: props.isScreenFocused,
      }),
    { initialProps: initial },
  );
  return { ...hook, clearAgentAttention };
}

describe("useAgentAttentionClear", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    settings.sessionReadMode = "automatic";
    settings.sessionReadDelaySeconds = 5;
  });

  afterEach(() => {
    vi.useRealTimers();
    appState.visible = true;
  });

  it("marks read only after the agent has stayed in view for the delay", () => {
    const { clearAgentAttention } = renderAttention({
      isScreenFocused: true,
      requiresAttention: true,
    });

    act(() => vi.advanceTimersByTime(4_999));
    expect(clearAgentAttention).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(1));
    expect(clearAgentAttention).toHaveBeenCalledWith("agent-1");
  });

  it("leaves it unread when the agent is left before the delay, and does not count the glance", () => {
    const { clearAgentAttention, rerender } = renderAttention({
      isScreenFocused: true,
      requiresAttention: true,
    });

    act(() => vi.advanceTimersByTime(3_000));
    rerender({ isScreenFocused: false, requiresAttention: true });
    act(() => vi.advanceTimersByTime(10_000));
    expect(clearAgentAttention).not.toHaveBeenCalled();

    rerender({ isScreenFocused: true, requiresAttention: true });
    act(() => vi.advanceTimersByTime(4_999));
    expect(clearAgentAttention).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(1));
    expect(clearAgentAttention).toHaveBeenCalledTimes(1);
  });

  it("starts the delay when the agent finishes a run while already in view", () => {
    const { clearAgentAttention, rerender } = renderAttention({
      isScreenFocused: true,
      requiresAttention: false,
      status: "running",
    });

    act(() => vi.advanceTimersByTime(10_000));
    rerender({ isScreenFocused: true, requiresAttention: true, status: "idle" });
    act(() => vi.advanceTimersByTime(4_999));
    expect(clearAgentAttention).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(1));
    expect(clearAgentAttention).toHaveBeenCalledTimes(1);
  });

  it("never marks read by viewing in manual mode, but sending a prompt still does", () => {
    settings.sessionReadMode = "manual";
    const { clearAgentAttention, result } = renderAttention({
      isScreenFocused: true,
      requiresAttention: true,
    });

    act(() => vi.advanceTimersByTime(60_000));
    expect(clearAgentAttention).not.toHaveBeenCalled();

    result.current.clearOnPromptSend();
    expect(clearAgentAttention).toHaveBeenCalledWith("agent-1");
  });

  it("keeps an agent marked unread while in view (here or on another device) until it is left", () => {
    const { clearAgentAttention, rerender } = renderAttention({
      isScreenFocused: true,
      requiresAttention: false,
    });

    rerender({ isScreenFocused: true, requiresAttention: true });
    act(() => vi.advanceTimersByTime(60_000));
    expect(clearAgentAttention).not.toHaveBeenCalled();

    rerender({ isScreenFocused: false, requiresAttention: true });
    rerender({ isScreenFocused: true, requiresAttention: true });
    act(() => vi.advanceTimersByTime(5_000));
    expect(clearAgentAttention).toHaveBeenCalledTimes(1);
  });

  it("keeps that hold across switching to another app and back", () => {
    const { clearAgentAttention, rerender } = renderAttention({
      isScreenFocused: true,
      requiresAttention: false,
    });

    rerender({ isScreenFocused: true, requiresAttention: true });
    act(() => setAppVisible(false));
    act(() => vi.advanceTimersByTime(1_000));
    act(() => setAppVisible(true));
    act(() => vi.advanceTimersByTime(60_000));
    expect(clearAgentAttention).not.toHaveBeenCalled();
  });

  it("does not count time spent in another app towards the delay", () => {
    const { clearAgentAttention } = renderAttention({
      isScreenFocused: true,
      requiresAttention: true,
    });

    act(() => setAppVisible(false));
    act(() => vi.advanceTimersByTime(60_000));
    expect(clearAgentAttention).not.toHaveBeenCalled();
    act(() => setAppVisible(true));
    act(() => vi.advanceTimersByTime(5_000));
    expect(clearAgentAttention).toHaveBeenCalledTimes(1);
  });
});
