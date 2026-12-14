// What an agent's session owns on disk: the manifest and its provider-made worktrees.
export {
  AGENT_DATA_KINDS,
  buildAgentDataManifest,
  type AgentDataEntry,
  type AgentDataKind,
  type AgentDataManifest,
  type AgentDataManifestDependencies,
} from "./manifest.js";
export {
  describeWorktree,
  listAgentWorktrees,
  listRegisteredWorktrees,
  registerProviderWorktree,
  resolveWorktreeAgent,
  unregisterProviderWorktree,
  type ProviderWorktreeStorage,
  type RegisteredWorktree,
  type WorktreeRegistrant,
} from "./provider-worktrees.js";
export {
  inspectProviderWorktree,
  removeProviderWorktree,
  type ProviderWorktreeState,
  type WorktreeRiskReason,
} from "./remove-provider-worktree.js";
