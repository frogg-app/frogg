import type pino from "pino";
import { v4 as uuidv4 } from "uuid";
import { getErrorMessage, getErrorMessageOr } from "@frogg/protocol/error-utils";
import type { AgentConfigApply } from "@frogg/protocol/messages";
import type { AgentProviderNotice } from "../../agent/agent-sdk-types.js";
import type { SessionInboundMessage, SessionOutboundMessage } from "../../messages.js";
import {
  CleanCutError,
  type CleanCutFailure,
  type CleanCutSummariser,
  type CleanCutTarget,
} from "../../agent/clean-cut.js";
import type { CleanCutSubagentResult } from "../../agent/clean-cut-subagents.js";

/**
 * The agent-config response messages share one payload shape; deriving the type
 * keeps it pinned to the protocol schema instead of restating it.
 */
type AgentActionResponsePayload = Extract<
  SessionOutboundMessage,
  { type: "set_agent_mode_response" }
>["payload"];

export interface AgentConfigSessionHost {
  emit(msg: SessionOutboundMessage): void;
}

/**
 * The per-agent config mutations this subsystem drives. The shell adapts these
 * onto the AgentManager and loads a closed agent before mutation (mode still
 * routes through setAgentModeCommand); tests wire an in-memory fake. Mode and
 * thinking yield a provider notice; model and feature do not.
 */
export interface AgentConfigOperations {
  ensureLoaded(agentId: string): Promise<void>;
  setMode(agentId: string, modeId: string): Promise<AgentProviderNotice | null>;
  setModel(agentId: string, modelId: string | null): Promise<void>;
  setFeature(agentId: string, featureId: string, value: unknown): Promise<void>;
  setThinking(
    agentId: string,
    thinkingOptionId: string | null,
  ): Promise<AgentProviderNotice | null>;
  /**
   * COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
   * Moves the agent onto another of its provider's accounts, conversation and
   * all. `null` is the provider's implicit default account.
   */
  transferProviderAccount(agentId: string, providerAccountId: string | null): Promise<void>;
  /**
   * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
   * Summarises the conversation and restarts it fresh, optionally on another
   * provider, account or model.
   */
  cleanCut(
    agentId: string,
    target: CleanCutTarget,
    options: { includeSubagents: boolean; summariser?: CleanCutSummariser },
  ): Promise<CleanCutSubagentResult[] | undefined>;
}

export interface AgentConfigSessionOptions {
  host: AgentConfigSessionHost;
  operations: AgentConfigOperations;
  logger: pino.Logger;
}

interface ConfigChange {
  agentId: string;
  requestId: string;
  logLabel: string;
  logFields: Record<string, unknown>;
  failureText: string;
  run: () => Promise<AgentProviderNotice | null | undefined>;
  emitResponse: (payload: AgentActionResponsePayload) => void;
}

/**
 * A client's per-agent config surface: set mode, model, feature, or thinking
 * option one at a time, or apply all of them together. Each request shares one
 * envelope — log, run the mutation, then emit the accepted response, or on
 * failure emit an activity_log error frame followed by the rejected response.
 * Reaches no state beyond the injected operations and the outbound channel.
 */
export class AgentConfigSession {
  private readonly host: AgentConfigSessionHost;
  private readonly operations: AgentConfigOperations;
  private readonly logger: pino.Logger;

  constructor(options: AgentConfigSessionOptions) {
    this.host = options.host;
    this.operations = options.operations;
    this.logger = options.logger;
  }

