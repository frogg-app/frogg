/**
 * Resolving the `s_…` session IDs people copy out of the UI back to an agent.
 *
 * The UI shows two kinds of session ID (see session-id.ts): a workspace row shows the ID
 * derived from its workspace ID, and an agent or subagent row shows the ID derived from its
 * agent ID. Both are derived from persisted IDs, so they are stable across daemon restarts
 * and keep resolving after an agent is archived. Anything that takes an agent ID (the CLI,
 * `reply-with`, chat links) resolves either kind through here.
 */
import { getParentAgentIdFromLabels } from "./agent-labels.js";
import {
  SESSION_ID_LENGTH,
  SESSION_ID_PREFIX,
  toSessionId,
  toWorkspaceShortId,
  WORKSPACE_SHORT_ID_PREFIX,
} from "./session-id.js";

export interface SessionReferenceAgent {
  id: string;
  workspaceId?: string | null;
  labels?: Record<string, unknown> | null;
  archivedAt?: string | null;
}

export type SessionReferenceResolution =
  | { kind: "match"; agentId: string; via: "agent" | "workspace" }
  /** A workspace session holding more than one top-level agent. Never guessed. */
  | { kind: "ambiguous"; agentIds: string[] }
  | { kind: "not-found" };

const SESSION_ID_INPUT = new RegExp(`^${SESSION_ID_PREFIX}[0-9a-z]{${SESSION_ID_LENGTH}}$`, "i");
const WORKSPACE_SHORT_ID_INPUT = new RegExp(
  `^${WORKSPACE_SHORT_ID_PREFIX}[0-9a-z]{${SESSION_ID_LENGTH}}$`,
  "i",
);

/**
 * True when `input` is written as a session ID. The `s_` prefix is required, so a session ID
 * can never be confused with a short agent-ID prefix.
 */
export function isSessionIdInput(input: string): boolean {
  return SESSION_ID_INPUT.test(input.trim());
}

/** True when `input` is written as a `w_…` workspace short ID. */
export function isWorkspaceShortIdInput(input: string): boolean {
  return WORKSPACE_SHORT_ID_INPUT.test(input.trim());
}

/** An `s_…` or `w_…` input. */
export function isShortIdInput(input: string): boolean {
  return isSessionIdInput(input) || isWorkspaceShortIdInput(input);
}

/**
 * Case-insensitive, with the glyphs Crockford omits folded onto the digits they resemble.
 * Works for both `s_…` and `w_…`; the prefix is lowercased.
 */
export function normalizeSessionIdInput(input: string): string {
  const trimmed = input.trim();
  const prefix = trimmed.slice(0, 2).toLowerCase();
  const body = trimmed.slice(2);
  return prefix + body.toUpperCase().replace(/[IL]/g, "1").replace(/O/g, "0");
}

/** The session ID an agent row shows. */
export function agentSessionId(agent: Pick<SessionReferenceAgent, "id">): string {
  return toSessionId(agent.id);
}

/** The `w_…` ID of the agent's workspace, when it has one. */
export function workspaceShortId(agent: Pick<SessionReferenceAgent, "workspaceId">): string | null {
  return agent.workspaceId ? toWorkspaceShortId(agent.workspaceId) : null;
}

/**
 * COMPAT(workspaceSessionId): before `w_…` existed the workspace row showed an `s_…` derived
 * from the workspace ID. Those were copied into chats and messages, so they keep resolving.
 */
function legacyWorkspaceSessionId(
  agent: Pick<SessionReferenceAgent, "workspaceId">,
): string | null {
  return agent.workspaceId ? toSessionId(agent.workspaceId) : null;
}

/** The top-level agents of the workspace a short ID names, live ones preferred. */
function workspaceTopLevelAgents(
  agents: readonly SessionReferenceAgent[],
  matches: (agent: SessionReferenceAgent) => boolean,
): SessionReferenceAgent[] {
  const inWorkspace = agents.filter(
    (agent) => matches(agent) && getParentAgentIdFromLabels(agent.labels) === null,
  );
  const live = inWorkspace.filter((agent) => !agent.archivedAt);
  return live.length > 0 ? live : inWorkspace;
}

/**
 * Resolve an `s_…` or `w_…` input to an agent. An `s_…` names the agent with that session ID
 * (or, for old copies, a workspace); a `w_…` names a workspace and resolves to its one
 * top-level agent (live ones preferred over archived). Returns `not-found` for anything else.
 */
