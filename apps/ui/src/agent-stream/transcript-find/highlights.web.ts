import { findTextRanges } from "./model";

/**
 * Marks find matches with the CSS Custom Highlight API, so the transcript's
 * renderers (markdown, code blocks, peer messages) need no find-specific markup and
 * a match is marked across inline formatting. Highlights are one registry per
 * document, so every open find contributes its ranges to the same two names.
 */

const MATCH_HIGHLIGHT = "frogg-transcript-find";
const CURRENT_HIGHLIGHT = "frogg-transcript-find-current";
const STYLE_ELEMENT_ID = "frogg-transcript-find-style";
const HIGHLIGHT_CSS = `
::highlight(${MATCH_HIGHLIGHT}) { background-color: rgba(255, 213, 0, 0.45); }
::highlight(${CURRENT_HIGHLIGHT}) { background-color: rgb(255, 150, 50); color: #000; }
`;

interface InstanceRanges {
  matches: Range[];
  current: Range[];
}

const instances = new Map<string, InstanceRanges>();
let reportedMissingSupport = false;

export function supportsTranscriptFindHighlights(): boolean {
  const supported =
    typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight !== "undefined";
  if (!supported && !reportedMissingSupport) {
    reportedMissingSupport = true;
    // A known capability gap (older Firefox, Safari < 17.2): find still navigates.
    console.warn("CSS Custom Highlight API unavailable: transcript find matches are not marked");
  }
  return supported;
}

function ensureStyle(): void {
  if (document.getElementById(STYLE_ELEMENT_ID)) return;
  const style = document.createElement("style");
  style.id = STYLE_ELEMENT_ID;
  style.textContent = HIGHLIGHT_CSS;
  document.head.appendChild(style);
}

function publish(): void {
  const matches: Range[] = [];
  const current: Range[] = [];
  for (const ranges of instances.values()) {
    matches.push(...ranges.matches);
    current.push(...ranges.current);
  }
  CSS.highlights.set(MATCH_HIGHLIGHT, new Highlight(...matches));
  CSS.highlights.set(CURRENT_HIGHLIGHT, new Highlight(...current));
}

/**
 * The block a text node flows in. react-native-web renders some inline content as
 * block-level elements inside an inline-level one (a link is a block span inside an
 * inline-flex Pressable), so the block is the first non-inline element above the
 * outermost inline-level ancestor, not simply the nearest non-inline element.
 */
function blockOf(node: Node, root: Node, displays: Map<Element, boolean>): Element | null {
  let block: Element | null = null;
  for (let element = node.parentElement; element; element = element.parentElement) {
    let isInline = displays.get(element);
    if (isInline === undefined) {
      isInline = getComputedStyle(element).display.startsWith("inline");
      displays.set(element, isInline);
    }
    if (isInline) block = null;
    else block ??= element;
    if (element === root) break;
  }
  return block;
}

/**
 * Every match of `query` in the text under `root`, in document order. With
 * `separateBlocks`, a match never spans two block elements (a heading and the
 * paragraph after it); inline content such as bold, code and links still joins.
 */
export function findTextRangesIn(
  root: Node,
  query: string,
  options: { separateBlocks?: boolean } = {},
): Range[] {
  const nodes: Text[] = [];
  const starts: number[] = [];
  let text = "";
  let previousBlock: Element | null = null;
  const displays = new Map<Element, boolean>();
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const textNode = node as Text;
    if (options.separateBlocks) {
      // A line break no single-line query contains keeps matches inside one block.
      const block = blockOf(textNode, root, displays);
      if (nodes.length > 0 && block !== previousBlock) text += "\n";
      previousBlock = block;
    }
    nodes.push(textNode);
    starts.push(text.length);
    text += textNode.data;
  }
  if (nodes.length === 0) return [];

  // Offsets into the concatenated text map back to (node, offset) by scanning
  // forward; matches arrive in order, so the scan never restarts.
  let nodeIndex = 0;
  const locate = (offset: number, isEnd: boolean): [Text, number] => {
    while (nodeIndex < nodes.length - 1) {
      const nextStart = starts[nodeIndex + 1] as number;
      if (offset < nextStart || (isEnd && offset === nextStart)) break;
      nodeIndex += 1;
    }
    return [nodes[nodeIndex] as Text, offset - (starts[nodeIndex] as number)];
  };

  return findTextRanges(text, query).map(({ start, end }) => {
    const range = document.createRange();
    range.setStart(...locate(start, false));
    range.setEnd(...locate(end, true));
    return range;
  });
}

export function setTranscriptFindHighlights(input: {
  instanceId: string;
  root: Element;
  query: string;
  currentRowId: string | null;
}): void {
  ensureStyle();
  const matches: Range[] = [];
  const current: Range[] = [];
  for (const row of input.root.querySelectorAll("[data-history-row-id]")) {
    const ranges = findTextRangesIn(row, input.query);
    if (row.getAttribute("data-history-row-id") === input.currentRowId) {
      current.push(...ranges);
    } else {
      matches.push(...ranges);
    }
  }
  setFindHighlightRanges({ instanceId: input.instanceId, matches, current });
}

/** Marks ranges a caller has already found, for surfaces that are not row-based. */
export function setFindHighlightRanges(input: {
  instanceId: string;
  matches: Range[];
  current: Range[];
}): void {
  ensureStyle();
  instances.set(input.instanceId, { matches: input.matches, current: input.current });
  publish();
}

export function clearTranscriptFindHighlights(instanceId: string): void {
  if (!instances.delete(instanceId)) return;
  publish();
}