  handleSetAgentModeRequest(
    msg: Extract<SessionInboundMessage, { type: "set_agent_mode_request" }>,
  ): Promise<void> {
    const { agentId, modeId, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "set_agent_mode_request",
      logFields: { agentId, modeId, requestId },
      failureText: "Failed to set agent mode",
      run: () => this.operations.setMode(agentId, modeId),
      emitResponse: (payload) => this.host.emit({ type: "set_agent_mode_response", payload }),
    });
  }

  handleSetAgentModelRequest(
    msg: Extract<SessionInboundMessage, { type: "set_agent_model_request" }>,
  ): Promise<void> {
    const { agentId, modelId, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "set_agent_model_request",
      logFields: { agentId, modelId, requestId },
      failureText: "Failed to set agent model",
      run: async () => {
        await this.operations.setModel(agentId, modelId);
        return undefined;
      },
      emitResponse: (payload) => this.host.emit({ type: "set_agent_model_response", payload }),
    });
  }

  handleSetAgentFeatureRequest(
    msg: Extract<SessionInboundMessage, { type: "set_agent_feature_request" }>,
  ): Promise<void> {
    const { agentId, featureId, value, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "set_agent_feature_request",
      logFields: { agentId, featureId, value, requestId },
      failureText: "Failed to set agent feature",
      run: async () => {
        await this.operations.setFeature(agentId, featureId, value);
        return undefined;
      },
      emitResponse: (payload) => this.host.emit({ type: "set_agent_feature_response", payload }),
    });
  }

  handleSetAgentThinkingRequest(
    msg: Extract<SessionInboundMessage, { type: "set_agent_thinking_request" }>,
  ): Promise<void> {
    const { agentId, thinkingOptionId, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "set_agent_thinking_request",
      logFields: { agentId, thinkingOptionId, requestId },
      failureText: "Failed to set agent thinking option",
      run: () => this.operations.setThinking(agentId, thinkingOptionId),
      emitResponse: (payload) => this.host.emit({ type: "set_agent_thinking_response", payload }),
    });
  }

  /**
   * COMPAT(agentProviderAccountTransfer): added in v1.5.7, remove after 2027-09-19.
   *
   * Unlike its siblings this reloads the provider session rather than nudging a
   * setting on the live one, because an account is only ever bound at launch. It
   * still shares the envelope: one response, and an error frame beside it when
   * the move fails.
   */
  handleAgentProviderAccountTransferRequest(
    msg: Extract<SessionInboundMessage, { type: "agent.provider_account.transfer.request" }>,
  ): Promise<void> {
    const { agentId, providerAccountId, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "agent.provider_account.transfer.request",
      logFields: { agentId, providerAccountId, requestId },
      failureText: "Failed to move the agent to another account",
      run: async () => {
        await this.operations.transferProviderAccount(agentId, providerAccountId);
        return undefined;
      },
      emitResponse: (payload) =>
        this.host.emit({ type: "agent.provider_account.transfer.response", payload }),
    });
  }

  /**
   * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
   *
   * Replaces the provider session like a transfer does, so it shares the same
   * envelope. The response waits for the summary, which is the slow part.
   */
  handleAgentCleanCutRequest(
    msg: Extract<SessionInboundMessage, { type: "agent.clean_cut.request" }>,
  ): Promise<void> {
    const { agentId, provider, providerAccountId, model, thinkingOptionId, requestId } = msg;
    const includeSubagents = msg.includeSubagents ?? true;
    let subagents: CleanCutSubagentResult[] | undefined;
    let failure: CleanCutFailure | undefined;
    const summariser = msg.summariser;
    const target: CleanCutTarget = {
      ...(provider !== undefined ? { provider } : {}),
      ...(providerAccountId !== undefined ? { providerAccountId } : {}),
      ...(model !== undefined ? { model } : {}),
      ...(thinkingOptionId !== undefined ? { thinkingOptionId } : {}),
    };
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "agent.clean_cut.request",
      logFields: { agentId, requestId, target, includeSubagents },
      failureText: "Failed to make a clean cut",
      run: async () => {
        try {
          subagents = await this.operations.cleanCut(agentId, target, {
            includeSubagents,
            ...(summariser ? { summariser } : {}),
          });
        } catch (error) {
          if (error instanceof CleanCutError) failure = error.failure;
          throw error;
        }
        return undefined;
      },
      emitResponse: (payload) => {
        let response: typeof payload & {
          subagents?: CleanCutSubagentResult[];
          failure?: CleanCutFailure;
        } = payload;
        if (payload.accepted && subagents) response = { ...payload, subagents };
        else if (!payload.accepted && failure) {
          response = { ...payload, error: failure.message, failure };
        }
        this.host.emit({ type: "agent.clean_cut.response", payload: response });
      },
    });
  }

  handleAgentConfigApplyRequest(
    msg: Extract<SessionInboundMessage, { type: "agent.config.apply.request" }>,
  ): Promise<void> {
    const { agentId, config, requestId } = msg;
    return this.applyConfigChange({
      agentId,
      requestId,
      logLabel: "agent.config.apply.request",
      logFields: { agentId, requestId, config },
      failureText: "Failed to apply agent config",
      run: () => this.applyBundle(agentId, config),
      emitResponse: (payload) => this.host.emit({ type: "agent.config.apply.response", payload }),
    });
  }

  /**
   * Model first, because a thinking option only means anything against the model
   * that offers it; features last so they settle on top of the rest. An omitted
   * field is left alone. The first notice produced is the one the client sees —
   * later steps still run, so a notice never truncates the bundle.
   *
   * This is not a transaction. A step that rejects aborts the rest, and steps
   * that already applied stay applied — provider setters validate against the
   * agent's live model, so a bundle that omits `modelId` can have its mode land
   * and its feature rejected. Nothing is hidden by that: every AgentManager
   * setter emits agent state before returning, so what applied is already
   * streamed to the client alongside the rejected response and the error frame.
   *
   * Rolling back would re-invoke the setters that just failed, most often
   * against a session that is already gone. Pre-flight validation would restate
   * each provider's model-dependent checks somewhere they would drift from the
   * setters that own them. What sending the bundle in one request does remove is
   * the multi-round-trip failure class: interruption between hops, and
   * interleaving with another client's mutation.
   */
  private async applyBundle(
    agentId: string,
    config: AgentConfigApply,
  ): Promise<AgentProviderNotice | null> {
    let notice: AgentProviderNotice | null = null;

    if (config.modelId !== undefined) {
      await this.operations.setModel(agentId, config.modelId);
    }
    if (config.modeId !== undefined) {
      // Await first, assign second: `notice ??= await ...` would skip the call
      // entirely once an earlier step produced a notice.
      const modeNotice = await this.operations.setMode(agentId, config.modeId);
      notice ??= modeNotice;
    }
    if (config.thinkingOptionId !== undefined) {
      const thinkingNotice = await this.operations.setThinking(agentId, config.thinkingOptionId);
      notice ??= thinkingNotice;
    }
    for (const [featureId, value] of Object.entries(config.featureValues ?? {})) {
      await this.operations.setFeature(agentId, featureId, value);
    }

    return notice;
  }

  private async applyConfigChange(change: ConfigChange): Promise<void> {
    const { agentId, requestId, logLabel, logFields, failureText, run, emitResponse } = change;
    this.logger.info(logFields, `session: ${logLabel}`);

    try {
      await this.operations.ensureLoaded(agentId);
      const notice = await run();
      this.logger.info(logFields, `session: ${logLabel} success`);
      emitResponse({ requestId, agentId, accepted: true, error: null, notice });
    } catch (error) {
      this.logger.error({ err: error, ...logFields }, `session: ${logLabel} error`);
      this.host.emit({
        type: "activity_log",
        payload: {
          id: uuidv4(),
          timestamp: new Date(),
          type: "error",
          content: `${failureText}: ${getErrorMessage(error)}`,
        },
      });
      emitResponse({
        requestId,
        agentId,
        accepted: false,
        error: getErrorMessageOr(error, failureText),
      });
    }
  }
}
