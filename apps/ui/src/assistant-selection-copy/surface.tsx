import type { ReactNode } from "react";
import { View, type StyleProp, type ViewStyle } from "react-native";

interface AssistantSelectionCopySurfaceProps {
  children: ReactNode;
  style?: StyleProp<ViewStyle>;
  /** Web only: native text selection has no cheap selection events to anchor a Reply button. */
  quoteTarget?: {
    serverId: string;
    agentId: string;
    onStartSideChat?: (markdown: string) => void;
  } | null;
}

export function AssistantSelectionCopySurface({
  children,
  style,
}: AssistantSelectionCopySurfaceProps) {
  return <View style={style}>{children}</View>;
}
