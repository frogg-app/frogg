import type { ReactNode } from "react";
import { Text, View, type ViewStyle } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { isWeb } from "@/constants/platform";

const LINK_TOOLTIP_TRIGGER_STYLE: ViewStyle = {
  // RN doesn't type "inline-flex" but RN-web honors it at runtime, which keeps
  // the tooltip wrapper from breaking inline link flow.
  display: "inline-flex" as ViewStyle["display"],
};

// A destination longer than this is cut, so a data: or tracking URL cannot fill the screen.
const LINK_TOOLTIP_MAX_LINES = 4;

/** Web only: shows where a link goes (a file path or URL) while it is hovered. */
export function LinkHoverTooltip({
  destination,
  children,
}: {
  destination: string | null;
  children: ReactNode;
}) {
  if (!isWeb) {
    return children;
  }
  return (
    <Tooltip delayDuration={400}>
      <TooltipTrigger asChild>
        <View style={LINK_TOOLTIP_TRIGGER_STYLE}>{children}</View>
      </TooltipTrigger>
      {destination ? (
        <TooltipContent side="top" align="start" maxWidth={520}>
          <Text
            selectable={false}
            numberOfLines={LINK_TOOLTIP_MAX_LINES}
            style={styles.destination}
          >
            {destination}
          </Text>
        </TooltipContent>
      ) : null}
    </Tooltip>
  );
}

const styles = StyleSheet.create((theme) => ({
  destination: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.normal,
    // URLs have no spaces to wrap at. Web only, like the tooltip itself.
    overflowWrap: "anywhere",
  },
}));
