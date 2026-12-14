/**
 * Per-token list prices for the models whose prices are published and stable
 * enough to estimate with, used to tell users what a clean cut saves.
 *
 * Source: Anthropic first-party API list prices (platform.claude.com pricing,
 * as cached in the `claude-api` skill on 2026-11-03), USD per million tokens.
 * Cache reads are 0.1x input unless Anthropic lists another figure. Cache
 * writes follow the TTL: Claude Code writes its prompt cache with the one-hour
 * TTL (see `PROMPT_CACHE_TTL_MS` in `@frogg/protocol/prompt-cache`), billed at
 * 2x input; the five-minute TTL is 1.25x.
 *
 * Only Claude models are listed. No OpenAI/Codex table exists in this repo and
 * Codex is mostly subscription-billed, so a Codex model returns no price.
 * Unknown models return `undefined`: an estimate is left out, never guessed.
 */

export interface ModelPrice {
  /** Short display name, for example "Opus 5.5". */
  label: string;
  /** USD per million uncached input tokens. */
  inputPerMTok: number;
  /** USD per million cache-read input tokens. */
  cacheReadPerMTok: number;
  /** USD per million output tokens. */
  outputPerMTok: number;
  /** Above this many prompt tokens, `longContext` prices apply. */
  longContextAboveTokens?: number;
  longContext?: { inputPerMTok: number; cacheReadPerMTok: number; outputPerMTok: number };
}

/** One-hour cache writes cost twice the input price. */
export const ONE_HOUR_CACHE_WRITE_MULTIPLIER = 2;

function price(
  label: string,
  inputPerMTok: number,
  outputPerMTok: number,
  cacheReadPerMTok = inputPerMTok / 10,
): ModelPrice {
  return { label, inputPerMTok, cacheReadPerMTok, outputPerMTok };
}

/** Keyed by model id with no `claude-` prefix, date suffix or `[1m]` tag. */
const CLAUDE_PRICES: Readonly<Record<string, ModelPrice>> = {
  "fable-5-2": price("Fable 5.2", 8, 40, 0.2),
  "fable-5-1": price("Fable 5.1", 10, 50),
  "fable-5": price("Fable 5", 10, 50),
  "opus-5-5": price("Opus 5.5", 4, 20, 0.2),
  "opus-5": price("Opus 5", 5, 25),
  "opus-4-8": price("Opus 4.8", 5, 25),
  "opus-4-7": price("Opus 4.7", 5, 25),
  "opus-4-6": price("Opus 4.6", 5, 25),
  "sonnet-5-5": price("Sonnet 5.5", 2, 10, 0.1),
  "sonnet-5": price("Sonnet 5", 2, 10),
  "sonnet-4-6": price("Sonnet 4.6", 3, 15),
  "haiku-5-5": {
    ...price("Haiku 5.5", 0.1, 0.5),
    longContextAboveTokens: 100_000,
    longContext: { inputPerMTok: 0.5, cacheReadPerMTok: 0.05, outputPerMTok: 2.5 },
  },
  "haiku-4-5": price("Haiku 4.5", 1, 5),
};

/**
 * Claude Code's family aliases, which resolve to the current model of each
 * family. Only trusted on the `claude` provider, where the alias is Claude
 * Code's own.
 */
const CLAUDE_ALIASES: Readonly<Record<string, string>> = {
  opus: "opus-5-5",
  sonnet: "sonnet-5-5",
  haiku: "haiku-5-5",
  fable: "fable-5-2",
  // Claude Code's "Default (recommended)" is Opus 5.5 in its own model list.
  default: "opus-5-5",
};

function normaliseClaudeModelId(model: string): string {
  return model
    .trim()
    .toLowerCase()
    .replace(/\[[^\]]*\]$/, "")
    .replace(/^(anthropic\.|us\.anthropic\.)/, "")
    .replace(/^claude-/, "")
    .replace(/-\d{8}$/, "");
}

/** The list price of `model` on `provider`, or undefined when unknown. */
export function getModelPrice(
  provider: string | null | undefined,
  model: string | null | undefined,
): ModelPrice | undefined {
  if (!model) return undefined;
  const id = normaliseClaudeModelId(model);
  if (Object.hasOwn(CLAUDE_PRICES, id)) return CLAUDE_PRICES[id];
  if (provider === "claude" && Object.hasOwn(CLAUDE_ALIASES, id)) {
    return CLAUDE_PRICES[CLAUDE_ALIASES[id]];
  }
  return undefined;
}

function ratesFor(entry: ModelPrice, promptTokens: number) {
  return entry.longContext &&
    entry.longContextAboveTokens !== undefined &&
    promptTokens > entry.longContextAboveTokens
    ? entry.longContext
    : entry;
}

function round(usd: number): number {
  return Math.round(usd * 1_000_000) / 1_000_000;
}

/**
 * What re-reading `contextTokens` of prompt costs: from the cache when it is
 * warm, written to it again (one-hour TTL) when it is cold. Output is left out:
 * it is the same whether or not the conversation was cut.
 */
export function estimateContextReadCostUsd(
  entry: ModelPrice,
  contextTokens: number,
): { warm: number; cold: number } {
  const rates = ratesFor(entry, contextTokens);
  return {
    warm: round((contextTokens * rates.cacheReadPerMTok) / 1_000_000),
    cold: round((contextTokens * rates.inputPerMTok * ONE_HOUR_CACHE_WRITE_MULTIPLIER) / 1_000_000),
  };
}

/** The cost of one summariser run from its token counts. */
export function estimateUsageCostUsd(
  entry: ModelPrice,
  usage: { inputTokens?: number; cachedInputTokens?: number; outputTokens?: number },
): number {
  const input = usage.inputTokens ?? 0;
  const cached = Math.min(usage.cachedInputTokens ?? 0, input);
  const rates = ratesFor(entry, input);
  return round(
    ((input - cached) * rates.inputPerMTok +
      cached * rates.cacheReadPerMTok +
      (usage.outputTokens ?? 0) * rates.outputPerMTok) /
      1_000_000,
  );
}

/** A rough token count for text a model will read: four characters a token. */
export function estimateTextTokens(text: string): number {
  return Math.ceil(text.length / 4);
}
