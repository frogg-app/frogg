/**
 * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
 *
 * A clean cut ends an agent's provider conversation and starts a fresh one in
 * the same workspace, primed with a short summary instead of the full history.
 * The summary is written by the owner's configured summary model, else the
 * cheapest model available on the cut's target provider and account (the
 * source is often the one that just hit its usage limit), reading
 * only the chat side of the conversation: user
 * and assistant messages plus tool call names and short arguments, never tool
 * output. That transcript is a fraction of the context it stands for, which is
 * where the saving comes from when the prompt cache has expired.
 */
import { z } from "zod";
import { curateAgentActivity } from "./activity-curator.js";
import {
  StructuredAgentFallbackError,
  StructuredAgentResponseError,
  attributeProviderAccountFailure,
  generateStructuredAgentResponseWithFallback,
  getStructuredAgentResponse,
  type StructuredAgentGenerationOptions,
  type StructuredGenerationProvider,
} from "./agent-response-loop.js";
import type { AgentManager, ManagedAgent } from "./agent-manager.js";
import type {
  AgentModelDefinition,
  AgentPromptInput,
  AgentSessionConfig,
  AgentTimelineItem,
  AgentUsage,
  CleanCutMarker,
} from "./agent-sdk-types.js";
import type { ProviderSnapshotManager } from "./provider-snapshot-manager.js";
import type { CleanCutSummaryModel, MutableCleanCutConfig } from "@frogg/protocol/messages";
import { resolveIdleThresholdMs } from "@frogg/protocol/prompt-cache";
import {
  estimateContextReadCostUsd,
  estimateTextTokens,
  estimateUsageCostUsd,
  getModelPrice,
} from "./model-pricing.js";
import { DEFAULT_STRUCTURED_GENERATION_PROVIDERS } from "./structured-generation-providers.js";
import {
  AgentTurnFailedError,
  ProviderAccountFailureError,
  describeProviderAccountFailure,
} from "./provider-account-failure.js";

/** Head kept when a transcript is too long: the opening request frames the rest. */
const TRANSCRIPT_HEAD_CHARS = 20_000;
/** Tail kept when a transcript is too long: where the work currently stands. */
const TRANSCRIPT_TAIL_CHARS = 280_000;
/** One summariser attempt; past this it is abandoned and the next candidate tried. */
const SUMMARY_ATTEMPT_TIMEOUT_MS = 150_000;

export interface CleanCutTarget {
  provider?: string;
  /** `null` is the provider's default account; omitted keeps the current one. */
  providerAccountId?: string | null;
  model?: string | null;
  thinkingOptionId?: string | null;
}

export interface CleanCutDeps {
  agentManager: AgentManager;
  providerSnapshotManager: Pick<ProviderSnapshotManager, "listProviders">;
  logger: {
    info: (obj: object, msg?: string) => void;
    warn: (obj: object, msg?: string) => void;
  };
  /** Test seam: runs one summariser candidate. Defaults to a real internal agent. */
  runner?: SummariserRunner;
  /** The daemon's clean cut settings, read at cut time so a change applies at once. */
  getCleanCutSettings?: () => MutableCleanCutConfig | undefined;
  /** The display name of a provider account (`null` is the default account), for error messages. */
  describeProviderAccount?: (provider: string, accountId: string | null) => string | undefined;
}

/**
 * COMPAT(agentCleanCutSummariser): added in v1.6.9, remove after 2027-10-26.
 * Runs the summary on this provider, account and model only, without moving
 * the conversation there. `providerAccountId: null` is its default account.
 */
export interface CleanCutSummariser {
  provider: string;
  providerAccountId?: string | null;
  model?: string | null;
  thinkingOptionId?: string | null;
}

export type CleanCutFailureCode =
  | "auth_expired"
  | "usage_limit"
  | "schema_mismatch"
  | "unavailable"
  | "unknown";

export interface CleanCutFailure {
  code: CleanCutFailureCode;
  provider: string | null;
  providerAccountId: string | null;
  accountName: string | null;
  message: string;
}

/** A clean cut refused because its summary could not be written. */
export class CleanCutError extends Error {
  readonly failure: CleanCutFailure;

  constructor(failure: CleanCutFailure, options?: { cause?: unknown }) {
    super(failure.message, options);
    this.name = "CleanCutError";
    this.failure = failure;
  }
}

type SummariserRunner = <T>(
  options: StructuredAgentGenerationOptions<T>,
  onUsage?: (usage: AgentUsage) => void,
) => Promise<T>;

type CleanCutUsage = NonNullable<CleanCutMarker["summaryUsage"]>;

function addUsage(total: CleanCutUsage | undefined, usage: AgentUsage): CleanCutUsage {
  const next: CleanCutUsage = { ...total };
  for (const key of ["inputTokens", "cachedInputTokens", "outputTokens", "totalCostUsd"] as const) {
    const value = usage[key];
    if (typeof value === "number") next[key] = (next[key] ?? 0) + value;
  }
  return next;
}

