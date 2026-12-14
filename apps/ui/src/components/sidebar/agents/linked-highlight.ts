import { create } from "zustand";

/**
 * The agent a hovered linked row stands for. A linked row is an agent listed in a workspace that
 * is not its own (under the agent that launched it), so hovering it lights up the agent's home
 * row: its agent row, or its workspace row when it is that workspace's only agent.
 */
interface LinkedHighlightState {
  /** Sidebar node key of the agent to light up. */
  key: string | null;
  setKey: (key: string | null) => void;
}

export const useLinkedHighlightStore = create<LinkedHighlightState>()((set) => ({
  key: null,
  setKey: (key) => set({ key }),
}));

export function useLinkedHighlighted(key: string | undefined): boolean {
  return useLinkedHighlightStore((state) => key !== undefined && state.key === key);
}