export function resolveSessionReference(
  input: string,
  agents: readonly SessionReferenceAgent[],
): SessionReferenceResolution {
  const wanted = normalizeSessionIdInput(input);
  let pool: SessionReferenceAgent[];
  if (isWorkspaceShortIdInput(input)) {
    pool = workspaceTopLevelAgents(agents, (agent) => workspaceShortId(agent) === wanted);
  } else if (isSessionIdInput(input)) {
    const own = agents.find((agent) => agentSessionId(agent) === wanted);
    if (own) {
      return { kind: "match", agentId: own.id, via: "agent" };
    }
    pool = workspaceTopLevelAgents(agents, (agent) => legacyWorkspaceSessionId(agent) === wanted);
  } else {
    return { kind: "not-found" };
  }
  if (pool.length === 1) {
    return { kind: "match", agentId: (pool[0] as SessionReferenceAgent).id, via: "workspace" };
  }
  if (pool.length > 1) {
    return { kind: "ambiguous", agentIds: pool.map((agent) => agent.id) };
  }
  return { kind: "not-found" };
}

export type ShortIdTarget =
  | { kind: "agent"; agentId: string }
  | { kind: "workspace"; workspaceId: string }
  /** More than one agent or workspace derives this ID. Never guessed. */
  | { kind: "ambiguous" }
  | null;

function onlyMatch<T>(matches: T[], toTarget: (match: T) => ShortIdTarget): ShortIdTarget {
  if (matches.length > 1) return { kind: "ambiguous" };
  const [match] = matches;
  return match === undefined ? null : toTarget(match);
}

/**
 * What an `s_…` or `w_…` names among known agent and workspace IDs, archived ones included. Unlike
 * resolveSessionReference, a `w_…` names the workspace itself, however many agents it holds.
 */
export function findShortIdTarget(
  input: string,
  known: { agentIds: Iterable<string>; workspaceIds: Iterable<string> },
): ShortIdTarget {
  const wanted = normalizeSessionIdInput(input);
  const workspaceIds = [...known.workspaceIds];
  const toWorkspace = (workspaceId: string): ShortIdTarget => ({ kind: "workspace", workspaceId });
  if (isWorkspaceShortIdInput(input)) {
    return onlyMatch(
      workspaceIds.filter((id) => toWorkspaceShortId(id) === wanted),
      toWorkspace,
    );
  }
  if (!isSessionIdInput(input)) return null;
  const agentIds = [...known.agentIds].filter((id) => toSessionId(id) === wanted);
  if (agentIds.length > 0) {
    return onlyMatch(agentIds, (agentId) => ({ kind: "agent", agentId }));
  }
  // COMPAT(workspaceSessionId): an `s_…` copied from a workspace row before `w_…` existed.
  return onlyMatch(
    workspaceIds.filter((id) => toSessionId(id) === wanted),
    toWorkspace,
  );
}

/**
 * True when `input` could be a derived ID: after case and glyph folding every character is in the
 * Crockford alphabet (so no `U`). Many plain words still pass; this only drops the ones that can't.
 */
export function isDerivableShortId(input: string): boolean {
  return /^[sw]_[0-9A-HJKMNP-TV-Z]{8}$/.test(normalizeSessionIdInput(input));
}

/** Not-found wording shared by the CLI and daemon, naming both ID kinds that were tried. */
export function formatAgentNotFound(input: string): string {
  if (isWorkspaceShortIdInput(input)) {
    return `Agent not found: ${input} (no workspace has this ID)`;
  }
  return isSessionIdInput(input)
    ? `Agent not found: ${input} (no agent or workspace has this session ID)`
    : `Agent not found: ${input} (no agent ID, agent ID prefix or title matches; session IDs start with ${SESSION_ID_PREFIX}, workspace IDs with ${WORKSPACE_SHORT_ID_PREFIX})`;
}

export interface SessionIdMention {
  /** Exactly as written in the text. */
  text: string;
  start: number;
  end: number;
}

/**
 * Every standalone `s_XXXXXXXX` or `w_XXXXXXXX` in `text`. Near-misses are skipped: an ID glued to a longer
 * word (`xs_…`, `s_…9`, `foo_s_…`) is not a mention.
 */
export function findSessionIdMentions(text: string): SessionIdMention[] {
  const pattern = new RegExp(
    `(?<![0-9A-Za-z_])[sw]_[0-9A-Za-z]{${SESSION_ID_LENGTH}}(?![0-9A-Za-z_])`,
    "g",
  );
  const mentions: SessionIdMention[] = [];
  for (const match of text.matchAll(pattern)) {
    const start = match.index ?? 0;
    mentions.push({ text: match[0], start, end: start + match[0].length });
  }
  return mentions;
}