/**
 * Runs one summariser candidate as a hidden internal agent. It is told not to
 * use tools, but a model may try anyway, and nobody can see a hidden agent's
 * permission prompt: every request is denied on the spot, and an attempt that
 * still does not finish is abandoned, so a cut can never hang on it.
 */
export const runSummariserAgent: SummariserRunner = async (options, onUsage) => {
  const { manager, agentConfig, prompt, schema, maxRetries, schemaName } = options;
  const agent = await manager.createAgent(agentConfig, undefined, {
    persistSession: options.persistSession,
    workspaceId: undefined,
  });
  let timer: NodeJS.Timeout | undefined;
  try {
    const caller = async (nextPrompt: string): Promise<string> => {
      for await (const event of manager.streamAgent(agent.id, nextPrompt)) {
        if (event.type === "permission_requested") {
          await manager
            .respondToPermission(agent.id, event.request.id, {
              behavior: "deny",
              message: "Tools are unavailable. Answer from the transcript alone.",
            })
            .catch(() => undefined);
        } else if (event.type === "turn_completed") {
          if (event.usage) onUsage?.(event.usage);
          if (event.accountError || event.usageLimit) {
            const text = (await manager.getLastAssistantMessage(agent.id))?.trim();
            throw new ProviderAccountFailureError(text || "Provider refused the turn", {
              kind: event.accountError ? "auth" : "usage_limit",
            });
          }
        } else if (event.type === "turn_failed") {
          throw new AgentTurnFailedError(event.error, {
            ...(event.code ? { code: event.code } : {}),
            ...(event.usageLimit ? { usageLimit: event.usageLimit } : {}),
          });
        }
      }
      // Streamed text arrives in chunks; the manager holds the assembled reply.
      return (await manager.getLastAssistantMessage(agent.id)) ?? "";
    };
    const timeout = new Promise<never>((_, reject) => {
      timer = setTimeout(
        () => reject(new Error("The summariser did not finish in time.")),
        SUMMARY_ATTEMPT_TIMEOUT_MS,
      );
    });
    try {
      return await Promise.race([
        getStructuredAgentResponse({
          caller,
          prompt,
          schema,
          maxRetries,
          schemaName,
        }),
        timeout,
      ]);
    } catch (error) {
      throw attributeProviderAccountFailure(error, agent);
    }
  } finally {
    clearTimeout(timer);
    await manager.closeAgent(agent.id).catch(() => undefined);
    await manager.deleteAgentState(agent.id).catch(() => undefined);
  }
};

const CleanCutSummarySchema = z.object({
  summary: z.string().min(1),
});

/**
 * The items a clean cut summarises: everything since the previous clean cut,
 * starting with that cut's marker so its summary carries forward.
 */
export function selectCleanCutItems(items: readonly AgentTimelineItem[]): AgentTimelineItem[] {
  for (let index = items.length - 1; index >= 0; index -= 1) {
    const item = items[index];
    if (item.type === "compaction" && item.cleanCut) {
      return items.slice(index);
    }
  }
  return [...items];
}

export function buildCleanCutTranscript(items: readonly AgentTimelineItem[]): string {
  const transcript = curateAgentActivity(selectCleanCutItems(items), {
    labelAssistantMessages: true,
    includeKinds: ["user_message", "assistant_message", "tool_call", "todo", "error", "compaction"],
  });
  if (transcript.length <= TRANSCRIPT_HEAD_CHARS + TRANSCRIPT_TAIL_CHARS) {
    return transcript;
  }
  return [
    transcript.slice(0, TRANSCRIPT_HEAD_CHARS),
    "\n[... middle of the conversation omitted ...]\n",
    transcript.slice(-TRANSCRIPT_TAIL_CHARS),
  ].join("");
}

export function buildCleanCutSummaryPrompt(input: { transcript: string; cwd: string }): string {
  return [
    "You are writing a handover note so a fresh coding agent can continue a session without its history.",
    "Do not use any tools: you have no access to the workspace. Answer from the transcript alone,",
    "in a single reply.",
    "",
    `Workspace: ${input.cwd}`,
    "",
    "The transcript below shows user messages, assistant messages and the tool calls the agent made",
    "(names and short arguments only; tool output is omitted). The workspace files already contain",
    "the agent's changes, so describe them by file and purpose rather than repeating code.",
    "",
    "Write a concise summary (aim for under 600 words) in Markdown with these sections:",
    "- Goal: what the user is trying to achieve overall.",
    "- User decisions and constraints: every explicit instruction, preference or rejected approach,",
    "  quoting the user where the wording matters.",
    "- Done so far: what was changed, which files, and what was verified (tests, builds).",
    "- In progress: what was happening when the conversation ended, including open problems.",
    "- Next steps: what the agent should do next, if known.",
    "",
    "<transcript>",
    input.transcript,
    "</transcript>",
  ].join("\n");
}

