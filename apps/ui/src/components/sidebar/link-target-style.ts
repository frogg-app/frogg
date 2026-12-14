import { StyleSheet } from "react-native-unistyles";

/**
 * A sidebar row that a hovered (or typed) session-ID link points at. It pops out in the link
 * colour so the target is obvious at a glance. A box-shadow ring rather than a border, so the
 * row does not shift.
 */
export const sidebarLinkTargetStyles = StyleSheet.create((theme) => ({
  row: {
    backgroundColor: theme.colors.surfaceSidebarHover,
    boxShadow: `0 0 0 1.5px ${theme.colors.accentBright}, 0 4px 14px rgba(0, 0, 0, 0.35)`,
    transform: [{ translateX: 3 }],
  },
}));
