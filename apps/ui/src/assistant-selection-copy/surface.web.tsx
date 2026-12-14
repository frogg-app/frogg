import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type CSSProperties,
  type MouseEvent,
  type ReactNode,
} from "react";
import { Pressable, Text, View, type StyleProp, type ViewStyle } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet } from "react-native-unistyles";
import { requestQuoteReply } from "@/composer/quote/reply-bus";
import {
  createForkTurnRegistry,
  findForkTurnForMessage,
  ForkTurnRegistryProvider,
} from "@/agent-stream/fork-turn-registry";
import type { AssistantForkTarget } from "@/components/assistant-fork-menu";
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  useContextMenu,
} from "@/components/ui/context-menu";
import { writeContentToRichClipboard } from "@/utils/rich-clipboard";
import { getDefaultMarkdownClipboardEnvironment } from "@/utils/rich-clipboard-default-environment";
import {
  createAssistantSelectionClipboardContent,
  createGenericSelectionClipboardContent,
} from "./content.web";
import {
  closestAssistantMessage,
  readSelectedMarkdown,
  resolveTimelineMenuSubject,
  type TimelineMenuSubject,
} from "./context-menu-subject.web";

interface AssistantSelectionCopySurfaceProps {
  children: ReactNode;
  style?: StyleProp<ViewStyle>;
  /** When set, selecting assistant text offers Reply (and Start a side chat) for that agent. */
  quoteTarget?: QuoteTarget | null;
}

export interface QuoteTarget {
  serverId: string;
  agentId: string;
  /** Opens a new agent draft with the quote; omitted when there is no workspace to open it in. */
  onStartSideChat?: (markdown: string) => void;
}

const DISPLAY_CONTENTS: CSSProperties = { display: "contents" };
const BUTTON_GAP = 8;
const BUTTON_HEIGHT = 30;

/** True when a selection the per-message copy declines still covers assistant text. */
function selectionTouchesAssistantMessage(root: Element, selection: Selection | null): boolean {
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return false;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer) && !range.intersectsNode(root)) return false;
  return Array.from(root.querySelectorAll('[data-testid="assistant-message"]')).some((message) =>
    range.intersectsNode(message),
  );
}

/** Where to float the Reply button: centred just above the selection, or null when there is none. */
function selectionAnchor(root: HTMLElement): { top: number; left: number } | null {
  const selection = window.getSelection();
  if (!selection || selection.rangeCount !== 1 || selection.isCollapsed) return null;
  if (!selection.toString().trim()) return null;
  const range = selection.getRangeAt(0);
  if (!root.contains(range.commonAncestorContainer)) return null;
  const message = closestAssistantMessage(range.startContainer);
  if (!message || message !== closestAssistantMessage(range.endContainer)) return null;
  const rect = range.getBoundingClientRect();
  if (rect.width === 0 && rect.height === 0) return null;
  const top = rect.top - BUTTON_HEIGHT - BUTTON_GAP;
  return {
    top: top < BUTTON_GAP ? rect.bottom + BUTTON_GAP : top,
    left: rect.left + rect.width / 2,
  };
}

export function AssistantSelectionCopySurface({
  children,
  style,
  quoteTarget,
}: AssistantSelectionCopySurfaceProps) {
  const handleCopy = useCallback((event: ClipboardEvent<HTMLDivElement>) => {
    const selection = window.getSelection();
    const content =
      createAssistantSelectionClipboardContent(selection) ??
      (selectionTouchesAssistantMessage(event.currentTarget, selection)
        ? createGenericSelectionClipboardContent(selection)
        : null);
    if (!content) {
      return;
    }

    event.preventDefault();
    event.clipboardData.setData("text/plain", content.plainText);
    event.clipboardData.setData("text/html", content.html);
  }, []);

  const [forkRegistry] = useState(createForkTurnRegistry);
  const [subject, setSubject] = useState<TimelineMenuSubject | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const openMenuRef = useRef<((point: { x: number; y: number }) => void) | null>(null);
  const canQuote = Boolean(quoteTarget);

  const handleContextMenu = useCallback(
    (event: MouseEvent<HTMLDivElement>) => {
      const root = event.currentTarget;
      const next = resolveTimelineMenuSubject({
        root,
        target: event.target,
        canQuote,
        forkFor: (message) => findForkTurnForMessage(root, message, forkRegistry),
      });
      if (!next || !openMenuRef.current) return;
      event.preventDefault();
      event.stopPropagation();
      setSubject(next);
      openMenuRef.current({ x: event.pageX, y: event.pageY });
    },
    [canQuote, forkRegistry],
  );

  return (
    <div onCopy={handleCopy} onContextMenu={handleContextMenu} style={DISPLAY_CONTENTS}>
      <ForkTurnRegistryProvider registry={forkRegistry}>
        <View style={style}>{children}</View>
      </ForkTurnRegistryProvider>
      {quoteTarget ? <QuoteReplyButton target={quoteTarget} suppressed={menuOpen} /> : null}
      <ContextMenu onOpenChange={setMenuOpen}>
        <TimelineContextMenu
          openMenuRef={openMenuRef}
          subject={subject}
          quoteTarget={quoteTarget}
        />
      </ContextMenu>
    </div>
  );
}

