import type { ForkTurnHandler } from "@/agent-stream/fork-turn-registry";
import type { MarkdownClipboardContent } from "@/utils/rich-clipboard";
import {
  createAssistantMessageClipboardContent,
  createAssistantSelectionClipboardContent,
  createGenericSelectionClipboardContent,
} from "./content.web";
import { snapSelectionToWords } from "./word-snap";

const ASSISTANT_MESSAGE_SELECTOR = '[data-testid="assistant-message"]';

export function closestAssistantMessage(node: Node | null): Element | null {
  const element = node instanceof Element ? node : (node?.parentElement ?? null);
  return element?.closest(ASSISTANT_MESSAGE_SELECTOR) ?? null;
}

export function readSelectedMarkdown(): string | null {
  const selection = window.getSelection();
  snapSelectionToWords(selection);
  const content = createAssistantSelectionClipboardContent(selection);
  const markdown = content?.markdown ?? selection?.toString() ?? "";
  return markdown.trim() ? markdown : null;
}

/** What the timeline context menu acts on, captured when it opens. */
export interface TimelineMenuSubject {
  /** The selection as Markdown, or null when nothing in the timeline is selected. */
  selectionMarkdown: string | null;
  /** The selection as copied by Ctrl+C (plain text and html), for Copy. */
  selectionClipboard: MarkdownClipboardContent | null;
  /** The selection snapped to whole words, as Reply quotes it. */
  quoteMarkdown: string | null;
  /** The right-clicked assistant message, for Copy as Markdown without a selection. */
  messageMarkdown: string | null;
  fork: ForkTurnHandler | null;
}

const NATIVE_MENU_SELECTOR =
  'input, textarea, select, [contenteditable=""], [contenteditable="true"], a[href], img';

/** Builds the menu subject for a right click, or null to leave the platform menu alone. */
export function resolveTimelineMenuSubject(input: {
  root: Element;
  target: EventTarget | null;
  canQuote: boolean;
  forkFor: (message: Element) => ForkTurnHandler | null;
}): TimelineMenuSubject | null {
  const { root, target } = input;
  if (!(target instanceof Element) || !root.contains(target)) return null;
  if (target.closest(NATIVE_MENU_SELECTOR) || (target as HTMLElement).isContentEditable) {
    return null;
  }
  const selection = window.getSelection();
  const hasSelection =
    !!selection &&
    selection.rangeCount === 1 &&
    !selection.isCollapsed &&
    root.contains(selection.getRangeAt(0).commonAncestorContainer) &&
    selection.toString().trim().length > 0;
  const selectionContent = hasSelection
    ? createAssistantSelectionClipboardContent(selection)
    : null;
  const selectionClipboard = hasSelection
    ? (selectionContent ?? createGenericSelectionClipboardContent(selection))
    : null;
  const selectionMarkdown = hasSelection
    ? (selectionContent?.markdown ?? selectionClipboard?.plainText ?? selection.toString())
    : null;
  const quoteMarkdown = hasSelection && input.canQuote ? readSelectedMarkdown() : null;
  const message = closestAssistantMessage(target);
  const messageMarkdown = message
    ? (createAssistantMessageClipboardContent(message)?.markdown ?? null)
    : null;
  const fork = message ? input.forkFor(message) : null;
  if (!selectionMarkdown && !messageMarkdown && !fork) return null;
  return { selectionMarkdown, selectionClipboard, quoteMarkdown, messageMarkdown, fork };
}
