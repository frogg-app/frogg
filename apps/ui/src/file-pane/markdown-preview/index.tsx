import { useEffect, useMemo, useRef, type RefObject } from "react";
import { Text, View, type ScrollView } from "react-native";
import type { ASTNode, RenderRules } from "react-native-markdown-display";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { createSharedMarkdownRules, MarkdownRenderer } from "@/components/markdown/renderer";
import { MAX_CONTENT_WIDTH } from "@/constants/layout";
import { isWeb } from "@/constants/platform";
import { useToast } from "@/contexts/toast-context";
import { clearMarkdownAnchor, useMarkdownAnchorRequest } from "./anchor-requests";
import { parseMarkdownPreviewDocument } from "./document";
import { MarkdownHeading } from "./heading";
import { compareDocumentOrder, HeadingRegistry } from "./heading-registry";
import { markdownHeadingSlug } from "./links";

const HEADING_LEVELS = [1, 2, 3, 4, 5, 6] as const;

function markdownNodeText(node: ASTNode): string {
  return (node.content ?? "") + node.children.map(markdownNodeText).join("");
}

export function FileMarkdownPreview({
  source,
  documentPath,
  scrollRef,
  onLinkPress,
}: {
  source: string;
  documentPath: string;
  scrollRef: RefObject<ScrollView | null>;
  onLinkPress: (href: string) => boolean;
}) {
  const { t } = useTranslation();
  const toast = useToast();
  const document = useMemo(() => parseMarkdownPreviewDocument(source), [source]);
  const headingsRef = useRef(
    new HeadingRegistry<View>(
      isWeb
        ? (left, right) => compareDocumentOrder(left as unknown as Node, right as unknown as Node)
        : null,
    ),
  );
  const rules = useMemo<RenderRules>(() => {
    const headingRules: RenderRules = {};
    for (const level of HEADING_LEVELS) {
      headingRules[`heading${level}`] = (node, children, _parent, styles) => (
        <MarkdownHeading
          key={node.key}
          slug={markdownHeadingSlug(markdownNodeText(node))}
          headings={headingsRef.current}
          style={styles[`_VIEW_SAFE_heading${level}`]}
        >
          {children}
        </MarkdownHeading>
      );
    }
    return { ...createSharedMarkdownRules(), ...headingRules };
  }, []);

  const anchor = useMarkdownAnchorRequest(documentPath);
  useEffect(() => {
    if (anchor === null || !document.body) return;
    const frame = requestAnimationFrame(() => {
      clearMarkdownAnchor(documentPath, anchor);
      const heading = headingsRef.current.find(anchor);
      if (!heading) {
        toast.error(t("panels.file.linkHeadingNotFound", { anchor }));
        return;
      }
      scrollToHeading(heading, scrollRef.current);
    });
    return () => cancelAnimationFrame(frame);
  }, [anchor, document.body, documentPath, scrollRef, t, toast]);

  return (
    <View style={styles.outerGutter}>
      <View style={styles.readingFrame}>
        {document.frontMatter.length > 0 ? (
          <View style={styles.frontMatterTable} testID="markdown-front-matter">
            {document.frontMatter.map((row, index) => (
              <View
                key={row.key}
                style={[styles.frontMatterRow, index > 0 && styles.frontMatterRowBorder]}
              >
                <View style={styles.frontMatterKeyCell}>
                  <Text selectable style={styles.frontMatterKey}>
                    {row.key}
                  </Text>
                </View>
                <View style={styles.frontMatterValueCell}>
                  <Text selectable style={styles.frontMatterValue}>
                    {row.value}
                  </Text>
                </View>
              </View>
            ))}
          </View>
        ) : null}
        <MarkdownRenderer text={document.body} rules={rules} onLinkPress={onLinkPress} />
      </View>
    </View>
  );
}

function scrollToHeading(heading: View, scrollView: ScrollView | null): void {
  if (isWeb) {
    (heading as unknown as HTMLElement).scrollIntoView?.({ block: "start" });
    return;
  }
  const content = scrollView?.getInnerViewNode();
  if (!scrollView || !content) return;
  heading.measureLayout(content, (_x, y) => scrollView.scrollTo({ y, animated: true }));
}

const styles = StyleSheet.create((theme) => ({
  outerGutter: {
    width: "100%",
    paddingHorizontal: {
      xs: theme.spacing[3],
      md: theme.spacing[4],
    },
    paddingVertical: theme.spacing[4],
  },
  readingFrame: {
    width: "100%",
    maxWidth: MAX_CONTENT_WIDTH,
    alignSelf: "center",
    paddingHorizontal: theme.spacing[2],
  },
  frontMatterTable: {
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.lg,
    overflow: "hidden",
    marginBottom: theme.spacing[6],
  },
  frontMatterRow: {
    flexDirection: "row",
    alignItems: "stretch",
  },
  frontMatterRowBorder: {
    borderTopWidth: theme.borderWidth[1],
    borderTopColor: theme.colors.border,
  },
  frontMatterKeyCell: {
    flexBasis: "30%",
    maxWidth: 180,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
    backgroundColor: theme.colors.surface2,
  },
  frontMatterValueCell: {
    flex: 1,
    minWidth: 0,
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[2],
  },
  frontMatterKey: {
    color: theme.colors.foregroundMuted,
    fontFamily: theme.fontFamily.mono,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
  },
  frontMatterValue: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
  },
}));