function TimelineContextMenu({
  openMenuRef,
  subject,
  quoteTarget,
}: {
  openMenuRef: { current: ((point: { x: number; y: number }) => void) | null };
  subject: TimelineMenuSubject | null;
  quoteTarget?: QuoteTarget | null;
}) {
  const { t } = useTranslation();
  const menu = useContextMenu();
  const { setAnchorRect, setOpen } = menu;
  const [pendingFork, setPendingFork] = useState<AssistantForkTarget | null>(null);

  useEffect(() => {
    openMenuRef.current = ({ x, y }) => {
      setAnchorRect({ x, y, width: 0, height: 0 });
      setOpen(true);
    };
    return () => {
      openMenuRef.current = null;
    };
  }, [openMenuRef, setAnchorRect, setOpen]);

  const selectionMarkdown = subject?.selectionMarkdown ?? null;
  const markdown = selectionMarkdown ?? subject?.messageMarkdown ?? null;
  const quoteMarkdown = subject?.quoteMarkdown ?? null;
  const fork = subject?.fork ?? null;
  const onStartSideChat = quoteTarget?.onStartSideChat;

  const selectionClipboard = subject?.selectionClipboard ?? null;
  const handleCopy = useCallback(() => {
    if (!selectionMarkdown) return;
    void writeContentToRichClipboard(
      selectionClipboard,
      selectionClipboard?.plainText ?? selectionMarkdown,
      getDefaultMarkdownClipboardEnvironment(),
    ).catch(() => undefined);
  }, [selectionClipboard, selectionMarkdown]);

  const handleCopyMarkdown = useCallback(() => {
    if (!markdown) return;
    void getDefaultMarkdownClipboardEnvironment()
      .writePlainText(markdown)
      .catch(() => undefined);
  }, [markdown]);

  const handleReply = useCallback(() => {
    if (!quoteMarkdown || !quoteTarget) return;
    window.getSelection()?.removeAllRanges();
    requestQuoteReply(quoteTarget.serverId, quoteTarget.agentId, quoteMarkdown);
  }, [quoteMarkdown, quoteTarget]);

  const handleSideChat = useCallback(() => {
    if (!quoteMarkdown || !onStartSideChat) return;
    window.getSelection()?.removeAllRanges();
    onStartSideChat(quoteMarkdown);
  }, [onStartSideChat, quoteMarkdown]);

  const handleFork = useCallback(
    (target: AssistantForkTarget) => async () => {
      if (!fork || pendingFork) return;
      setPendingFork(target);
      try {
        await fork(target);
      } finally {
        setPendingFork(null);
        setOpen(false);
      }
    },
    [fork, pendingFork, setOpen],
  );

  if (!subject) return null;
  const hasQuote = Boolean(quoteMarkdown && quoteTarget);
  return (
    <ContextMenuContent align="start" minWidth={200} testID="timeline-context-menu">
      {selectionMarkdown ? (
        <ContextMenuItem onSelect={handleCopy} testID="timeline-context-menu-copy">
          {t("common.actions.copy")}
        </ContextMenuItem>
      ) : null}
      {markdown ? (
        <ContextMenuItem onSelect={handleCopyMarkdown} testID="timeline-context-menu-copy-markdown">
          {t("agentStream.contextMenu.copyAsMarkdown")}
        </ContextMenuItem>
      ) : null}
      {hasQuote ? (
        <>
          <ContextMenuSeparator />
          <ContextMenuItem onSelect={handleReply} testID="timeline-context-menu-reply">
            {t("agentStream.quoteReply.button")}
          </ContextMenuItem>
          {onStartSideChat ? (
            <ContextMenuItem onSelect={handleSideChat} testID="timeline-context-menu-side-chat">
              {t("agentStream.quoteReply.startSideChat")}
            </ContextMenuItem>
          ) : null}
        </>
      ) : null}
      {fork ? (
        <>
          {markdown || hasQuote ? <ContextMenuSeparator /> : null}
          <ContextMenuItem
            closeOnSelect={false}
            disabled={pendingFork !== null && pendingFork !== "tab"}
            onSelect={handleFork("tab")}
            status={pendingFork === "tab" ? "pending" : undefined}
            testID="timeline-context-menu-fork-tab"
          >
            {t("message.actions.forkInNewTab")}
          </ContextMenuItem>
          <ContextMenuItem
            closeOnSelect={false}
            disabled={pendingFork !== null && pendingFork !== "workspace"}
            onSelect={handleFork("workspace")}
            status={pendingFork === "workspace" ? "pending" : undefined}
            testID="timeline-context-menu-fork-workspace"
          >
            {t("message.actions.forkInNewWorkspace")}
          </ContextMenuItem>
        </>
      ) : null}
    </ContextMenuContent>
  );
}

