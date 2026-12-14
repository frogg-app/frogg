// agent.data.list and agent.worktree.register/unregister: what an agent's session owns on disk.
import { getErrorMessageOr } from "@frogg/protocol/error-utils";
import type { Logger } from "pino";

import {
  buildAgentDataManifest,
  registerProviderWorktree,
  unregisterProviderWorktree,
  type AgentDataManifestDependencies,
  type ProviderWorktreeStorage,
} from "../../agent/agent-data/index.js";
import type { SessionInboundMessage, SessionOutboundMessage } from "../../messages.js";

export interface AgentDataSessionDependencies {
  manifest: AgentDataManifestDependencies;
  worktreeStorage: ProviderWorktreeStorage;
  logger: Logger;
  emit(message: SessionOutboundMessage): void;
}

export class AgentDataSession {
  constructor(private readonly deps: AgentDataSessionDependencies) {}

  async list(
    msg: Extract<SessionInboundMessage, { type: "agent.data.list.request" }>,
  ): Promise<void> {
    try {
      const manifest = await buildAgentDataManifest(this.deps.manifest, msg.agentId);
      this.deps.emit({
        type: "agent.data.list.response",
        payload: {
          requestId: msg.requestId,
          agentId: msg.agentId,
          entries: manifest.entries,
          gaps: manifest.gaps,
          error: null,
        },
      });
    } catch (error) {
      this.deps.emit({
        type: "agent.data.list.response",
        payload: {
          requestId: msg.requestId,
          agentId: msg.agentId,
          entries: [],
          gaps: [],
          error: getErrorMessageOr(error, "Failed to list the agent's data"),
        },
      });
    }
  }

  async registerWorktree(
    msg: Extract<SessionInboundMessage, { type: "agent.worktree.register.request" }>,
  ): Promise<void> {
    try {
      const { agentId, worktree } = await registerProviderWorktree(this.deps.worktreeStorage, msg);
      this.deps.logger.info({ agentId, path: worktree.path }, "Registered provider worktree");
      this.deps.emit({
        type: "agent.worktree.register.response",
        payload: { requestId: msg.requestId, agentId, worktree, error: null },
      });
    } catch (error) {
      this.deps.emit({
        type: "agent.worktree.register.response",
        payload: {
          requestId: msg.requestId,
          agentId: null,
          worktree: null,
          error: getErrorMessageOr(error, "Failed to register the worktree"),
        },
      });
    }
  }

  async unregisterWorktree(
    msg: Extract<SessionInboundMessage, { type: "agent.worktree.unregister.request" }>,
  ): Promise<void> {
    try {
      const { agentId, removed } = await unregisterProviderWorktree(this.deps.worktreeStorage, msg);
      if (removed) {
        this.deps.logger.info({ agentId, path: msg.path }, "Unregistered provider worktree");
      }
      this.deps.emit({
        type: "agent.worktree.unregister.response",
        payload: { requestId: msg.requestId, agentId, removed, error: null },
      });
    } catch (error) {
      this.deps.emit({
        type: "agent.worktree.unregister.response",
        payload: {
          requestId: msg.requestId,
          agentId: null,
          removed: false,
          error: getErrorMessageOr(error, "Failed to unregister the worktree"),
        },
      });
    }
  }
}
