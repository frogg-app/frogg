/**
 * Resolving the `s_…` session IDs, `w_…` workspace IDs and agent IDs that appear in chat text back to the workspace,
 * agent or provider subagent the sidebar shows them on.
 *
 * Session IDs are derived, never stored (see @frogg/protocol/session-id), so the index here is
 * built from what the session store already knows: every workspace, agent and provider
 * subagent across connected hosts. Archived sessions and workspaces are not in the store; an
 * `s_…`/`w_…` the index misses is looked up on the hosts (see use-session-reference-lookup.ts).
 * An ID that resolves to nothing stays plain text.
 */
import { toSessionId, toSubagentSessionId, toWorkspaceShortId } from "@frogg/protocol/session-id";
import {
  findSessionIdMentions,
  isDerivableShortId,
  isShortIdInput,
  normalizeSessionIdInput,
} from "@frogg/protocol/session-reference";
import type {
  ProviderSubagentDescriptorPayload,
  SessionReferenceTargetPayload,
} from "@frogg/protocol/messages";
import type { Agent, WorkspaceDescriptor } from "@/stores/session-store";
import { deriveSidebarStateBucket, type SidebarStateBucket } from "@/utils/sidebar-agent-state";
import { providerSubagentKey } from "@/subagents/provider-store";

export type SessionLinkTargetKind = "workspace" | "agent" | "provider-subagent";

export interface SessionLinkTarget {
  kind: SessionLinkTargetKind;
  serverId: string;
  workspaceId: string;
  /** The agent for an agent target; the parent agent for a provider subagent. */
  agentId?: string;
  /** The provider subagent's own id. */
  subagentId?: string;
  /** Sidebar agent-tree node key (see components/sidebar/agents/model.ts); null for workspaces. */
  nodeKey: string | null;
  /** The session ID the target's row shows. */
  sessionId: string;
  title: string;
  projectName: string | null;
  branch: string | null;
  /** Null when unknown: a looked-up target carries no live status. */
  status: SidebarStateBucket | null;
  /** The agent or its workspace is archived; opening it goes where the history page goes. */
  archived: boolean;
}

export interface SessionLinkHost {
  serverId: string;
  agents: ReadonlyMap<string, Agent>;
  workspaces: ReadonlyMap<string, WorkspaceDescriptor>;
}

export type SessionLinkIndex = ReadonlyMap<string, SessionLinkTarget>;

const SHORT_AGENT_ID_LENGTHS = [7, 8] as const;

function workspaceTitle(workspace: WorkspaceDescriptor): string {
  return workspace.title?.trim() || workspace.name;
}

function projectName(workspace: WorkspaceDescriptor | undefined): string | null {
  if (!workspace) return null;
  return workspace.projectCustomName?.trim() || workspace.projectDisplayName || null;
}

function branchName(workspace: WorkspaceDescriptor | undefined): string | null {
  return workspace?.gitRuntime?.currentBranch?.trim() || null;
}

function providerStatus(status: ProviderSubagentDescriptorPayload["status"]): SidebarStateBucket {
  if (status === "running") return "running";
  if (status === "failed") return "failed";
  return "done";
}

/**
 * Index keys: normalized `s_…` session IDs, lowercase full agent UUIDs, and lowercase 7- and
 * 8-character agent-ID prefixes. A prefix shared by two agents is dropped, never guessed.
 */
export function buildSessionLinkIndex(input: {
  hosts: readonly SessionLinkHost[];
  descriptors?: ReadonlyMap<string, ProviderSubagentDescriptorPayload>;
}): SessionLinkIndex {
  const index = new Map<string, SessionLinkTarget>();
  const ambiguousPrefixes = new Set<string>();
  const addPrefix = (prefix: string, target: SessionLinkTarget) => {
    if (ambiguousPrefixes.has(prefix)) return;
    const existing = index.get(prefix);
    if (existing && existing !== target) {
      index.delete(prefix);
      ambiguousPrefixes.add(prefix);
      return;
    }
    index.set(prefix, target);
  };

  for (const host of input.hosts) {
    for (const workspace of host.workspaces.values()) {
      const sessionId = toWorkspaceShortId(workspace.id);
      const workspaceTarget: SessionLinkTarget = {
        kind: "workspace",
        serverId: host.serverId,
        workspaceId: workspace.id,
        nodeKey: null,
        sessionId,
        title: workspaceTitle(workspace),
        projectName: projectName(workspace),
        branch: branchName(workspace),
        status: workspace.status,
        archived: false,
      };
      index.set(sessionId, workspaceTarget);
      // COMPAT(workspaceSessionId): the `s_…` workspace rows showed before `w_…` existed.
      const legacySessionId = toSessionId(workspace.id);
      if (!index.has(legacySessionId)) index.set(legacySessionId, workspaceTarget);
    }
    for (const agent of host.agents.values()) {
      if (!agent.workspaceId) continue;
      const workspace = host.workspaces.get(agent.workspaceId);
      const sessionId = toSessionId(agent.id);
      const target: SessionLinkTarget = {
        kind: "agent",
        serverId: host.serverId,
        workspaceId: agent.workspaceId,
        agentId: agent.id,
        nodeKey: `${host.serverId}\0agent\0${agent.id}`,
        sessionId,
        title: agent.title?.trim() || (workspace ? workspaceTitle(workspace) : agent.id),
        projectName: projectName(workspace),
        branch: branchName(workspace),
        status: deriveSidebarStateBucket(agent),
        archived: Boolean(agent.archivedAt),
      };
      // An agent's own session ID wins over a legacy workspace `s_…` that collides with it.
      index.set(sessionId, target);
      index.set(agent.id.toLowerCase(), target);
      const compact = agent.id.toLowerCase();
      if (/^[0-9a-f]{8}-/.test(compact)) {
        for (const length of SHORT_AGENT_ID_LENGTHS) addPrefix(compact.slice(0, length), target);
      }
    }
    if (!input.descriptors) continue;
    for (const [key, descriptor] of input.descriptors) {
      if (key !== providerSubagentKey(host.serverId, descriptor.parentAgentId, descriptor.id)) {
        continue;
      }
      const parent = host.agents.get(descriptor.parentAgentId);
      if (!parent?.workspaceId) continue;
      const workspace = host.workspaces.get(parent.workspaceId);
      const sessionId = toSubagentSessionId(descriptor.parentAgentId, descriptor.id);
      if (index.has(sessionId)) continue;
      index.set(sessionId, {
        kind: "provider-subagent",
        serverId: host.serverId,
        workspaceId: parent.workspaceId,
        agentId: descriptor.parentAgentId,
        subagentId: descriptor.id,
        nodeKey: `${host.serverId}\0provider\0${descriptor.parentAgentId}\0${descriptor.id}`,
        sessionId,
        title: descriptor.title?.trim() || descriptor.id,
        projectName: projectName(workspace),
        branch: branchName(workspace),
        status: providerStatus(descriptor.status),
        archived: false,
      });
    }
  }
  return index;
}