function QuoteReplyButton({ target, suppressed }: { target: QuoteTarget; suppressed: boolean }) {
  const { t } = useTranslation();
  const markerRef = useRef<HTMLSpanElement | null>(null);
  const pointerDownRef = useRef(false);
  const [anchor, setAnchor] = useState<{ top: number; left: number } | null>(null);

  useEffect(() => {
    const root = markerRef.current?.parentElement;
    if (!root) return;
    let frame = 0;
    const update = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        // Wait for the drag to finish so the button does not chase the pointer.
        setAnchor(pointerDownRef.current ? null : selectionAnchor(root));
      });
    };
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Element && event.target.closest("[data-quote-reply-button]")) {
        return;
      }
      pointerDownRef.current = true;
      setAnchor(null);
    };
    const onPointerUp = () => {
      pointerDownRef.current = false;
      update();
    };
    document.addEventListener("selectionchange", update);
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("pointerup", onPointerUp, true);
    window.addEventListener("scroll", update, true);
    window.addEventListener("resize", update);
    return () => {
      cancelAnimationFrame(frame);
      document.removeEventListener("selectionchange", update);
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("pointerup", onPointerUp, true);
      window.removeEventListener("scroll", update, true);
      window.removeEventListener("resize", update);
    };
  }, []);

  const handleReply = useCallback(() => {
    const markdown = readSelectedMarkdown();
    if (!markdown) return;
    // Clear the timeline selection before handing over: the composer sets its own caret
    // synchronously when it is already mounted, and clearing afterwards would remove it.
    window.getSelection()?.removeAllRanges();
    setAnchor(null);
    requestQuoteReply(target.serverId, target.agentId, markdown);
  }, [target.agentId, target.serverId]);

  const { onStartSideChat } = target;
  const handleSideChat = useCallback(() => {
    const markdown = readSelectedMarkdown();
    if (!markdown || !onStartSideChat) return;
    window.getSelection()?.removeAllRanges();
    setAnchor(null);
    onStartSideChat(markdown);
  }, [onStartSideChat]);

  const anchorStyle = useMemo<CSSProperties | null>(
    () =>
      anchor
        ? {
            position: "fixed",
            top: anchor.top,
            left: anchor.left,
            transform: "translateX(-50%)",
            zIndex: 1000,
          }
        : null,
    [anchor],
  );

  return (
    <span ref={markerRef} style={DISPLAY_CONTENTS}>
      {anchorStyle && !suppressed ? (
        // Keep the selection alive through the click.
        <div data-quote-reply-button="true" onMouseDown={preventDefault} style={anchorStyle}>
          <View style={styles.pill}>
            {onStartSideChat ? (
              <>
                <Pressable
                  onPress={handleSideChat}
                  accessibilityRole="button"
                  testID="assistant-quote-side-chat-button"
                  style={styles.action}
                >
                  <Text style={styles.label}>{t("agentStream.quoteReply.startSideChat")}</Text>
                </Pressable>
                <View style={styles.divider} />
              </>
            ) : null}
            <Pressable
              onPress={handleReply}
              accessibilityRole="button"
              accessibilityLabel={t("agentStream.quoteReply.accessibilityLabel")}
              testID="assistant-quote-reply-button"
              style={styles.action}
            >
              <Text style={styles.label}>{t("agentStream.quoteReply.button")}</Text>
            </Pressable>
          </View>
        </div>
      ) : null}
    </span>
  );
}

function preventDefault(event: MouseEvent<HTMLDivElement>) {
  event.preventDefault();
}

const styles = StyleSheet.create((theme) => ({
  pill: {
    height: BUTTON_HEIGHT,
    flexDirection: "row",
    alignItems: "center",
    overflow: "hidden",
    borderRadius: theme.borderRadius.full,
    borderWidth: 1,
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface2,
    ...theme.shadow.sm,
  },
  action: {
    height: "100%",
    justifyContent: "center",
    paddingHorizontal: theme.spacing[3],
  },
  divider: {
    width: 1,
    height: "60%",
    backgroundColor: theme.colors.border,
  },
  label: {
    fontSize: theme.fontSize.sm,
    fontWeight: "500",
    color: theme.colors.foreground,
  },
}));
