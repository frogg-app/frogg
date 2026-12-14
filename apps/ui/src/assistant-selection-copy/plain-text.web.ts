import { TRAILING_CODE_LINE_BREAKS } from "./markup";

/**
 * Plain-text serialisation of copied assistant content.
 *
 * Input is semantic HTML (`p`, `ul`/`ol`/`li`, `pre`, `h1`-`h6`, `code`, `a`, ...),
 * the same tree the Markdown serialiser reads. Leftover `div`s count as blocks, so
 * an unrestored region still copies one block per line instead of one word per line.
 *
 * - blocks are separated by a blank line;
 * - list items are `• text` or `1. text` on one line, nested lists indented two
 *   spaces per level;
 * - inline elements (code, emphasis, links) contribute their text only;
 * - code blocks are verbatim.
 */
export function serializePlainText(root: ParentNode): string {
  return blocksOf(root, 0)
    .map((block) => block.text)
    .join("\n\n")
    .trim();
}

interface Block {
  text: string;
  list: boolean;
}

const INDENT = "  ";
const BULLET = "•";
const HEADING = /^h[1-6]$/;
const BLOCK_TAGS = new Set([
  "address",
  "article",
  "blockquote",
  "dd",
  "div",
  "dl",
  "dt",
  "figure",
  "footer",
  "header",
  "hr",
  "li",
  "ol",
  "p",
  "pre",
  "section",
  "table",
  "ul",
]);
const SKIPPED_TAGS = new Set(["script", "style", "template", "meta"]);

function tagOf(node: Element): string {
  return node.tagName.toLowerCase();
}

function isBlock(element: Element): boolean {
  const tag = tagOf(element);
  return BLOCK_TAGS.has(tag) || HEADING.test(tag);
}

function blocksOf(parent: ParentNode, depth: number): Block[] {
  const blocks: Block[] = [];
  let inline = "";
  const flush = () => {
    const text = normalizeInline(inline);
    if (text) blocks.push({ text, list: false });
    inline = "";
  };

  for (const child of Array.from(parent.childNodes)) {
    if (child.nodeType === Node.TEXT_NODE) {
      inline += (child as Text).data;
      continue;
    }
    if (!(child instanceof Element) || SKIPPED_TAGS.has(tagOf(child))) continue;
    if (tagOf(child) === "br") {
      inline += "\n";
    } else if (isBlock(child) || containsBlock(child)) {
      flush();
      blocks.push(...blockFor(child, depth));
    } else {
      inline += inlineText(child);
    }
  }
  flush();
  return blocks;
}

function containsBlock(element: Element): boolean {
  return Array.from(element.querySelectorAll("*")).some(isBlock);
}

function blockFor(element: Element, depth: number): Block[] {
  const tag = tagOf(element);
  if (tag === "pre") {
    const code = (element.textContent ?? "").replace(TRAILING_CODE_LINE_BREAKS, "");
    return code.trim() ? [{ text: code, list: false }] : [];
  }
  if (tag === "ul" || tag === "ol") {
    const lines = listLines(element, depth);
    return lines.length > 0 ? [{ text: lines.join("\n"), list: true }] : [];
  }
  if (tag === "table") {
    const rows = Array.from(element.querySelectorAll("tr"))
      .map((row) =>
        Array.from(row.children)
          .map((cell) => normalizeInline(inlineText(cell)))
          .join("\t"),
      )
      .filter((row) => row.trim());
    return rows.length > 0 ? [{ text: rows.join("\n"), list: false }] : [];
  }
  if (tag === "hr") return [];
  if (HEADING.test(tag) && !containsBlock(element)) {
    const text = normalizeInline(inlineText(element));
    return text ? [{ text, list: false }] : [];
  }
  return blocksOf(element, depth);
}

function listLines(list: Element, depth: number): string[] {
  const ordered = tagOf(list) === "ol";
  const start = Number(list.getAttribute("start") ?? 1);
  const indent = INDENT.repeat(depth);
  const lines: string[] = [];
  let index = 0;

  for (const child of Array.from(list.childNodes)) {
    if (child instanceof Element && tagOf(child) === "li") {
      const marker = ordered ? `${start + index}.` : BULLET;
      index += 1;
      lines.push(...itemLines(blocksOf(child, depth + 1), `${indent}${marker} `, depth));
      continue;
    }
    // A partly selected item loses its `li` (its marker was not selected), so its
    // text sits directly in the list: keep it at the list's indent, unmarked.
    lines.push(...itemLines(blocksOf(wrap(child), depth + 1), indent, depth));
  }
  return lines;
}

function wrap(node: Node): ParentNode {
  const fragment = document.createDocumentFragment();
  fragment.append(node.cloneNode(true));
  return fragment;
}

function itemLines(blocks: Block[], lead: string, depth: number): string[] {
  const continuation = INDENT.repeat(depth + 1);
  const lines: string[] = [];
  let leadUsed = false;
  for (const block of blocks) {
    if (block.list) {
      // Nested lists are already indented for their own depth.
      lines.push(...block.text.split("\n"));
      continue;
    }
    block.text.split("\n").forEach((line) => {
      lines.push(leadUsed ? `${continuation}${line}` : `${lead}${line}`);
      leadUsed = true;
    });
  }
  if (!leadUsed && lead.trim()) {
    // An item made only of a nested list still shows its own marker.
    lines.unshift(lead.trimEnd());
  }
  return lines;
}

function inlineText(element: Element): string {
  if (SKIPPED_TAGS.has(tagOf(element))) return "";
  if (tagOf(element) === "br") return "\n";
  let text = "";
  for (const child of Array.from(element.childNodes)) {
    if (child.nodeType === Node.TEXT_NODE) {
      text += (child as Text).data;
    } else if (child instanceof Element) {
      text += inlineText(child);
    }
  }
  return text;
}

function normalizeInline(text: string): string {
  return text
    .split("\n")
    .map((line) => line.replace(/[ \t\r\f\v\u00a0]+/g, " ").trim())
    .filter((line, index, lines) => line || (index > 0 && index < lines.length - 1))
    .join("\n")
    .trim();
}