/** A target from a host lookup, for an `s_…`/`w_…` the store does not hold; null if unusable. */
export function toLookedUpSessionLinkTarget(
  serverId: string,
  payload: SessionReferenceTargetPayload,
): SessionLinkTarget | null {
  // No workspace: there is no route that opens it (the agent route resolves it to not found), so
  // the reference stays plain text rather than a link that goes nowhere.
  if (!payload.workspaceId) return null;
  const agentId = payload.agentId ?? undefined;
  return {
    kind: payload.kind,
    serverId,
    workspaceId: payload.workspaceId,
    agentId,
    nodeKey: agentId ? `${serverId}\0agent\0${agentId}` : null,
    sessionId: agentId ? toSessionId(agentId) : toWorkspaceShortId(payload.workspaceId),
    title: payload.title,
    projectName: payload.projectName,
    branch: payload.branch,
    status: null,
    archived: payload.archivedAt !== null,
  };
}

/** Normalized `s_…`/`w_…` IDs in `text` that the index does not resolve and could be derived IDs. */
export function findUnresolvedShortIds(text: string, index: SessionLinkIndex): string[] {
  const ids = new Set<string>();
  for (const mention of findSessionIdMentions(text)) {
    if (!isDerivableShortId(mention.text) || resolveSessionLink(index, mention.text)) continue;
    ids.add(normalizeSessionIdInput(mention.text));
  }
  return [...ids];
}

/** Look up one written ID: a session ID in any case, a full agent UUID, or its short form. */
export function resolveSessionLink(
  index: SessionLinkIndex,
  token: string,
): SessionLinkTarget | null {
  const trimmed = token.trim();
  if (!trimmed) return null;
  const key = isShortIdInput(trimmed) ? normalizeSessionIdInput(trimmed) : trimmed.toLowerCase();
  return index.get(key) ?? null;
}

export interface SessionLinkMention {
  text: string;
  start: number;
  end: number;
  target: SessionLinkTarget;
}

const BOUNDARY_BEFORE = "(?<![0-9A-Za-z_-])";
const BOUNDARY_AFTER = "(?![0-9A-Za-z_-])";
const AGENT_ID_SOURCE =
  `${BOUNDARY_BEFORE}(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{7,8})` +
  BOUNDARY_AFTER;
const CANDIDATE = new RegExp(`[sw]_[0-9A-Za-z]{8}|${AGENT_ID_SOURCE}`, "i");

/** Cheap pre-check so plain text never subscribes to the session store. */
export function hasSessionLinkCandidate(text: string): boolean {
  return text.length >= 7 && CANDIDATE.test(text);
}

/**
 * Every mention in `text` that resolves, in order. Unresolved and near-miss IDs are skipped.
 * `lookedUp` holds `s_…`/`w_…` targets found on the hosts, keyed by normalized ID.
 */
export function findSessionLinkMentions(
  text: string,
  index: SessionLinkIndex,
  lookedUp?: SessionLinkIndex,
): SessionLinkMention[] {
  const mentions: SessionLinkMention[] = [];
  for (const mention of findSessionIdMentions(text)) {
    const target =
      resolveSessionLink(index, mention.text) ??
      (lookedUp ? resolveSessionLink(lookedUp, mention.text) : null);
    if (target) mentions.push({ ...mention, target });
  }
  for (const match of text.matchAll(new RegExp(AGENT_ID_SOURCE, "gi"))) {
    const target = resolveSessionLink(index, match[0]);
    if (!target) continue;
    const start = match.index ?? 0;
    mentions.push({ text: match[0], start, end: start + match[0].length, target });
  }
  return mentions.sort((left, right) => left.start - right.start);
}

/** The last session ID in the composer text that resolves, for highlighting while typing. */
export function findComposerSessionLink(
  text: string,
  index: SessionLinkIndex,
): SessionLinkTarget | null {
  const mentions = findSessionIdMentions(text);
  for (let i = mentions.length - 1; i >= 0; i--) {
    const mention = mentions[i];
    const target = mention ? resolveSessionLink(index, mention.text) : null;
    if (target) return target;
  }
  return null;
}
