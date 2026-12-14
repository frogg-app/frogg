import {
  forwardRef,
  useEffect,
  useImperativeHandle,
  useLayoutEffect,
  useMemo,
  useRef,
  type CSSProperties,
} from "react";
import type { EditingTextInputHandle } from "@/components/ui/text-input";
import {
  QUOTE_BAR_WIDTH,
  QUOTE_BLOCK_GAP,
  QUOTE_TEXT_GAP,
  displayFromModelOffset,
  modelOffsetFromDisplay,
  spliceText,
  toQuoteDisplayLines,
  type QuoteDisplaySegment,
  type QuoteEdit,
  type TextSelection,
} from "./text";
import type { ComposerQuoteEditorProps, QuoteEditorKeyPressEvent, TextRange } from "./editor.types";

/**
 * The composer's editor while its text has quote lines or resolvable session IDs (web).
 *
 * A textarea cannot give quote lines a hanging indent or a continuous bar, so
 * this is a plain-text contenteditable whose DOM is drawn from the markdown
 * model: each run of `>` lines is one block with a left bar and padding, and
 * each line is a div holding only the visible text. The `>` prefixes live in
 * the model, never in the DOM. Ranges from `findLinks` are wrapped in link-styled spans. Typing inside a line is left to the browser and
 * read back; anything that changes line structure (Enter, paste, deleting
 * across lines) is applied to the model and the DOM is redrawn. The element
 * exposes `value`, `selectionStart`/`selectionEnd` and `setSelectionRange` in
 * model offsets so the composer can treat it like its textarea.
 */

const LINE_SELECTOR = "[data-quote-editor-line]";

interface EditorElement extends HTMLDivElement {
  value: string;
  selectionStart: number;
  selectionEnd: number;
  setSelectionRange: (start: number, end: number) => void;
}

function lineElements(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(LINE_SELECTOR));
}

interface DrawStyle {
  quote: CSSProperties;
  link: Partial<CSSStyleDeclaration>;
}

/** Each line's links as body-relative ranges, from model-offset ranges. */
function linksByLine(
  lines: readonly QuoteDisplaySegment[],
  links: readonly TextRange[],
): TextRange[][] {
  let lineStart = 0;
  return lines.map((line) => {
    const bodyStart = lineStart + line.prefix.length;
    const bodyEnd = bodyStart + line.body.length;
    lineStart = bodyEnd + 1;
    return links
      .filter((link) => link.start >= bodyStart && link.end <= bodyEnd && link.end > link.start)
      .map((link) => ({ start: link.start - bodyStart, end: link.end - bodyStart }));
  });
}

/** True when the drawn link spans no longer hold exactly the link text (typing at a link's edge). */
function linkSpansStale(root: HTMLElement, text: string, links: readonly TextRange[]): boolean {
  const drawn = Array.from(
    root.querySelectorAll("[data-quote-editor-link]"),
    (span) => span.textContent ?? "",
  );
  return (
    drawn.length !== links.length ||
    links.some((link, index) => drawn[index] !== text.slice(link.start, link.end))
  );
}

function linkSignature(links: readonly TextRange[]): string {
  return links.map((link) => `${link.start}-${link.end}`).join(",");
}

function appendBody(
  element: HTMLElement,
  body: string,
  links: readonly TextRange[],
  linkStyle: Partial<CSSStyleDeclaration>,
): void {
  let cursor = 0;
  for (const link of links) {
    if (link.start < cursor) continue;
    if (link.start > cursor)
      element.append(document.createTextNode(body.slice(cursor, link.start)));
    const span = document.createElement("span");
    span.setAttribute("data-quote-editor-link", "true");
    Object.assign(span.style, linkStyle);
    span.append(document.createTextNode(body.slice(link.start, link.end)));
    element.append(span);
    cursor = link.end;
  }
  if (cursor < body.length) element.append(document.createTextNode(body.slice(cursor)));
}