/** Opens the machine-readable block at the top of the first message after a cut. */
export const CLEAN_CUT_METADATA_OPEN = "<frogg_clean_cut_metadata>";
export const CLEAN_CUT_METADATA_CLOSE = "</frogg_clean_cut_metadata>";
const CLEAN_CUT_SUMMARY_OPEN = "<clean_cut_summary>";
const CLEAN_CUT_SUMMARY_CLOSE = "</clean_cut_summary>";
const CLEAN_CUT_PREAMBLE_END = "The user's message follows.\n\n";

/**
 * The JSON inside `<frogg_clean_cut_metadata>`: everything Frogg knows about
 * the cut, written into the provider transcript itself so the cut and the
 * conversation before it can be rebuilt from the provider's history alone,
 * and so the agent knows where the earlier transcripts are on disk.
 */
export interface CleanCutMetadata {
  version: 1;
  /** The Frogg agent the conversation belongs to. */
  agentId: string;
  cutAt?: string;
  reason?: string;
  previous: {
    provider?: string;
    model?: string;
    sessionId?: string;
    /** Context the ended conversation held: what continuing it would have re-read. */
    contextTokens?: number;
    idleMs?: number;
    /** `cold`: continuing would have re-read `contextTokens` without the prompt cache. */
    cacheState?: string;
    transcriptPath?: string;
    /** What the next message would have paid to re-read `contextTokens` on `model` (USD). */
    continuationCostUsd?: { warm: number; cold: number };
  };
  next: {
    provider?: string;
    model?: string;
    /** What the first message pays on `model` to read the summary, when the model changed (USD). */
    preambleCostUsd?: number;
  };
  summary: { model?: string; usage?: CleanCutMarker["summaryUsage"]; costUsd?: number };
  /** Transcripts of conversations ended by earlier cuts, oldest first. */
  earlierTranscriptPaths?: string[];
}

export function buildCleanCutMetadata(
  agentId: string,
  marker: CleanCutMarker,
  earlierTranscriptPaths: readonly string[] = [],
): CleanCutMetadata {
  return {
    version: 1,
    agentId,
    ...(marker.cutAt ? { cutAt: marker.cutAt } : {}),
    ...(marker.reason ? { reason: marker.reason } : {}),
    previous: {
      ...(marker.previousProvider ? { provider: marker.previousProvider } : {}),
      ...(marker.previousModel ? { model: marker.previousModel } : {}),
      ...(marker.previousSessionId ? { sessionId: marker.previousSessionId } : {}),
      ...(marker.previousContextTokens !== undefined
        ? { contextTokens: marker.previousContextTokens }
        : {}),
      ...(marker.previousIdleMs !== undefined ? { idleMs: marker.previousIdleMs } : {}),
      ...(marker.previousCacheState ? { cacheState: marker.previousCacheState } : {}),
      ...(marker.previousTranscriptPath ? { transcriptPath: marker.previousTranscriptPath } : {}),
      ...(marker.previousContinuationCostUsd
        ? { continuationCostUsd: marker.previousContinuationCostUsd }
        : {}),
    },
    next: {
      ...(marker.provider ? { provider: marker.provider } : {}),
      ...(marker.model ? { model: marker.model } : {}),
      ...(marker.nextPreambleCostUsd !== undefined
        ? { preambleCostUsd: marker.nextPreambleCostUsd }
        : {}),
    },
    summary: {
      ...(marker.summaryModel ? { model: marker.summaryModel } : {}),
      ...(marker.summaryUsage ? { usage: marker.summaryUsage } : {}),
      ...(marker.summaryCostUsd !== undefined ? { costUsd: marker.summaryCostUsd } : {}),
    },
    ...(earlierTranscriptPaths.length > 0
      ? { earlierTranscriptPaths: [...earlierTranscriptPaths] }
      : {}),
  };
}

/** The marker a metadata block stands for; the summary travels beside it. */
export function cleanCutMarkerFromMetadata(
  metadata: CleanCutMetadata,
  summary: string,
): CleanCutMarker {
  const { previous, next } = metadata;
  return {
    summary,
    ...(previous.sessionId ? { previousSessionId: previous.sessionId } : {}),
    ...(previous.provider ? { previousProvider: previous.provider } : {}),
    ...(previous.model ? { previousModel: previous.model } : {}),
    ...(next.provider ? { provider: next.provider } : {}),
    ...(next.model ? { model: next.model } : {}),
    ...(metadata.summary.model ? { summaryModel: metadata.summary.model } : {}),
    ...(metadata.summary.usage ? { summaryUsage: metadata.summary.usage } : {}),
    ...(previous.contextTokens !== undefined
      ? { previousContextTokens: previous.contextTokens }
      : {}),
    ...(metadata.reason ? { reason: metadata.reason } : {}),
    ...(metadata.cutAt ? { cutAt: metadata.cutAt } : {}),
    ...(previous.transcriptPath ? { previousTranscriptPath: previous.transcriptPath } : {}),
    ...(previous.idleMs !== undefined ? { previousIdleMs: previous.idleMs } : {}),
    ...(previous.cacheState ? { previousCacheState: previous.cacheState } : {}),
    ...(previous.continuationCostUsd
      ? { previousContinuationCostUsd: previous.continuationCostUsd }
      : {}),
    ...(metadata.summary.costUsd !== undefined ? { summaryCostUsd: metadata.summary.costUsd } : {}),
    ...(next.preambleCostUsd !== undefined ? { nextPreambleCostUsd: next.preambleCostUsd } : {}),
  };
}

