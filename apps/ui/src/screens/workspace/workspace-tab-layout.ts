// Tab strip geometry shared by the row's styles and the reveal offset: the strip's content padding,
// and the space between chips (each chip's slot carries half of it on either side).
export const WORKSPACE_TAB_ROW_PADDING_HORIZONTAL = 4;
export const WORKSPACE_TAB_CHIP_GAP = 4;

export type WorkspaceTabCloseButtonPolicy = "all";

export interface WorkspaceTabLayoutMetrics {
  rowHorizontalInset: number;
  actionsReservedWidth: number;
  rowPaddingHorizontal: number;
  tabGap: number;
  minTabWidth: number;
  maxTabWidth: number;
  tabIconWidth: number;
  tabContentGap: number;
  tabHorizontalPadding: number;
  closeButtonWidth: number;
}

export interface WorkspaceTabLayoutInput {
  viewportWidth: number;
  tabLabelWidths: number[];
  metrics: WorkspaceTabLayoutMetrics;
}

export interface WorkspaceTabLayoutItem {
  width: number;
  showLabel: boolean;
}

export interface WorkspaceTabLayoutResult {
  items: WorkspaceTabLayoutItem[];
  closeButtonPolicy: WorkspaceTabCloseButtonPolicy;
  requiresHorizontalScrollFallback: boolean;
}

export function retainWorkspaceTabMeasuredWidth(
  currentWidth: number,
  measuredWidth: number,
): number {
  if (measuredWidth <= 0 || Math.abs(currentWidth - measuredWidth) <= 1) {
    return currentWidth;
  }
  return measuredWidth;
}

function clamp(value: number, min: number, max: number): number {
  if (value < min) {
    return min;
  }
  if (value > max) {
    return max;
  }
  return value;
}

export function computeWorkspaceTabLayout(
  input: WorkspaceTabLayoutInput,
): WorkspaceTabLayoutResult {
  const tabCount = input.tabLabelWidths.length;
  if (tabCount === 0) {
    return {
      items: [],
      closeButtonPolicy: "all",
      requiresHorizontalScrollFallback: false,
    };
  }

  const availableWidth = Math.max(
    0,
    input.viewportWidth - input.metrics.rowHorizontalInset * 2 - input.metrics.actionsReservedWidth,
  );
  const rowOverhead =
    input.metrics.rowPaddingHorizontal * 2 + Math.max(tabCount - 1, 0) * input.metrics.tabGap;
  const availableTabsWidth = Math.max(0, availableWidth - rowOverhead);
  const tabChromeWidth =
    input.metrics.tabIconWidth +
    input.metrics.tabContentGap +
    input.metrics.tabHorizontalPadding * 2 +
    input.metrics.closeButtonWidth;
  const naturalWidths = input.tabLabelWidths.map((labelWidth) =>
    clamp(tabChromeWidth + labelWidth, input.metrics.minTabWidth, input.metrics.maxTabWidth),
  );
  const naturalTotalWidth = naturalWidths.reduce((total, width) => total + width, 0);
  const minimumTotalWidth = input.metrics.minTabWidth * tabCount;
  const requiresHorizontalScrollFallback = availableTabsWidth < minimumTotalWidth;

  let resolvedWidths = naturalWidths;
  if (requiresHorizontalScrollFallback) {
    resolvedWidths = Array.from({ length: tabCount }, () => input.metrics.minTabWidth);
  } else if (naturalTotalWidth > availableTabsWidth) {
    const widthToRemove = naturalTotalWidth - availableTabsWidth;
    const shrinkCapacity = naturalTotalWidth - minimumTotalWidth;
    const shrinkRatio = widthToRemove / shrinkCapacity;
    resolvedWidths = naturalWidths.map(
      (width) => width - (width - input.metrics.minTabWidth) * shrinkRatio,
    );
  }

  const roundedWidths = resolvedWidths.map((width) =>
    Math.round(clamp(width, input.metrics.minTabWidth, input.metrics.maxTabWidth)),
  );

  return {
    items: roundedWidths.map((width) => ({
      width,
      showLabel: width > tabChromeWidth,
    })),
    closeButtonPolicy: "all",
    requiresHorizontalScrollFallback,
  };
}

export interface WorkspaceTabRevealInput {
  itemWidths: number[];
  index: number;
  // Room to keep between the chip and the viewport edge, so it does not sit under the edge fade.
  edgeMargin: number;
  scrollOffset: number;
  viewportWidth: number;
}

// The scroll offset that brings tab `index` fully into view, clear of the edge fades, with the least
// movement; clamped to the scrollable range so the first and last tabs scroll to the very ends. Null
// when the tab is already in view.
export function computeWorkspaceTabRevealOffset(input: WorkspaceTabRevealInput): number | null {
  if (input.index < 0 || input.index >= input.itemWidths.length || input.viewportWidth <= 0) {
    return null;
  }
  let slotStart = WORKSPACE_TAB_ROW_PADDING_HORIZONTAL;
  for (let i = 0; i < input.index; i += 1) {
    slotStart += input.itemWidths[i] + WORKSPACE_TAB_CHIP_GAP;
  }
  const chipStart = slotStart + WORKSPACE_TAB_CHIP_GAP / 2;
  const chipEnd = chipStart + input.itemWidths[input.index];
  const contentWidth =
    WORKSPACE_TAB_ROW_PADDING_HORIZONTAL * 2 +
    input.itemWidths.reduce((total, width) => total + width + WORKSPACE_TAB_CHIP_GAP, 0);
  const maxOffset = Math.max(0, contentWidth - input.viewportWidth);

  let target: number;
  if (chipStart - input.edgeMargin < input.scrollOffset) {
    target = chipStart - input.edgeMargin;
  } else if (chipEnd + input.edgeMargin > input.scrollOffset + input.viewportWidth) {
    target = chipEnd + input.edgeMargin - input.viewportWidth;
  } else {
    return null;
  }
  target = clamp(target, 0, maxOffset);
  return Math.abs(target - input.scrollOffset) < 1 ? null : target;
}

export interface WorkspaceTabRevealState {
  activeTabKey: string | null;
  overflowing: boolean;
  tabCount: number;
  viewportWidth: number;
}

export interface WorkspaceTabRevealDecision {
  reveal: boolean;
  animated: boolean;
}

// Whether a change to the strip should bring the active tab into view. Selecting or opening a tab,
// or the strip starting to overflow, reveals it, animated once a reveal has already happened (the
// first one, on mount or a workspace switch, jumps). The strip getting narrower (the new-tab button
// leaving it, a narrower window or pane) corrects without animation; getting wider, or a label
// changing, leaves a strip the user scrolled alone.
export function decideWorkspaceTabReveal(
  previous: WorkspaceTabRevealState | null,
  next: WorkspaceTabRevealState,
  hasRevealed: boolean,
): WorkspaceTabRevealDecision {
  if (!next.overflowing || next.activeTabKey === null || next.viewportWidth <= 0) {
    return { reveal: false, animated: false };
  }
  if (
    previous === null ||
    !previous.overflowing ||
    previous.activeTabKey !== next.activeTabKey ||
    previous.tabCount !== next.tabCount ||
    previous.viewportWidth <= 0
  ) {
    return { reveal: true, animated: hasRevealed };
  }
  if (next.viewportWidth < previous.viewportWidth) {
    return { reveal: true, animated: false };
  }
  return { reveal: false, animated: false };
}
