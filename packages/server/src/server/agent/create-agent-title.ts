import { MAX_EXPLICIT_AGENT_TITLE_CHARS } from "@frogg/protocol/agent-title-limits";
import type { FirstAgentContext } from "@frogg/protocol/messages";

const MAX_INITIAL_AGENT_TITLE_CHARS = Math.min(60, MAX_EXPLICIT_AGENT_TITLE_CHARS);

const LEADING_QUOTE_MARKERS = /^(?:\s*>)+\s*/;

/**
 * A title never shows markdown quote markers. A title that is a quote
 * (`> text`, `>> text`) becomes the text in typographic quotes, so every client
 * shows it as a quote without parsing markdown.
 */
export function stripTitleQuoteMarkers(title: string): string {
  const trimmed = title.trim();
  if (!trimmed.startsWith(">")) {
    return trimmed;
  }
  const text = trimmed.replace(LEADING_QUOTE_MARKERS, "").trim();
  return text ? `\u201c${text}\u201d` : "";
}

function deriveInitialAgentTitle(prompt: string): string | null {
  const lines = prompt
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  // A reply that quotes the agent is named for what the user wrote, not the quote.
  const ownLine = lines.find((line) => !line.startsWith(">"));
  if (!ownLine) {
    const quoted = lines
      .map((line) => line.replace(LEADING_QUOTE_MARKERS, "").trim())
      .find((line) => line.length > 0);
    if (!quoted) {
      return null;
    }
    const clampedQuote = quoted
      .replace(/\s+/g, " ")
      .slice(0, MAX_INITIAL_AGENT_TITLE_CHARS - 2)
      .trim();
    return `\u201c${clampedQuote}\u201d`;
  }
  const firstContentLine = ownLine;
  const normalized = firstContentLine.replace(/\s+/g, " ").trim();
  if (!normalized) {
    return null;
  }
  const clamped = normalized.slice(0, MAX_INITIAL_AGENT_TITLE_CHARS).trim();
  return clamped.length > 0 ? clamped : null;
}

export function resolveCreateAgentTitles(options: {
  configTitle?: string | null;
  initialPrompt?: string | null;
}): { explicitTitle: string | null; provisionalTitle: string | null } {
  const explicitTitle =
    typeof options.configTitle === "string" && options.configTitle.trim().length > 0
      ? stripTitleQuoteMarkers(options.configTitle) || null
      : null;
  const trimmedPrompt = options.initialPrompt?.trim();
  const provisionalTitle =
    explicitTitle ?? (trimmedPrompt ? deriveInitialAgentTitle(trimmedPrompt) : null);

  return {
    explicitTitle,
    provisionalTitle,
  };
}

export function resolveFirstAgentPromptTitle(firstAgentContext?: FirstAgentContext): string | null {
  return (
    resolveCreateAgentTitles({
      initialPrompt: firstAgentContext?.prompt,
    }).provisionalTitle ?? null
  );
}
