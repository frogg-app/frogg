import { describe, expect, it } from "vitest";
import { toSessionId, toSubagentSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import type { ProviderSubagentDescriptorPayload } from "@frogg/protocol/messages";
import type { Agent, WorkspaceDescriptor } from "@/stores/session-store";
import { providerSubagentKey } from "@/subagents/provider-store";
import {
  buildSessionLinkIndex,
  findComposerSessionLink,
  findSessionLinkMentions,
  findUnresolvedShortIds,
  toLookedUpSessionLinkTarget,
  hasSessionLinkCandidate,
  resolveSessionLink,
} from "./index";

const AGENT_ID = "3f2a9c1e-4b5d-4e6f-8a7b-9c0d1e2f3a4b";
const OTHER_AGENT_ID = "7d1e2f3a-0000-4000-8000-000000000001";

function workspace(id: string): WorkspaceDescriptor {
  return {
    id,
    projectId: "p1",
    projectDisplayName: "frogg",
    projectCustomName: null,
    projectRootPath: "/repo",
    workspaceDirectory: "/repo",
    projectKind: "git",
    workspaceKind: "worktree",
    name: "feature-x",
    title: "Feature X",
    status: "running",
    statusEnteredAt: null,
    archivingAt: null,
    diffStat: null,
    scripts: [],
    gitRuntime: { currentBranch: "feature/x" },
  } as unknown as WorkspaceDescriptor;
}

function agent(id: string, workspaceId: string): Agent {
  return {
    id,
    serverId: "srv",
    workspaceId,
    title: "Fix the sidebar",
    status: "idle",
    pendingPermissions: [],
    requiresAttention: false,
    labels: {},
  } as unknown as Agent;
}

const descriptor = {
  id: "sub-1",
  parentAgentId: AGENT_ID,
  provider: "claude",
  title: "Explore",
  status: "running",
  createdAt: new Date(0).toISOString(),
} as unknown as ProviderSubagentDescriptorPayload;

const index = buildSessionLinkIndex({
  hosts: [
    {
      serverId: "srv",
      workspaces: new Map([["ws-1", workspace("ws-1")]]),
      agents: new Map([
        [AGENT_ID, agent(AGENT_ID, "ws-1")],
        [OTHER_AGENT_ID, agent(OTHER_AGENT_ID, "ws-1")],
      ]),
    },
  ],
  descriptors: new Map([[providerSubagentKey("srv", AGENT_ID, "sub-1"), descriptor]]),
});

const workspaceSessionId = toSessionId("ws-1");
const agentSessionId = toSessionId(AGENT_ID);

describe("session links", () => {
  it("resolves a workspace's w_ ID, in any case, and its legacy s_ ID", () => {
    const workspaceShortId = toWorkspaceShortId("ws-1");
    expect(resolveSessionLink(index, workspaceShortId)).toMatchObject({
      kind: "workspace",
      sessionId: workspaceShortId,
    });
    expect(resolveSessionLink(index, workspaceShortId.toLowerCase())).toMatchObject({
      kind: "workspace",
    });
    expect(findSessionLinkMentions(`in ${workspaceShortId}.`, index)).toHaveLength(1);
    expect(findSessionLinkMentions(`x${workspaceShortId}`, index)).toEqual([]);
  });

  it("resolves workspace, agent and provider-subagent session IDs", () => {
    expect(resolveSessionLink(index, workspaceSessionId)).toMatchObject({
      kind: "workspace",
      workspaceId: "ws-1",
      nodeKey: null,
      title: "Feature X",
      projectName: "frogg",
      branch: "feature/x",
      status: "running",
    });
    expect(resolveSessionLink(index, agentSessionId)).toMatchObject({
      kind: "agent",
      agentId: AGENT_ID,
      nodeKey: `srv\0agent\0${AGENT_ID}`,
    });
    expect(resolveSessionLink(index, toSubagentSessionId(AGENT_ID, "sub-1"))).toMatchObject({
      kind: "provider-subagent",
      subagentId: "sub-1",
      nodeKey: `srv\0provider\0${AGENT_ID}\0sub-1`,
    });
  });

  it("resolves wrong-case session IDs and Crockford look-alikes", () => {
    const lower = agentSessionId.toLowerCase();
    expect(resolveSessionLink(index, lower)?.agentId).toBe(AGENT_ID);
    const mangled = agentSessionId.replace(/0/g, "o").replace(/1/g, "l");
    expect(resolveSessionLink(index, mangled)?.agentId).toBe(AGENT_ID);
  });

  it("resolves full agent UUIDs and their short forms", () => {
    expect(resolveSessionLink(index, AGENT_ID.toUpperCase())?.agentId).toBe(AGENT_ID);
    expect(resolveSessionLink(index, AGENT_ID.slice(0, 8))?.agentId).toBe(AGENT_ID);
    expect(resolveSessionLink(index, AGENT_ID.slice(0, 7))?.agentId).toBe(AGENT_ID);
  });

  it("drops short forms shared by two agents", () => {
    const shared = buildSessionLinkIndex({
      hosts: [
        {
          serverId: "srv",
          workspaces: new Map(),
          agents: new Map([
            [
              "aaaaaaaa-0000-4000-8000-000000000001",
              agent("aaaaaaaa-0000-4000-8000-000000000001", "w"),
            ],
            [
              "aaaaaaaa-0000-4000-8000-000000000002",
              agent("aaaaaaaa-0000-4000-8000-000000000002", "w"),
            ],
          ]),
        },
      ],
    });
    expect(resolveSessionLink(shared, "aaaaaaaa")).toBeNull();
    expect(resolveSessionLink(shared, "aaaaaaaa-0000-4000-8000-000000000002")).not.toBeNull();
  });

  it("links only resolvable mentions and leaves unknown IDs as text", () => {
    const text = `see ${agentSessionId}, not s_ZZZZZZZZ, and ${workspaceSessionId}.`;
    const mentions = findSessionLinkMentions(text, index);
    expect(mentions.map((m) => m.text)).toEqual([agentSessionId, workspaceSessionId]);
    expect(text.slice(mentions[0]?.start, mentions[0]?.end)).toBe(agentSessionId);
  });

  it("ignores near-misses glued to longer words or of the wrong length", () => {
    const nearMisses = [
      `x${agentSessionId}`,
      `${agentSessionId}9`,
      `foo_${agentSessionId}`,
      agentSessionId.slice(0, -1),
      `${AGENT_ID.slice(0, 8)}a`,
      `z${AGENT_ID.slice(0, 8)}`,
      AGENT_ID.slice(0, 6),
      `${AGENT_ID}0`,
    ];
    for (const text of nearMisses) {
      expect(findSessionLinkMentions(text, index), text).toEqual([]);
    }
  });

  it("finds agent IDs in prose and inline code alike", () => {
    const mentions = findSessionLinkMentions(
      `agent ${AGENT_ID} (short ${AGENT_ID.slice(0, 8)})`,
      index,
    );
    expect(mentions.map((m) => m.target.agentId)).toEqual([AGENT_ID, AGENT_ID]);
  });

  it("pre-checks cheaply", () => {
    expect(hasSessionLinkCandidate("hello world")).toBe(false);
    expect(hasSessionLinkCandidate(`id ${agentSessionId}`)).toBe(true);
  });

  it("picks the last resolvable session ID in the composer", () => {
    const text = `${workspaceSessionId} then ${agentSessionId.toLowerCase()} s_ZZZZZZZZ`;
    expect(findComposerSessionLink(text, index)?.kind).toBe("agent");
    expect(findComposerSessionLink("s_ZZZZZZZZ", index)).toBeNull();
  });
});

describe("archived references", () => {
  it("marks an agent archived while the app is open as archived", () => {
    const archived = { ...agent(AGENT_ID, "ws-1"), archivedAt: new Date(0) } as Agent;
    const archivedIndex = buildSessionLinkIndex({
      hosts: [
        {
          serverId: "srv",
          workspaces: new Map([["ws-1", workspace("ws-1")]]),
          agents: new Map([[AGENT_ID, archived]]),
        },
      ],
    });
    expect(resolveSessionLink(archivedIndex, toSessionId(AGENT_ID))?.archived).toBe(true);
    expect(resolveSessionLink(archivedIndex, toWorkspaceShortId("ws-1"))?.archived).toBe(false);
  });

  it("lists only the s_/w_ IDs the index misses, normalized and once", () => {
    const missing = toWorkspaceShortId("ws-gone");
    expect(
      findUnresolvedShortIds(
        `${toSessionId(AGENT_ID)} ${missing.toLowerCase()} ${missing} ${OTHER_AGENT_ID}`,
        index,
      ),
    ).toEqual([missing]);
  });

  it("skips words the ID alphabet cannot produce", () => {
    expect(findUnresolvedShortIds("see s_computer and w_unusual1", index)).toEqual([]);
  });

  it("builds a looked-up target with no status, and none for a session with no workspace", () => {
    const payload = {
      kind: "agent" as const,
      workspaceId: "ws-old" as string | null,
      agentId: OTHER_AGENT_ID,
      title: "Old",
      projectName: null,
      branch: null,
      archivedAt: null,
    };
    expect(toLookedUpSessionLinkTarget("srv", payload)).toMatchObject({
      sessionId: toSessionId(OTHER_AGENT_ID),
      workspaceId: "ws-old",
      status: null,
      archived: false,
    });
    expect(toLookedUpSessionLinkTarget("srv", { ...payload, workspaceId: null })).toBeNull();
  });
});