function drawLines(
  root: HTMLElement,
  lines: readonly QuoteDisplaySegment[],
  links: readonly TextRange[],
  style: DrawStyle,
): void {
  root.replaceChildren();
  const lineLinks = linksByLine(lines, links);
  let block: HTMLElement | null = null;
  lines.forEach((line, index) => {
    const element = document.createElement("div");
    element.setAttribute("data-quote-editor-line", "true");
    if (line.body) appendBody(element, line.body, lineLinks[index] ?? [], style.link);
    else element.append(document.createElement("br"));
    if (isQuoteSpacer(lines, index)) {
      // The blank line that separates a quote from its neighbours is drawn as the block gap.
      Object.assign(element.style, SPACER_STYLE);
    }
    if (!line.quote) {
      block = null;
      root.append(element);
      return;
    }
    if (!block) {
      block = document.createElement("div");
      block.setAttribute("data-quote-block", "true");
      Object.assign(block.style, style.quote);
      root.append(block);
    }
    block.append(element);
  });
}

const SPACER_STYLE: Partial<CSSStyleDeclaration> = {
  height: `${QUOTE_BLOCK_GAP}px`,
  overflow: "hidden",
};

/** A blank, non-final line right before or after a quote block. */
function isQuoteSpacer(lines: readonly QuoteDisplaySegment[], index: number): boolean {
  const line = lines[index];
  if (!line || line.quote || line.body.length > 0 || index === lines.length - 1) return false;
  return Boolean(lines[index - 1]?.quote || lines[index + 1]?.quote);
}

function readLines(root: HTMLElement, lines: readonly QuoteDisplaySegment[]): string {
  const elements = lineElements(root);
  if (elements.length === 0) return root.textContent ?? "";
  return elements
    .map((element, index) => {
      const prefix = lines[index]?.prefix ?? "";
      return prefix + (element.textContent ?? "").replace(/\n/g, "");
    })
    .join("\n");
}

function columnInLine(line: HTMLElement, node: Node, offset: number): number {
  const range = document.createRange();
  range.selectNodeContents(line);
  try {
    range.setEnd(node, offset);
  } catch {
    return 0;
  }
  return range.toString().length;
}

function pointToModel(
  root: HTMLElement,
  lines: readonly QuoteDisplaySegment[],
  node: Node,
  offset: number,
): number {
  const elements = lineElements(root);
  let target: Node | null = node;
  while (
    target &&
    target !== root &&
    !(target instanceof HTMLElement && target.matches(LINE_SELECTOR))
  ) {
    target = target.parentNode;
  }
  if (!target || target === root) {
    // Caret between blocks: use the line just before the child offset.
    const before = node === root ? root.childNodes[offset - 1] : null;
    const last = before instanceof HTMLElement ? (lineElements(before).at(-1) ?? before) : null;
    const index = last ? elements.indexOf(last as HTMLElement) : -1;
    if (index < 0)
      return offset === 0 ? 0 : modelOffsetFromDisplay(lines, lines.length - 1, Infinity);
    return modelOffsetFromDisplay(lines, index, Infinity);
  }
  const index = elements.indexOf(target as HTMLElement);
  return modelOffsetFromDisplay(lines, index, columnInLine(target as HTMLElement, node, offset));
}

function modelToPoint(
  root: HTMLElement,
  lines: readonly QuoteDisplaySegment[],
  offset: number,
): { node: Node; offset: number } {
  const { lineIndex, column } = displayFromModelOffset(lines, offset);
  const line = lineElements(root)[lineIndex];
  if (!line) return { node: root, offset: 0 };
  let remaining = column;
  const walker = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
  let text = walker.nextNode();
  while (text) {
    const length = text.textContent?.length ?? 0;
    if (remaining <= length) return { node: text, offset: remaining };
    remaining -= length;
    text = walker.nextNode();
  }
  return { node: line, offset: 0 };
}

