import { useLayoutEffect, useRef, type ReactNode } from "react";
import { View } from "react-native";
import type { HeadingRegistry } from "./heading-registry";

/**
 * A Preview heading that registers its view under its slug. Registration lives in a layout
 * effect rather than a ref callback: react-native-web merges View refs and drops the cleanup a
 * React 19 ref callback returns, which would leave detached or null headings registered.
 */
export function MarkdownHeading({
  slug,
  headings,
  style,
  children,
}: {
  slug: string;
  headings: HeadingRegistry<View>;
  style: unknown;
  children: ReactNode;
}) {
  const viewRef = useRef<View>(null);
  useLayoutEffect(() => {
    const view = viewRef.current;
    if (!view) return undefined;
    return headings.register(slug, view);
  }, [headings, slug]);
  return (
    <View ref={viewRef} style={style as never}>
      {children}
    </View>
  );
}