/**
 * What the provider receives for the first message after a clean cut: a
 * metadata block for Frogg, the summary clearly marked as context, then the
 * user's own message.
 */
export function prependCleanCutSummary(
  prompt: AgentPromptInput,
  marker: CleanCutMarker,
  context: { agentId: string; earlierTranscriptPaths?: readonly string[] },
): AgentPromptInput {
  const metadata = buildCleanCutMetadata(
    context.agentId,
    marker,
    context.earlierTranscriptPaths ?? [],
  );
  const transcripts = [
    ...(metadata.earlierTranscriptPaths ?? []),
    ...(marker.previousTranscriptPath ? [marker.previousTranscriptPath] : []),
  ];
  const lookup =
    transcripts.length > 0
      ? [
          "",
          "The full earlier conversation is still on disk. When you need a detail this summary leaves",
          "out (an exact error, a decision's reasoning, a command that was run), search it, most recent",
          "last (JSON lines; grep it rather than reading it whole):",
          ...transcripts.map((path) => `- ${path}`),
        ]
      : [];
  const preamble = [
    CLEAN_CUT_METADATA_OPEN,
    JSON.stringify(metadata),
    CLEAN_CUT_METADATA_CLOSE,
    CLEAN_CUT_SUMMARY_OPEN,
    "This conversation continues earlier work in this workspace. The earlier conversation was ended",
    "to save tokens (a clean cut) and is not in your context; this is a summary of it. The workspace",
    "files already reflect that work, so read them rather than assuming their contents.",
    ...lookup,
    "",
    "<summary>",
    marker.summary.trim(),
    "</summary>",
    CLEAN_CUT_SUMMARY_CLOSE,
    "",
    "The user's message follows.",
    "",
  ].join("\n");
  if (typeof prompt === "string") {
    return `${preamble}\n${prompt}`;
  }
  return [{ type: "text", text: preamble }, ...prompt];
}

export interface ParsedCleanCutPreamble {
  /** Absent when the preamble predates the metadata block. */
  metadata?: CleanCutMetadata;
  summary: string;
  /** What the user actually wrote. */
  userText: string;
}

/**
 * Splits a first-message-after-a-cut, as the provider recorded it, back into
 * the cut and what the user wrote. Returns null for any other message.
 * COMPAT(cleanCutMetadata): also reads the v1.6.2 preamble, which had no metadata.
 */
export function parseCleanCutPreamble(text: string): ParsedCleanCutPreamble | null {
  let rest = text;
  let metadata: CleanCutMetadata | undefined;
  if (rest.startsWith(CLEAN_CUT_METADATA_OPEN)) {
    const close = rest.indexOf(CLEAN_CUT_METADATA_CLOSE);
    if (close < 0) return null;
    try {
      const parsed = JSON.parse(rest.slice(CLEAN_CUT_METADATA_OPEN.length, close)) as unknown;
      if (isCleanCutMetadata(parsed)) metadata = parsed;
    } catch {
      // A damaged block still has a summary and a user message behind it.
    }
    rest = rest.slice(close + CLEAN_CUT_METADATA_CLOSE.length).replace(/^\n/, "");
  }
  if (!rest.startsWith(CLEAN_CUT_SUMMARY_OPEN)) return null;
  const summaryClose = rest.lastIndexOf(CLEAN_CUT_SUMMARY_CLOSE);
  if (summaryClose < 0) return null;
  const body = rest.slice(CLEAN_CUT_SUMMARY_OPEN.length, summaryClose);
  const summary = extractSummary(body);
  let userText = rest.slice(summaryClose + CLEAN_CUT_SUMMARY_CLOSE.length);
  const end = userText.indexOf(CLEAN_CUT_PREAMBLE_END);
  userText = end >= 0 ? userText.slice(end + CLEAN_CUT_PREAMBLE_END.length) : userText.trimStart();
  return { ...(metadata ? { metadata } : {}), summary, userText: userText.replace(/^\n/, "") };
}

function extractSummary(body: string): string {
  const tagged = /<summary>\n([\s\S]*)\n<\/summary>/.exec(body);
  if (tagged) return tagged[1].trim();
  // COMPAT(cleanCutMetadata): the v1.6.2 summary followed a one-paragraph intro.
  const blank = body.indexOf("\n\n");
  return (blank >= 0 ? body.slice(blank + 2) : body).trim();
}

