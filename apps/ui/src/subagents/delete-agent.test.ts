import { describe, expect, it, vi } from "vitest";
import { WorktreesAtRiskError } from "@frogg/client/internal/daemon-client";
import type { ProviderSnapshotEntry } from "@frogg/protocol/agent-types";
import { canDeleteAgent, requestDeleteAgent, resolveDeleteAgentDialog } from "./delete-agent";

const entries = [
  { provider: "claude", status: "ready", enabled: true, supportsSessionDelete: true },
  { provider: "codex", status: "ready", enabled: true },
] as ProviderSnapshotEntry[];

describe("canDeleteAgent", () => {
  it("offers Delete only for providers that can delete, on daemons that support it", () => {
    expect(
      canDeleteAgent({ daemonSupportsDelete: true, provider: "claude", snapshotEntries: entries }),
    ).toBe(true);
    expect(
      canDeleteAgent({ daemonSupportsDelete: true, provider: "codex", snapshotEntries: entries }),
    ).toBe(false);
    expect(
      canDeleteAgent({ daemonSupportsDelete: false, provider: "claude", snapshotEntries: entries }),
    ).toBe(false);
    expect(
      canDeleteAgent({
        daemonSupportsDelete: true,
        provider: "claude",
        snapshotEntries: undefined,
      }),
    ).toBe(false);
  });
});

describe("requestDeleteAgent", () => {
  it("asks a destructive confirmation naming the agent and its provider", () => {
    const dialog = resolveDeleteAgentDialog({ title: "Fix login", providerLabel: "Claude" });
    expect(dialog.destructive).toBe(true);
    expect(dialog.title).toContain("Fix login");
    expect(dialog.message).toContain("Claude");
  });

  it("quotes the conversation's name, and not the unnamed fallback", () => {
    expect(
      resolveDeleteAgentDialog({
        title: "Have a look at the attached file. Tell me about the format a",
        providerLabel: "Claude",
      }).title,
    ).toBe('Delete "Have a look at the attached file. Tell me about the format a"?');
    expect(resolveDeleteAgentDialog({ title: "  ", providerLabel: "Claude" }).title).toBe(
      "Delete this agent?",
    );
  });

  it("deletes nothing when the confirmation is declined", async () => {
    const deleteAgent = vi.fn(async () => ({ gaps: [] }));
    await requestDeleteAgent(
      { agentId: "a-1", title: "Fix login", providerLabel: "Claude" },
      {
        confirm: async () => ({ confirmed: false, optionChecked: false }),
        deleteAgent,
        reportError: vi.fn(),
        reportGaps: vi.fn(),
      },
    );
    expect(deleteAgent).not.toHaveBeenCalled();
  });

  it("deletes after confirmation and reports a failure", async () => {
    const failure = new Error("No Claude transcript");
    const reportError = vi.fn();
    const deleteAgent = vi.fn(async () => {
      throw failure;
    });
    await requestDeleteAgent(
      { agentId: "a-1", title: null, providerLabel: "Claude" },
      {
        confirm: async () => ({ confirmed: true, optionChecked: false }),
        deleteAgent,
        reportError,
        reportGaps: vi.fn(),
      },
    );
    expect(deleteAgent).toHaveBeenCalledWith("a-1", {
      forceWorktrees: false,
      deleteBranches: false,
    });
    expect(reportError).toHaveBeenCalledWith(failure);
  });

  it("reports what the delete had to leave behind", async () => {
    const reportGaps = vi.fn();
    await requestDeleteAgent(
      { agentId: "a-1", title: "Fix login", providerLabel: "Claude" },
      {
        confirm: async () => ({ confirmed: true, optionChecked: false }),
        deleteAgent: async () => ({ gaps: ["Claude account folder /x is missing."] }),
        reportError: vi.fn(),
        reportGaps,
      },
    );
    expect(reportGaps).toHaveBeenCalledWith(
      "Deleted, but not everything could be removed: Claude account folder /x is missing.",
    );
  });
});

