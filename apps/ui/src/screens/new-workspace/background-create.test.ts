import { afterEach, describe, expect, it, vi } from "vitest";
import { useSessionStore } from "@/stores/session-store";
import { createWorkspaceAgentInBackground } from "./background-create";

function baseInput(createAgent: (options: unknown) => Promise<unknown>) {
  return {
    client: { createAgent } as never,
    serverId: "host",
    draftId: "draft-1",
    workspaceId: "ws-1",
    config: { provider: "claude", cwd: "/work/ws-1" } as never,
    text: "  hello  ",
    images: [],
    attachments: [],
    clearDraft: vi.fn(),
  };
}

describe("createWorkspaceAgentInBackground", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("starts the agent and clears the draft without navigating", async () => {
    const setAgents = vi.fn();
    vi.spyOn(useSessionStore, "getState").mockReturnValue({ setAgents } as never);
    const createAgent = vi.fn(async () => ({ id: "agent-1" }));
    const input = baseInput(createAgent);
    await createWorkspaceAgentInBackground(input);
    expect(createAgent).toHaveBeenCalledWith(
      expect.objectContaining({
        workspaceId: "ws-1",
        initialPrompt: "hello",
        config: { provider: "claude", cwd: "/work/ws-1" },
      }),
    );
    expect(setAgents).toHaveBeenCalledWith("host", expect.any(Function));
    expect(input.clearDraft).toHaveBeenCalledWith("sent");
  });

  it("keeps the draft when creation fails", async () => {
    const input = baseInput(async () => Promise.reject(new Error("boom")));
    await expect(createWorkspaceAgentInBackground(input)).rejects.toThrow("boom");
    expect(input.clearDraft).not.toHaveBeenCalled();
  });
});