function isCleanCutMetadata(value: unknown): value is CleanCutMetadata {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Record<string, unknown>;
  return (
    record.version === 1 &&
    typeof record.agentId === "string" &&
    typeof record.previous === "object" &&
    record.previous !== null &&
    typeof record.next === "object" &&
    record.next !== null &&
    typeof record.summary === "object" &&
    record.summary !== null
  );
}

/**
 * Where the conversation lands after the cut. The summary is written here: a
 * cut is often made because the source account hit its usage limit, and the
 * cost then lands on the account the conversation will bill to next.
 */
export interface CleanCutDestination {
  provider: string;
  /** `null` (or omitted) is the provider's default account. */
  providerAccountId?: string | null;
  model?: string;
}

export function resolveCleanCutDestination(
  agent: Pick<ManagedAgent, "provider" | "config">,
  target: CleanCutTarget,
): CleanCutDestination {
  const provider = target.provider ?? agent.provider;
  // Moving provider starts on its default account and model unless named.
  const kept: { providerAccountId?: string | null; model?: string | null } =
    provider === agent.provider ? agent.config : {};
  const providerAccountId =
    target.providerAccountId === undefined ? kept.providerAccountId : target.providerAccountId;
  const model = target.model === undefined ? kept.model : target.model;
  return {
    provider,
    // Keep an explicit `null`: dropping it left the summariser's account to
    // the daemon-wide active one, which may be another person's sign-in.
    ...(providerAccountId !== undefined ? { providerAccountId } : {}),
    ...(model ? { model } : {}),
  };
}

/**
 * The summariser candidates, in order:
 * 1. the summary model configured for the destination provider,
 * 2. the global summary model,
 * 3. the cheapest known model on the destination provider,
 * 4. the destination model: dearer, but still reading the stripped
 *    transcript rather than the whole context.
 *
 * A configured model the provider does not currently offer (provider missing,
 * disabled, or model not in its list) is skipped with a log line rather than
 * tried and failed, so the next candidate answers without a wasted attempt.
 */
