export const PARENT_AGENT_ID_LABEL = "frogg.parent-agent-id";
// Set on an agent branched (forked) from another; the value is the source agent ID.
export const FORKED_FROM_AGENT_ID_LABEL = "frogg.forked-from";
// Set by `agent run --group <name>`; siblings under one parent that share it collapse into
// one sidebar row.
export const AGENT_GROUP_LABEL = "frogg.agent-group";
export const AGENT_GROUP_MAX_LENGTH = 64;
const OPEN_AGENT_TAB_LABEL_PREFIX = "frogg.open-agent-tab.";

export function getOpenAgentTabLabel(clientId: string): string {
  return `${OPEN_AGENT_TAB_LABEL_PREFIX}${clientId}`;
}

export function isOpenAgentTabLabel(label: string): boolean {
  return label.startsWith(OPEN_AGENT_TAB_LABEL_PREFIX);
}

export interface AgentLabelSource {
  labels?: Record<string, unknown> | null;
}

export function getParentAgentIdFromLabels(labels: Record<string, unknown> | null | undefined) {
  const parentAgentId = labels?.[PARENT_AGENT_ID_LABEL];
  return typeof parentAgentId === "string" && parentAgentId.trim().length > 0
    ? parentAgentId.trim()
    : null;
}

export function isDelegatedAgent(agent: AgentLabelSource): boolean {
  return getParentAgentIdFromLabels(agent.labels) !== null;
}

export function hasOpenAgentTab(labels: Record<string, unknown> | null | undefined): boolean {
  return Object.entries(labels ?? {}).some(
    ([label, value]) => isOpenAgentTabLabel(label) && value === "true",
  );
}

/** Trims and collapses whitespace; null when nothing is left. Throws when over the limit. */
export function normalizeAgentGroup(group: string | null | undefined): string | null {
  const normalized = (group ?? "").replace(/\s+/g, " ").trim();
  if (!normalized) return null;
  if (normalized.length > AGENT_GROUP_MAX_LENGTH) {
    throw new Error(`Agent group must be at most ${AGENT_GROUP_MAX_LENGTH} characters`);
  }
  return normalized;
}

export function getAgentGroupFromLabels(
  labels: Record<string, unknown> | null | undefined,
): string | null {
  const group = labels?.[AGENT_GROUP_LABEL];
  if (typeof group !== "string") return null;
  const normalized = group.replace(/\s+/g, " ").trim();
  return normalized ? normalized.slice(0, AGENT_GROUP_MAX_LENGTH) : null;
}