describe("requestDeleteAgent with the daemon's inspect", () => {
  const inspect = {
    requestId: "r-1",
    agentId: "a-1",
    worktreesAtRisk: [
      {
        agentId: "a-1",
        path: "/repo/.claude/worktrees/fix",
        branch: "fix",
        reasons: ["uncommitted_changes", "locked", "something_new"],
      },
    ],
    branches: [
      { name: "fix", uniqueCommitCount: 2 },
      { name: "shared", uniqueCommitCount: 0, usedBy: ["session ws-2"] },
    ],
    error: null,
  };

  it("lists what goes and what stays, and offers only the branches nothing else uses", () => {
    const dialog = resolveDeleteAgentDialog({
      title: "Fix",
      providerLabel: "Claude",
      inspect: {
        ...inspect,
        worktrees: [
          ...inspect.worktreesAtRisk,
          { agentId: "a-1", path: "/repo/.claude/worktrees/clean", branch: null, reasons: [] },
        ],
        keptWorktrees: [{ path: "/repo/.claude/worktrees/shared", usedBy: ["agent a-9"] }],
      },
    });
    const [intro, ...lists] = dialog.message.split("\n\n");
    expect(intro).toContain('permanently deletes its conversation from "Claude" and from');
    expect(lists).toEqual([
      "Worktrees to keep:\n• /repo/.claude/worktrees/shared — Still used by agent a-9",
      [
        "Worktrees to remove (work may be lost):",
        "• /repo/.claude/worktrees/fix (made by agent a-1) — Uncommitted changes, Locked, Work at risk",
        "• /repo/.claude/worktrees/clean (made by agent a-1)",
      ].join("\n"),
      "Branches to keep:\n• shared — Still used by session ws-2",
      "Branches to delete (optional):\n• fix — 2 commits only on this branch",
    ]);
    expect(dialog.option).toEqual({
      label: "Delete branches",
      warning: "2 commits that no other branch, tag or remote has will be lost.",
    });
  });

  it("shows no branch option when no branch can be deleted", () => {
    const noBranches = resolveDeleteAgentDialog({
      title: "Fix",
      providerLabel: "Claude",
      inspect: { ...inspect, branches: [] },
    });
    expect(noBranches.option).toBeUndefined();
    expect(noBranches.message).not.toContain("Branches to");
    const allInUse = resolveDeleteAgentDialog({
      title: "Fix",
      providerLabel: "Claude",
      inspect: { ...inspect, branches: [{ name: "shared", uniqueCommitCount: 0, usedBy: ["x"] }] },
    });
    expect(allInUse.option).toBeUndefined();
    expect(allInUse.message).toContain("Branches to keep:");
    expect(
      resolveDeleteAgentDialog({ title: "Fix", providerLabel: "Claude" }).option,
    ).toBeUndefined();
  });

  it("says how many attached files the agent delete removes", () => {
    const dialog = resolveDeleteAgentDialog({
      title: "Fix",
      providerLabel: "Claude",
      inspect: { ...inspect, uploadCount: 2 },
    });
    expect(dialog.message.split("\n\n")[0]).toMatch(
      /from "Claude" and from \S+\. It also deletes 2 attached files that nothing else uses\. This cannot be undone\.$/,
    );
  });

  it("explains a refusal for worktrees that started holding work after the dialog", async () => {
    const reportError = vi.fn();
    await requestDeleteAgent(
      { agentId: "a-1", title: "Fix", providerLabel: "Claude" },
      {
        inspect: async () => inspect,
        confirm: async () => ({ confirmed: true, optionChecked: false }),
        deleteAgent: async () => {
          throw new WorktreesAtRiskError("Nothing was deleted: …", [
            { agentId: "a-1", agentTitle: "Fix", path: "/wt/new", branch: null, reasons: [] },
          ]);
        },
        reportError,
        reportGaps: vi.fn(),
      },
    );
    expect(reportError).toHaveBeenCalledWith(
      new Error(
        'Nothing was deleted. These worktrees started holding work after you confirmed: /wt/new (made by "Fix"). Delete again to review them.',
      ),
    );
  });

  it("confirming deletes the listed worktrees, and branches only when opted in", async () => {
    const deleteAgent = vi.fn(async () => ({ gaps: [] }));
    await requestDeleteAgent(
      { agentId: "a-1", title: "Fix", providerLabel: "Claude" },
      {
        inspect: async () => inspect,
        confirm: async () => ({ confirmed: true, optionChecked: true }),
        deleteAgent,
        reportError: vi.fn(),
        reportGaps: vi.fn(),
      },
    );
    expect(deleteAgent).toHaveBeenCalledWith("a-1", {
      forceWorktrees: true,
      deleteBranches: true,
    });
  });

  it("asks nothing and deletes nothing when the inspect fails", async () => {
    const confirm = vi.fn();
    const deleteAgent = vi.fn();
    const reportError = vi.fn();
    await requestDeleteAgent(
      { agentId: "a-1", title: "Fix", providerLabel: "Claude" },
      {
        inspect: async () => ({ ...inspect, error: "git failed" }),
        confirm,
        deleteAgent,
        reportError,
        reportGaps: vi.fn(),
      },
    );
    expect(confirm).not.toHaveBeenCalled();
    expect(deleteAgent).not.toHaveBeenCalled();
    expect(reportError).toHaveBeenCalledWith(new Error("git failed"));
  });
});
