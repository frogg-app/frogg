import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import {
  AGENT_GROUP_LABEL,
  normalizeAgentGroup,
  PARENT_AGENT_ID_LABEL,
} from "@frogg/protocol/agent-labels";
import type { CommandError } from "../../output/index.js";

/**
 * Who an `agent run` belongs to. An agent-scoped caller (`$<PREFIX>_AGENT_ID`, or an explicit
 * `--parent`) becomes the new agent's parent unless `--detached` is given, so the run shows as
 * a subagent instead of another root agent and workspace tab.
 */
export interface RunParentage {
  /** Sent as `callerAgentId`: picks the default workspace and, unless detached, the parent. */
  callerAgentId?: string;
  detached: boolean;
  group?: string;
}

export interface RunParentageOptions {
  parent?: string;
  detached?: boolean;
  group?: string;
}

export function resolveRunCallerAgentId(
  env: Record<string, string | undefined> = process.env,
): string | undefined {
  return brandEnv(brand, env, "AGENT_ID");
}

export function resolveRunParentage(
  options: RunParentageOptions,
  env: Record<string, string | undefined> = process.env,
): RunParentage {
  const explicitParent = options.parent?.trim();
  if (options.parent !== undefined && !explicitParent) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--parent needs an agent ID",
    } satisfies CommandError;
  }
  if (explicitParent && options.detached) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--parent cannot be combined with --detached",
    } satisfies CommandError;
  }
  let group: string | null;
  try {
    group = normalizeAgentGroup(options.group);
  } catch (error) {
    throw {
      code: "INVALID_OPTIONS",
      message: error instanceof Error ? error.message : String(error),
    } satisfies CommandError;
  }
  if (options.group !== undefined && !group) {
    throw {
      code: "INVALID_OPTIONS",
      message: "--group needs a name",
    } satisfies CommandError;
  }
  const callerAgentId = explicitParent || resolveRunCallerAgentId(env);
  return {
    ...(callerAgentId ? { callerAgentId } : {}),
    detached: options.detached === true,
    ...(group ? { group } : {}),
  };
}

/** Refuses options the connected daemon would silently ignore. */
export function requireRunParentageSupport(
  parentage: RunParentage,
  features: { agentCreateDetached?: boolean; agentGroups?: boolean } | undefined,
): void {
  if (parentage.detached && parentage.callerAgentId && !features?.agentCreateDetached) {
    throw {
      code: "UNSUPPORTED",
      message: "The daemon does not support --detached; update it first",
    } satisfies CommandError;
  }
  if (parentage.group && !features?.agentGroups) {
    throw {
      code: "UNSUPPORTED",
      message: "The daemon does not support --group; update it first",
    } satisfies CommandError;
  }
}

/**
 * A fork is created through agent.branch, which stores the labels it is given, so its
 * parent and group travel as labels rather than create_agent_request fields.
 */
export function buildForkParentageLabels(parentage: RunParentage): Record<string, string> {
  return {
    ...(parentage.callerAgentId && !parentage.detached
      ? { [PARENT_AGENT_ID_LABEL]: parentage.callerAgentId }
      : {}),
    ...(parentage.group ? { [AGENT_GROUP_LABEL]: parentage.group } : {}),
  };
}