export async function resolveCleanCutSummaryCandidates(
  deps: CleanCutDeps,
  agent: Pick<ManagedAgent, "id" | "cwd">,
  destination: CleanCutDestination,
): Promise<StructuredGenerationProvider[]> {
  const entries = await deps.providerSnapshotManager.listProviders({
    cwd: agent.cwd,
    wait: true,
  });
  const settings = deps.getCleanCutSettings?.();
  const configured = [
    { source: "provider", wanted: settings?.providers?.[destination.provider]?.summaryModel },
    { source: "global", wanted: settings?.summaryModel },
  ];
  const candidates: StructuredGenerationProvider[] = [];
  for (const { source, wanted } of configured) {
    if (!wanted) continue;
    const resolved = resolveConfiguredSummaryModel(entries, wanted);
    if ("unavailable" in resolved) {
      deps.logger.warn(
        {
          agentId: agent.id,
          source,
          summaryProvider: wanted.provider,
          summaryModel: wanted.model,
          reason: resolved.unavailable,
        },
        "Configured clean cut summary model is unavailable; trying the next candidate",
      );
    } else {
      candidates.push(resolved);
    }
  }
  candidates.push(...resolveDefaultSummaryModels(entries, destination.provider));
  candidates.push({
    provider: destination.provider,
    ...(destination.model ? { model: destination.model } : {}),
  });
  const seen = new Set<string>();
  return candidates.filter((candidate) => {
    const key = `${candidate.provider}\0${candidate.model ?? ""}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

type ProviderEntries = Awaited<
  ReturnType<CleanCutDeps["providerSnapshotManager"]["listProviders"]>
>;

function withThinking(
  provider: string,
  model: AgentModelDefinition,
  preferred: string | undefined,
): StructuredGenerationProvider {
  const thinkingOptionId =
    preferred && model.thinkingOptions?.some((option) => option.id === preferred)
      ? preferred
      : model.defaultThinkingOptionId;
  return { provider, model: model.id, ...(thinkingOptionId ? { thinkingOptionId } : {}) };
}

function resolveConfiguredSummaryModel(
  entries: ProviderEntries,
  wanted: CleanCutSummaryModel,
): StructuredGenerationProvider | { unavailable: string } {
  const entry = entries.find((candidate) => candidate.provider === wanted.provider);
  if (!entry) return { unavailable: "provider_missing" };
  if (!entry.enabled) return { unavailable: "provider_disabled" };
  const model = entry.models?.find((candidate) => candidate.id === wanted.model);
  if (!model) return { unavailable: "model_missing" };
  return withThinking(wanted.provider, model, wanted.thinkingOptionId);
}

/** The cheapest known models on the agent's own provider, by name. */
function resolveDefaultSummaryModels(
  entries: ProviderEntries,
  provider: string,
): StructuredGenerationProvider[] {
  const entry = entries.find((candidate) => candidate.provider === provider);
  const models = entry?.enabled ? (entry.models ?? []) : [];
  return DEFAULT_STRUCTURED_GENERATION_PROVIDERS.flatMap((identifier) => {
    const needle = identifier.modelSubstring.toLowerCase();
    const model = models.find((candidate) =>
      [candidate.id, candidate.label].some((value) => value.toLowerCase().includes(needle)),
    );
    return model ? [withThinking(provider, model, identifier.thinkingOptionId)] : [];
  });
}

async function generateCleanCutSummary(
  deps: CleanCutDeps,
  agent: ManagedAgent,
  destination: CleanCutDestination,
  transcript: string,
  summariser?: CleanCutSummariser,
): Promise<{
  summary: string;
  summaryModel: string | undefined;
  summaryProvider: string | undefined;
  summaryUsage: CleanCutUsage | undefined;
}> {
  const prompt = buildCleanCutSummaryPrompt({ transcript, cwd: agent.cwd });
  const baseOverrides = {
    title: "Clean cut summary",
    internal: true,
  } satisfies Omit<AgentSessionConfig, "provider" | "cwd" | "model" | "thinkingOptionId">;
  // Remember which candidate answered, so the marker can name the model.
  let summaryModel: string | undefined;
  let summaryProvider: string | undefined;
  // Every attempt is billed, failed candidates and retries included.
  let summaryUsage: CleanCutUsage | undefined;
  const recordUsage = (usage: AgentUsage) => {
    summaryUsage = addUsage(summaryUsage, usage);
  };
  const runOne = deps.runner ?? runSummariserAgent;
  const runner: SummariserRunner = async (options) => {
    const result = await runOne(options, recordUsage);
    summaryModel = options.agentConfig.model;
    summaryProvider = options.agentConfig.provider;
    return result;
  };
  const generate = (
    providers: StructuredGenerationProvider[],
    overrides: Omit<AgentSessionConfig, "provider" | "cwd" | "model" | "thinkingOptionId">,
  ) =>
    generateStructuredAgentResponseWithFallback({
      manager: deps.agentManager,
      cwd: agent.cwd,
      prompt,
      schema: CleanCutSummarySchema,
      schemaName: "CleanCutSummary",
      maxRetries: 1,
      providers,
      persistSession: false,
      agentConfigOverrides: overrides,
      logger: deps.logger,
      runner,
    });

  // Every candidate names its account. The destination's provider runs on the
  // destination account; a summary model configured on another provider runs
  // on that provider's default account. Leaving it unset would launch on the
  // daemon-wide active account instead, which can be someone else's sign-in.
  const candidates = summariser
    ? [resolveSummariserOverride(summariser)]
    : await resolveCleanCutSummaryCandidates(deps, agent, destination);
  if (!summariser) {
    for (const candidate of candidates) {
      candidate.providerAccountId =
        candidate.provider === destination.provider
          ? (destination.providerAccountId ?? null)
          : null;
    }
  }
  try {
    const result = await generate(candidates, baseOverrides);
    return { summary: result.summary.trim(), summaryModel, summaryProvider, summaryUsage };
  } catch (error) {
    // Unless the owner configured a summary model elsewhere, only the
    // destination provider and account are tried: summarising on another would
    // bill an account the conversation is not moving to.
    deps.logger.warn(
      { err: error, agentId: agent.id, provider: destination.provider },
      "Clean cut summary failed on every candidate",
    );
    throw new CleanCutError(
      await describeCleanCutFailure(deps, agent, error, {
        provider: candidates[0]?.provider ?? destination.provider,
        providerAccountId: candidates[0]?.providerAccountId ?? null,
        tried: candidates.map((candidate) => candidate.model ?? "default model"),
      }),
      { cause: error },
    );
  }
}

function resolveSummariserOverride(summariser: CleanCutSummariser): StructuredGenerationProvider {
  return {
    provider: summariser.provider,
    ...(summariser.model ? { model: summariser.model } : {}),
    ...(summariser.thinkingOptionId ? { thinkingOptionId: summariser.thinkingOptionId } : {}),
    providerAccountId: summariser.providerAccountId ?? null,
  };
}

/** The structured, user-facing reason a summary could not be written. */
async function describeCleanCutFailure(
  deps: CleanCutDeps,
  agent: Pick<ManagedAgent, "cwd">,
  error: unknown,
  first: { provider: string; providerAccountId: string | null; tried: string[] },
): Promise<CleanCutFailure> {
  const fallback = error instanceof StructuredAgentFallbackError ? error : undefined;
  const accountFailure =
    error instanceof ProviderAccountFailureError ? error : fallback?.accountFailures[0];
  const providerLabel = async (provider: string): Promise<string> => {
    try {
      const entries = await deps.providerSnapshotManager.listProviders({ cwd: agent.cwd });
      const label = entries.find((entry) => entry.provider === provider)?.label;
      if (label) return label;
    } catch {
      // fall through to the id
    }
    return provider.charAt(0).toUpperCase() + provider.slice(1);
  };
  const accountName = (provider: string, accountId: string | null): string | null => {
    try {
      return deps.describeProviderAccount?.(provider, accountId) ?? null;
    } catch {
      return null;
    }
  };

  if (accountFailure) {
    const provider = accountFailure.provider ?? first.provider;
    const providerAccountId = accountFailure.providerAccountId ?? null;
    const name = accountName(provider, providerAccountId);
    return {
      code: accountFailure.kind === "auth" ? "auth_expired" : "usage_limit",
      provider,
      providerAccountId,
      accountName: name,
      message: describeProviderAccountFailure(accountFailure, {
        providerLabel: await providerLabel(provider),
        ...(name ? { accountName: name } : {}),
      }),
    };
  }

  const name = accountName(first.provider, first.providerAccountId);
  const base = {
    provider: first.provider,
    providerAccountId: first.providerAccountId,
    accountName: name,
  };
  const label = await providerLabel(first.provider);
  if (fallback && fallback.attempts.length > 0 && fallback.attempts.every((a) => !a.available)) {
    return {
      ...base,
      code: "unavailable",
      message: `${label} is not available to write the summary right now.`,
    };
  }
  const causes = fallback ? fallback.errors : [error];
  if (causes.length > 0 && causes.every((cause) => cause instanceof StructuredAgentResponseError)) {
    return {
      ...base,
      code: "schema_mismatch",
      message: `${label} did not return a usable summary (tried ${first.tried.join(", ")}). Try another model.`,
    };
  }
  const detail = error instanceof Error ? error.message : String(error);
  return {
    ...base,
    code: "unknown",
    message: `Could not write the clean cut summary on ${label} (tried ${first.tried.join(", ")}): ${detail}`,
  };
}

function movesAgent(agent: ManagedAgent, target: CleanCutTarget): boolean {
  return (
    (target.provider !== undefined && target.provider !== agent.provider) ||
    (target.providerAccountId !== undefined &&
      target.providerAccountId !== agent.config.providerAccountId) ||
    (target.model !== undefined && target.model !== agent.config.model)
  );
}

function readTranscriptPath(agent: ManagedAgent): string | undefined {
  try {
    return agent.session?.getTranscriptPath?.() ?? undefined;
  } catch {
    return undefined;
  }
}

/**
 * How long the ended conversation sat idle, and whether its prompt cache had
 * gone cold by the cut: what continuing it instead would have cost.
 */
function describeCacheState(
  agent: ManagedAgent,
  now: Date,
  settings: MutableCleanCutConfig | undefined,
): { idleMs?: number; cacheState: "warm" | "cold" | "unknown" } {
  const lastUsageAt = agent.lastUsageAt;
  if (!lastUsageAt) return { cacheState: "unknown" };
  const idleMs = Math.max(0, now.getTime() - lastUsageAt.getTime());
  const threshold = resolveIdleThresholdMs(agent.provider, settings);
  if (threshold === null) return { idleMs, cacheState: "unknown" };
  return { idleMs, cacheState: idleMs > threshold ? "cold" : "warm" };
}

/**
 * The trade a cut makes, priced per model: re-reading the old context on the
 * old model, against the summary on the summariser's model plus, when the
 * model changes, the new model reading that summary. Each figure is left out
 * when its model has no known price.
 */
export function estimateCleanCutCosts(input: {
  previousProvider: string;
  previousModel: string | undefined;
  contextTokens: number | undefined;
  summaryProvider: string | undefined;
  summaryModel: string | undefined;
  summaryUsage: CleanCutUsage | undefined;
  nextProvider: string;
  nextModel: string | undefined;
  summary: string;
}): Pick<CleanCutMarker, "previousContinuationCostUsd" | "summaryCostUsd" | "nextPreambleCostUsd"> {
  const previousPrice = getModelPrice(input.previousProvider, input.previousModel);
  const continuation =
    previousPrice && input.contextTokens
      ? estimateContextReadCostUsd(previousPrice, input.contextTokens)
      : undefined;
  let summaryCostUsd = input.summaryUsage?.totalCostUsd;
  if (summaryCostUsd === undefined && input.summaryUsage) {
    const summaryPrice = getModelPrice(input.summaryProvider, input.summaryModel);
    if (summaryPrice) summaryCostUsd = estimateUsageCostUsd(summaryPrice, input.summaryUsage);
  }
  const modelChanged =
    (input.nextModel ?? "") !== (input.previousModel ?? "") ||
    input.nextProvider !== input.previousProvider;
  const nextPrice = modelChanged ? getModelPrice(input.nextProvider, input.nextModel) : undefined;
  const nextPreambleCostUsd = nextPrice
    ? estimateContextReadCostUsd(nextPrice, estimateTextTokens(input.summary)).cold
    : undefined;
  return {
    ...(continuation ? { previousContinuationCostUsd: continuation } : {}),
    ...(summaryCostUsd !== undefined ? { summaryCostUsd } : {}),
    ...(nextPreambleCostUsd !== undefined ? { nextPreambleCostUsd } : {}),
  };
}

/** `unchanged`: nothing new since the previous cut and no move, so nothing was done. */
export type CleanCutOutcome = "cut" | "unchanged";

/**
 * Summarise, start the fresh provider session, then record the cut in the
 * timeline. The marker goes in last: it is what primes the next message, so it
 * must only exist once the new session does.
 */
export async function runCleanCut(
  deps: CleanCutDeps,
  input: {
    agentId: string;
    target: CleanCutTarget;
    reason?: CleanCutMarker["reason"];
    /** COMPAT(agentCleanCutSummariser): added in v1.6.9. */
    summariser?: CleanCutSummariser;
  },
): Promise<CleanCutOutcome> {
  const agent = deps.agentManager.getAgent(input.agentId);
  if (!agent) {
    throw new Error(`Unknown agent "${input.agentId}".`);
  }
  if (agent.lifecycle === "running") {
    throw new Error("Wait for the agent to finish its turn before making a clean cut.");
  }
  const items = deps.agentManager.getTimeline(input.agentId);
  const selected = selectCleanCutItems(items);
  const { target } = input;
  const previousCut = selected[0]?.type === "compaction" ? selected[0].cleanCut : undefined;
  let summary: string;
  let summaryModel: string | undefined;
  let summaryProvider: string | undefined;
  let summaryUsage: CleanCutUsage | undefined;
  let transcriptChars = 0;
  if (selected.some((item) => item.type === "user_message")) {
    const transcript = buildCleanCutTranscript(items);
    transcriptChars = transcript.length;
    ({ summary, summaryModel, summaryProvider, summaryUsage } = await generateCleanCutSummary(
      deps,
      agent,
      resolveCleanCutDestination(agent, target),
      transcript,
      input.summariser,
    ));
  } else if (previousCut) {
    // Nothing new since the last cut: its summary still stands, and a cut is
    // only worth making to move somewhere else.
    if (!movesAgent(agent, target)) return "unchanged";
    summary = previousCut.summary;
    summaryModel = previousCut.summaryModel;
  } else {
    throw new Error("There is no conversation to summarise yet.");
  }

  const cutAt = new Date();
  const previous = {
    sessionId: agent.persistence?.sessionId,
    provider: agent.provider,
    model: agent.config.model,
    contextTokens: agent.lastUsage?.contextWindowUsedTokens,
    transcriptPath: readTranscriptPath(agent),
    ...describeCacheState(agent, cutAt, deps.getCleanCutSettings?.()),
  };
  const overrides: Partial<AgentSessionConfig> = {
    ...(target.provider ? { provider: target.provider } : {}),
    ...(target.providerAccountId !== undefined
      ? { providerAccountId: target.providerAccountId }
      : {}),
    ...(target.model !== undefined ? { model: target.model ?? undefined } : {}),
    ...(target.thinkingOptionId !== undefined
      ? { thinkingOptionId: target.thinkingOptionId ?? undefined }
      : {}),
  };
  const next = await deps.agentManager.startFreshAgentSession(input.agentId, overrides);

  const marker: CleanCutMarker = {
    summary,
    ...(previous.sessionId ? { previousSessionId: previous.sessionId } : {}),
    previousProvider: previous.provider,
    ...(previous.model ? { previousModel: previous.model } : {}),
    provider: next.provider,
    ...(next.config.model ? { model: next.config.model } : {}),
    ...(summaryModel ? { summaryModel } : {}),
    ...(summaryUsage ? { summaryUsage } : {}),
    ...(previous.contextTokens ? { previousContextTokens: previous.contextTokens } : {}),
    reason: input.reason ?? "manual",
    cutAt: cutAt.toISOString(),
    ...(previous.transcriptPath ? { previousTranscriptPath: previous.transcriptPath } : {}),
    ...(previous.idleMs !== undefined ? { previousIdleMs: previous.idleMs } : {}),
    previousCacheState: previous.cacheState,
    ...estimateCleanCutCosts({
      previousProvider: previous.provider,
      previousModel: previous.model,
      contextTokens: previous.contextTokens,
      summaryProvider,
      summaryModel,
      summaryUsage,
      nextProvider: next.provider,
      nextModel: next.config.model,
      summary,
    }),
  };
  await deps.agentManager.recordCleanCut(input.agentId, marker);
  deps.logger.info(
    {
      agentId: input.agentId,
      fromProvider: previous.provider,
      toProvider: next.provider,
      transcriptChars,
      summaryChars: summary.length,
      summaryModel,
      summaryUsage,
      previousContextTokens: previous.contextTokens,
      previousCacheState: previous.cacheState,
      previousContinuationCostUsd: marker.previousContinuationCostUsd,
      summaryCostUsd: marker.summaryCostUsd,
      reason: marker.reason,
    },
    "Clean cut completed",
  );
  return "cut";
}