export const ComposerQuoteEditor = forwardRef<EditingTextInputHandle, ComposerQuoteEditorProps>(
  function ComposerQuoteEditor(props, ref) {
    const rootRef = useRef<HTMLDivElement | null>(null);
    const modelRef = useRef(props.initialValue);
    const linesRef = useRef(toQuoteDisplayLines(props.initialValue));
    const selectionRef = useRef<TextSelection>(
      props.initialSelection ?? {
        start: props.initialValue.length,
        end: props.initialValue.length,
      },
    );
    const composingRef = useRef(false);
    const propsRef = useRef(props);
    propsRef.current = props;

    const quoteStyle = useMemo<CSSProperties>(
      () => ({
        borderLeft: `${QUOTE_BAR_WIDTH}px solid ${props.mutedColor}`,
        paddingLeft: `${QUOTE_TEXT_GAP}px`,
        color: props.mutedColor,
      }),
      [props.mutedColor],
    );
    const linkStyle = useMemo<Partial<CSSStyleDeclaration>>(
      () => ({
        color: props.linkColor ?? "",
        textDecorationLine: "underline",
        textDecorationStyle: "dotted",
      }),
      [props.linkColor],
    );
    const drawStyleRef = useRef<DrawStyle>({ quote: quoteStyle, link: linkStyle });
    drawStyleRef.current = { quote: quoteStyle, link: linkStyle };
    const linksRef = useRef<readonly TextRange[]>([]);

    const api = useMemo(() => {
      const root = () => rootRef.current;
      const readSelection = (): TextSelection => {
        const element = root();
        const selection = window.getSelection();
        if (!element || !selection || selection.rangeCount === 0) return selectionRef.current;
        const { anchorNode, focusNode } = selection;
        if (
          !anchorNode ||
          !focusNode ||
          !element.contains(anchorNode) ||
          !element.contains(focusNode)
        ) {
          return selectionRef.current;
        }
        const a = pointToModel(element, linesRef.current, anchorNode, selection.anchorOffset);
        const b = pointToModel(element, linesRef.current, focusNode, selection.focusOffset);
        selectionRef.current = { start: Math.min(a, b), end: Math.max(a, b) };
        return selectionRef.current;
      };
      const writeSelection = (next: TextSelection) => {
        selectionRef.current = next;
        const element = root();
        if (!element || document.activeElement !== element) return;
        const start = modelToPoint(element, linesRef.current, next.start);
        const end = modelToPoint(element, linesRef.current, next.end);
        window.getSelection()?.setBaseAndExtent(start.node, start.offset, end.node, end.offset);
      };
      const findLinks = (text: string) => propsRef.current.findLinks?.(text) ?? [];
      const draw = (text: string) => {
        modelRef.current = text;
        linesRef.current = toQuoteDisplayLines(text);
        linksRef.current = findLinks(text);
        const element = root();
        if (element) drawLines(element, linesRef.current, linksRef.current, drawStyleRef.current);
      };
      const reportSelection = () => {
        const selection = readSelection();
        propsRef.current.onSelectionChange?.({ nativeEvent: { selection } });
      };
      const apply = (edit: QuoteEdit) => {
        draw(edit.text);
        writeSelection(edit.selection);
        propsRef.current.onChangeText(edit.text);
        reportSelection();
      };
      return { readSelection, writeSelection, findLinks, draw, apply, reportSelection };
    }, []);

    useImperativeHandle(ref, () => ({
      focus: () => {
        const element = rootRef.current;
        if (!element) return;
        element.focus();
        const wanted = selectionRef.current;
        api.writeSelection(wanted);
        // Whatever handled the click that asked for focus may still move the selection in
        // the same task; put the caret back if it is no longer inside the editor.
        requestAnimationFrame(() => {
          const anchor = window.getSelection()?.anchorNode;
          if (document.activeElement === element && !(anchor && element.contains(anchor))) {
            api.writeSelection(wanted);
          }
        });
      },
      blur: () => rootRef.current?.blur(),
      isFocused: () => document.activeElement === rootRef.current,
      getText: () => modelRef.current,
      replaceText: (text, selection) => {
        api.draw(text);
        api.writeSelection(selection ?? { start: text.length, end: text.length });
      },
      getNativeRef: () => rootRef.current,
    }));

    // Draw the initial model and give the element its textarea-like surface. A layout
    // effect, so it runs before the composer moves focus and the caret into a swapped-in editor.
    useLayoutEffect(() => {
      const element = rootRef.current as EditorElement | null;
      if (!element) return;
      api.draw(modelRef.current);
      Object.defineProperties(element, {
        value: { configurable: true, get: () => modelRef.current },
        selectionStart: { configurable: true, get: () => api.readSelection().start },
        selectionEnd: { configurable: true, get: () => api.readSelection().end },
        setSelectionRange: {
          configurable: true,
          value: (start: number, end: number) => api.writeSelection({ start, end }),
        },
      });
    }, [api]);

    // Re-tint quote blocks and links when the theme changes.
    useEffect(() => {
      const element = rootRef.current;
      if (!element) return;
      for (const block of element.querySelectorAll<HTMLElement>("[data-quote-block]")) {
        Object.assign(block.style, quoteStyle);
      }
      for (const link of element.querySelectorAll<HTMLElement>("[data-quote-editor-link]")) {
        Object.assign(link.style, linkStyle);
      }
    }, [quoteStyle, linkStyle]);

    // Redraw when what resolves changes (an agent or workspace appears or goes away).
    useEffect(() => {
      const element = rootRef.current;
      if (!element) return;
      const links = api.findLinks(modelRef.current);
      if (linkSignature(links) === linkSignature(linksRef.current)) return;
      const selection = api.readSelection();
      api.draw(modelRef.current);
      api.writeSelection(selection);
    }, [api, props.findLinks]);

    useEffect(() => {
      const element = rootRef.current;
      if (!element) return;

      const onKeyDown = (event: KeyboardEvent) => {
        if (composingRef.current || event.isComposing) return;
        const synthetic: QuoteEditorKeyPressEvent = {
          nativeEvent: event,
          preventDefault: () => event.preventDefault(),
        };
        propsRef.current.onKeyPress?.(synthetic);
        if (event.defaultPrevented || event.key !== "Enter") return;
        event.preventDefault();
        api.apply(spliceText(modelRef.current, api.readSelection(), "\n"));
      };

      const onBeforeInput = (event: InputEvent) => {
        if (composingRef.current) return;
        const selection = api.readSelection();
        const collapsed = selection.start === selection.end;
        const lines = linesRef.current;
        const { lineIndex, column } = displayFromModelOffset(lines, selection.start);
        const lineLength = lines[lineIndex]?.body.length ?? 0;
        switch (event.inputType) {
          case "insertParagraph":
          case "insertLineBreak":
            event.preventDefault();
            api.apply(spliceText(modelRef.current, selection, "\n"));
            return;
          case "insertFromPaste":
          case "insertFromDrop":
          case "insertReplacementText": {
            event.preventDefault();
            const data = (event.dataTransfer?.getData("text/plain") ?? event.data ?? "").replace(
              /\r\n?/g,
              "\n",
            );
            api.apply(spliceText(modelRef.current, selection, data));
            return;
          }
          case "historyUndo":
          case "historyRedo":
            // The browser's undo stack does not survive redraws; ignore rather than corrupt.
            event.preventDefault();
            return;
          default:
            break;
        }
        if (event.inputType.startsWith("delete")) {
          if (!collapsed) {
            event.preventDefault();
            api.apply(spliceText(modelRef.current, selection, ""));
            return;
          }
          const backward = event.inputType.includes("Backward");
          if (backward && column === 0 && lineIndex > 0) {
            event.preventDefault();
            const at = selection.start - (lines[lineIndex]?.prefix.length ?? 0);
            api.apply(spliceText(modelRef.current, { start: at - 1, end: at }, ""));
            return;
          }
          if (!backward && column === lineLength && lineIndex < lines.length - 1) {
            event.preventDefault();
            api.apply(
              spliceText(
                modelRef.current,
                { start: selection.start, end: selection.start + 1 },
                "",
              ),
            );
          }
          return;
        }
        if (!collapsed && event.inputType.startsWith("insert")) {
          event.preventDefault();
          api.apply(spliceText(modelRef.current, selection, event.data ?? ""));
        }
      };

      const syncFromDom = () => {
        if (composingRef.current) return;
        const text = readLines(element, linesRef.current);
        const nextLines = toQuoteDisplayLines(text);
        const nextLinks = api.findLinks(text);
        const previous = linesRef.current;
        const structureChanged =
          linkSignature(nextLinks) !== linkSignature(linksRef.current) ||
          linkSpansStale(element, text, nextLinks) ||
          nextLines.length !== previous.length ||
          nextLines.some(
            (line, index) =>
              line.prefix !== previous[index]?.prefix ||
              isQuoteSpacer(nextLines, index) !== isQuoteSpacer(previous, index),
          ) ||
          lineElements(element).length !== nextLines.length;
        modelRef.current = text;
        linesRef.current = nextLines;
        linksRef.current = nextLinks;
        // Read the caret against the lines just typed: read against the previous lines, a column
        // past their end (a character added at the end of a line) is clamped one short.
        const selection = api.readSelection();
        if (structureChanged) {
          drawLines(element, nextLines, nextLinks, drawStyleRef.current);
          api.writeSelection(selection);
        }
        propsRef.current.onChangeText(text);
        api.reportSelection();
      };

      const onCompositionStart = () => {
        composingRef.current = true;
      };
      const onCompositionEnd = () => {
        composingRef.current = false;
        syncFromDom();
      };
      const onSelectionChange = () => {
        const selection = window.getSelection();
        if (selection?.anchorNode && element.contains(selection.anchorNode)) {
          api.reportSelection();
        }
      };

      element.addEventListener("keydown", onKeyDown);
      element.addEventListener("beforeinput", onBeforeInput);
      element.addEventListener("input", syncFromDom);
      element.addEventListener("compositionstart", onCompositionStart);
      element.addEventListener("compositionend", onCompositionEnd);
      document.addEventListener("selectionchange", onSelectionChange);
      return () => {
        element.removeEventListener("keydown", onKeyDown);
        element.removeEventListener("beforeinput", onBeforeInput);
        element.removeEventListener("input", syncFromDom);
        element.removeEventListener("compositionstart", onCompositionStart);
        element.removeEventListener("compositionend", onCompositionEnd);
        document.removeEventListener("selectionchange", onSelectionChange);
      };
    }, [api]);

    const style = useMemo<CSSProperties>(
      () => ({
        ...props.boxStyle,
        overflowY: "auto",
        outline: "none",
        whiteSpace: "pre-wrap",
        overflowWrap: "anywhere",
        fontFamily: "inherit",
        fontSize: props.fontSize,
        lineHeight: `${props.lineHeight}px`,
        color: props.color,
        cursor: "text",
      }),
      [props.boxStyle, props.color, props.fontSize, props.lineHeight],
    );

    return (
      <div
        ref={rootRef}
        role="textbox"
        aria-multiline="true"
        aria-label={props.accessibilityLabel}
        data-testid="composer-quote-editor"
        contentEditable={props.editable === false ? "false" : "plaintext-only"}
        suppressContentEditableWarning
        onFocus={props.onFocus}
        onBlur={props.onBlur}
        style={style}
      />
    );
  },
);
